package com.erdevirlabs.ferrow

import android.content.Context
import android.util.Log
import java.io.File
import java.net.HttpURLConnection
import java.net.URL
import kotlin.concurrent.thread

/**
 * Filter lists: EasyList + EasyPrivacy are bundled (assets) so blocking works offline on first start.
 * uBlock Origin lists (uAssets) are only downloaded at runtime into filesDir/lists and refreshed every
 * [REFRESH_MS]; they are never shipped in the APK. Mirrors core/src/lists.rs.
 */
object Filters {
    private val REMOTE = listOf(
        "ubo-filters.txt" to "https://ublockorigin.github.io/uAssets/filters/filters.min.txt",
        "ubo-privacy.txt" to "https://ublockorigin.github.io/uAssets/filters/privacy.min.txt",
        "ubo-badware.txt" to "https://ublockorigin.github.io/uAssets/filters/badware.min.txt",
        "ubo-quick-fixes.txt" to "https://ublockorigin.github.io/uAssets/filters/quick-fixes.min.txt",
        "ubo-unbreak.txt" to "https://ublockorigin.github.io/uAssets/filters/unbreak.min.txt",
        "easylist.txt" to "https://easylist.to/easylist/easylist.txt",
        "easyprivacy.txt" to "https://easylist.to/easylist/easyprivacy.txt",
        // Video sites and Turkish sites; ad-block wall removal.
        "adguard-turkish.txt" to "https://filters.adtidy.org/extension/ublock/filters/13.txt",
        "antiadblock.txt" to "https://easylist-downloads.adblockplus.org/antiadblockfilters.txt",
    )
    /**
     * Scriptlets (`##+js`, e.g. hiding the blocker from ad-block walls) and `${'$'}redirect` stubs (no-op IMA/VAST so
     * video players skip pre-roll ads). Built from uBlock Origin (GPLv3) by scripts/make_resources.mjs and published
     * as a separate release asset; downloaded at runtime, never bundled.
     */
    private const val RESOURCES = "resources.json"
    private const val RESOURCES_URL = "https://raw.githubusercontent.com/serdevir91/ferrow/adblock-resources/resources.json"
    private val BUNDLED = listOf("easylist.txt", "easyprivacy.txt")
    private const val REFRESH_MS = 96L * 3600 * 1000

    @Volatile var ready = false
        private set
    @Volatile var info = ""
        private set
    /** Number of filter rules in the engine. */
    @Volatile var rules = 0
        private set
    /** When the newest list was downloaded (0 = only the bundled lists). */
    @Volatile var updatedAt = 0L
        private set

    /** Builds the engine from what is on disk, then refreshes stale lists in the background ([download] false = never). */
    @Volatile private var started = false

    fun start(ctx: Context, download: Boolean = true, onReady: () -> Unit = {}) {
        // Once per process; activities are recreated on theme changes.
        if (started) { if (ready) onReady(); return }
        started = true
        thread(name = "filters", isDaemon = true) {
            build(ctx)
            ready = true
            onReady()
            if (download && refresh(ctx, force = false)) build(ctx)
        }
    }

    /** Rebuilds the engine from disk (after the user changed custom lists or rules). */
    fun rebuild(ctx: Context) {
        thread(name = "filters-rebuild", isDaemon = true) { build(ctx) }
    }

    /** User rules in uBlock Origin / EasyList syntax ("My filters"). */
    fun myFilters(ctx: Context): String = File(dir(ctx), MY).takeIf { it.isFile }?.readText() ?: ""
    fun setMyFilters(ctx: Context, text: String) { File(dir(ctx), MY).writeText(text); rebuild(ctx); Sync.touch() }

    /** Filter lists the user added by URL. https only: a list decides what every page loads. */
    fun customLists(ctx: Context): List<String> =
        File(dir(ctx), CUSTOM).takeIf { it.isFile }?.readLines()?.map { it.trim() }?.filter { WebRules.isHttps(it) } ?: emptyList()

    /** Adds a list URL and downloads it; [done] gets an error text or null. */
    fun addCustomList(ctx: Context, url: String, done: (String?) -> Unit) {
        thread(name = "filters-add", isDaemon = true) {
            val err = fetch(url, File(dir(ctx), customName(url)))
            if (err == null) {
                File(dir(ctx), CUSTOM).writeText((customLists(ctx) + url).distinct().joinToString("\n"))
                build(ctx)
                Sync.touch()
            }
            done(err)
        }
    }

    fun removeCustomList(ctx: Context, url: String) {
        File(dir(ctx), CUSTOM).writeText(customLists(ctx).filter { it != url }.joinToString("\n"))
        File(dir(ctx), customName(url)).delete()
        rebuild(ctx)
        Sync.touch()
    }

    private fun customName(url: String) = "custom-" + Integer.toHexString(url.hashCode()) + ".txt"
    private const val MY = "my-filters.txt"
    private const val CUSTOM = "custom-lists.txt"

    /** Downloads all lists now (menu action). Returns true when the engine was rebuilt. */
    fun updateNow(ctx: Context, done: (Boolean) -> Unit) {
        thread(name = "filters-update", isDaemon = true) {
            val changed = refresh(ctx, force = true)
            if (changed) build(ctx)
            done(changed)
        }
    }

    private fun dir(ctx: Context) = File(ctx.filesDir, "lists").apply { mkdirs() }

    @Synchronized
    private fun build(ctx: Context) {
        val d = dir(ctx)
        // Rust reads the files itself: the lists (~20 MB) never become Java strings.
        val paths = ArrayList<String>()
        for ((name, _) in REMOTE) {
            val f = File(d, name)
            when {
                f.isFile && f.length() > 0 -> paths.add(f.path)
                name in BUNDLED -> {
                    // Copy of the APK's list, named by app version so an update brings its newer copy.
                    val b = File(d, "bundled-${BuildConfig.VERSION_CODE}-$name")
                    if (!b.isFile) {
                        d.listFiles()?.filter { it.name.startsWith("bundled-") && it.name.endsWith(name) }?.forEach { it.delete() }
                        ctx.assets.open(name).use { input -> File(d, b.name + ".tmp").also { t -> t.outputStream().use { input.copyTo(it) }; t.renameTo(b) } }
                    }
                    paths.add(b.path)
                }
            }
        }
        for (url in customLists(ctx)) File(d, customName(url)).takeIf { it.isFile }?.let { paths.add(it.path) }
        File(d, MY).takeIf { it.isFile && it.length() > 0 }?.let { paths.add(it.path) }
        val res = File(d, RESOURCES).takeIf { it.isFile && it.length() > 1000 }?.path ?: ""
        info = Native.initBlockerFiles(paths.toTypedArray(), res)
        rules = Regex("rules=(\\d+)").find(info)?.groupValues?.get(1)?.toIntOrNull() ?: 0
        updatedAt = REMOTE.maxOf { File(d, it.first).takeIf { f -> f.isFile }?.lastModified() ?: 0L }
        Log.i(MainActivity.TAG, "blocker lists=${paths.size} $info")
    }

    /** Returns true when at least one list was downloaded. */
    private fun refresh(ctx: Context, force: Boolean): Boolean {
        val d = dir(ctx)
        var changed = false
        for ((name, url) in REMOTE) {
            val f = File(d, name)
            if (!force && f.isFile && System.currentTimeMillis() - f.lastModified() < REFRESH_MS) continue
            if (fetch(url, f, 1000) == null) changed = true
        }
        File(d, RESOURCES).let { f ->
            if (force || !f.isFile || System.currentTimeMillis() - f.lastModified() >= REFRESH_MS)
                if (fetch(RESOURCES_URL, f, 10000) == null) changed = true
        }
        for (url in customLists(ctx)) {
            val f = File(d, customName(url))
            if (!force && f.isFile && System.currentTimeMillis() - f.lastModified() < REFRESH_MS) continue
            if (fetch(url, f) == null) changed = true
        }
        return changed
    }

    private fun open(url: String): HttpURLConnection {
        if (!WebRules.isHttps(url)) throw java.io.IOException("Only https addresses are allowed")
        return (URL(url).openConnection() as HttpURLConnection).apply { instanceFollowRedirects = false; connectTimeout = 15000; readTimeout = 30000 }
    }

    /** Downloads a list to [f]; returns an error text or null. */
    private fun fetch(url: String, f: File, min: Int = 20): String? = try {
        var at = url
        var c = open(at)
        for (hop in 0 until 6) {
            if (c.responseCode !in 300..399) break
            at = WebRules.redirect(at, c.getHeaderField("Location"), httpsOnly = true).also { c.disconnect() } ?: throw java.io.IOException("Not an https address")
            c = open(at)
        }
        try {
            if (c.responseCode != 200) "HTTP ${c.responseCode}"
            else {
                val tmp = File(f.parentFile, f.name + ".tmp")
                c.inputStream.use { input -> tmp.outputStream().use { input.copyTo(it) } }
                when {
                    tmp.length() < min -> { tmp.delete(); "Empty list" }
                    tmp.renameTo(f) -> null
                    else -> "Could not save the list"
                }
            }
        } finally { c.disconnect() }
    } catch (e: Exception) {
        Log.w(MainActivity.TAG, "list $url: ${e.message}")
        e.message ?: "Download failed"
    }
}
