package com.erdevirlabs.ferrow

import android.app.Activity
import android.content.Context
import android.content.Intent
import android.content.res.ColorStateList
import android.graphics.Canvas
import android.graphics.Paint
import android.graphics.RectF
import android.graphics.drawable.GradientDrawable
import android.os.Build
import android.os.Bundle
import android.text.TextUtils
import android.view.Gravity
import android.view.View
import android.webkit.CookieManager
import android.webkit.WebStorage
import android.webkit.WebView
import android.widget.BaseAdapter
import android.widget.CheckBox
import android.widget.EditText
import android.widget.LinearLayout
import android.widget.ListView

/**
 * Settings. The first page shows the profile, what the blocker did and one tile per group with its current
 * values; a tile opens that group in the same activity (back returns). The search field looks through every group.
 */
open class SettingsActivity : Activity() {
    private lateinit var p: Prefs
    private lateinit var ui: Ui
    private lateinit var screen: Screen
    /** Open group, null = first page. */
    private var group: Group? = null
    private var query = ""
    private var search: android.widget.EditText? = null
    /** Scroll position of the first page while a group is open. */
    private var hubY = 0
    /** Column under the search field of the first page. */
    private var hub: LinearLayout? = null
    private var backCallback: Any? = null

    private enum class Group(val title: String, val icon: Int, val color: Int) {
        LOOK("Appearance", R.drawable.ic_dark, Screen.VIOLET),
        BARS("Toolbar", R.drawable.ic_home_tune, Screen.BLUE),
        TABS("Tabs", R.drawable.ic_tabs, Screen.TEAL),
        BROWSING("Browsing", R.drawable.ic_globe, Screen.SKY),
        PRIVACY("Privacy", R.drawable.ic_shield, Screen.GREEN),
        PASSWORDS("Passwords and cards", R.drawable.ic_pw_key, Screen.AMBER),
        DOWNLOADS("Downloads", R.drawable.ic_download, Screen.INDIGO),
        MEDIA("Video and PDF", R.drawable.ic_dl_play, Screen.ROSE),
        EXTENSIONS("Extensions", R.drawable.ic_extension, Screen.ORANGE),
        SYNC("Sync", R.drawable.ic_sync, Screen.SKY),
        BACKUP("Import, export", R.drawable.ic_ie_import, Screen.TEAL),
        ABOUT("About", R.drawable.ic_info, Screen.SLATE),
    }

    override fun onCreate(savedInstanceState: Bundle?) {
        p = Prefs(this)
        val pal = Ui.applyTheme(this, p)
        super.onCreate(savedInstanceState)
        ui = Ui(this, pal)
        Stats.init(applicationContext, true)
        screen = Screen(this, ui, "Settings")
        screen.onBack = { back() }
        screen.show()
        group = (savedInstanceState?.getString("group") ?: intent.getStringExtra(EXTRA_GROUP))?.let { g -> Group.entries.firstOrNull { it.name == g } }
        hubY = savedInstanceState?.getInt("hubY") ?: 0
        build()
        if (savedInstanceState == null) screen.enter(hub ?: screen.list)
        else savedInstanceState.getInt("y").let { y -> screen.scroll.post { screen.scroll.scrollTo(0, y) } }
        watchBack()
        Motion.fadeIn(this) // theme or accent just changed: the old look fades out
    }

    override fun onSaveInstanceState(out: Bundle) {
        super.onSaveInstanceState(out)
        group?.let { out.putString("group", it.name) }
        out.putInt("y", screen.scroll.scrollY)
        out.putInt("hubY", hubY)
    }

    /** Back from the system's default apps screen, sync or extensions: show the new state. */
    override fun onRestart() { super.onRestart(); rebuild() }

    // ------------------------------------------------------------ pages

    private fun rebuild() {
        val h = hub
        if (group == null && h != null) { h.removeAllViews(); fillHub(h) } else build()
    }

    private fun build() {
        screen.list.removeAllViews()
        val g = group
        if (g != null) {
            hub = null
            screen.title = g.title
            fill(g, Rows(ui, screen.list))
            return
        }
        screen.title = "Settings"
        val col = LinearLayout(this).apply { orientation = LinearLayout.VERTICAL }
        val field = ui.searchField("Search settings") { q ->
            query = q.trim()
            col.removeAllViews()
            fillHub(col)
            watchBack()
        }
        search = field
        screen.list.addView(field, LinearLayout.LayoutParams(-1, ui.dp(48)).apply { setMargins(ui.dp(16), ui.dp(8), ui.dp(16), 0) })
        query = ""
        hub = col
        screen.list.addView(col)
        fillHub(col)
    }

    private fun open(g: Group) {
        when (g) {
            Group.EXTENSIONS -> { @Suppress("DEPRECATION") startActivityForResult(Intent(this, Profile.cls(ExtensionsActivity::class.java)), 1) }
            Group.SYNC -> startActivity(Intent(this, Profile.cls(SyncActivity::class.java)))
            Group.BACKUP -> startActivity(Intent(this, Profile.cls(ImportExportActivity::class.java)))
            else -> {
                hideKeyboard()
                hubY = screen.scroll.scrollY
                swap(1) { group = g; build(); 0 }
            }
        }
    }

    private fun hideKeyboard() {
        currentFocus?.let { (getSystemService(INPUT_METHOD_SERVICE) as android.view.inputmethod.InputMethodManager).hideSoftInputFromWindow(it.windowToken, 0) }
    }

    private fun back() {
        if (group == null) {
            // A search ends first, then the page closes.
            if (query.isNotEmpty()) { search?.setText(""); hideKeyboard() } else finish()
            return
        }
        swap(-1) { group = null; build(); hubY }
    }

    /** Old page leaves to one side, the new one comes from the other; [change] returns its scroll position. */
    private fun swap(dir: Int, change: () -> Int) {
        val v = screen.list
        fun put() {
            val y = change()
            watchBack()
            v.animate().cancel()
            v.alpha = 1f; v.translationX = 0f
            screen.scroll.scrollTo(0, 0)
            screen.scroll.post { if (y > 0) screen.scroll.scrollTo(0, y) }
            if (!Motion.on) return
            v.alpha = 0f; v.translationX = ui.dp(36f * dir)
            v.animate().alpha(1f).translationX(0f).setDuration(280).setInterpolator(Motion.decelerate).start()
        }
        if (!Motion.on) { put(); return }
        v.animate().cancel()
        v.animate().alpha(0f).translationX(-ui.dp(24f * dir)).setDuration(110).setInterpolator(Motion.exit).withEndAction { if (!isDestroyed) put() }.start()
    }

    private fun Ui.dp(v: Float) = v * resources.displayMetrics.density

    /** Back leaves the open group or search first; on the first page the system's own back animation stays. */
    private fun watchBack() {
        if (Build.VERSION.SDK_INT < 33) return
        val on = group != null || query.isNotEmpty()
        val cb = backCallback as android.window.OnBackInvokedCallback?
        if (on && cb == null) {
            val c = android.window.OnBackInvokedCallback { back() }
            backCallback = c
            onBackInvokedDispatcher.registerOnBackInvokedCallback(android.window.OnBackInvokedDispatcher.PRIORITY_DEFAULT, c)
        } else if (!on && cb != null) {
            backCallback = null
            onBackInvokedDispatcher.unregisterOnBackInvokedCallback(cb)
        }
    }

    @Deprecated("Deprecated in Java")
    override fun onBackPressed() = back()

    // ------------------------------------------------------------ first page

    private fun fillHub(col: LinearLayout) {
        if (query.isNotEmpty()) { results(col); return }
        val rows = Rows(ui, col)
        rows.free(profileCard())
        if (!DefaultBrowser.isDefault(this)) rows.free(defaultCard())
        rows.section(null)
        rows.add(shieldHead())
        rows.toggle("Block ads and trackers", null, p.adblock) { p.adblock = it }
        Group.entries.chunked(2).forEachIndexed { i, pair ->
            val line = LinearLayout(this).apply { orientation = LinearLayout.HORIZONTAL }
            pair.forEachIndexed { j, g -> line.addView(groupTile(g), LinearLayout.LayoutParams(0, -1, 1f).apply { if (j > 0) marginStart = ui.dp(10) }) }
            rows.free(line, if (i == 0) 16 else 10)
        }
    }

    private fun results(col: LinearLayout) {
        val rows = Rows(ui, col, query)
        Group.entries.forEach { g -> rows.section(g.title); fill(g, rows) }
        if (rows.count == 0) col.addView(ui.emptyState(R.drawable.ic_search, "Nothing found", "Try another word, for example theme, cookies or tabs."))
    }

    private fun profileCard(): View {
        val me = Profiles.get(this, Profile.slot) ?: Profiles.list(this).first()
        val mail = if (Sync.available) Sync.account() else ""
        return ui.row(AccountPhoto.view(ui, me.slot, me.name, Palette.ACCENTS[me.color] ?: ui.pal.accent, 52, 22f)).apply {
            setPadding(ui.dp(14), ui.dp(14), ui.dp(12), ui.dp(14))
            background = ui.ripple(ui.cardBg(), 10)
            addView(LinearLayout(this@SettingsActivity).apply {
                orientation = LinearLayout.VERTICAL
                addView(ui.text(me.name, 17.5f, ui.pal.fg, bold = true).apply { setSingleLine(); ellipsize = TextUtils.TruncateAt.END })
                addView(ui.text(mail.ifEmpty { "Link a Google account to sync" }, 13f, ui.pal.dim).apply { setSingleLine(); ellipsize = TextUtils.TruncateAt.END })
            }, LinearLayout.LayoutParams(0, -2, 1f).apply { marginStart = ui.dp(14) })
            addView(ui.text("Profiles", 13.5f, ui.pal.accentText, bold = true).apply {
                gravity = Gravity.CENTER
                background = ui.round(ui.tint(ui.pal.accent, 0x24), 9)
                setPadding(ui.dp(12), 0, ui.dp(12), 0)
            }, LinearLayout.LayoutParams(-2, ui.dp(34)))
            contentDescription = "Profile ${me.name}"
            setOnClickListener { ProfilesUi(this@SettingsActivity, ui) { Motion.recreate(this@SettingsActivity) }.show() }
            Motion.press(this, .98f)
        }
    }

    private fun defaultCard(): View {
        val a = ui.pal.accent
        val on = ui.pal.onAccent
        return ui.row(ui.icon(R.drawable.ic_globe, 44, 10, on).apply { background = ui.round(Glass.alpha(on, 0x22), 10) }).apply {
            setPadding(ui.dp(14), ui.dp(14), ui.dp(14), ui.dp(14))
            background = ui.ripple(GradientDrawable(GradientDrawable.Orientation.TL_BR, intArrayOf(Glass.mix(a, 0xFFFFFFFF.toInt(), .18f), Glass.mix(a, 0xFF3B5BDB.toInt(), .18f))).apply { cornerRadius = ui.dp(10f) }, 10)
            addView(LinearLayout(this@SettingsActivity).apply {
                orientation = LinearLayout.VERTICAL
                addView(ui.text("Make Ferrow your default browser", 15.5f, on, bold = true))
                addView(ui.text("Links from other apps open here", 13f, Glass.alpha(on, 0xC8)))
            }, LinearLayout.LayoutParams(0, -2, 1f).apply { marginStart = ui.dp(14) })
            setOnClickListener { DefaultBrowser.request(this@SettingsActivity) }
            Motion.press(this, .98f)
        }
    }

    /** What the blocker did: all time, today, and the last seven days as bars. */
    private fun shieldHead(): View {
        val s = Stats.snapshot()
        return ui.row().apply {
            setPadding(ui.dp(16), ui.dp(16), ui.dp(16), ui.dp(14))
            addView(LinearLayout(this@SettingsActivity).apply {
                orientation = LinearLayout.VERTICAL
                addView(ui.row(ui.icon(R.drawable.ic_shield, 18, 0, ui.pal.accentText), ui.text("Ads and trackers blocked", 13f, ui.pal.dim, bold = true).apply { setPadding(ui.dp(8), 0, 0, 0) }))
                addView(ui.text(Sheet.fmt(s.total), 32f, ui.pal.fg, bold = true).apply { letterSpacing = -.02f; setPadding(0, ui.dp(6), 0, 0) })
                addView(ui.text("${Sheet.fmt(s.today)} today · about ${Stats.bytes(s.bytesSaved)} saved", 13f, ui.pal.dim))
            }, LinearLayout.LayoutParams(0, -2, 1f))
            addView(WeekBars(this@SettingsActivity, ui.pal, s.last7), LinearLayout.LayoutParams(ui.dp(92), ui.dp(64)).apply { marginStart = ui.dp(12) })
        }
    }

    private fun groupTile(g: Group): View = LinearLayout(this).apply {
        orientation = LinearLayout.VERTICAL
        setPadding(ui.dp(14), ui.dp(14), ui.dp(12), ui.dp(13))
        minimumHeight = ui.dp(112)
        background = ui.ripple(ui.cardBg(), 10)
        addView(ui.tile(g.icon, g.color))
        addView(ui.text(g.title, 15.5f, ui.pal.fg, bold = true).apply { setSingleLine(); ellipsize = TextUtils.TruncateAt.END; setPadding(0, ui.dp(11), 0, ui.dp(1)) })
        addView(ui.text(summary(g), 12.5f, ui.pal.dim).apply { setSingleLine(); ellipsize = TextUtils.TruncateAt.END })
        contentDescription = g.title + ", " + summary(g)
        setOnClickListener { open(g) }
        Motion.press(this, .96f)
    }

    private fun summary(g: Group): String = when (g) {
        Group.LOOK -> THEMES.first { it.first == p.theme }.second + " · " + p.accent.replaceFirstChar(Char::uppercase)
        Group.BARS -> if (p.addressTop) "Address bar on top" else "Address bar at the bottom"
        Group.TABS -> if (p.tabStrip) "Tab strip on" else "Tab strip off"
        Group.BROWSING -> p.engineLabel
        Group.PRIVACY -> when { !p.adblock -> "Blocking off"; p.allowSites.isEmpty() -> "Blocking on every site"; else -> "Off on ${p.allowSites.size} sites" }
        Group.PASSWORDS -> if (p.savePasswords) "Saves and fills" else "Not saving"
        Group.DOWNLOADS -> "${p.dlConnections} connection${if (p.dlConnections == 1) "" else "s"} per file"
        Group.MEDIA -> if (p.videoPlayer) "Ferrow player" else "Site players"
        Group.EXTENSIONS -> Extensions.list.size.let { if (it == 0) "None yet" else "$it installed" }
        Group.SYNC -> if (Sync.available && Sync.signedIn) Sync.error().ifEmpty { "On" } else "Off"
        Group.BACKUP -> "Other browsers, backup"
        Group.ABOUT -> "Ferrow ${BuildConfig.VERSION_NAME}"
    }

    // ------------------------------------------------------------ groups

    /** Rows of a group. Also called for every group by the search, so it must not add anything outside [rows]. */
    private fun fill(g: Group, rows: Rows) {
        val search = group == null
        fun next(label: String) { if (!search) rows.section(label) }
        when (g) {
            Group.LOOK -> {
                rows.segments("Theme", THEMES, p.theme) { p.theme = it; Motion.recreate(this) }
                rows.swatches("Accent color", Palette.ACCENTS, p.accent) { p.accent = it; Motion.recreate(this) }
                next("Websites")
                rows.segments("Text size", listOf(80, 90, 100, 110, 125, 150).map { "$it" to "$it" }, p.textZoom.toString(), "Percent, on every site") { p.textZoom = it.toInt() }
                rows.toggle("Darken websites", "Dark version of sites that have none (dark themes only)", p.darkenPages) { p.darkenPages = it }
            }
            Group.BARS -> {
                rows.segments("Address bar", listOf("top" to "Top", "bottom" to "Bottom"), if (p.addressTop) "top" else "bottom", "Bottom is easier with one hand") { p.addressTop = it == "top" }
                rows.link("Address bar buttons", p.rowButtons.joinToString(" · ") { it.label } + if (p.bottomBar) "\nButtons also in the bottom toolbar are hidden here" else "") { editButtons(true) }
                rows.toggle("Blocked count in the address bar", "The menu always shows it", p.shieldInAddress) { p.shieldInAddress = it }
                next("Bottom toolbar")
                rows.toggle("Bottom toolbar", "Panel, incognito, ad blocker, notes and more. Long-press it to change", p.bottomBar) { p.bottomBar = it; if (!search) rebuild() }
                rows.link("Bottom toolbar buttons", p.barButtons.joinToString(" · ") { it.label }) { editButtons(false) }
                next("Gestures")
                rows.toggle("Swipe toolbar to switch tabs", "Swipe left or right on the toolbar; swipe toward the page opens the tab manager", p.swipeTabs) { p.swipeTabs = it }
                rows.toggle("Pull down to refresh", "At the top of a page, pull down to load it again", p.pullRefresh) { p.pullRefresh = it }
                rows.segments("Swipe from the screen edge", listOf("back" to "Both go back", "forward" to "Right goes forward"), if (p.edgeForward) "forward" else "back",
                    "The left edge always goes back. Forward needs gesture navigation on Android 14 or newer") { p.edgeForward = it == "forward" }
            }
            Group.TABS -> {
                rows.toggle("Tab strip", "Desktop-style tabs above the address bar", p.tabStrip) { p.tabStrip = it }
                rows.toggle("Open new tabs next to the current tab", null, p.newTabNext) { p.newTabNext = it }
                rows.toggle("Restore tabs on start", null, p.restoreTabs) { p.restoreTabs = it }
                rows.segments("Tabs kept loaded", listOf("0" to "All", "2" to "2", "3" to "3", "4" to "4", "6" to "6", "8" to "8"), p.maxLive.toString(),
                    "All: tabs never reload. Fewer: less memory") { p.maxLive = it.toInt() }
            }
            Group.BROWSING -> {
                rows.choice("Search engine", Engine.entries.map { it.name to it.label } + (Prefs.CUSTOM_ENGINE to "Your own search address"), p.engineRaw) {
                    if (it == Prefs.CUSTOM_ENGINE) editSearch() else { p.engineRaw = it; rebuild() } }
                if (p.customEngine) rows.link("Your own search address", p.customSearch) { editSearch() }
                rows.link("Home page", p.homeUrl.ifBlank { "Ferrow start page" }) { editHome() }
                rows.toggle("Desktop site by default", if (Tablet.device(this)) "Sites open like on a computer" else null, p.desktopDefault) { p.desktopDefault = it }
                next("Suggestions")
                rows.toggle("From history and bookmarks", "Suggestions while you type", p.suggestions) { p.suggestions = it }
                if (!p.customEngine) rows.toggle("From ${p.engine.label}", "What you type is sent to the search engine. Never in incognito", p.remoteSuggestions) { p.remoteSuggestions = it }
                next("Links from other apps")
                rows.link("Default browser", if (DefaultBrowser.isDefault(this)) "Ferrow is your default browser" else "Another browser opens links now") { DefaultBrowser.request(this) }
            }
            Group.PRIVACY -> {
                rows.toggle("Block ads and trackers", "uBlock Origin and EasyList filter lists", p.adblock) { p.adblock = it }
                rows.toggle("Block tap-to-ad pop-ups", "Pop-ups and redirects to ad sites from a tap anywhere on the page", p.blockTapAds) { p.blockTapAds = it }
                rows.toggle("Strict pop-up blocking", "Only a tap on a real link opens another site. Always on in incognito", p.strictPopups) { p.strictPopups = it }
                rows.link("Sites with ad blocking off", null, value = p.allowSites.size.let { if (it == 0) "None" else "$it" }) { editAllowSites() }
                rows.link("Update filter lists", if (Filters.rules > 0) "%,d rules".format(java.util.Locale.US, Filters.rules) else "Loading…") {
                    toast("Updating filter lists…")
                    Filters.updateNow(applicationContext) { ok -> runOnUiThread { toast(if (ok) "Filter lists updated" else "No update (offline?)"); if (!isDestroyed) rebuild() } }
                }
                next("Sites")
                rows.toggle("HTTPS only", "Opens sites over a secure connection and warns before one that has none", p.httpsOnly) { p.httpsOnly = it }
                rows.link("Site permissions", "Camera, microphone, location, protected video", value = SitePerms.all(this).size.let { if (it == 0) "None" else "$it" }) { sitePermissions() }
                next("Data")
                rows.toggle("Block third-party cookies", null, p.blockThirdPartyCookies) { p.blockThirdPartyCookies = it }
                rows.item("Clear browsing data", "History, cookies, cache", danger = true) { clearData() }
                next("Incognito")
                // One incognito window for all profiles; it reads the default profile's settings.
                if (!Profile.isDefault) rows.note("Incognito settings are in the default profile.") else {
                rows.toggle("Lock incognito tabs", "Coming back to them asks for your screen lock", p.incognitoLock) { lockIncognito(it) }
                rows.segments("Close incognito tabs after leaving", listOf("0" to "Never", "5" to "5 min", "15" to "15 min", "60" to "1 h"), p.incognitoClose.toString(),
                    "Counted from the moment you leave the incognito window") { p.incognitoClose = it.toInt() }
                rows.toggle("Keep incognito downloads private", "They stay inside Ferrow: not in the gallery, the Downloads folder or the normal list", p.privateDownloads) { p.privateDownloads = it }
                rows.link("Sites always opened in incognito", "Added in site information. Ferrow does not store their names", value = IncognitoSites.count(this).let { if (it == 0) "None" else "$it" }) { clearIncognitoSites() }
                rows.toggle("Allow screenshots in incognito", "Off: the incognito window is hidden in screenshots and recent apps", p.incognitoScreenshots) { p.incognitoScreenshots = it }
                }
            }
            Group.PASSWORDS -> {
                rows.link("Passwords, cards and addresses", "Locked with your screen lock") { startActivity(Intent(this, Profile.cls(PasswordsActivity::class.java))) }
                rows.toggle("Offer to save passwords", "Off: Android autofill (Google, Bitwarden …) fills instead", p.savePasswords) { p.savePasswords = it }
                rows.toggle("Save and fill payment cards", "Filling asks for your screen lock. The security code (CVC) is never saved", p.saveCards) { p.saveCards = it }
                rows.toggle("Save and fill addresses", null, p.saveAddresses) { p.saveAddresses = it }
                rows.link("Import passwords", "From other browsers and password managers") { open(Group.BACKUP) }
            }
            Group.DOWNLOADS -> {
                rows.link("Open downloads", "Pause, resume, open, verify") { startActivity(Intent(this, DownloadsActivity::class.java)) }
                rows.segments("Connections per file", listOf("1" to "1", "2" to "2", "4" to "4", "8" to "8"), p.dlConnections.toString(),
                    "1 is gentle on servers, 8 is the fastest") { p.dlConnections = it.toInt() }
            }
            Group.MEDIA -> {
                rows.toggle("Use Ferrow video player", "Gestures, speed, quality and subtitles, the same on every site. Off: videos keep the site's own player", p.videoPlayer) { p.videoPlayer = it; if (!search) rebuild() }
                if (p.videoPlayer) {
                    rows.toggle("Also inside the page", "Off: Ferrow's player only in full screen", p.videoInline) { p.videoInline = it }
                    rows.link("Sites with their own player", null, value = p.sitePlayers.size.let { if (it == 0) "None" else "$it" }) { editSitePlayers() }
                }
                rows.toggle("Open PDFs in Ferrow", "PDF links open in Ferrow's viewer (zoom, search, download). Off: they download", p.pdfViewer) { p.pdfViewer = it }
            }
            Group.EXTENSIONS -> rows.link("Extensions", "Chrome extensions, user scripts, my filters") { open(g) }
            Group.SYNC -> if (Sync.available) rows.link("Sync", "Bookmarks, history, tabs, notes and passwords through your Google Drive") { open(g) }
            Group.BACKUP -> rows.link("Import and export", "Bookmarks, history and passwords from other browsers; Ferrow backup") { open(g) }
            Group.ABOUT -> {
                if (!search) rows.free(aboutCard())
                rows.link("Check for updates", "Version ${BuildConfig.VERSION_NAME}") { Updates.manual(this, ui, p) { open(it) } }
                rows.toggle("Check for updates automatically", "Every 12 hours; you choose when to install", p.autoUpdate) { p.autoUpdate = it }
                EngineUpdate.installed?.let { e ->
                    val newer = EngineUpdate.newer(p)
                    rows.link("Web engine", if (newer == null) "Chromium ${e.version}, updated by Google Play" else "Chromium ${e.version}. Version $newer is available: tap to update") {
                        if (newer != null) EngineUpdate.openStore(this)
                        else EngineUpdate.check(p) { v -> if (!isFinishing) { if (v == null) toast("No newer web engine found") else rebuild() } }
                    }
                }
                next("Project")
                rows.link("Source code", "github.com/serdevir91/ferrow") { open("https://github.com/serdevir91/ferrow") }
                rows.link("Open-source licenses") { ui.dialog().setTitle("Licenses").setMessage(LICENSES).setPositiveButton("OK", null).show() }
            }
        }
    }

    private fun aboutCard(): View = LinearLayout(this).apply {
        orientation = LinearLayout.VERTICAL
        gravity = Gravity.CENTER_HORIZONTAL
        setPadding(ui.dp(20), ui.dp(26), ui.dp(20), ui.dp(24))
        background = ui.cardBg()
        addView(android.widget.ImageView(this@SettingsActivity).apply { setImageDrawable(packageManager.getApplicationIcon(packageName)) }, LinearLayout.LayoutParams(ui.dp(68), ui.dp(68)))
        addView(ui.text("Ferrow", 22f, ui.pal.fg, bold = true).apply { gravity = Gravity.CENTER; setPadding(0, ui.dp(12), 0, ui.dp(4)) })
        addView(ui.text("Free and open source. No ads, no paid features, no tracking. Ever.", 14f, ui.pal.dim).apply { gravity = Gravity.CENTER })
    }

    @Deprecated("Simple activity results")
    override fun onActivityResult(requestCode: Int, resultCode: Int, data: Intent?) {
        @Suppress("DEPRECATION") super.onActivityResult(requestCode, resultCode, data)
        if (ScreenLock.result(requestCode, resultCode)) return
        if (DefaultBrowser.onResult(this, requestCode)) { rebuild(); return }
        val url = data?.getStringExtra("url")
        if (resultCode == RESULT_OK && url != null) open(url) else rebuild()
    }

    /** Opens [url] in the browser and closes settings. */
    private fun open(url: String) {
        setResult(RESULT_OK, Intent().putExtra("url", url))
        finish()
    }

    private fun toast(s: String) = Notice.show(this, ui, s)

    // ------------------------------------------------------------ editors

    /** Order and visibility of toolbar buttons: checkbox to show, arrows to move. */
    private fun editButtons(row: Boolean) {
        val all = Action.entries.filter { row || it != Action.ADDRESS }
        val shown = (if (row) p.rowButtons else p.barButtons).toMutableList()
        val order = (shown + all.filter { it !in shown }).toMutableList()
        val lv = ListView(this)
        val adapter = object : BaseAdapter() {
            override fun getCount() = order.size
            override fun getItem(i: Int) = order[i]
            override fun getItemId(i: Int) = i.toLong()
            override fun getView(i: Int, convert: View?, parent: android.view.ViewGroup?): View {
                val a = order[i]
                val cb = CheckBox(this@SettingsActivity).apply {
                    isChecked = a in shown
                    isEnabled = a != Action.ADDRESS
                    buttonTintList = ColorStateList.valueOf(ui.pal.accent)
                    setOnCheckedChangeListener { _, on -> if (on) shown.add(a) else shown.remove(a) }
                }
                val ic = ui.icon(a.icon, 36, 8, ui.pal.fg)
                val label = ui.text(a.label, 15f)
                fun move(d: Int) {
                    val j = i + d
                    if (j !in order.indices) return
                    order[i] = order[j]; order[j] = a
                    notifyDataSetChanged()
                }
                return ui.row(cb, ic).apply {
                    setPadding(ui.dp(8), 0, ui.dp(4), 0)
                    addView(label, LinearLayout.LayoutParams(0, -2, 1f))
                    addView(ui.icon(R.drawable.ic_up, 40, 8, ui.pal.dim, "Move up") { move(-1) })
                    addView(ui.icon(R.drawable.ic_down, 40, 8, ui.pal.dim, "Move down") { move(1) })
                }
            }
        }
        lv.adapter = adapter
        ui.dialog().setTitle(if (row) "Address bar buttons" else "Bottom toolbar buttons").setView(lv)
            .setPositiveButton("Save") { _, _ ->
                val result = order.filter { it in shown }
                if (row) p.rowButtons = result else p.barButtons = result
                rebuild()
            }
            .setNeutralButton("Reset") { _, _ ->
                if (row) p.rowButtons = p.defaultRow else p.barButtons = Prefs.DEFAULT_BAR
                rebuild()
            }
            .setNegativeButton("Cancel", null).show()
    }

    private fun editHome() {
        val input = EditText(this).apply {
            setText(p.homeUrl)
            hint = "Empty = Ferrow start page"
            setSingleLine()
        }
        val box = LinearLayout(this).apply { setPadding(ui.dp(20), ui.dp(8), ui.dp(20), 0); addView(input, LinearLayout.LayoutParams(-1, -2)) }
        ui.dialog().setTitle("Home page").setView(box)
            .setPositiveButton("Save") { _, _ ->
                val t = input.text.toString().trim()
                val url = if (t.isEmpty()) "" else WebRules.typed(t)?.url
                if (url == null || (url.isNotEmpty() && !WebRules.isWeb(url))) toast("Not a web address") else p.homeUrl = url
                rebuild()
            }
            .setNeutralButton("Start page") { _, _ -> p.homeUrl = ""; rebuild() }
            .setNegativeButton("Cancel", null).show()
    }

    /** The user's own search engine: an address with %s where the words go. */
    private fun editSearch() {
        val input = EditText(this).apply {
            setText(p.customSearch)
            hint = "https://example.com/search?q=%s"
            inputType = android.text.InputType.TYPE_CLASS_TEXT or android.text.InputType.TYPE_TEXT_VARIATION_URI
            setSingleLine()
        }
        val box = LinearLayout(this).apply { setPadding(ui.dp(20), ui.dp(8), ui.dp(20), 0); addView(input, LinearLayout.LayoutParams(-1, -2)) }
        ui.dialog().setTitle("Your own search address").setMessage("Write %s where the search words go.").setView(box)
            .setPositiveButton("Save") { _, _ ->
                val t = WebRules.searchTemplate(input.text.toString())
                if (t == null) toast("Needs an https address with %s in it") else { p.customSearch = t; p.engineRaw = Prefs.CUSTOM_ENGINE }
                rebuild()
            }.setNegativeButton("Cancel") { _, _ -> rebuild() }.show()
    }

    /** Sites with a stored permission decision; a tap forgets one site, so it has to ask again. */
    private fun sitePermissions() {
        val all = SitePerms.all(this)
        val sh = Sheet(ui)
        sh.title("Site permissions", if (all.isEmpty()) "No site has a stored decision" else "Tap a site to forget its decisions", R.drawable.ic_lock)
        if (all.isEmpty()) sh.note("Sites ask when they need your camera, microphone or location. Your answers for a site show up here.")
        for ((site, list) in all) sh.item(list[0].first.icon, site.removePrefix("https://"),
            list.joinToString(", ") { (k, on) -> "${k.label} ${if (on) "allowed" else "blocked"}" }) {
            list.forEach { SitePerms.set(this, it.first, site, null) }
            sh.dismiss()
            toast("${site.removePrefix("https://")} has to ask again")
            rebuild()
        }
        if (all.size > 1) sh.button("Forget all") { SitePerms.clearAll(this); sh.dismiss(); toast("Every site has to ask again"); rebuild() }
        sh.show()
    }

    private fun editAllowSites() {
        val sites = p.allowSites.sorted()
        if (sites.isEmpty()) {
            ui.dialog().setTitle("Sites with ad blocking off")
                .setMessage("None. Turn blocking off for a site from the shield in the address bar or the menu.")
                .setPositiveButton("OK", null).show()
            return
        }
        val checked = BooleanArray(sites.size)
        ui.dialog().setTitle("Turn blocking back on for").setMultiChoiceItems(sites.toTypedArray(), checked) { _, i, on -> checked[i] = on }
            .setPositiveButton("Turn on") { _, _ ->
                p.allowSites = sites.filterIndexed { i, _ -> !checked[i] }.toSet()
                rebuild()
            }.setNegativeButton("Cancel", null).show()
    }

    private fun editSitePlayers() {
        val sites = p.sitePlayers.sorted()
        if (sites.isEmpty()) {
            ui.dialog().setTitle("Sites with their own player")
                .setMessage("None. Choose \"Use the site's player\" in the player's menu, or switch it in site information.")
                .setPositiveButton("OK", null).show()
            return
        }
        val checked = BooleanArray(sites.size)
        ui.dialog().setTitle("Use Ferrow's player again on").setMultiChoiceItems(sites.toTypedArray(), checked) { _, i, on -> checked[i] = on }
            .setPositiveButton("Use Ferrow's") { _, _ ->
                p.sitePlayers = sites.filterIndexed { i, _ -> !checked[i] }.toSet()
                rebuild()
            }.setNegativeButton("Cancel", null).show()
    }

    /** Turning the lock off needs the screen lock too; otherwise it would protect nothing. */
    private fun lockIncognito(on: Boolean) {
        if (on && !ScreenLock.available(this)) {
            ui.dialog().setTitle("No screen lock").setMessage("Set a PIN, pattern or fingerprint in Android settings first.").setPositiveButton("OK", null).show()
            rebuild()
            return
        }
        ScreenLock.ask(this, if (on) "Lock incognito tabs" else "Turn off the incognito lock") { ok -> if (ok) p.incognitoLock = on; if (!isDestroyed) rebuild() }
    }

    private fun clearIncognitoSites() {
        val n = IncognitoSites.count(this)
        val d = ui.dialog().setTitle("Sites always opened in incognito")
        if (n == 0) d.setMessage("None. Open a site, tap the icon in the address bar and turn on \"Always open in incognito\".").setPositiveButton("OK", null)
        else d.setMessage((if (n == 1) "1 site is" else "$n sites are") + " on the list. Their names are not stored. To remove one, open it and turn the switch off in site information.")
            .setPositiveButton("Clear the list") { _, _ -> IncognitoSites.clear(this); rebuild() }.setNegativeButton("Cancel", null)
        d.show()
    }

    /** First how far back, then what. WebView can only delete cookies and cache as a whole, so a time range is history only. */
    private fun clearData() {
        val h = 3_600_000L
        val ranges = listOf("Last hour" to h, "Last 24 hours" to 24 * h, "Last 7 days" to 7 * 24 * h, "All time" to 0L)
        ui.dialog().setTitle("Clear browsing data from").setItems(ranges.map { it.first }.toTypedArray()) { _, i ->
            val (name, back) = ranges[i]
            if (back == 0L) clearAll() else ui.dialog().setTitle("Clear history: ${name.lowercase()}?")
                .setMessage("Pages visited in this time leave the history. Cookies and cached files have no dates here; they can only be cleared for all time.")
                .setPositiveButton("Clear") { _, _ ->
                    val since = System.currentTimeMillis() - back
                    Store.io.execute { Store.get(this).clearHistory(since) }
                    toast("History cleared: ${name.lowercase()}")
                }.setNegativeButton("Cancel", null).show()
        }.setNegativeButton("Cancel", null).show()
    }

    private fun clearAll() {
        val items = arrayOf("Browsing history", "Cookies and site data", "Cached images and files")
        val checked = booleanArrayOf(true, false, true)
        ui.dialog().setTitle("Clear browsing data, all time").setMultiChoiceItems(items, checked) { _, i, on -> checked[i] = on }
            .setPositiveButton("Clear") { _, _ ->
                if (checked[0]) Store.io.execute { Store.get(this).clearHistory() }
                if (checked[1]) { CookieManager.getInstance().removeAllCookies(null); WebStorage.getInstance().deleteAllData() }
                if (checked[2]) WebView(this).apply { clearCache(true); destroy() }
                toast("Cleared")
            }.setNegativeButton("Cancel", null).show()
    }

    companion object {
        /** Opens this group ([Group] name) at once. */
        const val EXTRA_GROUP = "group"
        private val THEMES = listOf("system" to "System", "light" to "Light", "dark" to "Dark", "black" to "Black")
        private const val LICENSES = "Ferrow is MIT licensed.\n\n" +
            "adblock-rust (Brave Software) - MPL-2.0\n" +
            "EasyList, EasyPrivacy (The EasyList authors) - GPLv3 / CC BY-SA 3.0\n" +
            "uBlock Origin filter lists, uAssets (Raymond Hill and contributors) - GPLv3, downloaded at runtime\n" +
            "jni-rs - MIT / Apache-2.0\n" +
            "pdf.js (Mozilla) - Apache-2.0; OpenJPEG - BSD-2; PDFium JBIG2, Foxit fonts - BSD-3; qcms - MIT\n" +
            "hls.js (Dailymotion and contributors) - Apache-2.0\n" +
            "Material icons (Google) - Apache-2.0\n\n" +
            "Pages are shown by Android System WebView (Chromium)."
    }
}

/** Seven small bars without labels; the last one is today. */
private class WeekBars(ctx: Context, private val pal: Palette, private val v: LongArray) : View(ctx) {
    private val p = Paint(Paint.ANTI_ALIAS_FLAG)
    private val r = RectF()
    init { contentDescription = "Blocked in the last seven days" }
    override fun onDraw(c: Canvas) {
        val d = resources.displayMetrics.density
        val gap = 5 * d
        val w = (width - gap * (v.size - 1)) / v.size
        val max = maxOf(v.maxOrNull() ?: 0L, 1L)
        v.forEachIndexed { i, n ->
            val h = maxOf(5 * d, height * n.toFloat() / max)
            val x = i * (w + gap)
            p.color = if (i == v.size - 1) pal.accent else Glass.alpha(pal.accent, 0x4D)
            r.set(x, height - h, x + w, height.toFloat())
            c.drawRoundRect(r, 3 * d, 3 * d, p)
        }
    }
}
