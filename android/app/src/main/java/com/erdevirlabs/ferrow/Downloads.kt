package com.erdevirlabs.ferrow

import android.Manifest
import android.app.Activity
import android.app.Application
import android.app.job.JobInfo
import android.app.job.JobScheduler
import android.content.ComponentName
import android.content.ContentValues
import android.content.Context
import android.content.Intent
import android.content.pm.PackageManager
import android.media.MediaScannerConnection
import android.net.Uri
import android.os.Build
import android.os.Environment
import android.os.Handler
import android.os.Looper
import android.os.SystemClock
import android.provider.MediaStore
import android.util.Base64
import android.util.Log
import android.webkit.CookieManager
import android.webkit.JavascriptInterface
import android.webkit.MimeTypeMap
import android.webkit.URLUtil
import android.webkit.WebView
import android.widget.Toast
import org.json.JSONArray
import org.json.JSONObject
import java.io.File
import java.io.FileOutputStream
import java.io.IOException
import java.io.InputStream
import java.io.RandomAccessFile
import java.net.HttpURLConnection
import java.net.URL
import java.net.URLDecoder
import java.nio.ByteBuffer
import java.nio.channels.FileChannel
import java.security.SecureRandom
import java.util.Collections
import java.util.concurrent.ConcurrentHashMap
import java.util.concurrent.Executors
import java.util.concurrent.atomic.AtomicInteger
import kotlin.concurrent.thread

/**
 * Ferrow's own download manager.
 *
 * Every download is a `.part` file plus a JSON state file in `filesDir/dl`. The state holds the
 * validators (ETag, Last-Modified), the total length and the offset of every segment, written only
 * after the bytes before those offsets are flushed to disk, so a download continues by HTTP Range
 * after a pause, a network loss, a killed process or a reboot. When the server supports ranges and
 * the file is 2 MB or more, the file is split into [Prefs.dlConnections] parallel segments.
 * A finished file is copied to the public Downloads folder (MediaStore on Android 10+).
 *
 * Downloads run inside one JobScheduler job ([DownloadJob]): a user-initiated data transfer job on
 * Android 14+, a normal network job below (it is stopped after some minutes and continues by Range).
 * Engine and state live in the main process; the incognito and profile processes hand their downloads
 * over with an explicit broadcast to [DownloadReceiver] (downloads are shared by all profiles).
 */
object Downloads {
    const val QUEUED = 0
    const val RUNNING = 1
    const val PAUSED = 2
    const val DONE = 3
    const val FAILED = 4

    internal const val ACTION_ADD = "com.erdevirlabs.ferrow.DOWNLOAD_ADD"
    internal const val ACTION_ADOPT = "com.erdevirlabs.ferrow.DOWNLOAD_ADOPT"
    internal const val JOB_ID = 7301
    private const val TAG = "FerrowDl"
    private const val MAX_FILES = 3
    private const val SPLIT_MIN = 2L shl 20
    internal const val BLOB_MAX = 100L shl 20
    private const val REQ_PERMISSION = 9301
    private const val REQ_PLAYER = 9302

    /** A download as the UI sees it (a snapshot). */
    data class Item(
        val id: Long, val name: String, val url: String, val status: Int, val done: Long, val total: Long,
        val time: Long, val finished: Long, val speed: Long, val error: String, val mime: String,
        val uri: String, val path: String, val insecure: Boolean, val incognito: Boolean,
        /** Kept inside Ferrow ([privateDir]) and only listed in the incognito window. */
        val hidden: Boolean = false,
        /** A torrent ([Torrents]): its info hash, how many files it has, what it does now, and whether it is shared. */
        val hash: String = "", val files: Int = 1, val note: String = "", val sharing: Boolean = false,
        /** One file of a torrent, by its number; -1 = the torrent. */
        val file: Int = -1,
    ) {
        val host: String get() = Prefs.host(url)
        /** Seconds left, or -1 when unknown. */
        val eta: Long get() = if (status == RUNNING && speed > 0 && total > 0) (total - done) / speed else -1
    }

    // ------------------------------------------------------------------ state

    internal class Seg(val start: Long, @Volatile var end: Long, @Volatile var pos: Long) {
        /** [end] is inclusive; -1 = length unknown (read to the end of the stream). */
        val done: Boolean get() = end >= 0 && pos > end
    }

    internal class Dl(val id: Long, val url: String) {
        @Volatile var ua = ""
        @Volatile var cookie = ""
        /** From an incognito tab: address, referer and cookie stay in memory only, never in the state file. */
        @Volatile var incognito = false
        /** Incognito download that stays inside Ferrow: not in the Downloads folder, the gallery or the normal list. */
        @Volatile var hidden = false
        /** Started in this (the main) process: its cookie store may be asked again after a redirect to another host. */
        @Volatile var jar = false
        @Volatile var referer = ""
        @Volatile var mime = ""
        @Volatile var name = "download"
        @Volatile var total = -1L
        @Volatile var etag = ""
        @Volatile var lastMod = ""
        @Volatile var ranges = false
        @Volatile var planned = false
        @Volatile var status = QUEUED
        @Volatile var error = ""
        @Volatile var created = 0L
        @Volatile var finished = 0L
        @Volatile var uri = ""
        @Volatile var path = ""
        @Volatile var insecure = false
        @Volatile var restarts = 0
        @Volatile var speed = 0L
        /** Uptime when the last byte arrived (or the worker started); 0 = no worker in this process. */
        @Volatile var heard = 0L
        /** Running, but nothing arrives: the engine is getting a new connection. */
        val waiting: Boolean get() = status == RUNNING && heard > 0 && SystemClock.uptimeMillis() - heard > 4_000 && done() > 0
        val segs = ArrayList<Seg>()

        fun done(): Long = if (status == DONE) total.coerceAtLeast(0) else synchronized(segs) { segs.sumOf { it.pos - it.start } }

        fun item() = Item(id, name, if (incognito) "" else url, status, done(), total, created, finished, speed, error, mime, uri, path, insecure, incognito, hidden, note = if (waiting) "Reconnecting…" else "")

        fun toJson(positions: LongArray? = null): JSONObject = JSONObject().apply {
            put("id", id); put("url", if (incognito) "" else url); put("ua", ua); put("jar", jar); put("cookie", if (incognito) "" else cookie); put("incognito", incognito); put("hidden", hidden); put("referer", if (incognito) "" else referer)
            put("mime", mime); put("name", name); put("total", total); put("etag", etag); put("lastMod", lastMod)
            put("ranges", ranges); put("planned", planned); put("status", status); put("error", error)
            put("created", created); put("finished", finished); put("uri", uri); put("path", path)
            put("insecure", insecure); put("restarts", restarts)
            val arr = JSONArray()
            synchronized(segs) {
                segs.forEachIndexed { i, s ->
                    arr.put(JSONArray().put(s.start).put(s.end).put(positions?.getOrNull(i) ?: s.pos))
                }
            }
            put("segs", arr)
        }

        companion object {
            fun fromJson(o: JSONObject) = Dl(o.getLong("id"), o.getString("url")).apply {
                ua = o.optString("ua"); cookie = o.optString("cookie"); incognito = o.optBoolean("incognito"); hidden = o.optBoolean("hidden"); jar = o.optBoolean("jar"); referer = o.optString("referer")
                mime = o.optString("mime"); name = o.optString("name", "download"); total = o.optLong("total", -1)
                etag = o.optString("etag"); lastMod = o.optString("lastMod"); ranges = o.optBoolean("ranges")
                planned = o.optBoolean("planned"); status = o.optInt("status"); error = o.optString("error")
                created = o.optLong("created"); finished = o.optLong("finished"); uri = o.optString("uri")
                path = o.optString("path"); insecure = o.optBoolean("insecure"); restarts = o.optInt("restarts")
                val arr = o.optJSONArray("segs") ?: JSONArray()
                for (i in 0 until arr.length()) {
                    val s = arr.getJSONArray(i)
                    segs.add(Seg(s.getLong(0), s.getLong(1), s.getLong(2)))
                }
            }
        }
    }

    private val items = ConcurrentHashMap<Long, Dl>()
    @Volatile private var loaded = false
    @Volatile internal lateinit var app: Context
    private val main = Handler(Looper.getMainLooper())
    internal val io = Executors.newSingleThreadExecutor { r -> Thread(r, "dl-io").apply { isDaemon = true } }
    private val rnd = SecureRandom()

    internal fun dir(ctx: Context) = File(ctx.filesDir, "dl").apply { mkdirs() }
    internal fun partFile(ctx: Context, id: Long) = File(dir(ctx), "$id.part")
    private fun stateFile(ctx: Context, id: Long) = File(dir(ctx), "$id.json")

    internal fun newId(): Long = (System.currentTimeMillis() shl 8) or rnd.nextInt(256).toLong()

    fun isMainProcess(ctx: Context): Boolean {
        val name = if (Build.VERSION.SDK_INT >= 28) Application.getProcessName()
        else try { File("/proc/self/cmdline").readText().trim('\u0000', ' ', '\n') } catch (e: Exception) { ctx.packageName }
        return name == ctx.packageName
    }

    /** Loads the state files once in the main process; other processes read them fresh every time. */
    private fun ensure(ctx: Context) {
        app = ctx.applicationContext
        val isMain = isMainProcess(ctx)
        if (loaded && isMain) return
        synchronized(this) {
            if (loaded && isMain) return
            val found = HashMap<Long, Dl>()
            dir(ctx).listFiles()?.forEach { f ->
                if (f.name.endsWith(".json")) {
                    try { val d = Dl.fromJson(JSONObject(f.readText())); found[d.id] = d } catch (e: Exception) { f.delete() }
                }
            }
            if (isMain) {
                // A download that was running when the process died continues.
                found.values.forEach { if (it.status == RUNNING) it.status = QUEUED }
                // An unfinished incognito download has no address after a restart: nothing to continue, nothing to keep.
                found.values.filter { it.incognito && it.status != DONE }.forEach { d -> found.remove(d.id); stateFile(ctx, d.id).delete(); partFile(ctx, d.id).delete() }
                // .part files without state belong to nothing.
                dir(ctx).listFiles()?.forEach { f ->
                    val id = f.name.substringBefore('.').toLongOrNull()
                    if (f.name.endsWith(".part") && (id == null || id !in found) && System.currentTimeMillis() - f.lastModified() > 60_000) f.delete()
                }
                items.clear(); items.putAll(found)
                loaded = true
            } else {
                items.clear(); items.putAll(found)
            }
        }
    }

    internal fun get(ctx: Context, id: Long): Dl? { ensure(ctx); return items[id] }

    /** Writes the state atomically; [positions] = segment offsets known to be on disk. */
    internal fun save(ctx: Context, d: Dl, positions: LongArray? = null) {
        synchronized(d) {
            val f = stateFile(ctx, d.id)
            val tmp = File(f.path + ".tmp")
            try {
                FileOutputStream(tmp).use { o -> o.write(d.toJson(positions).toString().toByteArray()); o.fd.sync() }
                if (!tmp.renameTo(f)) { f.delete(); tmp.renameTo(f) }
            } catch (e: Exception) { Log.w(TAG, "save ${d.id}: $e") }
        }
    }

    private fun forget(ctx: Context, d: Dl) {
        items.remove(d.id)
        stateFile(ctx, d.id).delete()
        partFile(ctx, d.id).delete()
    }

    // ------------------------------------------------------------------ public API

    /**
     * Starts a download from the browser. http(s) goes to the engine (through the main process when
     * called from incognito), `data:` is decoded here, `blob:` is read from the page through [attach].
     */
    fun start(act: Activity, view: WebView?, url: String, ua: String, disposition: String?, mime: String?, referer: String?) {
        app = act.applicationContext
        askPermissions(act)
        val name = fileName(url, disposition, mime)
        when {
            url.startsWith("blob:") -> {
                if (view == null) { toast(act, "This download needs the page"); return }
                val token = java.lang.Long.toHexString(rnd.nextLong())
                blobTokens[token] = url
                view.evaluateJavascript(blobJs(url, token, name, mime ?: ""), null)
                toast(act, "Downloading $name")
            }
            url.startsWith("data:") -> {
                toast(act, "Downloading $name")
                thread(name = "dl-data", isDaemon = true) {
                    try { saveData(act.applicationContext, url, name) } catch (e: Exception) { toast(act, "Download failed: ${e.message}") }
                }
            }
            url.startsWith("http://") || url.startsWith("https://") -> {
                val cookie = try { CookieManager.getInstance().getCookie(url) ?: "" } catch (e: Exception) { "" }
                if (isMainProcess(act)) enqueue(act.applicationContext, url, ua, cookie, referer ?: "", name, mime ?: "", jar = true)
                else act.sendBroadcast(Intent(act, DownloadReceiver::class.java).setAction(ACTION_ADD)
                    .putExtra("url", url).putExtra("ua", ua).putExtra("cookie", cookie).putExtra("referer", referer ?: "")
                    .putExtra("name", name).putExtra("mime", mime ?: "")
                    // Incognito cookies stay in memory; a profile's download may keep its cookie for a resume.
                    .putExtra("incognito", Profile.incognitoProcess))
                toast(act, "Downloading $name")
            }
            else -> toast(act, "Cannot download this link")
        }
    }

    /** Call at app start (main process): unfinished downloads continue. */
    fun resumeAll(ctx: Context) {
        val c = ctx.applicationContext
        if (!isMainProcess(c)) return
        // Later than onCreate: a user-initiated job can only be scheduled while the app is visible.
        main.postDelayed({
            io.execute {
                ensure(c)
                if (items.values.none { it.status == QUEUED } && !Torrents.busy(c)) return@execute
                schedule(c, now = true)
            }
        }, 1500)
    }

    /** Adds the `__ferrowDl` bridge used for `blob:` downloads. */
    fun attach(view: WebView) = view.addJavascriptInterface(BlobBridge(view.context.applicationContext), "__ferrowDl")

    fun recent(ctx: Context, n: Int, hidden: Boolean = false): List<Item> = list(ctx, hidden).take(n)

    /** The normal list, or with [hidden] the private downloads. The two never mix. */
    fun list(ctx: Context, hidden: Boolean = false): List<Item> {
        ensure(ctx)
        return (items.values.filter { it.hidden == hidden }.map { it.item() } + Torrents.items(ctx, hidden)).sortedByDescending { it.time }
    }

    /** Files of private downloads; other apps, the gallery and file managers cannot see this folder. */
    fun privateDir(ctx: Context) = File(ctx.filesDir, "private")

    /** Does the download list opened from this window show the private downloads? */
    fun privateView(ctx: Context): Boolean =
        Profile.incognitoProcess && (Prefs(ctx, true).privateDownloads || !privateDir(ctx).list().isNullOrEmpty())

    /** Copies a private download into the public Downloads folder and lists it there. */
    fun makePublic(ctx: Context, id: Long, done: (Boolean) -> Unit) = io.execute {
        val d = get(ctx, id)
        val ok = d != null && d.status == DONE && d.hidden && try {
            val f = File(d.path)
            if (!f.renameTo(partFile(ctx, id))) throw IOException("Cannot move the file")
            d.hidden = false; d.path = ""
            try { publish(ctx, d) } catch (e: Exception) {
                d.hidden = true; d.path = f.path
                partFile(ctx, id).renameTo(f)
                throw e
            }
            save(ctx, d)
            true
        } catch (e: Exception) { Log.w(TAG, "make public: $e"); false }
        main.post { done(ok) }
    }

    fun open(ctx: Context, item: Item) {
        if (ctx is Activity && WebRules.isAppPackage(item.name, item.mime)) DownloadGuard.askOpen(ctx, item) { openNow(ctx, item) }
        else openNow(ctx, item)
    }

    private val PLAYS = Regex("\\.(mp4|m4v|webm|mkv|mov|3gp|mp3|m4a|ogg|opus|wav|flac|aac)$", RegexOption.IGNORE_CASE)
    fun playsHere(item: Item) = item.hidden && item.path.isNotEmpty() && PLAYS.containsMatchIn(item.name)

    private fun openNow(ctx: Context, item: Item) {
        if (item.hash.isEmpty() && item.name.endsWith(".torrent", true)) { uriFor(ctx, item)?.let { Torrents.openFile(ctx, it, item.incognito) }; return }
        // Other players keep a history of what they played: private videos stay in Ferrow's own.
        if (playsHere(item)) {
            val own = if (Profile.incognitoProcess) IncognitoPlayerActivity::class.java else PlayerActivity::class.java
            val cfg = JSONObject().put("src", "https://${PlayerView.HOST}/f/${item.id}").put("file", item.path).put("title", item.name).put("private", true)
            val i = Intent(ctx, own).putExtra(PlayerActivity.EXTRA_CFG, cfg.toString())
            @Suppress("DEPRECATION") try { if (ctx is Activity) ctx.startActivityForResult(i, REQ_PLAYER) else ctx.startActivity(i) } catch (e: Exception) { toast(ctx, "Cannot open this file") }
            return
        }
        openWith(ctx, item)
    }

    /** Hands the file to another app. */
    fun openWith(ctx: Context, item: Item) {
        val uri = uriFor(ctx, item) ?: run { toast(ctx, "File not found"); return }
        try {
            ctx.startActivity(Intent(Intent.ACTION_VIEW).setDataAndType(uri, mimeOf(item.name, item.mime))
                .addFlags(Intent.FLAG_GRANT_READ_URI_PERMISSION or Intent.FLAG_ACTIVITY_NEW_TASK))
        } catch (e: Exception) { toast(ctx, "No app can open this file") }
    }

    fun share(ctx: Context, item: Item) {
        val uri = uriFor(ctx, item) ?: run { toast(ctx, "File not found"); return }
        val send = Intent(Intent.ACTION_SEND).setType(mimeOf(item.name, item.mime)).putExtra(Intent.EXTRA_STREAM, uri)
            .addFlags(Intent.FLAG_GRANT_READ_URI_PERMISSION)
        try { ctx.startActivity(Intent.createChooser(send, item.name).addFlags(Intent.FLAG_ACTIVITY_NEW_TASK)) } catch (e: Exception) { toast(ctx, "Cannot share") }
    }

    /** content:// address of a finished file (MediaStore on Android 10+, [DownloadFiles] below). */
    fun uriFor(ctx: Context, item: Item): Uri? = when {
        item.status != DONE -> null
        item.hash.isNotEmpty() -> Torrents.fileOf(ctx, item)?.let { DownloadFiles.uri(ctx, item.hash, it) }
        item.uri.isNotEmpty() -> Uri.parse(item.uri)
        item.path.isNotEmpty() && File(item.path).isFile -> DownloadFiles.uri(ctx, item.id)
        else -> null
    }

    fun openStream(ctx: Context, item: Item): InputStream? = try {
        if (item.uri.isNotEmpty() || item.hash.isNotEmpty()) uriFor(ctx, item)?.let { ctx.contentResolver.openInputStream(it) } else File(item.path).inputStream()
    } catch (e: Exception) { null }

    fun pause(ctx: Context, id: Long) = io.execute {
        if (Torrents.act(ctx, id, "pause")) return@execute
        val d = get(ctx, id) ?: return@execute
        val w = Engine.worker(id)
        if (w != null) w.halt(Worker.PAUSE)
        else if (d.status == QUEUED) { d.status = PAUSED; save(ctx, d) }
    }

    fun resume(ctx: Context, id: Long) = io.execute {
        if (Torrents.act(ctx, id, "resume")) { Engine.suppressSchedule = false; schedule(ctx.applicationContext, now = true); return@execute }
        val d = get(ctx, id) ?: return@execute
        if (d.status != PAUSED && d.status != FAILED) return@execute
        d.status = QUEUED; d.error = ""; d.restarts = 0
        save(ctx, d)
        Engine.suppressSchedule = false
        schedule(ctx.applicationContext, now = true)
    }

    /** Stops the download and deletes the partial file. */
    fun cancel(ctx: Context, id: Long) = io.execute {
        if (Torrents.act(ctx, id, "remove", delete = true)) return@execute
        val d = get(ctx, id) ?: return@execute
        val w = Engine.worker(id)
        if (w != null) w.halt(Worker.CANCEL) else forget(ctx, d)
    }

    /** Removes a download from the list; [deleteFile] also deletes the saved file. */
    fun remove(ctx: Context, id: Long, deleteFile: Boolean) = io.execute {
        if (Torrents.act(ctx, id, "remove", delete = deleteFile)) return@execute
        val d = get(ctx, id) ?: return@execute
        Engine.worker(id)?.let { it.halt(Worker.CANCEL); return@execute }
        if ((deleteFile || d.hidden) && d.status == DONE) {
            try {
                if (d.uri.isNotEmpty()) ctx.contentResolver.delete(Uri.parse(d.uri), null, null)
                else if (d.path.isNotEmpty()) File(d.path).delete()
            } catch (e: Exception) { Log.w(TAG, "delete file: $e") }
        }
        forget(ctx, d)
    }

    /** Empties the list; private downloads ([hidden]) are deleted with their files, nothing else could reach them. */
    fun clearFinished(ctx: Context, hidden: Boolean = false) = io.execute {
        ensure(ctx)
        if (!hidden) Torrents.clearFinished(ctx)
        items.values.filter { it.status == DONE && it.hidden == hidden }.forEach {
            if (hidden && it.path.isNotEmpty()) File(it.path).delete()
            forget(ctx, it)
        }
    }

    private fun keepPrivate(ctx: Context, incognito: Boolean) = incognito && Prefs(ctx).privateDownloads

    // ------------------------------------------------------------------ queue

    internal fun enqueue(ctx: Context, url: String, ua: String, cookie: String, referer: String, name: String, mime: String, incognito: Boolean = false, jar: Boolean = false) = io.execute {
        ensure(ctx)
        // Same file already queued, running or paused: continue that one instead of a second copy.
        items.values.firstOrNull { it.url == url && (it.status == QUEUED || it.status == RUNNING || it.status == PAUSED) }?.let { old ->
            if (old.status == PAUSED) { old.status = QUEUED; old.error = ""; save(ctx, old) }
            Engine.suppressSchedule = false
            schedule(ctx, now = true)
            return@execute
        }
        val d = Dl(newId(), url).apply {
            this.ua = ua; this.cookie = cookie; this.incognito = incognito; this.hidden = keepPrivate(ctx, incognito); this.jar = jar; this.referer = referer; this.name = sanitize(name); this.mime = mime
            created = System.currentTimeMillis(); insecure = url.startsWith("http://")
        }
        items[d.id] = d
        save(ctx, d)
        Engine.suppressSchedule = false
        schedule(ctx, now = true)
    }

    /** Files of a finished incognito torrent become private downloads. */
    internal fun adoptPrivate(ctx: Context, files: List<File>) = io.execute {
        ensure(ctx)
        val dir = privateDir(ctx).apply { mkdirs() }
        for (f in files.filter { it.isFile }) {
            val to = unique(dir, f.name)
            if (!f.renameTo(to)) continue
            val d = Dl(newId(), "").apply {
                name = to.name; path = to.path; total = to.length(); incognito = true; hidden = true; planned = true
                created = System.currentTimeMillis(); finished = created; status = DONE
            }
            items[d.id] = d
            save(ctx, d)
        }
    }

    /**
     * Starts the job, or feeds the running one. [now] = the user asked or looks at Ferrow: a job the system stopped
     * and holds back for its retry delay is replaced by a new one, which starts as soon as there is a network.
     */
    internal fun schedule(ctx: Context, now: Boolean = false) {
        val c = ctx.applicationContext
        if (Engine.job != null) { Engine.pump(c); return }
        val js = c.getSystemService(JobScheduler::class.java) ?: return
        if (js.getPendingJob(JOB_ID) != null) { if (now) js.cancel(JOB_ID) else return }
        val remaining = items.values.filter { it.status == QUEUED }.sumOf { if (it.total > 0) it.total - it.done() else 0L } + Torrents.left(c)
        fun builder() = JobInfo.Builder(JOB_ID, ComponentName(c, DownloadJob::class.java))
            .setRequiredNetworkType(JobInfo.NETWORK_TYPE_ANY)
            // The default doubles from 30 s after every stop by the system (a change from Wi-Fi to mobile data is one).
            .setBackoffCriteria(10_000, JobInfo.BACKOFF_POLICY_LINEAR).apply {
                if (Build.VERSION.SDK_INT >= 28) setEstimatedNetworkBytes(if (remaining > 0) remaining else JobInfo.NETWORK_BYTES_UNKNOWN.toLong(), 0L)
            }
        if (Build.VERSION.SDK_INT >= 34) {
            try { if (js.schedule(builder().setUserInitiated(true).build()) == JobScheduler.RESULT_SUCCESS) return }
            catch (e: Exception) { Log.i(TAG, "user-initiated job not allowed now: $e") }
        }
        try { js.schedule(builder().build()) }
        catch (e: Exception) { Log.w(TAG, "schedule: $e") }
    }

    internal fun queued(): List<Dl> = items.values.filter { it.status == QUEUED }.sortedBy { it.created }
    internal fun active(): List<Dl> = items.values.filter { it.status == RUNNING }

    // ------------------------------------------------------------------ engine

    /** Runs up to [MAX_FILES] workers while the job is alive. */
    internal object Engine {
        @Volatile var job: DownloadJob? = null
        @Volatile var params: android.app.job.JobParameters? = null
        @Volatile var suppressSchedule = false
        private val workers = HashMap<Long, Worker>()
        private var ticker: Handler? = null

        fun worker(id: Long): Worker? = synchronized(workers) { workers[id] }

        fun started(svc: DownloadJob, p: android.app.job.JobParameters) {
            job = svc; params = p; suppressSchedule = false
            app = svc.applicationContext
            DlNotify.progress(svc, emptyList(), p)
            io.execute { ensure(app); Torrents.hold(app, false); pump(app) }
            val h = ticker ?: Handler(android.os.HandlerThread("dl-tick").apply { start() }.looper).also { ticker = it }
            h.removeCallbacksAndMessages(null)
            h.postDelayed(object : Runnable {
                override fun run() {
                    if (job == null) return
                    tick()
                    h.postDelayed(this, 1000)
                }
            }, 1000)
        }

        /** The system stops the job: everything pauses and continues when the job runs again. */
        fun stopped() {
            job = null; params = null; suppressSchedule = true
            ticker?.removeCallbacksAndMessages(null)
            synchronized(workers) { workers.values.toList() }.forEach { it.halt(Worker.SYSTEM) }
            io.execute { if (job == null) Torrents.hold(app, true) }
            DlNotify.cancelProgress(app)
        }

        fun pump(ctx: Context) = synchronized(workers) {
            val j = job
            if (j == null) {
                if (!suppressSchedule && (queued().isNotEmpty() || Torrents.busy(ctx))) schedule(ctx)
                return@synchronized
            }
            for (d in queued()) {
                if (workers.size >= MAX_FILES) break
                if (d.id in workers) continue
                val w = Worker(ctx, d)
                workers[d.id] = w
                d.status = RUNNING
                w.start()
            }
            if (workers.isEmpty() && !Torrents.busy(ctx)) {
                Torrents.hold(ctx, true)
                job = null
                val p = params; params = null
                ticker?.removeCallbacksAndMessages(null)
                DlNotify.cancelProgress(ctx)
                if (p != null) j.jobFinished(p, false)
            }
        }

        fun ended(w: Worker) {
            synchronized(workers) { if (workers[w.d.id] === w) workers.remove(w.d.id) }
            io.execute { pump(w.ctx) }
        }

        private fun tick() {
            val list = synchronized(workers) { workers.values.toList() }
            list.forEach { it.checkpoint(); it.measure(); it.watch() }
            val torrents = Torrents.tick(app)
            val j = job ?: return
            if (list.isEmpty() && !Torrents.busy(app)) { io.execute { pump(app) }; return }
            DlNotify.progress(j, list.map { it.d } + torrents, params)
        }
    }

    // ------------------------------------------------------------------ one download

    internal class Worker(val ctx: Context, val d: Dl) : Thread("dl-${d.id}") {
        companion object {
            const val PAUSE = 1
            const val SYSTEM = 2
            const val CANCEL = 3
            private const val OK = 0
            private const val RESTART = 1
            private const val FALLBACK = 2
            private const val FATAL = 3
            private const val TRIES = 6
            /** A connection that sends nothing for this long is replaced; the new one continues at the same byte. */
            private const val STALL = 10_000L
            /** A planned download fails for a lost network or a busy server only after this long without any byte. */
            private const val LOST_LIMIT = 30 * 60_000L
            private const val BUSY_LIMIT = 5 * 60_000L
            /** 1, 2, 4, 8, then 10 s. */
            private fun backoff(attempt: Int) = (1000L shl (attempt - 1).coerceIn(0, 4)).coerceAtMost(10_000L)
        }

        @Volatile var stopReason = 0
        @Volatile private var channel: FileChannel? = null
        private val conns = Collections.synchronizedSet(HashSet<HttpURLConnection>())
        /** Connections whose body is being read, with the uptime of their last byte. */
        private val live = ConcurrentHashMap<HttpURLConnection, Long>()
        private var lastBytes = d.done()
        private var lastAt = SystemClock.elapsedRealtime()

        private class Halt : Exception()
        private class HttpError(val code: Int) : IOException("Server error $code")
        private class Busy(code: Int) : IOException("Server busy ($code)")
        /** Trying again cannot help: the disk is full, or the redirects make no sense. */
        private class Final(msg: String) : IOException(msg)
        private class Round { val state = AtomicInteger(OK); @Volatile var error: Exception? = null }

        fun halt(reason: Int) {
            stopReason = reason
            synchronized(conns) { conns.toList() }.forEach { try { it.disconnect() } catch (e: Exception) {} }
            interrupt()
        }

        /** Flush, then record only offsets whose bytes are on disk. */
        fun checkpoint() {
            val ch = channel ?: return
            val positions = synchronized(d.segs) { LongArray(d.segs.size) { d.segs[it].pos } }
            try { ch.force(false) } catch (e: Exception) { return }
            save(ctx, d, positions)
        }

        fun measure() {
            val now = SystemClock.elapsedRealtime()
            val b = d.done()
            val dt = (now - lastAt).coerceAtLeast(1)
            val inst = (b - lastBytes).coerceAtLeast(0) * 1000 / dt
            d.speed = if (d.speed == 0L) inst else (d.speed * 6 + inst * 4) / 10
            lastBytes = b; lastAt = now
        }

        /**
         * Closes connections that went silent; their thread then asks for the rest on a new one. Without ranges that
         * would mean byte 0 again, so there only the read timeout counts.
         */
        fun watch() {
            if (!d.ranges) return
            val now = SystemClock.uptimeMillis()
            for ((c, at) in live) if (now - at > STALL && live.remove(c) != null) try { c.disconnect() } catch (e: Exception) {}
        }

        /** Waits; false when the download or the round [r] was stopped meanwhile. */
        private fun nap(ms: Long, r: Round? = null): Boolean {
            val end = SystemClock.uptimeMillis() + ms
            while (stopReason == 0 && (r == null || r.state.get() == OK)) {
                val left = end - SystemClock.uptimeMillis()
                if (left <= 0) return true
                try { sleep(left.coerceAtMost(100)) } catch (e: InterruptedException) { return false }
            }
            return false
        }

        override fun run() {
            d.error = ""
            d.heard = SystemClock.uptimeMillis()
            try {
                download()
                if (stopReason == 0) {
                    publish(ctx, d)
                    d.status = DONE; d.finished = System.currentTimeMillis(); d.speed = 0; d.cookie = ""
                    save(ctx, d)
                    DlNotify.done(ctx, d)
                }
            } catch (e: Exception) {
                if (stopReason == 0) {
                    Log.w(TAG, "download ${d.id} failed: ${if (d.incognito) e.javaClass.simpleName else e}")
                    checkpoint()
                    d.status = FAILED; d.speed = 0
                    d.error = when (e) {
                        is HttpError -> "Server error ${e.code}"
                        is java.net.UnknownHostException -> "No connection"
                        is java.net.SocketTimeoutException -> "Connection timed out"
                        else -> e.message ?: "Download failed"
                    }
                    save(ctx, d)
                    DlNotify.failed(ctx, d)
                }
            } finally {
                try { channel?.close() } catch (e: Exception) {}
                channel = null
                when (stopReason) {
                    PAUSE -> { d.status = PAUSED; d.speed = 0; checkpoint(); save(ctx, d) }
                    SYSTEM -> { d.status = QUEUED; d.speed = 0; save(ctx, d) }
                    CANCEL -> forget(ctx, d)
                }
                Engine.ended(this)
            }
        }

        private fun download() {
            val part = partFile(ctx, d.id)
            RandomAccessFile(part, "rw").use { raf ->
                channel = raf.channel
                try { body(raf) } finally { checkpoint() }
            }
            channel = null
        }

        private fun body(raf: RandomAccessFile) {
                if (!d.planned) raf.setLength(0)
                var fallback = false
                while (true) {
                    if (stopReason != 0) return
                    var first: HttpURLConnection? = null
                    if (!d.planned) first = probe()
                    val pending = synchronized(d.segs) { d.segs.filter { !it.done } }
                    if (pending.isEmpty()) { first?.disconnect(); break }
                    val r = round(pending, first, fallback)
                    if (stopReason != 0) return
                    when (r.state.get()) {
                        RESTART -> {
                            d.restarts++
                            if (d.restarts > 3) throw IOException("The file changed on the server")
                            synchronized(d.segs) { d.segs.clear() }
                            d.planned = false
                            raf.setLength(0)
                            save(ctx, d)
                        }
                        FALLBACK -> fallback = true
                        FATAL -> throw r.error ?: IOException("Download failed")
                    }
                }
                if (d.total >= 0 && raf.length() < d.total) throw IOException("Incomplete file")
                if (d.total < 0) d.total = raf.length()
        }

        /** First request: learns length, range support, validators and the file name. */
        private fun probe(): HttpURLConnection {
            var lost = 0
            fun ask(): HttpURLConnection {
                while (true) {
                    try { return connect("bytes=0-", null) }
                    catch (e: IOException) {
                        if (e is Final || stopReason != 0 || ++lost >= TRIES || !nap(backoff(lost))) throw e
                    }
                }
            }
            var c = ask()
            var code = c.responseCode
            // Rate limited or busy: wait (Retry-After, at most 30 s) and ask again, up to 4 times.
            var tries = 0
            while ((code == 429 || code == 503) && tries < 4 && stopReason == 0) {
                val wait = (c.getHeaderField("Retry-After")?.trim()?.toLongOrNull() ?: (2L shl tries)).coerceIn(1, 30)
                c.disconnect()
                if (!nap(wait * 1000)) throw IOException("stopped")
                tries++
                c = ask()
                code = c.responseCode
            }
            // A used one-time link (the WebView's own request was the first) or an ended session: a page instead of
            // the file. Its page is opened once more, as on a reload; a page is never saved as the file.
            var reopened = false
            while (isPage(c)) {
                val head = ByteArray(1024)
                var n = 0
                try { c.inputStream.let { s -> while (n < head.size) { val k = s.read(head, n, head.size - n); if (k < 0) break; n += k } } }
                finally { conns.remove(c); c.disconnect() }
                if (!WebRules.startsPage(head.copyOf(n))) labelled = true // a file with the wrong label
                else if (reopened) throw Final("The site sent a web page instead of the file")
                else { reopened = true; openPageAgain() }
                if (stopReason != 0) throw Halt()
                c = ask()
                code = c.responseCode
            }
            when (code) {
                206 -> {
                    d.ranges = true
                    d.total = contentRange(c)?.third ?: -1
                }
                200 -> { d.ranges = false; d.total = c.contentLengthLong }
                else -> { c.disconnect(); throw HttpError(code) }
            }
            d.etag = c.getHeaderField("ETag") ?: ""
            d.lastMod = c.getHeaderField("Last-Modified") ?: ""
            d.insecure = d.insecure || c.url.protocol == "http"
            dispositionName(c.getHeaderField("Content-Disposition"))?.let { d.name = sanitize(it) }
            val type = c.contentType?.substringBefore(';')?.trim() ?: ""
            if (d.mime.isBlank() || d.mime == "application/octet-stream") if (type.isNotBlank()) d.mime = type
            if (!d.name.contains('.')) MimeTypeMap.getSingleton().getExtensionFromMimeType(d.mime)?.let { d.name = sanitize("${d.name}.$it") }
            val n = if (d.ranges && d.total >= SPLIT_MIN) Prefs(ctx).dlConnections.coerceIn(1, 8) else 1
            synchronized(d.segs) {
                d.segs.clear()
                when {
                    d.total < 0 -> d.segs.add(Seg(0, -1, 0))
                    d.total == 0L -> {}
                    else -> {
                        val size = d.total / n
                        for (i in 0 until n) {
                            val s = i * size
                            val e = if (i == n - 1) d.total - 1 else s + size - 1
                            d.segs.add(Seg(s, e, s))
                        }
                    }
                }
            }
            d.planned = true
            save(ctx, d)
            return c
        }

        private fun round(pending: List<Seg>, first: HttpURLConnection?, fallback: Boolean): Round {
            val r = Round()
            val firstSeg = if (first != null) pending.firstOrNull { it.start == 0L && it.pos == 0L } else null
            if (first != null && firstSeg == null) first.disconnect()
            if (fallback || pending.size == 1) {
                for (s in pending) {
                    if (r.state.get() != OK || stopReason != 0) break
                    seg(s, if (s === firstSeg) first else null, extra = false, r = r)
                }
            } else {
                val threads = pending.map { s ->
                    thread(name = "dl-${d.id}-${s.start}") { seg(s, if (s === firstSeg) first else null, extra = s.start > 0, r = r) }
                }
                threads.forEach { t -> while (t.isAlive) try { t.join() } catch (e: InterruptedException) { /* halt() interrupts this thread */ } }
            }
            return r
        }

        private fun signal(r: Round, state: Int, e: Exception? = null) {
            if (r.state.compareAndSet(OK, state)) {
                r.error = e
                synchronized(conns) { conns.toList() }.forEach { try { it.disconnect() } catch (x: Exception) {} }
            }
        }

        private fun seg(s: Seg, conn0: HttpURLConnection?, extra: Boolean, r: Round) {
            var attempts = 0
            var conn = conn0
            while (!s.done && r.state.get() == OK && stopReason == 0) {
                val before = s.pos
                try {
                    val checked = conn != null
                    val c = conn ?: connect("bytes=${s.pos}-" + (if (s.end >= 0) "${s.end}" else ""), ifRange())
                    conn = null
                    conns.add(c)
                    try {
                        if (!checked) {
                            val code = c.responseCode
                            when {
                                code == 206 -> {
                                    val cr = contentRange(c)
                                    if (cr == null || cr.first != s.pos || (d.total >= 0 && cr.third >= 0 && cr.third != d.total)) { signal(r, RESTART); return }
                                }
                                code == 200 -> if (!(s.pos == 0L && synchronized(d.segs) { d.segs.size } == 1) || isPage(c)) { signal(r, RESTART); return }
                                code == 416 -> { signal(r, RESTART); return }
                                extra && (code == 403 || code == 429 || code == 503) -> { signal(r, FALLBACK); return }
                                // Busy or flaky server: retried with backoff below, not a hard failure.
                                code == 408 || code == 429 || code >= 500 -> throw Busy(code)
                                else -> throw HttpError(code)
                            }
                        }
                        live[c] = SystemClock.uptimeMillis()
                        pump(c, s, r)
                        if (stopReason != 0 || r.state.get() != OK) return
                        if (!s.done) {
                            if (s.end < 0) { s.end = s.pos - 1; d.total = s.pos }
                            else throw IOException("Connection closed early")
                        }
                    } finally {
                        live.remove(c)
                        conns.remove(c)
                        try { c.disconnect() } catch (e: Exception) {}
                    }
                } catch (e: Exception) {
                    if (stopReason != 0 || r.state.get() != OK) return
                    if (e is HttpError || e is Final) { signal(r, FATAL, e); return }
                    val moved = s.pos > before
                    attempts = if (moved) 0 else attempts + 1
                    // Other connections may still be fine, so the whole download decides, not this one.
                    val silent = SystemClock.uptimeMillis() - d.heard
                    if (attempts >= TRIES && silent > (if (e is Busy) BUSY_LIMIT else LOST_LIMIT)) { signal(r, FATAL, e); return }
                    if (!nap(if (moved && e !is Busy) 250L else backoff(attempts), r)) return
                }
            }
        }

        private fun pump(c: HttpURLConnection, s: Seg, r: Round) {
            val ch = channel ?: throw IOException("closed")
            val buf = ByteArray(64 * 1024)
            val pace = Pace(SystemClock.uptimeMillis())
            c.inputStream.use { ins ->
                while (stopReason == 0 && r.state.get() == OK) {
                    val want = if (s.end >= 0) minOf(buf.size.toLong(), s.end - s.pos + 1).toInt() else buf.size
                    if (want <= 0) return
                    val n = ins.read(buf, 0, want)
                    if (n < 0) return
                    val bb = ByteBuffer.wrap(buf, 0, n)
                    var p = s.pos
                    try { while (bb.hasRemaining()) p += ch.write(bb, p) }
                    catch (e: IOException) { throw Final("Cannot write the file: ${e.message}") }
                    s.pos += n
                    val now = SystemClock.uptimeMillis()
                    d.heard = now
                    live.computeIfPresent(c) { _, _ -> now }
                    if (pace.crawls(now, n) && d.ranges) throw IOException("The connection became too slow")
                }
            }
        }

        /** The server calls this file a web page, but it is none. */
        @Volatile private var labelled = false

        private fun isPage(c: HttpURLConnection) = !labelled && c.responseCode == 200 && dispositionName(c.getHeaderField("Content-Disposition")) == null &&
            WebRules.pageInsteadOfFile(c.contentType, d.name)

        private fun openPageAgain() {
            val at = WebRules.parse(d.referer) ?: return
            if (at.origin != WebRules.parse(d.url)?.origin) return
            try {
                val c = connect(null, null, d.referer)
                conns.add(c)
                try { c.inputStream.use { WebRules.drain(it) } } finally { conns.remove(c); c.disconnect() }
            } catch (e: IOException) { if (stopReason != 0) throw e }
        }

        private fun ifRange(): String? = when {
            d.etag.isNotEmpty() && !d.etag.startsWith("W/") -> d.etag
            d.lastMod.isNotEmpty() -> d.lastMod
            else -> null
        }

        /**
         * Opens [d.url] following up to 8 redirects (also between http and https). The cookie taken from the tab only goes to
         * the first address (or its https twin); other hops get what the cookie store has for them, when it is the right one.
         */
        private fun connect(range: String?, ifRange: String?, address: String = d.url): HttpURLConnection {
            var u = URL(address)
            val first = WebRules.parse(d.url)
            var hops = 0
            while (true) {
                val c = (u.openConnection() as HttpURLConnection).apply {
                    instanceFollowRedirects = false
                    connectTimeout = 20_000
                    readTimeout = 30_000
                    setRequestProperty("User-Agent", d.ua)
                    setRequestProperty("Accept-Encoding", "identity")
                    val at = WebRules.parse(u.toString())
                    val own = first != null && at != null && (at.origin == first.origin || at.host == first.host && first.scheme == "http" && first.port == 80 && at.scheme == "https" && at.port == 443)
                    val cookie = if (own) d.cookie else if (d.jar) try { CookieManager.getInstance().getCookie(u.toString()).orEmpty() } catch (e: Exception) { "" } else ""
                    if (cookie.isNotEmpty()) setRequestProperty("Cookie", cookie)
                    WebRules.referer(d.referer, u.toString()).takeIf { it.isNotEmpty() }?.let { setRequestProperty("Referer", it) }
                    if (range != null) setRequestProperty("Range", range)
                    if (ifRange != null) setRequestProperty("If-Range", ifRange)
                }
                conns.add(c)
                val code = try { c.responseCode } catch (e: Exception) { conns.remove(c); c.disconnect(); throw e }
                conns.remove(c)
                if (code in 300..399 && code != 304) {
                    val loc = c.getHeaderField("Location") ?: return c
                    c.disconnect()
                    if (++hops > 8) throw Final("Too many redirects")
                    u = URL(u, loc)
                    if (u.protocol != "http" && u.protocol != "https") throw Final("Bad redirect")
                    if (stopReason != 0) throw Halt()
                    continue
                }
                return c
            }
        }

        /** start, end, total (-1 when "*") from Content-Range. */
        private fun contentRange(c: HttpURLConnection): Triple<Long, Long, Long>? {
            val m = Regex("""bytes\s+(\d+)-(\d+)/(\d+|\*)""").find(c.getHeaderField("Content-Range") ?: return null) ?: return null
            return Triple(m.groupValues[1].toLong(), m.groupValues[2].toLong(), m.groupValues[3].toLongOrNull() ?: -1)
        }
    }

    // ------------------------------------------------------------------ finishing

    /** Copies the finished `.part` into the public Downloads folder, then deletes it. */
    internal fun publish(ctx: Context, d: Dl) {
        val part = partFile(ctx, d.id)
        val mime = mimeOf(d.name, d.mime)
        if (d.hidden) {
            val dir = privateDir(ctx).apply { mkdirs() }
            val f = unique(dir, d.name)
            if (!part.renameTo(f)) part.inputStream().use { i -> f.outputStream().use { o -> i.copyTo(o, 256 * 1024) } }
            d.name = f.name
            d.path = f.path
        } else if (Build.VERSION.SDK_INT >= 29) {
            val cr = ctx.contentResolver
            val cv = ContentValues().apply {
                put(MediaStore.Downloads.DISPLAY_NAME, d.name)
                put(MediaStore.Downloads.MIME_TYPE, mime)
                put(MediaStore.Downloads.RELATIVE_PATH, Environment.DIRECTORY_DOWNLOADS)
                put(MediaStore.Downloads.IS_PENDING, 1)
            }
            val uri = cr.insert(MediaStore.Downloads.EXTERNAL_CONTENT_URI, cv) ?: throw IOException("Cannot save to Downloads")
            try {
                (cr.openOutputStream(uri) ?: throw IOException("Cannot write to Downloads")).use { o -> part.inputStream().use { it.copyTo(o, 256 * 1024) } }
                cr.update(uri, ContentValues().apply { put(MediaStore.Downloads.IS_PENDING, 0) }, null, null)
            } catch (e: Exception) {
                try { cr.delete(uri, null, null) } catch (x: Exception) {}
                throw e
            }
            try {
                cr.query(uri, arrayOf(MediaStore.Downloads.DISPLAY_NAME), null, null, null)?.use { c -> if (c.moveToFirst()) c.getString(0)?.let { d.name = it } }
            } catch (e: Exception) {}
            d.uri = uri.toString()
        } else {
            val granted = ctx.checkSelfPermission(Manifest.permission.WRITE_EXTERNAL_STORAGE) == PackageManager.PERMISSION_GRANTED
            @Suppress("DEPRECATION")
            val dir = (if (granted) Environment.getExternalStoragePublicDirectory(Environment.DIRECTORY_DOWNLOADS)
                else ctx.getExternalFilesDir(Environment.DIRECTORY_DOWNLOADS)) ?: File(ctx.filesDir, "downloads")
            dir.mkdirs()
            val f = unique(dir, d.name)
            if (!part.renameTo(f)) part.inputStream().use { i -> f.outputStream().use { o -> i.copyTo(o, 256 * 1024) } }
            d.name = f.name
            d.path = f.path
            MediaScannerConnection.scanFile(ctx, arrayOf(f.path), arrayOf(mime), null)
        }
        part.delete()
    }

    private fun unique(dir: File, name: String): File {
        var f = File(dir, name)
        if (!f.exists()) return f
        val base = name.substringBeforeLast('.', name)
        val ext = if (name.contains('.')) "." + name.substringAfterLast('.') else ""
        var i = 1
        while (f.exists()) f = File(dir, "$base ($i)$ext").also { i++ }
        return f
    }

    /** A file written by this or the incognito process (data: or blob:) becomes a finished download. */
    internal fun adopt(ctx: Context, id: Long, name: String, mime: String, url: String, incognito: Boolean = Profile.incognitoProcess) {
        if (!isMainProcess(ctx)) {
            ctx.sendBroadcast(Intent(ctx, DownloadReceiver::class.java).setAction(ACTION_ADOPT)
                .putExtra("id", id).putExtra("name", name).putExtra("mime", mime).putExtra("url", if (incognito) "" else url).putExtra("incognito", incognito))
            return
        }
        io.execute {
            ensure(ctx)
            val part = partFile(ctx, id)
            if (!part.isFile) return@execute
            val d = Dl(id, url).apply {
                this.name = sanitize(name); this.mime = mime; this.incognito = incognito; hidden = keepPrivate(ctx, incognito); total = part.length(); planned = true
                created = System.currentTimeMillis(); status = RUNNING
            }
            items[id] = d
            try {
                publish(ctx, d)
                d.status = DONE; d.finished = System.currentTimeMillis()
                save(ctx, d)
                DlNotify.done(ctx, d)
            } catch (e: Exception) {
                d.status = FAILED; d.error = e.message ?: "Cannot save"
                forget(ctx, d)
                toast(ctx, "Download failed: ${d.error}")
            }
        }
    }

    private fun saveData(ctx: Context, url: String, name: String) {
        val comma = url.indexOf(',')
        if (comma < 0) throw IOException("Bad data link")
        val meta = url.substring(5, comma)
        val payload = url.substring(comma + 1)
        val bytes = if (meta.endsWith(";base64", true)) Base64.decode(payload, Base64.DEFAULT)
            else URLDecoder.decode(payload.replace("+", "%2B"), "UTF-8").toByteArray()
        val mime = meta.substringBefore(';').ifBlank { "text/plain" }
        val id = newId()
        partFile(ctx, id).writeBytes(bytes)
        adopt(ctx, id, name, mime, "data:$mime")
    }

    // ------------------------------------------------------------------ blob: downloads

    private val blobTokens = ConcurrentHashMap<String, String>()

    private fun blobJs(url: String, token: String, name: String, mime: String): String {
        fun q(s: String) = JSONObject.quote(s)
        // Chunks of 3 * 174762 bytes: a multiple of 3, so every chunk is valid base64 on its own.
        return """(function(u,t,n,m){var B=window.__ferrowDl;if(!B)return;
fetch(u).then(function(r){return r.blob()}).then(function(b){
var id=B.begin(t,n,m||b.type||'',b.size);if(id<0)return;id=t;var CH=524286,off=0;
function next(){if(off>=b.size){B.end(id);return;}var fr=new FileReader();
fr.onload=function(){var s=fr.result;B.chunk(id,s.substring(s.indexOf(',')+1));off+=CH;next();};
fr.onerror=function(){B.fail(id,'read error')};fr.readAsDataURL(b.slice(off,off+CH));}
next();}).catch(function(e){B.fail(t,String(e))});})(${q(url)},${q(token)},${q(name)},${q(mime)});"""
    }

    /** Page side of a `blob:` download. Accepts data only for a token Ferrow issued for that download. */
    private class BlobBridge(private val ctx: Context) {
        private class Open(val id: Long, val name: String, val mime: String, val url: String, val out: FileOutputStream) { var size = 0L }
        private val open = ConcurrentHashMap<String, Open>() // by the one-time token, not the guessable id

        @JavascriptInterface
        fun begin(token: String, name: String, mime: String, size: Double): Long {
            val url = blobTokens.remove(token) ?: return -1
            if (size > BLOB_MAX) { toast(ctx, "File is too big (more than 100 MB)"); return -1 }
            val id = newId()
            open[token] = Open(id, name, mime, url, FileOutputStream(partFile(ctx, id)))
            return id
        }

        @JavascriptInterface
        fun chunk(token: String, b64: String) {
            val o = open[token] ?: return
            try {
                val bytes = Base64.decode(b64, Base64.DEFAULT)
                o.size += bytes.size
                if (o.size > BLOB_MAX) { abort(o, "File is too big (more than 100 MB)"); return }
                o.out.write(bytes)
            } catch (e: Exception) { abort(o, "Download failed") }
        }

        @JavascriptInterface
        fun end(token: String) {
            val o = open.remove(token) ?: return
            try { o.out.fd.sync(); o.out.close() } catch (e: Exception) {}
            adopt(ctx, o.id, o.name, o.mime, o.url)
        }

        @JavascriptInterface
        fun fail(token: String, msg: String) {
            open[token]?.let { abort(it, "Download failed") } ?: toast(ctx, "Download failed")
        }

        private fun abort(o: Open, msg: String) {
            open.values.remove(o)
            try { o.out.close() } catch (e: Exception) {}
            partFile(ctx, o.id).delete()
            toast(ctx, msg)
        }
    }

    // ------------------------------------------------------------------ helpers

    /** Can this app write into the public Downloads folder with plain files (torrents need that)? */
    fun mayWrite(ctx: Context) = Build.VERSION.SDK_INT >= 30 || ctx.checkSelfPermission(Manifest.permission.WRITE_EXTERNAL_STORAGE) == PackageManager.PERMISSION_GRANTED

    private fun askPermissions(act: Activity) {
        val sp = act.getSharedPreferences("downloads", Context.MODE_PRIVATE)
        val want = ArrayList<String>()
        if (Build.VERSION.SDK_INT >= 33 && act.checkSelfPermission(Manifest.permission.POST_NOTIFICATIONS) != PackageManager.PERMISSION_GRANTED
            && !sp.getBoolean("askedNotify", false)) {
            want.add(Manifest.permission.POST_NOTIFICATIONS); sp.edit().putBoolean("askedNotify", true).apply()
        }
        if (Build.VERSION.SDK_INT < 29 && act.checkSelfPermission(Manifest.permission.WRITE_EXTERNAL_STORAGE) != PackageManager.PERMISSION_GRANTED
            && !sp.getBoolean("askedStorage", false)) {
            want.add(Manifest.permission.WRITE_EXTERNAL_STORAGE); sp.edit().putBoolean("askedStorage", true).apply()
        }
        if (want.isNotEmpty()) try { act.requestPermissions(want.toTypedArray(), REQ_PERMISSION) } catch (e: Exception) {}
    }

    /** Notice bar of the open screen; a system toast only when no screen of Ferrow is open. */
    internal fun toast(ctx: Context, msg: String) = main.post { if (!Notice.onScreen(msg)) Toast.makeText(ctx.applicationContext, msg, Toast.LENGTH_SHORT).show() }

    fun mimeOf(name: String, mime: String): String {
        val ext = name.substringAfterLast('.', "").lowercase()
        return MimeTypeMap.getSingleton().getMimeTypeFromExtension(ext) ?: mime.ifBlank { "application/octet-stream" }
    }

    private val GENERIC_MIME = setOf("application/octet-stream", "binary/octet-stream", "application/force-download", "application/x-download", "application/download")
    /** Address endings of scripts and pages, never the type of the file they send. */
    private val PAGE_EXT = setOf("php", "asp", "aspx", "jsp", "cgi", "html", "htm", "do")

    fun fileName(url: String, disposition: String?, mime: String?): String {
        dispositionName(disposition)?.let { return sanitize(it) }
        if (url.startsWith("data:") || url.startsWith("blob:")) {
            val ext = MimeTypeMap.getSingleton().getExtensionFromMimeType(mime ?: "") ?: "bin"
            return "download.$ext"
        }
        // A type that says nothing must not turn movie.mkv into movie.bin (guessFileName does that).
        val guess = URLUtil.guessFileName(url, disposition, mime)
        val generic = mime.isNullOrBlank() || mime.substringBefore(';').trim().lowercase() in GENERIC_MIME || guess.endsWith(".bin")
        val last = if (generic) android.net.Uri.parse(url).lastPathSegment.orEmpty() else ""
        if (last.substringAfterLast('.', "").let { it.length in 2..5 && it.all(Char::isLetterOrDigit) && it.any(Char::isLetter) } && last.lowercase().substringAfterLast('.') !in PAGE_EXT) return sanitize(last)
        return sanitize(guess)
    }

    /** File name from Content-Disposition; `filename*` (RFC 5987) wins over `filename`. */
    fun dispositionName(cd: String?): String? {
        if (cd.isNullOrBlank()) return null
        Regex("""filename\*\s*=\s*([^']*)'[^']*'([^;]+)""", RegexOption.IGNORE_CASE).find(cd)?.let {
            val cs = it.groupValues[1].trim().ifBlank { "UTF-8" }
            try { return URLDecoder.decode(it.groupValues[2].trim().trim('"').replace("+", "%2B"), cs) } catch (e: Exception) {}
        }
        Regex("""filename\s*=\s*"([^"]*)"""", RegexOption.IGNORE_CASE).find(cd)?.let { return it.groupValues[1].takeIf { n -> n.isNotBlank() } }
        Regex("""filename\s*=\s*([^;]+)""", RegexOption.IGNORE_CASE).find(cd)?.let { return it.groupValues[1].trim().takeIf { n -> n.isNotBlank() } }
        return null
    }

    fun sanitize(raw: String): String = WebRules.fileName(raw)
}

/**
 * Speed of one download connection (same rule as `Pace` in `core/src/download.rs`). A connection that was fast and
 * then drops to almost nothing is replaced; one that was slow from its start is left alone, so a slow network causes
 * no reconnects.
 */
internal class Pace(private var since: Long) {
    private var bytes = 0L
    private var best = 0L
    private var slow = 0

    /** Counts [n] more bytes at [now] (ms); true when the connection crawls. */
    fun crawls(now: Long, n: Int): Boolean {
        bytes += n
        val dt = now - since
        if (dt < 4_000) return false
        val speed = bytes * 1000 / dt
        best = maxOf(best, speed)
        slow = if (speed < 8 * 1024 && best >= 64 * 1024) slow + 1 else 0
        since = now
        bytes = 0
        return slow >= 3
    }
}
