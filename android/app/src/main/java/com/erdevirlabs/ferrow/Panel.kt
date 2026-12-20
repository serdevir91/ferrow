package com.erdevirlabs.ferrow

import android.content.Context
import android.os.Handler
import android.os.Looper
import android.text.TextUtils
import android.text.format.DateUtils
import android.view.Gravity
import android.widget.CheckBox
import android.widget.EditText
import android.widget.LinearLayout
import org.json.JSONArray
import org.json.JSONObject
import java.io.File

/** What the panel needs from the browser. */
interface PanelHost {
    val incognito: Boolean
    val currentUrl: String
    val currentTitle: String
    fun openUrl(url: String, inNewTab: Boolean)
    fun runAction(a: Action)
    fun openIncognito(url: String?)
    fun openExtensions()
}

/**
 * Panel (like Vivaldi's panels, as a bottom sheet): quick actions on top, then Bookmarks, History,
 * Notes and Downloads. Opened from the Panel button (bottom toolbar by default) or the menu.
 */
class Panel(private val ui: Ui, private val host: PanelHost) {
    private val pal = ui.pal
    private val ctx: Context = ui.ctx
    private val main = Handler(Looper.getMainLooper())
    private val sheet = Sheet(ui)
    private val content = LinearLayout(ctx).apply { orientation = LinearLayout.VERTICAL; minimumHeight = ui.dp(220) }
    private val tabs = ArrayList<android.widget.TextView>()

    fun show(section: Int = -1) {
        quickActions()
        val seg = LinearLayout(ctx).apply {
            orientation = LinearLayout.HORIZONTAL
            background = ui.round(pal.pill, 20)
            setPadding(ui.dp(3), ui.dp(3), ui.dp(3), ui.dp(3))
        }
        SECTIONS.forEachIndexed { i, name ->
            val t = ui.text(name, 13.5f, pal.dim, bold = true).apply {
                gravity = Gravity.CENTER
                setSingleLine()
                setOnClickListener { select(i) }
            }
            tabs.add(t)
            seg.addView(t, LinearLayout.LayoutParams(0, ui.dp(36), 1f))
        }
        sheet.body.addView(seg, LinearLayout.LayoutParams(-1, -2).apply { topMargin = ui.dp(18); bottomMargin = ui.dp(8) })
        sheet.body.addView(content)
        select(if (section >= 0) section else last)
        sheet.show()
    }

    private fun quickActions() {
        val actions = listOfNotNull(
            if (host.incognito) null else Action.INCOGNITO, Action.SHIELD, Action.EXTENSIONS, Action.DARK_PAGES,
            Action.DESKTOP, Action.FIND, Action.SHARE, Action.SETTINGS,
        )
        val grid = LinearLayout(ctx).apply { orientation = LinearLayout.VERTICAL }
        actions.chunked(4).forEach { rowActions ->
            val row = LinearLayout(ctx).apply { orientation = LinearLayout.HORIZONTAL }
            rowActions.forEach { a ->
                val label = when (a) { Action.INCOGNITO -> "Incognito"; Action.DESKTOP -> "Desktop"; Action.FIND -> "Find"; else -> a.label }
                val cell = LinearLayout(ctx).apply {
                    orientation = LinearLayout.VERTICAL
                    gravity = Gravity.CENTER_HORIZONTAL
                    setPadding(0, ui.dp(8), 0, ui.dp(8))
                    background = ui.ripple(null, 16)
                    addView(sheet.badge(a.icon, if (a == Action.INCOGNITO) pal.accent else pal.fg), LinearLayout.LayoutParams(ui.dp(48), ui.dp(48)))
                    addView(ui.text(label, 12f, pal.fg).apply { gravity = Gravity.CENTER; setSingleLine(); ellipsize = TextUtils.TruncateAt.END; setPadding(0, ui.dp(6), 0, 0) })
                    setOnClickListener { sheet.dismiss(); host.runAction(a) }
                }
                row.addView(cell, LinearLayout.LayoutParams(0, -2, 1f))
            }
            repeat(4 - rowActions.size) { row.addView(android.view.View(ctx), LinearLayout.LayoutParams(0, 1, 1f)) }
            grid.addView(row)
        }
        sheet.body.addView(grid)
    }

    private fun select(i: Int) {
        last = i
        tabs.forEachIndexed { j, t ->
            t.setTextColor(if (j == i) pal.fg else pal.dim)
            t.background = if (j == i) ui.round(pal.card, 17) else null
        }
        content.removeAllViews()
        when (i) {
            BOOKMARKS, HISTORY -> library(i == HISTORY)
            NOTES -> notes()
            DOWNLOADS -> downloads()
        }
        // Section change: the new list rises in softly.
        if (Motion.on && content.isAttachedToWindow) {
            content.alpha = 0f; content.translationY = ui.dp(10).toFloat()
            content.animate().alpha(1f).translationY(0f).setDuration(240).setInterpolator(Motion.standard).start()
        }
    }

    private fun empty(text: String) = content.addView(ui.text(text, 14f, pal.dim).apply {
        gravity = Gravity.CENTER; setPadding(ui.dp(16), ui.dp(40), ui.dp(16), ui.dp(40))
    }, LinearLayout.LayoutParams(-1, -2))

    private fun library(history: Boolean) {
        Store.io.execute {
            val s = Store.get(ctx)
            val items = if (history) s.history("", 40) else s.bookmarks("").take(60)
            main.post {
                if (last != (if (history) HISTORY else BOOKMARKS)) return@post
                content.removeAllViews()
                if (items.isEmpty()) empty(if (history) "No history yet." else "No bookmarks yet. Tap the star in the menu to add one.")
                items.forEach { e ->
                    val sub = if (history) DateUtils.getRelativeTimeSpanString(e.time).toString() + " · " + Prefs.host(e.url) else Prefs.host(e.url)
                    sheet.item(if (history) R.drawable.ic_history else R.drawable.ic_star, e.title.ifBlank { e.url }, sub, parent = content) {
                        sheet.dismiss(); host.openUrl(e.url, false)
                    }.setOnLongClickListener { sheet.dismiss(); host.openUrl(e.url, true); true }
                }
                if (items.isNotEmpty()) sheet.item(0, if (history) "All history" else "All bookmarks", null, parent = content) {
                    sheet.dismiss(); host.runAction(if (history) Action.HISTORY else Action.BOOKMARKS)
                }
            }
        }
    }

    private fun notes() {
        sheet.item(R.drawable.ic_add, "New note", if (host.currentUrl.startsWith("http")) "Can include a link to this page" else null, parent = content) { editNote(null) }
        val list = Notes.list(ctx)
        if (list.isEmpty()) empty("Write down ideas, codes or links. With Sync on, notes also reach your other devices.")
        list.forEach { n ->
            val first = n.text.lineSequence().firstOrNull { it.isNotBlank() }?.trim() ?: "(empty)"
            val sub = listOfNotNull(DateUtils.getRelativeTimeSpanString(n.time).toString(), n.url.takeIf { it.isNotEmpty() }?.let { Prefs.host(it) }).joinToString(" · ")
            sheet.item(R.drawable.ic_note, first, sub, parent = content) { editNote(n) }
        }
    }

    private fun editNote(n: Notes.Note?) {
        val input = EditText(ctx).apply {
            setText(n?.text ?: "")
            hint = "Note"
            minLines = 4
            gravity = Gravity.TOP or Gravity.START
            setTextColor(pal.fg)
            setHintTextColor(pal.dim)
        }
        val attach = CheckBox(ctx).apply {
            text = "Link to this page"
            isChecked = true
            buttonTintList = android.content.res.ColorStateList.valueOf(pal.accent)
            setTextColor(pal.fg)
        }
        val box = LinearLayout(ctx).apply {
            orientation = LinearLayout.VERTICAL
            setPadding(ui.dp(20), ui.dp(8), ui.dp(20), 0)
            addView(input, LinearLayout.LayoutParams(-1, -2))
            if (n == null && host.currentUrl.startsWith("http")) addView(attach)
        }
        val d = ui.dialog().setTitle(if (n == null) "New note" else "Note").setView(box)
            .setPositiveButton("Save") { _, _ ->
                val text = input.text.toString().trim()
                if (text.isEmpty()) return@setPositiveButton
                if (n == null) Notes.add(ctx, text, if (attach.isChecked && host.currentUrl.startsWith("http")) host.currentUrl else "", host.currentTitle)
                else Notes.update(ctx, n.id, text)
                select(NOTES)
            }
            .setNegativeButton("Cancel", null)
        if (n != null) {
            d.setNegativeButton("Delete") { _, _ -> Notes.delete(ctx, n.id); select(NOTES) }
            if (n.url.isNotEmpty()) d.setNeutralButton("Open link") { _, _ -> sheet.dismiss(); host.openUrl(n.url, true) }
        }
        d.show()
    }

    private fun downloads() {
        Thread {
            val list = try { Downloads.recent(ctx, 25) } catch (e: Exception) { emptyList() }
            main.post {
                if (last != DOWNLOADS) return@post
                content.removeAllViews()
                if (list.isEmpty()) empty("No downloads yet.")
                list.forEach { d ->
                    val status = when (d.status) {
                        Downloads.DONE -> Stats.bytes(d.total) + " · " + DateUtils.getRelativeTimeSpanString(if (d.finished > 0) d.finished else d.time)
                        Downloads.FAILED -> "Failed"
                        Downloads.PAUSED -> "Paused"
                        Downloads.QUEUED -> "Waiting…"
                        else -> if (d.total > 0) "Downloading… ${d.done * 100 / d.total} %" else "Downloading…"
                    }
                    sheet.item(if (d.status == Downloads.DONE) R.drawable.ic_dl_file else R.drawable.ic_download, d.name, status, parent = content) {
                        if (d.status == Downloads.DONE) Downloads.open(ctx, d)
                        else { sheet.dismiss(); host.runAction(Action.DOWNLOADS) }
                    }
                }
                sheet.item(0, "All downloads", null, parent = content) { sheet.dismiss(); host.runAction(Action.DOWNLOADS) }
            }
        }.start()
    }

    companion object {
        const val BOOKMARKS = 0
        const val HISTORY = 1
        const val NOTES = 2
        const val DOWNLOADS = 3
        private val SECTIONS = listOf("Bookmarks", "History", "Notes", "Downloads")
        private var last = BOOKMARKS
    }
}

/** Notes in notes.json of the profile's files folder (newest first). */
object Notes {
    class Note(val id: Long, val text: String, val url: String, val title: String, val time: Long)

    private fun file(ctx: Context, slot: Int = Profile.slot) = File(Profile.files(ctx, slot), "notes.json")

    fun list(ctx: Context, slot: Int = Profile.slot): List<Note> = try {
        val a = JSONArray(file(ctx, slot).takeIf { it.isFile }?.readText() ?: "[]")
        (0 until a.length()).map { a.getJSONObject(it) }.map { Note(it.getLong("id"), it.getString("text"), it.optString("url"), it.optString("title"), it.getLong("time")) }
    } catch (e: Exception) { emptyList() }

    /** [touch] = false for sync apply (no new change signal). */
    fun write(ctx: Context, list: List<Note>, touch: Boolean = true) {
        val a = JSONArray()
        list.forEach { a.put(JSONObject().put("id", it.id).put("text", it.text).put("url", it.url).put("title", it.title).put("time", it.time)) }
        file(ctx).writeText(a.toString())
        if (touch) Sync.touch()
    }

    fun add(ctx: Context, text: String, url: String, title: String) {
        val now = System.currentTimeMillis()
        write(ctx, listOf(Note(now, text, url, title, now)) + list(ctx))
    }

    fun update(ctx: Context, id: Long, text: String) =
        write(ctx, list(ctx).map { if (it.id == id) Note(id, text, it.url, it.title, System.currentTimeMillis()) else it }.sortedByDescending { it.time })

    fun delete(ctx: Context, id: Long) = write(ctx, list(ctx).filter { it.id != id })
}
