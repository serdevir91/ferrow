package com.erdevirlabs.ferrow

import android.content.Context
import android.content.SharedPreferences
import java.net.URLEncoder
import kotlin.properties.ReadWriteProperty
import kotlin.reflect.KProperty

/** Toolbar actions. Users choose which ones appear in the address row and the bottom bar, and in which order. */
enum class Action(val label: String, val icon: Int) {
    ADDRESS("Address bar", R.drawable.ic_search),
    BACK("Back", R.drawable.ic_back),
    FORWARD("Forward", R.drawable.ic_forward),
    RELOAD("Reload", R.drawable.ic_reload),
    HOME("Home", R.drawable.ic_home),
    TABS("Tabs", R.drawable.ic_tabs),
    NEW_TAB("New tab", R.drawable.ic_add),
    MENU("Menu", R.drawable.ic_menu_grid),
    BOOKMARK("Bookmark", R.drawable.ic_star_border),
    SHARE("Share", R.drawable.ic_share),
    FIND("Find in page", R.drawable.ic_find),
    DESKTOP("Desktop site", R.drawable.ic_desktop),
    HISTORY("History", R.drawable.ic_history),
    DOWNLOADS("Downloads", R.drawable.ic_download),
    SETTINGS("Settings", R.drawable.ic_settings),
    PANEL("Panel", R.drawable.ic_panel),
    INCOGNITO("New incognito tab", R.drawable.ic_incognito),
    SHIELD("Ad blocker", R.drawable.ic_shield),
    EXTENSIONS("Extensions", R.drawable.ic_extension),
    BOOKMARKS("Bookmarks", R.drawable.ic_star),
    NOTES("Notes", R.drawable.ic_note),
    DARK_PAGES("Dark pages", R.drawable.ic_dark),
    CLOSE_TAB("Close tab", R.drawable.ic_close),
    SCROLL_TOP("Scroll to top", R.drawable.ic_up_top);

    companion object {
        fun parse(s: String, fallback: List<Action>): List<Action> {
            val list = s.split(',').mapNotNull { n -> entries.firstOrNull { it.name == n.trim() } }.distinct()
            return list.ifEmpty { fallback }
        }
    }
}

enum class Engine(val label: String, val template: String) {
    GOOGLE("Google", "https://www.google.com/search?q=%s"),
    DUCKDUCKGO("DuckDuckGo", "https://duckduckgo.com/?q=%s"),
    BING("Bing", "https://www.bing.com/search?q=%s"),
    BRAVE("Brave Search", "https://search.brave.com/search?q=%s"),
    STARTPAGE("Startpage", "https://www.startpage.com/do/search?query=%s"),
    ECOSIA("Ecosia", "https://www.ecosia.org/search?q=%s"),
    YANDEX("Yandex", "https://yandex.com/search/?text=%s");

    fun url(q: String): String = template.replace("%s", URLEncoder.encode(q, "UTF-8"))
}

/** All user settings, stored in SharedPreferences "ferrow" (other profiles: "p<n>_ferrow", see [Profile]). */
class Prefs(private val ctx: Context, multiProcess: Boolean = false) {
    // The incognito window runs in its own process; MODE_MULTI_PROCESS re-reads the file changed by the main one.
    @Suppress("DEPRECATION")
    val sp: SharedPreferences = ctx.getSharedPreferences(Profile.name("ferrow"), if (multiProcess) Context.MODE_MULTI_PROCESS else Context.MODE_PRIVATE)

    var theme by str("theme", "dark")            // system | light | dark | black
    var accent by str("accent", "sky")
    // The bars have a second set of values for tablets, which start with the toolbar of a computer (see [Tablet]).
    // Own keys, so sync never puts a phone's layout on a tablet or the other way round.
    var addressTop by either(wide, bool("addressTop", false), bool("tabletAddressTop", true))
    var tabStrip by either(wide, bool("tabStrip", true), bool("tabletTabStrip", true))
    var bottomBar by either(wide, bool("bottomBar", false), bool("tabletBottomBar", false))
    var rowButtonsRaw by either(wide, str("rowButtons", DEFAULT_ROW.joinToString(",") { it.name }), str("tabletRowButtons", TABLET_ROW.joinToString(",") { it.name }))
    var barButtonsRaw by str("barButtons", DEFAULT_BAR.joinToString(",") { it.name })
    var swipeTabs by bool("swipeTabs", true)
    var engineRaw by str("engine", Engine.GOOGLE.name)
    var homeUrl by str("homeUrl", "")
    var textZoom by int("textZoom", 100)
    var darkenPages by bool("darkenPages", false)
    var desktopDefault by either({ Tablet.device(ctx) }, bool("desktopDefault", false), bool("tabletDesktopSites", true))
    /** Tabs from before tablets asked for desktop sites were switched over once. */
    var tabletTabs by bool("tabletTabs", false)
    var adblock by bool("adblock", true)
    var blockThirdPartyCookies by bool("block3pCookies", true)
    /** Awake WebViews; 0 = unlimited (tabs never reload when switching). */
    var maxLive by int("maxLive", 0)
    var restoreTabs by bool("restoreTabs", true)
    /** Back gesture from the right screen edge goes forward (Android 14+ gesture navigation); off = both edges go back. */
    var edgeForward by bool("edgeForward", true)
    /** Pulling down at the top of a page loads it again. */
    var pullRefresh by bool("pullRefresh", true)
    /** Blocked-count button inside the address field; off by default (the menu card shows the count). */
    var shieldInAddress by bool("shieldInAddress", false)
    /** Full-screen videos and video links open in Ferrow's own player. */
    var videoPlayer by bool("videoPlayer", true)
    /** Ferrow's controls also on videos inside the page, not only in full screen. */
    var videoInline by bool("videoInline", true)
    /** Hosts that keep their own video player (without "www."). */
    var sitePlayers: Set<String>
        get() = sp.getStringSet("sitePlayers", emptySet())!!.toSet()
        set(v) { sp.edit().putStringSet("sitePlayers", v).apply() }
    /** PDF links open in Ferrow's PDF viewer instead of downloading. */
    var pdfViewer by bool("pdfViewer", true)
    /** Blocks pop-ups and redirects that a tap anywhere on the page opens (ad click-jacking). */
    var blockTapAds by bool("blockTapAds", true)
    /** Only links may open other sites in a new window, buttons may not. Always so in incognito. */
    var strictPopups by bool("strictPopups", true)
    var gestureTipShown by bool("gestureTipShown", false)
    /** The one-time "make Ferrow your default browser?" question was shown. */
    var defaultAsked by bool("defaultAsked", false)
    var newTabNext by bool("newTabNext", true)
    /** Password manager: offer to save logins, show the fill bar on login fields. */
    var savePasswords by bool("savePasswords", true)
    /** Offer to save payment cards / addresses and to fill them. */
    var saveCards by bool("saveCards", true)
    var saveAddresses by bool("saveAddresses", true)
    /** Hosts where Ferrow never offers to save a password. */
    var neverSaveSites: Set<String>
        get() = sp.getStringSet("neverSaveSites", emptySet())!!.toSet()
        set(v) { sp.edit().putStringSet("neverSaveSites", v).apply() }
    /** Download manager: parallel connections per file (1..8) when the server supports ranges. */
    var dlConnections by int("dlConnections", 4)
    var suggestions by bool("suggestions", true)
    var remoteSuggestions by bool("remoteSuggestions", true)
    var incognitoScreenshots by bool("incognitoScreenshots", false)
    /** Coming back to the incognito window asks for the screen lock. */
    var incognitoLock by bool("incognitoLock", false)
    /** Incognito tabs close this many minutes after the window was left; 0 = never. */
    var incognitoClose by int("incognitoClose", 0)
    /** Downloads from incognito stay inside Ferrow and out of the Downloads folder, the gallery and the normal list. */
    var privateDownloads by bool("privateDownloads", true)
    var autoUpdate by bool("autoUpdate", true)
    /** The user's own search address with `%s` for the words; used while [engineRaw] is [CUSTOM_ENGINE]. */
    var customSearch by str("customSearch", "")
    /** Pages open over https; http only after a warning page. */
    var httpsOnly by bool("httpsOnly", false)
    var lastUpdateCheck by long("lastUpdateCheck", 0L)
    var laterUpdate by str("laterUpdate", "")
    /** Web engine (EngineUpdate): last check, newer version found, version the user was told about. */
    var engineCheckAt by long("engineCheckAt", 0L)
    var engineLatest by str("engineLatest", "")
    var engineSeen by str("engineSeen", "")
    var laterUpdateAt by long("laterUpdateAt", 0L)

    var rowButtons: List<Action>
        get() = Action.parse(rowButtonsRaw, defaultRow).let { if (Action.ADDRESS in it) it else listOf(Action.ADDRESS) + it }
        set(v) { rowButtonsRaw = v.joinToString(",") { it.name } }
    val defaultRow: List<Action> get() = if (wide()) TABLET_ROW else DEFAULT_ROW
    var barButtons: List<Action>
        get() = Action.parse(barButtonsRaw, DEFAULT_BAR).filter { it != Action.ADDRESS }
        set(v) { barButtonsRaw = v.joinToString(",") { it.name } }
    val engine: Engine get() = Engine.entries.firstOrNull { it.name == engineRaw } ?: Engine.GOOGLE
    /** The own search engine is chosen and usable (no suggestions then: they would go to another company). */
    val customEngine: Boolean get() = engineRaw == CUSTOM_ENGINE && WebRules.searchTemplate(customSearch) != null
    val engineLabel: String get() = if (customEngine) Prefs.host(customSearch.replace("%s", "")) else engine.label
    fun searchUrl(q: String): String = if (customEngine) customSearch.replace("%s", URLEncoder.encode(q, "UTF-8")) else engine.url(q)

    /** Hosts where ad blocking is off (without "www."). */
    var allowSites: Set<String>
        get() = sp.getStringSet("allowSites", emptySet())!!.toSet()
        set(v) { sp.edit().putStringSet("allowSites", v).apply() }

    /** The window has the computer layout now (unfolding or split screen changes it while Ferrow runs). */
    private val wide: () -> Boolean get() = { Tablet.window(ctx) }
    private fun <T> either(tablet: () -> Boolean, phone: ReadWriteProperty<Any?, T>, other: ReadWriteProperty<Any?, T>) = object : ReadWriteProperty<Any?, T> {
        override fun getValue(thisRef: Any?, property: KProperty<*>) = (if (tablet()) other else phone).getValue(thisRef, property)
        override fun setValue(thisRef: Any?, property: KProperty<*>, value: T) = (if (tablet()) other else phone).setValue(thisRef, property, value)
    }
    private fun str(key: String, def: String) = object : ReadWriteProperty<Any?, String> {
        override fun getValue(thisRef: Any?, property: KProperty<*>) = sp.getString(key, def) ?: def
        override fun setValue(thisRef: Any?, property: KProperty<*>, value: String) = sp.edit().putString(key, value).apply()
    }
    private fun bool(key: String, def: Boolean) = object : ReadWriteProperty<Any?, Boolean> {
        override fun getValue(thisRef: Any?, property: KProperty<*>) = sp.getBoolean(key, def)
        override fun setValue(thisRef: Any?, property: KProperty<*>, value: Boolean) = sp.edit().putBoolean(key, value).apply()
    }
    private fun long(key: String, def: Long) = object : ReadWriteProperty<Any?, Long> {
        override fun getValue(thisRef: Any?, property: KProperty<*>) = sp.getLong(key, def)
        override fun setValue(thisRef: Any?, property: KProperty<*>, value: Long) = sp.edit().putLong(key, value).apply()
    }
    private fun int(key: String, def: Int) = object : ReadWriteProperty<Any?, Int> {
        override fun getValue(thisRef: Any?, property: KProperty<*>) = sp.getInt(key, def)
        override fun setValue(thisRef: Any?, property: KProperty<*>, value: Int) = sp.edit().putInt(key, value).apply()
    }

    companion object {
        const val CUSTOM_ENGINE = "CUSTOM"
        val DEFAULT_ROW = listOf(Action.BACK, Action.ADDRESS, Action.TABS, Action.MENU)
        /** Like the toolbar of Ferrow on a computer. */
        val TABLET_ROW = listOf(Action.BACK, Action.FORWARD, Action.RELOAD, Action.HOME, Action.ADDRESS, Action.BOOKMARK, Action.SHIELD, Action.EXTENSIONS,
            Action.DOWNLOADS, Action.PANEL, Action.MENU)
        /** Left out of [TABLET_ROW] when the window is narrow; the menu has them too. */
        val TABLET_ROW_EXTRA = setOf(Action.EXTENSIONS, Action.DOWNLOADS, Action.PANEL)
        val DEFAULT_BAR = listOf(Action.BACK, Action.FORWARD, Action.PANEL, Action.TABS, Action.MENU)

        /** Key that changes whenever the browser chrome must be rebuilt. */
        fun layoutKey(p: Prefs) = listOf(p.wide(), p.wide() && Tablet.roomy(p.ctx), p.theme, p.accent, p.addressTop, p.tabStrip, p.bottomBar, p.rowButtonsRaw, p.barButtonsRaw).joinToString("|")

        fun host(url: String): String = try {
            (android.net.Uri.parse(url).host ?: "").removePrefix("www.")
        } catch (e: Exception) { "" }
    }
}
