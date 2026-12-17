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
    )
    private val BUNDLED = listOf("easylist.txt", "easyprivacy.txt")
    private const val REFRESH_MS = 96L * 3600 * 1000

    @Volatile var ready = false
        private set
    @Volatile var info = ""
        private set

    /** Builds the engine from what is on disk, then refreshes stale lists in the background. */
    fun start(ctx: Context, onReady: () -> Unit = {}) {
        thread(name = "filters", isDaemon = true) {
            build(ctx)
            ready = true
            onReady()
            if (refresh(ctx, force = false)) build(ctx)
        }
    }

    /** Downloads all lists now (menu action). Returns true when the engine was rebuilt. */
    fun updateNow(ctx: Context, done: (Boolean) -> Unit) {
        thread(name = "filters-update", isDaemon = true) {
            val changed = refresh(ctx, force = true)
            if (changed) build(ctx)
            done(changed)
        }
    }

    private fun dir(ctx: Context) = File(ctx.filesDir, "lists").apply { mkdirs() }

    private fun build(ctx: Context) {
        val d = dir(ctx)
        val texts = ArrayList<String>()
        for ((name, _) in REMOTE) {
            val f = File(d, name)
            when {
                f.isFile && f.length() > 0 -> texts.add(f.readText())
                name in BUNDLED -> texts.add(ctx.assets.open(name).bufferedReader().use { it.readText() })
            }
        }
        info = Native.initBlocker(texts.toTypedArray())
        Log.i(MainActivity.TAG, "blocker lists=${texts.size} $info")
    }

    /** Returns true when at least one list was downloaded. */
    private fun refresh(ctx: Context, force: Boolean): Boolean {
        val d = dir(ctx)
        var changed = false
        for ((name, url) in REMOTE) {
            val f = File(d, name)
            if (!force && f.isFile && System.currentTimeMillis() - f.lastModified() < REFRESH_MS) continue
            try {
                val c = URL(url).openConnection() as HttpURLConnection
                c.connectTimeout = 15000
                c.readTimeout = 30000
                if (c.responseCode == 200) {
                    val tmp = File(d, "$name.tmp")
                    c.inputStream.use { input -> tmp.outputStream().use { input.copyTo(it) } }
                    if (tmp.length() > 1000 && tmp.renameTo(f)) changed = true
                }
                c.disconnect()
            } catch (e: Exception) {
                Log.w(MainActivity.TAG, "list $name: ${e.message}")
            }
        }
        return changed
    }
}
