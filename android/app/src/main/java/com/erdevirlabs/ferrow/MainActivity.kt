package com.erdevirlabs.ferrow

import android.app.Activity
import android.app.DownloadManager
import android.content.ClipData
import android.content.ClipboardManager
import android.content.ComponentCallbacks2
import android.content.Context
import android.content.Intent
import android.content.pm.ActivityInfo
import android.content.res.ColorStateList
import android.content.res.Configuration
import android.graphics.Bitmap
import android.graphics.BitmapFactory
import android.graphics.Canvas
import android.graphics.Color
import android.net.Uri
import android.os.Build
import android.os.Bundle
import android.os.Environment
import android.os.Handler
import android.os.Looper
import android.os.Message
import android.text.Editable
import android.text.TextUtils
import android.text.TextWatcher
import android.util.Log
import android.view.GestureDetector
import android.view.Gravity
import android.view.KeyEvent
import android.view.MotionEvent
import android.view.View
import android.view.ViewGroup
import android.view.WindowInsets
import android.view.WindowInsetsController
import android.view.WindowManager
import android.view.inputmethod.EditorInfo
import android.view.inputmethod.InputMethodManager
import android.webkit.CookieManager
import android.webkit.URLUtil
import android.webkit.ValueCallback
import android.webkit.WebChromeClient
import android.webkit.WebResourceRequest
import android.webkit.WebResourceResponse
import android.webkit.WebSettings
import android.webkit.WebView
import android.webkit.WebViewClient
import android.widget.BaseAdapter
import android.widget.EditText
import android.widget.FrameLayout
import android.widget.ImageView
import android.widget.LinearLayout
import android.widget.ListPopupWindow
import android.widget.PopupMenu
import android.widget.ProgressBar
import android.widget.TextView
import org.json.JSONArray
import org.json.JSONObject
import java.io.ByteArrayInputStream
import java.io.File
import java.util.Locale
import java.util.concurrent.ConcurrentHashMap
import java.util.concurrent.atomic.AtomicLong
import kotlin.math.abs

/**
 * Ferrow Android browser: tabs on System WebView, Rust ad blocking, layout chosen by the user
 * (address bar top or bottom, tab strip, button order).
 *
 * Memory: at most [maxLive] tabs keep a WebView; the rest sleep (navigation history only, form
 * text and JS state are lost). WebView's single renderer never returns memory of destroyed
 * WebViews, so it is recycled (killed) when a sleeping tab wakes after [recycleEvery] page loads,
 * and after the app has been in the background for [BACKGROUND_RECYCLE_MS] or memory is low.
 *
 * Test extras (adb shell am start -n com.erdevirlabs.ferrow/.MainActivity --es urls "a,b" ...):
 *   urls      comma-separated URLs, each opened in a new tab (no session restore)
 *   dwellMs   wait per URL (default 8000)
 *   maxLive   awake WebView limit (default: setting, 0 = unlimited)
 *   adblock   false turns blocking off
 *   recycle   recycle the renderer after this many page loads (default 8, 0 = never)
 * Debug builds only. Results go to logcat tag "Ferrow".
 */
open class MainActivity : Activity(), TabHost, PanelHost, HomeHost, ExtRuntime.Host {
    override val tabs = ArrayList<Tab>()
    override var active = -1
    override val homeUrl = HOME

    private lateinit var p: Prefs
    private val pwUi by lazy { PasswordUi(this, ui, incognito, p) }
    private lateinit var pal: Palette
    private lateinit var ui: Ui
    private lateinit var store: Store
    private val runtimeAsk by lazy { RuntimeAsk(this) }
    /** Certificate, server sign-in, HTTPS only (PageTrust.kt). */
    private val trust by lazy { PageTrust(this, ui) { snackText(it) } }
    private val sitePerms by lazy { SitePermUi(this, ui, runtimeAsk) { snackText(it) } }
    private val filePicker by lazy { FilePicker(this, ui, runtimeAsk, REQ_FILE) { snackText(it) } }
    private val jsDialogs by lazy { JsDialogs(this, ui) }
    private val appLinks by lazy { ExternalLink(this, ui, incognito) { snackText(it) } }
    private var maxLiveOverride = 0
    private var recycleEvery = 8
    private var pagesSinceRecycle = 0
    private var autoMode = false
    @Volatile private var adblock = true
    private var adblockOverride: Boolean? = null
    @Volatile private var allowSites: Set<String> = emptySet()
    private val closed = ArrayDeque<ClosedTab>()
    private var bookmarked = false
    private var layoutKey = ""

    // Browser chrome; rebuilt when the layout settings change. [container] holds the WebViews and survives rebuilds.
    private lateinit var container: FrameLayout
    /** Disc of "pull down to refresh", over the page. */
    private lateinit var refresher: PullRefresh
    /** [container] with the native new tab page ([home]) over it. */
    private lateinit var pageArea: FrameLayout
    private var home: HomeView? = null
    private var itemsSeen = Sync.itemsApplied
    /** Settings or the new tab page came from another device: show them now. */
    private val syncItems: () -> Unit = {
        if (Sync.itemsApplied != itemsSeen && !isFinishing) {
            itemsSeen = Sync.itemsApplied
            applyPrefs()
            home?.reload()
        }
    }
    /** The tab [home] was last shown for. */
    private var homeTab: Tab? = null
    private lateinit var address: EditText
    private lateinit var secIcon: ImageView
    private lateinit var shield: TextView
    private lateinit var progress: ProgressBar
    private lateinit var findBar: LinearLayout
    private lateinit var findInput: EditText
    private lateinit var findCount: TextView
    private lateinit var toolbarRow: View
    private lateinit var switcher: TabSwitcher
    private lateinit var rootView: View
    private var strip: TabStrip? = null
    private val tabCounters = ArrayList<TextView>()
    private val reloadButtons = ArrayList<ImageView>()
    private val starButtons = ArrayList<ImageView>()
    private lateinit var clearButton: ImageView
    private lateinit var pillReload: ImageView
    private var suggest: ListPopupWindow? = null
    private var suggestRows: List<Sug> = emptyList()
    private var suggestQuery = ""
    private var suggestGen = 0
    private val suggestIo = java.util.concurrent.Executors.newSingleThreadExecutor { r -> Thread(r, "suggest").apply { isDaemon = true } }

    /** True in [IncognitoActivity]: own process and WebView data, nothing written to history, session or thumbnails. */
    override val incognito: Boolean get() = false

    private val main = Handler(Looper.getMainLooper())
    private val thumbIo = java.util.concurrent.Executors.newSingleThreadExecutor { r -> Thread(r, "thumbs").apply { isDaemon = true } }

    // Page URL per WebView, read from network threads in shouldInterceptRequest.
    private val pageUrl = ConcurrentHashMap<WebView, String>()

    // Timing of the interception path (Kotlin + JNI + Rust), nanoseconds; for the test report.
    private val samples = LongArray(1 shl 16)
    private val sampleCount = AtomicLong()
    private val blockedTotal = AtomicLong()

    /** Page full screen + Ferrow's player overlay on this window (VideoScreen.kt). */
    private val video by lazy { VideoScreen(this) { ui.systemBars(rootView); if (recreateAfterVideo) { recreateAfterVideo = false; Motion.recreate(this) } } }
    /** The tab whose page is in full screen or handed a video to the player overlay. */
    private var videoTab: Tab? = null
    private var recreateAfterVideo = false
    private var inBackground = false
    private val backgroundRecycle = Runnable { if (inBackground) recycleRenderer() }

    private val maxLive get() = if (maxLiveOverride > 0) maxLiveOverride else if (p.maxLive <= 0) Int.MAX_VALUE else p.maxLive.coerceIn(1, 8)
    /** No tab limit: tabs keep their page; the renderer is only recycled when Android is short of memory. */
    private val unlimited get() = maxLive == Int.MAX_VALUE
    private fun homePage() = p.homeUrl.ifBlank { if (incognito) "$HOME?incognito" else HOME }

    /** Tabs kept across recreate() (theme change). WebViews are destroyed; tabs wake from their state. */
    private class Retained(val tabs: List<Tab>, val active: Int, val closed: List<ClosedTab>)

    override fun onCreate(savedInstanceState: Bundle?) {
        p = Prefs(this, incognito)
        pal = Ui.applyTheme(this, p, incognito)
        super.onCreate(savedInstanceState)
        if (handOver(savedInstanceState)) return
        if (incognito && !p.incognitoScreenshots) window.addFlags(android.view.WindowManager.LayoutParams.FLAG_SECURE)
        Stats.init(applicationContext, persist = !incognito)
        Extensions.load(this)
        ui = Ui(this, pal)
        ExtRuntime.init(this)
        ExtRuntime.host = this
        if (!incognito) ExtInstall.dailyCheck(this)
        store = Store.get(this)
        // Test extras: any app can send them, so release builds ignore them.
        if (BuildConfig.DEBUG) {
            maxLiveOverride = intent.getIntExtra("maxLive", 0)
            recycleEvery = intent.getIntExtra("recycle", 8)
            if (intent.hasExtra("adblock")) adblockOverride = intent.getBooleanExtra("adblock", true)
        }
        adblock = adblockOverride ?: p.adblock
        trust.httpsOnly = p.httpsOnly
        allowSites = p.allowSites
        sitePlayers = p.sitePlayers
        container = FrameLayout(this).apply { setBackgroundColor(pal.bg) }
        buildChrome()
        Filters.start(applicationContext, download = !incognito && Profile.isDefault)
        CookieManager.getInstance().setAcceptCookie(true)
        registerBack()
        if (!incognito) Downloads.resumeAll(this)
        main.postDelayed({
            if (isFinishing) return@postDelayed
            // First start: default browser question; the gesture tip waits for the next start.
            if (!incognito && Profile.isDefault && !autoMode && !p.defaultAsked) DefaultBrowser.offer(this, ui, p) else gestureTip()
        }, 1500)

        @Suppress("DEPRECATION") val retained = lastNonConfigurationInstance as? Retained ?: adopted
        val urls = if (BuildConfig.DEBUG) intent.getStringExtra("urls") else null
        val link = sharedAddress(intent)
        when {
            retained != null -> {
                tabs.addAll(retained.tabs)
                closed.addAll(retained.closed)
                switchTo(retained.active.coerceIn(0, tabs.size - 1))
                if (adopted != null) {
                    (link ?: intent.getStringExtra("url") ?: homePage().takeIf { intent.getBooleanExtra("newTab", false) })?.let { newTab(it, next = false) }
                    guard?.leftFromOwnScreen()
                    adopted = null
                }
            }
            incognito -> { newTab(intent.getStringExtra("url") ?: homePage(), next = false); if (intent.getBooleanExtra("downloads", false)) openDownloads() }
            urls != null -> {
                autoMode = true
                runAuto(urls.split(',').map { it.trim() }.filter { it.isNotEmpty() }, intent.getLongExtra("dwellMs", 8000))
            }
            // Android brings a killed window back with the intent that once started it: that link is already a saved tab.
            link != null && (savedInstanceState != null || intent.flags and Intent.FLAG_ACTIVITY_LAUNCHED_FROM_HISTORY != 0) ->
                if (!restoreSession()) newTab(link, next = false)
            link != null -> { restoreSession(); newTab(link, next = false) }
            else -> { if (!restoreSession()) newTab(homePage()); if (!p.tabletTabs && Tablet.device(this)) p.tabletTabs = true }
        }
        if (!autoMode && retained == null && !incognito && Profile.isDefault) Updates.cleanup(this)
        Motion.fadeIn(this) // theme or accent change: the old look fades out
        if (savedInstanceState == null) signInRequest(intent)
    }

    /** Tabs of a window whose picture in picture was closed; that window cannot come back to the screen by itself. */
    private var adopted: Retained? = null
    /** The tabs went to a new window: nothing to save or wipe here. */
    private var gaveTabs = false

    private fun giveTabs(): Retained {
        dying.toList().forEach { dropPage(it) }
        tabs.forEach { hibernate(it) }
        val r = Retained(ArrayList(tabs), active, ArrayList(closed))
        tabs.clear()
        gaveTabs = true
        guard?.release()
        finish()
        return r
    }

    /** This window only passed its link on to the real one (see [handOver]) and was never set up. */
    private var handedOver = false

    /**
     * One window per profile. Android starts another one inside the task of an app that opens a link without NEW_TASK, or
     * on top of an open settings screen. Two windows keep two tab lists and save them over each other: tabs opened in one
     * were gone and an old tab was back on screen when the other one showed. So the link goes to the window that is there.
     */
    private fun handOver(saved: Bundle?): Boolean {
        @Suppress("DEPRECATION") if (lastNonConfigurationInstance != null) { mainWindow = java.lang.ref.WeakReference(this); return false }
        val other = mainWindow?.get()?.takeIf { it !== this && !it.isFinishing && !it.isDestroyed }
        // Picture in picture moved the other window into a task of its own, out of recent apps.
        if (other != null && other.pipOn) {
            handedOver = true
            finish()
            other.startActivity(Intent(intent).setClass(other, javaClass).setFlags(Intent.FLAG_ACTIVITY_REORDER_TO_FRONT))
            return true
        }
        if (other != null && other.pipClosed) {
            adopted = other.giveTabs()
            mainWindow = java.lang.ref.WeakReference(this)
            return false
        }
        if (incognito) { mainWindow = java.lang.ref.WeakReference(this); return false }
        val ownTask = try {
            (getSystemService(ACTIVITY_SERVICE) as android.app.ActivityManager).appTasks.any {
                @Suppress("DEPRECATION") (if (Build.VERSION.SDK_INT >= 29) it.taskInfo.taskId else it.taskInfo.id) == taskId
            }
        } catch (e: Exception) { true }
        if (ownTask && other == null) { mainWindow = java.lang.ref.WeakReference(this); return false }
        // Brought back by Android with the intent that once started it: that link is a saved tab already.
        val old = saved != null || intent.flags and Intent.FLAG_ACTIVITY_LAUNCHED_FROM_HISTORY != 0
        val i = if (old) Intent(Intent.ACTION_MAIN) else Intent(intent)
        handedOver = true
        finish()
        startActivity(i.setClass(this, javaClass).setFlags(Intent.FLAG_ACTIVITY_NEW_TASK or Intent.FLAG_ACTIVITY_REORDER_TO_FRONT))
        return true
    }

    /** Web address another app asks to open; other schemes (file:, content:, javascript:) are refused. */
    private fun sharedAddress(i: Intent): String? = if (i.action == Intent.ACTION_VIEW) i.dataString?.takeIf { WebRules.isWeb(it) } else null

    /** A profile window opened with [SyncActivity.EXTRA_SIGNIN] (Profiles sheet, new profile) starts its own Google sign-in. */
    private fun signInRequest(i: Intent) {
        if (incognito || !i.getBooleanExtra(SyncActivity.EXTRA_SIGNIN, false) || !Profile.own(this, i)) return
        i.removeExtra(SyncActivity.EXTRA_SIGNIN)
        val switch = i.getBooleanExtra(SyncActivity.EXTRA_SWITCH, false)
        main.postDelayed({ if (!isFinishing) Profile.linkAccount(this, switch = switch) }, 350)
    }

    override fun onNewIntent(intent: Intent) {
        super.onNewIntent(intent)
        if (incognito) {
            // Brought back from the normal window's tab manager: just show the incognito tabs.
            if (intent.hasExtra("url") || intent.getBooleanExtra("newTab", false) || tabs.isEmpty())
                newTab(intent.getStringExtra("url") ?: homePage(), next = false)
            if (intent.getBooleanExtra("downloads", false)) guard?.let { g -> if (g.locked) g.afterUnlock = { openDownloads() } else openDownloads() }
            return
        }
        sharedAddress(intent)?.let { newTab(it, next = false) }
        signInRequest(intent)
    }

    /** Keeps tabs across recreate() (theme change). */
    override fun onRetainNonConfigurationInstance(): Any {
        tabs.getOrNull(active)?.let { captureThumb(it) }
        tabs.forEach { hibernate(it) }
        return Retained(ArrayList(tabs), active, ArrayList(closed))
    }

    override fun onConfigurationChanged(newConfig: Configuration) {
        super.onConfigurationChanged(newConfig)
        if (p.theme == "system" && Palette.of(this, p, incognito) != pal) { if (video.active) recreateAfterVideo = true else Motion.recreate(this) }
        // Unfolded, or put in split screen: the bars change between the phone and the computer layout.
        else if (Prefs.layoutKey(p) != layoutKey) { if (video.active) recreateAfterVideo = true else applyPrefs() }
    }

    // ---------------------------------------------------------------- chrome (toolbars, tab strip, tab manager)

    private fun buildChrome() {
        layoutKey = Prefs.layoutKey(p)
        (container.parent as? ViewGroup)?.removeView(container)
        home?.flush(); home = null
        refresher = PullRefresh(ui, container)
        pageArea = FrameLayout(this).apply {
            addView(container, FrameLayout.LayoutParams(-1, -1))
            addView(refresher, FrameLayout.LayoutParams(-1, -2, Gravity.TOP))
        }
        tabCounters.clear(); reloadButtons.clear(); starButtons.clear()
        suggest?.dismiss()

        progress = ProgressBar(this, null, android.R.attr.progressBarStyleHorizontal).apply {
            max = 1000
            progressTintList = ColorStateList.valueOf(pal.accent)
            progressBackgroundTintList = ColorStateList.valueOf(android.graphics.Color.TRANSPARENT)
            visibility = View.INVISIBLE
        }
        strip = if (p.tabStrip) TabStrip(ui, this, Tablet.window(this)) else null
        toolbarRow = buildRow()
        findBar = buildFindBar()
        finding = false
        barAnim?.cancel(); barAnim = null
        val bottomBar = if (p.bottomBar) buildBottomBar() else null
        switcher = TabSwitcher(ui, this, { anchor -> switcherMenu(anchor) }, { closeAllAsk() }, {
            // Thumbnails are only kept in memory while the tab manager is open (incognito: only in memory).
            if (!incognito) tabs.forEach { it.thumb = null }
            tabs.getOrNull(active)?.let { trust.shown(it) }
        }, incognito, if (Incognito.supported) ({ switchProfile() }) else null)

        // Bars above and below the page each form one glass bar surface (lit edge toward the page); a soft fade
        // on the page edges replaces the hard line where bar and page meet.
        val prog = LinearLayout.LayoutParams(-1, ui.dp(3))
        val topGroup = LinearLayout(this).apply { orientation = LinearLayout.VERTICAL; background = Glass.bar(pal, pageBelow = true) }
        val bottomGroup = LinearLayout(this).apply { orientation = LinearLayout.VERTICAL; background = Glass.bar(pal, pageBelow = false) }
        if (p.addressTop) {
            strip?.let { topGroup.addView(it.view) }
            topGroup.addView(addressRow()); topGroup.addView(progress, prog)
            bottomBar?.let { bottomGroup.addView(it) }
        } else {
            bottomGroup.addView(progress, prog)
            strip?.let { bottomGroup.addView(it.view) }
            bottomGroup.addView(addressRow())
            bottomBar?.let { bottomGroup.addView(it) }
        }
        pageArea.foreground = Glass.edges(ui, if (topGroup.childCount > 0) Glass.barEdge(pal) else pal.bar,
            if (bottomGroup.childCount > 0) Glass.barEdge(pal) else pal.bar)
        val column = LinearLayout(this).apply {
            orientation = LinearLayout.VERTICAL
            setBackgroundColor(pal.bar)
            if (topGroup.childCount > 0) addView(topGroup)
            addView(pageArea, LinearLayout.LayoutParams(-1, 0, 1f))
            if (bottomGroup.childCount > 0) addView(bottomGroup)
        }
        switcher.backdrop = column
        val root = FrameLayout(this).apply {
            setBackgroundColor(pal.bar)
            addView(column, FrameLayout.LayoutParams(-1, -1))
            addView(switcher.view, FrameLayout.LayoutParams(-1, -1))
        }
        rootView = root
        setContentView(root)
        ui.systemBars(root)
        buildSuggest()
        refreshChrome()
    }

    /** Address row and find bar in one place, so they change over without moving the page. */
    private fun addressRow() = FrameLayout(this).apply {
        addView(toolbarRow, FrameLayout.LayoutParams(-1, -2).apply { setMargins(ui.dp(4), ui.dp(2), ui.dp(4), ui.dp(2)) })
        addView(findBar, FrameLayout.LayoutParams(-1, -2, Gravity.CENTER_VERTICAL))
    }

    private fun buildRow(): View {
        val row = LinearLayout(this).apply {
            orientation = LinearLayout.HORIZONTAL
            gravity = Gravity.CENTER_VERTICAL
            // One surface only: the address field sits straight on the bar (owner: no frame around the frame).
            setPadding(0, 0, 0, 0)
        }
        // With the bottom toolbar on, buttons it already has are not repeated next to the address bar.
        val skip = if (p.bottomBar) p.barButtons.toSet() else emptySet()
        val actions = p.rowButtons.filter { it !in skip }.toMutableList()
        if (actions == Prefs.TABLET_ROW && !Tablet.roomy(this)) actions.removeAll(Prefs.TABLET_ROW_EXTRA)
        // Never lock the user out of settings: keep a menu button somewhere.
        val bar = if (p.bottomBar) p.barButtons else emptyList()
        if (listOf(Action.MENU, Action.SETTINGS).none { it in actions || it in bar }) actions.add(Action.MENU)
        for (a in actions) {
            if (a == Action.ADDRESS) row.addView(buildAddress(), LinearLayout.LayoutParams(0, ui.dp(38), 1f).apply { setMargins(ui.dp(4), 0, ui.dp(4), 0) })
            else row.addView(actionView(a))
        }
        attachSwipe(row)
        return row
    }

    private fun buildBottomBar(): View {
        val bar = LinearLayout(this).apply {
            orientation = LinearLayout.HORIZONTAL
            gravity = Gravity.CENTER_VERTICAL
            setPadding(0, ui.dp(2), 0, ui.dp(2))
        }
        for (a in p.barButtons) {
            bar.addView(FrameLayout(this).apply {
                addView(actionView(a).apply {
                    // Long-press any bottom button to change the bar (except buttons with their own long-press).
                    if (a != Action.TABS && a != Action.BACK) setOnLongClickListener { customizeBar(); true }
                }, FrameLayout.LayoutParams(-2, -2, Gravity.CENTER))
            }, LinearLayout.LayoutParams(0, ui.dp(50), 1f))
        }
        attachSwipe(bar)
        return bar
    }

    private fun customizeBar() {
        ui.dialog().setTitle("Bottom toolbar")
            .setItems(arrayOf("Choose buttons", "Hide bottom toolbar")) { _, i ->
                if (i == 0) openSettings() else { p.bottomBar = false; applyPrefs() }
            }.show()
    }

    private fun buildAddress(): View {
        secIcon = ImageView(this).apply {
            imageTintList = ColorStateList.valueOf(pal.dim)
            setPadding(ui.dp(9), ui.dp(9), ui.dp(9), ui.dp(9))
            background = ui.ripple(null, 18)
            contentDescription = "Site information"
            setOnClickListener { if (!address.hasFocus()) siteSheet() }
            layoutParams = LinearLayout.LayoutParams(ui.dp(36), ui.dp(36)).apply { setMargins(ui.dp(5), 0, 0, 0) }
        }
        address = EditText(this).apply {
            setSingleLine()
            hint = if (incognito) "Search privately" else "Search or type URL"
            setHintTextColor(pal.dim)
            setTextColor(pal.fg)
            textSize = 15f
            background = null
            imeOptions = EditorInfo.IME_ACTION_GO
            inputType = android.text.InputType.TYPE_TEXT_VARIATION_URI
            if (incognito && Build.VERSION.SDK_INT >= 26) imeOptions = imeOptions or EditorInfo.IME_FLAG_NO_PERSONALIZED_LEARNING
            setPadding(ui.dp(4), 0, ui.dp(4), 0)
            setSelectAllOnFocus(true)
            // Focusable only while editing (editAddress): Android hands focus to the first focusable view when a
            // focused page field or WebView goes away, and the keyboard popped up out of nowhere.
            isFocusable = false
            isFocusableInTouchMode = false
            setOnEditorActionListener { _, id, ev ->
                if (id == EditorInfo.IME_ACTION_GO || ev?.keyCode == KeyEvent.KEYCODE_ENTER) { go(text.toString()); true } else false
            }
            setOnFocusChangeListener { _, focused ->
                val t = tabs.getOrNull(active)
                if (focused) {
                    setText(if (t == null || t.url.startsWith(HOME)) "" else t.url)
                    selectAll()
                    updateSuggestions("")
                } else {
                    suggest?.dismiss()
                    t?.let { showAddress(it) }
                    isFocusable = false
                    isFocusableInTouchMode = false
                }
                t?.let { showAddress(it) }
                morphAddress(focused)
                clearButton.visibility = if (focused && text.isNotEmpty()) View.VISIBLE else View.GONE
                pillReload.visibility = if (focused) View.GONE else reloadVisibility()
                shield.visibility = if (focused) View.GONE else shieldVisibility()
            }
            setOnLongClickListener { if (!hasFocus()) { addressMenu(this); true } else false }
            addTextChangedListener(object : TextWatcher {
                override fun beforeTextChanged(s: CharSequence?, a: Int, b: Int, c: Int) {}
                override fun onTextChanged(s: CharSequence?, a: Int, b: Int, c: Int) {}
                override fun afterTextChanged(s: Editable?) {
                    if (!hasFocus()) return
                    clearButton.visibility = if (s.isNullOrEmpty()) View.GONE else View.VISIBLE
                    // The page's own URL (just put in on focus) is not a query.
                    val cur = tabs.getOrNull(active)?.url
                    updateSuggestions(if (s.toString() == cur) "" else s.toString())
                }
            })
        }
        clearButton = ui.icon(R.drawable.ic_close, 36, 9, pal.dim, "Clear") { address.setText("") }.apply { visibility = View.GONE }
        // Reload / stop inside the address field (owner: a reload button on the bar).
        pillReload = ui.icon(R.drawable.ic_reload, 36, 9, pal.fg, "Reload") {
            tabs.getOrNull(active)?.let { t -> t.view?.let { if (t.loading) it.stopLoading() else it.reload() } }
        }
        shield = ui.text("", 12.5f, pal.accentText, bold = true).apply {
            val icon = getDrawable(R.drawable.ic_shield)!!.mutate().apply { setBounds(0, 0, ui.dp(15), ui.dp(15)) }
            setCompoundDrawablesRelative(icon, null, null, null)
            compoundDrawableTintList = ColorStateList.valueOf(pal.accent)
            compoundDrawablePadding = ui.dp(4)
            gravity = Gravity.CENTER_VERTICAL
            setPadding(ui.dp(9), 0, ui.dp(10), 0)
            background = ui.ripple(ui.round(pal.accent, 15), 15)
            contentDescription = "Ad blocker"
            setOnClickListener { shieldSheet(this) }
        }
        val pill = LinearLayout(this).apply {
            orientation = LinearLayout.HORIZONTAL
            gravity = Gravity.CENTER_VERTICAL
            background = addressBg()
            addView(secIcon)
            addView(address, LinearLayout.LayoutParams(0, -1, 1f))
            addView(clearButton)
            addView(shield, LinearLayout.LayoutParams(-2, ui.dp(28)).apply { marginEnd = ui.dp(7) })
            addView(pillReload)
        }
        // A tap edits; a swipe along the field (switch tabs) must not.
        attachSwipe(address, passThrough = true) { if (!address.hasFocus()) address.post { editAddress() } } // after the field saw the UP
        return pill
    }

    /** Starts typing in the address field (the only way it gets focus) and opens the keyboard. */
    private fun editAddress() {
        address.isFocusableInTouchMode = true
        address.isFocusable = true
        address.requestFocus()
        address.post { (getSystemService(INPUT_METHOD_SERVICE) as InputMethodManager).showSoftInput(address, 0) }
    }

    /** Address field: one flat glass surface; while typing it takes an accent tint and ring (morphs, see [morphAddress]). */
    private var addrBg: android.graphics.drawable.GradientDrawable? = null
    private var addrF = 0f
    private var addrAnim: android.animation.ValueAnimator? = null

    private fun addressBg() = android.graphics.drawable.GradientDrawable().apply {
        orientation = android.graphics.drawable.GradientDrawable.Orientation.TOP_BOTTOM
        cornerRadius = ui.dp(Ui.MAX_RADIUS).toFloat()
        addrBg = this
        paintAddress(if (::address.isInitialized && address.hasFocus()) 1f else 0f)
    }

    private fun paintAddress(f: Float) {
        addrF = f
        val d = addrBg ?: return
        val base = Glass.mix(pal.pill, pal.accent, 0.1f * f)
        d.colors = intArrayOf(Glass.sheen(pal, base), base, base)
        d.setStroke(ui.dp(2), Glass.alpha(pal.accent, (255 * f).toInt()))
    }

    private fun morphAddress(focused: Boolean) {
        addrAnim?.cancel()
        val to = if (focused) 1f else 0f
        if (!Motion.on) { paintAddress(to); return }
        addrAnim = android.animation.ValueAnimator.ofFloat(addrF, to).apply {
            duration = 240
            interpolator = Motion.standard
            addUpdateListener { paintAddress(it.animatedValue as Float) }
            start()
        }
    }

    /** Long-press on the address bar. */
    private fun addressMenu(anchor: View) {
        val tab = tabs.getOrNull(active) ?: return
        val pm = PopupMenu(this, anchor)
        if (tab.url.startsWith("http")) pm.menu.add(0, 1, 0, "Copy link")
        pm.menu.add(0, 2, 1, "Paste and go")
        if (tab.url.startsWith("http")) pm.menu.add(0, 3, 2, "Share")
        pm.menu.add(0, 4, 3, "Edit")
        pm.setOnMenuItemClickListener {
            when (it.itemId) {
                1 -> copy(tab.url)
                2 -> clipboardText()?.let { t -> go(t) }
                3 -> share(tab.url)
                4 -> editAddress()
            }
            true
        }
        pm.show()
    }

    private fun clipboardText(): String? =
        (getSystemService(CLIPBOARD_SERVICE) as ClipboardManager).primaryClip?.getItemAt(0)?.coerceToText(this)?.toString()?.trim()?.ifEmpty { null }

    private fun actionView(a: Action): View = when (a) {
        Action.TABS -> FrameLayout(this).apply {
            // Tab count: one solid accent tile, softly rounded.
            val counter = ui.text("", 12.5f, pal.onAccent, bold = true).apply {
                gravity = Gravity.CENTER
                background = ui.round(pal.accent, 6)
            }
            tabCounters.add(counter)
            addView(counter, FrameLayout.LayoutParams(ui.dp(24), ui.dp(24), Gravity.CENTER))
            layoutParams = LinearLayout.LayoutParams(ui.dp(44), ui.dp(42))
            background = ui.ripple(null, 23)
            contentDescription = "Tabs"
            setOnClickListener { showSwitcher() }
            setOnLongClickListener { v ->
                val pm = PopupMenu(this@MainActivity, v)
                pm.menu.add(0, 1, 0, "New tab")
                pm.menu.add(0, 2, 1, "Close tab")
                pm.setOnMenuItemClickListener { if (it.itemId == 1) openNewTab() else closeTab(active); true }
                pm.show(); true
            }
        }
        else -> {
            lateinit var v: ImageView
            v = ui.icon(a.icon, desc = a.label) { run(a, v) }
            when (a) {
                Action.RELOAD -> reloadButtons.add(v)
                Action.BOOKMARK -> starButtons.add(v)
                Action.BACK -> v.setOnLongClickListener { backHistory(v); true }
                else -> {}
            }
            v
        }
    }

    private fun run(a: Action, anchor: View) {
        val tab = tabs.getOrNull(active)
        when (a) {
            Action.ADDRESS -> editAddress()
            Action.BACK -> goBack()
            Action.FORWARD -> tab?.view?.let { if (it.canGoForward()) it.goForward() }
            Action.RELOAD -> tab?.view?.let { if (tab.loading) it.stopLoading() else it.reload() }
            Action.HOME -> load(homePage())
            Action.TABS -> showSwitcher()
            Action.NEW_TAB -> openNewTab()
            Action.MENU -> showMenu(anchor)
            Action.BOOKMARK -> toggleBookmark()
            Action.SHARE -> tab?.let { share(it.url) }
            Action.FIND -> showFind()
            Action.DESKTOP -> toggleDesktop()
            Action.HISTORY -> openLibrary(history = true)
            Action.DOWNLOADS -> openDownloads()
            Action.SETTINGS -> openSettings()
            Action.PANEL -> showPanel()
            Action.INCOGNITO -> openIncognito(null)
            Action.SHIELD -> shieldSheet(anchor)
            Action.EXTENSIONS -> extensionsMenu(anchor)
            Action.BOOKMARKS -> openLibrary(history = false)
            Action.NOTES -> showPanel(Panel.NOTES)
            Action.DARK_PAGES -> { p.darkenPages = !p.darkenPages; tabs.forEach { t -> t.view?.let { applySettings(it, t) } }
                snackText(if (p.darkenPages) "Dark pages on" else "Dark pages off") }
            Action.CLOSE_TAB -> closeTab(active)
            Action.SCROLL_TOP -> tab?.view?.evaluateJavascript("window.scrollTo({top:0,behavior:'smooth'})", null)
        }
    }

    /** Swipe left/right switches tabs; swipe towards the page opens the tab manager. */
    private fun attachSwipe(v: View, passThrough: Boolean = false, onTap: (() -> Unit)? = null) {
        val gd = GestureDetector(this, object : GestureDetector.SimpleOnGestureListener() {
            override fun onSingleTapUp(e: MotionEvent): Boolean { onTap?.invoke(); return onTap != null }
            override fun onFling(e1: MotionEvent?, e2: MotionEvent, vx: Float, vy: Float): Boolean {
                if (e1 == null || !p.swipeTabs || address.hasFocus()) return false
                val dx = e2.x - e1.x
                val dy = e2.y - e1.y
                if (abs(dx) > abs(dy) * 1.5 && abs(dx) > ui.dp(60)) {
                    if (tabs.size > 1) switchTo((active + if (dx < 0) 1 else tabs.size - 1) % tabs.size)
                    return true
                }
                val towardPage = if (p.addressTop) dy > 0 else dy < 0
                if (abs(dy) > abs(dx) * 1.5 && abs(dy) > ui.dp(40) && towardPage) { showSwitcher(); return true }
                return false
            }
        })
        v.setOnTouchListener { _, ev -> val r = gd.onTouchEvent(ev); if (passThrough) false else r }
    }

    private fun buildFindBar(): LinearLayout {
        findInput = EditText(this).apply {
            setSingleLine()
            hint = "Find in page"
            setHintTextColor(pal.dim)
            setTextColor(pal.fg)
            textSize = 15f
            background = ui.round(pal.pill, 22)
            setPadding(ui.dp(16), 0, ui.dp(16), 0)
            imeOptions = EditorInfo.IME_ACTION_SEARCH
            if (incognito) imeOptions = imeOptions or EditorInfo.IME_FLAG_NO_PERSONALIZED_LEARNING
            addTextChangedListener(object : TextWatcher {
                override fun beforeTextChanged(s: CharSequence?, a: Int, b: Int, c: Int) {}
                override fun onTextChanged(s: CharSequence?, a: Int, b: Int, c: Int) {}
                override fun afterTextChanged(s: Editable?) {
                    val v = tabs.getOrNull(active)?.view ?: return
                    if (s.isNullOrEmpty()) { v.clearMatches(); findCount.text = "" } else v.findAllAsync(s.toString())
                }
            })
            setOnEditorActionListener { _, _, _ -> tabs.getOrNull(active)?.view?.findNext(true); true }
        }
        findCount = ui.text("", 13f, pal.dim).apply { setPadding(ui.dp(8), 0, ui.dp(2), 0) }
        return ui.row().apply {
            setPadding(ui.dp(8), ui.dp(2), ui.dp(4), ui.dp(2))
            addView(findInput, LinearLayout.LayoutParams(0, ui.dp(38), 1f))
            addView(findCount)
            addView(ui.icon(R.drawable.ic_up, desc = "Previous match") { tabs.getOrNull(active)?.view?.findNext(false) })
            addView(ui.icon(R.drawable.ic_down, desc = "Next match") { tabs.getOrNull(active)?.view?.findNext(true) })
            addView(ui.icon(R.drawable.ic_close, desc = "Close find") { closeFind() })
            visibility = View.GONE
        }
    }

    /** The find bar is open (it stays visible a moment longer while it fades out). */
    private var finding = false

    /** Crossfades address row and find bar with a small slide; a quick change of mind turns it around. */
    private fun swapBars() {
        val inn = if (finding) findBar else toolbarRow
        val out = if (finding) toolbarRow else findBar
        // Never taller than the row it replaces: the page must not move.
        (toolbarRow.parent as? View)?.height?.takeIf { it > 0 && finding }?.let { findBar.layoutParams = findBar.layoutParams.apply { height = it } }
        // INVISIBLE, not GONE: the address row keeps the height of the place.
        val off = if (finding) View.INVISIBLE else View.GONE
        inn.animate().cancel(); out.animate().cancel()
        val fresh = inn.visibility != View.VISIBLE
        inn.visibility = View.VISIBLE
        if (!Motion.on) { inn.alpha = 1f; inn.translationY = 0f; out.alpha = 1f; out.translationY = 0f; out.visibility = off; return }
        val dy = ui.dp(8).toFloat()
        if (fresh) { inn.alpha = 0f; inn.translationY = dy }
        inn.animate().alpha(1f).translationY(0f).setDuration(Motion.MID).setInterpolator(Motion.enter).withEndAction(null).start()
        out.animate().alpha(0f).translationY(-dy).setDuration(Motion.FAST).setInterpolator(Motion.exit).withEndAction { out.visibility = off }.start()
    }

    private fun showFind() {
        if (!finding) { finding = true; swapBars() }
        findInput.setText("")
        findInput.requestFocus()
        (getSystemService(INPUT_METHOD_SERVICE) as InputMethodManager).showSoftInput(findInput, 0)
    }

    private fun closeFind() {
        if (!finding) return
        finding = false
        tabs.getOrNull(active)?.view?.clearMatches()
        swapBars()
        (getSystemService(INPUT_METHOD_SERVICE) as InputMethodManager).hideSoftInputFromWindow(findInput.windowToken, 0)
    }

    // ---------------------------------------------------------------- suggestions

    /** Rows of the address bar drop-down. */
    sealed class Sug {
        /** Copy link / Share / Paste and go chips, shown before typing. */
        object Actions : Sug()
        class Search(val q: String, val remote: Boolean) : Sug()
        class Item(val e: Store.Entry) : Sug()
    }

    private fun buildSuggest() {
        suggest = ListPopupWindow(this).apply {
            isModal = false
            inputMethodMode = ListPopupWindow.INPUT_METHOD_NEEDED
            setBackgroundDrawable(Glass.surface(ui, pal.card, 10, opacity = Glass.opacity(pal, false)))
            setAdapter(object : BaseAdapter() {
                override fun getCount() = suggestRows.size
                override fun getItem(i: Int) = suggestRows[i]
                override fun getItemId(i: Int) = i.toLong()
                override fun getViewTypeCount() = 1
                override fun getView(i: Int, convert: View?, parent: ViewGroup?): View = suggestRow(suggestRows[i])
            })
            setOnItemClickListener { _, _, i, _ ->
                when (val r = suggestRows.getOrNull(i)) {
                    is Sug.Actions -> {}
                    is Sug.Search -> go(r.q)
                    is Sug.Item -> go(r.e.url)
                    null -> {}
                }
            }
        }
    }

    private fun suggestRow(r: Sug): View {
        fun texts(main: String, sub: String?) = LinearLayout(this).apply {
            orientation = LinearLayout.VERTICAL
            addView(ui.text(main, 15f).apply { setSingleLine(); ellipsize = TextUtils.TruncateAt.END })
            if (!sub.isNullOrBlank()) addView(ui.text(sub, 12f, pal.dim).apply { setSingleLine(); ellipsize = TextUtils.TruncateAt.MIDDLE })
        }
        fun fill(text: String) = ui.icon(R.drawable.ic_fill, 40, 11, pal.dim, "Edit in address bar") {
            address.setText(text); address.setSelection(address.text.length)
        }
        val row = ui.row().apply { setPadding(ui.dp(4), ui.dp(3), ui.dp(6), ui.dp(3)); minimumHeight = ui.dp(52) }
        when (r) {
            is Sug.Actions -> {
                val t = tabs.getOrNull(active)
                row.setPadding(ui.dp(8), ui.dp(8), ui.dp(8), ui.dp(8))
                row.minimumHeight = 0
                fun chip(icon: Int, label: String, act: () -> Unit) = row.addView(ui.row().apply {
                    setPadding(ui.dp(10), 0, ui.dp(12), 0)
                    background = ui.ripple(ui.round(pal.pill, 10), 10)
                    addView(ImageView(this@MainActivity).apply { setImageResource(icon); imageTintList = ColorStateList.valueOf(pal.accent) },
                        LinearLayout.LayoutParams(ui.dp(17), ui.dp(17)).apply { marginEnd = ui.dp(7) })
                    addView(ui.text(label, 13.5f).apply { setSingleLine() })
                    setOnClickListener { act() }
                }, LinearLayout.LayoutParams(-2, ui.dp(36)).apply { marginEnd = ui.dp(8) })
                if (t?.url?.startsWith("http") == true) {
                    chip(R.drawable.ic_copy, "Copy link") { copy(t.url); hideKeyboard() }
                    chip(R.drawable.ic_share, "Share") { hideKeyboard(); share(t.url) }
                }
                val cm = getSystemService(CLIPBOARD_SERVICE) as ClipboardManager
                if (cm.primaryClipDescription?.hasMimeType("text/*") == true) chip(R.drawable.ic_paste, "Paste and go") { clipboardText()?.let { go(it) } }
            }
            is Sug.Search -> {
                row.addView(ui.icon(R.drawable.ic_search, 44, 12, pal.dim))
                row.addView(texts(r.q, if (r.remote) null else "Search ${p.engineLabel}"), LinearLayout.LayoutParams(0, -2, 1f))
                row.addView(fill(r.q))
            }
            is Sug.Item -> {
                row.addView(ui.icon(if (r.e.bookmark) R.drawable.ic_star else R.drawable.ic_history, 44, 12, if (r.e.bookmark) pal.accentText else pal.dim))
                row.addView(texts(r.e.title.ifBlank { r.e.url }, r.e.url.removePrefix("https://").removePrefix("www.")), LinearLayout.LayoutParams(0, -2, 1f))
                row.addView(fill(r.e.url))
            }
        }
        return row
    }

    /**
     * Fills the drop-down: for an empty query one row of chips (Copy link, Share, Paste and go);
     * otherwise the query, then the engine's suggestions and matching bookmarks and history.
     */
    private fun updateSuggestions(q: String) {
        val pop = suggest ?: return
        suggestQuery = q.trim()
        val gen = ++suggestGen
        if (suggestQuery.isEmpty()) {
            val cm = getSystemService(CLIPBOARD_SERVICE) as ClipboardManager
            val any = tabs.getOrNull(active)?.url?.startsWith("http") == true || cm.primaryClipDescription?.hasMimeType("text/*") == true
            showSuggestions(pop, if (any) listOf(Sug.Actions) else emptyList())
            return
        }
        val query = suggestQuery
        showSuggestions(pop, listOf(Sug.Search(query, false)) + suggestRows.filter { it is Sug.Item || (it is Sug.Search && it.remote) }.take(6))
        var local: List<Store.Entry> = emptyList()
        var remote: List<String> = emptyList()
        fun publish() {
            if (gen != suggestGen || !address.hasFocus()) return
            val rows = ArrayList<Sug>()
            rows.add(Sug.Search(query, false))
            remote.take(if (local.isEmpty()) 5 else 3).forEach { rows.add(Sug.Search(it, true)) }
            local.take(5).forEach { rows.add(Sug.Item(it)) }
            showSuggestions(pop, rows)
        }
        if (p.suggestions) Store.io.execute { val r = store.suggest(query); main.post { if (gen == suggestGen) { local = r; publish() } } }
        // Never in incognito; an own search address has no known suggestion service.
        if (p.remoteSuggestions && !incognito && !p.customEngine && !query.contains("://") && query.length < 120) {
            main.postDelayed({
                if (gen != suggestGen) return@postDelayed
                suggestIo.execute { val r = Suggest.fetch(p.engine, query); main.post { if (gen == suggestGen) { remote = r; publish() } } }
            }, 150)
        }
    }

    private fun showSuggestions(pop: ListPopupWindow, rows: List<Sug>) {
        suggestRows = rows
        if (rows.isEmpty() || !address.hasFocus()) { pop.dismiss(); return }
        // Full width of the toolbar row, like other mobile browsers; on tablets under the address field, like on a computer.
        val wide = Tablet.window(this)
        val anchor = if (wide) address.parent as View else toolbarRow
        pop.anchorView = anchor
        pop.width = if (wide) anchor.width else anchor.width - ui.dp(16)
        pop.horizontalOffset = if (wide) 0 else ui.dp(8)
        (pop.listView?.adapter as? BaseAdapter)?.notifyDataSetChanged()
        pop.show()
        (pop.listView?.adapter as? BaseAdapter)?.notifyDataSetChanged()
    }

    // ---------------------------------------------------------------- refresh

    private fun shieldVisibility(): Int {
        val t = tabs.getOrNull(active) ?: return View.GONE
        // Off on this site: always there, as the way to turn it on again.
        return if (t.url.startsWith("http") && adblock && (p.shieldInAddress || Prefs.host(t.url) in allowSites)) View.VISIBLE else View.GONE
    }

    /** Address bar text when not editing: the search words on a results page, otherwise the site name. */
    private fun displayText(url: String): String {
        if (url.startsWith(HOME) || url.isBlank()) return ""
        WebRules.searchWords(url, if (p.customEngine) p.customSearch else "")?.let { return it }
        if (!url.startsWith("http")) return url
        val host = Prefs.host(url)
        val port = Uri.parse(url).port // -1 = none in the address
        return if (host.isBlank()) url else if (port > 0) "$host:$port" else host
    }

    private fun showAddress(tab: Tab) {
        syncHome()
        if (!address.hasFocus()) address.setText(displayText(tab.url))
        secIcon.setImageResource(when {
            address.hasFocus() -> R.drawable.ic_search
            incognito && (tab.url.startsWith(HOME) || tab.url.isBlank()) -> R.drawable.ic_incognito
            tab.broken && !tab.loading -> R.drawable.ic_globe
            trust.secure(tab.url) -> R.drawable.ic_lock
            WebRules.isWeb(tab.url) -> R.drawable.ic_warning
            tab.url.startsWith(HOME) -> R.drawable.ic_search
            else -> R.drawable.ic_globe
        })
        secIcon.contentDescription = if (WebRules.isWeb(tab.url) && !trust.secure(tab.url)) "Site information, connection not secure" else "Site information"
        secIcon.imageTintList = ColorStateList.valueOf(if (incognito && !address.hasFocus()) pal.accent else pal.dim)
        val off = Prefs.host(tab.url) in allowSites
        shield.text = if (off) "off" else tab.blocked.get().toString()
        shield.compoundDrawableTintList = ColorStateList.valueOf(if (off) pal.dim else pal.onAccent)
        shield.setTextColor(if (off) pal.dim else pal.onAccent)
        shield.background = ui.ripple(if (off) ui.round(0, 15, 1, pal.stroke) else ui.round(pal.accent, 15), 15)
        if (!address.hasFocus()) shield.visibility = shieldVisibility()
        val n = if (tabs.size > 99) ":D" else "${tabs.size}"
        tabCounters.forEach { it.text = n }
        reloadButtons.forEach { it.setImageResource(if (tab.loading) R.drawable.ic_close else R.drawable.ic_reload) }
        pillReload.setImageResource(if (tab.loading) R.drawable.ic_close else R.drawable.ic_reload)
        pillReload.contentDescription = if (tab.loading) "Stop" else "Reload"
        if (!address.hasFocus()) pillReload.visibility = reloadVisibility()
    }

    private var barAnim: android.animation.ValueAnimator? = null

    /**
     * Load bar of the current tab: glides to each new value, fills up at the end and fades away. A tab switch
     * ([animate] false) shows the other tab's own value at once.
     */
    private fun showProgress(tab: Tab, animate: Boolean) {
        val bar = progress
        val busy = tab.progress in 1..99 && (animate || tab.loading)
        barAnim?.cancel(); barAnim = null
        bar.animate().cancel()
        if (!animate || !Motion.on) {
            bar.progress = if (busy) tab.progress * 10 else 0
            bar.alpha = 1f
            bar.visibility = if (busy) View.VISIBLE else View.INVISIBLE
            return
        }
        if (!busy && bar.visibility != View.VISIBLE) return
        if (bar.visibility != View.VISIBLE) { bar.progress = 0; bar.alpha = 0f; bar.visibility = View.VISIBLE }
        if (busy) bar.animate().alpha(1f).setStartDelay(0).setDuration(Motion.FAST).withEndAction(null).start()
        barAnim = android.animation.ValueAnimator.ofInt(bar.progress, if (busy) tab.progress * 10 else bar.max).apply {
            duration = if (busy) Motion.MID else Motion.FAST
            interpolator = Motion.decelerate
            addUpdateListener { bar.progress = it.animatedValue as Int }
            start()
        }
        if (!busy) bar.animate().alpha(0f).setStartDelay(Motion.FAST).setDuration(200).setInterpolator(Motion.standard).withEndAction { bar.visibility = View.INVISIBLE; bar.alpha = 1f }.start()
    }

    /** The reload in the address field, unless a reload button is already on the bars. */
    private fun reloadVisibility(): Int {
        val t = tabs.getOrNull(active) ?: return View.GONE
        return if (reloadButtons.isEmpty() && t.url.startsWith("http")) View.VISIBLE else View.GONE
    }

    private fun refreshChrome() {
        tabsChanged()
        tabs.getOrNull(active)?.let { showAddress(it) }
        strip?.refresh()
        if (switcher.isShown) switcher.refresh()
        starButtons.forEach {
            it.setImageResource(if (bookmarked) R.drawable.ic_star else R.drawable.ic_star_border)
            it.imageTintList = ColorStateList.valueOf(if (bookmarked) pal.accent else pal.fg)
        }
    }

    private fun refreshBookmarkState() {
        val url = tabs.getOrNull(active)?.url ?: return
        Store.io.execute {
            val b = store.isBookmarked(url)
            main.post { if (tabs.getOrNull(active)?.url == url && b != bookmarked) { bookmarked = b; refreshChrome() } }
        }
    }

    // ---------------------------------------------------------------- menus and dialogs

    /** Main menu: a bottom card with the page, quick actions, a tile grid and the blocking count. */
    @Suppress("UNUSED_PARAMETER")
    /** Menu row for Google sync: "Sign in to sync" or the linked account with its last sync. */
    private fun accountRow(close: () -> Unit): View {
        val email = Sync.account()
        val err = if (email.isEmpty()) "" else Sync.error()
        val last = Sync.lastSync()
        val title = email.ifEmpty { "Sign in to sync" }
        val sub = when {
            email.isEmpty() -> "Link a Google account to this profile"
            err.isNotEmpty() -> "Sync problem, tap to see"
            last > 0 && System.currentTimeMillis() - last < 60_000 -> "Synced just now"
            last > 0 -> "Synced " + android.text.format.DateUtils.getRelativeTimeSpanString(last)
            else -> "Signed in, first sync pending"
        }
        val icon = if (email.isNotEmpty()) AccountPhoto.view(ui, Profile.slot, email, pal.accent, 36, 16f) else FrameLayout(this).apply {
            background = ui.round(ui.tint(pal.accent, 0x26), 10)
            addView(ImageView(this@MainActivity).apply { setImageResource(R.drawable.ic_sync); imageTintList = ColorStateList.valueOf(pal.accent) },
                FrameLayout.LayoutParams(ui.dp(20), ui.dp(20), Gravity.CENTER))
        }
        return LinearLayout(this).apply {
            orientation = LinearLayout.HORIZONTAL
            gravity = Gravity.CENTER_VERTICAL
            setPadding(ui.dp(10), ui.dp(9), ui.dp(12), ui.dp(9))
            background = ui.ripple(ui.round(pal.pill, 10), 10)
            addView(icon, LinearLayout.LayoutParams(ui.dp(36), ui.dp(36)))
            addView(LinearLayout(this@MainActivity).apply {
                orientation = LinearLayout.VERTICAL
                addView(ui.text(title, 14.5f, pal.fg, bold = true).apply { setSingleLine(); ellipsize = TextUtils.TruncateAt.END })
                addView(ui.text(sub, 12.5f, if (err.isNotEmpty()) 0xFFE5484D.toInt() else pal.dim).apply { setSingleLine(); ellipsize = TextUtils.TruncateAt.END })
            }, LinearLayout.LayoutParams(0, -2, 1f).apply { setMargins(ui.dp(12), 0, ui.dp(8), 0) })
            addView(ui.text(if (email.isEmpty()) "Sign in" else "Sync", 13f, pal.accentText, bold = true))
            contentDescription = "$title, $sub"
            setOnClickListener {
                close()
                if (email.isEmpty()) Profile.linkAccount(this@MainActivity)
                else startActivity(Intent(this@MainActivity, Profile.cls(SyncActivity::class.java)))
            }
        }
    }

    private fun showMenu(anchor: View) {
        val tab = tabs.getOrNull(active) ?: return
        val web = tab.url.startsWith("http")
        val sh = Sheet(ui)
        fun act(f: () -> Unit) { sh.dismiss(); f() }

        // Page card: favicon, title, host; star and share on the right.
        val fav = ImageView(this).apply {
            val b = tab.icon
            if (b != null && web) setImageBitmap(b) else { setImageResource(if (incognito) R.drawable.ic_incognito else R.drawable.ic_globe); imageTintList = ColorStateList.valueOf(pal.accent) }
        }
        val favBox = FrameLayout(this).apply {
            background = ui.round(ui.tint(pal.accent, 0x26), 14)
            addView(fav, FrameLayout.LayoutParams(ui.dp(22), ui.dp(22), Gravity.CENTER))
        }
        val names = LinearLayout(this).apply {
            orientation = LinearLayout.VERTICAL
            addView(ui.text(if (web) tab.label(HOME) else if (incognito) "Incognito" else "Ferrow", 16f, pal.fg, bold = true).apply { setSingleLine(); ellipsize = TextUtils.TruncateAt.END })
            addView(ui.text(if (web) Prefs.host(tab.url) else "Free, no ads, ads and trackers blocked", 13f, pal.dim).apply { setSingleLine(); ellipsize = TextUtils.TruncateAt.END })
        }
        val head = ui.row(favBox).apply {
            favBox.layoutParams = LinearLayout.LayoutParams(ui.dp(46), ui.dp(46))
            addView(names, LinearLayout.LayoutParams(0, -2, 1f).apply { setMargins(ui.dp(14), 0, ui.dp(6), 0) })
            if (web) {
                addView(ui.icon(if (bookmarked) R.drawable.ic_star else R.drawable.ic_star_border, 44, 10, if (bookmarked) pal.accentText else pal.fg,
                    if (bookmarked) "Remove bookmark" else "Bookmark this page") { act { toggleBookmark() } })
                addView(ui.icon(R.drawable.ic_share, 44, 11, pal.fg, "Share") { act { share(tab.url) } })
            }
            setPadding(0, ui.dp(2), 0, ui.dp(14))
        }
        sh.body.addView(head)
        if (!incognito && Sync.available) sh.body.addView(accountRow { sh.dismiss() }, LinearLayout.LayoutParams(-1, -2).apply { bottomMargin = ui.dp(10) })

        // Quick actions: wide pills in one row.
        val canFwd = tab.view?.canGoForward() == true
        val quick = LinearLayout(this).apply { orientation = LinearLayout.HORIZONTAL }
        fun pill(icon: Int, label: String, on: Boolean = false, enabled: Boolean = true, f: () -> Unit) {
            val col = if (on) pal.accent else pal.fg
            quick.addView(LinearLayout(this).apply {
                orientation = LinearLayout.VERTICAL
                gravity = Gravity.CENTER
                background = ui.ripple(ui.round(if (on) ui.tint(pal.accent, 0x2E) else pal.pill, 18), 18)
                addView(ImageView(this@MainActivity).apply { setImageResource(icon); imageTintList = ColorStateList.valueOf(col) },
                    LinearLayout.LayoutParams(ui.dp(22), ui.dp(22)))
                addView(ui.text(label, 12f, col).apply { gravity = Gravity.CENTER; setPadding(0, ui.dp(5), 0, 0); setSingleLine() })
                alpha = if (enabled) 1f else 0.38f
                contentDescription = label
                if (enabled) setOnClickListener { f() }
            }, LinearLayout.LayoutParams(0, ui.dp(68), 1f).apply { setMargins(ui.dp(4), 0, ui.dp(4), 0) })
        }
        pill(R.drawable.ic_forward, "Forward", enabled = canFwd) { act { tab.view?.goForward() } }
        pill(if (tab.loading) R.drawable.ic_close else R.drawable.ic_reload, if (tab.loading) "Stop" else "Reload") {
            act { tab.view?.let { if (tab.loading) it.stopLoading() else it.reload() } } }
        pill(R.drawable.ic_find, "Find") { act { showFind() } }
        pill(R.drawable.ic_desktop, "Desktop", on = tab.desktop) { act { toggleDesktop() } }
        sh.body.addView(quick, LinearLayout.LayoutParams(-1, -2).apply { setMargins(-ui.dp(4), 0, -ui.dp(4), ui.dp(8)) })

        // Tile grid, four per row.
        data class Tile(val icon: Int, val label: String, val on: Boolean = false, val badge: Int = 0, val f: () -> Unit)
        val ext = Extensions.active(tab.url, incognito).size
        val tiles = buildList {
            add(Tile(R.drawable.ic_add, "New tab") { openNewTab() })
            if (Incognito.supported && !incognito) add(Tile(R.drawable.ic_incognito, "Incognito") { openIncognito(null) })
            if (incognito) add(Tile(R.drawable.ic_close, "Close incognito") { closeIncognito() })
            add(Tile(R.drawable.ic_star, "Bookmarks") { openLibrary(history = false) })
            add(Tile(R.drawable.ic_history, "History") { openLibrary(history = true) })
            add(Tile(R.drawable.ic_download, "Downloads") { openDownloads() })
            add(Tile(R.drawable.ic_panel, "Panel") { showPanel() })
            add(Tile(R.drawable.ic_note, "Notes") { showPanel(Panel.NOTES) })
            add(Tile(R.drawable.ic_extension, "Extensions", badge = ext) { extensionsMenu() })
            add(Tile(R.drawable.ic_dark, "Dark pages", on = p.darkenPages) { run(Action.DARK_PAGES, anchor) })
            if (closed.isNotEmpty()) add(Tile(R.drawable.ic_up, "Reopen tab") { reopenClosed() })
            if (Profile.supported && !incognito) add(Tile(R.drawable.ic_profile, "Profiles") { ProfilesUi(this@MainActivity, ui) { Extensions.load(this@MainActivity); applyPrefs() }.show() })
            if (web) add(Tile(R.drawable.ic_print, "Print or PDF") { printPage() })
            add(Tile(R.drawable.ic_settings, "Settings") { openSettings() })
        }
        var row: LinearLayout? = null
        tiles.forEachIndexed { i, t ->
            if (i % 4 == 0) row = LinearLayout(this).apply { orientation = LinearLayout.HORIZONTAL }.also {
                sh.body.addView(it, LinearLayout.LayoutParams(-1, -2).apply { topMargin = ui.dp(6) }) }
            val col = if (t.on) pal.accent else pal.fg
            val box = FrameLayout(this).apply {
                background = ui.round(if (t.on) ui.tint(pal.accent, 0x2E) else pal.pill, 17)
                addView(ImageView(this@MainActivity).apply { setImageResource(t.icon); imageTintList = ColorStateList.valueOf(col) },
                    FrameLayout.LayoutParams(ui.dp(22), ui.dp(22), Gravity.CENTER))
                if (t.badge > 0) addView(ui.text(t.badge.toString(), 10f, pal.onAccent, bold = true).apply {
                    gravity = Gravity.CENTER; background = ui.round(pal.accent, 9)
                }, FrameLayout.LayoutParams(ui.dp(18), ui.dp(18), Gravity.TOP or Gravity.END))
            }
            row!!.addView(LinearLayout(this).apply {
                orientation = LinearLayout.VERTICAL
                gravity = Gravity.CENTER_HORIZONTAL
                background = ui.ripple(null, 16)
                setPadding(0, ui.dp(6), 0, ui.dp(6))
                addView(box, LinearLayout.LayoutParams(ui.dp(54), ui.dp(54)))
                addView(ui.text(t.label, 12f, pal.dim).apply { gravity = Gravity.CENTER; maxLines = 2; setPadding(ui.dp(2), ui.dp(6), ui.dp(2), 0) })
                contentDescription = t.label
                setOnClickListener { act(t.f) }
            }, LinearLayout.LayoutParams(0, -2, 1f))
        }
        // Keep the last row's tiles the same width as the full rows.
        row?.let { r -> repeat((4 - r.childCount % 4) % 4) { r.addView(View(this), LinearLayout.LayoutParams(0, 1, 1f)) } }

        // Blocking line.
        val off = !adblock || Prefs.host(tab.url) in allowSites
        val line = when {
            !adblock -> "Ad blocker is off"
            web && off -> "Ad blocker off on this site"
            web -> tab.blocked.get().toLong().let { n -> if (n == 1L) "1 ad or tracker blocked" else "${Sheet.fmt(n)} ads and trackers blocked" }
            else -> "${Sheet.fmt(Stats.snapshot().today)} ads and trackers blocked today"
        }
        sh.body.addView(ui.row(
            ImageView(this).apply { setImageResource(R.drawable.ic_shield); imageTintList = ColorStateList.valueOf(if (off) pal.dim else pal.onAccent)
                layoutParams = LinearLayout.LayoutParams(ui.dp(20), ui.dp(20)) },
            ui.text(line, 14f, if (off) pal.fg else pal.onAccent, bold = true).apply {
                layoutParams = LinearLayout.LayoutParams(0, -2, 1f).apply { marginStart = ui.dp(12) } },
            // On a site the switch for this site, one tap from the menu; elsewhere the way to the details.
            if (web && adblock) ui.text(if (off) "Turn on" else "Turn off", 14f, pal.onAccent, bold = true).apply {
                gravity = Gravity.CENTER
                minHeight = ui.dp(44)
                setPadding(ui.dp(16), 0, ui.dp(16), 0)
                background = ui.ripple(ui.round(if (off) pal.accent else ui.tint(pal.onAccent, 0x24), 10), 10)
                contentDescription = if (off) "Turn the ad blocker on for this site" else "Turn the ad blocker off on this site"
                setOnClickListener { act { siteBlockingTapped(tab) } }
            } else ui.text("Details", 13f, if (off) pal.accentText else pal.onAccent),
        ).apply {
            background = ui.ripple(ui.round(if (off) pal.pill else pal.accent, 18), 18)
            if (web && adblock) setPadding(ui.dp(16), ui.dp(7), ui.dp(7), ui.dp(7)) else setPadding(ui.dp(16), ui.dp(14), ui.dp(16), ui.dp(14))
            setOnClickListener { act { shieldSheet() } }
        }, LinearLayout.LayoutParams(-1, -2).apply { topMargin = ui.dp(14) })
        sh.show(anchor)
    }

    override fun tabMenu(index: Int, anchor: View) {
        val t = tabs.getOrNull(index) ?: return
        val pm = PopupMenu(this, anchor)
        val m = pm.menu
        m.add(0, 7, 0, if (t.locked) "Unlock tab" else "Lock tab")
        if (!t.locked) m.add(0, 1, 0, "Close tab")
        if (tabs.size > 1) m.add(0, 2, 1, "Close other tabs")
        if (index < tabs.size - 1) m.add(0, 3, 2, "Close tabs to the right")
        m.add(0, 4, 3, "Duplicate tab")
        m.add(0, 5, 4, "Reload")
        m.add(0, 6, 5, "Copy link")
        pm.setOnMenuItemClickListener {
            when (it.itemId) {
                1 -> closeTab(tabs.indexOf(t))
                2 -> closeWhere { it !== t }
                3 -> { val i = tabs.indexOf(t); closeWhere { tabs.indexOf(it) > i } }
                4 -> { val d = Tab(t.url).apply { title = t.title; icon = t.icon; iconDirty = icon != null; desktop = t.desktop }
                    thumbIo.execute { File(Profile.files(this), "tabs/${t.id}.jpg").takeIf { it.exists() }?.copyTo(File(Profile.files(this), "tabs/${d.id}.jpg"), true) }
                    tabs.add(tabs.indexOf(t) + 1, d); switchTo(tabs.indexOf(d)) }
                5 -> { if (tabs.indexOf(t) != active) switchTo(tabs.indexOf(t)); t.view?.reload() }
                6 -> copy(t.url)
                7 -> toggleLock(tabs.indexOf(t))
            }
            true
        }
        pm.show()
    }

    private fun closeAllAsk() {
        // Getting rid of incognito tabs has to be quick.
        if (incognito) { closeWhere { true }; if (!isFinishing) switcher.refresh(); return }
        val n = tabs.count { !it.locked }
        val locked = tabs.size - n
        if (n == 0) { snackText("All tabs are locked"); return }
        val d = ui.dialog().setTitle(when {
            tabs.size == 1 -> "Close this tab?"
            locked > 0 -> if (n == 1) "Close 1 unlocked tab?" else "Close $n unlocked tabs?"
            else -> "Close all $n tabs?"
        })
        if (locked > 0) d.setMessage(if (locked == 1) "1 locked tab stays open." else "$locked locked tabs stay open.")
        d.setPositiveButton(if (n == 1) "Close" else "Close all") { _, _ -> closeWhere { true }; switcher.refresh() }
            .setNegativeButton("Cancel", null).show()
    }

    private fun switcherMenu(anchor: View) {
        val pm = PopupMenu(this, anchor)
        val m = pm.menu
        m.add(0, 1, 0, "Close all tabs")
        if (tabs.size > 1) m.add(0, 2, 1, "Close other tabs")
        closed.take(10).forEachIndexed { i, c -> m.add(1, 100 + i, 10 + i, "Reopen: " + c.title.ifBlank { c.url }) }
        pm.setOnMenuItemClickListener {
            when (it.itemId) {
                1 -> closeAllAsk()
                2 -> { val cur = tabs[active]; closeWhere { it !== cur }; switcher.refresh() }
                else -> { reopenClosed(it.itemId - 100); switcher.refresh() }
            }
            true
        }
        pm.show()
    }

    private fun backHistory(anchor: View) {
        val v = tabs.getOrNull(active)?.view ?: return
        val h = v.copyBackForwardList()
        if (h.currentIndex <= 0) return
        val pm = PopupMenu(this, anchor)
        for (i in h.currentIndex - 1 downTo maxOf(0, h.currentIndex - 12)) {
            val item = h.getItemAtIndex(i)
            pm.menu.add(0, i, h.currentIndex - i, item.title.ifBlank { item.url })
        }
        pm.setOnMenuItemClickListener { v.goBackOrForward(it.itemId - h.currentIndex); true }
        pm.show()
    }

    /** Ad blocker sheet: this page (count, kinds, sources), totals, last 7 days, filter lists. */
    private fun shieldSheet(near: View? = null) {
        val tab = tabs.getOrNull(active) ?: return
        val host = Prefs.host(tab.url)
        val web = tab.url.startsWith("http")
        val siteOff = host in allowSites
        val sh = Sheet(ui)
        val sw = ui.switch(adblock && !siteOff).apply { isEnabled = web }
        sh.title("Ad blocker", if (web) host else "Ferrow page", R.drawable.ic_shield, pal.accent, if (web && adblock) sw else null).apply {
            if (web && adblock) {
                background = ui.ripple(null, 12)
                setOnClickListener { sh.dismiss(); siteBlockingTapped(tab) }
            }
        }
        when {
            !adblock -> {
                sh.note("Ad and tracker blocking is turned off.")
                sh.button("Turn on blocking", primary = true) { p.adblock = true; sh.dismiss(); applyPrefs(); tab.view?.reload() }
            }
            web && siteOff -> sh.note("Blocking is off on $host. Pages here load ads and trackers.")
            web -> {
                val n = tab.blocked.get().toLong()
                sh.body.addView(ui.row(
                    ui.text(Sheet.fmt(n), 46f, pal.accentText, bold = true),
                    ui.text(if (n == 1L) "ad or tracker\nblocked on this page" else "ads and trackers\nblocked on this page", 14f, pal.dim).apply { setPadding(ui.dp(14), 0, 0, 0) },
                ).apply { setPadding(0, 0, 0, ui.dp(4)) })
                val kinds = (1 until tab.blockedKinds.length()).map { it to tab.blockedKinds.get(it).toLong() }.filter { it.second > 0 }.sortedByDescending { it.second }
                if (kinds.isNotEmpty()) {
                    sh.label("What was blocked", 10)
                    kinds.forEach { (k, c) -> sh.meter(Native.KINDS[k], c, kinds.first().second) }
                }
                val hosts = tab.blockedHosts.entries.map { it.key to it.value.get().toLong() }.sortedByDescending { it.second }.take(5)
                if (hosts.isNotEmpty()) {
                    sh.label("Blocked sources")
                    hosts.forEach { (h, c) -> sh.meter(h, c, hosts.first().second, (pal.accent and 0x00FFFFFF) or 0xAA000000.toInt()) }
                }
            }
        }
        Stats.save()
        val st = Stats.snapshot()
        sh.label("Ferrow has blocked")
        sh.tiles(Sheet.fmt(st.today) to "Today", Sheet.fmt(st.week) to "7 days", Sheet.fmt(st.total) to "All time", accentFirst = true)
        val names = arrayOf("Sun", "Mon", "Tue", "Wed", "Thu", "Fri", "Sat")
        val cal = java.util.Calendar.getInstance()
        val labels = (6 downTo 0).map { back ->
            if (back == 0) "Today" else (cal.clone() as java.util.Calendar).apply { add(java.util.Calendar.DAY_OF_YEAR, -back) }.let { names[it.get(java.util.Calendar.DAY_OF_WEEK) - 1] }
        }
        sh.body.addView(BarChart(this, pal, st.last7, labels), LinearLayout.LayoutParams(-1, ui.dp(140)).apply { topMargin = ui.dp(14) })
        if (st.total > 0) sh.note("About ${Stats.bytes(st.bytesSaved)} of data" +
            (if (st.secondsSaved >= 60) " and ${Stats.duration(st.secondsSaved)} of loading" else "") + " saved (estimate).")
        if (st.top.isNotEmpty()) {
            sh.label("Most blocked")
            st.top.forEach { (h, c) -> sh.meter(h, c, st.top.first().second, (pal.accent and 0x00FFFFFF) or 0xAA000000.toInt()) }
        }
        sh.divider()
        val age = if (Filters.updatedAt == 0L) "built-in lists" else "updated " + ago(Filters.updatedAt)
        sh.item(R.drawable.ic_reload, "Update filter lists", "${Sheet.fmt(Filters.rules.toLong())} rules · $age") {
            snackText("Updating filter lists…")
            Filters.updateNow(applicationContext) { ok -> main.post { snackText(if (ok) "Filter lists updated" else "Lists are up to date") } }
            sh.dismiss()
        }
        sh.item(R.drawable.ic_extension, "My filters and extra lists", "Add your own rules or filter lists") { sh.dismiss(); openExtensions() }
        sh.show(near = near)
    }

    private fun ago(t: Long): String {
        val m = (System.currentTimeMillis() - t) / 60000
        return when { m < 1 -> "just now"; m < 60 -> "$m min ago"; m < 1440 -> "${m / 60} h ago"; else -> "${m / 1440} days ago" }
    }

    /** Site information: connection, per-site switches, cookies. Opened from the icon in the address bar. */
    private fun siteSheet() {
        val tab = tabs.getOrNull(active) ?: return
        val url = tab.url
        if (!url.startsWith("http")) { if (incognito) incognitoInfo() else editAddress(); return }
        val host = Prefs.host(url)
        val sh = Sheet(ui)
        val secure = trust.secure(url)
        sh.title(host, if (secure) "Connection is secure" else if (trust.badCertificate(url)) "Certificate is not valid" else "Connection is not secure",
            if (secure) R.drawable.ic_lock else R.drawable.ic_warning, if (secure) 0xFF2DBE6C.toInt() else 0xFFFF4D5E.toInt())
        if (!secure) sh.note("Do not enter passwords or card details on this site; others on the network can see them.")
        if (incognito) sh.note("Incognito: this site's cookies are deleted when you close incognito tabs.", pal.accent)
        if (adblock) sh.toggle(R.drawable.ic_shield, "Block ads and trackers",
            if (host in allowSites) "Off on this site" else "${tab.blocked.get()} blocked on this page", host !in allowSites) { toggleSiteBlocking(tab) }
        sh.toggle(R.drawable.ic_desktop, "Desktop site", null, tab.desktop) { toggleDesktop() }
        if (p.videoPlayer && PagePlayer.byHost(host) != null)
            sh.toggle(R.drawable.ic_dl_play, "Ferrow video player", if (host in sitePlayers) "This site uses its own player" else null, host !in sitePlayers) { on ->
                keepSitePlayer(host, !on)
                tab.view?.reload()
            }
        sitePerms.rows(sh, url)
        val stopped = tab.popupUrls.toList()
        if (stopped.isNotEmpty()) sh.item(R.drawable.ic_shield, "Blocked pop-ups", "Open one if you need it") { sh.dismiss(); blockedPopups(tab, stopped) }
        if (Incognito.supported) sh.toggle(R.drawable.ic_incognito, "Always open in incognito",
            if (incognito) null else "Moves it there and forgets it here", IncognitoSites.has(this, url)) { on ->
            IncognitoSites.set(this, url, on)
            if (on && !incognito) { sh.dismiss(); openIncognito(url); forgetSite(tab, url, quiet = true) }
        }
        val ext = Extensions.active(url, incognito)
        if (ext.isNotEmpty()) sh.item(R.drawable.ic_extension, "Extensions on this page", ext.joinToString(", ") { it.name }) { sh.dismiss(); openExtensions() }
        sh.item(R.drawable.ic_bolt, "Blocking details", "What was blocked and statistics") { sh.dismiss(); shieldSheet() }
        sh.item(R.drawable.ic_copy, "Copy link", url) { copy(url); sh.dismiss() }
        sh.item(R.drawable.ic_delete, "Delete cookies and site data", "Signs you out of $host") {
            sh.dismiss()
            ui.dialog().setTitle("Delete data of $host?").setMessage("Cookies and stored data of this site are deleted and you are signed out.")
                .setPositiveButton("Delete") { _, _ -> clearSiteData(url); tab.view?.reload(); snackText("Site data deleted") }
                .setNegativeButton("Cancel", null).show()
        }
        if (!incognito) sh.item(R.drawable.ic_history, "Forget this site", "History, cookies, site data and permissions") {
            sh.dismiss()
            ui.dialog().setTitle("Forget $host?")
                .setMessage("Its history, cookies, stored data, permissions and open tabs are deleted from Ferrow. Bookmarks, passwords and downloads stay.")
                .setPositiveButton("Forget") { _, _ -> forgetSite(tab, url) }
                .setNegativeButton("Cancel", null).show()
        }
        if (!incognito && Passwords.site(Uri.parse(url).host ?: "") != null)
            sh.item(R.drawable.ic_warning, "Report as ad site", "Closes it now and never opens it again") { sh.dismiss(); reportAdSite(tab) }
        sh.show(near = secIcon)
    }

    /**
     * Owner's "report an ad site": its whole registrable domain goes into My filters (pages, pop-ups and every
     * request), the tab closes (back to the tab that opened it) and the site never opens again. Local to this device.
     */
    private fun reportAdSite(tab: Tab) {
        val site = Passwords.site(Uri.parse(tab.url).host ?: "") ?: return
        val rules = "||$site^\n||$site^${'$'}document,popup"
        val mine = Filters.myFilters(this)
        if (!mine.contains("||$site^\n")) Filters.setMyFilters(this, mine.trimEnd() + (if (mine.isBlank()) "" else "\n") + "! Reported ad site\n" + rules + "\n")
        val i = tabs.indexOf(tab)
        when {
            i < 0 -> {}
            !tab.locked && tabs.size > 1 -> closeTab(i)
            tab.view?.canGoBack() == true -> tab.view?.goBack()
            else -> load(homePage())
        }
        snackText("$site reported. It will not open again")
    }

    /**
     * A whole page was blocked (ad site, reported site). A tab that never showed another page closes (back to its
     * opener); any other tab stays where it is, never goes back by itself (Back into a blocked entry would loop).
     */
    private fun blockedPage(tab: Tab, view: WebView, url: String, host: String) {
        if (tab.view !== view) return
        val i = tabs.indexOf(tab)
        if (i < 0) return
        val list = view.copyBackForwardList()
        val fresh = list.size == 0 || (list.size == 1 && list.currentItem?.url == url)
        if (fresh && !tab.locked && tabs.size > 1) closeTab(i)
        snackText("Blocked ad site $host")
    }

    /** The only way into the history. WebView also reports refused loads as finished, so the incognito list is asked here again. */
    private fun remember(url: String, title: String) {
        if (autoMode || incognito || IncognitoSites.has(this, url)) return
        Store.io.execute { store.visit(url, title) }
    }

    /** [url] is on the "always open in incognito" list: it opens there and leaves no trace of itself here. */
    private fun toIncognito(tab: Tab, view: WebView, url: String) {
        if (tab.view !== view) return
        val i = tabs.indexOf(tab)
        if (i < 0) return
        val before = view.copyBackForwardList().currentItem?.url?.takeIf { it != url && it != "about:blank" }
        when {
            before != null -> { tab.url = before; tab.mainUrl = before; tab.loading = false; refreshChrome(); if (i == active) showAddress(tab) }
            tabs.size > 1 && !tab.locked -> closeTab(i)
            else -> { tab.url = HOME; tab.mainUrl = ""; view.loadUrl(HOME) }
        }
        closed.removeAll { it.url == url }
        openIncognito(url)
    }

    private fun incognitoInfo() {
        val sh = Sheet(ui)
        sh.title("Incognito", "Private tabs", R.drawable.ic_incognito, pal.accent)
        sh.note("Ferrow does not save history, open tabs, cookies or site data of incognito tabs. They are deleted when you close the incognito tabs.\n\n" +
            (if (p.privateDownloads) "Downloads stay inside Ferrow until you delete them. " else "Downloads go to your Downloads folder. ") +
            "Bookmarks you add are kept. The websites, your network and your internet provider can still see which sites you visit.", pal.fg)
        sh.item(R.drawable.ic_lock, "Lock, closing and downloads", when {
            p.incognitoLock -> "Locked with your screen lock when you leave"
            else -> "The screen lock for these tabs is off"
        }) {
            sh.dismiss()
            @Suppress("DEPRECATION") startActivityForResult(Intent(this, SettingsActivity::class.java).putExtra(SettingsActivity.EXTRA_GROUP, "PRIVACY"), REQ_SETTINGS)
        }
        sh.item(R.drawable.ic_download, "Private downloads") { sh.dismiss(); openDownloads() }
        sh.button("Close incognito tabs", primary = true) { sh.dismiss(); closeIncognito() }
        sh.show()
    }

    private fun blockedPopups(tab: Tab, urls: List<String>) {
        val sh = Sheet(ui)
        sh.title("Blocked pop-ups", Prefs.host(tab.url), R.drawable.ic_shield)
        urls.forEach { u -> sh.item(R.drawable.ic_globe, Prefs.host(u), u.take(120)) { sh.dismiss(); newTab(u, next = true, opener = tab) } }
        sh.show()
    }

    private fun keepSitePlayer(host: String, own: Boolean) {
        sitePlayers = if (own) sitePlayers + host else sitePlayers - host
        // In incognito the choice ends with the window: the list would tell which site was visited.
        if (incognito) ownPlayerHere[host] = own else p.sitePlayers = sitePlayers
    }

    /**
     * Removes what Ferrow keeps about [url]'s site in this profile: history, cookies, storage, permissions, per-site
     * switches, closed tabs and open tabs (locked ones stay). Bookmarks, passwords and downloads were made on purpose.
     */
    private fun forgetSite(tab: Tab, url: String, quiet: Boolean = false) {
        val site = IncognitoSites.site(url) ?: return
        fun mine(u: String?) = IncognitoSites.site(u) == site
        val view = tab.view
        clearSiteData(url)
        view?.clearCache(true) // WebView cannot delete the cache of one site
        SitePerms.forget(this) { mine(it) }
        fun other(h: String) = !mine("https://$h/")
        sitePlayers = sitePlayers.filter { other(it) }.toSet(); p.sitePlayers = sitePlayers
        allowSites = allowSites.filter { other(it) }.toSet(); p.allowSites = allowSites
        closeWhere(quiet = true) { mine(it.url) }
        closed.removeAll { mine(it.url) }
        saveSession()
        Store.io.execute {
            val gone = try { store.deleteHistory { mine(it) } } catch (e: Exception) { emptyList() }
            main.post {
                gone.mapNotNull { WebRules.origin(it).ifEmpty { null } }.distinct().take(100).forEach { clearSiteData("$it/") }
                if (!quiet && !isFinishing) snackText("Site forgotten")
            }
        }
    }

    /** Deletes the cookies and storage of [url]'s site. */
    private fun clearSiteData(url: String) {
        val u = Uri.parse(url)
        val host = u.host ?: return
        val cm = CookieManager.getInstance()
        val names = (cm.getCookie(url) ?: "").split(';').map { it.substringBefore('=').trim() }.filter { it.isNotEmpty() }
        val domains = listOf(host, ".$host", ".${Prefs.host(url)}").distinct()
        for (n in names) {
            cm.setCookie(url, "$n=; Max-Age=0; path=/")
            for (d in domains) cm.setCookie(url, "$n=; Max-Age=0; path=/; domain=$d")
        }
        cm.flush()
        android.webkit.WebStorage.getInstance().deleteOrigin("${u.scheme}://$host")
    }

    /** [toggleSiteBlocking] with a word about what happened. */
    private fun siteBlockingTapped(tab: Tab) {
        val host = Prefs.host(tab.url)
        toggleSiteBlocking(tab)
        snackText(if (host in allowSites) "Ad blocker off on $host" else "Ad blocker on for $host")
    }

    private fun toggleSiteBlocking(tab: Tab) {
        val host = Prefs.host(tab.url)
        if (host.isEmpty()) return
        val s = allowSites.toMutableSet()
        if (!s.add(host)) s.remove(host)
        allowSites = s
        // Incognito: only until it closes, the list in the settings would name the site.
        if (incognito) blockOffHere[host] = host in s else p.allowSites = s
        tab.view?.reload()
        refreshChrome()
    }

    /** Long-press on a link or image: bottom card with quick-action tiles and a short list. [label] = the link's text. */
    private fun linkMenu(link: String?, image: String?, label: String? = null) {
        val text = label?.replace(Regex("\\s+"), " ")?.trim().orEmpty()
        val img = image?.takeIf { it.startsWith("http") }
        if (link == null && img == null) return
        val opener = tabs.getOrNull(active)
        val sh = Sheet(ui)
        val shown = link ?: img!!
        val host = Uri.parse(shown).host?.removePrefix("www.") ?: shown
        sh.title(host, shown, if (link != null) R.drawable.ic_globe else R.drawable.ic_download)
        if (link != null) {
            val tiles = LinearLayout(this).apply { orientation = LinearLayout.HORIZONTAL; setPadding(0, ui.dp(10), 0, ui.dp(6)) }
            fun tile(icon: Int, label: String, act: () -> Unit) {
                tiles.addView(LinearLayout(this).apply {
                    orientation = LinearLayout.VERTICAL
                    gravity = Gravity.CENTER
                    setPadding(ui.dp(4), ui.dp(12), ui.dp(4), ui.dp(10))
                    background = ui.ripple(ui.round(pal.pill, 10), 10)
                    addView(ImageView(this@MainActivity).apply { setImageResource(icon); imageTintList = ColorStateList.valueOf(pal.accent) },
                        LinearLayout.LayoutParams(ui.dp(24), ui.dp(24)))
                    addView(ui.text(label, 12f, pal.fg).apply { gravity = Gravity.CENTER; setSingleLine(); ellipsize = TextUtils.TruncateAt.END; setPadding(0, ui.dp(6), 0, 0) })
                    setOnClickListener { sh.dismiss(); act() }
                }, LinearLayout.LayoutParams(0, -2, 1f).apply { if (tiles.childCount > 0) marginStart = ui.dp(8) })
            }
            tile(R.drawable.ic_add, "New tab") { newTab(link, opener = opener) }
            tile(R.drawable.ic_tabs, "Background") { newTab(link, background = true, opener = opener); snackText("Opened in background") }
            if (!incognito && Incognito.supported) tile(R.drawable.ic_incognito, "Incognito") { openIncognito(link) }
            tile(R.drawable.ic_copy, "Copy") { copy(link) }
            sh.body.addView(tiles)
            if (text.isNotEmpty()) {
                sh.item(R.drawable.ic_note, "Copy link text", text) { sh.dismiss(); copy(text) }
                if (!WebRules.isWeb(text)) sh.item(R.drawable.ic_search, "Search for link text") { sh.dismiss(); newTab(p.searchUrl(text.take(300)), opener = opener) }
            }
            if (WebRules.isWeb(link)) sh.item(R.drawable.ic_star_border, "Bookmark link") {
                sh.dismiss()
                Store.io.execute { store.setBookmark(link, text.ifEmpty { host }, true) }
                snackText("Bookmarked")
            }
            sh.item(R.drawable.ic_share, "Share link") { sh.dismiss(); share(link) }
            if (p.videoPlayer && VIDEO_EXT.containsMatchIn(Uri.parse(link).path ?: "")) sh.item(R.drawable.ic_dl_play, "Play in Ferrow player") {
                sh.dismiss(); opener?.let { openPlayer(it, JSONObject().put("src", link).put("title", Uri.parse(link).lastPathSegment ?: host)) }
            }
            sh.item(R.drawable.ic_download, "Download link") { sh.dismiss(); val v = opener?.view; Downloads.start(this, v, link, v?.settings?.userAgentString ?: "", null, null, v?.url) }
        }
        if (img != null) {
            if (link != null) sh.label("Image", 14)
            sh.item(R.drawable.ic_globe, "Open image in new tab") { sh.dismiss(); newTab(img, opener = opener) }
            sh.item(R.drawable.ic_download, "Download image") { sh.dismiss(); val v = opener?.view; Downloads.start(this, v, img, v?.settings?.userAgentString ?: "", null, null, v?.url) }
            sh.item(R.drawable.ic_copy, "Copy image link") { sh.dismiss(); copy(img) }
        }
        sh.show()
    }

    /** Status message: thin bar at the top of the page (under the top toolbar), 2 s or until the next touch. */
    private fun snackText(text: String, ms: Long = 2000) {
        val n = Notice.of(this, ui)
        n.top = {
            val a = IntArray(2); val b = IntArray(2)
            container.getLocationInWindow(a); (findViewById<View>(android.R.id.content)).getLocationInWindow(b)
            (a[1] - b[1]).coerceAtLeast(rootView.paddingTop)
        }
        n.show(text, ms)
    }

    private fun toast(s: String) = snackText(s)

    private fun copy(text: String) {
        val clip = ClipData.newPlainText(if (incognito) PRIVATE_CLIP else "link", text)
        // The clipboard preview and keyboards then hide the text and leave it out of their history.
        if (incognito) clip.description.extras = android.os.PersistableBundle().apply { putBoolean("android.content.extra.IS_SENSITIVE", true) }
        (getSystemService(CLIPBOARD_SERVICE) as ClipboardManager).setPrimaryClip(clip)
        if (Build.VERSION.SDK_INT < 33) toast("Copied")
    }

    private fun share(url: String) =
        startActivity(Intent.createChooser(Intent(Intent.ACTION_SEND).setType("text/plain").putExtra(Intent.EXTRA_TEXT, url), null))

    /** Android's print screen: a printer, or "Save as PDF". */
    private fun printPage() {
        val tab = tabs.getOrNull(active) ?: return
        val v = tab.view ?: return
        val name = tab.title.ifBlank { Prefs.host(tab.url) }
        try {
            (getSystemService(Context.PRINT_SERVICE) as android.print.PrintManager).print(name, WhitePaper(v, name, pal.bg), android.print.PrintAttributes.Builder().build())
        } catch (e: Exception) { snackText("Printing is not available on this device") }
    }

    private fun toggleDesktop() {
        val tab = tabs.getOrNull(active) ?: return
        tab.desktop = !tab.desktop
        val v = tab.view ?: return
        if (tab.desktop) DesktopSite.fitNext(v)
        applySettings(v, tab)
        // Past the cache: it may hold the other version of the page, or the redirect to the mobile address. Back to normal in onPageCommitVisible.
        v.settings.cacheMode = WebSettings.LOAD_NO_CACHE
        val wide = if (tab.desktop) DesktopSite.address(tab.url) else null
        tab.desktopTry = wide?.to(tab.url)
        if (wide != null) load(wide) else v.reload()
    }

    private fun toggleBookmark() {
        val tab = tabs.getOrNull(active) ?: return
        if (!tab.url.startsWith("http")) return
        val on = !bookmarked
        bookmarked = on
        val url = tab.url
        val title = tab.title
        Store.io.execute { store.setBookmark(url, title, on) }
        snackText(if (on) "Bookmarked" else "Bookmark removed")
        refreshChrome()
    }

    private fun openLibrary(history: Boolean) {
        @Suppress("DEPRECATION") startActivityForResult(Intent(this, Profile.cls(LibraryActivity::class.java)).putExtra("history", history), REQ_LIBRARY)
    }

    private fun openSettings() {
        @Suppress("DEPRECATION") startActivityForResult(Intent(this, Profile.cls(SettingsActivity::class.java)), REQ_SETTINGS)
    }

    private fun openDownloads() {
        if (!Downloads.privateView(this)) { startActivity(Intent(this, DownloadsActivity::class.java)); return }
        val open = {
            @Suppress("DEPRECATION") startActivityForResult(Intent(this, DownloadsActivity::class.java).putExtra(DownloadsActivity.EXTRA_PRIVATE, true), REQ_PRIVATE)
        }
        guard?.trusted { open() } ?: open()
    }

    /** Automatic update check (at most every 12 h, see [Updates.autoCheck]); a few seconds after start or return. */
    private val autoUpdateCheck = Runnable {
        if (!autoMode && !isFinishing) {
            Updates.autoCheck(this, ui, p, { newTab(it, next = false) }) { saveSession() }
            EngineUpdate.autoCheck(this, p) { snackText(it, 5000) }
        }
    }

    /** Applies settings changed in SettingsActivity. */
    private fun applyPrefs() {
        if (Palette.of(this, p, incognito) != pal) { Motion.recreate(this); return }
        adblock = adblockOverride ?: p.adblock
        allowSites = overlay(p.allowSites, blockOffHere)
        sitePlayers = overlay(p.sitePlayers, ownPlayerHere)
        trust.httpsOnly = p.httpsOnly
        tabs.forEach { t -> t.view?.let { applySettings(it, t) } }
        if (Prefs.layoutKey(p) != layoutKey) {
            buildChrome()
            tabs.getOrNull(active)?.view?.let { if (it.parent == null) container.addView(it, FrameLayout.LayoutParams(-1, -1)) }
        }
        enforceLiveLimit()
        refreshChrome()
    }

    // ---------------------------------------------------------------- navigation and tabs

    private fun go(input: String) {
        val t = input.trim()
        if (t.isEmpty()) return
        if (Torrents.isMagnet(t)) { hideKeyboard(); Torrents.openLink(this, t, incognito); return }
        val typed = WebRules.typed(t)
        hideKeyboard()
        load(typed?.url ?: p.searchUrl(t), typed?.retryHttp ?: "")
    }

    /** Opens [url] in the current tab; [retryHttp] = http address to try once when https cannot connect (typed names only). */
    private fun load(url: String, retryHttp: String = "") {
        val tab = tabs.getOrNull(active) ?: return
        val v = tab.view ?: wake(tab)
        tab.httpRetry = retryHttp
        tab.askedAt = android.os.SystemClock.uptimeMillis()
        DesktopSite.follow(v, tab.desktop, url)
        v.loadUrl(url)
    }

    /** The user had a hand in what the page does now: touched it (or the page that opened it), or opened it just before. */
    private fun userAsked(tab: Tab, v: WebView): Boolean =
        (v as? PageView)?.touched == true || android.os.SystemClock.uptimeMillis() - tab.askedAt < 10_000 ||
            (tab.opener != 0L && (tabs.firstOrNull { it.id == tab.opener }?.view as? PageView)?.touched == true)

    private fun onScreen(tab: Tab) = tabs.getOrNull(active) === tab && !switcher.isShown && !inBackground

    /** After "Go back" on the certificate question: the page before it, else the start page. */
    private fun leaveBadPage(tab: Tab, view: WebView, url: String) {
        main.postDelayed({
            if (tab.view !== view) return@postDelayed
            val at = view.url.orEmpty()
            val i = tabs.indexOf(tab)
            when {
                // Nothing was replaced yet: the page before is still there.
                at.isNotEmpty() && at != "about:blank" && Uri.parse(at).host != Uri.parse(url).host -> { tab.url = at; tab.mainUrl = at; tab.loading = false; if (i == active) showAddress(tab) }
                view.canGoBack() -> view.goBack()
                i >= 0 && tab.opener != 0L && !tab.locked && tabs.size > 1 -> closeTab(i)
                else -> { tab.url = homePage(); view.loadUrl(tab.url) }
            }
        }, 250)
    }

    /** Buttons of the "HTTPS only" warning page. */
    private fun warningAction(tab: Tab, view: WebView, action: String) {
        if (action == PageTrust.SCHEME_HTTP) { trust.allowHttp(tab.url); view.loadUrl(tab.url); return }
        val n = trust.backSteps(view)
        val i = tabs.indexOf(tab)
        when {
            n > 0 -> view.goBackOrForward(-n)
            i >= 0 && tab.opener != 0L && !tab.locked && tabs.size > 1 -> closeTab(i)
            else -> view.loadUrl(homePage())
        }
    }

    /** Shortcuts of a hardware keyboard (Keys.kt); sheets and dialogs are windows of their own and get theirs first. */
    override fun dispatchKeyEvent(e: KeyEvent): Boolean {
        if (e.action == KeyEvent.ACTION_DOWN && !video.active) {
            val k = Keys.map(e.keyCode, e.isCtrlPressed, e.isShiftPressed, e.isAltPressed)
            if (k != null) {
                if (e.repeatCount == 0 || k.cmd == Keys.Cmd.NEXT_TAB || k.cmd == Keys.Cmd.PREVIOUS_TAB) shortcut(k)
                return true
            }
        }
        return super.dispatchKeyEvent(e)
    }

    private fun shortcut(k: Keys.Hit) {
        val n = tabs.size
        when (k.cmd) {
            Keys.Cmd.NEW_TAB -> openNewTab()
            Keys.Cmd.CLOSE_TAB -> { closeTab(active); if (switcher.isShown) switcher.refresh() }
            Keys.Cmd.REOPEN_TAB -> reopenClosed()
            Keys.Cmd.ADDRESS -> { if (switcher.isShown) switcher.hide(); closeFind(); editAddress() }
            Keys.Cmd.FIND -> if (!switcher.isShown && tabs.getOrNull(active)?.view != null) { if (address.hasFocus()) hideKeyboard(); showFind() }
            Keys.Cmd.RELOAD -> tabs.getOrNull(active)?.view?.reload()
            Keys.Cmd.NEXT_TAB -> if (n > 1) switchTo((active + 1) % n)
            Keys.Cmd.PREVIOUS_TAB -> if (n > 1) switchTo((active + n - 1) % n)
            Keys.Cmd.TAB_NUMBER -> if (k.number != active) switchTo(k.number)
            Keys.Cmd.LAST_TAB -> if (n - 1 != active) switchTo(n - 1)
        }
    }

    override fun onRequestPermissionsResult(code: Int, names: Array<out String>, results: IntArray) {
        if (!runtimeAsk.result(code)) super.onRequestPermissionsResult(code, names, results)
    }

    private fun hideKeyboard() {
        (getSystemService(INPUT_METHOD_SERVICE) as InputMethodManager).hideSoftInputFromWindow(address.windowToken, 0)
        address.clearFocus()
        suggest?.dismiss()
    }

    private fun goBack() {
        val tab = tabs.getOrNull(active)
        val v = tab?.view
        when {
            video.player != null -> video.player?.back()
            video.page != null -> video.hidePage(true)
            switcher.isShown -> switcher.hide()
            finding -> closeFind()
            address.hasFocus() -> hideKeyboard()
            home?.let { it.isShown && it.editing } == true -> home?.edit(false)
            v != null && v.canGoBack() && trust.backSteps(v) > 0 -> v.goBackOrForward(-trust.backSteps(v))
            tab != null && !tab.locked && tab.opener != 0L && tabs.any { it.id == tab.opener } -> {
                val opener = tabs.first { it.id == tab.opener }
                closeTab(active)
                switchTo(tabs.indexOf(opener))
            }
            // No page history left: a second back within 2 s leaves, so one stray swipe never closes the browser.
            android.os.SystemClock.uptimeMillis() - lastBackAt < 2000 -> moveTaskToBack(true)
            else -> { lastBackAt = android.os.SystemClock.uptimeMillis(); snackText("Press back again to exit") }
        }
    }

    private var lastBackAt = 0L

    /** Right-edge back gesture: page forward (panels and the keyboard still close first). */
    private fun goForwardEdge() {
        val v = tabs.getOrNull(active)?.view
        when {
            video.active || switcher.isShown || finding || address.hasFocus() -> goBack()
            v != null && v.canGoForward() -> v.goForward()
            else -> snackText("No page to go forward to")
        }
    }

    /** Edge of the running back gesture (BackEvent.EDGE_*), -1 for the back button. */
    private var backEdge = -1

    private fun registerBack() {
        if (Build.VERSION.SDK_INT >= 34) {
            // Android 14+ tells which screen edge the back gesture started at: left = back, right = forward (owner rule).
            onBackInvokedDispatcher.registerOnBackInvokedCallback(android.window.OnBackInvokedDispatcher.PRIORITY_DEFAULT,
                object : android.window.OnBackAnimationCallback {
                    override fun onBackStarted(e: android.window.BackEvent) { backEdge = e.swipeEdge }
                    override fun onBackCancelled() { backEdge = -1 }
                    override fun onBackInvoked() {
                        val forward = backEdge == android.window.BackEvent.EDGE_RIGHT && p.edgeForward
                        backEdge = -1
                        if (forward) goForwardEdge() else goBack()
                    }
                })
        } else if (Build.VERSION.SDK_INT >= 33) {
            onBackInvokedDispatcher.registerOnBackInvokedCallback(android.window.OnBackInvokedDispatcher.PRIORITY_DEFAULT) { goBack() }
        }
    }

    /** Gesture navigation (not 3 buttons) on Android 14+, where the edge of a back swipe is known. */
    private fun edgeGestures() = Build.VERSION.SDK_INT >= 34 &&
        android.provider.Settings.Secure.getInt(contentResolver, "navigation_mode", 0) == 2

    /** One-time tip on the edge swipes. */
    private fun gestureTip() {
        if (incognito || autoMode || p.gestureTipShown || !p.edgeForward || !edgeGestures()) return
        p.gestureTipShown = true
        val sh = Sheet(ui)
        sh.title("Swipe to go back and forward", null, R.drawable.ic_forward)
        sh.note("Swipe in from the left edge of the screen to go back.")
        sh.note("Swipe in from the right edge to go forward.")
        sh.note("Change this in Settings, Toolbar.")
        sh.button("Got it", primary = true) { sh.dismiss() }
        sh.button("Make both edges go back") { p.edgeForward = false; sh.dismiss() }
        sh.show()
    }

    @Deprecated("Pre-33 back handling")
    override fun onBackPressed() = goBack()

    override fun openNewTab() {
        newTab(homePage(), next = false)
        switcher.hide()
        // Ready to type, like other browsers' new tab.
        editAddress()
    }

    private fun newTab(url: String, background: Boolean = false, next: Boolean = p.newTabNext, opener: Tab? = null): Tab {
        val t = Tab(url).apply { desktop = opener?.desktop ?: p.desktopDefault; this.opener = opener?.id ?: 0L; askedAt = android.os.SystemClock.uptimeMillis() }
        val at = if (next && active in tabs.indices) active + 1 else tabs.size
        tabs.add(at, t)
        if (background) {
            if (at <= active) active++
            loadBehind(t)
            refreshChrome()
        } else switchTo(at)
        return t
    }

    /** Loads a tab that is not on screen; with little memory left it loads when it is shown, as a sleeping tab does. */
    private fun loadBehind(tab: Tab) {
        if (memoryLow()) return
        tab.lastUsed = System.nanoTime()
        val v = wake(tab)
        // Not in the window yet: without a size the page would be laid out for a screen of width 0.
        val w = container.width
        val h = container.height
        if (w > 0 && h > 0) {
            v.measure(View.MeasureSpec.makeMeasureSpec(w, View.MeasureSpec.EXACTLY), View.MeasureSpec.makeMeasureSpec(h, View.MeasureSpec.EXACTLY))
            v.layout(0, 0, w, h)
        }
        enforceLiveLimit()
    }

    /**
     * A tab opened in the background whose link needs the screen (video player, PDF viewer, another app) must not cover
     * the page being read: it sleeps and loads when it is shown. False when [tab] is no such tab
     * or already shows a page ([media]: that page is only the video file itself).
     */
    private fun waitUntilShown(tab: Tab, view: WebView, media: Boolean = false): Boolean {
        if (tab.view !== view || tabs.getOrNull(active) === tab || tab.popupFrom != null) return false
        val pages = view.copyBackForwardList()
        if (if (media) pages.size > 1 else pages.size > 0 && pages.currentItem?.url != "about:blank") return false
        main.post {
            if (tab.view !== view) return@post
            hibernate(tab)
            tab.state = null // from the start: the link itself, not the empty page it left
            if (tabs.getOrNull(active) === tab) switchTo(active) else refreshChrome()
        }
        return true
    }

    override fun closeTab(index: Int) {
        if (index !in tabs.indices) return
        if (tabs[index].locked) { snackText("Tab is locked. Long-press to unlock"); return }
        pwUi.hide()
        val t = discard(index, index == active)
        if (tabs.isEmpty() && incognito) { active = -1; closeIncognito(); return }
        when {
            tabs.isEmpty() -> { active = -1; newTab(homePage()) }
            index == active -> {
                // Back to the tab that opened this one (a link or pop-up), else the neighbour.
                val op = if (t.opener != 0L) tabs.indexOfFirst { it.id == t.opener } else -1
                active = -1
                switchTo(if (op >= 0) op else index.coerceAtMost(tabs.size - 1))
            }
            else -> { if (index < active) active--; refreshChrome() }
        }
    }

    /** Takes a tab out of the list, keeps it for "Reopen tab" and ends its page; the caller chooses the next tab. [current] = it was the tab on screen. */
    private fun discard(index: Int, current: Boolean): Tab {
        if (tabs[index] === videoTab) { video.hidePlayer(); video.hidePage(true) }
        val t = tabs.removeAt(index)
        val state = t.state ?: t.view?.let { v -> Bundle().also { v.saveState(it) } }
        val c = ClosedTab(t.id, t.url, t.title, state, index, t.icon)
        closed.addFirst(c)
        while (closed.size > 25) closed.removeLast()
        t.view?.let {
            pageUrl.remove(it); ExtRuntime.pageStarted(it)
            // The page on screen stays under the next one until the crossfade ends ([dropPage] destroys it then).
            if (current && Motion.on && !switcher.isShown && it.parent === container && !(incognito && tabs.isEmpty())) {
                it.stopLoading(); it.webChromeClient = null
                dying.add(it)
            } else { (it.parent as? ViewGroup)?.removeView(it); it.destroy() }
        }
        t.view = null
        ExtRuntime.tabRemoved(t.id)
        t.question = null
        siteLeft(null)
        return t
    }

    /** "Allow once" and certificate exceptions end when no tab shows their site any more. */
    private fun siteLeft(view: WebView?) {
        val open = tabs.flatMap { listOf(it.url, it.mainUrl) }
        SitePerms.left(open)
        trust.left(open, view ?: tabs.firstNotNullOfOrNull { it.view })
    }

    private fun closeWhere(quiet: Boolean = false, pred: (Tab) -> Boolean) {
        val kept = tabs.count { pred(it) && it.locked }
        val doomed = tabs.filter { pred(it) && !it.locked }
        if (doomed.isEmpty()) { if (kept > 0 && !quiet) snackText("Locked tabs stay open"); return }
        // All of them first, then at most one switch: switching in between woke and loaded tabs that close next.
        val cur = tabs.getOrNull(active)
        val left = tabs.take(active.coerceAtLeast(0)).count { it !in doomed }
        pwUi.hide()
        doomed.forEach { discard(tabs.indexOf(it), it === cur) }
        val op = cur?.let { c -> if (c.opener != 0L) tabs.indexOfFirst { it.id == c.opener } else -1 } ?: -1
        when {
            tabs.isEmpty() -> { active = -1; if (incognito) { closeIncognito(); return }; newTab(homePage()) }
            cur != null && cur in tabs -> { active = tabs.indexOf(cur); refreshChrome() }
            else -> { active = -1; switchTo(if (op >= 0) op else left.coerceAtMost(tabs.size - 1)) }
        }
        if (!quiet) snackText(if (kept > 0) "Closed ${doomed.size} tabs, $kept locked kept" else "Closed ${doomed.size} tabs")
    }

    override fun toggleLock(index: Int) {
        val t = tabs.getOrNull(index) ?: return
        t.locked = !t.locked
        tabsChanged()
        refreshChrome()
        if (switcher.isShown) switcher.refresh()
        snackText(if (t.locked) "Tab locked" else "Tab unlocked")
    }

    private fun reopenClosed(i: Int = 0) {
        val c = closed.elementAtOrNull(i) ?: return
        closed.remove(c)
        val t = Tab(c.url, c.id).apply { title = c.title; state = c.state; icon = c.icon; iconDirty = icon != null }
        if (switcher.isShown) loadThumb(t)
        val at = c.index.coerceIn(0, tabs.size)
        tabs.add(at, t)
        switchTo(at)
    }

    override fun moveTab(from: Int, to: Int) {
        if (from !in tabs.indices || to !in tabs.indices || from == to) return
        val cur = tabs.getOrNull(active)
        tabs.add(to, tabs.removeAt(from))
        active = tabs.indexOf(cur)
        if (!switcher.isShown) refreshChrome() else { strip?.refresh(); tabs.getOrNull(active)?.let { showAddress(it) } }
    }

    override fun switchTo(index: Int) {
        pwUi.hide()
        if (index !in tabs.indices) return
        tabs.getOrNull(active)?.let { if (it !== tabs[index]) captureThumb(it) }
        if (tabs.getOrNull(active) !== tabs[index]) { if (video.page != null) video.hidePage(true); refresher.drop(); sitePerms.leave(); appLinks.leave(); jsDialogs.leave() }
        closeFind()
        if (address.hasFocus()) hideKeyboard()
        active = index
        val tab = tabs[index]
        tab.lastUsed = System.nanoTime()
        // A sleeping tab reloads anyway, so this is the one moment a renderer restart costs nothing visible.
        if (tab.view == null && !unlimited && recycleEvery > 0 && pagesSinceRecycle >= recycleEvery) recycleRenderer()
        val view = tab.view ?: wake(tab)
        crossfadeTo(view, tab)
        showProgress(tab, animate = false)
        bookmarked = false
        refreshChrome()
        refreshBookmarkState()
        enforceLiveLimit()
        if (!switcher.isShown) trust.shown(tab)
    }

    /** Closed pages that still show under the page fading in; [dropPage] destroys them, at the latest when the crossfade ends. */
    private val dying = ArrayList<WebView>()

    /** Takes a page out of the page area (WebViews are reused: alpha back to 1); a closed tab's page is destroyed. */
    private fun dropPage(v: View) {
        v.animate().cancel()
        v.alpha = 1f
        container.removeView(v)
        if (dying.remove(v)) (v as WebView).let { pageUrl.remove(it); ExtRuntime.pageStarted(it); it.destroy() }
    }

    /**
     * Puts [view] in the page area; the page it replaces stays under it while it fades in. Never more than two
     * pages: a change in the middle of a crossfade goes on from what is on screen.
     */
    private fun crossfadeTo(view: WebView, tab: Tab) {
        view.animate().cancel()
        val pages = (0 until container.childCount).map { container.getChildAt(it) }
        val others = pages.filter { it !== view }
        val top = pages.lastOrNull()
        val start = if (top === view) view.alpha else if (view in pages && top != null) 1f - top.alpha else 0f
        val base = others.lastOrNull { it.alpha >= 0.5f } ?: others.firstOrNull()
        others.forEach { if (it !== base) dropPage(it) }
        if (view.parent !== container) {
            (view.parent as? ViewGroup)?.removeView(view)
            container.addView(view, FrameLayout.LayoutParams(-1, -1))
        } else if (top !== view) view.bringToFront()
        // Under the start page nobody sees the change: the page is complete before [hideHome] uncovers it.
        val covered = home?.let { it.isShown && !it.leaving && it.alpha == 1f } == true
        if (!Motion.on || base == null || covered || switcher.isShown) { base?.let { dropPage(it) }; view.alpha = 1f; return }
        base.animate().cancel()
        base.alpha = 1f
        // The start page fades in over the old page; its own (web) page is not needed under it before that.
        val home = !incognito && tab.url.startsWith(HOME)
        view.alpha = if (home) 0f else start
        view.animate().alpha(1f).setStartDelay(if (home) Motion.MID else 0).setDuration(if (home) 1 else Motion.FAST)
            .setInterpolator(Motion.standard).withEndAction { endCrossfade() }.start()
    }

    /** Drops every page view but the current one. */
    private fun endCrossfade() {
        val cur = tabs.getOrNull(active)?.view
        cur?.alpha = 1f
        (0 until container.childCount).map { container.getChildAt(it) }.forEach { if (it !== cur) dropPage(it) }
    }

    /** The native new tab page ([HomeView]) lies over the page area while the tab is at [HOME]; never in incognito. */
    private fun syncHome() {
        if (incognito) return
        val t = tabs.getOrNull(active)
        val h = home
        if (t != null && t.url.startsWith(HOME)) {
            main.removeCallbacks(homeLate)
            homeTab = t
            container.importantForAccessibility = View.IMPORTANT_FOR_ACCESSIBILITY_NO_HIDE_DESCENDANTS
            if (h == null) home = HomeView(ui, this).also {
                it.visibility = View.GONE
                pageArea.addView(it, FrameLayout.LayoutParams(-1, -1))
                it.appear(animated = container.width > 0) // not at the start of the app
            }
            else if (h.visibility != View.VISIBLE || h.leaving) h.appear()
        } else if (h != null && h.visibility == View.VISIBLE) {
            // Leaving for a page in the same tab: stay until that page has something to show.
            if (t != null && t === homeTab && t.loading) { main.removeCallbacks(homeLate); main.postDelayed(homeLate, 4000) } else hideHome()
        }
    }

    private val homeLate = Runnable { hideHome() }

    private fun hideHome() {
        main.removeCallbacks(homeLate)
        val h = home ?: return
        if (h.visibility != View.VISIBLE || h.leaving) return
        if (h.editing) h.edit(false)
        h.leave()
        container.importantForAccessibility = View.IMPORTANT_FOR_ACCESSIBILITY_AUTO
    }

    // HomeHost
    override val closedTabs: List<ClosedTab> get() = closed
    override fun homeSearch() = editAddress()
    override fun homeReopen(t: ClosedTab) { closed.indexOf(t).takeIf { it >= 0 }?.let { reopenClosed(it) } }
    override fun homePickPicture() {
        val i = if (Build.VERSION.SDK_INT >= 33) Intent(android.provider.MediaStore.ACTION_PICK_IMAGES) else Intent(Intent.ACTION_GET_CONTENT).addCategory(Intent.CATEGORY_OPENABLE).setType("image/*")
        @Suppress("DEPRECATION") try { startActivityForResult(i, REQ_HOME_PICTURE) } catch (e: android.content.ActivityNotFoundException) { snackText("No app to pick a picture with") }
    }

    private fun showSwitcher() {
        pwUi.hide()
        hideKeyboard()
        tabs.getOrNull(active)?.let { captureThumb(it, keep = true) }
        switcher.show()
        tabs.filter { it.thumb == null }.forEach { loadThumb(it) }
    }

    /** Reads a tab's thumbnail from disk (after any pending write) while the tab manager is open. */
    private fun loadThumb(t: Tab) {
        val f = File(Profile.files(this), "tabs/${t.id}.jpg")
        thumbIo.execute {
            if (!f.exists()) return@execute
            val b = BitmapFactory.decodeFile(f.path, BitmapFactory.Options().apply { inPreferredConfig = Bitmap.Config.RGB_565 }) ?: return@execute
            main.post { if (switcher.isShown && t.thumb == null) { t.thumb = b; switcher.thumbLoaded(t) } }
        }
    }

    /** Small screenshot of the tab's page for the tab manager; written to disk, kept in memory only if [keep]. */
    private fun captureThumb(t: Tab, keep: Boolean = false) {
        val v: View = home?.takeIf { it.isShown && homeTab === t && t.url.startsWith(HOME) } ?: t.view ?: return
        if (v.width == 0 || v.height == 0 || v.parent == null) return
        try {
            val s = 0.5f // big cards in the tab manager
            val b = Bitmap.createBitmap((v.width * s).toInt(), (v.height * s).toInt(), Bitmap.Config.RGB_565)
            val c = Canvas(b)
            c.scale(s, s)
            c.translate(-v.scrollX.toFloat(), -v.scrollY.toFloat())
            v.draw(c)
            if (keep || switcher.isShown || incognito) t.thumb = b
            if (incognito) return // never on disk
            val f = File(Profile.files(this), "tabs/${t.id}.jpg")
            thumbIo.execute {
                f.parentFile?.mkdirs()
                f.outputStream().use { b.compress(Bitmap.CompressFormat.JPEG, 70, it) }
            }
        } catch (e: Throwable) {
            Log.w(TAG, "thumbnail failed", e)
        }
    }

    /** A site that sets no background of its own counts on white: its black text cannot be read on the dark theme's colour. */
    private fun paper(view: WebView, url: String) {
        if (p.darkenPages) return // the engine turns the text light instead
        view.evaluateJavascript("getComputedStyle(document.documentElement).colorScheme.includes('dark')&&matchMedia('(prefers-color-scheme: dark)').matches") { dark ->
            if (dark == "false" && pageUrl[view] == url) view.setBackgroundColor(android.graphics.Color.WHITE)
        }
    }

    /** Creates a WebView for a sleeping or new tab. */
    private fun wake(tab: Tab): WebView {
        DesktopSite.storeStart(tab.url)?.let { tab.url = it; tab.state = null } // left there by an older Ferrow
        val v = makeWebView(tab)
        val st = tab.state
        if (st != null) tab.playerUrl = tab.url // a woken or restored video page does not jump into the player by itself
        if (st != null) v.restoreState(st) ?: v.loadUrl(tab.url) else v.loadUrl(tab.url)
        tab.state = null
        tab.view = v
        return v
    }

    /** Saves navigation state and destroys the tab's WebView. */
    private fun hibernate(t: Tab) {
        val v = t.view ?: return
        t.state = Bundle().also { v.saveState(it) }
        t.loading = false
        pageUrl.remove(v)
        (v.parent as? ViewGroup)?.removeView(v)
        v.destroy()
        t.view = null
    }

    /** Keeps at most [maxLive] WebViews; least recently used ones go to sleep. */
    private fun enforceLiveLimit() {
        val live = tabs.filter { it.view != null }.sortedBy { it.lastUsed }
        var extra = live.size - maxLive
        for (t in live) {
            if (extra <= 0) break
            if (t === tabs.getOrNull(active)) continue
            hibernate(t)
            extra--
        }
    }

    /**
     * WebView has one renderer process per app, and it keeps the memory of destroyed WebViews.
     * Put every tab to sleep, then kill the renderer; the next WebView starts a fresh one.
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
        if (inBackground || tabs.getOrNull(active) !== tab) return
        // A page that crashes again and again is not loaded again by itself.
        if (tab.crashes.crashed(android.os.SystemClock.uptimeMillis())) main.post { crashSheet(tab) } else main.post { switchTo(active) }
    }

    private fun crashSheet(tab: Tab) {
        if (tabs.getOrNull(active) !== tab || tab.view != null || isFinishing) return
        var again = false
        val sh = Sheet(ui)
        sh.title("This page keeps crashing", Prefs.host(tab.url).ifBlank { null }, R.drawable.ic_warning)
        sh.note("It may need more memory than this device has free, or have a fault.")
        sh.button("Open the start page", primary = true) { sh.dismiss() }
        sh.button("Try again") { again = true; sh.dismiss() }
        sh.onDismiss = {
            if (tab.view == null && tab in tabs) {
                if (!again) { tab.state = null; tab.url = homePage(); tab.title = "" }
                if (tabs.getOrNull(active) === tab) switchTo(active)
            }
        }
        sh.show()
    }

    /** Lock and automatic closing; only in the incognito window. */
    private val guard by lazy { if (incognito) IncognitoGuard(this, ui, { Prefs(this, true) }, { closeIncognito() }, { switchProfile() }) else null }

    override fun startActivityForResult(intent: Intent, requestCode: Int, options: Bundle?) {
        // Ferrow's own screens on top of the incognito window; the normal window is not one of them.
        val to = intent.component
        if (incognito && to?.packageName == packageName && !to.className.endsWith(".MainActivity")) guard?.ownScreen()
        @Suppress("DEPRECATION") super.startActivityForResult(intent, requestCode, options)
    }

    override fun onStart() {
        super.onStart()
        pipClosed = false
        if (guard?.back() == false) return
        inBackground = false
        main.removeCallbacks(backgroundRecycle)
        if (active in tabs.indices && tabs[active].view == null) switchTo(active)
        tabs.getOrNull(active)?.let { if (!switcher.isShown) trust.shown(it) }
    }

    override fun onPause() {
        super.onPause()
        resumed = false
        guard?.paused()
    }

    override fun onResume() {
        super.onResume()
        resumed = true
        guard?.resumed()
        if (incognito) p = Prefs(this, true) // settings may have changed in the main process
        ExtRuntime.host = this
        Extensions.load(this)
        itemsSeen = Sync.itemsApplied
        applyPrefs()
        home?.reload()
        if (incognito) return
        Sync.removeListener(syncItems)
        Sync.addListener(syncItems)
        if (!Profile.isDefault) { Profile.label(this); return } // updates are checked by the default profile
        main.removeCallbacks(autoUpdateCheck)
        main.postDelayed(autoUpdateCheck, 4000)
    }

    override fun onStop() {
        super.onStop()
        guard?.left()
        inBackground = true
        video.player?.pause()
        tabs.getOrNull(active)?.let { captureThumb(it) }
        saveSession()
        Stats.save()
        // Not at once: users leave for an SMS code or authenticator and expect the form to survive.
        if (recycleEvery > 0 && !unlimited) main.postDelayed(backgroundRecycle, BACKGROUND_RECYCLE_MS)
    }

    override fun onTrimMemory(level: Int) {
        super.onTrimMemory(level)
        // Android 14+ only sends UI_HIDDEN and BACKGROUND, so "unlimited" asks the system whether memory is really short.
        if (inBackground && level >= ComponentCallbacks2.TRIM_MEMORY_BACKGROUND && (!unlimited || memoryLow())) recycleRenderer()
    }

    override fun onLowMemory() {
        super.onLowMemory()
        if (inBackground) recycleRenderer()
    }

    private fun memoryLow(): Boolean {
        val mi = android.app.ActivityManager.MemoryInfo()
        (getSystemService(ACTIVITY_SERVICE) as android.app.ActivityManager).getMemoryInfo(mi)
        return mi.lowMemory || mi.availMem < mi.threshold * 2
    }

    // ---------------------------------------------------------------- session

    /** Tab list only (cheap); called shortly after every tab change so a crash or kill loses little. */
    private fun saveTabs() {
        if (autoMode || incognito) return
        val arr = JSONArray()
        tabs.forEach { arr.put(JSONObject().put("id", it.id).put("url", it.url).put("title", it.title).put("desktop", it.desktop).put("locked", it.locked)) }
        p.sp.edit().putString("session", arr.toString()).putInt("active", active).apply()
    }

    private val saveTabsSoon = Runnable { saveTabs() }
    private fun tabsChanged() { main.removeCallbacks(saveTabsSoon); main.postDelayed(saveTabsSoon, 1500) }

    private fun saveSession() {
        if (autoMode || incognito) return
        saveTabs()
        // Favicons go to disk (thumbnails already are) so the tabs look the same after a restart.
        val dir = File(Profile.files(this), "tabs").apply { mkdirs() }
        // A dirty tab without an icon (it moved to another site) loses its old icon file.
        val icons = tabs.filter { it.iconDirty }.map { it.id to it.icon }
        tabs.forEach { it.iconDirty = false }
        val keep = (tabs.map { it.id } + closed.map { it.id }).map { it.toString() }.toSet()
        // Page history (back/forward list) survives a restart: WebView state bundle per tab.
        val states = tabs.mapNotNull { t ->
            val b = t.state ?: t.view?.let { v -> Bundle().also { v.saveState(it) } }
            b?.let { t.id to marshal(it) }
        }
        thumbIo.execute {
            for ((id, data) in states) File(dir, "$id.state").writeBytes(data)
            for ((id, icon) in icons) {
                val f = File(dir, "$id.png")
                if (icon == null) f.delete() else f.outputStream().use { icon.compress(Bitmap.CompressFormat.PNG, 100, it) }
            }
            dir.listFiles()?.forEach { if (it.nameWithoutExtension !in keep) it.delete() }
        }
    }

    private fun marshal(b: Bundle): ByteArray {
        val pc = android.os.Parcel.obtain()
        try { pc.writeBundle(b); return pc.marshall() } finally { pc.recycle() }
    }

    /** Null when the bytes no longer parse (other WebView version); the tab then just loads its URL. */
    private fun unmarshal(data: ByteArray): Bundle? = try {
        val pc = android.os.Parcel.obtain()
        try { pc.unmarshall(data, 0, data.size); pc.setDataPosition(0); pc.readBundle(javaClass.classLoader) } finally { pc.recycle() }
    } catch (e: Throwable) { null }

    private fun restoreSession(): Boolean {
        if (!p.restoreTabs || incognito) return false
        val raw = p.sp.getString("session", null)
        val restored = ArrayList<Tab>()
        val toDesktop = !p.tabletTabs && Tablet.device(this) && p.desktopDefault
        if (raw != null) {
            val arr = JSONArray(raw)
            for (i in 0 until arr.length()) {
                val o = arr.getJSONObject(i)
                restored.add(Tab(o.getString("url"), o.optLong("id", Tab.nextId.incrementAndGet())).apply {
                    title = o.optString("title"); desktop = o.optBoolean("desktop") || toDesktop; locked = o.optBoolean("locked")
                })
            }
        } else {
            // 0.0.1 stored a plain URL list.
            p.sp.getString("tabs", null)?.split("\n")?.filter { it.isNotBlank() }?.forEach { restored.add(Tab(it)) }
        }
        if (restored.isEmpty()) return false
        val stateDir = File(Profile.files(this), "tabs")
        for (t in restored) File(stateDir, "${t.id}.state").takeIf { it.exists() }?.let { f -> t.state = unmarshal(f.readBytes()) }
        tabs.addAll(restored)
        switchTo(p.sp.getInt("active", 0).coerceIn(0, tabs.size - 1))
        val dir = File(Profile.files(this), "tabs")
        thumbIo.execute {
            for (t in restored) {
                val ic = File(dir, "${t.id}.png").takeIf { it.exists() }?.let { BitmapFactory.decodeFile(it.path) }
                if (ic != null) main.post { if (t.icon == null) t.icon = ic }
            }
            main.post { refreshChrome() }
        }
        return true
    }

    // ---------------------------------------------------------------- WebView

    private fun applySettings(v: WebView, tab: Tab) {
        DesktopSite.apply(v, tab.desktop, tab.url)
        v.settings.textZoom = p.textZoom
        if (Build.VERSION.SDK_INT >= 33) v.settings.isAlgorithmicDarkeningAllowed = p.darkenPages
        else if (Build.VERSION.SDK_INT >= 29) {
            @Suppress("DEPRECATION")
            v.settings.forceDark = if (p.darkenPages && !pal.light) WebSettings.FORCE_DARK_ON else WebSettings.FORCE_DARK_OFF
        }
        CookieManager.getInstance().setAcceptThirdPartyCookies(v, !p.blockThirdPartyCookies)
        // Ferrow's password manager on: keep Android autofill (Google, Bitwarden...) out so only one asks.
        v.importantForAutofill = if (p.savePasswords) View.IMPORTANT_FOR_AUTOFILL_NO_EXCLUDE_DESCENDANTS else View.IMPORTANT_FOR_AUTOFILL_AUTO
        @Suppress("DEPRECATION") v.settings.saveFormData = !p.savePasswords // WebView gates its autofill provider on this
    }

    private fun blockingOn(pageUrl: String?) = adblock && Filters.ready && (pageUrl == null || Prefs.host(pageUrl) !in allowSites)

    private fun injectCosmetics(view: WebView, url: String) {
        if (!url.startsWith("http") || !blockingOn(url)) return
        val js = Native.pageScript(url)
        if (js.isNotEmpty()) view.evaluateJavascript(js, null)
    }

    /** Runs the user's extensions that match [url] (user scripts: top frame; Chrome extensions: ExtRuntime). */
    private fun injectExtensions(view: WebView, url: String) {
        tabs.firstOrNull { it.view === view }?.let { ExtRuntime.inject(view, it, url) }
        ExtInstall.storeScript(url)?.let { view.evaluateJavascript(it, null) }
        val js = Extensions.scriptFor(url, incognito) ?: return
        view.evaluateJavascript(js, null)
    }

    /** Page side asks for generic hiding rules (class and id names it saw); answers with CSS. Network-free, read-only. */
    private inner class CosmeticBridge(private val view: WebView, private val tab: Tab) {
        /** Every tap on the page: was it on a link, button or field? (TAP_JS) */
        @android.webkit.JavascriptInterface
        fun tap(onLink: Boolean) { if (!tab.early) { tab.tapOnLink = onLink; tab.tapHit = if (onLink) PopupRules.CONTROL else PopupRules.EMPTY; tab.tapHref = ""; tab.tapAt = android.os.SystemClock.uptimeMillis() } }

        @android.webkit.JavascriptInterface
        fun css(classes: String, ids: String): String {
            val u = pageUrl[view] ?: return ""
            if (!blockingOn(u)) return ""
            return Native.genericCss(u, classes, ids)
        }
    }

    /** What the page script (page.js) may ask and tell. Runs on the JavaBridge thread unless noted. */
    private inner class PageHost(private val view: WebView, private val tab: Tab) : PagePlayer.Host {
        override fun playerOn(href: String): Boolean? {
            if (!p.videoPlayer) return null
            val top = Prefs.host(pageUrl[view] ?: href)
            val here = Prefs.host(href)
            if (top in sitePlayers || here in sitePlayers) return null
            val a = PagePlayer.byHost(top) ?: return null
            val b = PagePlayer.byHost(here) ?: return null
            return a && b && p.videoInline
        }
        override fun accent() = SyncPrefs.hex(Palette.ACCENTS[p.accent] ?: Palette.ACCENTS.getValue("sky"))
        override fun blocking() = blockingOn(pageUrl[view])
        override fun filters(href: String): String {
            val top = pageUrl[view] ?: return ""
            if (!href.startsWith("http") || !blockingOn(top)) return ""
            val js = Native.pageScript(href)
            // The page itself gets its hiding rules a moment later anyway; only scriptlets must run this early.
            return if (href.substringBefore('#') == top.substringBefore('#') && !js.contains("__ferrowJsDone")) "" else js
        }
        override fun tapped(hit: Int, href: String) {
            tab.tapHit = hit
            tab.tapOnLink = hit == PopupRules.CONTROL
            tab.tapHref = PopupRules.target(href, pageUrl[view] ?: "")
            tab.tapAt = android.os.SystemClock.uptimeMillis()
            tab.tapServed = false; tab.follow = ""; tab.chained = false; tab.bornOn = null
        }
        override fun popupsBlocked() = tab.popupsBlocked.get()
        override fun goesFull(w: Int, h: Int) { fullAsked = android.os.SystemClock.uptimeMillis(); fullW = w; fullH = h }
        // Main thread from here on.
        override fun videoSize(w: Int, h: Int) { if (onScreen(tab)) { fullW = w; fullH = h; if (video.page != null && !pipWanted() && !pipOn) video.orient(w, h) } }
        override fun pip(w: Int, h: Int, now: Boolean) {
            if (!onScreen(tab)) return
            if (w > 0 && h > 0) { fullW = w; fullH = h }
            val v = video.page
            if (now && v != null) startPip(v, 0) else pipAsked = android.os.SystemClock.uptimeMillis()
        }
        override fun sitePlayer(href: String) {
            val top = Prefs.host(pageUrl[view] ?: href)
            keepSitePlayer(top, true)
            snackText("$top keeps its own player. Change it in site information")
        }
        override fun stopHidden() = pipOn || (incognito && !resumed)
    }

    /** Per-site choices made in the incognito window: in memory, on top of the saved ones. */
    private val blockOffHere = java.util.concurrent.ConcurrentHashMap<String, Boolean>()
    private val ownPlayerHere = java.util.concurrent.ConcurrentHashMap<String, Boolean>()
    private fun overlay(saved: Set<String>, here: Map<String, Boolean>) =
        if (here.isEmpty()) saved else saved.filter { here[it] != false }.toSet() + here.filterValues { it }.keys

    /** Hosts with their own player; in incognito a choice lasts until it closes. */
    @Volatile private var sitePlayers: Set<String> = emptySet()
    // Ferrow's player asked for full screen: when, and the size of the video.
    @Volatile private var fullAsked = 0L
    @Volatile private var fullW = 0
    @Volatile private var fullH = 0
    @Volatile private var resumed = false

    // ---------------------------------------------------------------- picture in picture: this window with the page's full-screen video

    private var pipAsked = 0L
    @Volatile private var pipOn = false
    /** The incognito window lies below this one; it must not come up by itself when this one gets small. */
    private var overIncognito = false
    /** The small window was closed: this window is stopped and, in a task of its own, out of reach. */
    private var pipClosed = false

    private fun pipWanted() = android.os.SystemClock.uptimeMillis() - pipAsked < 3000

    /** Tries for a second: Android refuses the small window while the window is changing its size. */
    private fun startPip(v: View, n: Int) {
        if (video.page !== v || pipOn || isFinishing) return
        enterPip()
        if (pipOn) return
        if (n < 8) main.postDelayed({ startPip(v, n + 1) }, 130)
        else { pipAsked = 0L; if (fullW > 0) video.orient(fullW, fullH) }
    }

    private fun enterPip() {
        if (Build.VERSION.SDK_INT < 26 || !packageManager.hasSystemFeature("android.software.picture_in_picture")) return
        val b = android.app.PictureInPictureParams.Builder()
        if (fullW > 0 && fullH > 0) b.setAspectRatio(PlayerActivity.clampAspect(fullW, fullH))
        if (Build.VERSION.SDK_INT >= 31) b.setSeamlessResizeEnabled(true)
        overIncognito = !incognito && !isTaskRoot
        try { pipOn = enterPictureInPictureMode(b.build()) } catch (e: Exception) {}
        if (!pipOn) return
        pipAsked = 0L
        // The system may still drop the change (it answers "yes" first).
        main.postDelayed({ if (pipOn && !isInPictureInPictureMode) pipOn = false }, 1500)
    }

    override fun onPictureInPictureModeChanged(inPip: Boolean, newConfig: Configuration) {
        super.onPictureInPictureModeChanged(inPip, newConfig)
        // Closed, not expanded: the window is stopped already and its videos were told to stop (PageHost.stopHidden).
        pipOn = inPip
        pipClosed = !inPip && inBackground
        if (inPip && overIncognito) try {
            startActivity(Intent(Intent.ACTION_MAIN).addCategory(Intent.CATEGORY_HOME).addFlags(Intent.FLAG_ACTIVITY_NEW_TASK))
        } catch (e: Exception) {}
        if (!inPip && video.active) { video.onFocus(true); if (!inBackground && fullW > 0) video.orient(fullW, fullH) }
    }

    /** The page a download came from. [pageUrl] is no help: onPageStarted runs for the address of the download too. */
    private fun downloadPage(tab: Tab, v: WebView, url: String): String? =
        sequenceOf(v.copyBackForwardList().currentItem?.url, tabs.firstOrNull { tab.opener != 0L && it.id == tab.opener }?.view?.copyBackForwardList()?.currentItem?.url, pageUrl[v]).firstOrNull { WebRules.isWeb(it) && it != url }

    /**
     * A download does not change the page, but the tab was pointed at the file's URL. Never leave it
     * there: a restored or woken tab would start the download again. A tab opened only for the file closes.
     */
    private fun afterDownload(tab: Tab, v: WebView, url: String) {
        val page = v.url
        if (!page.isNullOrBlank() && page != url && page != "about:blank") {
            tab.url = page
            if (tabs.getOrNull(active) === tab) showAddress(tab)
            return
        }
        main.post {
            val i = tabs.indexOf(tab)
            when {
                i < 0 -> {}
                v.canGoBack() -> v.goBack()
                tabs.size > 1 && !tab.locked -> closeTab(i)
                else -> { tab.url = if (incognito) "$HOME?incognito" else HOME; v.loadUrl(tab.url) }
            }
        }
    }

    /**
     * While Ferrow keeps the passwords, WebViews get a context without AutofillManager: WebView's autofill bridge
     * then stays off, so Google (or another autofill service) no longer asks to save on top of Ferrow's sheet.
     * importantForAutofill / saveFormData alone did not stop it on Android 16. Applies to WebViews made after a change.
     */
    private fun makeWebView(tab: Tab): WebView = PageView(if ((incognito || p.savePasswords) && Build.VERSION.SDK_INT >= 26) NoAutofill(this) else this, incognito).apply {
        setBackgroundColor(pal.bg)
        addJavascriptInterface(CosmeticBridge(this, tab), "__ferrowCos")
        tab.early = PagePlayer(this@MainActivity, this, PageHost(this, tab)).attach()
        ExtRuntime.attach(this)
        pwUi.attach(this)
        settings.javaScriptEnabled = true
        settings.domStorageEnabled = true
        settings.allowFileAccess = false // file:///android_asset (home.html) works without it
        settings.allowContentAccess = false
        settings.setSupportMultipleWindows(true)
        settings.builtInZoomControls = true
        settings.displayZoomControls = false
        applySettings(this, tab)
        pull = object : PageView.Pull {
            override fun start() = p.pullRefresh && onScreen(tab) && !refresher.busy && !finding && !video.active && WebRules.isWeb(tab.url)
            override fun move(px: Float, x: Float) = refresher.pull(px, x)
            override fun end(up: Boolean) { if (!up) refresher.back() else if (refresher.release()) reload() }
        }
        Downloads.attach(this)
        setDownloadListener { url, ua, disposition, mime, _ ->
            if (p.videoPlayer && (mime?.lowercase() in HLS_TYPES || (Uri.parse(url).path ?: "").lowercase().endsWith(".m3u8"))) {
                if (!waitUntilShown(tab, this)) openPlayer(tab, JSONObject().put("src", url).put("title", Uri.parse(url).lastPathSegment ?: ""))
                return@setDownloadListener
            }
            if (p.pdfViewer && (url.startsWith("http://") || url.startsWith("https://")) && PdfActivity.isPdf(url, mime, disposition)) {
                if (waitUntilShown(tab, this)) return@setDownloadListener
                openPdf(url, ua, disposition, downloadPage(tab, this, url))
                afterDownload(tab, this, url)
                return@setDownloadListener
            }
            val page = downloadPage(tab, this, url)
            val save = {
                if (Torrents.isFile(url, Downloads.fileName(url, disposition, mime), mime)) Torrents.fetch(this@MainActivity, url, ua, page) { Downloads.start(this@MainActivity, this, url, ua, disposition, mime, page) }
                else Downloads.start(this@MainActivity, this, url, ua, disposition, mime, page)
            }
            val name = Downloads.fileName(url, disposition, mime)
            if (WebRules.isAppPackage(name, mime.orEmpty()) || !userAsked(tab, this)) DownloadGuard.ask(this@MainActivity, ui, name, mime.orEmpty(), url, page.orEmpty()) { save() }
            else save()
            afterDownload(tab, this, url)
        }
        setFindListener { i, n, done -> if (done && tabs.getOrNull(active) === tab) findCount.text = if (n == 0) "0/0" else "${i + 1}/$n" }
        setOnLongClickListener { v ->
            val r = (v as WebView).hitTestResult
            when (r.type) {
                WebView.HitTestResult.SRC_ANCHOR_TYPE -> {
                    val link = r.extra
                    val msg = Handler(Looper.getMainLooper()) { m -> linkMenu(m.data.getString("url") ?: link, null, m.data.getString("title")); true }.obtainMessage()
                    v.requestFocusNodeHref(msg)
                    true
                }
                WebView.HitTestResult.IMAGE_TYPE -> { linkMenu(null, r.extra); true }
                WebView.HitTestResult.SRC_IMAGE_ANCHOR_TYPE -> {
                    val img = r.extra
                    val msg = Handler(Looper.getMainLooper()) { m -> linkMenu(m.data.getString("url"), img, m.data.getString("title")); true }.obtainMessage()
                    v.requestFocusNodeHref(msg)
                    true
                }
                else -> false
            }
        }
        webViewClient = object : WebViewClient() {
            override fun onPageStarted(view: WebView, url: String, favicon: Bitmap?) {
                pageUrl[view] = url
                // Back and forward ask nobody before they load.
                if (DesktopSite.follow(view, tab.desktop, url)) DesktopSite.storeStart(url)?.let { view.loadUrl(it) } ?: view.reload()
                view.setBackgroundColor(pal.bg)
                if (tabs.getOrNull(active) === tab) pwUi.hide()
                pwUi.pageStarted(view)
                if (WebRules.isWeb(url)) tab.mainUrl = url
                tab.loads++
                // tab.url may already hold the new address (typed or loaded by Ferrow), so compare with the last started page.
                val host = Uri.parse(url).host
                if (tab.pageHost != null && tab.pageHost != host) {
                    // Not the `favicon` argument: WebView passes the previous page's icon there.
                    tab.icon = null
                    tab.iconDirty = true
                    strip?.refresh()
                }
                val moved = tab.pageHost != host
                // The tap that led to another site has done its work: what this page does next is not its result.
                if (moved && WebRules.isWeb(url) && !sameSite(tab.bornOn ?: "https://${tab.pageHost}/", url)) {
                    tab.tapAt = 0L; tab.tapHit = PopupRules.CONTROL; tab.tapOnLink = true; tab.tapHref = ""; tab.popupAt = 0L; tab.bornOn = null
                }
                tab.chained = false; tab.follow = ""
                tab.pageHost = host
                tab.url = url
                if (moved) { siteLeft(view); (view as? PageView)?.mayPlay = false }
                tab.loading = true
                // Scriptlets as early as WebView allows (no document-start API without androidx).
                if (tab.desktop && (view as? PageView)?.desktopScript == null) view.evaluateJavascript(DesktopSite.script(true), null) // very old WebViews
                injectCosmetics(view, url)
                ExtRuntime.pageStarted(view)
                ExtRuntime.inject(view, tab, url)
                ExtRuntime.tabUpdated(tab, true)
                tab.resetBlocked()
                pagesSinceRecycle++
                if (tabs.getOrNull(active) === tab) { showAddress(tab); refreshBookmarkState() }
            }

            private fun showError(view: WebView, url: String): Boolean {
                val (u, js) = tab.failed ?: return false
                if (u != url) return false
                view.evaluateJavascript(js) { if (it == "1") view.alpha = 1f }
                return true
            }

            override fun onPageCommitVisible(view: WebView, url: String) {
                view.settings.cacheMode = WebSettings.LOAD_DEFAULT
                DesktopSite.fitted(view)
                if (tabs.getOrNull(active) === tab) refresher.done() // it can be read; the progress line shows the rest
                if (showError(view, url)) { if (tabs.getOrNull(active) === tab) hideHome(); return }
                injectCosmetics(view, url); injectExtensions(view, url)
                if (url.startsWith("http")) { if (!tab.early) view.evaluateJavascript(TAP_JS, null); paper(view, url) }
                if (tabs.getOrNull(active) === tab && !url.startsWith(HOME)) hideHome()
            }

            override fun onPageFinished(view: WebView, url: String) {
                // WebView also calls this with the address of a load that was given up, while the old page stays.
                if (WebRules.isWeb(url) && view.copyBackForwardList().currentItem?.url?.let { WebRules.isWeb(it) && !WebRules.sameOrigin(it, url) } == true && tab.failed == null) {
                    tab.loading = false
                    if (tabs.getOrNull(active) === tab) { showAddress(tab); strip?.refresh() }
                    return
                }
                val error = tab.failed?.second
                val failed = showError(view, url)
                // After "Try again" this can come while Ferrow's first error page is still there: write into the new one too.
                if (failed && error != null) tab.loads.let { n -> for (ms in longArrayOf(120, 500))
                    view.postDelayed({ if (tab.view === view && tab.broken && tab.loads == n) view.evaluateJavascript(error) { if (it == "1") view.alpha = 1f } }, ms) }
                tab.failed = null
                tab.broken = failed
                if (!failed) { injectCosmetics(view, url); injectExtensions(view, url) }
                if (!failed && url.startsWith("http")) { pwUi.inject(view, url); if (!tab.early) view.evaluateJavascript(TAP_JS, null) }
                if (!failed && url.startsWith("http") && p.videoPlayer && !tab.pagePlaysVideo && tab.playerUrl != url)
                    view.evaluateJavascript(MEDIA_DOC_JS) { r -> if ((r == "2" || (r == "1" && !tab.early)) && tab.view === view && !waitUntilShown(tab, view, media = true) && tabs.getOrNull(active) === tab) { tab.playerUrl = url; openPlayer(tab, JSONObject().put("src", url).put("title", Uri.parse(url).lastPathSegment ?: ""), fromDoc = true) } }
                tab.loading = false
                tab.httpRetry = ""
                if (WebRules.isHttps(url)) tab.httpFrom = ""
                ExtRuntime.tabUpdated(tab, false)
                if (tabs.getOrNull(active) === tab) { showAddress(tab); strip?.refresh() }
                tabsChanged()
                val title = view.title ?: ""
                if (!failed && url.startsWith("http") && !trust.detour(url)) remember(url, title)
            }

            /** The page changed its address without loading (history.pushState, #fragment): no other callback tells. */
            override fun doUpdateVisitedHistory(view: WebView, url: String, isReload: Boolean) {
                if (tab.view !== view || isReload || url == tab.url || !WebRules.sameOrigin(url, tab.url)) return
                tab.url = url
                pageUrl[view] = url
                ExtRuntime.tabUpdated(tab, tab.loading)
                if (tabs.getOrNull(active) === tab) { showAddress(tab); refreshBookmarkState() }
                tabsChanged()
                // Later: the page sets its new title after the address, and maps change theirs many times in a row.
                val loads = tab.loads
                if (!autoMode && !incognito) main.postDelayed({ if (tab.url == url && tab.loads == loads) remember(url, tab.title) }, 1500)
            }

            override fun onReceivedError(view: WebView, req: WebResourceRequest, error: android.webkit.WebResourceError) {
                if (!req.isForMainFrame) return
                pwUi.loadFailed(view)
                val url = req.url.toString()
                tab.failed = null
                val phone = tab.desktopTry?.takeIf { it.first == url }?.second
                tab.desktopTry = null
                if (phone != null) { view.loadUrl(phone); return }
                if (trust.loadFailed(tab, view, url, error.errorCode)) return
                tab.failed = url to ErrorPage.script(url, error.description?.toString() ?: "", pal)
                // WebView's own error page must not flash up before ours is written into it.
                view.alpha = 0f
                view.postDelayed({ if (view.alpha == 0f) view.alpha = 1f }, 1200)
            }

            override fun onReceivedHttpError(view: WebView, req: WebResourceRequest, response: WebResourceResponse) {
                if (req.isForMainFrame) pwUi.loadFailed(view)
            }

            override fun onReceivedSslError(view: WebView, handler: android.webkit.SslErrorHandler, error: android.net.http.SslError) =
                trust.certificate(tab, view, handler, error, onScreen(tab)) { leaveBadPage(tab, view, error.url) }

            override fun onReceivedHttpAuthRequest(view: WebView, handler: android.webkit.HttpAuthHandler, host: String, realm: String?) =
                trust.signIn(tab, view, handler, host, onScreen(tab))

            override fun shouldOverrideUrlLoading(view: WebView, req: WebResourceRequest): Boolean {
                val u = req.url
                val scheme = u.scheme ?: return false
                trust.warningLink(u.toString())?.let { if (req.isForMainFrame && req.hasGesture()) warningAction(tab, view, it); return true }
                // The start page's search box posts to Google; send it to the chosen engine instead.
                if (pageUrl[view]?.startsWith(HOME) == true && u.host == "www.google.com" && u.path == "/search" && (p.customEngine || p.engine != Engine.GOOGLE)) {
                    view.loadUrl(p.searchUrl(u.getQueryParameter("q") ?: ""))
                    return true
                }
                if (req.isForMainFrame && !incognito && tab.popupFrom == null && IncognitoSites.has(this@MainActivity, u.toString())) {
                    openIncognito(u.toString())
                    return true
                }
                if (req.isForMainFrame && (scheme == "http" || scheme == "https") && adblock && Filters.ready &&
                    blockingOn(view.url ?: "") && Native.check(u.toString(), view.url ?: "", "text/html", true) != 0) {
                    refused(tab, view, u.toString(), req.isRedirect, "Blocked an ad site")
                    return true
                }
                if (req.isForMainFrame && (scheme == "http" || scheme == "https")) {
                    // The first address of a new window is checked in shouldInterceptRequest.
                    if ((tab.popupFrom == null || req.isRedirect) && tapAdRedirect(tab, view, u.toString(), req.isRedirect)) {
                        refused(tab, view, u.toString(), req.isRedirect, "Blocked a redirect to an ad site")
                        return true
                    }
                    if (!req.isRedirect || sameSite(tab.tapHref, u.toString())) tab.chained = tab.tapHref.isNotEmpty() && sinceTap(tab) < PopupRules.TAP_MS && sameSite(tab.tapHref, u.toString())
                }
                // Ad scripts send a tap anywhere on the page to the Play Store or another app.
                if (scheme != "http" && scheme != "https" && p.blockTapAds && adblock && (tab.popupSuspicious || recentNonLinkTap(tab))) {
                    snackText("Blocked an app link from the page")
                    main.post { dropEmpty(tab) }
                    return true
                }
                // User script links (Greasy Fork "Install") open the extension installer: only after a tap, only over https.
                if (req.isForMainFrame && scheme == "https" && req.hasGesture() && (u.path ?: "").endsWith(".user.js")) {
                    installExtension(u.toString())
                    return true
                }
                if (req.isForMainFrame && (scheme == "http" || scheme == "https")) {
                    if (req.isRedirect) { if (trust.redirected(tab, view, u.toString())) return true } else tab.mainUrl = u.toString()
                    val page = (if (tab.desktop) DesktopSite.youtubePage(u.toString()) else null) ?: u.toString()
                    if (DesktopSite.lies(view, tab.desktop, page)) {
                        // Not in here: a new user agent while the engine asks about the first load of a new window crashes it.
                        // Not view.post: that waits until the window is shown, and it is shown for its first address.
                        main.post {
                            if (tab.view !== view) return@post
                            DesktopSite.follow(view, tab.desktop, page)
                            view.loadUrl(DesktopSite.storeStart(page) ?: page)
                        }
                        return true
                    }
                    if (page != u.toString()) { view.loadUrl(page); return true }
                }
                if (scheme in setOf("http", "https", "file", "about", "data", "javascript")) return false
                // intent:, market:, tel:, mailto: ... go to other apps.
                val tapped = req.hasGesture() || (req.isForMainFrame && (view as? PageView)?.touched == true)
                // A pop-up made only for an app link (target=_blank) belongs to the tab that opened it, and goes again.
                val from = tab.popupFrom ?: tab.opener.takeIf { tab.loads == 0 }?.let { id -> tabs.firstOrNull { it.id == id } }
                if (onScreen(from ?: tab) || onScreen(tab)) appLinks.follow(u, (from?.view ?: view).url, tapped || from != null, when {
                    from != null -> ({ to -> newTab(to, next = true) })
                    // By the page, not loadUrl: then the address stays the old page's until the new one is there.
                    req.isForMainFrame -> ({ to -> view.evaluateJavascript("location.href=${JSONObject.quote(to)}", null) })
                    else -> null
                }) else if (from == null && req.isForMainFrame) waitUntilShown(tab, view)
                if (from != null) main.post { dropEmpty(tab) }
                return true
            }

            override fun onRenderProcessGone(view: WebView, detail: android.webkit.RenderProcessGoneDetail): Boolean {
                onRendererGone(tab, view)
                return true
            }

            override fun shouldInterceptRequest(view: WebView, req: WebResourceRequest): WebResourceResponse? {
                val url = req.url.toString()
                if (!url.startsWith("http")) return null
                ExtRuntime.intercept(view, req, null, pageUrl[view])?.let { return it }
                val isMain = req.isForMainFrame
                if (isMain) { tab.media.clear(); tab.pagePlaysVideo = false; tab.popupsBlocked.set(0); tab.popupUrls.clear() }
                // A pop-up waits here for its first address: tap-to-ad pop-ups never load.
                if (isMain && tab.popupFrom != null) {
                    val from = tab.popupFrom!!
                    val bad = popupIsAd(tab, from, url)
                    if (!bad) tab.chained = tab.tapHref.isNotEmpty() && sameSite(tab.tapHref, url) // WebView reports only the redirects after it
                    if (bad) { from.popupUrls.remove(url); from.popupUrls.addFirst(url); while (from.popupUrls.size > 5) from.popupUrls.pollLast() }
                    main.post { settlePopup(tab, !bad) }
                    if (bad) return WebResourceResponse("text/plain", "utf-8", ByteArrayInputStream(ByteArray(0)))
                }
                // A site the user wants only in incognito: this window never asks for it.
                if (isMain && !incognito && IncognitoSites.has(this@MainActivity, url)) {
                    main.post { toIncognito(tab, view, url) }
                    return WebResourceResponse("text/plain", "utf-8", 204, "No Content", emptyMap(), ByteArrayInputStream(ByteArray(0)))
                }
                if (isMain) trust.intercept(tab, req)?.let { return it }
                if (ExtDnr.blocks(this@MainActivity, url, if (isMain) null else pageUrl[view], req.requestHeaders["Accept"] ?: "", isMain))
                    return WebResourceResponse("text/plain", "utf-8", ByteArrayInputStream(ByteArray(0)))
                if (!adblock || !Filters.ready) { sniffMedia(tab, req); return null }
                val start = System.nanoTime()
                if (isMain) pageUrl[view] = url
                val source = pageUrl[view] ?: url
                if (!blockingOn(source)) { sniffMedia(tab, req); return null }
                val kind = Native.check(url, source, req.requestHeaders["Accept"] ?: "", isMain)
                val n = sampleCount.getAndIncrement()
                samples[(n and 0xFFFF).toInt()] = System.nanoTime() - start
                if (kind == 0) { sniffMedia(tab, req); return null }
                // ${'$'}redirect rules: a no-op stand-in (IMA/VAST/ad script) instead of an error, so players skip the ad.
                val stand = redirectBody(url, source, req.requestHeaders["Accept"] ?: "", isMain)
                blockedTotal.incrementAndGet()
                tab.blocked.incrementAndGet()
                if (kind < tab.blockedKinds.length()) tab.blockedKinds.incrementAndGet(kind)
                val h = (req.url.host ?: "").removePrefix("www.")
                tab.blockedHosts.getOrPut(h) { java.util.concurrent.atomic.AtomicInteger() }.incrementAndGet()
                Stats.record(kind, h)
                if (isMain) main.post { blockedPage(tab, view, url, h) }
                return stand ?: WebResourceResponse("text/plain", "utf-8", ByteArrayInputStream(ByteArray(0)))
            }
        }
        webChromeClient = object : WebChromeClient() {
            override fun onJsAlert(v: WebView, url: String?, text: String?, r: android.webkit.JsResult) =
                jsDialogs.ask(JsDialogs.Kind.ALERT, tab, url, text, null, r, onScreen(tab))
            override fun onJsConfirm(v: WebView, url: String?, text: String?, r: android.webkit.JsResult) =
                jsDialogs.ask(JsDialogs.Kind.CONFIRM, tab, url, text, null, r, onScreen(tab))
            override fun onJsPrompt(v: WebView, url: String?, text: String?, preset: String?, r: android.webkit.JsPromptResult) =
                jsDialogs.ask(JsDialogs.Kind.PROMPT, tab, url, text, preset, r, onScreen(tab))
            override fun onJsBeforeUnload(v: WebView, url: String?, text: String?, r: android.webkit.JsResult) =
                jsDialogs.ask(JsDialogs.Kind.LEAVE, tab, url, text, null, r, onScreen(tab))
            override fun onProgressChanged(view: WebView, pr: Int) {
                tab.progress = pr
                if (tabs.getOrNull(active) !== tab) return
                showProgress(tab, animate = true)
                if (pr == 100) refresher.done()
                if (pr == 100 || pr % 25 == 0) showAddress(tab)
            }

            override fun onReceivedTitle(view: WebView, title: String?) {
                tab.title = title ?: ""
                strip?.refresh()
            }

            override fun onReceivedIcon(view: WebView, icon: Bitmap?) {
                if (icon == null) return
                tab.icon = Bitmap.createScaledBitmap(icon, 48, 48, true)
                tab.iconDirty = true
                strip?.refresh()
            }

            override fun onCreateWindow(view: WebView, dialog: Boolean, userGesture: Boolean, msg: Message): Boolean {
                if (!userGesture) return false // no pop-ups without a tap
                val t = Tab("about:blank").apply { opener = tab.id; desktop = tab.desktop }
                val v = makeWebView(t)
                t.view = v
                if (p.blockTapAds && adblock && Filters.ready) {
                    // Not shown until its first address is known (shouldInterceptRequest): ad pop-ups are dropped unseen.
                    t.popupFrom = tab
                    t.popupSuspicious = recentNonLinkTap(tab)
                    // Copied: the page may be tapped again before the address is known. A tap the page script did not see
                    // (a frame written by a script) tells nothing, so it opens no other site.
                    val seen = !tab.early || sinceTap(tab) < PopupRules.TAP_MS
                    t.tapHit = if (seen) tab.tapHit else PopupRules.EMPTY
                    t.tapHref = if (seen) tab.tapHref else ""
                    t.tapOnLink = t.tapHit == PopupRules.CONTROL
                    t.tapAt = tab.tapAt
                    if (tab.early) t.bornOn = tab.url
                    tab.waiting++
                    main.postDelayed({ settleBlank(t, 0) }, 2500) // about:blank pop-ups a script writes into
                } else {
                    val at = if (active in tabs.indices) active + 1 else tabs.size
                    tabs.add(at, t)
                    switchTo(at)
                }
                (msg.obj as WebView.WebViewTransport).webView = v
                msg.sendToTarget()
                return true
            }

            override fun onCloseWindow(window: WebView) {
                pwUi.closed(window)
                val i = tabs.indexOfFirst { it.view === window }
                if (i >= 0 && !tabs[i].locked) closeTab(i)
            }

            override fun onShowFileChooser(view: WebView, cb: ValueCallback<Array<Uri>>, params: FileChooserParams): Boolean {
                if (!onScreen(tab)) return false
                return filePicker.open(cb, params)
            }

            override fun onShowCustomView(v: View, callback: CustomViewCallback) {
                if (BuildConfig.DEBUG) Log.d("FerrowFs", "show ${v.javaClass.simpleName} ${tab.url}")
                // At once: Chromium sets document.fullscreenElement only after this view is on screen.
                videoTab = tab
                val ours = android.os.SystemClock.uptimeMillis() - fullAsked < 3000
                fullAsked = 0L
                if (!ours) { fullW = 0; fullH = 0 }
                video.showPage(v, callback, Prefs.host(tab.url), hint = !ours)
                // The small window does not turn the screen: Android refuses it while the screen is turning.
                if (pipWanted()) startPip(v, 0) else if (ours && fullW > 0) video.orient(fullW, fullH) else fitScreen(v, 0)
                val wv = tab.view
                if (!tab.early && p.videoPlayer && !tab.pagePlaysVideo && wv != null && video.player == null) pickVideo(wv, v, 0)
            }

            /** Which video went full screen (asked until the page reports it): a top-document video goes to the player. */
            private fun pickVideo(wv: WebView, v: View, n: Int) {
                if (video.page !== v || video.player != null) return
                wv.evaluateJavascript(PICK_VIDEO_JS) { res ->
                    if (BuildConfig.DEBUG) Log.d("FerrowFs", "pick $n $res")
                    if (video.page !== v || video.player != null) return@evaluateJavascript
                    if ((res == null || res == "null") && n < 15) {
                        main.postDelayed({ pickVideo(wv, v, n + 1) }, 100)
                        return@evaluateJavascript
                    }
                    // The page stays in its own full screen under the player: if the player cannot play the
                    // video, the page plays it there; when the player closes, the page leaves full screen.
                    playerConfig(tab, res)?.let { openPlayer(tab, it) }
                }
            }

            /** Turns the screen to the full-screen video's shape; asked until the video knows its size. */
            private fun fitScreen(v: View, n: Int) {
                if (video.page !== v || video.player != null || fullW > 0) return // the page script told the size
                tab.view?.evaluateJavascript(VIDEO_SIZE_JS) { r ->
                    if (video.page !== v || video.player != null || fullW > 0) return@evaluateJavascript
                    val wh = r?.trim('"')?.split('x')?.mapNotNull { it.toIntOrNull() }
                    when {
                        wh != null && wh.size == 2 && wh[0] > 0 && wh[1] > 0 -> video.orient(wh[0], wh[1])
                        n < 12 -> main.postDelayed({ fitScreen(v, n + 1) }, 150)
                        else -> video.orientWide()
                    }
                }
            }

            /** Camera, microphone and protected media (Widevine; Vimeo and other players fail without it), asked per site: SitePerms.kt. */
            override fun onPermissionRequest(request: android.webkit.PermissionRequest) =
                PageView.realOrigin(tab.view) { sitePerms.request(request, it, onScreen(tab)) { (tab.view as? PageView)?.streamAllowed() } }

            /** No grey play button of WebView's own in place of a video without a poster. */
            override fun getDefaultVideoPoster(): Bitmap = Bitmap.createBitmap(1, 1, Bitmap.Config.ARGB_8888)

            override fun onPermissionRequestCanceled(request: android.webkit.PermissionRequest) = sitePerms.cancelled(request)

            override fun onGeolocationPermissionsShowPrompt(origin: String, callback: android.webkit.GeolocationPermissions.Callback) =
                PageView.realOrigin(tab.view) { sitePerms.location(origin, callback, it, onScreen(tab)) }

            override fun onGeolocationPermissionsHidePrompt() = sitePerms.locationCancelled()

            override fun onHideCustomView() {
                if (BuildConfig.DEBUG) Log.d("FerrowFs", "hide")
                video.hidePage(false)
            }
        }
    }

    /** The `${'$'}redirect` resource for a blocked request as a response, or null. Network thread. */
    private fun redirectBody(url: String, source: String, accept: String, isMain: Boolean): WebResourceResponse? {
        val d = Native.redirect(url, source, accept, isMain)
        if (!d.startsWith("data:")) return null
        val comma = d.indexOf(',')
        if (comma < 0) return null
        val mime = d.substring(5, comma).substringBefore(';')
        val bytes = try { android.util.Base64.decode(d.substring(comma + 1), android.util.Base64.DEFAULT) } catch (e: Exception) { return null }
        return WebResourceResponse(mime, "utf-8", 200, "OK", mapOf("Access-Control-Allow-Origin" to "*"), ByteArrayInputStream(bytes))
    }

    // ---------------------------------------------------------------- video player, tap-to-ad guard

    /** Remembers video files and HLS playlists the page loads (not blocked ones), newest first. */
    private fun sniffMedia(tab: Tab, req: WebResourceRequest) {
        if (req.isForMainFrame) return
        val path = (req.url.path ?: "").lowercase()
        val hls = path.endsWith(".m3u8")
        if (!hls) {
            if (!VIDEO_EXT.containsMatchIn(path)) return
            // A <video> element's first request; MSE segment fetches (DASH pieces) never ask for "bytes=0-" alone.
            val range = req.requestHeaders.entries.firstOrNull { it.key.equals("Range", true) }?.value
            if (range != "bytes=0-") return
        }
        val u = req.url.toString()
        tab.media.remove(u)
        tab.media.addFirst(u)
        while (tab.media.size > 16) tab.media.pollLast()
    }

    /** Player settings from PICK_VIDEO_JS's answer, or null when the page should keep its own full screen. */
    private fun playerConfig(tab: Tab, res: String?): JSONObject? {
        val o = try { JSONObject(res ?: "") } catch (e: Exception) { return null }
        val kind = o.optString("kind")
        // A player inside a frame keeps the page's full screen: Ferrow cannot hand the position back into
        // another site's frame, so the video would start over after the player.
        if (kind != "video") return null
        val src = o.optString("src")
        val cfg = JSONObject().put("t", o.optDouble("t", 0.0)).put("title", o.optString("title").ifEmpty { tab.title })
        if (kind == "video" && src.startsWith("http")) {
            cfg.put("src", src)
            o.optJSONArray("tracks")?.let { cfg.put("tracks", it) }
            o.optJSONArray("sources")?.let { cfg.put("sources", it) }
            return cfg
        }
        // blob: (MSE): the playlists the page loaded.
        val list = tab.media.toList().filter { (Uri.parse(it).path ?: "").lowercase().endsWith(".m3u8") }
        if (list.isEmpty()) return null
        o.optJSONArray("tracks")?.let { cfg.put("tracks", it) }
        return cfg.put("candidates", JSONArray(list))
    }

    /** Opens a PDF in Ferrow's viewer (instead of downloading it); its links open in new tabs here. */
    private fun openPdf(url: String, ua: String?, disposition: String?, referer: String?) {
        PdfActivity.openUrl = { u -> main.post { newTab(u, next = true) } }
        try {
            startActivity(Intent(this, if (incognito) IncognitoPdfActivity::class.java else Profile.cls(PdfActivity::class.java))
                .setData(Uri.parse(url)).putExtra("ua", ua ?: "").putExtra("disposition", disposition).putExtra("referer", referer ?: ""))
        } catch (e: Exception) {}
    }

    /**
     * Shows a video in Ferrow's player, as an overlay on this window over the page (no activity switch); the
     * page's own video is paused and gets the position back afterwards. PiP hands it to PlayerActivity.
     */
    private fun openPlayer(tab: Tab, cfg: JSONObject, fromDoc: Boolean = false) {
        val v = tab.view
        cfg.put("page", tab.url).put("ua", v?.settings?.userAgentString ?: "")
        v?.evaluateJavascript(PAUSE_MEDIA_JS, null)
        videoTab = tab
        video.showPlayer(PlayerView(this, cfg, object : PlayerView.Host {
            override fun playerClosed(t: Double, playing: Boolean) { video.hidePlayer(); afterPlayer(tab, fromDoc, t, playing, false) }
            override fun playerFallback(t: Double) { video.hidePlayer(); afterPlayer(tab, fromDoc, t, true, true) }
            override fun playerPip(t: Double, playing: Boolean) {
                video.hidePlayer()
                if (video.page != null) video.hidePage(true)
                openPlayerActivity(tab, JSONObject(cfg.toString()).put("t", t).put("pip", true), fromDoc)
            }
            override fun playerPlaying(on: Boolean) = video.keepOn(on)
            override fun playerSize(w: Int, h: Int) = video.orient(w, h)
        }))
    }

    /** The player is in picture in picture (PlayerActivity); its result comes back like the overlay's. */
    private fun openPlayerActivity(tab: Tab, cfg: JSONObject, fromDoc: Boolean) {
        PlayerActivity.fallbackUrl = null
        PlayerActivity.onClosed = { t ->
            main.post {
                val fell = PlayerActivity.fallbackUrl != null
                PlayerActivity.fallbackUrl = null
                afterPlayer(tab, fromDoc, t, PlayerActivity.lastPlaying || fell, fell)
            }
        }
        try {
            startActivity(Intent(this, if (incognito) IncognitoPlayerActivity::class.java else Profile.cls(PlayerActivity::class.java))
                .putExtra(PlayerActivity.EXTRA_CFG, cfg.toString()))
        } catch (e: Exception) { PlayerActivity.onClosed = null }
    }

    /** After the player: the page's video goes on from the player's position [t]; [fallback] = it could not play it. */
    private fun afterPlayer(tab: Tab, fromDoc: Boolean, t: Double, playing: Boolean, fallback: Boolean) {
        val w = tab.view ?: return
        if (fallback) {
            // The player could not play it: the page plays it in its own full screen (still open).
            tab.pagePlaysVideo = true
            snackText("Playing on the page")
            seekPage(w, t, true)
            return
        }
        // The bare video page is no use after the player: back to the page before it, or close a fresh tab.
        if (fromDoc) {
            video.hidePage(true)
            val i = tabs.indexOf(tab)
            if (w.canGoBack()) w.goBack() else if (i >= 0 && !tab.locked && tabs.size > 1) closeTab(i)
            return
        }
        video.hidePage(true)
        seekPage(w, t, playing)
    }

    /**
     * Puts the handed-over video at [t] and asks it to play on when [play]. Pages whose WebView needs a tap for
     * play() (the default) refuse that: the video then waits, paused at the player's position.
     */
    private fun seekPage(w: WebView, t: Double, play: Boolean) =
        w.evaluateJavascript(SEEK_PAGE_VIDEO_JS.format(Locale.ROOT, t, play.toString()), null)

    /** A tap a moment ago that did not hit a link, button or field. */
    private fun recentNonLinkTap(tab: Tab) = !tab.tapOnLink && sinceTap(tab) < (if (tab.early) PopupRules.TAP_MS else 1500L)
    private fun sinceTap(tab: Tab) = android.os.SystemClock.uptimeMillis() - tab.tapAt
    /** Buttons may not open other sites either (always in incognito). */
    private val strictPopups get() = incognito || p.strictPopups

    private fun sameSite(a: String?, b: String?): Boolean {
        return WebRules.sameSite(WebRules.parse(a)?.host ?: return false, WebRules.parse(b)?.host ?: return false, Native::registrableDomain)
    }

    /** Pop-up [url] opened from [from]: an ad host, or another site opened by a tap that missed every link. Network thread. */
    private fun popupIsAd(t: Tab, from: Tab, url: String): Boolean {
        val src = from.url
        if (sameSite(src, url)) return false
        if (adPage(url, src)) return true
        if (t.popupSuspicious) return true
        return from.early && !PopupRules.allowed(url, t.tapHit, t.tapHref, strictPopups, ::sameSite)
    }

    /** Main-frame navigation to an ad host that was not a tap on a link (scripted or "tap anywhere" redirect). */
    private fun tapAdRedirect(tab: Tab, view: WebView, url: String, redirect: Boolean): Boolean {
        if (!p.blockTapAds || !adblock || !Filters.ready) return false
        val born = tab.bornOn
        // In a new window `view.url` is already the address that is still loading.
        val from = born ?: view.url?.takeIf { it.startsWith("http") } ?: return false
        if (sameSite(from, url)) return false
        val chained = redirect && tab.chained
        // A link to another site, tapped by the user, goes where it leads.
        if (tab.tapHref.isNotEmpty() && !sameSite(tab.tapHref, from) && (chained || sameSite(tab.tapHref, url)) && sinceTap(tab) < PopupRules.TAP_MS) return false
        if (adPage(url, from)) return true
        if (!tab.early || tab.follow.isNotEmpty()) return false
        // A window that opened with an address of the own site (or none) and now leaves: the rules of a new window.
        if (born != null && tab.tapHref.isEmpty()) return !PopupRules.allowed(url, tab.tapHit, "", strictPopups, ::sameSite)
        if (born == null && sinceTap(tab) >= PopupRules.TAP_MS) return false
        val opened = android.os.SystemClock.uptimeMillis() - tab.popupAt < 4000
        return PopupRules.move(url, from, tab.tapHit, tab.tapHref, chained, opened, strictPopups, ::sameSite) == PopupRules.Move.BLOCK
    }

    /** An address the filter lists know as an ad: as a page in a frame, or as a pop-up (`${'$'}popup` rules). */
    private fun adPage(url: String, from: String) =
        Filters.ready && (Native.check(url, from, "text/html", false) != 0 || Native.check(url, from, "popup", false) != 0)

    /**
     * The page tried to turn [tab] into the ad [url]. An ad that took the place of the tapped link costs the user no
     * second tap: the link opens now. A window that never showed anything goes.
     */
    private fun refused(tab: Tab, view: WebView, url: String, redirect: Boolean, message: String) {
        val list = (tab.popupFrom ?: tab).popupUrls
        list.remove(url); list.addFirst(url); while (list.size > 5) list.pollLast()
        if (tab.popupFrom != null) { main.post { settlePopup(tab, false) }; return }
        tab.popupsBlocked.incrementAndGet()
        if (openTapped(tab, view, redirect)) return
        snackText(message)
        if (tab.bornOn != null) main.post { dropEmpty(tab) }
    }

    /** Opens the link of the last tap when an ad was refused in its place. False = there is nothing to open. */
    private fun openTapped(tab: Tab, view: WebView, redirect: Boolean): Boolean {
        val href = tab.tapHref
        val at = tab.tapAt
        fun bare(u: String?) = u?.substringBefore('#') ?: ""
        if (href.isEmpty() || tab.tapHit != PopupRules.CONTROL || tab.follow.isNotEmpty() || bare(view.url) == bare(href) ||
            (tab.bornOn == null && sinceTap(tab) >= PopupRules.TAP_MS)) return false
        fun go(n: Int) {
            if (tab.view !== view || tab.tapAt != at || tab.tapServed || tab.follow.isNotEmpty() || bare(view.url) == bare(href)) return
            if (tab.waiting > 0 && n < 12) { main.postDelayed({ go(n + 1) }, 250); return } // maybe the link is in that window
            if (!redirect && bare(tab.mainUrl) == bare(href)) return // it is loading already
            tab.follow = href
            // By the page, so the site gets its referrer. An empty window has none to give.
            if (WebRules.isWeb(view.url ?: "")) view.evaluateJavascript("location.href=${JSONObject.quote(href)}", null) else view.loadUrl(href)
        }
        main.postDelayed({ go(0) }, 250)
        return true
    }

    /** Closes a pop-up that never loaded a page (it was opened for an app link). */
    private fun dropEmpty(t: Tab) {
        if (t.loads > 0) return
        t.popupFrom?.let { from ->
            from.waiting--
            t.popupFrom = null
            t.view?.let { pageUrl.remove(it); it.destroy() }
            t.view = null
            return
        }
        val i = tabs.indexOf(t)
        if (i >= 0 && t.opener != 0L && tabs.size > 1) closeTab(i)
    }

    /** A window without an address: shown once a script wrote something into it; an empty one waits for its address unseen. */
    private fun settleBlank(t: Tab, n: Int) {
        val v = t.view
        if (t.popupFrom == null || v == null) return
        if (n >= 8) { settlePopup(t, true); return }
        v.evaluateJavascript("!!(document.body&&document.body.childNodes.length)") { r ->
            if (r == "true") settlePopup(t, true) else main.postDelayed({ settleBlank(t, n + 1) }, 1000)
        }
    }

    /** Shows a waiting pop-up as a tab, or drops it. Runs once per pop-up. */
    private fun settlePopup(t: Tab, show: Boolean) {
        val from = t.popupFrom ?: return
        t.popupFrom = null
        from.waiting--
        if (show && t.tapHref.isNotEmpty()) from.tapServed = true
        from.popupAt = android.os.SystemClock.uptimeMillis()
        if (!show) {
            from.popupsBlocked.incrementAndGet()
            t.view?.let { pageUrl.remove(it); it.destroy() }
            t.view = null
            snackText("Pop-up ad blocked")
            return
        }
        val i = tabs.indexOf(from)
        val at = if (i >= 0) i + 1 else tabs.size
        val stay = tabs.getOrNull(active) !== from // the user went on to another tab while the pop-up was checked
        tabs.add(at, t)
        if (!stay) { switchTo(at); return }
        if (at <= active) active++
        refreshChrome()
    }

    @Deprecated("Simple activity results")
    override fun onActivityResult(requestCode: Int, resultCode: Int, data: Intent?) {
        @Suppress("DEPRECATION") super.onActivityResult(requestCode, resultCode, data)
        if (ScreenLock.result(requestCode, resultCode)) return
        if (resultCode == IncognitoGuard.RESULT_LEFT) { guard?.leftFromOwnScreen(); return }
        if (DefaultBrowser.onResult(this, requestCode)) return
        when (requestCode) {
            REQ_FILE -> filePicker.result(resultCode == RESULT_OK, data)
            REQ_HOME_PICTURE -> data?.data?.takeIf { resultCode == RESULT_OK }?.let { uri -> main.post { home?.pictureChosen(uri) } }
            REQ_LIBRARY, REQ_SETTINGS -> {
                val url = data?.getStringExtra("url") ?: return
                if (resultCode != RESULT_OK) return
                if (requestCode == REQ_SETTINGS || data.getBooleanExtra("newTab", false)) main.post { newTab(url, next = false) }
                else main.post { load(url) }
            }
        }
    }

    // ---------------------------------------------------------------- test mode

    private fun runAuto(urls: List<String>, dwellMs: Long) {
        fun step(i: Int) {
            if (i >= urls.size) {
                main.postDelayed({ report("FERROW_DONE") }, dwellMs)
                return
            }
            newTab(urls[i], next = false)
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
        fun pct(q: Double) = if (n == 0) 0 else sorted[((n - 1) * q).toInt()] / 1000
        Log.i(TAG, "$tag tabs=${tabs.size} live=${tabs.count { it.view != null }} maxLive=$maxLive " +
            "requests=${sampleCount.get()} blocked=${blockedTotal.get()} " +
            "us_p50=${pct(0.5)} us_p95=${pct(0.95)} us_p99=${pct(0.99)} us_max=${pct(1.0)}")
    }

    override fun onWindowFocusChanged(hasFocus: Boolean) {
        super.onWindowFocusChanged(hasFocus)
        video.onFocus(hasFocus)
    }

    override fun onDestroy() {
        if (handedOver) { super.onDestroy(); return }
        guard?.release()
        Sync.removeListener(syncItems)
        video.hidePlayer()
        dying.forEach { it.destroy() }
        dying.clear()
        tabs.forEach { it.view?.destroy() }
        if (::switcher.isInitialized) Glass.clear(switcher.backdrop)
        suggest?.dismiss()
        super.onDestroy()
        if (incognito && isFinishing && !gaveTabs) Incognito.wipe(this)
    }

    // ---------------------------------------------------------------- incognito, extensions, panel

    override fun openIncognito(url: String?) {
        if (!Incognito.supported) { toast("Incognito needs Android 9 or newer"); return }
        if (incognito) { newTab(url ?: homePage(), next = false); return }
        // Same task as the normal window (one Ferrow in recents, like Chrome); the incognito process keeps its tabs.
        val i = Intent(this, IncognitoActivity::class.java).addFlags(Intent.FLAG_ACTIVITY_REORDER_TO_FRONT).putExtra("newTab", true)
        // From another profile: incognito always lives in the default profile's task (one incognito window per app).
        if (!Profile.isDefault) i.addFlags(Intent.FLAG_ACTIVITY_NEW_TASK)
        if (url != null) i.putExtra("url", url)
        startActivity(i)
    }

    /** Tab manager chip: the other window (normal <-> incognito) to the front, tabs kept on both sides. */
    private fun switchProfile() {
        switcher.hide()
        val other = if (incognito) MainActivity::class.java else IncognitoActivity::class.java
        val i = Intent(this, other).addFlags(Intent.FLAG_ACTIVITY_REORDER_TO_FRONT)
        // From another profile: incognito lives in the default profile's task (see openIncognito).
        if (!Profile.isDefault) i.addFlags(Intent.FLAG_ACTIVITY_NEW_TASK)
        startActivity(i)
    }

    /** Closes every incognito tab; [IncognitoActivity] then deletes its cookies and data and ends its process. */
    private fun closeIncognito() {
        dying.toList().forEach { dropPage(it) }
        tabs.forEach { t -> t.view?.let { pageUrl.remove(it); it.destroy() }; t.view = null; t.thumb = null }
        tabs.clear()
        closed.clear()
        if (Build.VERSION.SDK_INT >= 28) try {
            val cm = getSystemService(CLIPBOARD_SERVICE) as ClipboardManager
            if (cm.primaryClipDescription?.label == PRIVATE_CLIP) cm.clearPrimaryClip()
        } catch (e: Exception) {}
        // In a task of its own there is no normal window below.
        if (isTaskRoot && !inBackground && !pipOn) startActivity(Intent(this, MainActivity::class.java).addFlags(Intent.FLAG_ACTIVITY_NEW_TASK))
        finish() // the normal window below comes back; onDestroy wipes the incognito data
    }

    override fun openExtensions() {
        @Suppress("DEPRECATION") startActivityForResult(Intent(this, Profile.cls(ExtensionsActivity::class.java)), REQ_SETTINGS)
    }

    /** Downloads a user script or extension from [url] and asks before installing it. */
    private fun installExtension(url: String) = ExtInstall.fromUrl(ui, url) { tabs.getOrNull(active)?.view?.reload() }

    /** Menu "Extensions": popups of Chrome extensions when there are any, else the extensions screen. */
    private fun extensionsMenu(near: View? = null) {
        if (Extensions.list.any { it.type == "chrome" }) ExtPages.actions(tabs.getOrNull(active)?.url ?: "", incognito, near) else openExtensions()
    }

    // Chrome extension runtime (ExtRuntime.Host).
    override val extTabs: List<Tab> get() = tabs
    override val extActive: Tab? get() = tabs.getOrNull(active)
    override val extIncognito: Boolean get() = incognito
    override val extUi: Ui get() = ui
    override fun extOpenTab(url: String, active: Boolean): Tab = newTab(url, background = !active)
    override fun extShowTab(tab: Tab) { tabs.indexOf(tab).takeIf { it >= 0 }?.let { switchTo(it) } }
    override fun extCloseTab(tab: Tab) { tabs.indexOf(tab).takeIf { it >= 0 }?.let { closeTab(it) } }
    override fun extNotice(text: String) = snackText(text)
    override fun extManage() = openExtensions()

    private fun showPanel(section: Int = -1) {
        hideKeyboard()
        Panel(ui, this).show(section)
    }

    // PanelHost
    override val currentUrl: String get() = tabs.getOrNull(active)?.url ?: ""
    override val currentTitle: String get() = tabs.getOrNull(active)?.title ?: ""
    override fun openUrl(url: String, inNewTab: Boolean) { if (inNewTab) newTab(url, next = false) else load(url) }
    override fun runAction(a: Action) = run(a, rootView)

    companion object {
        /** The window of this process (one profile = one process), see [handOver]. */
        private var mainWindow: java.lang.ref.WeakReference<MainActivity>? = null
        const val TAG = "Ferrow"
        const val HOME = "file:///android_asset/home.html"
        private const val REQ_FILE = 7
        private const val REQ_LIBRARY = 8
        private const val REQ_SETTINGS = 9
        private const val REQ_PRIVATE = 10
        private const val PRIVATE_CLIP = "Ferrow incognito"
        private const val REQ_HOME_PICTURE = 10
        private const val BACKGROUND_RECYCLE_MS = 5 * 60 * 1000L
        val VIDEO_EXT = Regex("\\.(mp4|m4v|webm|mov|m3u8)$")
        private val HLS_TYPES = setOf("application/vnd.apple.mpegurl", "application/x-mpegurl", "audio/mpegurl", "audio/x-mpegurl")

        /** Which video went full screen: {kind:"video", src, t, tracks, sources, title} | {kind:"frame"} | null. */
        private const val PICK_VIDEO_JS = """(function(){
var f=document.fullscreenElement||document.webkitFullscreenElement;
if(!f) return null;
var v=null,a=-1;(f.tagName==='VIDEO'?[f]:[].slice.call(f.querySelectorAll('video'))).forEach(function(x){var r=x.getBoundingClientRect(),s=r.width*r.height;if(s>a){a=s;v=x;}});
if(!v){ return (f.tagName==='IFRAME'||f.querySelector('iframe'))?{kind:'frame',title:document.title}:null; }
var abs=function(u){try{return new URL(u,location.href).href}catch(e){return ''}};
var tracks=[].slice.call(v.querySelectorAll('track')).filter(function(t){var k=(t.kind||'subtitles');return t.getAttribute('src')&&(k==='subtitles'||k==='captions');})
 .map(function(t){return {src:abs(t.getAttribute('src')),label:t.label||t.srclang||'Subtitles',lang:t.srclang||''};});
var sources=[].slice.call(v.querySelectorAll('source')).map(function(s){return {src:abs(s.getAttribute('src')),label:s.getAttribute('label')||s.getAttribute('size')||s.getAttribute('res')||s.getAttribute('title')||s.getAttribute('data-quality')||''};})
 .filter(function(s){return s.src.indexOf('http')===0;});
v.setAttribute('data-ferrow-player','1');
return {kind:'video',src:v.currentSrc||v.src||'',t:v.currentTime||0,tracks:tracks,sources:sources,title:document.title};
})()"""

        /**
         * "WxH" of the full-screen video ("0x0" until its size is known), "16x9" for a frame of another site,
         * "0x0" when the page has not reported its full-screen element yet.
         */
        private const val VIDEO_SIZE_JS = """(function(){var f=document.fullscreenElement||document.webkitFullscreenElement;
if(!f) return '0x0';
var vs=f.tagName==='VIDEO'?[f]:[].slice.call(f.querySelectorAll('video'));
var v=null,a=-1;vs.forEach(function(x){var r=x.getBoundingClientRect(),s=r.width*r.height;if(s>a){a=s;v=x;}});
if(v) return v.videoWidth+'x'+v.videoHeight;
return (f.tagName==='IFRAME'||f.querySelector('iframe'))?'16x9':'0x0';})()"""

        /** Puts the page's handed-over video at %1 s (skipped when < 0) and plays it when %2 is true. */
        private const val SEEK_PAGE_VIDEO_JS = "(function(t,p){var v=document.querySelector('video[data-ferrow-player]');if(!v)return;try{if(t>=0)v.currentTime=t;if(p)v.play()}catch(e){}})(%1${'$'}f,%2${'$'}s)"

        private const val PAUSE_MEDIA_JS = "(function(){[].forEach.call(document.querySelectorAll('video,audio'),function(m){try{m.pause()}catch(e){}});})()"

        /** 1 when the tab shows a bare video file (Chromium's media document), 2 when it is a playlist only Ferrow's player can play. */
        private const val MEDIA_DOC_JS = "(function(){var c=(document.contentType||'').toLowerCase();return !document.querySelector('video')?0:c.indexOf('mpegurl')>=0?2:c.indexOf('video/')===0?1:0})()"

        /** Reports every tap on the page and whether it hit something meant to be tapped (tap-to-ad guard). */
        private const val TAP_JS = """(function(){if(window.__ferrowTap)return;window.__ferrowTap=1;
document.addEventListener('pointerdown',function(e){var t=e.target;
var l=!!(t&&t.closest&&t.closest('a[href],button,[role=button],[role=link],[role=menuitem],[role=tab],[role=option],input,select,textarea,label,summary,video,[onclick],[contenteditable],[tabindex]'));
try{__ferrowCos.tap(l)}catch(x){}},true);})()"""
    }
}
