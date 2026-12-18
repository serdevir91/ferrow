package com.erdevirlabs.ferrow

import android.app.Activity
import android.app.DownloadManager
import android.content.ClipData
import android.content.ClipboardManager
import android.content.ComponentCallbacks2
import android.content.Intent
import android.content.res.ColorStateList
import android.content.res.Configuration
import android.graphics.Bitmap
import android.graphics.BitmapFactory
import android.graphics.Canvas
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
import android.widget.Toast
import org.json.JSONArray
import org.json.JSONObject
import java.io.ByteArrayInputStream
import java.io.File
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
 *   maxLive   awake WebView limit (default: setting, 3)
 *   adblock   false turns blocking off
 *   recycle   recycle the renderer after this many page loads (default 8, 0 = never)
 * Results go to logcat tag "Ferrow".
 */
class MainActivity : Activity(), TabHost {
    override val tabs = ArrayList<Tab>()
    override var active = -1
    override val homeUrl = HOME

    private lateinit var p: Prefs
    private lateinit var pal: Palette
    private lateinit var ui: Ui
    private lateinit var store: Store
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
    private lateinit var address: EditText
    private lateinit var secIcon: ImageView
    private lateinit var shield: TextView
    private lateinit var progress: ProgressBar
    private lateinit var findBar: LinearLayout
    private lateinit var findInput: EditText
    private lateinit var findCount: TextView
    private lateinit var toolbarRow: View
    private lateinit var snack: LinearLayout
    private lateinit var switcher: TabSwitcher
    private lateinit var rootView: View
    private var strip: TabStrip? = null
    private val tabCounters = ArrayList<TextView>()
    private val reloadButtons = ArrayList<ImageView>()
    private val starButtons = ArrayList<ImageView>()
    private var suggest: ListPopupWindow? = null
    private var suggestItems: List<Store.Entry> = emptyList()
    private var suggestQuery = ""

    private val main = Handler(Looper.getMainLooper())
    private val thumbIo = java.util.concurrent.Executors.newSingleThreadExecutor { r -> Thread(r, "thumbs").apply { isDaemon = true } }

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
    private val hideSnack = Runnable { snack.visibility = View.GONE }

    private val maxLive get() = if (maxLiveOverride > 0) maxLiveOverride else p.maxLive.coerceIn(1, 8)
    private fun homePage() = p.homeUrl.ifBlank { HOME }

    /** Tabs kept across recreate() (theme change). WebViews are destroyed; tabs wake from their state. */
    private class Retained(val tabs: List<Tab>, val active: Int, val closed: List<ClosedTab>)

    override fun onCreate(savedInstanceState: Bundle?) {
        p = Prefs(this)
        pal = Ui.applyTheme(this, p)
        super.onCreate(savedInstanceState)
        ui = Ui(this, pal)
        store = Store.get(this)
        maxLiveOverride = intent.getIntExtra("maxLive", 0)
        recycleEvery = intent.getIntExtra("recycle", 8)
        if (intent.hasExtra("adblock")) adblockOverride = intent.getBooleanExtra("adblock", true)
        adblock = adblockOverride ?: p.adblock
        allowSites = p.allowSites
        container = FrameLayout(this).apply { setBackgroundColor(pal.bg) }
        buildChrome()
        Filters.start(applicationContext)
        CookieManager.getInstance().setAcceptCookie(true)
        registerBack()

        @Suppress("DEPRECATION") val retained = lastNonConfigurationInstance as? Retained
        val urls = intent.getStringExtra("urls")
        when {
            retained != null -> {
                tabs.addAll(retained.tabs)
                closed.addAll(retained.closed)
                switchTo(retained.active.coerceIn(0, tabs.size - 1))
            }
            urls != null -> {
                autoMode = true
                runAuto(urls.split(',').map { it.trim() }.filter { it.isNotEmpty() }, intent.getLongExtra("dwellMs", 8000))
            }
            intent.action == Intent.ACTION_VIEW && intent.data != null -> { restoreSession(); newTab(intent.dataString!!, next = false) }
            else -> if (!restoreSession()) newTab(homePage())
        }
        if (!autoMode && retained == null) main.postDelayed({ checkUpdates() }, 4000)
    }

    override fun onNewIntent(intent: Intent) {
        super.onNewIntent(intent)
        if (intent.action == Intent.ACTION_VIEW && intent.data != null) newTab(intent.dataString!!, next = false)
    }

    /** Keeps tabs across recreate() (theme change). */
    override fun onRetainNonConfigurationInstance(): Any {
        tabs.getOrNull(active)?.let { captureThumb(it) }
        tabs.forEach { hibernate(it) }
        return Retained(ArrayList(tabs), active, ArrayList(closed))
    }

    override fun onConfigurationChanged(newConfig: Configuration) {
        super.onConfigurationChanged(newConfig)
        if (p.theme == "system" && Palette.of(this, p) != pal) recreate()
    }

    // ---------------------------------------------------------------- chrome (toolbars, tab strip, tab manager)

    private fun buildChrome() {
        layoutKey = Prefs.layoutKey(p)
        (container.parent as? ViewGroup)?.removeView(container)
        tabCounters.clear(); reloadButtons.clear(); starButtons.clear()
        suggest?.dismiss()

        progress = ProgressBar(this, null, android.R.attr.progressBarStyleHorizontal).apply {
            max = 100
            progressTintList = ColorStateList.valueOf(pal.accent)
            progressBackgroundTintList = ColorStateList.valueOf(pal.bar)
            visibility = View.INVISIBLE
        }
        strip = if (p.tabStrip) TabStrip(ui, this) else null
        toolbarRow = buildRow()
        findBar = buildFindBar()
        val bottomBar = if (p.bottomBar) buildBottomBar() else null
        switcher = TabSwitcher(ui, this, !p.addressTop, { anchor -> switcherMenu(anchor) }) {
            // Thumbnails are only kept in memory while the tab manager is open.
            tabs.forEach { it.thumb = null }
        }

        val column = LinearLayout(this).apply {
            orientation = LinearLayout.VERTICAL
            setBackgroundColor(pal.bar)
            val prog = LinearLayout.LayoutParams(-1, ui.dp(3))
            if (p.addressTop) {
                strip?.let { addView(it.view) }
                addView(toolbarRow); addView(findBar); addView(progress, prog)
                addView(container, LinearLayout.LayoutParams(-1, 0, 1f))
                bottomBar?.let { addView(it) }
            } else {
                addView(container, LinearLayout.LayoutParams(-1, 0, 1f))
                addView(progress, prog)
                strip?.let { addView(it.view) }
                addView(toolbarRow); addView(findBar)
                bottomBar?.let { addView(it) }
            }
        }
        snack = LinearLayout(this).apply {
            orientation = LinearLayout.HORIZONTAL
            gravity = Gravity.CENTER_VERTICAL
            background = ui.round(pal.card, 14, 1, pal.stroke)
            elevation = ui.dp(6).toFloat()
            visibility = View.GONE
        }
        val snackBottom = if (!p.addressTop || p.bottomBar) 128 else 24
        val root = FrameLayout(this).apply {
            setBackgroundColor(pal.bar)
            addView(column, FrameLayout.LayoutParams(-1, -1))
            addView(switcher.view, FrameLayout.LayoutParams(-1, -1))
            addView(snack, FrameLayout.LayoutParams(-2, -2, Gravity.BOTTOM or Gravity.CENTER_HORIZONTAL).apply {
                setMargins(ui.dp(16), 0, ui.dp(16), ui.dp(snackBottom))
            })
        }
        rootView = root
        setContentView(root)
        ui.systemBars(root)
        buildSuggest()
        refreshChrome()
    }

    private fun buildRow(): View {
        val row = LinearLayout(this).apply {
            orientation = LinearLayout.HORIZONTAL
            gravity = Gravity.CENTER_VERTICAL
            setBackgroundColor(pal.bar)
            setPadding(ui.dp(4), ui.dp(6), ui.dp(4), ui.dp(6))
        }
        // With the bottom toolbar on, buttons it already has are not repeated next to the address bar.
        val skip = if (p.bottomBar) p.barButtons.toSet() else emptySet()
        val actions = p.rowButtons.filter { it !in skip }.toMutableList()
        // Never lock the user out of settings: keep a menu button somewhere.
        val bar = if (p.bottomBar) p.barButtons else emptyList()
        if (listOf(Action.MENU, Action.SETTINGS).none { it in actions || it in bar }) actions.add(Action.MENU)
        for (a in actions) {
            if (a == Action.ADDRESS) row.addView(buildAddress(), LinearLayout.LayoutParams(0, ui.dp(44), 1f).apply { setMargins(ui.dp(4), 0, ui.dp(4), 0) })
            else row.addView(actionView(a))
        }
        attachSwipe(row)
        return row
    }

    private fun buildBottomBar(): View {
        val bar = LinearLayout(this).apply {
            orientation = LinearLayout.HORIZONTAL
            gravity = Gravity.CENTER_VERTICAL
            setBackgroundColor(pal.bar)
            setPadding(0, ui.dp(2), 0, ui.dp(2))
        }
        for (a in p.barButtons) {
            bar.addView(FrameLayout(this).apply {
                addView(actionView(a), FrameLayout.LayoutParams(-2, -2, Gravity.CENTER))
            }, LinearLayout.LayoutParams(0, ui.dp(50), 1f))
        }
        attachSwipe(bar)
        return bar
    }

    private fun buildAddress(): View {
        secIcon = ImageView(this).apply {
            imageTintList = ColorStateList.valueOf(pal.dim)
            layoutParams = LinearLayout.LayoutParams(ui.dp(18), ui.dp(18)).apply { setMargins(ui.dp(14), 0, ui.dp(4), 0) }
        }
        address = EditText(this).apply {
            setSingleLine()
            hint = "Search or type URL"
            setHintTextColor(pal.dim)
            setTextColor(pal.fg)
            textSize = 15f
            background = null
            imeOptions = EditorInfo.IME_ACTION_GO
            inputType = android.text.InputType.TYPE_TEXT_VARIATION_URI
            setPadding(ui.dp(6), 0, ui.dp(8), 0)
            setSelectAllOnFocus(true)
            setOnEditorActionListener { _, id, ev ->
                if (id == EditorInfo.IME_ACTION_GO || ev?.keyCode == KeyEvent.KEYCODE_ENTER) { go(text.toString()); true } else false
            }
            setOnFocusChangeListener { _, focused ->
                val t = tabs.getOrNull(active)
                if (focused) {
                    setText(if (t == null || t.url.startsWith(HOME)) "" else t.url)
                    selectAll()
                } else {
                    suggest?.dismiss()
                    t?.let { showAddress(it) }
                }
                secIcon.visibility = if (focused) View.GONE else View.VISIBLE
                shield.visibility = if (focused) View.GONE else shieldVisibility()
            }
            addTextChangedListener(object : TextWatcher {
                override fun beforeTextChanged(s: CharSequence?, a: Int, b: Int, c: Int) {}
                override fun onTextChanged(s: CharSequence?, a: Int, b: Int, c: Int) {}
                override fun afterTextChanged(s: Editable?) { if (hasFocus()) updateSuggestions(s.toString()) }
            })
        }
        shield = ui.text("", 12f, pal.accent, bold = true).apply {
            val icon = getDrawable(R.drawable.ic_shield)!!.mutate().apply { setBounds(0, 0, ui.dp(16), ui.dp(16)) }
            setCompoundDrawablesRelative(icon, null, null, null)
            compoundDrawableTintList = ColorStateList.valueOf(pal.accent)
            compoundDrawablePadding = ui.dp(3)
            gravity = Gravity.CENTER_VERTICAL
            setPadding(ui.dp(8), 0, ui.dp(12), 0)
            background = ui.ripple(null, 20)
            contentDescription = "Ad blocking"
            setOnClickListener { shieldDialog() }
        }
        val pill = LinearLayout(this).apply {
            orientation = LinearLayout.HORIZONTAL
            gravity = Gravity.CENTER_VERTICAL
            background = ui.round(pal.pill, 22)
            addView(secIcon)
            addView(address, LinearLayout.LayoutParams(0, -1, 1f))
            addView(shield, LinearLayout.LayoutParams(-2, -1))
        }
        attachSwipe(address, passThrough = true)
        return pill
    }

    private fun actionView(a: Action): View = when (a) {
        Action.TABS -> FrameLayout(this).apply {
            val counter = ui.text("", 12.5f, pal.fg, bold = true).apply {
                gravity = Gravity.CENTER
                background = ui.round(0, 6, 2, pal.fg)
            }
            tabCounters.add(counter)
            addView(counter, FrameLayout.LayoutParams(ui.dp(24), ui.dp(24), Gravity.CENTER))
            layoutParams = LinearLayout.LayoutParams(ui.dp(46), ui.dp(46))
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
            Action.ADDRESS -> address.requestFocus()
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
        }
    }

    /** Swipe left/right switches tabs; swipe towards the page opens the tab manager. */
    private fun attachSwipe(v: View, passThrough: Boolean = false) {
        val gd = GestureDetector(this, object : GestureDetector.SimpleOnGestureListener() {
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
            setBackgroundColor(pal.bar)
            setPadding(ui.dp(8), ui.dp(6), ui.dp(4), ui.dp(6))
            addView(findInput, LinearLayout.LayoutParams(0, ui.dp(44), 1f))
            addView(findCount)
            addView(ui.icon(R.drawable.ic_up, desc = "Previous match") { tabs.getOrNull(active)?.view?.findNext(false) })
            addView(ui.icon(R.drawable.ic_down, desc = "Next match") { tabs.getOrNull(active)?.view?.findNext(true) })
            addView(ui.icon(R.drawable.ic_close, desc = "Close find") { closeFind() })
            visibility = View.GONE
        }
    }

    private fun showFind() {
        toolbarRow.visibility = View.GONE
        findBar.visibility = View.VISIBLE
        findInput.setText("")
        findInput.requestFocus()
        (getSystemService(INPUT_METHOD_SERVICE) as InputMethodManager).showSoftInput(findInput, 0)
    }

    private fun closeFind() {
        if (findBar.visibility != View.VISIBLE) return
        tabs.getOrNull(active)?.view?.clearMatches()
        findBar.visibility = View.GONE
        toolbarRow.visibility = View.VISIBLE
        (getSystemService(INPUT_METHOD_SERVICE) as InputMethodManager).hideSoftInputFromWindow(findInput.windowToken, 0)
    }

    // ---------------------------------------------------------------- suggestions

    private fun buildSuggest() {
        suggest = ListPopupWindow(this).apply {
            isModal = false
            inputMethodMode = ListPopupWindow.INPUT_METHOD_NEEDED
            setBackgroundDrawable(ui.round(pal.card, 14, 1, pal.stroke))
            setAdapter(object : BaseAdapter() {
                override fun getCount() = suggestItems.size + 1
                override fun getItem(i: Int) = i
                override fun getItemId(i: Int) = i.toLong()
                override fun getView(i: Int, convert: View?, parent: ViewGroup?): View {
                    val e = if (i == 0) null else suggestItems[i - 1]
                    val iconRes = when { e == null -> R.drawable.ic_search; e.bookmark -> R.drawable.ic_star; else -> R.drawable.ic_history }
                    val texts = LinearLayout(this@MainActivity).apply {
                        orientation = LinearLayout.VERTICAL
                        val main = e?.title?.ifBlank { e.url } ?: "Search ${p.engine.label} for “$suggestQuery”"
                        addView(ui.text(main, 15f).apply { setSingleLine(); ellipsize = TextUtils.TruncateAt.END })
                        if (e != null) addView(ui.text(e.url, 12f, pal.dim).apply { setSingleLine(); ellipsize = TextUtils.TruncateAt.END })
                    }
                    return ui.row(ui.icon(iconRes, 44, 12, if (e?.bookmark == true) pal.accent else pal.dim)).apply {
                        setPadding(ui.dp(6), ui.dp(4), ui.dp(12), ui.dp(4))
                        addView(texts, LinearLayout.LayoutParams(0, -2, 1f))
                    }
                }
            })
            setOnItemClickListener { _, _, i, _ ->
                if (i == 0) go(suggestQuery) else go(suggestItems[i - 1].url)
            }
        }
    }

    private fun updateSuggestions(q: String) {
        val pop = suggest ?: return
        suggestQuery = q.trim()
        if (suggestQuery.isEmpty() || !p.suggestions) { pop.dismiss(); return }
        Store.io.execute {
            val r = store.suggest(suggestQuery)
            main.post {
                if (!address.hasFocus() || q.trim() != suggestQuery) return@post
                suggestItems = r
                val anchor = address.parent as View
                pop.anchorView = anchor
                pop.width = anchor.width
                (pop.listView?.adapter as? BaseAdapter)?.notifyDataSetChanged()
                pop.show()
                (pop.listView?.adapter as? BaseAdapter)?.notifyDataSetChanged()
            }
        }
    }

    // ---------------------------------------------------------------- refresh

    private fun shieldVisibility(): Int {
        val t = tabs.getOrNull(active) ?: return View.GONE
        return if (t.url.startsWith("http") && adblock) View.VISIBLE else View.GONE
    }

    private fun showAddress(tab: Tab) {
        if (!address.hasFocus()) {
            address.setText(when {
                tab.url.startsWith(HOME) -> ""
                else -> tab.url.removePrefix("https://").removePrefix("www.").removeSuffix("/")
            })
        }
        secIcon.setImageResource(when {
            tab.url.startsWith("https://") -> R.drawable.ic_lock
            tab.url.startsWith(HOME) -> R.drawable.ic_search
            else -> R.drawable.ic_globe
        })
        val off = Prefs.host(tab.url) in allowSites
        shield.text = if (off) "off" else tab.blocked.get().toString()
        shield.compoundDrawableTintList = ColorStateList.valueOf(if (off) pal.dim else pal.accent)
        shield.setTextColor(if (off) pal.dim else pal.accent)
        if (!address.hasFocus()) shield.visibility = shieldVisibility()
        val n = if (tabs.size > 99) ":D" else "${tabs.size}"
        tabCounters.forEach { it.text = n }
        reloadButtons.forEach { it.setImageResource(if (tab.loading) R.drawable.ic_close else R.drawable.ic_reload) }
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

    private fun showMenu(anchor: View) {
        val tab = tabs.getOrNull(active) ?: return
        val visible = p.rowButtons + (if (p.bottomBar) p.barButtons else emptyList())
        val pm = PopupMenu(this, anchor)
        val m = pm.menu
        m.add(0, 1, 0, "New tab")
        if (Action.FORWARD !in visible) m.add(0, 2, 1, "Forward").isEnabled = tab.view?.canGoForward() == true
        if (Action.RELOAD !in visible) m.add(0, 3, 2, "Reload")
        m.add(0, 4, 3, "Bookmarks")
        m.add(0, 5, 4, "History")
        m.add(0, 6, 5, "Downloads")
        if (tab.url.startsWith("http")) m.add(0, 7, 6, if (bookmarked) "Remove bookmark" else "Bookmark this page")
        m.add(0, 8, 7, "Find in page")
        m.add(0, 9, 8, "Share")
        m.add(0, 10, 9, "Desktop site").apply { isCheckable = true; isChecked = tab.desktop }
        if (tab.url.startsWith("http")) {
            val host = Prefs.host(tab.url)
            m.add(0, 11, 10, "Block ads on $host").apply { isCheckable = true; isChecked = adblock && host !in allowSites; isEnabled = adblock }
        }
        if (closed.isNotEmpty()) m.add(0, 12, 11, "Reopen closed tab")
        m.add(0, 13, 12, "Settings")
        pm.setOnMenuItemClickListener {
            when (it.itemId) {
                1 -> openNewTab()
                2 -> tab.view?.goForward()
                3 -> tab.view?.reload()
                4 -> openLibrary(history = false)
                5 -> openLibrary(history = true)
                6 -> openDownloads()
                7 -> toggleBookmark()
                8 -> showFind()
                9 -> share(tab.url)
                10 -> toggleDesktop()
                11 -> toggleSiteBlocking(tab)
                12 -> reopenClosed()
                13 -> openSettings()
            }
            true
        }
        pm.show()
    }

    override fun tabMenu(index: Int, anchor: View) {
        val t = tabs.getOrNull(index) ?: return
        val pm = PopupMenu(this, anchor)
        val m = pm.menu
        m.add(0, 1, 0, "Close tab")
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
                    thumbIo.execute { File(filesDir, "tabs/${t.id}.jpg").takeIf { it.exists() }?.copyTo(File(filesDir, "tabs/${d.id}.jpg"), true) }
                    tabs.add(tabs.indexOf(t) + 1, d); switchTo(tabs.indexOf(d)) }
                5 -> { if (tabs.indexOf(t) != active) switchTo(tabs.indexOf(t)); t.view?.reload() }
                6 -> copy(t.url)
            }
            true
        }
        pm.show()
    }

    private fun switcherMenu(anchor: View) {
        val pm = PopupMenu(this, anchor)
        val m = pm.menu
        m.add(0, 1, 0, "Close all tabs")
        if (tabs.size > 1) m.add(0, 2, 1, "Close other tabs")
        closed.take(10).forEachIndexed { i, c -> m.add(1, 100 + i, 10 + i, "Reopen: " + c.title.ifBlank { c.url }) }
        pm.setOnMenuItemClickListener {
            when (it.itemId) {
                1 -> ui.dialog().setTitle("Close all ${tabs.size} tabs?").setPositiveButton("Close all") { _, _ ->
                    closeWhere { true }; switcher.refresh()
                }.setNegativeButton("Cancel", null).show()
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

    private fun shieldDialog() {
        val tab = tabs.getOrNull(active) ?: return
        val host = Prefs.host(tab.url)
        val off = host in allowSites
        ui.dialog().setTitle(host)
            .setMessage(if (off) "Ad blocking is off on this site." else "${tab.blocked.get()} ads and trackers blocked on this page.\n\nFilter lists: ${Filters.info}")
            .setPositiveButton(if (off) "Turn blocking on" else "Turn off for this site") { _, _ -> toggleSiteBlocking(tab) }
            .setNegativeButton("Close", null).show()
    }

    private fun toggleSiteBlocking(tab: Tab) {
        val host = Prefs.host(tab.url)
        if (host.isEmpty()) return
        val s = allowSites.toMutableSet()
        if (!s.add(host)) s.remove(host)
        allowSites = s
        p.allowSites = s
        tab.view?.reload()
        refreshChrome()
    }

    private fun linkMenu(link: String?, image: String?) {
        val labels = ArrayList<String>()
        val acts = ArrayList<() -> Unit>()
        fun add(l: String, a: () -> Unit) { labels.add(l); acts.add(a) }
        if (link != null) {
            add("Open in new tab") { newTab(link, opener = tabs.getOrNull(active)) }
            add("Open in background tab") { newTab(link, background = true, opener = tabs.getOrNull(active)); snackText("Opened in background") }
            add("Copy link") { copy(link) }
            add("Share link") { share(link) }
        }
        if (image != null && image.startsWith("http")) {
            add("Open image in new tab") { newTab(image, opener = tabs.getOrNull(active)) }
            add("Download image") { download(image, tabs.getOrNull(active)?.view?.settings?.userAgentString ?: "", null, null) }
        }
        if (labels.isEmpty()) return
        ui.dialog().setTitle(link ?: image).setItems(labels.toTypedArray()) { _, i -> acts[i]() }.show()
    }

    private fun snackText(text: String, undo: (() -> Unit)? = null) {
        main.removeCallbacks(hideSnack)
        snack.removeAllViews()
        snack.addView(ui.text(text, 14f).apply { setSingleLine(); ellipsize = TextUtils.TruncateAt.END; maxWidth = ui.dp(220)
            setPadding(ui.dp(18), ui.dp(14), ui.dp(12), ui.dp(14)) })
        if (undo != null) snack.addView(ui.text("UNDO", 14f, pal.accent, bold = true).apply {
            setPadding(ui.dp(12), ui.dp(14), ui.dp(18), ui.dp(14))
            background = ui.ripple(null, 14)
            setOnClickListener { main.removeCallbacks(hideSnack); snack.visibility = View.GONE; undo() }
        })
        snack.visibility = View.VISIBLE
        main.postDelayed(hideSnack, 6000)
    }

    private fun toast(s: String) = Toast.makeText(this, s, Toast.LENGTH_SHORT).show()

    private fun copy(text: String) {
        (getSystemService(CLIPBOARD_SERVICE) as ClipboardManager).setPrimaryClip(ClipData.newPlainText("link", text))
        if (Build.VERSION.SDK_INT < 33) toast("Copied")
    }

    private fun share(url: String) =
        startActivity(Intent.createChooser(Intent(Intent.ACTION_SEND).setType("text/plain").putExtra(Intent.EXTRA_TEXT, url), null))

    private fun toggleDesktop() {
        val tab = tabs.getOrNull(active) ?: return
        tab.desktop = !tab.desktop
        tab.view?.let { applySettings(it, tab); it.reload() }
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
        @Suppress("DEPRECATION") startActivityForResult(Intent(this, LibraryActivity::class.java).putExtra("history", history), REQ_LIBRARY)
    }

    private fun openSettings() {
        @Suppress("DEPRECATION") startActivityForResult(Intent(this, SettingsActivity::class.java), REQ_SETTINGS)
    }

    private fun openDownloads() {
        try { startActivity(Intent(DownloadManager.ACTION_VIEW_DOWNLOADS)) } catch (e: Exception) { toast("No downloads app") }
    }

    private fun checkUpdates() {
        Updates.check(BuildConfig.VERSION_NAME) { tag ->
            main.post {
                if (isFinishing || tag == null) return@post
                ui.dialog().setTitle("Update available").setMessage("Ferrow $tag is available.")
                    .setPositiveButton("Download") { _, _ -> newTab("${Updates.RELEASES_URL}/tag/$tag", next = false) }
                    .setNegativeButton("Later", null).show()
            }
        }
    }

    /** Applies settings changed in SettingsActivity. */
    private fun applyPrefs() {
        if (Palette.of(this, p) != pal) { recreate(); return }
        adblock = adblockOverride ?: p.adblock
        allowSites = p.allowSites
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
        val url = when {
            t.contains("://") || t.startsWith("about:") || t.startsWith("file:") -> t
            t.contains('.') && !t.contains(' ') -> "https://$t"
            t.startsWith("localhost") -> "http://$t"
            else -> p.engine.url(t)
        }
        hideKeyboard()
        load(url)
    }

    private fun load(url: String) {
        val tab = tabs.getOrNull(active) ?: return
        (tab.view ?: wake(tab)).loadUrl(url)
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
            fullscreen != null -> exitFullscreen()
            switcher.isShown -> switcher.hide()
            findBar.visibility == View.VISIBLE -> closeFind()
            address.hasFocus() -> hideKeyboard()
            v != null && v.canGoBack() -> v.goBack()
            tab != null && tab.opener != 0L && tabs.any { it.id == tab.opener } -> {
                val opener = tabs.first { it.id == tab.opener }
                closeTab(active, undo = false)
                switchTo(tabs.indexOf(opener))
            }
            else -> moveTaskToBack(true)
        }
    }

    private fun registerBack() {
        if (Build.VERSION.SDK_INT >= 33) {
            onBackInvokedDispatcher.registerOnBackInvokedCallback(android.window.OnBackInvokedDispatcher.PRIORITY_DEFAULT) { goBack() }
        }
    }

    @Deprecated("Pre-33 back handling")
    override fun onBackPressed() = goBack()

    override fun openNewTab() {
        newTab(homePage(), next = false)
        switcher.hide()
        // Ready to type, like other browsers' new tab.
        address.requestFocus()
        address.post { (getSystemService(INPUT_METHOD_SERVICE) as InputMethodManager).showSoftInput(address, 0) }
    }

    private fun newTab(url: String, background: Boolean = false, next: Boolean = p.newTabNext, opener: Tab? = null): Tab {
        val t = Tab(url).apply { desktop = p.desktopDefault; this.opener = opener?.id ?: 0L }
        val at = if (next && active in tabs.indices) active + 1 else tabs.size
        tabs.add(at, t)
        if (background) {
            if (at <= active) active++
            refreshChrome()
        } else switchTo(at)
        return t
    }

    override fun closeTab(index: Int) = closeTab(index, undo = true)

    private fun closeTab(index: Int, undo: Boolean) {
        if (index !in tabs.indices) return
        val t = tabs.removeAt(index)
        val state = t.state ?: t.view?.let { v -> Bundle().also { v.saveState(it) } }
        val c = ClosedTab(t.id, t.url, t.title, state, index, t.icon)
        closed.addFirst(c)
        while (closed.size > 25) closed.removeLast()
        t.view?.let { pageUrl.remove(it); (it.parent as? ViewGroup)?.removeView(it); it.destroy() }
        t.view = null
        when {
            tabs.isEmpty() -> { active = -1; newTab(homePage()) }
            index == active -> { active = -1; switchTo(index.coerceAtMost(tabs.size - 1)) }
            else -> { if (index < active) active--; refreshChrome() }
        }
        if (undo) snackText("Closed " + t.label(HOME)) { reopenClosed(closed.indexOf(c)) }
    }

    private fun closeWhere(pred: (Tab) -> Boolean) {
        val doomed = tabs.filter(pred)
        if (doomed.isEmpty()) return
        doomed.forEach { closeTab(tabs.indexOf(it), undo = false) }
        snackText("Closed ${doomed.size} tabs")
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
        if (index !in tabs.indices) return
        tabs.getOrNull(active)?.let { if (it !== tabs[index]) captureThumb(it) }
        closeFind()
        if (address.hasFocus()) hideKeyboard()
        container.removeAllViews()
        active = index
        val tab = tabs[index]
        tab.lastUsed = System.nanoTime()
        // A sleeping tab reloads anyway, so this is the one moment a renderer restart costs nothing visible.
        if (tab.view == null && recycleEvery > 0 && pagesSinceRecycle >= recycleEvery) recycleRenderer()
        val view = tab.view ?: wake(tab)
        (view.parent as? ViewGroup)?.removeView(view)
        container.addView(view, FrameLayout.LayoutParams(-1, -1))
        progress.visibility = if (tab.loading) View.VISIBLE else View.INVISIBLE
        bookmarked = false
        refreshChrome()
        refreshBookmarkState()
        enforceLiveLimit()
    }

    private fun showSwitcher() {
        hideKeyboard()
        tabs.getOrNull(active)?.let { captureThumb(it, keep = true) }
        switcher.show()
        tabs.filter { it.thumb == null }.forEach { loadThumb(it) }
    }

    /** Reads a tab's thumbnail from disk (after any pending write) while the tab manager is open. */
    private fun loadThumb(t: Tab) {
        val f = File(filesDir, "tabs/${t.id}.jpg")
        thumbIo.execute {
            if (!f.exists()) return@execute
            val b = BitmapFactory.decodeFile(f.path, BitmapFactory.Options().apply { inPreferredConfig = Bitmap.Config.RGB_565 }) ?: return@execute
            main.post { if (switcher.isShown && t.thumb == null) { t.thumb = b; switcher.refresh() } }
        }
    }

    /** Small screenshot of the tab's page for the tab manager; written to disk, kept in memory only if [keep]. */
    private fun captureThumb(t: Tab, keep: Boolean = false) {
        val v = t.view ?: return
        if (v.width == 0 || v.height == 0 || v.parent == null) return
        try {
            val s = 0.4f
            val b = Bitmap.createBitmap((v.width * s).toInt(), (v.height * s).toInt(), Bitmap.Config.RGB_565)
            val c = Canvas(b)
            c.scale(s, s)
            c.translate(-v.scrollX.toFloat(), -v.scrollY.toFloat())
            v.draw(c)
            if (keep || switcher.isShown) t.thumb = b
            val f = File(filesDir, "tabs/${t.id}.jpg")
            thumbIo.execute {
                f.parentFile?.mkdirs()
                f.outputStream().use { b.compress(Bitmap.CompressFormat.JPEG, 70, it) }
            }
        } catch (e: Throwable) {
            Log.w(TAG, "thumbnail failed", e)
        }
    }

    /** Creates a WebView for a sleeping or new tab. */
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
        if (!inBackground && tabs.getOrNull(active) === tab) main.post { switchTo(active) }
    }

    override fun onStart() {
        super.onStart()
        inBackground = false
        main.removeCallbacks(backgroundRecycle)
        if (active in tabs.indices && tabs[active].view == null) switchTo(active)
    }

    override fun onResume() {
        super.onResume()
        applyPrefs()
    }

    override fun onStop() {
        super.onStop()
        inBackground = true
        tabs.getOrNull(active)?.let { captureThumb(it) }
        saveSession()
        // Not at once: users leave for an SMS code or authenticator and expect the form to survive.
        if (recycleEvery > 0) main.postDelayed(backgroundRecycle, BACKGROUND_RECYCLE_MS)
    }

    override fun onTrimMemory(level: Int) {
        super.onTrimMemory(level)
        @Suppress("DEPRECATION")
        if (inBackground && level >= ComponentCallbacks2.TRIM_MEMORY_BACKGROUND) recycleRenderer()
    }

    // ---------------------------------------------------------------- session

    /** Tab list only (cheap); called shortly after every tab change so a crash or kill loses little. */
    private fun saveTabs() {
        if (autoMode) return
        val arr = JSONArray()
        tabs.forEach { arr.put(JSONObject().put("id", it.id).put("url", it.url).put("title", it.title).put("desktop", it.desktop)) }
        p.sp.edit().putString("session", arr.toString()).putInt("active", active).apply()
    }

    private val saveTabsSoon = Runnable { saveTabs() }
    private fun tabsChanged() { main.removeCallbacks(saveTabsSoon); main.postDelayed(saveTabsSoon, 1500) }

    private fun saveSession() {
        if (autoMode) return
        saveTabs()
        // Favicons go to disk (thumbnails already are) so the tabs look the same after a restart.
        val dir = File(filesDir, "tabs").apply { mkdirs() }
        val icons = tabs.filter { it.iconDirty && it.icon != null }.map { it.id to it.icon!! }
        tabs.forEach { it.iconDirty = false }
        val keep = (tabs.map { it.id } + closed.map { it.id }).map { it.toString() }.toSet()
        thumbIo.execute {
            for ((id, icon) in icons) File(dir, "$id.png").outputStream().use { icon.compress(Bitmap.CompressFormat.PNG, 100, it) }
            dir.listFiles()?.forEach { if (it.nameWithoutExtension !in keep) it.delete() }
        }
    }

    private fun restoreSession(): Boolean {
        if (!p.restoreTabs) return false
        val raw = p.sp.getString("session", null)
        val restored = ArrayList<Tab>()
        if (raw != null) {
            val arr = JSONArray(raw)
            for (i in 0 until arr.length()) {
                val o = arr.getJSONObject(i)
                restored.add(Tab(o.getString("url"), o.optLong("id", Tab.nextId.incrementAndGet())).apply {
                    title = o.optString("title"); desktop = o.optBoolean("desktop")
                })
            }
        } else {
            // 0.0.1 stored a plain URL list.
            p.sp.getString("tabs", null)?.split("\n")?.filter { it.isNotBlank() }?.forEach { restored.add(Tab(it)) }
        }
        if (restored.isEmpty()) return false
        tabs.addAll(restored)
        switchTo(p.sp.getInt("active", 0).coerceIn(0, tabs.size - 1))
        val dir = File(filesDir, "tabs")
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
        v.settings.userAgentString = if (tab.desktop)
            "Mozilla/5.0 (X11; Linux x86_64) AppleWebKit/537.36 (KHTML, like Gecko) Chrome/158.0.0.0 Safari/537.36" else null
        v.settings.useWideViewPort = true
        v.settings.loadWithOverviewMode = tab.desktop
        v.settings.textZoom = p.textZoom
        if (Build.VERSION.SDK_INT >= 33) v.settings.isAlgorithmicDarkeningAllowed = p.darkenPages
        else if (Build.VERSION.SDK_INT >= 29) {
            @Suppress("DEPRECATION")
            v.settings.forceDark = if (p.darkenPages && !pal.light) WebSettings.FORCE_DARK_ON else WebSettings.FORCE_DARK_OFF
        }
        CookieManager.getInstance().setAcceptThirdPartyCookies(v, !p.blockThirdPartyCookies)
    }

    private fun blockingOn(pageUrl: String?) = adblock && Filters.ready && (pageUrl == null || Prefs.host(pageUrl) !in allowSites)

    private fun injectCosmetics(view: WebView, url: String) {
        if (!url.startsWith("http") || !blockingOn(url)) return
        val js = Native.pageScript(url)
        if (js.isNotEmpty()) view.evaluateJavascript(js, null)
    }

    private fun makeWebView(tab: Tab): WebView = WebView(this).apply {
        setBackgroundColor(pal.bg)
        settings.javaScriptEnabled = true
        settings.domStorageEnabled = true
        settings.allowFileAccess = true // only for file:///android_asset/home.html
        settings.setSupportMultipleWindows(true)
        settings.builtInZoomControls = true
        settings.displayZoomControls = false
        applySettings(this, tab)
        setDownloadListener { url, ua, disposition, mime, _ -> download(url, ua, disposition, mime) }
        setFindListener { i, n, done -> if (done && tabs.getOrNull(active) === tab) findCount.text = if (n == 0) "0/0" else "${i + 1}/$n" }
        setOnLongClickListener { v ->
            val r = (v as WebView).hitTestResult
            when (r.type) {
                WebView.HitTestResult.SRC_ANCHOR_TYPE -> { linkMenu(r.extra, null); true }
                WebView.HitTestResult.IMAGE_TYPE -> { linkMenu(null, r.extra); true }
                WebView.HitTestResult.SRC_IMAGE_ANCHOR_TYPE -> {
                    val img = r.extra
                    val msg = Handler(Looper.getMainLooper()) { m -> linkMenu(m.data.getString("url"), img); true }.obtainMessage()
                    v.requestFocusNodeHref(msg)
                    true
                }
                else -> false
            }
        }
        webViewClient = object : WebViewClient() {
            override fun onPageStarted(view: WebView, url: String, favicon: Bitmap?) {
                pageUrl[view] = url
                tab.url = url
                tab.loading = true
                tab.blocked.set(0)
                pagesSinceRecycle++
                if (tabs.getOrNull(active) === tab) { showAddress(tab); refreshBookmarkState() }
            }

            override fun onPageCommitVisible(view: WebView, url: String) = injectCosmetics(view, url)

            override fun onPageFinished(view: WebView, url: String) {
                injectCosmetics(view, url)
                tab.loading = false
                if (tabs.getOrNull(active) === tab) { showAddress(tab); strip?.refresh() }
                tabsChanged()
                val title = view.title ?: ""
                if (!autoMode && url.startsWith("http")) Store.io.execute { store.visit(url, title) }
            }

            override fun shouldOverrideUrlLoading(view: WebView, req: WebResourceRequest): Boolean {
                val u = req.url
                val scheme = u.scheme ?: return false
                // The start page's search box posts to Google; send it to the chosen engine instead.
                if (pageUrl[view]?.startsWith(HOME) == true && u.host == "www.google.com" && u.path == "/search" && p.engine != Engine.GOOGLE) {
                    view.loadUrl(p.engine.url(u.getQueryParameter("q") ?: ""))
                    return true
                }
                if (scheme in setOf("http", "https", "file", "about", "data", "javascript")) return false
                // intent:, market:, tel:, mailto: ... go to other apps.
                try {
                    val i = if (scheme == "intent") Intent.parseUri(u.toString(), Intent.URI_INTENT_SCHEME) else Intent(Intent.ACTION_VIEW, u)
                    i.addCategory(Intent.CATEGORY_BROWSABLE)
                    i.component = null
                    i.selector = null
                    startActivity(i)
                } catch (e: Exception) {
                    Log.w(TAG, "no app for $u")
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
                if (!blockingOn(source)) return null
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
            override fun onProgressChanged(view: WebView, pr: Int) {
                if (tabs.getOrNull(active) !== tab) return
                this@MainActivity.progress.progress = pr
                this@MainActivity.progress.visibility = if (pr in 1..99) View.VISIBLE else View.INVISIBLE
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
                val t = Tab("").apply { opener = tab.id; desktop = tab.desktop }
                val v = makeWebView(t)
                t.view = v
                val at = if (active in tabs.indices) active + 1 else tabs.size
                tabs.add(at, t)
                switchTo(at)
                (msg.obj as WebView.WebViewTransport).webView = v
                msg.sendToTarget()
                return true
            }

            override fun onCloseWindow(window: WebView) {
                val i = tabs.indexOfFirst { it.view === window }
                if (i >= 0) closeTab(i, undo = false)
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
        ui.systemBars(rootView)
    }

    @Deprecated("Simple activity results")
    override fun onActivityResult(requestCode: Int, resultCode: Int, data: Intent?) {
        @Suppress("DEPRECATION") super.onActivityResult(requestCode, resultCode, data)
        when (requestCode) {
            REQ_FILE -> {
                fileCallback?.onReceiveValue(WebChromeClient.FileChooserParams.parseResult(resultCode, data))
                fileCallback = null
            }
            REQ_LIBRARY, REQ_SETTINGS -> {
                val url = data?.getStringExtra("url") ?: return
                if (resultCode != RESULT_OK) return
                if (requestCode == REQ_SETTINGS || data.getBooleanExtra("newTab", false)) main.post { newTab(url, next = false) }
                else main.post { load(url) }
            }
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
            snackText("Downloading $name")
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

    override fun onDestroy() {
        tabs.forEach { it.view?.destroy() }
        suggest?.dismiss()
        super.onDestroy()
    }

    companion object {
        const val TAG = "Ferrow"
        const val HOME = "file:///android_asset/home.html"
        private const val REQ_FILE = 7
        private const val REQ_LIBRARY = 8
        private const val REQ_SETTINGS = 9
        private const val BACKGROUND_RECYCLE_MS = 5 * 60 * 1000L
    }
}
