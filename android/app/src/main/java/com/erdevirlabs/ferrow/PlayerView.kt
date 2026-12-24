package com.erdevirlabs.ferrow

import android.annotation.SuppressLint
import android.app.Activity
import android.content.Context
import android.graphics.Bitmap
import android.graphics.Color
import android.media.AudioManager
import android.net.Uri
import android.provider.Settings
import android.view.WindowManager
import android.webkit.JavascriptInterface
import android.webkit.WebChromeClient
import android.webkit.WebResourceRequest
import android.webkit.WebResourceResponse
import android.webkit.WebView
import android.webkit.WebViewClient
import android.widget.FrameLayout
import org.json.JSONObject
import java.io.ByteArrayInputStream
import java.net.HttpURLConnection
import java.net.URL

/**
 * Ferrow's video player: assets/player/player.html (touch controls, hls.js for HLS quality, audio and subtitle
 * tracks) in a WebView of its own. The page is served from the fake origin https://ferrow.player/, which never
 * reaches the network; media requests go through [proxy] with the page's cookies, Referer and user agent, so there
 * is no CORS and hotlink checks see the page that showed the video.
 *
 * Hosted by MainActivity as an overlay above the page (no activity switch) and by [PlayerActivity] (picture in
 * picture). The host owns the window: orientation, system bars, keep-screen-on; [Host] hears everything the page
 * reports. Brightness changes only this window and is undone by [release].
 */
@SuppressLint("ViewConstructor")
class PlayerView(private val act: Activity, val cfg: JSONObject, private val host: Host) : FrameLayout(act) {
    interface Host {
        /** The player closed itself (close button, back): [t] = position in seconds. */
        fun playerClosed(t: Double, playing: Boolean)
        /** The video failed here: the page should play it itself from [t]. */
        fun playerFallback(t: Double)
        /** Picture in picture asked for, at [t]. */
        fun playerPip(t: Double, playing: Boolean)
        fun playerPlaying(on: Boolean)
        /** The video's size in pixels, once known. */
        fun playerSize(w: Int, h: Int)
    }

    val web: WebView
    var playing = false
        private set
    private var released = false
    private val audio = act.getSystemService(Context.AUDIO_SERVICE) as AudioManager

    init {
        setBackgroundColor(Color.BLACK)
        web = WebView(act).apply {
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
        addView(web, LayoutParams(-1, -1))
        web.loadUrl("https://$HOST/player.html")
    }

    /** Back key: closes a menu first, then the player. */
    fun back() = js("window.__back&&__back()")
    fun pause() = js("window.__pause&&__pause()")
    fun pipChanged(on: Boolean) = js("window.__pip&&__pip($on)")
    /** Asks the page for its position and closes (same path as the close button). */
    fun closeNow(pauseFirst: Boolean = false) =
        js("(function(){var v=document.getElementById('v');${if (pauseFirst) "v&&v.pause();" else ""}FerrowPlayer.close(v?v.currentTime:0)})()")

    private fun js(s: String) { if (!released) web.evaluateJavascript(s, null) }

    /** Undoes the window changes (brightness) and frees the WebView. Once. */
    fun release() {
        if (released) return
        released = true
        act.window.attributes = act.window.attributes.apply { screenBrightness = WindowManager.LayoutParams.BRIGHTNESS_OVERRIDE_NONE }
        removeView(web)
        web.destroy()
    }

    private fun ui(r: () -> Unit) { post { if (!released) r() } }

    private inner class Bridge {
        @JavascriptInterface fun config(): String = cfg.toString()
        @JavascriptInterface fun close(t: Double) = ui { host.playerClosed(t, playing) }
        @JavascriptInterface fun fallback(t: Double) = ui { host.playerFallback(t) }
        @JavascriptInterface fun pip(t: Double) = ui { host.playerPip(t, playing) }
        @JavascriptInterface fun playing(on: Boolean) = ui { playing = on; host.playerPlaying(on) }
        @JavascriptInterface fun size(w: Int, h: Int) = ui { if (w > 0 && h > 0) host.playerSize(w, h) }

        /** Media volume 0..1 (no system volume panel). */
        @JavascriptInterface fun volume(): Float {
            val max = audio.getStreamMaxVolume(AudioManager.STREAM_MUSIC).coerceAtLeast(1)
            return audio.getStreamVolume(AudioManager.STREAM_MUSIC).toFloat() / max
        }
        @JavascriptInterface fun setVolume(f: Float): Float {
            val max = audio.getStreamMaxVolume(AudioManager.STREAM_MUSIC).coerceAtLeast(1)
            try { audio.setStreamVolume(AudioManager.STREAM_MUSIC, Math.round(f.coerceIn(0f, 1f) * max), 0) } catch (e: Exception) {}
            return volume()
        }
        /** This window's brightness 0..1 (the system value until the player changed it). */
        @JavascriptInterface fun brightness(): Float {
            val w = act.window.attributes.screenBrightness
            if (w >= 0f) return w
            return try { Settings.System.getInt(act.contentResolver, Settings.System.SCREEN_BRIGHTNESS) / 255f } catch (e: Exception) { 0.5f }
        }
        @JavascriptInterface fun setBrightness(f: Float) = ui {
            act.window.attributes = act.window.attributes.apply { screenBrightness = f.coerceIn(0.01f, 1f) }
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
            path.startsWith("/f/") -> local(req.requestHeaders)
            else -> refuse()
        }
    }

    private fun asset(name: String, mime: String) = WebResourceResponse(mime, "utf-8", act.assets.open(name))

    private fun refuse() = WebResourceResponse("text/plain", "utf-8", 403, "Forbidden", emptyMap(), ByteArrayInputStream(ByteArray(0)))

    /** The private download this player was opened for; no other file can be asked for. */
    private fun local(headers: Map<String, String>): WebResourceResponse {
        val f = java.io.File(cfg.optString("file"))
        if (!f.isFile || f.parentFile != Downloads.privateDir(act)) return refuse()
        val size = f.length()
        val from = headers.entries.firstOrNull { it.key.equals("Range", true) }?.value
            ?.let { Regex("""bytes=(\d+)-""").find(it)?.groupValues?.get(1)?.toLongOrNull() }
        val head = hashMapOf("Accept-Ranges" to "bytes")
        val mime = Downloads.mimeOf(f.name, "")
        if (from == null || from >= size) {
            head["Content-Length"] = "$size"
            return WebResourceResponse(mime, null, 200, "OK", head, f.inputStream())
        }
        head["Content-Range"] = "bytes $from-${size - 1}/$size"
        head["Content-Length"] = "${size - from}"
        val s = java.io.FileInputStream(f).apply { channel.position(from) }
        return WebResourceResponse(mime, null, 206, "Partial Content", head, if (from > 0) SkipFirst(s, from) else s)
    }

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
            val asked = range?.let { "bytes=$it" } ?: headers.entries.firstOrNull { it.key.equals("Range", true) }?.value
            // Cookies only for the page's own site: an open redirect there must not carry them to another host.
            val c = WebFetch.open(target, page, cookiesFrom = page) { c ->
            c.setRequestProperty("User-Agent", cfg.optString("ua").ifEmpty { System.getProperty("http.agent") ?: "Mozilla/5.0" })
            c.setRequestProperty("Accept", headers["Accept"] ?: "*/*")
            // Plain bytes: HttpURLConnection would unzip gzip itself while Content-Length stays the zipped size.
            c.setRequestProperty("Accept-Encoding", "identity")
            WebRules.origin(page).takeIf { it.isNotEmpty() }?.let { c.setRequestProperty("Origin", it) }
            if (asked != null) c.setRequestProperty("Range", asked)
            }
            val code = c.responseCode
            if (BuildConfig.DEBUG) android.util.Log.d("FerrowProxy", "$target range=$asked -> $code ${c.getHeaderField("Content-Range")} len=${c.getHeaderField("Content-Length")}")
            val type = c.contentType ?: "application/octet-stream"
            val out = HashMap<String, String>()
            for (h in listOf("Content-Length", "Content-Range", "Accept-Ranges", "Cache-Control")) c.getHeaderField(h)?.let { out[h] = it }
            if (range != null) { out.remove("Content-Range"); out.remove("Accept-Ranges") }
            out["Access-Control-Allow-Origin"] = "*"
            var body = if (code >= 400) (c.errorStream ?: ByteArrayInputStream(ByteArray(0))) else c.inputStream
            // WebView applies a request's Range to the returned stream itself (it skips the first bytes), so a slice
            // from the server must start with that many bytes for it to skip, or seeking past 0 never plays.
            if (range == null && code == 206) {
                val from = asked?.let { Regex("""bytes=(\d+)-""").find(it)?.groupValues?.get(1)?.toLongOrNull() } ?: 0L
                if (from > 0) body = SkipFirst(body, from)
            }
            val status = if (code in 300..399 || code !in 100..599) 502 else if (range != null && code == 206) 200 else code
            WebResourceResponse(type.substringBefore(';').trim(), null, status, c.responseMessage?.ifEmpty { null } ?: "OK", out, body)
        } catch (e: Exception) {
            if (BuildConfig.DEBUG) android.util.Log.w("FerrowPlayer", "proxy $target: $e")
            WebResourceResponse("text/plain", "utf-8", 502, "Bad Gateway", mapOf("Access-Control-Allow-Origin" to "*"), ByteArrayInputStream(ByteArray(0)))
        }
    }

    /**
     * [inner] behind [lead] bytes that only exist to be skipped: WebView skips a Range's first bytes itself. While
     * the lead lasts the size is unknown (available 0), so WebView does not check the range against it.
     */
    private class SkipFirst(private val inner: java.io.InputStream, private var lead: Long) : java.io.InputStream() {
        override fun skip(n: Long): Long {
            if (n <= 0) return 0
            if (lead > 0) { val s = minOf(n, lead); lead -= s; return s }
            return inner.skip(n)
        }
        override fun read(): Int = if (lead > 0) { lead--; 0 } else inner.read()
        override fun read(b: ByteArray, off: Int, len: Int): Int {
            if (len == 0) return 0
            if (lead > 0) { val n = minOf(len.toLong(), lead).toInt(); java.util.Arrays.fill(b, off, off + n, 0); lead -= n; return n }
            return inner.read(b, off, len)
        }
        override fun available(): Int = if (lead > 0) 0 else inner.available()
        override fun close() = inner.close()
    }

    companion object {
        const val HOST = "ferrow.player"
    }
}
