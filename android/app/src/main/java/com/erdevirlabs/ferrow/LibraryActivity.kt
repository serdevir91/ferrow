package com.erdevirlabs.ferrow

import android.app.Activity
import android.content.ClipData
import android.content.ClipboardManager
import android.content.Intent
import android.graphics.Rect
import android.os.Bundle
import android.text.TextUtils
import android.text.format.DateUtils
import android.view.Gravity
import android.view.View
import android.view.ViewGroup
import android.widget.BaseAdapter
import android.widget.EditText
import android.widget.FrameLayout
import android.widget.LinearLayout
import android.widget.ListView

/** Bookmarks and history with search. Returns the chosen URL to the browser ("url", "newTab"). */
open class LibraryActivity : Activity() {
    private lateinit var ui: Ui
    private lateinit var store: Store
    private var showHistory = false
    /** Third tab: open tabs of this profile's other synced devices. */
    private var showDevices = false
    private var items: List<Store.Entry> = emptyList()
    /** Which tab [items] belong to (0 bookmarks, 1 history, 2 devices); the chosen tab may already be another one. */
    private var itemsOf = 0
    private lateinit var screen: Screen
    private lateinit var search: EditText
    private lateinit var empty: FrameLayout
    private lateinit var lv: ListView
    private lateinit var clear: View
    private val adapter = object : BaseAdapter() {
        override fun getCount() = items.size
        override fun getItem(i: Int) = items[i]
        /** Stable per tab, page and visit, so [Motion.flip] knows a row again. */
        override fun getItemId(i: Int) = items[i].let { e -> (31L * itemsOf + (e.url + "\n" + (if (e.url.isEmpty() || itemsOf == 2) e.title else "")).hashCode()) * 1_000_003L + e.time }
        override fun getView(i: Int, convert: View?, parent: ViewGroup?): View =
            if (items[i].url.isEmpty()) header(items[i]) else row(items[i], i == 0 || items[i - 1].url.isEmpty(), i == items.size - 1 || items[i + 1].url.isEmpty())
    }

    override fun onCreate(savedInstanceState: Bundle?) {
        val p = Prefs(this)
        val pal = Ui.applyTheme(this, p)
        super.onCreate(savedInstanceState)
        ui = Ui(this, pal)
        store = Store.get(this)
        showHistory = intent.getBooleanExtra("history", false)

        val devices = intent.getBooleanExtra("devices", false)
        screen = Screen(this, ui, "")
        clear = screen.action(R.drawable.ic_delete, "Clear history", pal.fg) {
            ui.dialog().setTitle("Clear all history?").setPositiveButton("Clear") { _, _ ->
                Store.io.execute { store.clearHistory(); runOnUiThread { load() } }
            }.setNegativeButton("Cancel", null).show()
        }
        val tabs = Segments(ui, listOf("b" to "Bookmarks", "h" to "History", "d" to "Devices"), if (devices) "d" else if (showHistory) "h" else "b") {
            if (it == "d") selectDevices() else select(it == "h")
        }.apply { background = ui.round(pal.card, 10) }
        search = ui.searchField("Search") { load() }
        empty = FrameLayout(this)
        lv = screen.useList(ListView(this)).apply {
            addHeaderView(LinearLayout(this@LibraryActivity).apply {
                orientation = LinearLayout.VERTICAL
                addView(tabs, LinearLayout.LayoutParams(-1, ui.dp(44)).apply { setMargins(ui.dp(16), ui.dp(8), ui.dp(16), 0) })
                addView(search, LinearLayout.LayoutParams(-1, ui.dp(48)).apply { setMargins(ui.dp(16), ui.dp(10), ui.dp(16), ui.dp(4)) })
                addView(empty)
            }, null, false)
            adapter = this@LibraryActivity.adapter
            // Header views (tabs, search) must keep the focus while typing.
            descendantFocusability = ViewGroup.FOCUS_AFTER_DESCENDANTS
        }
        screen.show()
        lv.requestFocus()
        if (devices) selectDevices() else select(showHistory)
    }

    /** Title, hint and clear button of the chosen tab. */
    private fun chosen(title: String) {
        screen.title = title
        search.hint = "Search ${title.lowercase()}"
        Motion.fade(clear, showHistory)
        load()
    }

    private fun showEmpty(icon: Int, title: String, hint: String) {
        val key = title.takeIf { items.isEmpty() }
        if (empty.getChildAt(0)?.tag == key) return
        empty.getChildAt(0)?.takeIf { it.isShown }?.let { v ->
            val at = Rect()
            lv.offsetDescendantRectToMyCoords(v, at)
            Motion.ghost(lv, v, at.left.toFloat(), at.top.toFloat())
        }
        empty.removeAllViews()
        if (key == null) return
        val v = ui.emptyState(icon, title, hint).apply { tag = key }
        empty.addView(v)
        if (Motion.on && lv.isShown) { v.alpha = 0f; v.animate().alpha(1f).setDuration(Motion.MID).setInterpolator(Motion.standard).start() }
    }

    /** Shows [list]: rows that stay glide to their place, the others fade. [emptyState] = what an empty list says. */
    private fun put(list: List<Store.Entry>, emptyState: () -> Unit) = Motion.flip(lv) {
        items = list
        itemsOf = if (showDevices) 2 else if (showHistory) 1 else 0
        emptyState()
        adapter.notifyDataSetChanged()
    }

    private fun select(history: Boolean) {
        showHistory = history
        showDevices = false
        chosen(if (history) "History" else "Bookmarks")
    }

    private fun selectDevices() {
        showDevices = true
        showHistory = false
        chosen("Devices")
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
                put(out) { when {
                    !signedIn -> showEmpty(R.drawable.ic_sync, "Your other devices", "Their open tabs show here. Sign in under Settings > Sync on each device.")
                    needle.isNotEmpty() -> showEmpty(R.drawable.ic_search, "Nothing found", "No open tab matches.")
                    else -> showEmpty(R.drawable.ic_tabs, "No open tabs", "Nothing is open on your other devices yet.")
                } }
            }
        }
    }

    private fun load() {
        val q = search.text.toString()
        if (showDevices) { loadDevices(q); return }
        val h = showHistory
        Store.io.execute {
            val r = if (h) byDay(store.history(q)) else store.bookmarks(q)
            runOnUiThread {
                if (h != showHistory || showDevices) return@runOnUiThread
                put(r) { when {
                    q.isNotBlank() -> showEmpty(R.drawable.ic_search, "Nothing found", "Try another word.")
                    h -> showEmpty(R.drawable.ic_history, "No history", "Pages you visit appear here.")
                    else -> showEmpty(R.drawable.ic_star, "No bookmarks yet", "Tap the star in the menu to keep a page here.")
                } }
            }
        }
    }

    /** Puts a header (url "") before the first visit of each day. */
    private fun byDay(list: List<Store.Entry>): List<Store.Entry> {
        val out = ArrayList<Store.Entry>()
        var day = ""
        for (e in list) {
            val d = DateUtils.getRelativeTimeSpanString(e.time, System.currentTimeMillis(), DateUtils.DAY_IN_MILLIS).toString()
            if (d != day) { out.add(Store.Entry("", d, 0L, false)); day = d }
            out.add(e)
        }
        return out
    }

    private fun header(e: Store.Entry): View = ui.text(e.title + if (e.time > 0) " · " + DateUtils.getRelativeTimeSpanString(e.time) else "", 13.5f, ui.pal.dim, bold = true).apply {
        setPadding(ui.dp(20), ui.dp(20), ui.dp(20), ui.dp(8))
    }

    private fun row(e: Store.Entry, first: Boolean, last: Boolean): View {
        val name = e.title.ifBlank { e.url }
        val texts = LinearLayout(this).apply {
            orientation = LinearLayout.VERTICAL
            addView(ui.text(name, 15f).apply { setSingleLine(); ellipsize = TextUtils.TruncateAt.END })
            addView(ui.text(Prefs.host(e.url).ifEmpty { e.url }, 12.5f, ui.pal.dim).apply { setSingleLine(); ellipsize = TextUtils.TruncateAt.END })
        }
        val card = ui.row(ui.siteTile(Prefs.host(e.url).ifEmpty { name }, e.url)).apply {
            setPadding(ui.dp(14), ui.dp(10), ui.dp(if (showDevices) 14 else 4), ui.dp(10))
            addView(texts, LinearLayout.LayoutParams(0, -2, 1f).apply { marginStart = ui.dp(14) })
            if (showHistory) addView(ui.text(DateUtils.formatDateTime(this@LibraryActivity, e.time, DateUtils.FORMAT_SHOW_TIME), 12.5f, ui.pal.dim).apply { setPadding(ui.dp(8), 0, 0, 0) })
            if (!showDevices) addView(ui.icon(R.drawable.ic_more, 40, 10, ui.pal.dim, "More") { menu(e) })
            background = ui.ripple(null, 0)
            setOnClickListener { done(e.url, showDevices) }
            if (!showDevices) setOnLongClickListener { menu(e); true }
        }
        return FrameLayout(this).apply {
            addView(FrameLayout(this@LibraryActivity).apply {
                background = ui.cardBg(first, last)
                clipToOutline = true
                addView(card, FrameLayout.LayoutParams(-1, -2))
                if (!first) addView(View(this@LibraryActivity).apply { setBackgroundColor(Glass.alpha(ui.pal.fg, 0x12)) },
                    FrameLayout.LayoutParams(-1, maxOf(1, ui.dp(1) / 2), Gravity.TOP).apply { marginStart = ui.dp(66); marginEnd = ui.dp(16) })
            }, FrameLayout.LayoutParams(-1, -2).apply { setMargins(ui.dp(16), if (first && lvTop(e)) ui.dp(12) else 0, ui.dp(16), 0) })
        }
    }

    /** First row of a list without day or device headers: keeps a gap to the search field. */
    private fun lvTop(e: Store.Entry) = items.firstOrNull() === e

    private fun menu(e: Store.Entry) {
        val sh = Sheet(ui)
        sh.title(e.title.ifBlank { e.url }, e.url, if (e.bookmark) R.drawable.ic_star else R.drawable.ic_history)
        fun act(icon: Int, label: String, f: () -> Unit) = sh.item(icon, label) { sh.dismiss(); f() }
        act(R.drawable.ic_tabs, "Open in new tab") { done(e.url, true) }
        act(R.drawable.ic_copy, "Copy link") { (getSystemService(CLIPBOARD_SERVICE) as ClipboardManager).setPrimaryClip(ClipData.newPlainText("link", e.url)) }
        if (e.bookmark) act(R.drawable.ic_edit, "Rename") { rename(e) }
        act(R.drawable.ic_delete, "Delete") {
            Store.io.execute {
                if (e.bookmark) store.setBookmark(e.url, "", false) else store.deleteHistory(e.url)
                runOnUiThread { load() }
            }
        }
        sh.show()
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
