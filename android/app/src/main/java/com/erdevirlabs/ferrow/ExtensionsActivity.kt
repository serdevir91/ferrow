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
import android.widget.Toast

/** Extensions: installed user scripts and extensions, install from link or file, own filter rules and lists. */
class ExtensionsActivity : Activity() {
    private lateinit var p: Prefs
    private lateinit var ui: Ui
    private lateinit var list: LinearLayout

    override fun onCreate(savedInstanceState: Bundle?) {
        p = Prefs(this)
        val pal = Ui.applyTheme(this, p)
        super.onCreate(savedInstanceState)
        ui = Ui(this, pal)
        list = LinearLayout(this).apply { orientation = LinearLayout.VERTICAL; setPadding(0, 0, 0, ui.dp(24)) }
        val top = ui.row(ui.icon(R.drawable.ic_back, desc = "Back") { finish() }, ui.text("Extensions", 19f, pal.fg, bold = true)).apply {
            setBackgroundColor(pal.bar)
            setPadding(ui.dp(4), 0, 0, 0)
        }
        val root = LinearLayout(this).apply {
            orientation = LinearLayout.VERTICAL
            setBackgroundColor(pal.bg)
            addView(top, LinearLayout.LayoutParams(-1, ui.dp(56)))
            addView(ScrollView(this@ExtensionsActivity).apply { addView(list) }, LinearLayout.LayoutParams(-1, 0, 1f))
        }
        setContentView(root)
        ui.systemBars(root)
        Extensions.load(this)
        build()
    }

    private fun rebuild() { list.removeAllViews(); build() }

    private fun build() {
        section("Installed")
        val exts = Extensions.list
        if (exts.isEmpty()) note("No extensions yet. Add user scripts (for example from Greasy Fork) or Chrome extensions that change pages.")
        for (e in exts) {
            val sw = ui.switch(e.enabled)
            item(e.name, listOf(e.kind, e.version.takeIf { it.isNotBlank() }?.let { "v$it" }, sitesText(e)).filterNotNull().joinToString(" · "), sw,
                if (e.type == "userscript") R.drawable.ic_note else R.drawable.ic_extension) { details(e) }
            sw.isClickable = true
            sw.setOnCheckedChangeListener { _, on -> e.enabled = on; Extensions.setFlags(this, e) }
        }

        section("Add")
        item("Get user scripts", "Opens Greasy Fork; tap Install on a script", null, R.drawable.ic_globe) { open("https://greasyfork.org/") }
        item("Install from link", "User script (.user.js), .crx, .zip or Chrome Web Store page", null, R.drawable.ic_add) { askLink() }
        item("Install from file", "User script, .crx or .zip on this device", null, R.drawable.ic_download) {
            @Suppress("DEPRECATION") startActivityForResult(Intent(Intent.ACTION_OPEN_DOCUMENT).addCategory(Intent.CATEGORY_OPENABLE).setType("*/*"), REQ_FILE)
        }

        section("Ad blocking")
        val mine = Filters.myFilters(this).lines().count { it.isNotBlank() && !it.startsWith("!") }
        item("My filters", if (mine == 0) "Your own rules, uBlock Origin syntax" else "$mine rules", null, R.drawable.ic_edit) { editFilters() }
        for (url in Filters.customLists(this)) item(Uri.parse(url).lastPathSegment ?: url, url, null, R.drawable.ic_shield) {
            ui.dialog().setTitle("Remove this filter list?").setMessage(url)
                .setPositiveButton("Remove") { _, _ -> Filters.removeCustomList(this, url); rebuild() }
                .setNegativeButton("Cancel", null).show()
        }
        item("Add filter list", "Any list in Adblock Plus or uBlock Origin format", null, R.drawable.ic_add) { askList() }

        section("About extensions on Android")
        note("Android's WebView cannot run full Chrome extensions. Ferrow runs user scripts and the content scripts and styles of " +
            "Chrome extensions, on the main page frame. Background pages, toolbar buttons and most chrome.* features are not available, " +
            "and saved values are kept per site. Extensions are off in incognito unless you allow them.")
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

    private fun askLink() {
        val input = field("https://…", InputType.TYPE_TEXT_VARIATION_URI)
        ui.dialog().setTitle("Install from link").setView(box(input))
            .setPositiveButton("Next") { _, _ -> input.text.toString().trim().takeIf { it.startsWith("http") }?.let { install(it) } ?: toast("Enter a web address") }
            .setNegativeButton("Cancel", null).show()
    }

    private fun install(url: String) {
        toast("Downloading…")
        Thread {
            val r = try { Result.success(Extensions.fetch(url)) } catch (e: Exception) { Result.failure(e) }
            runOnUiThread { if (!isFinishing) handle(r) }
        }.start()
    }

    private fun handle(r: Result<Extensions.Ext>) {
        r.onSuccess { confirm(this, ui, it) { rebuild(); toast("${it.name} installed") } }
        r.onFailure { ui.dialog().setTitle("Cannot install").setMessage(it.message ?: "Unknown error").setPositiveButton("OK", null).show() }
    }

    private fun askList() {
        val input = field("https://…/list.txt", InputType.TYPE_TEXT_VARIATION_URI)
        ui.dialog().setTitle("Add filter list").setView(box(input))
            .setPositiveButton("Add") { _, _ ->
                val url = input.text.toString().trim()
                if (!url.startsWith("http")) { toast("Enter a web address"); return@setPositiveButton }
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
            val r = try {
                val name = contentResolver.query(uri, arrayOf(OpenableColumns.DISPLAY_NAME), null, null, null)?.use { c -> if (c.moveToFirst()) c.getString(0) else null } ?: "file"
                val bytes = contentResolver.openInputStream(uri)!!.use { it.readBytes() }
                Result.success(Extensions.parse(bytes, name))
            } catch (e: Exception) { Result.failure(e) }
            runOnUiThread { if (!isFinishing) handle(r) }
        }.start()
    }

    /** Opens [url] in a new browser tab. */
    private fun open(url: String) {
        setResult(RESULT_OK, Intent().putExtra("url", url))
        finish()
    }

    private fun toast(s: String) = Toast.makeText(this, s, Toast.LENGTH_SHORT).show()

    private fun field(hint: String, type: Int) = EditText(this).apply { this.hint = hint; setSingleLine(); inputType = InputType.TYPE_CLASS_TEXT or type }

    private fun box(v: android.view.View) = LinearLayout(this).apply { setPadding(ui.dp(20), ui.dp(8), ui.dp(20), 0); addView(v, LinearLayout.LayoutParams(-1, -2)) }

    private fun section(title: String) {
        list.addView(ui.text(title, 13f, ui.pal.accent, bold = true).apply { setPadding(ui.dp(20), ui.dp(22), ui.dp(20), ui.dp(6)) })
    }

    private fun note(text: String) {
        list.addView(ui.text(text, 13.5f, ui.pal.dim).apply { setPadding(ui.dp(20), ui.dp(6), ui.dp(20), ui.dp(10)) })
    }

    private fun item(title: String, subtitle: String?, end: android.view.View?, icon: Int, onClick: () -> Unit) {
        val texts = LinearLayout(this).apply {
            orientation = LinearLayout.VERTICAL
            addView(ui.text(title, 16f).apply { setSingleLine(); ellipsize = android.text.TextUtils.TruncateAt.END })
            if (!subtitle.isNullOrBlank()) addView(ui.text(subtitle, 13f, ui.pal.dim).apply { setPadding(0, ui.dp(2), 0, 0); maxLines = 2; ellipsize = android.text.TextUtils.TruncateAt.END })
        }
        list.addView(ui.row().apply {
            setPadding(ui.dp(10), ui.dp(10), ui.dp(16), ui.dp(10))
            minimumHeight = ui.dp(60)
            background = ui.ripple(null, 0)
            addView(ui.icon(icon, 44, 11, ui.pal.dim))
            addView(texts, LinearLayout.LayoutParams(0, -2, 1f).apply { marginStart = ui.dp(6) })
            if (end != null) addView(end)
            setOnClickListener { onClick() }
        })
    }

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
                append("\n\nRuns on:\n").append(sites)
                if (e.warning.isNotBlank()) append("\n\n").append(e.warning)
                append("\n\nInstall only extensions you trust: they can read and change the pages they run on.")
            }
            ui.dialog().setTitle(if (old != null) "Update ${e.name}?" else "Install ${e.name}?").setMessage(msg)
                .setPositiveButton(if (old != null) "Update" else "Install") { _, _ ->
                    Extensions.save(a, e)
                    done()
                }.setNegativeButton("Cancel", null).show()
        }
    }
}
