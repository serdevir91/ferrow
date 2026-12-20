package com.erdevirlabs.ferrow

import android.app.Activity
import android.content.Intent
import android.content.res.ColorStateList
import android.os.Bundle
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
import android.widget.ScrollView
import android.widget.Switch
import android.widget.TextView

/** Settings: layout (address bar position, tab strip, button order), browsing, privacy, about. */
open class SettingsActivity : Activity() {
    private lateinit var p: Prefs
    private lateinit var ui: Ui
    private lateinit var list: LinearLayout

    override fun onCreate(savedInstanceState: Bundle?) {
        p = Prefs(this)
        val pal = Ui.applyTheme(this, p)
        super.onCreate(savedInstanceState)
        ui = Ui(this, pal)
        list = LinearLayout(this).apply { orientation = LinearLayout.VERTICAL; setPadding(0, 0, 0, ui.dp(24)) }
        val top = ui.row(ui.icon(R.drawable.ic_back, desc = "Back") { finish() }, ui.text("Settings", 19f, pal.fg, bold = true)).apply {
            setBackgroundColor(pal.bar)
            setPadding(ui.dp(4), 0, 0, 0)
        }
        val root = LinearLayout(this).apply {
            orientation = LinearLayout.VERTICAL
            setBackgroundColor(pal.bg)
            addView(top, LinearLayout.LayoutParams(-1, ui.dp(56)))
            addView(ScrollView(this@SettingsActivity).apply { addView(list) }, LinearLayout.LayoutParams(-1, 0, 1f))
        }
        setContentView(root)
        ui.systemBars(root)
        build()
        Motion.fadeIn(this) // theme or accent just changed: the old look fades out
    }

    private fun rebuild() { list.removeAllViews(); build() }

    /** Back from the system's default apps screen: show the new state. */
    override fun onRestart() { super.onRestart(); rebuild() }

    private fun build() {
        section("Default browser")
        if (DefaultBrowser.isDefault(this)) action("Ferrow is your default browser", "Links from other apps open in Ferrow") { DefaultBrowser.request(this) }
        else action("Make Ferrow the default browser", "Links from other apps open in Ferrow") { DefaultBrowser.request(this) }

        if (Sync.available) {
            section("Sync")
            action("Sync", if (Sync.signedIn) Sync.account() + (Sync.error().takeIf { it.isNotEmpty() }?.let { " · $it" } ?: "")
                else "Bookmarks, history, tabs, notes and passwords through your Google Drive") {
                startActivity(Intent(this, Profile.cls(SyncActivity::class.java)))
            }
        }

        section("Appearance")
        choice("Theme", listOf("system" to "Follow system", "light" to "Light", "dark" to "Dark", "black" to "Black (AMOLED)"),
            { p.theme }) { p.theme = it; Motion.recreate(this) }
        choice("Accent color", Palette.ACCENTS.keys.map { it to it.replaceFirstChar(Char::uppercase) }, { p.accent }) { p.accent = it; Motion.recreate(this) }

        section("Layout")
        choice("Address bar position", listOf("top" to "Top", "bottom" to "Bottom (one-handed)"),
            { if (p.addressTop) "top" else "bottom" }) { p.addressTop = it == "top"; rebuild() }
        toggle("Tab strip", "Desktop-style tabs above the address bar", { p.tabStrip }) { p.tabStrip = it }
        toggle("Bottom toolbar", "Button bar at the bottom: panel, incognito, ad blocker, notes and more. Long-press it to change", { p.bottomBar }) { p.bottomBar = it }
        action("Address bar buttons", p.rowButtons.joinToString(" · ") { it.label } + if (p.bottomBar) "\nButtons also in the bottom toolbar are hidden here" else "") { editButtons(true) }
        action("Bottom toolbar buttons", p.barButtons.joinToString(" · ") { it.label }) { editButtons(false) }
        toggle("Ad blocker count in the address bar", "The menu always shows it", { p.shieldInAddress }) { p.shieldInAddress = it }
        toggle("Open PDFs in Ferrow", "PDF links open in Ferrow's viewer (zoom, search, download). Off: they download", { p.pdfViewer }) { p.pdfViewer = it }
        toggle("Block tap-to-ad pop-ups", "Pop-ups and redirects to ad sites from a tap anywhere on the page", { p.blockTapAds }) { p.blockTapAds = it }
        toggle("Edge swipes: left back, right forward", "Gesture navigation on Android 14 or newer. Off: both edges go back", { p.edgeForward }) { p.edgeForward = it }
        toggle("Swipe toolbar to switch tabs", "Swipe left or right on the toolbar; swipe toward the page opens the tab manager", { p.swipeTabs }) { p.swipeTabs = it }

        section("Video")
        toggle("Use Ferrow video player", "Full-screen videos open in Ferrow's player (gestures, speed, quality and subtitles). Off: videos stay in the site's own full screen", { p.videoPlayer }) { p.videoPlayer = it }

        section("Tabs")
        toggle("Open new tabs next to the current tab", null, { p.newTabNext }) { p.newTabNext = it }
        toggle("Restore tabs on start", null, { p.restoreTabs }) { p.restoreTabs = it }
        choice("Tabs kept loaded", listOf("0" to "Unlimited (default, tabs never reload)", "2" to "2 (least memory)", "3" to "3", "4" to "4", "6" to "6", "8" to "8"),
            { p.maxLive.toString() }) { p.maxLive = it.toInt() }

        section("Browsing")
        choice("Search engine", Engine.entries.map { it.name to it.label }, { p.engineRaw }) { p.engineRaw = it }
        toggle("Suggestions from history and bookmarks", null, { p.suggestions }) { p.suggestions = it }
        toggle("Search suggestions from ${p.engine.label}", "What you type is sent to the search engine", { p.remoteSuggestions }) { p.remoteSuggestions = it }
        action("Home page", p.homeUrl.ifBlank { "Ferrow start page" }) { editHome() }
        choice("Text size", listOf(80, 90, 100, 110, 125, 150).map { "$it" to "$it %" }, { p.textZoom.toString() }) { p.textZoom = it.toInt() }
        toggle("Darken websites", "Dark version of sites that have none (dark themes only)", { p.darkenPages }) { p.darkenPages = it }
        toggle("Desktop site by default", null, { p.desktopDefault }) { p.desktopDefault = it }

        section("Passwords and data")
        action("Passwords", "Saved logins, locked with your screen lock") { startActivity(Intent(this, Profile.cls(PasswordsActivity::class.java))) }
        toggle("Offer to save passwords", "Off: Android autofill (Google, Bitwarden …) fills instead", { p.savePasswords }) { p.savePasswords = it }
        action("Import and export", "Bookmarks, history and passwords from other browsers; Ferrow backup") {
            startActivity(Intent(this, Profile.cls(ImportExportActivity::class.java)))
        }

        section("Downloads")
        action("Downloads", "Pause, resume, open, verify") { startActivity(Intent(this, DownloadsActivity::class.java)) }
        choice("Connections per download", listOf("1" to "1 (gentle on servers)", "2" to "2", "4" to "4 (default)", "8" to "8 (fastest)"),
            { p.dlConnections.toString() }) { p.dlConnections = it.toInt() }

        section("Extensions")
        action("Extensions", Extensions.list.size.let { if (it == 0) "User scripts, content-script extensions, my filters" else "$it installed" }) {
            @Suppress("DEPRECATION") startActivityForResult(Intent(this, Profile.cls(ExtensionsActivity::class.java)), 1)
        }

        section("Privacy and ad blocking")
        toggle("Block ads and trackers", "uBlock Origin and EasyList filter lists", { p.adblock }) { p.adblock = it }
        action("Sites with ad blocking off", p.allowSites.size.let { if (it == 0) "None" else "$it sites" }) { editAllowSites() }
        action("Update filter lists", Filters.info.ifBlank { "Loading…" }) {
            toast("Updating filter lists…")
            Filters.updateNow(applicationContext) { ok -> runOnUiThread { toast(if (ok) "Filter lists updated" else "No update (offline?)"); rebuild() } }
        }
        toggle("Block third-party cookies", null, { p.blockThirdPartyCookies }) { p.blockThirdPartyCookies = it }
        toggle("Allow screenshots in incognito", "Off: the incognito window is hidden in screenshots and recent apps", { p.incognitoScreenshots }) { p.incognitoScreenshots = it }
        action("Clear browsing data", "History, cookies, cache") { clearData() }

        section("About")
        action("Free and open source", "No ads, no paid features, no tracking. Ever.") { open("https://github.com/serdevir91/ferrow") }
        action("Ferrow ${BuildConfig.VERSION_NAME}", "Check for updates") {
            Updates.manual(this, ui, p) { open(it) }
        }
        toggle("Check for updates automatically", "Every 12 hours; you choose when to install", { p.autoUpdate }) { p.autoUpdate = it }
        action("Project page", "github.com/serdevir91/ferrow") { open("https://github.com/serdevir91/ferrow") }
        action("Open-source licenses", null) {
            ui.dialog().setTitle("Licenses").setMessage(LICENSES).setPositiveButton("OK", null).show()
        }
    }

    @Deprecated("Simple activity results")
    override fun onActivityResult(requestCode: Int, resultCode: Int, data: Intent?) {
        @Suppress("DEPRECATION") super.onActivityResult(requestCode, resultCode, data)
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

    // ------------------------------------------------------------ rows

    private fun section(title: String) {
        list.addView(ui.text(title, 13f, ui.pal.accent, bold = true).apply {
            setPadding(ui.dp(20), ui.dp(22), ui.dp(20), ui.dp(6))
        })
    }

    private fun item(title: String, subtitle: String?, end: View? = null, onClick: () -> Unit): LinearLayout {
        val texts = LinearLayout(this).apply {
            orientation = LinearLayout.VERTICAL
            addView(ui.text(title, 16f))
            if (!subtitle.isNullOrBlank()) addView(ui.text(subtitle, 13f, ui.pal.dim).apply { setPadding(0, ui.dp(2), 0, 0) })
        }
        return ui.row().apply {
            setPadding(ui.dp(20), ui.dp(12), ui.dp(16), ui.dp(12))
            minimumHeight = ui.dp(56)
            background = ui.ripple(null, 0)
            addView(texts, LinearLayout.LayoutParams(0, -2, 1f))
            if (end != null) addView(end)
            setOnClickListener { onClick() }
            list.addView(this)
        }
    }

    private fun toggle(title: String, subtitle: String?, get: () -> Boolean, set: (Boolean) -> Unit) {
        val sw = Switch(this).apply {
            isChecked = get()
            isClickable = false
            thumbTintList = ColorStateList(arrayOf(intArrayOf(android.R.attr.state_checked), intArrayOf()), intArrayOf(ui.pal.accent, ui.pal.dim))
            trackTintList = ColorStateList(arrayOf(intArrayOf(android.R.attr.state_checked), intArrayOf()),
                intArrayOf((ui.pal.accent and 0x00FFFFFF) or 0x66000000, ui.pal.stroke))
        }
        item(title, subtitle, sw) { sw.isChecked = !sw.isChecked; set(sw.isChecked) }
    }

    private fun choice(title: String, options: List<Pair<String, String>>, get: () -> String, set: (String) -> Unit) {
        val current = options.firstOrNull { it.first == get() }?.second ?: get()
        item(title, current) {
            val idx = options.indexOfFirst { it.first == get() }
            ui.dialog().setTitle(title).setSingleChoiceItems(options.map { it.second }.toTypedArray(), idx) { d, which ->
                d.dismiss()
                set(options[which].first)
                if (!isFinishing) rebuild()
            }.setNegativeButton("Cancel", null).show()
        }
    }

    private fun action(title: String, subtitle: String?, onClick: () -> Unit) { item(title, subtitle, null, onClick) }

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
                if (row) p.rowButtons = Prefs.DEFAULT_ROW else p.barButtons = Prefs.DEFAULT_BAR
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
                p.homeUrl = when { t.isEmpty() -> ""; t.contains("://") -> t; else -> "https://$t" }
                rebuild()
            }
            .setNeutralButton("Start page") { _, _ -> p.homeUrl = ""; rebuild() }
            .setNegativeButton("Cancel", null).show()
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

    private fun clearData() {
        val items = arrayOf("Browsing history", "Cookies and site data", "Cached images and files")
        val checked = booleanArrayOf(true, false, true)
        ui.dialog().setTitle("Clear browsing data").setMultiChoiceItems(items, checked) { _, i, on -> checked[i] = on }
            .setPositiveButton("Clear") { _, _ ->
                if (checked[0]) Store.io.execute { Store.get(this).clearHistory() }
                if (checked[1]) { CookieManager.getInstance().removeAllCookies(null); WebStorage.getInstance().deleteAllData() }
                if (checked[2]) WebView(this).apply { clearCache(true); destroy() }
                toast("Cleared")
            }.setNegativeButton("Cancel", null).show()
    }

    companion object {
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
