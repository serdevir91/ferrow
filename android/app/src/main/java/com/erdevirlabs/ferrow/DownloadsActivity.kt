package com.erdevirlabs.ferrow

import android.app.Activity
import android.content.ClipData
import android.content.ClipboardManager
import android.content.Context
import android.graphics.Canvas
import android.graphics.Paint
import android.graphics.RectF
import android.os.Bundle
import android.os.Handler
import android.os.Looper
import android.text.TextUtils
import android.text.format.DateUtils
import android.view.Gravity
import android.view.View
import android.view.ViewGroup
import android.widget.BaseAdapter
import android.widget.LinearLayout
import android.widget.ListView
import android.widget.TextView
import java.security.MessageDigest

/** Ferrow's download list: progress, speed, time left, pause/resume and file actions. */
class DownloadsActivity : Activity() {
    private lateinit var ui: Ui
    private var items: List<Downloads.Item> = emptyList()
    private lateinit var empty: TextView
    private lateinit var lv: ListView
    private val main = Handler(Looper.getMainLooper())
    private var signature = ""
    private val adapter = object : BaseAdapter() {
        override fun getCount() = items.size
        override fun getItem(i: Int) = items[i]
        override fun getItemId(i: Int) = items[i].id
        override fun getView(i: Int, convert: View?, parent: ViewGroup?): View = row(items[i])
    }
    private val refresh = object : Runnable {
        override fun run() {
            load()
            main.postDelayed(this, 500)
        }
    }

    override fun onCreate(savedInstanceState: Bundle?) {
        val p = Prefs(this)
        val pal = Ui.applyTheme(this, p)
        super.onCreate(savedInstanceState)
        ui = Ui(this, pal)

        val clear = ui.text("Clear finished", 14f, pal.accent, bold = true).apply {
            gravity = Gravity.CENTER
            setPadding(ui.dp(14), ui.dp(8), ui.dp(14), ui.dp(8))
            background = ui.ripple(null, 8)
            setOnClickListener {
                if (items.none { it.status == Downloads.DONE }) return@setOnClickListener
                ui.dialog().setTitle("Clear finished downloads?")
                    .setMessage("They are removed from this list. The files stay in your Downloads folder.")
                    .setPositiveButton("Clear") { _, _ -> Downloads.clearFinished(this@DownloadsActivity) }
                    .setNegativeButton("Cancel", null).show()
            }
        }
        val top = ui.row(ui.icon(R.drawable.ic_back, desc = "Back") { finish() }, ui.text("Downloads", 19f, pal.fg, bold = true)).apply {
            setBackgroundColor(pal.bar)
            addView(View(this@DownloadsActivity), LinearLayout.LayoutParams(0, 1, 1f))
            addView(clear)
            setPadding(0, 0, ui.dp(6), 0)
        }
        lv = ListView(this).apply {
            adapter = this@DownloadsActivity.adapter
            divider = null
            clipToPadding = false
            setPadding(0, ui.dp(6), 0, ui.dp(16))
            setOnItemClickListener { _, _, i, _ ->
                val it = items[i]
                if (it.status == Downloads.DONE) Downloads.open(this@DownloadsActivity, it) else actions(it)
            }
            setOnItemLongClickListener { _, _, i, _ -> actions(items[i]); true }
        }
        empty = ui.text("No downloads yet.\nFiles you download appear here and continue after a restart.", 15f, pal.dim).apply {
            gravity = Gravity.CENTER
            setPadding(ui.dp(24), ui.dp(48), ui.dp(24), 0)
        }
        val root = LinearLayout(this).apply {
            orientation = LinearLayout.VERTICAL
            setBackgroundColor(pal.bg)
            addView(top, LinearLayout.LayoutParams(-1, ui.dp(56)))
            addView(empty, LinearLayout.LayoutParams(-1, -2))
            addView(lv, LinearLayout.LayoutParams(-1, 0, 1f))
        }
        setContentView(root)
        ui.systemBars(root)
    }

    override fun onResume() {
        super.onResume()
        Downloads.resumeAll(this)
        main.post(refresh)
    }

    override fun onPause() {
        super.onPause()
        main.removeCallbacks(refresh)
    }

    private fun load() {
        val list = Downloads.list(this)
        val sig = list.joinToString("|") { "${it.id}:${it.status}:${it.done}:${it.total}:${it.speed}:${it.name}" }
        if (sig == signature) return
        signature = sig
        items = list
        empty.visibility = if (list.isEmpty()) View.VISIBLE else View.GONE
        adapter.notifyDataSetChanged()
    }

    private fun statusLine(d: Downloads.Item): String {
        val size = if (d.total > 0) "${Stats.bytes(d.done)} of ${Stats.bytes(d.total)}" else Stats.bytes(d.done)
        return when (d.status) {
            Downloads.RUNNING -> {
                val parts = arrayListOf(size, "${Stats.bytes(d.speed)}/s")
                if (d.eta >= 0) parts.add("${Stats.duration(d.eta.coerceAtLeast(1))} left")
                parts.joinToString(" · ")
            }
            Downloads.QUEUED -> "Waiting · $size"
            Downloads.PAUSED -> "Paused · $size"
            Downloads.FAILED -> "Failed: ${d.error} · $size"
            else -> "${Stats.bytes(d.total)} · ${d.host.ifEmpty { "file" }} · ${DateUtils.getRelativeTimeSpanString(if (d.finished > 0) d.finished else d.time)}"
        }
    }

    private fun row(d: Downloads.Item): View {
        val pal = ui.pal
        val failed = d.status == Downloads.FAILED
        val iconTint = when { failed -> 0xFFFF4D5E.toInt(); d.status == Downloads.DONE -> pal.accent; else -> pal.fg }
        val badge = ui.icon(if (failed) R.drawable.ic_warning else if (d.status == Downloads.DONE) R.drawable.ic_dl_file else R.drawable.ic_download, 42, 10, iconTint).apply {
            background = ui.round(ui.tint(iconTint, 0x22), 10)
        }
        val name = ui.text(d.name, 15f, pal.fg, bold = true).apply { setSingleLine(); ellipsize = TextUtils.TruncateAt.MIDDLE }
        val sub = ui.text(statusLine(d), 12.5f, if (failed) 0xFFFF4D5E.toInt() else pal.dim).apply { setSingleLine(); ellipsize = TextUtils.TruncateAt.END }
        val texts = LinearLayout(this).apply {
            orientation = LinearLayout.VERTICAL
            addView(name)
            if (d.insecure) addView(ui.text("Not secure (http)", 11.5f, 0xFFFFA726.toInt(), bold = true))
            if (d.status != Downloads.DONE) addView(Bar(this@DownloadsActivity, pal, d), LinearLayout.LayoutParams(-1, ui.dp(5)).apply { setMargins(0, ui.dp(6), 0, ui.dp(5)) })
            addView(sub)
        }
        val quick: View? = when (d.status) {
            Downloads.RUNNING, Downloads.QUEUED -> ui.icon(R.drawable.ic_dl_pause, 42, 10, pal.fg, "Pause") { Downloads.pause(this, d.id); soon() }
            Downloads.PAUSED -> ui.icon(R.drawable.ic_dl_play, 42, 10, pal.accent, "Resume") { Downloads.resume(this, d.id); soon() }
            Downloads.FAILED -> ui.icon(R.drawable.ic_reload, 42, 10, pal.accent, "Retry") { Downloads.resume(this, d.id); soon() }
            else -> null
        }
        return ui.row(badge).apply {
            setPadding(ui.dp(12), ui.dp(8), ui.dp(4), ui.dp(8))
            (badge.layoutParams as LinearLayout.LayoutParams).marginEnd = ui.dp(12)
            addView(texts, LinearLayout.LayoutParams(0, -2, 1f))
            if (quick != null) addView(quick)
            addView(ui.icon(R.drawable.ic_more, 42, 10, pal.dim, "More") { actions(d) })
        }
    }

    /** Forces the next refresh to redraw. */
    private fun soon() { signature = ""; main.postDelayed({ load() }, 150) }

    private fun actions(d: Downloads.Item) {
        val sh = Sheet(ui)
        sh.title(d.name, d.url.takeIf { !it.startsWith("data:") } ?: "From this page", if (d.status == Downloads.DONE) R.drawable.ic_dl_file else R.drawable.ic_download)
        if (d.insecure) sh.note("Downloaded over http. The file could have been changed on the way. Verify its SHA-256 if the site publishes one.", 0xFFFFA726.toInt())
        fun act(icon: Int, title: String, sub: String? = null, f: () -> Unit) = sh.item(icon, title, sub) { sh.dismiss(); f(); soon() }
        when (d.status) {
            Downloads.DONE -> {
                act(R.drawable.ic_dl_file, "Open") { Downloads.open(this, d) }
                act(R.drawable.ic_share, "Share") { Downloads.share(this, d) }
                act(R.drawable.ic_dl_verified, "Verify SHA-256", "Checksum of the saved file") { verify(d) }
            }
            Downloads.RUNNING, Downloads.QUEUED -> act(R.drawable.ic_dl_pause, "Pause") { Downloads.pause(this, d.id) }
            Downloads.PAUSED -> act(R.drawable.ic_dl_play, "Resume") { Downloads.resume(this, d.id) }
            Downloads.FAILED -> act(R.drawable.ic_reload, "Retry", "Continues where it stopped") { Downloads.resume(this, d.id) }
        }
        if (!d.url.startsWith("data:") && !d.url.startsWith("blob:")) act(R.drawable.ic_copy, "Copy link") {
            (getSystemService(Context.CLIPBOARD_SERVICE) as ClipboardManager).setPrimaryClip(ClipData.newPlainText("link", d.url))
        }
        if (d.status == Downloads.DONE) {
            act(R.drawable.ic_close, "Remove from list", "The file stays in Downloads") { Downloads.remove(this, d.id, false) }
            act(R.drawable.ic_delete, "Delete file") {
                ui.dialog().setTitle("Delete ${d.name}?").setMessage("The file is deleted from your device.")
                    .setPositiveButton("Delete") { _, _ -> Downloads.remove(this, d.id, true); soon() }
                    .setNegativeButton("Cancel", null).show()
            }
        } else {
            act(R.drawable.ic_delete, "Cancel download", "Deletes the unfinished file") { Downloads.cancel(this, d.id) }
        }
        sh.show()
    }

    private fun verify(d: Downloads.Item) {
        val dlg = ui.dialog().setTitle("SHA-256").setMessage("Computing…").setPositiveButton("OK", null).show()
        Thread {
            val hex = try {
                val md = MessageDigest.getInstance("SHA-256")
                (Downloads.openStream(this, d) ?: throw java.io.IOException("File not found")).use { ins ->
                    val buf = ByteArray(256 * 1024)
                    while (true) { val n = ins.read(buf); if (n < 0) break; md.update(buf, 0, n) }
                }
                md.digest().joinToString("") { "%02x".format(it) }
            } catch (e: Exception) { null }
            main.post {
                if (!dlg.isShowing) return@post
                if (hex == null) { dlg.setMessage("Cannot read the file."); return@post }
                dlg.setMessage("${d.name}\n\n${hex.chunked(8).joinToString(" ")}\n\nCompare it with the checksum the website publishes.")
                dlg.getButton(android.app.AlertDialog.BUTTON_POSITIVE)?.apply {
                    text = "Copy"
                    setOnClickListener {
                        (getSystemService(Context.CLIPBOARD_SERVICE) as ClipboardManager).setPrimaryClip(ClipData.newPlainText("sha256", hex))
                        Downloads.toast(this@DownloadsActivity, "Copied")
                        dlg.dismiss()
                    }
                }
            }
        }.start()
    }

    /** Thin progress bar; moving stripe when the size is unknown. */
    private class Bar(ctx: Context, private val pal: Palette, private val d: Downloads.Item) : View(ctx) {
        private val paint = Paint(Paint.ANTI_ALIAS_FLAG)
        private val r = RectF()

        override fun onDraw(c: Canvas) {
            val h = height.toFloat()
            val rad = h / 2
            paint.color = pal.pill
            r.set(0f, 0f, width.toFloat(), h)
            c.drawRoundRect(r, rad, rad, paint)
            val color = when (d.status) {
                Downloads.FAILED -> 0xFFFF4D5E.toInt()
                Downloads.PAUSED, Downloads.QUEUED -> pal.dim
                else -> pal.accent
            }
            paint.color = color
            if (d.total > 0) {
                val f = (d.done.toFloat() / d.total).coerceIn(0f, 1f)
                r.set(0f, 0f, maxOf(h, width * f), h)
            } else {
                val w = width / 4f
                val x = ((System.currentTimeMillis() / 4) % (width + w).toLong()) - w
                r.set(x, 0f, x + w, h)
            }
            c.drawRoundRect(r, rad, rad, paint)
        }
    }
}
