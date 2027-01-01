package com.erdevirlabs.ferrow

import android.app.Activity
import android.content.Context
import android.content.Intent
import android.media.MediaScannerConnection
import android.net.Uri
import android.os.Environment
import android.util.Log
import android.webkit.CookieManager
import org.json.JSONArray
import org.json.JSONObject
import java.io.File
import java.io.InputStream
import java.net.HttpURLConnection
import java.net.URL
import java.security.SecureRandom
import kotlin.concurrent.thread

/**
 * Torrents: magnet links and `.torrent` files (engine: `ferrow_core::torrent` in libferrow.so). They are rows of the
 * normal download list ([Downloads.Item] with a hash and a negative id) and run inside the same job ([DownloadJob]):
 * without it the engine is held. Main process only; other processes hand links over by starting [TorrentActivity].
 *
 * Files go straight into the public Downloads folder. An incognito torrent is never written to the state folder, its
 * files stay in [Downloads.privateDir] and turn into private downloads when it is done; unfinished ones are gone with the app.
 */
object Torrents {
    private const val TAG = "FerrowTorrent"
    const val MAX_FILE = 32 shl 20
    const val EXTRA_FILE = "file"
    const val EXTRA_INCOGNITO = "incognito"
    private const val PREF_SHARE = "torrentShare"

    @Volatile private var ready = false

    private fun state(ctx: Context) = File(ctx.filesDir, "torrents")
    private fun privateRoot(ctx: Context) = File(Downloads.privateDir(ctx), ".torrents")

    private fun raw(op: String, vararg args: Pair<String, Any?>): JSONObject {
        val o = JSONObject().put("op", op)
        for ((k, v) in args) o.put(k, v ?: JSONObject.NULL)
        return JSONObject(Native.torrent(o.toString()))
    }

    /** Loads the engine once; false in other processes. [create] = also when there never was a torrent. */
    private fun ensure(ctx: Context, create: Boolean = false): Boolean {
        if (ready) return true
        if (!Downloads.isMainProcess(ctx) || !create && state(ctx).list().isNullOrEmpty()) return false
        synchronized(this) {
            if (ready) return true
            val app = ctx.applicationContext
            if (!Native.torrentTls(app)) Log.w(TAG, "no certificate checks: https trackers will not work")
            // A new process has no incognito torrents: what the last one left unfinished goes.
            privateRoot(app).deleteRecursively()
            configure(app)
            ready = true
        }
        return true
    }

    private fun configure(ctx: Context) {
        raw("init", "state" to state(ctx).path, "dir" to folder(ctx).path, "cfg" to JSONObject().put("ratio", if (share(ctx)) 1.0 else 0.0))
    }

    private fun sp(ctx: Context) = ctx.getSharedPreferences("downloads", Context.MODE_PRIVATE)
    /** Share finished torrents until as much went out as came in. Off by default: it costs battery and data. */
    fun share(ctx: Context) = sp(ctx).getBoolean(PREF_SHARE, false)
    fun setShare(ctx: Context, on: Boolean) {
        sp(ctx).edit().putBoolean(PREF_SHARE, on).apply()
        if (ready) configure(ctx.applicationContext)
    }

    /** The public Downloads folder; Ferrow's own folder on the shared storage when that one cannot be written. */
    fun folder(ctx: Context): File {
        @Suppress("DEPRECATION") val pub = Environment.getExternalStoragePublicDirectory(Environment.DIRECTORY_DOWNLOADS)
        val ok = Downloads.mayWrite(ctx) && try {
            pub.mkdirs()
            val probe = File(pub, ".ferrow-${System.nanoTime()}")
            probe.createNewFile() && probe.delete()
        } catch (e: Exception) { false }
        return if (ok) pub else ctx.getExternalFilesDir(Environment.DIRECTORY_DOWNLOADS) ?: File(ctx.filesDir, "downloads").apply { mkdirs() }
    }

    // ------------------------------------------------------------------ the list

    private fun idOf(hash: String) = -(hash.take(15).toLong(16) + 1)
    private val hashes = HashMap<Long, String>()

    private fun rows(): List<JSONObject> = HomeModel.objects(raw("list").opt("rows"))

    fun items(ctx: Context, hidden: Boolean): List<Downloads.Item> {
        if (!ensure(ctx)) return emptyList()
        return rows().filter { it.optString("kind") == "torrent" && it.optBoolean("incognito") == hidden }.map(::item)
    }

    private fun item(o: JSONObject): Downloads.Item {
        val hash = o.getString("hash")
        val id = idOf(hash)
        synchronized(hashes) { hashes[id] = hash }
        val state = o.getString("status")
        val peers = o.optInt("peers")
        val status = when (state) {
            "running", "checking" -> Downloads.RUNNING
            "paused" -> Downloads.PAUSED
            "failed" -> Downloads.FAILED
            "done", "seeding" -> Downloads.DONE
            else -> Downloads.QUEUED
        }
        val note = when (state) {
            "checking" -> if (o.isNull("filling")) "Checking files" else "Preparing storage"
            "running" -> if (peers == 0) "Looking for peers" else if (o.optBoolean("stalled")) "Nobody is sending right now" else if (peers == 1) "1 peer" else "$peers peers"
            "seeding" -> "Sharing"
            else -> ""
        }
        return Downloads.Item(id, o.getString("name"), o.optString("url"), status, o.optLong("done"), o.optLong("total"), o.optLong("created"), o.optLong("finished"),
            o.optLong("speed"), o.optString("error"), "", "", o.optString("path"), false, o.optBoolean("incognito"), o.optBoolean("incognito"),
            hash, o.optInt("chosen", 1), note, state == "seeding")
    }

    /** One file of a torrent. */
    class Part(val i: Int, val path: String, val size: Long, val wanted: Boolean, val have: Long) { val done get() = wanted && have >= size }

    /** [id] = the number of an opened torrent or null, then [hash]. */
    fun parts(add: Long?, hash: String = ""): List<Part> = HomeModel.objects(raw("files", "id" to (if (add != null) "a$add" else "t$hash")).opt("files"))
        .map { Part(it.getInt("i"), it.getString("path"), it.getLong("len"), it.optBoolean("wanted"), it.optLong("have")) }

    /** Number of the file that opening this row means. */
    fun fileOf(ctx: Context, item: Downloads.Item): Int? = if (!ensure(ctx)) null else if (item.file >= 0) item.file else parts(null, item.hash).firstOrNull { it.wanted }?.i

    fun path(ctx: Context, hash: String, file: Int): File? {
        if (!ensure(ctx) || !Regex("[0-9a-f]{40}").matches(hash)) return null
        return raw("path", "hash" to hash, "i" to file).optString("path").takeIf { it.isNotEmpty() && it != "null" }?.let { File(it) }?.takeIf { it.isFile }
    }

    /** An action on the row [id]; false when it is not a torrent. */
    fun act(ctx: Context, id: Long, op: String, delete: Boolean = false): Boolean {
        if (id >= 0) return false
        if (ensure(ctx)) synchronized(hashes) { hashes[id] }?.let { raw(op, "hash" to it, "delete" to delete) }
        return true
    }

    fun clearFinished(ctx: Context) { if (ensure(ctx)) raw("clear") }

    // ------------------------------------------------------------------ with the job

    /** Is there something to download, to share or to look up? */
    fun busy(ctx: Context) = ensure(ctx) && raw("status").optBoolean("pending")
    fun hold(ctx: Context, on: Boolean) { if (ensure(ctx)) raw("hold", "on" to on) }
    fun left(ctx: Context): Long = if (!ensure(ctx)) 0 else rows().filter { it.optString("status") in setOf("running", "queued") }.sumOf { (it.optLong("total") - it.optLong("done")).coerceAtLeast(0) }

    private fun row(i: Downloads.Item) = Downloads.Dl(i.id, "").apply {
        name = i.name; total = i.total; speed = i.speed; hidden = i.hidden; incognito = i.incognito
        segs.add(Downloads.Seg(0, i.total - 1, i.done))
    }

    /** Every second while the job runs: hands over what is done and returns what is running, for the notification. */
    internal fun tick(ctx: Context): List<Downloads.Dl> {
        if (!ensure(ctx)) return emptyList()
        val all = rows().filter { it.optString("kind") == "torrent" }.map(::item)
        val done = raw("finished").optJSONArray("finished") ?: JSONArray()
        for (n in 0 until done.length()) {
            val hash = done.getString(n)
            val it = all.firstOrNull { i -> i.hash == hash } ?: continue
            val files = raw("paths", "hash" to hash).getJSONArray("paths").let { a -> (0 until a.length()).map { File(a.getString(it)) } }
            if (it.hidden) {
                raw("remove", "hash" to hash, "delete" to false)
                Downloads.adoptPrivate(ctx, files)
            } else MediaScannerConnection.scanFile(ctx, files.map { f -> f.path }.toTypedArray(), null, null)
            DlNotify.done(ctx, row(it).apply { status = Downloads.DONE; name = it.name })
        }
        return all.filter { it.status == Downloads.RUNNING }.map(::row)
    }

    // ------------------------------------------------------------------ opening

    fun isFile(url: String, name: String, mime: String?) =
        (url.startsWith("http://") || url.startsWith("https://")) && (name.endsWith(".torrent", true) || mime?.substringBefore(';')?.trim()?.lowercase() == "application/x-bittorrent")

    fun isMagnet(s: String) = s.trimStart().startsWith("magnet:?", true)

    /** Shows the files of a magnet link; the user starts it there. */
    fun openLink(ctx: Context, link: String, incognito: Boolean) = open(ctx, Intent(ctx, TorrentActivity::class.java).setData(Uri.parse("magnet:" + link.trim().drop(7))), incognito)
    fun openFile(ctx: Context, uri: Uri, incognito: Boolean) = open(ctx, Intent(ctx, TorrentActivity::class.java).setData(uri).addFlags(Intent.FLAG_GRANT_READ_URI_PERMISSION), incognito)

    private fun open(ctx: Context, i: Intent, incognito: Boolean) {
        i.putExtra(EXTRA_INCOGNITO, incognito)
        if (ctx !is Activity) i.addFlags(Intent.FLAG_ACTIVITY_NEW_TASK)
        try { ctx.startActivity(i) } catch (e: Exception) { Log.w(TAG, "open: ${e.javaClass.simpleName}") }
    }

    private fun inbox(ctx: Context) = File(ctx.cacheDir, "torrent").apply { mkdirs() }

    /** Stores what [ins] gives for [take]; null when it is too big. */
    fun put(ctx: Context, ins: InputStream): File? {
        inbox(ctx).listFiles()?.filter { System.currentTimeMillis() - it.lastModified() > 3_600_000 }?.forEach { it.delete() }
        val f = File(inbox(ctx), ByteArray(12).also { SecureRandom().nextBytes(it) }.joinToString("") { "%02x".format(it) })
        var n = 0
        ins.use { i -> f.outputStream().use { o ->
            val buf = ByteArray(64 * 1024)
            while (true) { val r = i.read(buf); if (r < 0) break; n += r; if (n > MAX_FILE) break; o.write(buf, 0, r) }
        } }
        if (n > MAX_FILE) { f.delete(); return null }
        return f
    }

    /** Fetches a `.torrent` file with the page's sign-in and opens it; [plain] = download it as a file when that fails. */
    fun fetch(act: Activity, url: String, ua: String, referer: String?, plain: () -> Unit) {
        val app = act.applicationContext
        Downloads.toast(app, "Opening torrent…")
        thread(name = "torrent-file", isDaemon = true) {
            // The first byte of every torrent file: a dictionary.
            fun load(): File? {
                val f = try { get(url, ua, referer)?.let { put(app, it) } } catch (e: Exception) { null } ?: return null
                return if (f.inputStream().use { it.read() } == 'd'.code) f else { f.delete(); null }
            }
            // One-time links: the WebView used the first one, a new visit of the page allows the file again.
            val f = load() ?: referer?.takeIf { it.startsWith("http") && WebRules.parse(it)?.origin == WebRules.parse(url)?.origin }?.let { page ->
                try { get(page, ua, null)?.use { WebRules.drain(it) } } catch (e: Exception) {}
                load()
            }
            act.runOnUiThread {
                if (act.isFinishing) { f?.delete(); return@runOnUiThread }
                if (f != null) open(act, Intent(act, TorrentActivity::class.java).putExtra(EXTRA_FILE, f.name), Profile.incognitoProcess)
                else plain()
            }
        }
    }

    /** Follows redirects, also between http and https; every address gets its own cookies. */
    private fun get(url: String, ua: String, referer: String?): InputStream? {
        var u = URL(url)
        repeat(8) {
            if (u.protocol != "http" && u.protocol != "https") return null
            val c = (u.openConnection() as HttpURLConnection).apply {
                instanceFollowRedirects = false; connectTimeout = 15_000; readTimeout = 20_000
                setRequestProperty("User-Agent", ua)
                CookieManager.getInstance().getCookie(u.toString())?.let { setRequestProperty("Cookie", it) }
                WebRules.referer(referer, u.toString()).takeIf { it.isNotEmpty() }?.let { setRequestProperty("Referer", it) }
            }
            when (c.responseCode) {
                in 300..399 -> { val to = c.getHeaderField("Location"); c.disconnect(); u = URL(u, to ?: return null) }
                200 -> return c.inputStream
                else -> { c.disconnect(); return null }
            }
        }
        return null
    }

    /** Opens what [TorrentActivity] was started with: number of the opened torrent, or why not. Off the main thread. */
    fun take(ctx: Context, i: Intent): Pair<Long, String> {
        ensure(ctx, create = true)
        val incognito = i.getBooleanExtra(EXTRA_INCOGNITO, false)
        val uri = i.data
        val r = if (uri?.scheme.equals("magnet", true)) raw("addMagnet", "url" to uri.toString(), "incognito" to incognito) else {
            // Only a name in our own inbox: this screen is open to other apps.
            val f = i.getStringExtra(EXTRA_FILE)?.takeIf { Regex("[0-9a-f]{24}").matches(it) }?.let { File(inbox(ctx), it) }
                ?: uri?.takeIf { it.scheme == "content" }?.let { u -> try { ctx.contentResolver.openInputStream(u)?.let { put(ctx, it) } } catch (e: Exception) { null } }
                ?: return 0L to "This torrent file cannot be opened."
            try { raw("addFile", "path" to f.path, "incognito" to incognito) } finally { f.delete() }
        }
        return r.optLong("add") to r.optString("error")
    }

    /** The row of an opened torrent, or null when it is gone. */
    fun opened(add: Long): JSONObject? = rows().firstOrNull { it.optString("id") == "a$add" }
    fun drop(add: Long) { raw("drop", "add" to add) }

    /** Starts an opened torrent. Returns an error or "". */
    fun start(ctx: Context, add: Long, files: List<Int>, incognito: Boolean): String {
        val app = ctx.applicationContext
        val dir = if (incognito) File(privateRoot(app), "$add-${System.nanoTime()}").apply { mkdirs() } else folder(app)
        val err = raw("start", "add" to add, "files" to JSONArray(files), "dir" to dir.path).optString("error")
        if (err.isEmpty()) { Downloads.Engine.suppressSchedule = false; Downloads.schedule(app) }
        return err
    }
}
