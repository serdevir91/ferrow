package com.erdevirlabs.ferrow

import android.Manifest
import android.app.Activity
import android.content.ActivityNotFoundException
import android.content.ClipData
import android.content.ContentProvider
import android.content.ContentValues
import android.content.Context
import android.content.Intent
import android.database.Cursor
import android.database.MatrixCursor
import android.net.Uri
import android.os.ParcelFileDescriptor
import android.provider.MediaStore
import android.provider.OpenableColumns
import android.webkit.MimeTypeMap
import android.webkit.ValueCallback
import android.webkit.WebChromeClient
import java.io.File

/** What a page's file field accepts, without Android classes (unit tests). */
object FileTypes {
    /**
     * MIME types of an `accept` list; entries may hold several types separated by commas, and ".ext" goes through
     * [mimeOf]. Empty = any file, also when a type is unknown (better too many files than a hidden right one).
     */
    fun mimes(accept: List<String>, mimeOf: (String) -> String?): List<String> {
        val out = LinkedHashSet<String>()
        for (t in accept.flatMap { it.split(',') }.map { it.trim().lowercase() }.filter { it.isNotEmpty() }) {
            val m = if (t.startsWith(".")) mimeOf(t.drop(1)) else t
            if (m == null || m == "*/*" || !Regex("[a-z0-9.+-]+/([a-z0-9.+-]+|\\*)").matches(m)) return emptyList()
            out.add(m)
        }
        return out.toList()
    }

    fun images(mimes: List<String>) = mimes.any { it.startsWith("image/") }
    fun videos(mimes: List<String>) = mimes.any { it.startsWith("video/") }
}

/** Answers a page's file field: files from the system picker (several when the page allows it), or a new photo or video. */
class FilePicker(private val act: Activity, private val ui: Ui, private val runtime: RuntimeAsk, private val requestCode: Int, private val notice: (String) -> Unit) {
    private var callback: ValueCallback<Array<Uri>>? = null
    /** The file the camera app writes, while it is open. */
    private var capture: File? = null

    fun open(cb: ValueCallback<Array<Uri>>, params: WebChromeClient.FileChooserParams): Boolean {
        finish(null)
        callback = cb
        val mimes = FileTypes.mimes(params.acceptTypes.orEmpty().toList()) { MimeTypeMap.getSingleton().getMimeTypeFromExtension(it) }
        val many = params.mode == WebChromeClient.FileChooserParams.MODE_OPEN_MULTIPLE
        val photo = FileTypes.images(mimes); val video = FileTypes.videos(mimes)
        if (!photo && !video) { files(mimes, many); return true }
        if (params.isCaptureEnabled && photo != video) { camera(video); return true }
        val sh = Sheet(ui)
        var chosen = false
        sh.title("Add to the page", null, R.drawable.ic_add)
        fun choice(icon: Int, label: String, act: () -> Unit) = sh.item(icon, label) { chosen = true; sh.dismiss(); act() }
        if (photo) choice(R.drawable.ic_perm_camera, "Take a photo") { camera(false) }
        if (video) choice(R.drawable.ic_dl_play, "Record a video") { camera(true) }
        choice(R.drawable.ic_dl_file, if (many) "Choose files" else "Choose a file") { files(mimes, many) }
        sh.onDismiss = { if (!chosen) finish(null) }
        sh.show()
        return true
    }

    private fun files(mimes: List<String>, many: Boolean) {
        val i = Intent(Intent.ACTION_GET_CONTENT).addCategory(Intent.CATEGORY_OPENABLE).setType(mimes.singleOrNull() ?: "*/*")
        if (mimes.size > 1) i.putExtra(Intent.EXTRA_MIME_TYPES, mimes.toTypedArray())
        if (many) i.putExtra(Intent.EXTRA_ALLOW_MULTIPLE, true)
        launch(i, "No app to choose files with")
    }

    /** The manifest declares CAMERA (for web calls), so Android refuses the camera app until it is granted. */
    private fun camera(video: Boolean) = runtime.ask(listOf(Manifest.permission.CAMERA)) { ok ->
        if (!ok) { notice("Android does not let Ferrow use the camera. Change it in the app's Android settings"); finish(null); return@ask }
        val f = CaptureFiles.create(act, video)
        val uri = CaptureFiles.uri(act, f)
        capture = f
        launch(Intent(if (video) MediaStore.ACTION_VIDEO_CAPTURE else MediaStore.ACTION_IMAGE_CAPTURE).putExtra(MediaStore.EXTRA_OUTPUT, uri)
            .addFlags(Intent.FLAG_GRANT_WRITE_URI_PERMISSION or Intent.FLAG_GRANT_READ_URI_PERMISSION)
            .apply { clipData = ClipData.newRawUri("", uri) }, "No camera app found")
    }

    @Suppress("DEPRECATION")
    private fun launch(i: Intent, none: String) = try { act.startActivityForResult(i, requestCode) } catch (e: Exception) {
        notice(if (e is ActivityNotFoundException) none else "Could not be opened")
        finish(null)
    }

    /** From onActivityResult. */
    fun result(ok: Boolean, data: Intent?) {
        val shot = capture
        val uris = when {
            !ok -> null
            shot != null -> if (shot.length() > 0) arrayOf(CaptureFiles.uri(act, shot)) else data?.data?.let { arrayOf(it) }
            else -> data?.clipData?.let { c -> Array(c.itemCount) { c.getItemAt(it).uri } } ?: data?.data?.let { arrayOf(it) }
        }
        // Only what other apps handed over: a chosen "file" must never be one of Ferrow's own.
        finish(uris?.filter { it != null && it.scheme == "content" && (shot != null || it.authority?.startsWith(act.packageName) != true) }?.toTypedArray()?.takeIf { it.isNotEmpty() })
    }

    private fun finish(uris: Array<Uri>?) {
        capture = null
        val cb = callback ?: return
        callback = null
        cb.onReceiveValue(uris)
    }
}

/**
 * New photos and videos for file fields: `content://<package>.capture/<folder>/<file>` over the cache folder. Not
 * exported; the camera app gets the one address it writes. Incognito files are in a folder [Incognito] wipes.
 */
class CaptureFiles : ContentProvider() {
    override fun onCreate() = true

    private fun file(uri: Uri): File? {
        val dir = context?.cacheDir ?: return null
        val s = uri.pathSegments
        if (s.size != 2 || s[0] !in FOLDERS || !NAME.matches(s[1])) return null
        return File(File(dir, s[0]), s[1]).takeIf { it.isFile }
    }

    override fun openFile(uri: Uri, mode: String): ParcelFileDescriptor? =
        ParcelFileDescriptor.open(file(uri) ?: throw java.io.FileNotFoundException(uri.toString()), ParcelFileDescriptor.parseMode(mode))

    override fun query(uri: Uri, projection: Array<out String>?, selection: String?, args: Array<out String>?, sort: String?): Cursor? {
        val f = file(uri) ?: return null
        val cols = projection ?: arrayOf(OpenableColumns.DISPLAY_NAME, OpenableColumns.SIZE)
        return MatrixCursor(cols, 1).apply {
            addRow(cols.map { c -> when (c) { OpenableColumns.DISPLAY_NAME -> f.name; OpenableColumns.SIZE -> f.length(); else -> null } })
        }
    }

    override fun getType(uri: Uri): String? = file(uri)?.let { if (it.name.endsWith(".mp4")) "video/mp4" else "image/jpeg" }
    override fun insert(uri: Uri, values: ContentValues?): Uri? = null
    override fun delete(uri: Uri, selection: String?, args: Array<out String>?) = 0
    override fun update(uri: Uri, values: ContentValues?, selection: String?, args: Array<out String>?) = 0

    companion object {
        private const val INCOGNITO = "capture_incognito"
        private val FOLDERS = setOf("capture", INCOGNITO)
        private val NAME = Regex("[a-z]+_[0-9]+\\.(jpg|mp4)")

        /** An empty file for the camera app; files older than a day go. */
        fun create(ctx: Context, video: Boolean): File {
            val dir = File(ctx.cacheDir, if (Profile.incognitoProcess) INCOGNITO else "capture").apply { mkdirs() }
            dir.listFiles()?.filter { System.currentTimeMillis() - it.lastModified() > 86_400_000L }?.forEach { it.delete() }
            return File(dir, (if (video) "video_" else "photo_") + System.currentTimeMillis() + (if (video) ".mp4" else ".jpg")).apply { createNewFile() }
        }

        fun uri(ctx: Context, f: File): Uri = Uri.parse("content://${ctx.packageName}.capture/${f.parentFile!!.name}/${f.name}")
    }
}
