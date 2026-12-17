package com.erdevirlabs.ferrow

import android.app.Activity
import android.app.AlertDialog
import android.app.DownloadManager
import android.content.ComponentCallbacks2
import android.content.Context
import android.content.Intent
import android.graphics.Bitmap
import android.graphics.Color
import android.graphics.drawable.GradientDrawable
import android.net.Uri
import android.os.Build
import android.os.Bundle
import android.os.Environment
import android.os.Handler
import android.os.Looper
import android.os.Message
import android.text.TextUtils
import android.util.Log
import android.util.TypedValue
import android.view.GestureDetector
import android.view.Gravity
import android.view.KeyEvent
import android.view.MotionEvent
import android.view.View
import android.view.ViewGroup
import android.view.WindowInsets
import android.view.inputmethod.EditorInfo
import android.view.inputmethod.InputMethodManager
import android.webkit.CookieManager
import android.webkit.URLUtil
import android.webkit.ValueCallback
import android.webkit.WebChromeClient
import android.webkit.WebResourceRequest
import android.webkit.WebResourceResponse
import android.webkit.WebView
import android.webkit.WebViewClient
import android.widget.BaseAdapter
import android.widget.EditText
import android.widget.FrameLayout
import android.widget.LinearLayout
import android.widget.ListView
import android.widget.PopupMenu
import android.widget.ProgressBar
import android.widget.TextView
import android.widget.Toast
import java.io.ByteArrayInputStream
import java.net.URLEncoder
import java.util.concurrent.ConcurrentHashMap
import java.util.concurrent.atomic.AtomicInteger
import java.util.concurrent.atomic.AtomicLong
import kotlin.math.abs

/**
 * Ferrow Android shell (0.0.x beta): tabs on System WebView, thumb-first bottom bar, Rust ad blocking.
 *
 * Memory: at most [maxLive] tabs keep a WebView; the rest are hibernated (navigation history only,
 * form text and JS state are lost). WebView's single renderer never returns memory of destroyed
 * WebViews, so it is recycled (killed) when a hibernated tab wakes after [recycleEvery] page loads,
 * and after the app has been in the background for [BACKGROUND_RECYCLE_MS] or memory is low.
 *
 * Test extras (adb shell am start -n com.erdevirlabs.ferrow/.MainActivity --es urls "a,b" ...):
 *   urls      comma-separated URLs, each opened in a new tab (no session restore)
 *   dwellMs   wait per URL (default 8000)
 *   maxLive   live WebView limit (default 3)
 *   adblock   false turns blocking off
 *   recycle   recycle the renderer after this many page loads (default 8, 0 = never)
 * Results go to logcat tag "Ferrow".
 */
class MainActivity : Activity() {
    private class Tab(var url: String) {
        var title = ""
        var view: WebView? = null
        var state: Bundle? = null
        var lastUsed = System.nanoTime()
        var desktop = false
        val blocked = AtomicInteger()
    }

    private val tabs = ArrayList<Tab>()
    private var active = -1
    private var maxLive = 3
    private var recycleEvery = 8
    private var pagesSinceRecycle = 0
    private var autoMode = false
    @Volatile private var adblock = true

    private lateinit var root: LinearLayout
    private lateinit var container: FrameLayout
    private lateinit var address: EditText
    private lateinit var tabsButton: TextView
    private lateinit var progress: ProgressBar
    private val main = Handler(Looper.getMainLooper())
    private val prefs by lazy { getSharedPreferences("ferrow", Context.MODE_PRIVATE) }

    // Page URL per WebView, read from network threads in shouldInterceptRequest.
    private val pageUrl = ConcurrentHashMap<WebView, String>()

    // Timing of the interception path (Kotlin + JNI + Rust), nanoseconds; for the test report.
    private val samples = LongArray(1 shl 16)
    private val sampleCount = AtomicLong()
    private val blockedTotal = AtomicLong()

    private var fileCallback: ValueCallback<Array<Uri>>? = null
    private var fullscreen: View? = null
    private var inBackground = false
    private val backgroundRecycle = Runnable { if (inBackground) recycleRenderer() }

    override fun onCreate(savedInstanceState: Bundle?) {
        super.onCreate(savedInstanceState)
        maxLive = intent.getIntExtra("maxLive", 3).coerceAtLeast(1)
        recycleEvery = intent.getIntExtra("recycle", 8)
        adblock = intent.getBooleanExtra("adblock", prefs.getBoolean("adblock", true))
        buildUi()
        Filters.start(applicationContext)
        CookieManager.getInstance().setAcceptCookie(true)
        registerBack()

        val urls = intent.getStringExtra("urls")
        when {
            urls != null -> {
                autoMode = true
                runAuto(urls.split(',').map { it.trim() }.filter { it.isNotEmpty() }, intent.getLongExtra("dwellMs", 8000))
            }
            intent.action == Intent.ACTION_VIEW && intent.data != null -> { restoreSession(); newTab(intent.dataString!!) }
            else -> if (!restoreSession()) newTab(HOME)
        }
        if (!autoMode) main.postDelayed({ checkUpdates(silent = true) }, 4000)
    }

    override fun onNewIntent(intent: Intent) {
        super.onNewIntent(intent)
        if (intent.action == Intent.ACTION_VIEW && intent.data != null) newTab(intent.dataString!!)
    }

    // ---------------------------------------------------------------- UI

    private fun dp(v: Int) = TypedValue.applyDimension(TypedValue.COMPLEX_UNIT_DIP, v.toFloat(), resources.displayMetrics).toInt()

    private fun pill(color: Int, radius: Int) = GradientDrawable().apply { setColor(color); cornerRadius = dp(radius).toFloat() }

    private fun iconButton(label: String, size: Float = 22f, onClick: () -> Unit) = TextView(this).apply {
        text = label
        setTextColor(FG)
        textSize = size
        gravity = Gravity.CENTER
        isClickable = true
        background = pill(Color.TRANSPARENT, 12)
        setOnClickListener { onClick() }
        layoutParams = LinearLayout.LayoutParams(dp(46), dp(46))
    }

    private fun buildUi() {
        @Suppress("DEPRECATION") window.statusBarColor = BAR
        @Suppress("DEPRECATION") window.navigationBarColor = BAR
        container = FrameLayout(this).apply { setBackgroundColor(Color.WHITE) }
        progress = ProgressBar(this, null, android.R.attr.progressBarStyleHorizontal).apply {
            max = 100
            progressTintList = android.content.res.ColorStateList.valueOf(ACCENT)
            visibility = View.GONE
        }
        address = EditText(this).apply {
            setSingleLine()
            hint = "Search or type URL"
            setHintTextColor(0xFF8A9099.toInt())
            setTextColor(FG)
            textSize = 15f
            imeOptions = EditorInfo.IME_ACTION_GO
            inputType = android.text.InputType.TYPE_TEXT_VARIATION_URI
            background = pill(PILL, 20)
            setPadding(dp(16), 0, dp(16), 0)
            setSelectAllOnFocus(true)
            setOnEditorActionListener { _, id, ev ->
                if (id == EditorInfo.IME_ACTION_GO || ev?.keyCode == KeyEvent.KEYCODE_ENTER) {
                    go(text.toString()); true
                } else false
            }
        }
        tabsButton = TextView(this).apply {
            setTextColor(FG)
            textSize = 13f
            gravity = Gravity.CENTER
            background = GradientDrawable().apply { setStroke(dp(2), FG); cornerRadius = dp(6).toFloat() }
            layoutParams = LinearLayout.LayoutParams(dp(26), dp(26)).apply { setMargins(dp(10), 0, dp(10), 0) }
            setOnClickListener { showTabs() }
            setOnLongClickListener { newTab(HOME); true }
        }
        lateinit var menuAnchor: View
        val bar = LinearLayout(this).apply {
            orientation = LinearLayout.HORIZONTAL
            gravity = Gravity.CENTER_VERTICAL
            setBackgroundColor(BAR)
            setPadding(dp(4), dp(6), dp(4), dp(6))
            addView(iconButton("‹", 30f) { goBack() })
            addView(address, LinearLayout.LayoutParams(0, dp(42), 1f).apply { setMargins(dp(4), 0, dp(4), 0) })
            addView(tabsButton)
            menuAnchor = iconButton("⋮") { showMenu(menuAnchor) }
            addView(menuAnchor)
        }
        // Thumb-first: swipe left/right on the bar switches tabs.
        val swipe = GestureDetector(this, object : GestureDetector.SimpleOnGestureListener() {
            override fun onFling(e1: MotionEvent?, e2: MotionEvent, vx: Float, vy: Float): Boolean {
                if (e1 == null || abs(vx) < abs(vy) * 1.5 || abs(e2.x - e1.x) < dp(60)) return false
                if (tabs.size > 1) switchTo((active + if (vx < 0) 1 else tabs.size - 1) % tabs.size)
                return true
            }
        })
        bar.setOnTouchListener { _, ev -> swipe.onTouchEvent(ev) }
        address.setOnTouchListener { _, ev -> swipe.onTouchEvent(ev); false }

        root = LinearLayout(this).apply {
            orientation = LinearLayout.VERTICAL
            setBackgroundColor(BAR)
            addView(container, LinearLayout.LayoutParams(-1, 0, 1f))
            addView(progress, LinearLayout.LayoutParams(-1, dp(3)))
            addView(bar)
        }
        // Android 15+ draws edge to edge: pad for system bars and the keyboard.
        root.setOnApplyWindowInsetsListener { v, insets ->
            if (Build.VERSION.SDK_INT >= 30) {
                val b = insets.getInsets(WindowInsets.Type.systemBars() or WindowInsets.Type.ime())
                v.setPadding(b.left, b.top, b.right, b.bottom)
            } else {
                @Suppress("DEPRECATION")
                v.setPadding(insets.systemWindowInsetLeft, insets.systemWindowInsetTop, insets.systemWindowInsetRight, insets.systemWindowInsetBottom)
            }
            insets
        }
        setContentView(root)
    }

    private fun showMenu(anchor: View) {
        val tab = tabs.getOrNull(active) ?: return
        val p = PopupMenu(this, anchor)
        val m = p.menu
        m.add(0, 1, 0, "New tab")
        m.add(0, 2, 1, "Forward")
        m.add(0, 3, 2, "Reload")
        m.add(0, 4, 3, "Share")
        m.add(0, 5, 4, "Desktop site").apply { isCheckable = true; isChecked = tab.desktop }
        m.add(0, 6, 5, "Block ads and trackers").apply { isCheckable = true; isChecked = adblock }
        m.add(0, 7, 6, "Blocked on this page: ${tab.blocked.get()}").isEnabled = false
        m.add(0, 8, 7, "Update filter lists")
        m.add(0, 9, 8, "Check for updates")
        m.add(0, 10, 9, "About Ferrow")
        p.setOnMenuItemClickListener {
            when (it.itemId) {
                1 -> newTab(HOME)
                2 -> tab.view?.let { v -> if (v.canGoForward()) v.goForward() }
                3 -> tab.view?.reload()
                4 -> startActivity(Intent.createChooser(Intent(Intent.ACTION_SEND).setType("text/plain").putExtra(Intent.EXTRA_TEXT, tab.url), null))
                5 -> { tab.desktop = !tab.desktop; tab.view?.let { v -> applyUserAgent(v, tab); v.reload() } }
                6 -> { adblock = !adblock; prefs.edit().putBoolean("adblock", adblock).apply(); tab.view?.reload() }
                8 -> {
                    toast("Updating filter lists…")
                    Filters.updateNow(applicationContext) { ok -> main.post { toast(if (ok) "Filter lists updated (${Filters.info})" else "No update (offline?)") } }
                }
                9 -> checkUpdates(silent = false)
                10 -> AlertDialog.Builder(this).setTitle("Ferrow ${BuildConfig.VERSION_NAME}")
                    .setMessage("Fast, light browser with a Rust core.\n\nAd blocking: Brave adblock engine with uBlock Origin + EasyList filter lists.\nFilter engine: ${Filters.info}\n\n${Updates.RELEASES_URL}")
                    .setPositiveButton("OK", null).show()
            }
            true
        }
        p.show()
    }

    private fun showTabs() {
        val dialog = AlertDialog.Builder(this).setTitle("${tabs.size} tabs").setNegativeButton("Close", null)
            .setPositiveButton("New tab") { _, _ -> newTab(HOME) }.create()
        val list = ListView(this)
        val adapter = object : BaseAdapter() {
            override fun getCount() = tabs.size
            override fun getItem(i: Int) = tabs[i]
            override fun getItemId(i: Int) = i.toLong()
            override fun getView(i: Int, convert: View?, parent: ViewGroup?): View {
                val t = tabs[i]
                val row = LinearLayout(this@MainActivity).apply {
                    orientation = LinearLayout.HORIZONTAL
                    gravity = Gravity.CENTER_VERTICAL
                    setPadding(dp(16), dp(10), dp(4), dp(10))
                    if (i == active) background = pill(0x22FF7A1A, 8)
                }
                val text = TextView(this@MainActivity).apply {
                    val title = t.title.ifBlank { if (t.url == HOME) "New tab" else t.url }
                    val sleeping = if (t.view == null && i != active) "  · sleeping" else ""
                    text = title + "\n" + (if (t.url == HOME) "" else t.url) + sleeping
                    maxLines = 2
                    ellipsize = TextUtils.TruncateAt.END
                }
                row.addView(text, LinearLayout.LayoutParams(0, -2, 1f))
                row.addView(TextView(this@MainActivity).apply {
                    this.text = "✕"; textSize = 18f; gravity = Gravity.CENTER
                    setOnClickListener { closeTab(i); notifyDataSetChanged(); dialog.setTitle("${tabs.size} tabs") }
                }, LinearLayout.LayoutParams(dp(44), dp(44)))
                return row
            }
        }
        list.adapter = adapter
        list.setOnItemClickListener { _, _, i, _ -> switchTo(i); dialog.dismiss() }
        dialog.setView(list)
        dialog.show()
        list.setSelection(active)
    }

    private fun toast(s: String) = Toast.makeText(this, s, Toast.LENGTH_SHORT).show()

    private fun hideKeyboard() {
        (getSystemService(INPUT_METHOD_SERVICE) as InputMethodManager).hideSoftInputFromWindow(address.windowToken, 0)
        address.clearFocus()
    }

    private fun showAddress(tab: Tab) {
        if (!address.hasFocus()) address.setText(if (tab.url == HOME) "" else tab.url)
        tabsButton.text = if (tabs.size > 99) ":D" else "${tabs.size}"
    }

    private fun checkUpdates(silent: Boolean) {
        Updates.check(BuildConfig.VERSION_NAME) { tag ->
            main.post {
                if (isFinishing) return@post
                if (tag != null) {
                    AlertDialog.Builder(this).setTitle("Update available")
                        .setMessage("Ferrow $tag is available.")
                        .setPositiveButton("Download") { _, _ -> startActivity(Intent(Intent.ACTION_VIEW, Uri.parse("${Updates.RELEASES_URL}/tag/$tag"))) }
                        .setNegativeButton("Later", null).show()
                } else if (!silent) toast("Ferrow is up to date")
            }
        }
    }

    // ---------------------------------------------------------------- navigation and tabs

    private fun go(input: String) {
        val t = input.trim()
        if (t.isEmpty()) return
        val url = when {
            t.contains("://") || t.startsWith("about:") -> t
            t.contains('.') && !t.contains(' ') -> "https://$t"
            else -> "https://www.google.com/search?q=" + URLEncoder.encode(t, "UTF-8")
        }
        hideKeyboard()
        tabs.getOrNull(active)?.view?.loadUrl(url)
    }

    private fun goBack() {
        val v = tabs.getOrNull(active)?.view
        when {
            fullscreen != null -> exitFullscreen()
            v != null && v.canGoBack() -> v.goBack()
            tabs.size > 1 -> closeTab(active)
            else -> finish()
        }
    }

    private fun registerBack() {
        if (Build.VERSION.SDK_INT >= 33) {
            onBackInvokedDispatcher.registerOnBackInvokedCallback(android.window.OnBackInvokedDispatcher.PRIORITY_DEFAULT) { goBack() }
        }
    }

    @Deprecated("Pre-33 back handling")
    override fun onBackPressed() = goBack()

    private fun newTab(url: String): Tab {
        val t = Tab(url)
        tabs.add(t)
        switchTo(tabs.size - 1)
        return t
    }

    private fun closeTab(index: Int) {
        if (index !in tabs.indices) return
        val t = tabs.removeAt(index)
        t.view?.let { pageUrl.remove(it); (it.parent as? ViewGroup)?.removeView(it); it.destroy() }
        if (tabs.isEmpty()) { active = -1; newTab(HOME); return }
        if (index < active || active >= tabs.size) active--
        switchTo(active.coerceIn(0, tabs.size - 1))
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
        showAddress(tab)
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
        if (Build.VERSION.SDK_INT < 29) return
        val renderer = tabs.firstNotNullOfOrNull { it.view }?.webViewRenderProcess
        tabs.forEach { hibernate(it) }
        pagesSinceRecycle = 0
        Log.i(TAG, "recycle renderer")
        renderer?.terminate()
    }

    /** Renderer died (recycled or crashed): rebuild the tab from its navigation state. */
    private fun onRendererGone(tab: Tab, view: WebView) {
        if (tab.view !== view) return
        tab.state = Bundle().also { view.saveState(it) }
        pageUrl.remove(view)
        (view.parent as? ViewGroup)?.removeView(view)
        view.destroy()
        tab.view = null
        if (!inBackground && tabs.getOrNull(active) === tab) main.post { switchTo(active) }
    }

    override fun onStart() {
        super.onStart()
        inBackground = false
        main.removeCallbacks(backgroundRecycle)
        if (active in tabs.indices && tabs[active].view == null) switchTo(active)
    }

    override fun onStop() {
        super.onStop()
        inBackground = true
        saveSession()
        // Not at once: users leave for an SMS code or authenticator and expect the form to survive.
        if (recycleEvery > 0) main.postDelayed(backgroundRecycle, BACKGROUND_RECYCLE_MS)
    }

    override fun onTrimMemory(level: Int) {
        super.onTrimMemory(level)
        @Suppress("DEPRECATION")
        if (inBackground && level >= ComponentCallbacks2.TRIM_MEMORY_BACKGROUND) recycleRenderer()
    }

    private fun saveSession() {
        if (autoMode) return
        prefs.edit().putString("tabs", tabs.joinToString("\n") { it.url }).putInt("active", active).apply()
    }

    private fun restoreSession(): Boolean {
        val urls = prefs.getString("tabs", null)?.split("\n")?.filter { it.isNotBlank() } ?: return false
        if (urls.isEmpty()) return false
        urls.forEach { tabs.add(Tab(it)) }
        switchTo(prefs.getInt("active", 0).coerceIn(0, tabs.size - 1))
        return true
    }

    // ---------------------------------------------------------------- WebView

    private fun applyUserAgent(v: WebView, tab: Tab) {
        v.settings.userAgentString = if (tab.desktop)
            "Mozilla/5.0 (X11; Linux x86_64) AppleWebKit/537.36 (KHTML, like Gecko) Chrome/158.0.0.0 Safari/537.36" else null
        v.settings.useWideViewPort = true
        v.settings.loadWithOverviewMode = tab.desktop
    }

    private fun injectCosmetics(view: WebView, url: String) {
        if (!adblock || !Filters.ready || !url.startsWith("http")) return
        val js = Native.pageScript(url)
        if (js.isNotEmpty()) view.evaluateJavascript(js, null)
    }

    private fun makeWebView(tab: Tab): WebView = WebView(this).apply {
        settings.javaScriptEnabled = true
        settings.domStorageEnabled = true
        settings.allowFileAccess = true // only for file:///android_asset/home.html
        settings.setSupportMultipleWindows(true)
        settings.builtInZoomControls = true
        settings.displayZoomControls = false
        applyUserAgent(this, tab)
        CookieManager.getInstance().setAcceptThirdPartyCookies(this, false)
        setDownloadListener { url, ua, disposition, mime, _ -> download(url, ua, disposition, mime) }
        webViewClient = object : WebViewClient() {
            override fun onPageStarted(view: WebView, url: String, favicon: Bitmap?) {
                pageUrl[view] = url
                tab.url = url
                tab.blocked.set(0)
                pagesSinceRecycle++
                if (tabs.getOrNull(active) === tab) showAddress(tab)
            }

            override fun onPageCommitVisible(view: WebView, url: String) = injectCosmetics(view, url)

            override fun onPageFinished(view: WebView, url: String) {
                injectCosmetics(view, url)
                if (tabs.getOrNull(active) === tab) showAddress(tab)
            }

            override fun shouldOverrideUrlLoading(view: WebView, req: WebResourceRequest): Boolean {
                val scheme = req.url.scheme ?: return false
                if (scheme in setOf("http", "https", "file", "about", "data", "javascript")) return false
                // intent:, market:, tel:, mailto: ... go to other apps.
                try {
                    val i = if (scheme == "intent") Intent.parseUri(req.url.toString(), Intent.URI_INTENT_SCHEME) else Intent(Intent.ACTION_VIEW, req.url)
                    i.addCategory(Intent.CATEGORY_BROWSABLE)
                    i.component = null
                    i.selector = null
                    startActivity(i)
                } catch (e: Exception) {
                    Log.w(TAG, "no app for ${req.url}")
                }
                return true
            }

            override fun onRenderProcessGone(view: WebView, detail: android.webkit.RenderProcessGoneDetail): Boolean {
                onRendererGone(tab, view)
                return true
            }

            override fun shouldInterceptRequest(view: WebView, req: WebResourceRequest): WebResourceResponse? {
                if (!adblock || !Filters.ready) return null
                val start = System.nanoTime()
                val url = req.url.toString()
                if (!url.startsWith("http")) return null
                val isMain = req.isForMainFrame
                if (isMain) pageUrl[view] = url
                val source = pageUrl[view] ?: url
                val block = Native.shouldBlock(url, source, req.requestHeaders["Accept"] ?: "", isMain)
                val n = sampleCount.getAndIncrement()
                samples[(n and 0xFFFF).toInt()] = System.nanoTime() - start
                if (!block) return null
                blockedTotal.incrementAndGet()
                tab.blocked.incrementAndGet()
                return WebResourceResponse("text/plain", "utf-8", ByteArrayInputStream(ByteArray(0)))
            }
        }
        webChromeClient = object : WebChromeClient() {
            override fun onProgressChanged(view: WebView, p: Int) {
                if (tabs.getOrNull(active) !== tab) return
                this@MainActivity.progress.progress = p
                this@MainActivity.progress.visibility = if (p in 1..99) View.VISIBLE else View.GONE
            }

            override fun onReceivedTitle(view: WebView, title: String?) { tab.title = title ?: "" }

            override fun onCreateWindow(view: WebView, dialog: Boolean, userGesture: Boolean, msg: Message): Boolean {
                if (!userGesture) return false // no pop-ups without a tap
                val t = Tab("")
                val v = makeWebView(t)
                t.view = v
                tabs.add(t)
                switchTo(tabs.size - 1)
                (msg.obj as WebView.WebViewTransport).webView = v
                msg.sendToTarget()
                return true
            }

            override fun onCloseWindow(window: WebView) {
                val i = tabs.indexOfFirst { it.view === window }
                if (i >= 0) closeTab(i)
            }

            override fun onShowFileChooser(view: WebView, cb: ValueCallback<Array<Uri>>, params: FileChooserParams): Boolean {
                fileCallback?.onReceiveValue(null)
                fileCallback = cb
                return try {
                    @Suppress("DEPRECATION") startActivityForResult(params.createIntent(), REQ_FILE)
                    true
                } catch (e: Exception) {
                    fileCallback = null
                    false
                }
            }

            override fun onShowCustomView(v: View, callback: CustomViewCallback) {
                fullscreen = v
                (window.decorView as FrameLayout).addView(v, FrameLayout.LayoutParams(-1, -1))
                @Suppress("DEPRECATION")
                window.decorView.systemUiVisibility = View.SYSTEM_UI_FLAG_FULLSCREEN or View.SYSTEM_UI_FLAG_HIDE_NAVIGATION or View.SYSTEM_UI_FLAG_IMMERSIVE_STICKY
            }

            override fun onHideCustomView() = exitFullscreen()
        }
    }

    private fun exitFullscreen() {
        fullscreen?.let { (window.decorView as FrameLayout).removeView(it) }
        fullscreen = null
        @Suppress("DEPRECATION")
        window.decorView.systemUiVisibility = 0
    }

    @Deprecated("Simple file chooser result")
    override fun onActivityResult(requestCode: Int, resultCode: Int, data: Intent?) {
        @Suppress("DEPRECATION") super.onActivityResult(requestCode, resultCode, data)
        if (requestCode == REQ_FILE) {
            fileCallback?.onReceiveValue(WebChromeClient.FileChooserParams.parseResult(resultCode, data))
            fileCallback = null
        }
    }

    private fun download(url: String, ua: String, disposition: String?, mime: String?) {
        try {
            val name = URLUtil.guessFileName(url, disposition, mime)
            val req = DownloadManager.Request(Uri.parse(url))
                .setMimeType(mime)
                .addRequestHeader("User-Agent", ua)
                .addRequestHeader("Cookie", CookieManager.getInstance().getCookie(url) ?: "")
                .setNotificationVisibility(DownloadManager.Request.VISIBILITY_VISIBLE_NOTIFY_COMPLETED)
                .setDestinationInExternalPublicDir(Environment.DIRECTORY_DOWNLOADS, name)
            (getSystemService(DOWNLOAD_SERVICE) as DownloadManager).enqueue(req)
            toast("Downloading $name")
        } catch (e: Exception) {
            toast("Download failed: ${e.message}")
        }
    }

    // ---------------------------------------------------------------- test mode

    private fun runAuto(urls: List<String>, dwellMs: Long) {
        fun step(i: Int) {
            if (i >= urls.size) {
                main.postDelayed({ report("FERROW_DONE") }, dwellMs)
                return
            }
            newTab(urls[i])
            main.postDelayed({ step(i + 1) }, dwellMs)
        }
        fun waitReady() {
            if (Filters.ready || !adblock) step(0) else main.postDelayed({ waitReady() }, 100)
        }
        waitReady()
    }

    private fun report(tag: String) {
        val n = sampleCount.get().coerceAtMost(samples.size.toLong()).toInt()
        val sorted = samples.copyOf(n).also { it.sort() }
        fun pct(p: Double) = if (n == 0) 0 else sorted[((n - 1) * p).toInt()] / 1000
        Log.i(TAG, "$tag tabs=${tabs.size} live=${tabs.count { it.view != null }} maxLive=$maxLive " +
            "requests=${sampleCount.get()} blocked=${blockedTotal.get()} " +
            "us_p50=${pct(0.5)} us_p95=${pct(0.95)} us_p99=${pct(0.99)} us_max=${pct(1.0)}")
    }

    override fun onDestroy() {
        tabs.forEach { it.view?.destroy() }
        super.onDestroy()
    }

    companion object {
        const val TAG = "Ferrow"
        const val HOME = "file:///android_asset/home.html"
        private const val REQ_FILE = 7
        private const val BACKGROUND_RECYCLE_MS = 5 * 60 * 1000L
        private const val BAR = 0xFF15171A.toInt()
        private const val PILL = 0xFF262A30.toInt()
        private const val FG = 0xFFECEEF1.toInt()
        private const val ACCENT = 0xFFFF7A1A.toInt()
    }
}
