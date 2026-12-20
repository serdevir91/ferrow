package com.erdevirlabs.ferrow

import android.app.Activity
import android.content.Intent
import android.graphics.Color
import android.net.Uri
import android.os.Build
import android.os.Bundle
import android.provider.OpenableColumns
import android.webkit.CookieManager
import android.webkit.JavascriptInterface
import android.webkit.WebResourceRequest
import android.webkit.WebResourceResponse
import android.webkit.WebSettings
import android.webkit.WebView
import android.webkit.WebViewClient
import android.widget.FrameLayout
import android.window.OnBackInvokedDispatcher
import java.io.ByteArrayInputStream
import java.net.HttpURLConnection
import java.net.URL

/**
 * PDF viewer: WebView page `assets/pdf/viewer.html` (pdf.js, Apache-2.0) on the fake origin https://ferrow.pdf/.
 * The document is streamed from the web (with the tab's cookies, user agent and referrer) or from a content://
 * file another app shares; nothing is written to disk. Same task as the browser; links go back to a tab
 * through [openUrl].
 */
open class PdfActivity : Activity() {
    private lateinit var web: WebView
    private lateinit var src: Uri
    private var ua = ""
    private var referer = ""
    private var disposition: String? = null

    private val incognito get() = this is IncognitoPdfActivity
    private val fromWeb get() = src.scheme == "http" || src.scheme == "https"

    override fun onCreate(savedInstanceState: Bundle?) {
        val p = Prefs(this, incognito)
        val pal = Ui.applyTheme(this, p, incognito)
        super.onCreate(savedInstanceState)
        if (incognito && !p.incognitoScreenshots) window.addFlags(android.view.WindowManager.LayoutParams.FLAG_SECURE)
        src = intent.data ?: run { finish(); return }
        if (src.scheme !in setOf("http", "https", "content")) { finish(); return }
        ua = intent.getStringExtra("ua").orEmpty().ifEmpty { WebSettings.getDefaultUserAgent(this) }
        referer = intent.getStringExtra("referer").orEmpty()
        disposition = intent.getStringExtra("disposition")
        val ui = Ui(this, pal)
        web = WebView(this).apply {
            setBackgroundColor(pal.bg)
            settings.javaScriptEnabled = true
            settings.allowFileAccess = false
            settings.allowContentAccess = false
            settings.setSupportZoom(false)
            settings.builtInZoomControls = false
            addJavascriptInterface(Bridge(), "FerrowPdf")
            webViewClient = object : WebViewClient() {
                override fun shouldInterceptRequest(view: WebView, req: WebResourceRequest): WebResourceResponse? = serve(req)
                override fun shouldOverrideUrlLoading(view: WebView, req: WebResourceRequest) = true
            }
        }
        val root = FrameLayout(this).apply {
            setBackgroundColor(pal.bar)
            addView(web, FrameLayout.LayoutParams(-1, -1))
        }
        setContentView(root)
        ui.systemBars(root)
        if (Build.VERSION.SDK_INT >= 33) onBackInvokedDispatcher.registerOnBackInvokedCallback(OnBackInvokedDispatcher.PRIORITY_DEFAULT) { back() }
        val q = Uri.Builder()
            .appendQueryParameter("name", fileName())
            .appendQueryParameter("light", if (pal.light) "1" else "0")
            .appendQueryParameter("accent", hex(pal.accent))
            .appendQueryParameter("bar", hex(pal.bar))
            .appendQueryParameter("bg", hex(pal.bg))
            .build().encodedQuery
        web.loadUrl("https://$HOST/viewer.html?$q")
    }

    private fun hex(c: Int) = String.format("#%06X", c and 0xFFFFFF)

    private fun back() = web.evaluateJavascript("window.ferrowBack?ferrowBack():false") { if (it != "true") finish() }

    @Deprecated("Pre-33 back handling")
    override fun onBackPressed() = back()

    override fun onDestroy() {
        if (::web.isInitialized) { web.stopLoading(); web.destroy() }
        super.onDestroy()
    }

    private fun fileName(): String {
        if (src.scheme == "content") try {
            contentResolver.query(src, arrayOf(OpenableColumns.DISPLAY_NAME), null, null, null)?.use { c ->
                if (c.moveToFirst()) c.getString(0)?.let { if (it.isNotBlank()) return it }
            }
        } catch (e: Exception) {}
        if (fromWeb) return Downloads.fileName(src.toString(), disposition, "application/pdf")
        return src.lastPathSegment ?: "PDF"
    }

    private fun serve(req: WebResourceRequest): WebResourceResponse? {
        val u = req.url
        if (u.host != HOST) return refuse()
        val path = u.path ?: "/"
        return when {
            path == "/viewer.html" -> asset("pdf/viewer.html")
            path == "/viewer.js" -> asset("pdf/viewer.js")
            path == "/doc" -> doc()
            path.startsWith("/pdfjs/") && ".." !in path -> asset("pdf" + path)
            else -> refuse()
        }
    }

    private fun mime(name: String) = when (name.substringAfterLast('.').lowercase()) {
        "html" -> "text/html"
        "js", "mjs" -> "text/javascript"
        "css" -> "text/css"
        "wasm" -> "application/wasm"
        "svg" -> "image/svg+xml"
        "png" -> "image/png"
        "gif" -> "image/gif"
        else -> "application/octet-stream"
    }

    private fun asset(name: String): WebResourceResponse = try {
        val m = mime(name)
        WebResourceResponse(m, if (m.startsWith("text/")) "utf-8" else null, assets.open(name))
    } catch (e: Exception) { refuse(404) }

    private fun refuse(code: Int = 403) =
        WebResourceResponse("text/plain", "utf-8", code, if (code == 404) "Not Found" else "Forbidden", emptyMap(), ByteArrayInputStream(ByteArray(0)))

    /** The PDF itself, streamed (pdf.js shows the progress from Content-Length). */
    private fun doc(): WebResourceResponse {
        val headers = HashMap<String, String>()
        return try {
            if (src.scheme == "content") {
                contentResolver.query(src, arrayOf(OpenableColumns.SIZE), null, null, null)?.use { c ->
                    if (c.moveToFirst() && !c.isNull(0)) headers["Content-Length"] = c.getLong(0).toString()
                }
                val ins = contentResolver.openInputStream(src) ?: return refuse(404)
                return WebResourceResponse("application/pdf", null, 200, "OK", headers, ins)
            }
            var url = src.toString()
            var c: HttpURLConnection? = null
            // Follows redirects by hand: HttpURLConnection does not go from http to https by itself.
            for (hop in 0 until 6) {
                c = (URL(url).openConnection() as HttpURLConnection).apply {
                    instanceFollowRedirects = false
                    connectTimeout = 15000
                    readTimeout = 30000
                    setRequestProperty("User-Agent", ua)
                    setRequestProperty("Accept", "application/pdf,*/*")
                    setRequestProperty("Accept-Encoding", "identity")
                    if (referer.startsWith("http")) setRequestProperty("Referer", referer)
                    CookieManager.getInstance().getCookie(url)?.let { setRequestProperty("Cookie", it) }
                }
                val code = c.responseCode
                if (code !in 300..399) break
                val loc = c.getHeaderField("Location") ?: break
                c.disconnect()
                url = URL(URL(url), loc).toString()
            }
            val conn = c ?: return refuse(502)
            val code = conn.responseCode
            if (code >= 400 || code in 300..399) {
                conn.disconnect()
                return WebResourceResponse("text/plain", "utf-8", 502, "Bad Gateway", emptyMap(), ByteArrayInputStream(ByteArray(0)))
            }
            conn.getHeaderField("Content-Length")?.let { headers["Content-Length"] = it }
            WebResourceResponse("application/pdf", null, 200, "OK", headers, conn.inputStream)
        } catch (e: Exception) {
            WebResourceResponse("text/plain", "utf-8", 502, "Bad Gateway", emptyMap(), ByteArrayInputStream(ByteArray(0)))
        }
    }

    private inner class Bridge {
        @JavascriptInterface fun canDownload(): Boolean = fromWeb

        @JavascriptInterface fun download() = runOnUiThread {
            if (fromWeb) Downloads.start(this@PdfActivity, null, src.toString(), ua, disposition, "application/pdf", referer)
        }

        @JavascriptInterface fun open(url: String) = runOnUiThread {
            val u = Uri.parse(url)
            if (u.scheme !in setOf("http", "https", "mailto", "tel")) return@runOnUiThread
            val cb = openUrl
            when {
                u.scheme == "mailto" || u.scheme == "tel" -> try { startActivity(Intent(Intent.ACTION_VIEW, u)) } catch (e: Exception) {}
                cb != null -> { cb(url); finish() }
                else -> startActivity(Intent(this@PdfActivity, Profile.cls(MainActivity::class.java)).setAction(Intent.ACTION_VIEW).setData(u))
            }
        }

        @JavascriptInterface fun close() = runOnUiThread { finish() }
    }

    companion object {
        const val HOST = "ferrow.pdf"

        /** Set by the browser window that opened the viewer: opens a link from the PDF in a new tab. */
        @Volatile var openUrl: ((String) -> Unit)? = null

        private val PDF_TYPES = setOf("application/pdf", "application/x-pdf", "application/acrobat", "text/pdf")
        private val GENERIC_TYPES = setOf("", "application/octet-stream", "binary/octet-stream", "application/download", "application/force-download")

        /** A download that is a PDF: by type, or a generic type with a .pdf name. */
        fun isPdf(url: String, mime: String?, disposition: String?): Boolean {
            val m = mime.orEmpty().substringBefore(';').trim().lowercase()
            if (m in PDF_TYPES) return true
            if (m !in GENERIC_TYPES) return false
            return (Uri.parse(url).path ?: "").lowercase().endsWith(".pdf") ||
                disposition.orEmpty().lowercase().contains(".pdf")
        }
    }
}

/** The viewer inside the incognito process: incognito cookies, nothing touches the normal profile. */
class IncognitoPdfActivity : PdfActivity()
