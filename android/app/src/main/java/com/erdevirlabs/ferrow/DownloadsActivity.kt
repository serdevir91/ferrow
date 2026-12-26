package com.erdevirlabs.ferrow

import android.app.Activity
import android.content.ClipData
import android.content.ClipboardManager
import android.content.Context
import android.content.Intent
import android.graphics.Bitmap
import android.graphics.Canvas
import android.graphics.LinearGradient
import android.graphics.Paint
import android.graphics.Path
import android.graphics.RectF
import android.graphics.Shader
import android.os.Build
import android.os.Bundle
import android.os.Environment
import android.os.Handler
import android.os.Looper
import android.os.StatFs
import android.text.TextUtils
import android.text.format.DateUtils
import android.util.LruCache
import android.util.Size
import android.view.Gravity
import android.view.View
import android.view.ViewGroup
import android.widget.BaseAdapter
import android.widget.FrameLayout
import android.widget.HorizontalScrollView
import android.widget.ImageView
import android.widget.LinearLayout
import android.widget.ListView
import android.widget.TextView
import java.security.MessageDigest
import java.util.Calendar
import java.util.concurrent.Executors

/**
 * Ferrow's download list. On top a card with the live speed curve (or, with nothing running, what the files take on
 * the phone), then a filter by file type, running downloads as cards with their progress, and finished files by
 * day with a thumbnail or a coloured type tile. The list refreshes twice a second: rows are updated in place, the
 * list is only rebuilt when a file is added, removed or changes its state.
 */
class DownloadsActivity : Activity() {
    /** File type groups with their colour; the order is the order of the filter. */
    private enum class Kind(val label: String, val color: Int) {
        VIDEO("Video", Screen.ROSE), IMAGE("Images", Screen.VIOLET), AUDIO("Audio", Screen.AMBER), DOC("Documents", Screen.BLUE),
        APP("Apps", Screen.GREEN), ARCHIVE("Archives", Screen.ORANGE), OTHER("Other", Screen.SLATE)
    }

    private class Line(val label: String?, val d: Downloads.Item?, val first: Boolean, val last: Boolean)

    private lateinit var ui: Ui
    private lateinit var screen: Screen
    private lateinit var lv: ListView
    private lateinit var header: LinearLayout
    private lateinit var clear: TextView
    /** Opened from the incognito window: only the private downloads, and nothing of them in recent apps. */
    private val hidden by lazy { intent.getBooleanExtra(EXTRA_PRIVATE, false) }
    private lateinit var hero: Hero
    private lateinit var chips: LinearLayout
    private lateinit var chipScroll: View
    private lateinit var empty: View
    private var items: List<Downloads.Item> = emptyList()
    private var lines: List<Line> = emptyList()
    private var filter: Kind? = null
    private val main = Handler(Looper.getMainLooper())
    /** What the list is built from; progress and speed are not in it. */
    private var signature = ""
    private var chipKey = ""
    private var chipsFor: Kind? = null
    private val thumbs = LruCache<Long, Bitmap>(60)
    private val noThumb = HashSet<Long>()
    private val loader = Executors.newFixedThreadPool(2)

    private val adapter = object : BaseAdapter() {
        override fun getCount() = lines.size
        override fun getItem(i: Int) = lines[i]
        override fun getItemId(i: Int) = lines[i].let { it.d?.id ?: -(1L + (it.label.hashCode() and 0x7fffffff)) }
        override fun hasStableIds() = true
        override fun getViewTypeCount() = 3
        override fun getItemViewType(i: Int) = lines[i].let { if (it.d == null) 0 else if (it.d.status == Downloads.DONE) 2 else 1 }
        override fun getView(i: Int, convert: View?, parent: ViewGroup?): View {
            val l = lines[i]
            val d = l.d ?: return ((convert as? TextView) ?: ui.text("", 13.5f, ui.pal.dim, bold = true).apply { setPadding(ui.dp(20), ui.dp(20), ui.dp(20), ui.dp(8)) }).apply { text = l.label }
            if (d.status == Downloads.DONE) return ((convert?.tag as? DoneRow) ?: DoneRow()).also { it.bind(l) }.root
            return ((convert?.tag as? ActiveRow) ?: ActiveRow()).also { it.bind(d) }.root
        }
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
        if (hidden && !p.incognitoScreenshots) window.addFlags(android.view.WindowManager.LayoutParams.FLAG_SECURE)
        screen = Screen(this, ui, if (hidden) "Private downloads" else "Downloads")
        clear = screen.action("Clear") {
            ui.dialog().setTitle(if (hidden) "Delete all private downloads?" else "Clear finished downloads?")
                .setMessage(if (hidden) "The files are deleted from your device." else "They are removed from this list. The files stay in your Downloads folder.")
                .setPositiveButton(if (hidden) "Delete" else "Clear") { _, _ -> Downloads.clearFinished(this, hidden); soon() }
                .setNegativeButton("Cancel", null).show()
        }.apply { if (hidden) text = "Delete all"; contentDescription = if (hidden) "Delete all" else "Clear finished"; visibility = View.GONE }
        screen.action(R.drawable.ic_add, "Add torrent") { addTorrent() }
        hero = Hero()
        chips = LinearLayout(this).apply { orientation = LinearLayout.HORIZONTAL; setPadding(ui.dp(16), ui.dp(14), ui.dp(8), ui.dp(8)) }
        chipScroll = HorizontalScrollView(this).apply { isHorizontalScrollBarEnabled = false; addView(chips) }
        empty = if (hidden) ui.emptyState(R.drawable.ic_incognito, "No private downloads", "Files you download in incognito stay inside Ferrow. Other apps, the gallery and the normal download list do not show them.")
            else ui.emptyState(R.drawable.ic_download, "No downloads yet", "Files and torrents you download appear here and continue after a restart.")
        lv = screen.useList(ListView(this)).apply {
            header = LinearLayout(this@DownloadsActivity).apply {
                orientation = LinearLayout.VERTICAL
                addView(hero.root, LinearLayout.LayoutParams(-1, -2).apply { setMargins(ui.dp(16), ui.dp(8), ui.dp(16), 0) })
                addView(chipScroll)
                addView(empty)
            }
            addHeaderView(header, null, false)
            adapter = this@DownloadsActivity.adapter
        }
        screen.show()
        load()
        if (savedInstanceState == null && Motion.on) lv.apply {
            alpha = 0f; translationY = ui.dp(14).toFloat()
            animate().alpha(1f).translationY(0f).setDuration(300).setInterpolator(Motion.decelerate).start()
        }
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

    override fun onDestroy() { super.onDestroy(); loader.shutdownNow() }

    // Private downloads with the incognito lock on: leaving the app closes this screen, and the window below locks.
    private var ownPlayer = false

    override fun startActivityForResult(intent: Intent, requestCode: Int, options: Bundle?) {
        ownPlayer = intent.component?.packageName == packageName
        @Suppress("DEPRECATION") super.startActivityForResult(intent, requestCode, options)
    }

    override fun onStart() { super.onStart(); ownPlayer = false }

    override fun onStop() {
        super.onStop()
        if (hidden && !ownPlayer && !isFinishing && !isChangingConfigurations && Prefs(this).incognitoLock) leave()
    }

    @Deprecated("Simple activity results")
    override fun onActivityResult(requestCode: Int, resultCode: Int, data: Intent?) {
        @Suppress("DEPRECATION") super.onActivityResult(requestCode, resultCode, data)
        if (resultCode == IncognitoGuard.RESULT_LEFT) leave()
        if (requestCode == REQ_TORRENT && resultCode == RESULT_OK) data?.data?.let { Torrents.openFile(this, it, hidden) }
    }

    private fun leave() { setResult(IncognitoGuard.RESULT_LEFT); finish() }

    // ------------------------------------------------------------ data

    private fun at(d: Downloads.Item) = if (d.finished > 0) d.finished else d.time

    private fun load() {
        items = Downloads.list(this, hidden)
        if (filter != null && items.none { kind(it) == filter }) filter = null
        val sig = "$filter|" + items.joinToString("|") { "${it.id}:${it.status}:${it.name}:${it.uri.length}:${it.sharing}" }
        if (sig == signature) {
            hero.update()
            // Same rows: only numbers moved.
            val byId = items.associateBy { it.id }
            for (i in 0 until lv.childCount) (lv.getChildAt(i).tag as? ActiveRow)?.let { r -> byId[r.id]?.let(r::bind) }
            return
        }
        val first = signature.isEmpty() && lines.isEmpty()
        signature = sig
        // One layout: the parts of the header and the rows glide to their new places, new ones fade in, removed ones out.
        if (first) rebuild() else Motion.flip(header) { Motion.flip(lv) { rebuild() } }
    }

    private fun rebuild() {
        hero.update()
        val shown = items.filter { filter == null || kind(it) == filter }
        val out = ArrayList<Line>()
        val active = shown.filter { it.status != Downloads.DONE }
        active.forEach { out.add(Line(null, it, true, true)) }
        shown.filter { it.status == Downloads.DONE }.sortedByDescending { at(it) }.groupBy { day(at(it)) }.forEach { (label, list) ->
            out.add(Line(label, null, false, false))
            list.forEachIndexed { i, d -> out.add(Line(null, d, i == 0, i == list.size - 1)) }
        }
        lines = out
        empty.visibility = if (items.isEmpty()) View.VISIBLE else View.GONE
        Motion.fade(clear, items.any { it.status == Downloads.DONE })
        buildChips()
        adapter.notifyDataSetChanged()
    }

    private fun day(t: Long): String {
        fun start(back: Int) = Calendar.getInstance().apply { set(Calendar.HOUR_OF_DAY, 0); set(Calendar.MINUTE, 0); set(Calendar.SECOND, 0); set(Calendar.MILLISECOND, 0); add(Calendar.DAY_OF_YEAR, -back) }.timeInMillis
        return when {
            t >= start(0) -> "Today"
            t >= start(1) -> "Yesterday"
            t >= start(6) -> DateUtils.formatDateTime(this, t, DateUtils.FORMAT_SHOW_WEEKDAY)
            else -> DateUtils.formatDateTime(this, t, DateUtils.FORMAT_SHOW_DATE or DateUtils.FORMAT_NO_MONTH_DAY or DateUtils.FORMAT_SHOW_YEAR)
        }
    }

    private fun ext(name: String) = name.substringAfterLast('.', "").lowercase().takeIf { it.length in 1..5 && it.all(Char::isLetterOrDigit) } ?: ""

    private fun kind(d: Downloads.Item): Kind {
        if (d.files > 1) return Kind.OTHER
        val m = d.mime.lowercase()
        return when (ext(d.name)) {
            "apk", "xapk", "apks", "aab", "exe", "msi", "dmg", "deb", "ipa" -> Kind.APP
            "zip", "rar", "7z", "tar", "gz", "bz2", "xz", "iso" -> Kind.ARCHIVE
            "pdf", "doc", "docx", "xls", "xlsx", "ppt", "pptx", "txt", "csv", "epub", "odt", "ods", "html", "md", "json", "rtf" -> Kind.DOC
            "mp4", "mkv", "webm", "mov", "avi", "m4v", "ts", "3gp" -> Kind.VIDEO
            "jpg", "jpeg", "png", "gif", "webp", "svg", "avif", "heic", "bmp" -> Kind.IMAGE
            "mp3", "m4a", "ogg", "opus", "wav", "flac", "aac" -> Kind.AUDIO
            else -> when {
                m.startsWith("video/") -> Kind.VIDEO
                m.startsWith("image/") -> Kind.IMAGE
                m.startsWith("audio/") -> Kind.AUDIO
                m.startsWith("text/") -> Kind.DOC
                else -> Kind.OTHER
            }
        }
    }

    // ------------------------------------------------------------ filter

    private fun buildChips() {
        val counts = items.groupingBy { kind(it) }.eachCount()
        val key = "$filter|$counts"
        if (key == chipKey) return
        chipKey = key
        chips.removeAllViews()
        chipScroll.visibility = if (counts.size < 2) View.GONE else View.VISIBLE
        fun chip(label: String, n: Int, k: Kind?) {
            val on = filter == k
            chips.addView(ui.row().apply {
                setPadding(ui.dp(12), 0, ui.dp(12), 0)
                val fill = ui.round(if (on) ui.pal.accent else ui.pal.card, 10)
                background = ui.ripple(fill, 10)
                // The chip that was or is now chosen changes its colour softly.
                if (chips.isShown && on != (chipsFor == k)) Motion.color(if (on) ui.pal.card else ui.pal.accent, if (on) ui.pal.accent else ui.pal.card, Motion.MID) { fill.setColor(it) }
                if (k != null) addView(View(this@DownloadsActivity).apply { background = ui.round(if (on) ui.pal.onAccent else k.color, 3) }, LinearLayout.LayoutParams(ui.dp(9), ui.dp(9)).apply { marginEnd = ui.dp(8) })
                addView(ui.text(label, 13.5f, if (on) ui.pal.onAccent else ui.pal.fg, bold = true))
                addView(ui.text("$n", 12.5f, if (on) Glass.alpha(ui.pal.onAccent, 0xB0) else ui.pal.dim, bold = true).apply { setPadding(ui.dp(6), 0, 0, 0) })
                contentDescription = "$label, $n"
                isSelected = on
                setOnClickListener { filter = if (on) null else k; load() }
                Motion.press(this)
            }, LinearLayout.LayoutParams(-2, ui.dp(36)).apply { marginEnd = ui.dp(8) })
        }
        chip("All", items.size, null)
        Kind.entries.forEach { k -> counts[k]?.let { chip(k.label, it, k) } }
        chipsFor = filter
    }

    // ------------------------------------------------------------ top card

    /** Live speed while something runs, storage otherwise. */
    private inner class Hero {
        val root = LinearLayout(this@DownloadsActivity).apply { orientation = LinearLayout.VERTICAL; background = ui.cardBg(); clipToOutline = true; visibility = View.GONE }
        private val caption = ui.text("", 13f, ui.pal.dim, bold = true)
        private val big = ui.text("", 30f, ui.pal.fg, bold = true).apply { letterSpacing = -.02f; setSingleLine() }
        private val sub = ui.text("", 13f, ui.pal.dim).apply { setSingleLine(); ellipsize = TextUtils.TruncateAt.END }
        private val all = ui.icon(R.drawable.ic_dl_pause, 44, 11, ui.pal.accentText, "Pause all") { toggleAll() }.apply { background = ui.ripple(ui.round(ui.tint(ui.pal.accent, 0x24), 10), 10) }
        private val graph = SpeedGraph(this@DownloadsActivity, ui.pal)
        private val storage = StorageBar(this@DownloadsActivity, ui)
        private var paused = false
        private var storageKey = ""
        /** Speed curve and storage bar share one place of one height and fade into each other. */
        private val slot = FrameLayout(this@DownloadsActivity)

        init {
            root.addView(ui.row().apply {
                setPadding(ui.dp(16), ui.dp(14), ui.dp(14), ui.dp(8))
                addView(LinearLayout(this@DownloadsActivity).apply { orientation = LinearLayout.VERTICAL; addView(caption); addView(big); addView(sub) }, LinearLayout.LayoutParams(0, -2, 1f))
                addView(all)
            })
            graph.visibility = View.INVISIBLE; storage.visibility = View.INVISIBLE
            slot.addView(graph, FrameLayout.LayoutParams(-1, -1))
            slot.addView(storage, FrameLayout.LayoutParams(-1, ui.dp(10), Gravity.BOTTOM).apply { setMargins(ui.dp(16), 0, ui.dp(16), ui.dp(18)) })
            root.addView(slot, LinearLayout.LayoutParams(-1, ui.dp(52)))
        }

        private fun toggleAll() {
            val act = this@DownloadsActivity
            items.forEach { d -> if (paused) { if (d.status == Downloads.PAUSED) Downloads.resume(act, d.id) } else if (d.status == Downloads.RUNNING || d.status == Downloads.QUEUED) Downloads.pause(act, d.id) }
            soon()
        }

        fun update() {
            root.visibility = if (items.isEmpty()) View.GONE else View.VISIBLE
            val run = items.filter { it.status == Downloads.RUNNING || it.status == Downloads.QUEUED }
            val stopped = items.count { it.status == Downloads.PAUSED }
            val live = run.isNotEmpty()
            val speed = run.sumOf { it.speed }
            // The curve keeps its last shape while it fades out.
            if (live) { if (graph.visibility != View.VISIBLE) graph.clear(); graph.push(speed) }
            Motion.fade(graph, live, View.INVISIBLE)
            if (live) { Motion.fade(storage, false, View.INVISIBLE); slot.visibility = View.VISIBLE }
            all.visibility = if (live || stopped > 0) View.VISIBLE else View.GONE
            paused = !live
            all.setImageResource(if (live) R.drawable.ic_dl_pause else R.drawable.ic_dl_play)
            all.contentDescription = if (live) "Pause all" else "Resume all"
            if (live) {
                storageKey = ""
                val left = run.filter { it.total > 0 }.sumOf { it.total - it.done }
                caption.text = if (run.size == 1) "Downloading 1 file" else "Downloading ${run.size} files"
                big.text = "${Stats.bytes(speed)}/s"
                sub.text = if (speed > 0 && left > 0) "${Stats.bytes(left)} to go · ${Stats.duration((left / speed).coerceAtLeast(1))} left" else "Starting…"
                return
            }
            val done = items.filter { it.status == Downloads.DONE }
            val key = "$stopped|" + done.joinToString { "${it.id}:${it.total}" }
            if (key == storageKey) return
            storageKey = key
            val free = try { StatFs(Environment.getExternalStorageDirectory().path).availableBytes } catch (e: Exception) { 0L }
            caption.text = (if (done.size == 1) "1 file on this phone" else "${done.size} files on this phone") + if (stopped > 0) " · $stopped paused" else ""
            big.text = Stats.bytes(done.sumOf { it.total })
            sub.text = if (free > 0) "${Stats.bytes(free)} free" else ""
            val parts = Kind.entries.map { k -> k.color to done.filter { kind(it) == k }.sumOf { it.total } }.filter { it.second > 0 }
            storage.set(parts)
            Motion.fade(storage, parts.isNotEmpty(), View.INVISIBLE)
            slot.visibility = if (parts.isEmpty()) View.GONE else View.VISIBLE
        }
    }

    // ------------------------------------------------------------ rows

    /** Coloured tile with the file extension; pictures and videos get their thumbnail. */
    private inner class FileTile {
        private val label = ui.text("", 11.5f, 0xFFFFFFFF.toInt(), bold = true).apply { gravity = Gravity.CENTER; setSingleLine() }
        private val icon = ui.icon(R.drawable.ic_dl_file, 46, 12, 0xFFFFFFFF.toInt())
        private val pic = ImageView(this@DownloadsActivity).apply { scaleType = ImageView.ScaleType.CENTER_CROP }
        private val play = ui.icon(R.drawable.ic_dl_play, 22, 3, 0xFFFFFFFF.toInt()).apply { background = ui.round(0x99000000.toInt(), 7) }
        private var id = 0L
        val root = FrameLayout(this@DownloadsActivity).apply {
            clipToOutline = true
            addView(label, FrameLayout.LayoutParams(-1, -1))
            addView(icon, FrameLayout.LayoutParams(-1, -1))
            addView(pic, FrameLayout.LayoutParams(-1, -1))
            addView(play, FrameLayout.LayoutParams(ui.dp(22), ui.dp(22), Gravity.CENTER))
            layoutParams = LinearLayout.LayoutParams(ui.dp(46), ui.dp(46)).apply { marginEnd = ui.dp(14) }
        }

        fun bind(d: Downloads.Item) {
            val k = kind(d)
            if (id == d.id && pic.drawable != null && d.status == Downloads.DONE) return
            id = d.id
            root.background = android.graphics.drawable.GradientDrawable(android.graphics.drawable.GradientDrawable.Orientation.TL_BR,
                intArrayOf(Glass.mix(k.color, 0xFFFFFFFF.toInt(), .18f), k.color)).apply { cornerRadius = ui.dp(10).toFloat() }
            val e = ext(d.name)
            label.text = e.uppercase()
            label.visibility = if (e.isEmpty()) View.GONE else View.VISIBLE
            icon.visibility = if (e.isEmpty()) View.VISIBLE else View.GONE
            pic.setImageDrawable(null)
            play.visibility = View.GONE
            if (d.status != Downloads.DONE || (k != Kind.IMAGE && k != Kind.VIDEO)) return
            val hit = thumbs.get(d.id)
            if (hit != null) { show(hit, k); return }
            if (Build.VERSION.SDK_INT < 29 || d.id in noThumb) return
            val want = d.id
            try {
                loader.execute {
                    val b = try { thumb(d, k, Size(ui.dp(92), ui.dp(92))) } catch (x: Throwable) { null }
                    main.post {
                        if (b == null) { noThumb.add(want); return@post }
                        thumbs.put(want, b)
                        if (id == want) { show(b, k); if (Motion.on) { pic.alpha = 0f; pic.animate().alpha(1f).setDuration(200).start() } }
                    }
                }
            } catch (x: java.util.concurrent.RejectedExecutionException) { /* closing */ }
        }

        private fun thumb(d: Downloads.Item, k: Kind, size: Size): Bitmap? = when {
            Build.VERSION.SDK_INT < 29 -> null
            d.path.isEmpty() -> Downloads.uriFor(this@DownloadsActivity, d)?.let { contentResolver.loadThumbnail(it, size, null) }
            k == Kind.VIDEO -> android.media.ThumbnailUtils.createVideoThumbnail(java.io.File(d.path), size, null)
            else -> android.media.ThumbnailUtils.createImageThumbnail(java.io.File(d.path), size, null)
        }

        private fun show(b: Bitmap, k: Kind) { pic.alpha = 1f; pic.setImageBitmap(b); play.visibility = if (k == Kind.VIDEO) View.VISIBLE else View.GONE }
    }

    private fun wrap(card: View, bottom: Int) = FrameLayout(this).apply {
        addView(card, FrameLayout.LayoutParams(-1, -2).apply { setMargins(ui.dp(16), 0, ui.dp(16), ui.dp(bottom)) })
    }

    private fun nameView() = ui.text("", 15f, ui.pal.fg, bold = true).apply { setSingleLine(); ellipsize = TextUtils.TruncateAt.MIDDLE }
    private fun subView() = ui.text("", 12.5f, ui.pal.dim).apply { setSingleLine(); ellipsize = TextUtils.TruncateAt.END }
    private fun warnView() = ui.text("Not secure (http)", 11.5f, if (ui.pal.light) 0xFFB45309.toInt() else 0xFFFFA726.toInt(), bold = true)

    /** Running, waiting, paused or failed download. */
    private inner class ActiveRow {
        var id = 0L
        private var d: Downloads.Item? = null
        private val tile = FileTile()
        private val name = nameView()
        private val sub = subView()
        private val warn = warnView()
        private val pct = ui.text("", 17f, ui.pal.accentText, bold = true)
        private val bar = Bar(this@DownloadsActivity, ui.pal)
        private val quick = ui.icon(R.drawable.ic_dl_pause, 40, 10, ui.pal.accentText) { quick() }.apply { background = ui.ripple(ui.round(ui.tint(ui.pal.accent, 0x24), 10), 10) }
        private val cancel = ui.icon(R.drawable.ic_more, 40, 10, ui.pal.dim, "More") { d?.let { actions(it) } }
        private val card = LinearLayout(this@DownloadsActivity).apply {
            orientation = LinearLayout.VERTICAL
            setPadding(ui.dp(14), ui.dp(12), ui.dp(8), ui.dp(14))
            background = ui.ripple(ui.cardBg(), 10)
            addView(ui.row(tile.root).apply {
                addView(LinearLayout(this@DownloadsActivity).apply { orientation = LinearLayout.VERTICAL; addView(name); addView(warn) }, LinearLayout.LayoutParams(0, -2, 1f))
                addView(quick, LinearLayout.LayoutParams(ui.dp(40), ui.dp(40)).apply { marginStart = ui.dp(8) })
                addView(cancel)
            })
            addView(ui.row().apply {
                setPadding(0, ui.dp(10), ui.dp(6), 0)
                addView(bar, LinearLayout.LayoutParams(0, ui.dp(8), 1f))
                addView(pct.apply { gravity = Gravity.END; minWidth = ui.dp(56) })
            })
            addView(sub.apply { setPadding(0, ui.dp(6), ui.dp(6), 0) })
            setOnClickListener { d?.let { actions(it) } }
            setOnLongClickListener { d?.let { actions(it) }; true }
        }
        val root = wrap(card, 8).apply { tag = this@ActiveRow; setPadding(0, ui.dp(4), 0, 0) }

        private fun quick() {
            val it = d ?: return
            val act = this@DownloadsActivity
            if (it.status == Downloads.RUNNING || it.status == Downloads.QUEUED) Downloads.pause(act, it.id) else Downloads.resume(act, it.id)
            soon()
        }

        fun bind(n: Downloads.Item) {
            val fresh = n.id != id
            id = n.id; d = n
            if (fresh || name.text.toString() != n.name) tile.bind(n)
            fun TextView.put(s: String) { if (text.toString() != s) text = s }
            name.put(n.name)
            sub.put(statusLine(n))
            val failed = n.status == Downloads.FAILED
            sub.setTextColor(if (failed) Screen.WARN else ui.pal.dim)
            warn.visibility = if (n.insecure) View.VISIBLE else View.GONE
            pct.put(if (n.total > 0) "${n.done * 100 / n.total} %" else "")
            pct.setTextColor(when { failed -> Screen.WARN; n.status == Downloads.RUNNING -> ui.pal.accentText; else -> ui.pal.dim })
            val (res, desc) = when (n.status) {
                Downloads.PAUSED -> R.drawable.ic_dl_play to "Resume"
                Downloads.FAILED -> R.drawable.ic_reload to "Retry"
                else -> R.drawable.ic_dl_pause to "Pause"
            }
            if (quick.contentDescription != desc) { quick.contentDescription = desc; quick.setImageResource(res) }
            bar.set(n, fresh)
        }
    }

    /** Finished file; the rows of one day share a card. */
    private inner class DoneRow {
        private var d: Downloads.Item? = null
        private val tile = FileTile()
        private val name = nameView()
        private val sub = subView()
        private val warn = warnView()
        private val line = View(this@DownloadsActivity).apply { setBackgroundColor(Glass.alpha(ui.pal.fg, 0x12)) }
        private val row = ui.row(tile.root).apply {
            setPadding(ui.dp(14), ui.dp(10), ui.dp(6), ui.dp(10))
            addView(LinearLayout(this@DownloadsActivity).apply { orientation = LinearLayout.VERTICAL; addView(name); addView(warn); addView(sub) }, LinearLayout.LayoutParams(0, -2, 1f))
            addView(ui.icon(R.drawable.ic_more, 42, 10, ui.pal.dim, "More") { d?.let { actions(it) } })
            background = ui.ripple(null, 0)
            setOnClickListener { d?.let { if (it.files > 1) torrentFiles(it) else Downloads.open(this@DownloadsActivity, it) } }
            setOnLongClickListener { d?.let { actions(it) }; true }
        }
        private val card = FrameLayout(this@DownloadsActivity).apply {
            clipToOutline = true
            addView(row, FrameLayout.LayoutParams(-1, -2))
            addView(line, FrameLayout.LayoutParams(-1, maxOf(1, ui.dp(1) / 2), Gravity.TOP).apply { marginStart = ui.dp(74); marginEnd = ui.dp(16) })
        }
        val root = wrap(card, 0).apply { tag = this@DoneRow }

        fun bind(l: Line) {
            val n = l.d ?: return
            d = n
            tile.bind(n)
            name.text = n.name
            sub.text = statusLine(n)
            warn.visibility = if (n.insecure) View.VISIBLE else View.GONE
            line.visibility = if (l.first) View.GONE else View.VISIBLE
            card.background = ui.cardBg(l.first, l.last)
        }
    }

    private fun statusLine(d: Downloads.Item): String {
        val size = if (d.total > 0) "${Stats.bytes(d.done)} of ${Stats.bytes(d.total)}" else Stats.bytes(d.done)
        return when (d.status) {
            Downloads.RUNNING -> {
                val parts = arrayListOf(size, "${Stats.bytes(d.speed)}/s")
                if (d.note.isNotEmpty()) parts.add(d.note)
                if (d.eta >= 0) parts.add("${Stats.duration(d.eta.coerceAtLeast(1))} left")
                parts.joinToString(" · ")
            }
            Downloads.QUEUED -> "Waiting · $size"
            Downloads.PAUSED -> "Paused · $size"
            Downloads.FAILED -> "Failed: ${d.error} · $size"
            else -> listOf(Stats.bytes(d.total), if (d.hash.isNotEmpty()) d.note.ifEmpty { if (d.files > 1) "Torrent, ${d.files} files" else "Torrent" } else d.host.ifEmpty { "file" }, DateUtils.formatDateTime(this, at(d), DateUtils.FORMAT_SHOW_TIME)).joinToString(" · ")
        }
    }

    /** Forces the next refresh to redraw. */
    private fun soon() { signature = ""; main.postDelayed({ load() }, 150) }

    private fun actions(d: Downloads.Item) {
        val sh = Sheet(ui)
        sh.title(d.name, if (d.incognito) "From an incognito tab" else d.url.takeIf { !it.startsWith("data:") } ?: "From this page", if (d.status == Downloads.DONE) R.drawable.ic_dl_file else R.drawable.ic_download)
        if (d.insecure) sh.note("Downloaded over http. The file could have been changed on the way. Verify its SHA-256 if the site publishes one.", 0xFFFFA726.toInt())
        val many = d.files > 1
        fun act(icon: Int, title: String, sub: String? = null, f: () -> Unit) = sh.item(icon, title, sub) { sh.dismiss(); f(); soon() }
        when (d.status) {
            Downloads.DONE -> {
                if (many) act(R.drawable.ic_dl_file, "Show files") { torrentFiles(d) } else act(R.drawable.ic_dl_file, "Open") { Downloads.open(this, d) }
                if (d.sharing) act(R.drawable.ic_dl_pause, "Stop sharing") { Downloads.pause(this, d.id) }
                if (Downloads.playsHere(d)) act(R.drawable.ic_forward, "Open with another app", "That app may remember the file") { Downloads.openWith(this, d) }
                if (!many) act(R.drawable.ic_share, "Share") { Downloads.share(this, d) }
                if (d.hidden) act(R.drawable.ic_download, "Move to Downloads", "Other apps and the gallery can see it then") {
                    Downloads.makePublic(this, d.id) { ok -> if (!isDestroyed) { Notice.show(this, ui, if (ok) "Moved to your Downloads folder" else "Cannot move the file"); soon() } }
                }
                if (!many) act(R.drawable.ic_dl_verified, "Verify SHA-256", "Checksum of the saved file") { verify(d) }
            }
            Downloads.RUNNING, Downloads.QUEUED -> act(R.drawable.ic_dl_pause, "Pause") { Downloads.pause(this, d.id) }
            Downloads.PAUSED -> act(R.drawable.ic_dl_play, "Resume") { Downloads.resume(this, d.id) }
            Downloads.FAILED -> act(R.drawable.ic_reload, "Retry", "Continues where it stopped") { Downloads.resume(this, d.id) }
        }
        if (many && d.status != Downloads.DONE) act(R.drawable.ic_dl_file, "Show files") { torrentFiles(d) }
        if (d.url.isNotEmpty() && !d.url.startsWith("data:") && !d.url.startsWith("blob:")) act(R.drawable.ic_copy, if (d.hash.isNotEmpty()) "Copy magnet link" else "Copy link") {
            (getSystemService(Context.CLIPBOARD_SERVICE) as ClipboardManager).setPrimaryClip(ClipData.newPlainText("link", d.url))
        }
        if (d.status == Downloads.DONE) {
            if (!d.hidden) act(R.drawable.ic_close, "Remove from list", if (many) "The files stay in Downloads" else "The file stays in Downloads") { Downloads.remove(this, d.id, false) }
            act(R.drawable.ic_delete, if (many) "Delete files" else "Delete file") {
                ui.dialog().setTitle("Delete ${d.name}?").setMessage(if (many) "Its files are deleted from your device." else "The file is deleted from your device.")
                    .setPositiveButton("Delete") { _, _ -> Downloads.remove(this, d.id, true); soon() }
                    .setNegativeButton("Cancel", null).show()
            }
        } else {
            act(R.drawable.ic_delete, "Cancel download", "Deletes the unfinished file") { Downloads.cancel(this, d.id) }
        }
        sh.show()
    }

    /** Files of a torrent: a finished one opens with a tap. */
    private fun torrentFiles(d: Downloads.Item) {
        val sh = Sheet(ui)
        sh.title(d.name, "${d.files} files", R.drawable.ic_dl_file)
        val parts = Torrents.parts(null, d.hash).filter { it.wanted }
        parts.take(400).forEach { f ->
            val name = f.path.substringAfterLast('/')
            sh.item(R.drawable.ic_dl_file, name, if (f.done || d.status == Downloads.DONE) Stats.bytes(f.size) else "${Stats.bytes(f.have)} of ${Stats.bytes(f.size)}",
                onClick = if (!f.done && d.status != Downloads.DONE) null else ({ Downloads.open(this, d.copy(name = name, files = 1, file = f.i, status = Downloads.DONE)) }))
        }
        if (parts.size > 400) sh.note("and ${parts.size - 400} more files")
        sh.show()
    }

    private fun addTorrent() {
        val sh = Sheet(ui)
        sh.title("Add torrent", null, R.drawable.ic_add)
        val clip = (getSystemService(Context.CLIPBOARD_SERVICE) as ClipboardManager)
        val box = android.widget.EditText(this).apply {
            hint = "Magnet link"
            setSingleLine()
            textSize = 15f
            setTextColor(ui.pal.fg); setHintTextColor(ui.pal.dim)
            background = ui.round(ui.pal.pill, 10)
            setPadding(ui.dp(14), 0, ui.dp(14), 0)
            inputType = android.text.InputType.TYPE_CLASS_TEXT or android.text.InputType.TYPE_TEXT_VARIATION_URI
        }
        sh.body.addView(ui.row().apply {
            addView(box, LinearLayout.LayoutParams(0, ui.dp(46), 1f))
            addView(ui.text("Paste", 14f, ui.pal.accentText, bold = true).apply {
                gravity = Gravity.CENTER
                setPadding(ui.dp(14), 0, ui.dp(10), 0)
                background = ui.ripple(null, 10)
                setOnClickListener { box.setText(clip.primaryClip?.takeIf { it.itemCount > 0 }?.getItemAt(0)?.coerceToText(this@DownloadsActivity)?.toString()?.trim().orEmpty()) }
            }, LinearLayout.LayoutParams(-2, ui.dp(46)))
        })
        sh.toggle(R.drawable.ic_share, "Keep sharing after the download", "Until as much was sent as received. Uses battery and data", Torrents.share(this)) { Torrents.setShare(this, it) }
        sh.button("Open link", primary = true) {
            val s = box.text.toString()
            if (!Torrents.isMagnet(s)) { Notice.show(this, ui, "A magnet link starts with magnet:?"); return@button }
            sh.dismiss()
            Torrents.openLink(this, s, hidden)
        }
        sh.button("Choose a .torrent file") {
            sh.dismiss()
            try { @Suppress("DEPRECATION") startActivityForResult(Intent(Intent.ACTION_OPEN_DOCUMENT).addCategory(Intent.CATEGORY_OPENABLE).setType("*/*"), REQ_TORRENT) }
            catch (e: Exception) { Notice.show(this, ui, "No app to choose files") }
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

    /** Progress bar that glides to each new value; a moving stripe when the size is unknown. */
    private class Bar(ctx: Context, private val pal: Palette) : View(ctx) {
        private val paint = Paint(Paint.ANTI_ALIAS_FLAG)
        private val r = RectF()
        private var d: Downloads.Item? = null
        private var f = 0f
        private var anim: android.animation.ValueAnimator? = null

        fun set(n: Downloads.Item, fresh: Boolean) {
            d = n
            val to = if (n.total > 0) (n.done.toFloat() / n.total).coerceIn(0f, 1f) else 0f
            anim?.cancel()
            if (fresh || !Motion.on || to <= f) { f = to; invalidate(); return }
            anim = android.animation.ValueAnimator.ofFloat(f, to).apply {
                duration = 480; interpolator = android.view.animation.LinearInterpolator()
                addUpdateListener { f = it.animatedValue as Float; invalidate() }
                start()
            }
        }

        override fun onDraw(c: Canvas) {
            val n = d ?: return
            val h = height.toFloat()
            val w = width.toFloat()
            val rad = h / 2.6f
            paint.shader = null
            paint.color = Glass.alpha(pal.fg, 0x1A)
            r.set(0f, 0f, w, h)
            c.drawRoundRect(r, rad, rad, paint)
            val color = when (n.status) {
                Downloads.FAILED -> Screen.WARN
                Downloads.PAUSED, Downloads.QUEUED -> pal.dim
                else -> pal.accent
            }
            if (n.total > 0) r.set(0f, 0f, maxOf(h, w * f), h)
            else {
                val sw = w / 4f
                val x = ((System.currentTimeMillis() / 3) % (w + sw).toLong().coerceAtLeast(1)) - sw
                r.set(x, 0f, x + sw, h)
                if (n.status == Downloads.RUNNING && Motion.on) postInvalidateOnAnimation()
            }
            paint.color = 0xFF000000.toInt()
            paint.shader = LinearGradient(r.left, 0f, maxOf(r.right, r.left + 1f), 0f, Glass.mix(color, pal.card, .35f), color, Shader.TileMode.CLAMP)
            c.drawRoundRect(r, rad, rad, paint)
        }
    }

    /** Speed of the last 30 seconds as a filled curve. */
    private class SpeedGraph(ctx: Context, private val pal: Palette) : View(ctx) {
        private val v = ArrayDeque<Float>()
        private val line = Paint(Paint.ANTI_ALIAS_FLAG).apply { style = Paint.Style.STROKE; strokeWidth = 2.2f * resources.displayMetrics.density; strokeCap = Paint.Cap.ROUND; color = pal.accent }
        private val fill = Paint(Paint.ANTI_ALIAS_FLAG)
        private val path = Path()
        /** Smoothed top of the scale, so one peak does not make the curve jump. */
        private var top = 1f

        init { importantForAccessibility = IMPORTANT_FOR_ACCESSIBILITY_NO }

        fun push(speed: Long) {
            v.addLast(speed.toFloat())
            while (v.size > N) v.removeFirst()
            val max = maxOf(v.max(), 1f)
            top = if (max > top) max else top + (max - top) * .2f
            invalidate()
        }

        fun clear() { v.clear(); top = 1f }

        override fun onSizeChanged(w: Int, h: Int, ow: Int, oh: Int) {
            fill.shader = LinearGradient(0f, 0f, 0f, h.toFloat(), Glass.alpha(pal.accent, 0x66), Glass.alpha(pal.accent, 0x08), Shader.TileMode.CLAMP)
        }

        override fun onDraw(c: Canvas) {
            if (v.size < 2) return
            val w = width.toFloat(); val h = height.toFloat()
            val step = w / (N - 1)
            val x0 = w - step * (v.size - 1)
            fun y(i: Int) = h - (h * .86f) * (v[i] / top) - h * .03f
            path.rewind()
            path.moveTo(x0, y(0))
            for (i in 1 until v.size) {
                val x = x0 + step * i; val px = x - step
                path.cubicTo(px + step / 2, y(i - 1), x - step / 2, y(i), x, y(i))
            }
            c.drawPath(path, line)
            path.lineTo(w, h); path.lineTo(x0, h); path.close()
            c.drawPath(path, fill)
        }

        private companion object { const val N = 60 }
    }

    /** Share of each file type, in the colours of the filter. */
    private class StorageBar(ctx: Context, private val ui: Ui) : View(ctx) {
        private var parts: List<Pair<Int, Long>> = emptyList()
        private val p = Paint(Paint.ANTI_ALIAS_FLAG)
        private val r = RectF()
        private var grow = 1f

        fun set(v: List<Pair<Int, Long>>) {
            val first = parts.isEmpty()
            parts = v
            if (first && Motion.on) android.animation.ValueAnimator.ofFloat(0f, 1f).apply {
                duration = 600; interpolator = Motion.decelerate
                addUpdateListener { grow = it.animatedValue as Float; invalidate() }
                start()
            } else invalidate()
        }

        override fun onDraw(c: Canvas) {
            if (parts.isEmpty()) return
            val h = height.toFloat()
            val gap = ui.dp(3).toFloat()
            val min = ui.dp(8).toFloat()
            val room = width - gap * (parts.size - 1) - min * parts.size
            val sum = parts.sumOf { it.second }.toFloat()
            var x = 0f
            for ((color, n) in parts) {
                val w = (min + room * (n / sum)) * grow
                p.color = color
                r.set(x, 0f, x + w, h)
                c.drawRoundRect(r, h * .4f, h * .4f, p)
                x += w + gap
            }
        }
    }

    companion object {
        const val EXTRA_PRIVATE = "private"
        private const val REQ_TORRENT = 9303
    }
}
