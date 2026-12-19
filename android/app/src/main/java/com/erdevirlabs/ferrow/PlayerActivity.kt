package com.erdevirlabs.ferrow

import android.app.Activity
import android.app.PictureInPictureParams
import android.content.pm.ActivityInfo
import android.content.res.Configuration
import android.graphics.Bitmap
import android.graphics.Color
import android.net.Uri
import android.os.Build
import android.os.Bundle
import android.util.Rational
import android.view.View
import android.view.WindowInsets
import android.view.WindowInsetsController
import android.view.WindowManager
import android.webkit.CookieManager
import android.webkit.JavascriptInterface
import android.webkit.WebChromeClient
import android.webkit.WebResourceRequest
import android.webkit.WebResourceResponse
import android.webkit.WebView
import android.webkit.WebViewClient
import android.window.OnBackInvokedDispatcher
import org.json.JSONObject
import java.io.ByteArrayInputStream
import java.net.HttpURLConnection
import java.net.URL

/**
 * Ferrow's video player: assets/player/player.html (Safari-like controls, hls.js for HLS quality, audio and subtitle
 * tracks) in a WebView of its own. The page is served from the fake origin https://ferrow.player/, which never
 * reaches the network; media requests go through [proxy] with the page's cookies, Referer and user agent, so there
 * is no CORS and hotlink checks see the page that showed the video.
 *
 * Same task as the browser (PiP moves it to its own window); the result goes back through [onClosed].
 * [IncognitoPlayerActivity] is the same in the incognito process (incognito cookies, nothing written).
 */
open class PlayerActivity : Activity() {
    private lateinit var web: WebView
    private var cfg = JSONObject()
    private var playing = false
    private var aspect = Rational(16, 9)
    private var stopped = false

    override fun onCreate(savedInstanceState: Bundle?) {
        super.onCreate(savedInstanceState)
        cfg = try { JSONObject(intent.getStringExtra(EXTRA_CFG) ?: "{}") } catch (e: Exception) { JSONObject() }
        window.setBackgroundDrawableResource(android.R.color.black)
        if (Build.VERSION.SDK_INT >= 28) window.attributes = window.attributes.apply {
            layoutInDisplayCutoutMode = WindowManager.LayoutParams.LAYOUT_IN_DISPLAY_CUTOUT_MODE_SHORT_EDGES
        }
        @Suppress("DEPRECATION") window.statusBarColor = Color.BLACK
        @Suppress("DEPRECATION") window.navigationBarColor = Color.BLACK
        web = WebView(this).apply {
            setBackgroundColor(Color.BLACK)
            settings.javaScriptEnabled = true
            settings.domStorageEnabled = true
            settings.mediaPlaybackRequiresUserGesture = false
            settings.allowFileAccess = false
            settings.allowContentAccess = false
            cfg.optString("ua").takeIf { it.isNotEmpty() }?.let { settings.userAgentString = it }
            addJavascriptInterface(Bridge(), "FerrowPlayer")
            webViewClient = object : WebViewClient() {
                override fun shouldInterceptRequest(view: WebView, req: WebResourceRequest): WebResourceResponse? = serve(req)
                override fun shouldOverrideUrlLoading(view: WebView, req: WebResourceRequest) = true
            }
            webChromeClient = object : WebChromeClient() {
                // No grey play-button poster before the first frame.
                override fun getDefaultVideoPoster(): Bitmap = Bitmap.createBitmap(1, 1, Bitmap.Config.ARGB_8888)
                override fun onConsoleMessage(m: android.webkit.ConsoleMessage): Boolean {
                    if (BuildConfig.DEBUG && (m.messageLevel() == android.webkit.ConsoleMessage.MessageLevel.ERROR || m.messageLevel() == android.webkit.ConsoleMessage.MessageLevel.WARNING))
                        android.util.Log.w("FerrowPlayer", "${m.message()} (${m.lineNumber()})")
                    return true
                }
            }
        }
        setContentView(web)
        immersive()
        if (Build.VERSION.SDK_INT >= 33) onBackInvokedDispatcher.registerOnBackInvokedCallback(OnBackInvokedDispatcher.PRIORITY_DEFAULT) { back() }
        web.loadUrl("https://$HOST/player.html")
    }

    private fun immersive() {
        if (Build.VERSION.SDK_INT >= 30) {
            window.setDecorFitsSystemWindows(false)
            window.insetsController?.let {
                it.hide(WindowInsets.Type.systemBars())
                it.systemBarsBehavior = WindowInsetsController.BEHAVIOR_SHOW_TRANSIENT_BARS_BY_SWIPE
            }
        } else {
            @Suppress("DEPRECATION")
            window.decorView.systemUiVisibility = View.SYSTEM_UI_FLAG_FULLSCREEN or View.SYSTEM_UI_FLAG_HIDE_NAVIGATION or
                View.SYSTEM_UI_FLAG_IMMERSIVE_STICKY or View.SYSTEM_UI_FLAG_LAYOUT_FULLSCREEN or View.SYSTEM_UI_FLAG_LAYOUT_HIDE_NAVIGATION
        }
    }

    override fun onWindowFocusChanged(hasFocus: Boolean) {
        super.onWindowFocusChanged(hasFocus)
        if (hasFocus) immersive()
    }

    private fun back() = web.evaluateJavascript("window.__back&&__back()", null)

    @Deprecated("Pre-33 back handling")
    override fun onBackPressed() = back()

    private fun finishWith(t: Double) {
        if (isFinishing) return
        val cb = onClosed
        onClosed = null
        lastPlaying = playing
        cb?.invoke(t)
        finish()
    }

    // ------------------------------------------------------------------ picture in picture

    private fun pipParams(): PictureInPictureParams? {
        if (Build.VERSION.SDK_INT < 26) return null
        val b = PictureInPictureParams.Builder().setAspectRatio(aspect)
        if (Build.VERSION.SDK_INT >= 31) b.setAutoEnterEnabled(playing).setSeamlessResizeEnabled(true)
        return b.build()
    }

    private fun enterPip() {
        if (Build.VERSION.SDK_INT < 26 || !packageManager.hasSystemFeature("android.software.picture_in_picture")) return
        try { pipParams()?.let { enterPictureInPictureMode(it) } } catch (e: Exception) {}
    }

    override fun onUserLeaveHint() {
        super.onUserLeaveHint()
        // Home while playing: keep watching in a small window. Paused: the player is done.
        if (playing && Build.VERSION.SDK_INT in 26..30) enterPip()
        else if (!playing) web.evaluateJavascript("(function(){var v=document.getElementById('v');FerrowPlayer.close(v?v.currentTime:0)})()", null)
    }

    override fun onPictureInPictureModeChanged(inPip: Boolean, newConfig: Configuration) {
        super.onPictureInPictureModeChanged(inPip, newConfig)
        web.evaluateJavascript("window.__pip&&__pip($inPip)", null)
        // The PiP window was closed (not expanded): the activity is already stopped.
        if (!inPip && stopped) web.evaluateJavascript("(function(){var v=document.getElementById('v');v&&v.pause();FerrowPlayer.close(v?v.currentTime:0)})()", null)
    }

    override fun onStart() { super.onStart(); stopped = false }

    override fun onStop() {
        super.onStop()
        stopped = true
        if (Build.VERSION.SDK_INT >= 24 && !isInPictureInPictureMode) web.evaluateJavascript("window.__pause&&__pause()", null)
    }

    override fun onDestroy() {
        if (onClosed != null) lastPlaying = false
        onClosed?.invoke(-1.0)
        onClosed = null
        (web.parent as? android.view.ViewGroup)?.removeView(web)
        web.destroy()
        super.onDestroy()
    }

    private inner class Bridge {
        @JavascriptInterface fun config(): String = cfg.toString()
        @JavascriptInterface fun close(t: Double) { runOnUiThread { finishWith(t) } }
        /** The video failed here: back to the page, which plays it itself. */
        @JavascriptInterface fun fallback(t: Double) { runOnUiThread { fallbackUrl = cfg.optString("page"); finishWith(t) } }
        @JavascriptInterface fun pip() { runOnUiThread { enterPip() } }
        @JavascriptInterface fun playing(on: Boolean) {
            runOnUiThread {
                playing = on
                if (on) window.addFlags(WindowManager.LayoutParams.FLAG_KEEP_SCREEN_ON) else window.clearFlags(WindowManager.LayoutParams.FLAG_KEEP_SCREEN_ON)
                if (Build.VERSION.SDK_INT >= 26) pipParams()?.let { try { setPictureInPictureParams(it) } catch (e: Exception) {} }
            }
        }
        @JavascriptInterface fun size(w: Int, h: Int) {
            runOnUiThread {
                if (w <= 0 || h <= 0) return@runOnUiThread
                aspect = Rational(w, h).let { r -> if (r.toFloat() > 2.39f) Rational(239, 100) else if (r.toFloat() < 0.42f) Rational(42, 100) else r }
                requestedOrientation = when {
                    w > h * 1.1 -> ActivityInfo.SCREEN_ORIENTATION_SENSOR_LANDSCAPE
                    h > w * 1.1 -> ActivityInfo.SCREEN_ORIENTATION_SENSOR_PORTRAIT
                    else -> ActivityInfo.SCREEN_ORIENTATION_UNSPECIFIED
                }
                if (Build.VERSION.SDK_INT >= 26) pipParams()?.let { try { setPictureInPictureParams(it) } catch (e: Exception) {} }
            }
        }
    }

    // ------------------------------------------------------------------ the fake origin: assets + media proxy

    private fun serve(req: WebResourceRequest): WebResourceResponse? {
        val u = req.url
        if (u.host != HOST) return refuse()
        val path = u.path ?: "/"
        return when {
            path == "/player.html" -> asset("player/player.html", "text/html")
            path == "/hls.min.js" -> asset("player/hls.min.js", "application/javascript")
            path.startsWith("/p/") -> proxy(u, req.requestHeaders)
            else -> refuse()
        }
    }

    private fun asset(name: String, mime: String) = WebResourceResponse(mime, "utf-8", assets.open(name))

    private fun refuse() = WebResourceResponse("text/plain", "utf-8", 403, "Forbidden", emptyMap(), ByteArrayInputStream(ByteArray(0)))

    /** https://ferrow.player/p/<scheme>/<host>/<path>?<query> -> that URL, fetched like the page would. */
    private fun proxy(u: Uri, headers: Map<String, String>): WebResourceResponse {
        val parts = (u.encodedPath ?: "").removePrefix("/p/").split("/", limit = 3)
        if (parts.size < 2 || parts[0] !in setOf("http", "https")) return refuse()
        // __ferrow_range=a-b (from the HLS loader) = a Range request answered as a plain 200 with that slice.
        val q = u.encodedQuery?.split('&').orEmpty()
        val range = q.firstOrNull { it.startsWith("__ferrow_range=") }?.substringAfter('=')
        val query = q.filterNot { it.startsWith("__ferrow_range=") }.joinToString("&")
        val target = parts[0] + "://" + parts[1] + "/" + (parts.getOrNull(2) ?: "") + (if (query.isNotEmpty()) "?$query" else "")
        return try {
            val page = cfg.optString("page")
            val c = URL(target).openConnection() as HttpURLConnection
            c.connectTimeout = 15000
            c.readTimeout = 30000
            c.instanceFollowRedirects = true
            c.setRequestProperty("User-Agent", cfg.optString("ua").ifEmpty { System.getProperty("http.agent") ?: "Mozilla/5.0" })
            c.setRequestProperty("Accept", headers["Accept"] ?: "*/*")
            // Plain bytes: HttpURLConnection would unzip gzip itself while Content-Length stays the zipped size.
            c.setRequestProperty("Accept-Encoding", "identity")
            if (page.startsWith("http")) {
                c.setRequestProperty("Referer", page)
                Uri.parse(page).let { p -> c.setRequestProperty("Origin", "${p.scheme}://${p.authority}") }
            }
            if (range != null) c.setRequestProperty("Range", "bytes=$range")
            else headers.entries.firstOrNull { it.key.equals("Range", true) }?.let { c.setRequestProperty("Range", it.value) }
            CookieManager.getInstance().getCookie(target)?.let { c.setRequestProperty("Cookie", it) }
            val code = c.responseCode
            val type = c.contentType ?: "application/octet-stream"
            val out = HashMap<String, String>()
            for (h in listOf("Content-Length", "Content-Range", "Accept-Ranges", "Cache-Control")) c.getHeaderField(h)?.let { out[h] = it }
            if (range != null) { out.remove("Content-Range"); out.remove("Accept-Ranges") }
            out["Access-Control-Allow-Origin"] = "*"
            val body = if (code >= 400) (c.errorStream ?: ByteArrayInputStream(ByteArray(0))) else c.inputStream
            val status = if (code in 300..399 || code !in 100..599) 502 else if (range != null && code == 206) 200 else code
            WebResourceResponse(type.substringBefore(';').trim(), null, status, c.responseMessage?.ifEmpty { null } ?: "OK", out, body)
        } catch (e: Exception) {
            if (BuildConfig.DEBUG) android.util.Log.w("FerrowPlayer", "proxy $target: $e")
            WebResourceResponse("text/plain", "utf-8", 502, "Bad Gateway", mapOf("Access-Control-Allow-Origin" to "*"), ByteArrayInputStream(ByteArray(0)))
        }
    }

    companion object {
        const val HOST = "ferrow.player"
        const val EXTRA_CFG = "cfg"

        /** Called once when the player closes: the position (s) to put the page's video at, -1 if unknown. */
        @Volatile var onClosed: ((Double) -> Unit)? = null
        /** Set by fallback(): the page should play the video itself. */
        @Volatile var fallbackUrl: String? = null
        /** The player was playing when it closed: the page's video goes on playing. */
        @Volatile var lastPlaying = false
    }
}

/** The player inside the incognito process: incognito cookies, and nothing touches the normal profile. */
class IncognitoPlayerActivity : PlayerActivity()
