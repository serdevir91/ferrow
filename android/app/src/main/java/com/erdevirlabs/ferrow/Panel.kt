package com.erdevirlabs.ferrow

import android.app.DownloadManager
import android.content.Context
import android.content.Intent
import android.os.Handler
import android.os.Looper
import android.text.TextUtils
import android.text.format.DateUtils
import android.view.Gravity
import android.widget.CheckBox
import android.widget.EditText
import android.widget.LinearLayout
import android.widget.Toast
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
        if (list.isEmpty()) empty("Notes stay on this device. Write down ideas, codes or links.")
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
        val dm = ctx.getSystemService(Context.DOWNLOAD_SERVICE) as DownloadManager
        class D(val id: Long, val title: String, val status: Int, val size: Long, val done: Long, val time: Long)
        Thread {
            val out = ArrayList<D>()
            try {
                dm.query(DownloadManager.Query()).use { c ->
                    while (c.moveToNext()) out.add(D(
                        c.getLong(c.getColumnIndexOrThrow(DownloadManager.COLUMN_ID)),
                        c.getString(c.getColumnIndexOrThrow(DownloadManager.COLUMN_TITLE)) ?: "",
                        c.getInt(c.getColumnIndexOrThrow(DownloadManager.COLUMN_STATUS)),
                        c.getLong(c.getColumnIndexOrThrow(DownloadManager.COLUMN_TOTAL_SIZE_BYTES)),
                        c.getLong(c.getColumnIndexOrThrow(DownloadManager.COLUMN_BYTES_DOWNLOADED_SO_FAR)),
                        c.getLong(c.getColumnIndexOrThrow(DownloadManager.COLUMN_LAST_MODIFIED_TIMESTAMP))))
                }
            } catch (e: Exception) { /* no downloads app */ }
            val list = out.sortedByDescending { it.time }.take(25)
            main.post {
                if (last != DOWNLOADS) return@post
                content.removeAllViews()
                if (list.isEmpty()) empty("No downloads yet.")
                list.forEach { d ->
                    val status = when (d.status) {
                        DownloadManager.STATUS_SUCCESSFUL -> Stats.bytes(d.size) + " · " + DateUtils.getRelativeTimeSpanString(d.time)
                        DownloadManager.STATUS_FAILED -> "Failed"
                        DownloadManager.STATUS_PAUSED -> "Paused"
                        else -> if (d.size > 0) "Downloading… ${d.done * 100 / d.size} %" else "Downloading…"
                    }
                    sheet.item(R.drawable.ic_download, d.title, status, parent = content) {
                        if (d.status != DownloadManager.STATUS_SUCCESSFUL) return@item
                        try {
                            val uri = dm.getUriForDownloadedFile(d.id) ?: return@item
                            ctx.startActivity(Intent(Intent.ACTION_VIEW).setDataAndType(uri, dm.getMimeTypeForDownloadedFile(d.id))
                                .addFlags(Intent.FLAG_GRANT_READ_URI_PERMISSION or Intent.FLAG_ACTIVITY_NEW_TASK))
                        } catch (e: Exception) { Toast.makeText(ctx, "No app can open this file", Toast.LENGTH_SHORT).show() }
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

/** Notes in filesDir/notes.json (newest first). */
object Notes {
    class Note(val id: Long, val text: String, val url: String, val title: String, val time: Long)

    private fun file(ctx: Context) = File(ctx.filesDir, "notes.json")

    fun list(ctx: Context): List<Note> = try {
        val a = JSONArray(file(ctx).takeIf { it.isFile }?.readText() ?: "[]")
        (0 until a.length()).map { a.getJSONObject(it) }.map { Note(it.getLong("id"), it.getString("text"), it.optString("url"), it.optString("title"), it.getLong("time")) }
    } catch (e: Exception) { emptyList() }

    private fun write(ctx: Context, list: List<Note>) {
        val a = JSONArray()
        list.forEach { a.put(JSONObject().put("id", it.id).put("text", it.text).put("url", it.url).put("title", it.title).put("time", it.time)) }
        file(ctx).writeText(a.toString())
    }

    fun add(ctx: Context, text: String, url: String, title: String) {
        val now = System.currentTimeMillis()
        write(ctx, listOf(Note(now, text, url, title, now)) + list(ctx))
    }

    fun update(ctx: Context, id: Long, text: String) =
        write(ctx, list(ctx).map { if (it.id == id) Note(id, text, it.url, it.title, System.currentTimeMillis()) else it }.sortedByDescending { it.time })

    fun delete(ctx: Context, id: Long) = write(ctx, list(ctx).filter { it.id != id })
}
