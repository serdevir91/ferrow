package com.erdevirlabs.ferrow

import android.app.Activity
import android.content.Intent
import android.graphics.Color
import android.net.Uri
import android.os.Build
import android.os.Bundle
import android.os.CancellationSignal
import android.os.ParcelFileDescriptor
import android.print.PageRange
import android.print.PrintAttributes
import android.print.PrintDocumentAdapter
import android.print.PrintDocumentInfo
import android.print.PrintManager
import android.provider.OpenableColumns
import android.util.Base64
import android.webkit.JavascriptInterface
import android.webkit.ValueCallback
import android.webkit.WebChromeClient
import android.webkit.WebResourceRequest
import android.webkit.WebResourceResponse
import android.webkit.WebSettings
import android.webkit.WebView
import android.webkit.WebViewClient
import android.widget.FrameLayout
import android.widget.Toast
import android.window.OnBackInvokedDispatcher
import org.json.JSONObject
import java.io.ByteArrayInputStream
import java.io.ByteArrayOutputStream

/**
 * PDF viewer and editor: WebView page `assets/pdf/viewer.html` (pdf.js, Apache-2.0; the desktop app shows the same one)
 * on the fake origin https://ferrow.pdf/. The document is streamed from the web (with the tab's cookies, user agent and
 * referrer) or from a content:// file another app shares. Only saving writes: into the file itself when the other app
 * allows it, else where the user says. Same task as the browser; links go back to a tab through [openUrl].
 */
open class PdfActivity : Activity() {
    private lateinit var web: WebView
    private lateinit var src: Uri
    private var ua = ""
    private var referer = ""
    private var disposition: String? = null
    /** What the page sent to be saved or printed, in parts ([Bridge.part]). */
    private var parts = ByteArrayOutputStream()
    private var pending: ByteArray? = null
    private var pendingExport = false
    private lateinit var picker: FilePicker
    private lateinit var asks: RuntimeAsk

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
        asks = RuntimeAsk(this)
        picker = FilePicker(this, ui, asks, PICK) { Toast.makeText(this, it, Toast.LENGTH_SHORT).show() }
        web = WebView(this).apply {
            setBackgroundColor(pal.bg)
            settings.javaScriptEnabled = true
            settings.domStorageEnabled = true // signatures, the last page of a document
            settings.allowFileAccess = false
            settings.allowContentAccess = false
            settings.setSupportZoom(false)
            settings.builtInZoomControls = false
            addJavascriptInterface(Bridge(), "FerrowPdf")
            webViewClient = object : WebViewClient() {
                override fun shouldInterceptRequest(view: WebView, req: WebResourceRequest): WebResourceResponse? = serve(req)
                override fun shouldOverrideUrlLoading(view: WebView, req: WebResourceRequest) = true
            }
            webChromeClient = object : WebChromeClient() {
                override fun onShowFileChooser(view: WebView, done: ValueCallback<Array<Uri>>, params: FileChooserParams): Boolean {
                    return picker.open(done, params)
                }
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
            .appendQueryParameter("on", hex(pal.onAccent))
            .appendQueryParameter("file", if (fromWeb) "0" else "1")
            .appendQueryParameter("private", if (incognito) "1" else "0")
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
            path == "/viewer.js" || path == "/viewer.css" -> asset("pdf$path")
            path == "/doc" -> doc()
            (path.startsWith("/pdfjs/") || path.startsWith("/fonts/")) && ".." !in path -> asset("pdf" + path)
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
        "ttf" -> "font/ttf"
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
            val conn = WebFetch.open(src.toString(), referer) { c ->
                c.setRequestProperty("User-Agent", ua)
                c.setRequestProperty("Accept", "application/pdf,*/*")
                c.setRequestProperty("Accept-Encoding", "identity")
            }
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

    // ---- saving

    /** Tells the page how saving ended. An empty error = the user changed their mind. */
    private fun answer(ok: Boolean, name: String = "", error: String = "") = runOnUiThread {
        val r = JSONObject().put("ok", ok).put("name", name).put("where", name).put("error", error)
        if (!isDestroyed) web.evaluateJavascript("window.ferrowPdfDone&&ferrowPdfDone($r)", null)
    }

    private fun write(to: Uri, bytes: ByteArray): Boolean {
        // "wt": a shorter document must not keep the old one's end. Some providers only know "rwt".
        for (mode in arrayOf("wt", "rwt")) try {
            contentResolver.openOutputStream(to, mode)?.use { it.write(bytes); return true }
        } catch (e: Exception) {}
        return false
    }

    private fun save(how: String, name: String, bytes: ByteArray) {
        if (how == "save" && src.scheme == "content") {
            if (write(src, bytes)) return answer(true)
            // The other app gave the file for reading only.
        }
        runOnUiThread {
            pending = bytes
            pendingExport = how == "export"
            try {
                startActivityForResult(Intent(Intent.ACTION_CREATE_DOCUMENT).addCategory(Intent.CATEGORY_OPENABLE).setType("application/pdf")
                    .putExtra(Intent.EXTRA_TITLE, name), SAVE)
            } catch (e: Exception) { pending = null; answer(false, error = "This device has no place to save files.") }
        }
    }

    override fun onRequestPermissionsResult(code: Int, names: Array<out String>, results: IntArray) {
        if (!asks.result(code)) super.onRequestPermissionsResult(code, names, results)
    }

    @Deprecated("Activity result API would need androidx")
    override fun onActivityResult(code: Int, result: Int, data: Intent?) {
        super.onActivityResult(code, result, data)
        if (code == PICK) picker.result(result == RESULT_OK, data)
        else if (code == SAVE) {
            val bytes = pending ?: return
            pending = null
            val to = data?.data?.takeIf { result == RESULT_OK } ?: return answer(false)
            val export = pendingExport
            Thread {
                if (!write(to, bytes)) return@Thread answer(false, error = "The file could not be saved there.")
                val old = src
                src = to
                val name = fileName()
                if (export) src = old
                answer(true, name)
            }.start()
        }
    }

    /** Hands the saved document itself to Android's print screen. */
    private class Paper(private val name: String, private val bytes: ByteArray) : PrintDocumentAdapter() {
        override fun onLayout(old: PrintAttributes?, new: PrintAttributes?, stop: CancellationSignal?, done: LayoutResultCallback, extras: Bundle?) =
            done.onLayoutFinished(PrintDocumentInfo.Builder(name).setContentType(PrintDocumentInfo.CONTENT_TYPE_DOCUMENT).build(), true)

        override fun onWrite(pages: Array<out PageRange>?, to: ParcelFileDescriptor, stop: CancellationSignal?, done: WriteResultCallback) = try {
            ParcelFileDescriptor.AutoCloseOutputStream(to).use { it.write(bytes) }
            done.onWriteFinished(arrayOf(PageRange.ALL_PAGES))
        } catch (e: Exception) { done.onWriteFailed(null) }
    }

    private inner class Bridge {
        @JavascriptInterface fun begin() { parts = ByteArrayOutputStream() }

        @JavascriptInterface fun part(b64: String) = parts.write(Base64.decode(b64, Base64.DEFAULT))

        private fun taken(): ByteArray = parts.toByteArray().also { parts = ByteArrayOutputStream() }

        @JavascriptInterface fun save(how: String, name: String) {
            val bytes = taken()
            Thread { this@PdfActivity.save(how, name, bytes) }.start()
        }

        @JavascriptInterface fun print(name: String) {
            val bytes = taken()
            runOnUiThread { (getSystemService(PRINT_SERVICE) as PrintManager).print(name, Paper(name, bytes), PrintAttributes.Builder().build()) }
        }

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
        private const val PICK = 1
        private const val SAVE = 2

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
