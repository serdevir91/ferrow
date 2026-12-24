package com.erdevirlabs.ferrow

import android.content.Context
import android.os.Build
import android.os.Bundle
import android.os.Handler
import android.os.Looper
import android.webkit.CookieManager
import android.webkit.WebStorage
import android.webkit.WebView

/**
 * Incognito window: the same browser in its own process (":incognito") with its own WebView data
 * directory, so cookies, storage and cache are separate from normal tabs. Nothing goes to history,
 * the session or thumbnails on disk; the data is deleted when the incognito tabs are closed and
 * again before the next incognito window starts.
 */
class IncognitoActivity : MainActivity() {
    override val incognito: Boolean get() = true

    override fun onCreate(savedInstanceState: Bundle?) {
        Incognito.prepare(this)
        super.onCreate(savedInstanceState)
    }
}

object Incognito {
    private const val SUFFIX = "incognito"
    private var prepared = false

    /** WebView.setDataDirectorySuffix needs Android 9. */
    val supported: Boolean get() = Build.VERSION.SDK_INT >= 28

    /** Before the first WebView of the process: delete old data, then point WebView at its own directory. */
    fun prepare(ctx: Context) {
        if (prepared || !supported) return
        prepared = true
        wipeDirs(ctx)
        WebView.setDataDirectorySuffix(SUFFIX)
    }

    private fun wipeDirs(ctx: Context) {
        // WebView counts visited sites (as hashes) for its own statistics in one file for all windows.
        try { ctx.deleteSharedPreferences("AwOriginVisitLoggerPrefs") } catch (e: Exception) {}
        for (d in listOf(ctx.dataDir, ctx.cacheDir)) {
            d.walkTopDown().maxDepth(2).filter { it.isDirectory && it.name.contains(SUFFIX) }.toList().forEach { it.deleteRecursively() }
        }
    }

    /** Last incognito tab closed: clear cookies and storage, delete the files, end the process. */
    fun wipe(ctx: Context) {
        try {
            CookieManager.getInstance().removeAllCookies(null)
            CookieManager.getInstance().flush()
            WebStorage.getInstance().deleteAllData()
        } catch (e: Exception) { /* the directory goes anyway */ }
        val app = ctx.applicationContext
        Handler(Looper.getMainLooper()).postDelayed({
            wipeDirs(app)
            android.os.Process.killProcess(android.os.Process.myPid())
        }, 700)
    }
}
