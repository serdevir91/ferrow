package com.erdevirlabs.ferrow

import android.app.Notification
import android.app.NotificationChannel
import android.app.NotificationManager
import android.app.PendingIntent
import android.app.job.JobParameters
import android.app.job.JobService
import android.content.BroadcastReceiver
import android.content.ContentProvider
import android.content.ContentValues
import android.content.Context
import android.content.Intent
import android.database.Cursor
import android.database.MatrixCursor
import android.net.Uri
import android.os.Build
import android.os.ParcelFileDescriptor
import android.provider.OpenableColumns
import java.io.File

/** Runs the download queue (see [Downloads]); user-initiated data transfer job on Android 14+. */
class DownloadJob : JobService() {
    override fun onStartJob(params: JobParameters): Boolean {
        Downloads.Engine.started(this, params)
        return true
    }

    /** Stopped by the system (time limit, network lost): downloads pause and continue by Range later. */
    override fun onStopJob(params: JobParameters): Boolean {
        Downloads.Engine.stopped()
        return true
    }
}

/** Main-process entry for downloads started in the incognito or a profile process. Not exported. */
class DownloadReceiver : BroadcastReceiver() {
    override fun onReceive(ctx: Context, intent: Intent) {
        val app = ctx.applicationContext
        when (intent.action) {
            Downloads.ACTION_ADD -> {
                val url = intent.getStringExtra("url") ?: return
                if (!url.startsWith("http://") && !url.startsWith("https://")) return
                Downloads.enqueue(app, url, intent.getStringExtra("ua") ?: "", intent.getStringExtra("cookie") ?: "",
                    intent.getStringExtra("referer") ?: "", intent.getStringExtra("name") ?: "download", intent.getStringExtra("mime") ?: "", incognito = intent.getBooleanExtra("incognito", true))
            }
            Downloads.ACTION_ADOPT -> {
                val id = intent.getLongExtra("id", 0)
                if (id == 0L) return
                Downloads.adopt(app, id, intent.getStringExtra("name") ?: "download", intent.getStringExtra("mime") ?: "", intent.getStringExtra("url") ?: "", intent.getBooleanExtra("incognito", false))
            }
        }
    }
}

/**
 * Read-only content:// access to finished downloads stored as plain files (Android 8 and 9, where
 * there is no MediaStore download entry) and to the files of torrents. Address: content://<package>.downloads/f/<id>,
 * content://<package>.downloads/t/<info hash>/<file number>.
 */
class DownloadFiles : ContentProvider() {
    override fun onCreate() = true

    private fun file(uri: Uri): File? {
        val ctx = context ?: return null
        uri.pathSegments.let { if (it.size == 3 && it[0] == "t") return Torrents.path(ctx, it[1], it[2].toIntOrNull() ?: return null) }
        val id = uri.lastPathSegment?.toLongOrNull() ?: return null
        val d = Downloads.get(ctx, id) ?: return null
        if (d.status != Downloads.DONE || d.path.isEmpty()) return null
        val f = File(d.path)
        return if (f.isFile) f else null
    }

    override fun openFile(uri: Uri, mode: String): ParcelFileDescriptor? {
        if (mode != "r") throw SecurityException("read only")
        val f = file(uri) ?: throw java.io.FileNotFoundException(uri.toString())
        return ParcelFileDescriptor.open(f, ParcelFileDescriptor.MODE_READ_ONLY)
    }

    override fun query(uri: Uri, projection: Array<out String>?, selection: String?, args: Array<out String>?, sort: String?): Cursor? {
        val f = file(uri) ?: return null
        val cols = projection ?: arrayOf(OpenableColumns.DISPLAY_NAME, OpenableColumns.SIZE)
        return MatrixCursor(cols, 1).apply {
            addRow(cols.map { c -> when (c) { OpenableColumns.DISPLAY_NAME -> f.name; OpenableColumns.SIZE -> f.length(); else -> null } })
        }
    }

    override fun getType(uri: Uri): String? = file(uri)?.let { Downloads.mimeOf(it.name, "") }
    override fun insert(uri: Uri, values: ContentValues?): Uri? = null
    override fun delete(uri: Uri, selection: String?, args: Array<out String>?) = 0
    override fun update(uri: Uri, values: ContentValues?, selection: String?, args: Array<out String>?) = 0

    companion object {
        fun uri(ctx: Context, id: Long): Uri = Uri.parse("content://${ctx.packageName}.downloads/f/$id")
        fun uri(ctx: Context, hash: String, file: Int): Uri = Uri.parse("content://${ctx.packageName}.downloads/t/$hash/$file")
    }
}

/** Download notifications: one progress notification for the queue, one per finished or failed file. */
internal object DlNotify {
    private const val CH_PROGRESS = "downloads"
    private const val CH_DONE = "downloads_done"
    const val PROGRESS_ID = 7301

    private fun nm(ctx: Context) = ctx.getSystemService(NotificationManager::class.java)

    private fun channels(ctx: Context) {
        val nm = nm(ctx) ?: return
        if (nm.getNotificationChannel(CH_PROGRESS) == null)
            nm.createNotificationChannel(NotificationChannel(CH_PROGRESS, "Downloads", NotificationManager.IMPORTANCE_LOW))
        if (nm.getNotificationChannel(CH_DONE) == null)
            nm.createNotificationChannel(NotificationChannel(CH_DONE, "Finished downloads", NotificationManager.IMPORTANCE_DEFAULT))
    }

    private fun listIntent(ctx: Context) = PendingIntent.getActivity(ctx, 0,
        Intent(ctx, DownloadsActivity::class.java).addFlags(Intent.FLAG_ACTIVITY_NEW_TASK),
        PendingIntent.FLAG_IMMUTABLE or PendingIntent.FLAG_UPDATE_CURRENT)

    /** Private downloads are listed only from the incognito window (which may be locked). */
    private fun privateIntent(ctx: Context) = PendingIntent.getActivity(ctx, 1,
        Intent(ctx, IncognitoActivity::class.java).addFlags(Intent.FLAG_ACTIVITY_NEW_TASK or Intent.FLAG_ACTIVITY_REORDER_TO_FRONT).putExtra("downloads", true),
        PendingIntent.FLAG_IMMUTABLE or PendingIntent.FLAG_UPDATE_CURRENT)

    private fun title(d: Downloads.Dl) = if (d.hidden) "Private download" else d.name

    fun progress(job: DownloadJob, list: List<Downloads.Dl>, params: JobParameters?) {
        channels(job)
        val done = list.sumOf { it.done() }
        val total = if (list.isNotEmpty() && list.all { it.total > 0 }) list.sumOf { it.total } else -1L
        val speed = list.sumOf { it.speed }
        val title = when (list.size) { 0 -> "Downloads"; 1 -> title(list[0]); else -> "Downloading ${list.size} files" }
        val text = when {
            list.isEmpty() -> "Starting…"
            list.all { it.waiting } -> "${Stats.bytes(done)}${if (total > 0) " of ${Stats.bytes(total)}" else ""} · Reconnecting…"
            total > 0 -> "${Stats.bytes(done)} of ${Stats.bytes(total)} · ${Stats.bytes(speed)}/s"
            else -> "${Stats.bytes(done)} · ${Stats.bytes(speed)}/s"
        }
        val n = Notification.Builder(job, CH_PROGRESS)
            .setSmallIcon(R.drawable.ic_download)
            .setContentTitle(title)
            .setContentText(text)
            .setOngoing(true)
            .setOnlyAlertOnce(true)
            .setContentIntent(if (list.isNotEmpty() && list.all { it.hidden }) privateIntent(job) else listIntent(job))
            .setProgress(100, if (total > 0) (done * 100 / total).toInt() else 0, total <= 0)
            .build()
        if (Build.VERSION.SDK_INT >= 34 && params != null && params.isUserInitiatedJob) {
            try { job.setNotification(params, PROGRESS_ID, n, JobService.JOB_END_NOTIFICATION_POLICY_REMOVE); return } catch (e: Exception) {}
        }
        try { nm(job)?.notify(PROGRESS_ID, n) } catch (e: Exception) {}
    }

    fun cancelProgress(ctx: Context) { try { nm(ctx)?.cancel(PROGRESS_ID) } catch (e: Exception) {} }

    fun done(ctx: Context, d: Downloads.Dl) {
        channels(ctx)
        val item = d.item()
        val uri = if (d.hidden) null else Downloads.uriFor(ctx, item)
        // An app package never goes straight to the installer: the downloads screen asks first.
        val tap = if (uri != null && !WebRules.isAppPackage(item.name, item.mime)) Intent(Intent.ACTION_VIEW).setDataAndType(uri, Downloads.mimeOf(item.name, item.mime))
            .addFlags(Intent.FLAG_GRANT_READ_URI_PERMISSION or Intent.FLAG_ACTIVITY_NEW_TASK) else null
        val pi = if (tap != null && tap.resolveActivity(ctx.packageManager) != null)
            PendingIntent.getActivity(ctx, (d.id and 0x7FFFFFFF).toInt(), tap, PendingIntent.FLAG_IMMUTABLE or PendingIntent.FLAG_UPDATE_CURRENT)
        else if (d.hidden) privateIntent(ctx) else listIntent(ctx)
        val n = Notification.Builder(ctx, CH_DONE)
            .setSmallIcon(R.drawable.ic_download)
            .setContentTitle(title(d))
            .setContentText("Download complete · ${Stats.bytes(item.total)}")
            .setAutoCancel(true)
            .setContentIntent(pi)
            .build()
        try { nm(ctx)?.notify(notifyId(d.id), n) } catch (e: Exception) {}
    }

    fun failed(ctx: Context, d: Downloads.Dl) {
        channels(ctx)
        val n = Notification.Builder(ctx, CH_DONE)
            .setSmallIcon(R.drawable.ic_warning)
            .setContentTitle(title(d))
            .setContentText("Download failed: ${d.error}. Open Downloads to retry.")
            .setAutoCancel(true)
            .setContentIntent(if (d.hidden) privateIntent(ctx) else listIntent(ctx))
            .build()
        try { nm(ctx)?.notify(notifyId(d.id), n) } catch (e: Exception) {}
    }

    private fun notifyId(id: Long) = 10_000 + ((id ushr 8) % 1_000_000).toInt()
}
