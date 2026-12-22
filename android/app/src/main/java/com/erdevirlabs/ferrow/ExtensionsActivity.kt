package com.erdevirlabs.ferrow

import android.app.Activity
import android.content.Intent
import android.net.Uri
import android.os.Bundle
import android.provider.OpenableColumns
import android.text.InputType
import android.view.Gravity
import android.widget.EditText
import android.widget.LinearLayout
import android.widget.ScrollView

/** Extensions: installed user scripts and extensions, install from link or file, own filter rules and lists. */
open class ExtensionsActivity : Activity() {
    private lateinit var p: Prefs
    private lateinit var ui: Ui
    private lateinit var screen: Screen
    private lateinit var rows: Rows

    override fun onCreate(savedInstanceState: Bundle?) {
        p = Prefs(this)
        val pal = Ui.applyTheme(this, p)
        super.onCreate(savedInstanceState)
        ui = Ui(this, pal)
        screen = Screen(this, ui, "Extensions")
        screen.show()
        Extensions.load(this)
        build()
        if (savedInstanceState == null) screen.enter()
    }

    private fun rebuild() { screen.list.removeAllViews(); build() }

    private fun build() {
        rows = Rows(ui, screen.list)
        val exts = Extensions.list
        section("Installed")
        if (exts.isEmpty()) note("No extensions yet. Add Chrome extensions from the Chrome Web Store (tap Add to Ferrow on an extension's page) or user scripts (for example from Greasy Fork).")
        for (e in exts) {
            val sw = ui.switch(e.enabled)
            val w = e.web
            val level = w?.level()?.let { if (it == WebExt.Level.YES) null else "Works: ${it.label.lowercase()}" }
            val upd = e.meta.optString("pendingUpdate").takeIf { it.isNotEmpty() }?.let { "Update v$it waiting" }
            val row = item(e.name, listOfNotNull(e.kind, e.version.takeIf { it.isNotBlank() }?.let { "v$it" }, upd ?: level ?: sitesText(e)).joinToString(" · "), sw,
                if (e.type == "userscript") R.drawable.ic_note else R.drawable.ic_extension, if (e.type == "userscript") Screen.TEAL else Screen.ORANGE) { details(e) }
            if (w != null) ExtInstall.iconOf(w, 48)?.let { b -> (row.getChildAt(0) as? android.widget.ImageView)?.apply { setImageBitmap(b); imageTintList = null; background = ui.round(ui.tint(ui.pal.fg, 0x12), 10); ui.dp(6).let { setPadding(it, it, it, it) } } }
            sw.isClickable = true
            sw.setOnCheckedChangeListener { _, on -> e.enabled = on; Extensions.setFlags(this, e) }
        }

        val offers = Sync.extensionOffers()
        if (offers.isNotEmpty()) {
            section("On your other devices")
            for ((id, name) in offers) item(name, "Chrome Web Store · tap to add it here too", null, R.drawable.ic_extension, Screen.SKY) { ExtInstall.fromStore(ui, id) { rebuild() } }
        }

        section("Add")
        item("Chrome Web Store", "Open an extension's page and tap Add to Ferrow", null, R.drawable.ic_extension, Screen.SKY) { open("https://chromewebstore.google.com/") }
        item("Get user scripts", "Opens Greasy Fork; tap Install on a script", null, R.drawable.ic_globe, Screen.GREEN) { open("https://greasyfork.org/") }
        item("Install from link", "Chrome Web Store page, .crx, .zip or user script (.user.js)", null, R.drawable.ic_add, Screen.VIOLET) { askLink() }
        item("Install from file", "User script, .crx or .zip on this device", null, R.drawable.ic_download, Screen.INDIGO) {
            @Suppress("DEPRECATION") startActivityForResult(Intent(Intent.ACTION_OPEN_DOCUMENT).addCategory(Intent.CATEGORY_OPENABLE).setType("*/*"), REQ_FILE)
        }

        section("Ad blocking")
        val mine = Filters.myFilters(this).lines().count { it.isNotBlank() && !it.startsWith("!") }
        item("My filters", if (mine == 0) "Your own rules, uBlock Origin syntax" else "$mine rules", null, R.drawable.ic_edit, Screen.AMBER) { editFilters() }
        for (url in Filters.customLists(this)) item(Uri.parse(url).lastPathSegment ?: url, url, null, R.drawable.ic_shield, Screen.GREEN) {
            ui.dialog().setTitle("Remove this filter list?").setMessage(url)
                .setPositiveButton("Remove") { _, _ -> Filters.removeCustomList(this, url); rebuild() }
                .setNegativeButton("Cancel", null).show()
        }
        item("Add filter list", "Any list in Adblock Plus or uBlock Origin format", null, R.drawable.ic_add, Screen.BLUE) { askList() }

        section("About extensions on Android")
        note("Android's WebView cannot load Chrome extensions, so Ferrow runs them itself: content scripts and styles, background " +
            "pages and service workers (as a hidden page, only while the extension is on), popups (Menu > Extensions), options pages, " +
            "storage, messaging, alarms, basic tabs and simple request rules. Missing: webRequest, context menus, keyboard shortcuts, " +
            "side panels, sign-in (identity) and frames from other sites. Each extension shows what works. Extensions belong to this " +
            "profile and are off in incognito unless you allow them. Ad blocking is built in; ad-blocker extensions are not needed.")
    }

    private fun sitesText(e: Extensions.Ext): String {
        val s = e.sites
        return when {
            s.any { it == "All sites" || it == "<all_urls>" || it == "*://*/*" || it == "*" } -> "All sites"
            s.size == 1 -> s[0].replace("*://", "").trimEnd('*', '/')
            else -> "${s.size} sites"
        }
    }

    private fun details(e: Extensions.Ext) {
        e.web?.let { chromeDetails(e, it); return }
        val sh = Sheet(ui)
        sh.title(e.name, listOf(e.kind, e.version.takeIf { it.isNotBlank() }?.let { "v$it" }).filterNotNull().joinToString(" · "),
            if (e.type == "userscript") R.drawable.ic_note else R.drawable.ic_extension)
        if (e.description.isNotBlank()) sh.note(e.description, ui.pal.fg)
        if (e.warning.isNotBlank()) sh.note(e.warning, 0xFFFF9F43.toInt())
        sh.label("Runs on")
        sh.note(e.sites.take(12).joinToString("\n") + if (e.sites.size > 12) "\n…" else "")
        sh.divider()
        sh.toggle(R.drawable.ic_bolt, "On", null, e.enabled) { e.enabled = it; Extensions.setFlags(this, e); rebuild() }
        sh.toggle(R.drawable.ic_incognito, "Allow in incognito", null, e.incognito) { e.incognito = it; Extensions.setFlags(this, e) }
        if (e.source.startsWith("http")) sh.item(R.drawable.ic_reload, "Update", e.source) { sh.dismiss(); install(e.source) }
        if (e.homepage.startsWith("http")) sh.item(R.drawable.ic_globe, "Home page", e.homepage) { sh.dismiss(); open(e.homepage) }
        sh.item(R.drawable.ic_delete, "Remove", null) {
            sh.dismiss()
            Extensions.remove(this, e)
            rebuild()
            toast("${e.name} removed")
        }
        sh.show()
    }

    /** A Chrome extension: what works, its pages, flags, updates. */
    private fun chromeDetails(e: Extensions.Ext, w: WebExt) {
        val sh = Sheet(ui)
        ExtInstall.header(sh, w, listOfNotNull(e.kind, e.version.takeIf { it.isNotBlank() }?.let { "v$it" }).joinToString(" · "))
        ExtInstall.describe(sh, w)
        if (e.missingApis.isNotEmpty()) {
            sh.label("Used, not available in Ferrow")
            sh.note(e.missingApis.take(15).joinToString(", ") { "chrome.$it" } + if (e.missingApis.size > 15) " …" else "")
        }
        sh.divider()
        if (w.popup != null) sh.item(R.drawable.ic_extension, "Open popup", null) { sh.dismiss(); ExtPages.popup(w, ui) }
        if (w.options != null) sh.item(R.drawable.ic_settings, "Options", null) { sh.dismiss(); ExtPages.options(w, ui) }
        sh.toggle(R.drawable.ic_bolt, "On", null, e.enabled) { e.enabled = it; Extensions.setFlags(this, e); rebuild() }
        sh.toggle(R.drawable.ic_incognito, "Allow in incognito", "Its data stays in memory there", e.incognito) { e.incognito = it; Extensions.setFlags(this, e) }
        val pending = e.meta.optString("pendingUpdate")
        if (e.storeId.isNotEmpty()) sh.item(R.drawable.ic_reload, if (pending.isNotEmpty()) "Update to v$pending" else "Check for update",
            if (pending.isNotEmpty()) "Asks for new permissions" else "Updates are also checked once a day") {
            sh.dismiss(); ExtInstall.fromStore(ui, e.storeId) { rebuild() }
        }
        if (e.storeId.isNotEmpty()) sh.item(R.drawable.ic_globe, "Web Store page", null) { sh.dismiss(); open("https://chromewebstore.google.com/detail/${e.storeId}") }
        sh.item(R.drawable.ic_delete, "Remove", "Also deletes its saved data") {
            sh.dismiss()
            Extensions.remove(this, e)
            rebuild()
            toast("${e.name} removed")
        }
        sh.show()
    }

    private fun askLink() {
        val input = field("https://…", InputType.TYPE_TEXT_VARIATION_URI)
        ui.dialog().setTitle("Install from link").setView(box(input))
            .setPositiveButton("Next") { _, _ -> input.text.toString().trim().takeIf { it.startsWith("http") }?.let { install(it.replace(Regex("^http://"), "https://")) } ?: toast("Enter a web address") }
            .setNegativeButton("Cancel", null).show()
    }

    private fun install(url: String) = ExtInstall.fromUrl(ui, url) { rebuild() }

    private fun askList() {
        val input = field("https://…/list.txt", InputType.TYPE_TEXT_VARIATION_URI)
        ui.dialog().setTitle("Add filter list").setView(box(input))
            .setPositiveButton("Add") { _, _ ->
                val url = input.text.toString().trim()
                if (!WebRules.isHttps(url)) { toast("Enter an address that starts with https://"); return@setPositiveButton }
                toast("Downloading list…")
                Filters.addCustomList(applicationContext, url) { err -> runOnUiThread { toast(err?.let { "Failed: $it" } ?: "Filter list added"); if (!isFinishing) rebuild() } }
            }.setNegativeButton("Cancel", null).show()
    }

    private fun editFilters() {
        val input = EditText(this).apply {
            setText(Filters.myFilters(this@ExtensionsActivity))
            hint = "||ads.example.com^\nexample.com##.banner"
            minLines = 8
            gravity = Gravity.TOP or Gravity.START
            textSize = 13f
            typeface = android.graphics.Typeface.MONOSPACE
            inputType = InputType.TYPE_CLASS_TEXT or InputType.TYPE_TEXT_FLAG_MULTI_LINE or InputType.TYPE_TEXT_FLAG_NO_SUGGESTIONS
        }
        ui.dialog().setTitle("My filters").setView(box(input))
            .setPositiveButton("Save") { _, _ -> Filters.setMyFilters(applicationContext, input.text.toString()); toast("Saved; reload pages to apply"); rebuild() }
            .setNegativeButton("Cancel", null).show()
    }

    @Deprecated("Simple activity results")
    override fun onActivityResult(requestCode: Int, resultCode: Int, data: Intent?) {
        @Suppress("DEPRECATION") super.onActivityResult(requestCode, resultCode, data)
        if (requestCode != REQ_FILE || resultCode != RESULT_OK) return
        val uri = data?.data ?: return
        Thread {
            try {
                val name = contentResolver.query(uri, arrayOf(OpenableColumns.DISPLAY_NAME), null, null, null)?.use { c -> if (c.moveToFirst()) c.getString(0) else null } ?: "file"
                val bytes = contentResolver.openInputStream(uri)!!.use { it.readBytes() }
                runOnUiThread { if (!isFinishing) ExtInstall.fromBytes(ui, bytes, name) { rebuild() } }
            } catch (e: Exception) {
                runOnUiThread { if (!isFinishing) ui.dialog().setTitle("Cannot install").setMessage(e.message ?: "Cannot read the file").setPositiveButton("OK", null).show() }
            }
        }.start()
    }

    /** Opens [url] in a new browser tab. */
    private fun open(url: String) {
        setResult(RESULT_OK, Intent().putExtra("url", url))
        finish()
    }

    private fun toast(s: String) = Notice.show(this, ui, s)

    private fun field(hint: String, type: Int) = EditText(this).apply { this.hint = hint; setSingleLine(); inputType = InputType.TYPE_CLASS_TEXT or type }

    private fun box(v: android.view.View) = LinearLayout(this).apply { setPadding(ui.dp(20), ui.dp(8), ui.dp(20), 0); addView(v, LinearLayout.LayoutParams(-1, -2)) }

    private fun section(title: String) = rows.section(title)

    private fun note(text: String) = rows.note(text)

    private fun item(title: String, subtitle: String?, end: android.view.View?, icon: Int, color: Int, onClick: () -> Unit): LinearLayout =
        (if (end != null) rows.item(title, subtitle, ui.tile(icon, color), end, onClick = onClick) else rows.link(title, subtitle, ui.tile(icon, color), onClick = onClick))!!

    companion object {
        private const val REQ_FILE = 3

        /** Shows what an extension is and does; installs it on "Install". */
        fun confirm(a: Activity, ui: Ui, e: Extensions.Ext, done: () -> Unit) {
            val old = Extensions.list.firstOrNull { it.id == e.id }
            if (old != null) { e.enabled = old.enabled; e.incognito = old.incognito }
            val sites = e.sites.take(6).joinToString("\n") + if (e.sites.size > 6) "\n…" else ""
            val msg = buildString {
                append(e.kind)
                if (e.version.isNotBlank()) append(" · v").append(e.version)
                if (e.author.isNotBlank()) append(" · ").append(e.author)
                if (e.description.isNotBlank()) append("\n\n").append(e.description)
                // Where it comes from, as Ferrow saw it: name and author are only what the script says about itself.
                append("\n\nFrom: ").append(WebRules.parse(e.source)?.host ?: e.source.ifBlank { "a file" })
                append("\n\nRuns on:\n").append(sites)
                if (e.warning.isNotBlank()) append("\n\n").append(e.warning)
                append("\n\nInstall only extensions you trust: they can read and change the pages they run on.")
            }
            ui.dialog().setTitle(if (old != null) "Update ${e.name}?" else "Install ${e.name}?").setMessage(msg)
                .setPositiveButton(if (old != null) "Update" else "Install") { _, _ ->
                    Extensions.save(a, e)
                    done()
                }.setNegativeButton("Cancel", null).show().guardTouches()
        }
    }
}
