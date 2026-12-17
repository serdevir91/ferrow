package com.erdevirlabs.ferrow

import android.app.Activity
import android.graphics.Bitmap
import android.os.Bundle
import android.os.Handler
import android.os.Looper
import android.util.Log
import android.view.KeyEvent
import android.view.ViewGroup
import android.view.inputmethod.EditorInfo
import android.webkit.WebResourceRequest
import android.webkit.WebResourceResponse
import android.webkit.WebView
import android.webkit.WebViewClient
import android.widget.Button
import android.widget.EditText
import android.widget.FrameLayout
import android.widget.LinearLayout
import java.io.ByteArrayInputStream
import java.util.concurrent.ConcurrentHashMap
import java.util.concurrent.atomic.AtomicLong
import kotlin.concurrent.thread

/**
 * Phase 0 spike: tabs with hibernation (at most [maxLive] live WebViews), Rust ad blocking in
 * shouldInterceptRequest with timing, and plain WebView autofill for the Google Password Manager test.
 *
 * Test extras (adb shell am start -n com.erdevirlabs.ferrow/.MainActivity --es urls "a,b" ...):
 *   urls      comma-separated URLs, each opened in a new tab
 *   dwellMs   wait per URL (default 8000)
 *   maxLive   live WebView limit (default 3)
 *   adblock   false turns blocking off
 *   recycle   restart the shared renderer after this many page loads (0 = never, default 0)
 * Results go to logcat tag "Ferrow".
 */
class MainActivity : Activity() {
    private class Tab(var url: String) {
        var view: WebView? = null
        var state: Bundle? = null
        var lastUsed = System.nanoTime()
    }

    private val tabs = ArrayList<Tab>()
    private var active = -1
    private var maxLive = 3
    private var adblock = true
    private var recycleEvery = 0
    private var pagesSinceRecycle = 0
    @Volatile private var blockerReady = false

    private lateinit var container: FrameLayout
    private lateinit var address: EditText
    private lateinit var tabsButton: Button
    private val main = Handler(Looper.getMainLooper())

    // Page URL per WebView, read from the network threads in shouldInterceptRequest.
    private val pageUrl = ConcurrentHashMap<WebView, String>()

    // Timing of the whole interception path (Kotlin + JNI + Rust), nanoseconds.
    private val samples = LongArray(1 shl 16)
    private val sampleCount = AtomicLong()
    private val blocked = AtomicLong()

    override fun onCreate(savedInstanceState: Bundle?) {
        super.onCreate(savedInstanceState)
        maxLive = intent.getIntExtra("maxLive", 3).coerceAtLeast(1)
        adblock = intent.getBooleanExtra("adblock", true)
        recycleEvery = intent.getIntExtra("recycle", 0)
        buildUi()
        thread(name = "blocker-init") {
            val lists = arrayOf("easylist.txt", "easyprivacy.txt").map { name ->
                assets.open(name).bufferedReader().use { it.readText() }
            }.toTypedArray()
            val info = Native.initBlocker(lists)
            blockerReady = true
            Log.i(TAG, "blocker $info")
        }
        val urls = intent.getStringExtra("urls")
        if (urls != null) runAuto(urls.split(',').map { it.trim() }.filter { it.isNotEmpty() },
            intent.getLongExtra("dwellMs", 8000))
        else newTab("https://www.google.com")
    }

    private fun buildUi() {
        container = FrameLayout(this)
        address = EditText(this).apply {
            setSingleLine()
            imeOptions = EditorInfo.IME_ACTION_GO
            setOnEditorActionListener { _, id, ev ->
                if (id == EditorInfo.IME_ACTION_GO || ev?.keyCode == KeyEvent.KEYCODE_ENTER) {
                    open(text.toString()); true
                } else false
            }
        }
        tabsButton = Button(this).apply { setOnClickListener { switchTo((active + 1) % tabs.size) } }
        val newButton = Button(this).apply { text = "+"; setOnClickListener { newTab("https://www.google.com") } }
        val bar = LinearLayout(this).apply {
            orientation = LinearLayout.HORIZONTAL
            addView(address, LinearLayout.LayoutParams(0, ViewGroup.LayoutParams.WRAP_CONTENT, 1f))
            addView(tabsButton)
            addView(newButton)
        }
        setContentView(LinearLayout(this).apply {
            orientation = LinearLayout.VERTICAL
            addView(container, LinearLayout.LayoutParams(ViewGroup.LayoutParams.MATCH_PARENT, 0, 1f))
            addView(bar) // bottom bar: thumb-first
        })
    }

    private fun open(input: String) {
        val t = input.trim()
        val url = when {
            t.contains("://") -> t
            t.contains('.') && !t.contains(' ') -> "https://$t"
            else -> "https://www.google.com/search?q=" + java.net.URLEncoder.encode(t, "UTF-8")
        }
        tabs.getOrNull(active)?.view?.loadUrl(url)
    }

    private fun newTab(url: String) {
        tabs.add(Tab(url))
        switchTo(tabs.size - 1)
    }

    private fun switchTo(index: Int) {
        if (index !in tabs.indices) return
        container.removeAllViews()
        active = index
        val tab = tabs[index]
        tab.lastUsed = System.nanoTime()
        // A hibernated tab reloads anyway, so this is the one moment a renderer restart costs nothing visible.
        if (tab.view == null && recycleEvery > 0 && pagesSinceRecycle >= recycleEvery) recycleRenderer()
        val view = tab.view ?: wake(tab)
        container.addView(view, FrameLayout.LayoutParams(-1, -1))
        address.setText(tab.url)
        tabsButton.text = "${tabs.size}"
        enforceLiveLimit()
    }

    /** Creates a WebView for a hibernated or new tab. */
    private fun wake(tab: Tab): WebView {
        val v = makeWebView(tab)
        val st = tab.state
        if (st != null) v.restoreState(st) ?: v.loadUrl(tab.url) else v.loadUrl(tab.url)
        tab.state = null
        tab.view = v
        return v
    }

    /** Saves navigation state and destroys the tab's WebView. */
    private fun hibernate(t: Tab) {
        val v = t.view ?: return
        t.state = Bundle().also { v.saveState(it) }
        pageUrl.remove(v)
        (v.parent as? ViewGroup)?.removeView(v)
        v.destroy()
        t.view = null
    }

    /** Keeps at most [maxLive] WebViews; least recently used ones are hibernated. */
    private fun enforceLiveLimit() {
        val live = tabs.filter { it.view != null }.sortedBy { it.lastUsed }
        var extra = live.size - maxLive
        for (t in live) {
            if (extra <= 0) break
            if (t === tabs[active]) continue
            hibernate(t)
            extra--
        }
    }

    /**
     * WebView has one renderer process per app, and it keeps the memory of destroyed WebViews.
     * Hibernate every tab, then kill the renderer; the next WebView starts a fresh one.
     */
    private fun recycleRenderer() {
        if (android.os.Build.VERSION.SDK_INT < 29) return
        val renderer = tabs.firstNotNullOfOrNull { it.view }?.webViewRenderProcess
        tabs.forEach { hibernate(it) }
        pagesSinceRecycle = 0
        Log.i(TAG, "recycle renderer")
        renderer?.terminate()
    }

    override fun onStop() {
        super.onStop()
        // In the background nothing needs a live page: free the renderer entirely.
        if (recycleEvery > 0) recycleRenderer()
    }

    override fun onStart() {
        super.onStart()
        if (active in tabs.indices && tabs[active].view == null) switchTo(active)
    }

    /** Renderer died (recycled or crashed): rebuild each live tab from its navigation state. */
    private fun onRendererGone(tab: Tab, view: WebView) {
        if (tab.view !== view) return
        tab.state = Bundle().also { view.saveState(it) }
        pageUrl.remove(view)
        (view.parent as? ViewGroup)?.removeView(view)
        view.destroy()
        tab.view = null
        if (tabs.getOrNull(active) === tab) main.post { switchTo(active) }
    }

    private fun makeWebView(tab: Tab): WebView = WebView(this).apply {
        settings.javaScriptEnabled = true
        settings.domStorageEnabled = true
        webViewClient = object : WebViewClient() {
            override fun onPageStarted(view: WebView, url: String, favicon: Bitmap?) {
                pageUrl[view] = url
                tab.url = url
                pagesSinceRecycle++
                if (tabs.getOrNull(active) === tab) address.setText(url)
            }

            override fun onRenderProcessGone(view: WebView, detail: android.webkit.RenderProcessGoneDetail): Boolean {
                onRendererGone(tab, view)
                return true
            }

            override fun shouldInterceptRequest(view: WebView, req: WebResourceRequest): WebResourceResponse? {
                if (!adblock || !blockerReady) return null
                val start = System.nanoTime()
                val url = req.url.toString()
                val main = req.isForMainFrame
                if (main) pageUrl[view] = url
                val source = pageUrl[view] ?: url
                val block = Native.shouldBlock(url, source, req.requestHeaders["Accept"] ?: "", main)
                val n = sampleCount.getAndIncrement()
                samples[(n and 0xFFFF).toInt()] = System.nanoTime() - start
                if (!block) return null
                blocked.incrementAndGet()
                return WebResourceResponse("text/plain", "utf-8", ByteArrayInputStream(ByteArray(0)))
            }
        }
    }

    private fun runAuto(urls: List<String>, dwellMs: Long) {
        // Wait for the blocker so every page is measured the same way.
        fun step(i: Int) {
            if (i >= urls.size) {
                main.postDelayed({ report("FERROW_DONE") }, dwellMs)
                return
            }
            newTab(urls[i])
            main.postDelayed({ step(i + 1) }, dwellMs)
        }
        fun waitReady() {
            if (blockerReady || !adblock) step(0) else main.postDelayed({ waitReady() }, 100)
        }
        waitReady()
    }

    private fun report(tag: String) {
        val n = sampleCount.get().coerceAtMost(samples.size.toLong()).toInt()
        val sorted = samples.copyOf(n).also { it.sort() }
        fun pct(p: Double) = if (n == 0) 0 else sorted[((n - 1) * p).toInt()] / 1000
        Log.i(TAG, "$tag tabs=${tabs.size} live=${tabs.count { it.view != null }} maxLive=$maxLive " +
            "requests=${sampleCount.get()} blocked=${blocked.get()} " +
            "us_p50=${pct(0.5)} us_p95=${pct(0.95)} us_p99=${pct(0.99)} us_max=${pct(1.0)}")
    }

    override fun onKeyDown(keyCode: Int, event: KeyEvent?): Boolean {
        val v = tabs.getOrNull(active)?.view
        if (keyCode == KeyEvent.KEYCODE_BACK && v != null && v.canGoBack()) { v.goBack(); return true }
        return super.onKeyDown(keyCode, event)
    }

    override fun onDestroy() {
        tabs.forEach { it.view?.destroy() }
        super.onDestroy()
    }

    companion object { const val TAG = "Ferrow" }
}
