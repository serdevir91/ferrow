package com.erdevirlabs.ferrow

import android.app.Activity
import android.content.ClipData
import android.content.ClipboardManager
import android.content.Intent
import android.os.Bundle
import android.text.Editable
import android.text.TextUtils
import android.text.TextWatcher
import android.text.format.DateUtils
import android.view.Gravity
import android.view.View
import android.view.ViewGroup
import android.widget.BaseAdapter
import android.widget.EditText
import android.widget.LinearLayout
import android.widget.ListView
import android.widget.PopupMenu
import android.widget.TextView

/** Bookmarks and history with search. Returns the chosen URL to the browser ("url", "newTab"). */
open class LibraryActivity : Activity() {
    private lateinit var ui: Ui
    private lateinit var store: Store
    private var showHistory = false
    /** Third tab: open tabs of this profile's other synced devices. */
    private var showDevices = false
    private var items: List<Store.Entry> = emptyList()
    private lateinit var search: EditText
    private lateinit var empty: TextView
    private lateinit var tabB: TextView
    private lateinit var tabH: TextView
    private lateinit var tabD: TextView
    private lateinit var clear: View
    private val adapter = object : BaseAdapter() {
        override fun getCount() = items.size
        override fun getItem(i: Int) = items[i]
        override fun getItemId(i: Int) = i.toLong()
        override fun getView(i: Int, convert: View?, parent: ViewGroup?): View = row(items[i])
    }

    override fun onCreate(savedInstanceState: Bundle?) {
        val p = Prefs(this)
        val pal = Ui.applyTheme(this, p)
        super.onCreate(savedInstanceState)
        ui = Ui(this, pal)
        store = Store.get(this)
        showHistory = intent.getBooleanExtra("history", false)

        fun tabLabel(s: String) = ui.text(s, 15f, pal.fg, bold = true).apply {
            gravity = Gravity.CENTER
            setPadding(ui.dp(16), ui.dp(8), ui.dp(16), ui.dp(8))
        }
        tabB = tabLabel("Bookmarks").apply { setOnClickListener { select(false) } }
        tabH = tabLabel("History").apply { setOnClickListener { select(true) } }
        tabD = tabLabel("Devices").apply { setOnClickListener { selectDevices() } }
        clear = ui.icon(R.drawable.ic_close, 46, 12, pal.dim, "Clear history") {
            ui.dialog().setTitle("Clear all history?").setPositiveButton("Clear") { _, _ ->
                Store.io.execute { store.clearHistory(); runOnUiThread { load() } }
            }.setNegativeButton("Cancel", null).show()
        }
        val top = ui.row(ui.icon(R.drawable.ic_back, desc = "Back") { finish() }, tabB, tabH, tabD).apply {
            setBackgroundColor(pal.bar)
            addView(View(this@LibraryActivity), LinearLayout.LayoutParams(0, 1, 1f))
            addView(clear)
        }
        search = EditText(this).apply {
            hint = "Search"
            setSingleLine()
            setTextColor(pal.fg)
            setHintTextColor(pal.dim)
            background = ui.round(pal.pill, 20)
            setPadding(ui.dp(16), 0, ui.dp(16), 0)
            addTextChangedListener(object : TextWatcher {
                override fun beforeTextChanged(s: CharSequence?, a: Int, b: Int, c: Int) {}
                override fun onTextChanged(s: CharSequence?, a: Int, b: Int, c: Int) {}
                override fun afterTextChanged(s: Editable?) = load()
            })
        }
        val lv = ListView(this).apply {
            adapter = this@LibraryActivity.adapter
            divider = null
            setOnItemClickListener { _, _, i, _ -> if (items[i].url.isNotEmpty()) done(items[i].url, showDevices) }
            setOnItemLongClickListener { _, v, i, _ -> if (!showDevices && items[i].url.isNotEmpty()) menu(items[i], v); true }
        }
        empty = ui.text("", 15f, pal.dim).apply { gravity = Gravity.CENTER; setPadding(0, ui.dp(40), 0, 0) }
        val root = LinearLayout(this).apply {
            orientation = LinearLayout.VERTICAL
            setBackgroundColor(pal.bg)
            addView(top, LinearLayout.LayoutParams(-1, ui.dp(56)))
            addView(search, LinearLayout.LayoutParams(-1, ui.dp(44)).apply { setMargins(ui.dp(12), ui.dp(10), ui.dp(12), ui.dp(6)) })
            addView(empty, LinearLayout.LayoutParams(-1, -2))
            addView(lv, LinearLayout.LayoutParams(-1, 0, 1f))
        }
        setContentView(root)
        ui.systemBars(root)
        if (intent.getBooleanExtra("devices", false)) selectDevices() else select(showHistory)
    }

    private fun select(history: Boolean) {
        showHistory = history
        showDevices = false
        tabB.setTextColor(if (history) ui.pal.dim else ui.pal.accent)
        tabH.setTextColor(if (history) ui.pal.accent else ui.pal.dim)
        tabD.setTextColor(ui.pal.dim)
        clear.visibility = if (history) View.VISIBLE else View.GONE
        load()
    }

    private fun selectDevices() {
        showDevices = true
        showHistory = false
        tabB.setTextColor(ui.pal.dim)
        tabH.setTextColor(ui.pal.dim)
        tabD.setTextColor(ui.pal.accent)
        clear.visibility = View.GONE
        load()
    }

    /** Device headers (url "") followed by their tabs, filtered by the search text. */
    private fun loadDevices(q: String) {
        Store.io.execute {
            val signedIn = Sync.signedIn
            val tabs = if (signedIn) Sync.remoteTabs() else emptyMap()
            val devs = Sync.devices()
            val names = (0 until devs.length()).map { devs.getJSONObject(it) }.associateBy { it.optString("device") }
            val order = tabs.keys.sortedByDescending { names[it]?.optLong("written") ?: 0L }
            val out = ArrayList<Store.Entry>()
            val needle = q.trim().lowercase()
            for (d in order) {
                val rows = tabs.getValue(d).filter { needle.isEmpty() || it.first.lowercase().contains(needle) || it.second.lowercase().contains(needle) }
                if (rows.isEmpty()) continue
                val n = names[d]
                out.add(Store.Entry("", n?.optString("name")?.ifBlank { null } ?: "Device", n?.optLong("written") ?: 0L, false))
                rows.forEach { (title, url) -> out.add(Store.Entry(url, title, 0L, false)) }
            }
            runOnUiThread {
                if (!showDevices) return@runOnUiThread
                items = out
                empty.text = when {
                    out.isNotEmpty() -> ""
                    !signedIn -> "Tabs from your other devices show here.\nSign in under Settings > Sync on each device."
                    needle.isNotEmpty() -> "No matching tabs"
                    else -> "No open tabs on your other devices yet"
                }
                empty.visibility = if (out.isEmpty()) View.VISIBLE else View.GONE
                adapter.notifyDataSetChanged()
            }
        }
    }

    private fun load() {
        val q = search.text.toString()
        if (showDevices) { loadDevices(q); return }
        val h = showHistory
        Store.io.execute {
            val r = if (h) store.history(q) else store.bookmarks(q)
            runOnUiThread {
                if (h != showHistory || showDevices) return@runOnUiThread
                items = r
                empty.text = if (r.isNotEmpty()) "" else if (h) "No history" else "No bookmarks yet.\nTap the star in the menu to add one."
                empty.visibility = if (r.isEmpty()) View.VISIBLE else View.GONE
                adapter.notifyDataSetChanged()
            }
        }
    }

    private fun row(e: Store.Entry): View {
        if (showDevices && e.url.isEmpty()) return ui.text(e.title, 13f, ui.pal.accent, bold = true).apply {
            val sub = if (e.time > 0) " · " + DateUtils.getRelativeTimeSpanString(e.time) else ""
            text = e.title + sub
            setPadding(ui.dp(20), ui.dp(16), ui.dp(20), ui.dp(4))
        }
        val texts = LinearLayout(this).apply {
            orientation = LinearLayout.VERTICAL
            addView(ui.text(e.title.ifBlank { e.url }, 15f).apply { setSingleLine(); ellipsize = TextUtils.TruncateAt.END })
            val sub = if (showHistory) "${Prefs.host(e.url)} · ${DateUtils.getRelativeTimeSpanString(e.time)}" else if (showDevices) Prefs.host(e.url) else e.url
            addView(ui.text(sub, 12.5f, ui.pal.dim).apply { setSingleLine(); ellipsize = TextUtils.TruncateAt.END })
        }
        val ic = if (showDevices) R.drawable.ic_tabs else if (e.bookmark) R.drawable.ic_star else R.drawable.ic_history
        return ui.row(ui.icon(ic, 44, 11, if (e.bookmark) ui.pal.accent else ui.pal.dim)).apply {
            setPadding(ui.dp(8), ui.dp(8), ui.dp(16), ui.dp(8))
            addView(texts, LinearLayout.LayoutParams(0, -2, 1f))
        }
    }

    private fun menu(e: Store.Entry, anchor: View) {
        val pm = PopupMenu(this, anchor, Gravity.END)
        pm.menu.add(0, 1, 0, "Open in new tab")
        pm.menu.add(0, 2, 1, "Copy link")
        if (e.bookmark) pm.menu.add(0, 3, 2, "Rename")
        pm.menu.add(0, 4, 3, "Delete")
        pm.setOnMenuItemClickListener {
            when (it.itemId) {
                1 -> done(e.url, true)
                2 -> (getSystemService(CLIPBOARD_SERVICE) as ClipboardManager).setPrimaryClip(ClipData.newPlainText("link", e.url))
                3 -> rename(e)
                4 -> Store.io.execute {
                    if (e.bookmark) store.setBookmark(e.url, "", false) else store.deleteHistory(e.url)
                    runOnUiThread { load() }
                }
            }
            true
        }
        pm.show()
    }

    private fun rename(e: Store.Entry) {
        val input = EditText(this).apply { setText(e.title); setSingleLine() }
        val box = LinearLayout(this).apply { setPadding(ui.dp(20), ui.dp(8), ui.dp(20), 0); addView(input, LinearLayout.LayoutParams(-1, -2)) }
        ui.dialog().setTitle("Rename bookmark").setView(box).setPositiveButton("Save") { _, _ ->
            val t = input.text.toString()
            Store.io.execute { store.renameBookmark(e.url, t); runOnUiThread { load() } }
        }.setNegativeButton("Cancel", null).show()
    }

    private fun done(url: String, newTab: Boolean) {
        setResult(RESULT_OK, Intent().putExtra("url", url).putExtra("newTab", newTab))
        finish()
    }
}
