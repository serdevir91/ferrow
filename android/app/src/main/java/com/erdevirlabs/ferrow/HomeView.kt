package com.erdevirlabs.ferrow

import android.annotation.SuppressLint
import android.content.Context
import android.content.res.ColorStateList
import android.graphics.Bitmap
import android.graphics.BitmapFactory
import android.graphics.Canvas
import android.graphics.Color
import android.graphics.LinearGradient
import android.graphics.Paint
import android.graphics.RadialGradient
import android.graphics.Rect
import android.graphics.RectF
import android.graphics.Shader
import android.net.Uri
import android.os.Handler
import android.os.Looper
import android.text.TextUtils
import android.text.format.DateFormat
import android.util.Base64
import android.view.Gravity
import android.view.MotionEvent
import android.view.View
import android.view.ViewGroup
import android.view.inputmethod.EditorInfo
import android.widget.EditText
import android.widget.FrameLayout
import android.widget.ImageView
import android.widget.LinearLayout
import android.widget.ScrollView
import android.widget.SeekBar
import android.widget.TextView
import org.json.JSONArray
import org.json.JSONObject
import java.text.SimpleDateFormat
import java.util.Calendar
import java.util.Date
import java.util.Locale
import kotlin.math.abs
import kotlin.math.max
import kotlin.math.min

/** What the new tab page needs from the browser window. */
interface HomeHost {
    /** Closed tabs of this session, newest first. */
    val closedTabs: List<ClosedTab>
    fun openUrl(url: String, inNewTab: Boolean)
    fun runAction(a: Action)
    /** Puts the cursor into the address field. */
    fun homeSearch()
    fun homeReopen(t: ClosedTab)
    /** Opens the system picture picker; the answer goes to [HomeView.pictureChosen]. */
    fun homePickPicture()
}

/** Colours of the built-in backgrounds (same table as `home.html`) and of the shortcut letters. */
object HomeArt {
    /** Light then dark: two corners of the base and two glows. */
    internal val TABLE = mapOf(
        "aurora" to arrayOf("#e9f7f4 #e6eefb #a9ecd6 #b9ccff", "#0a1a20 #0d1226 #0f5b55 #2b2f7d"),
        "dusk" to arrayOf("#fdeee6 #f1e9fb #ffc9ad #d3bdf7", "#1d1220 #120f22 #7a2f45 #3a2a78"),
        "ocean" to arrayOf("#e6f3fb #e3eefa #9fd8f7 #a8c4f5", "#07151f #0a1024 #0c5a80 #1f3a8a"),
        "meadow" to arrayOf("#f0f7e6 #e6f5ee #cbe89e #a4e0c4", "#101a10 #0b1a18 #33631f #0f5a49"),
        "ember" to arrayOf("#fff0e2 #fde8e4 #ffd08a #ffb3a1", "#1d120c #1a0d10 #7a3d10 #7a1f2b"),
        "lilac" to arrayOf("#f4eefc #ecebfb #dcc4fb #bfc8fb", "#161022 #0f1024 #54308a #2c3a8a"),
        "graphite" to arrayOf("#eef0f3 #e4e7ec #ffffff #cfd5de", "#14161a #0c0e11 #2b3038 #1c222b"),
    )
    private val HUES = intArrayOf(0xFF2563EB.toInt(), 0xFFC2410C.toInt(), 0xFF15803D.toInt(), 0xFF7C3AED.toInt(), 0xFFBE123C.toInt(),
        0xFF0F766E.toInt(), 0xFFA21CAF.toInt(), 0xFF4D5B6B.toInt(), 0xFFB45309.toInt(), 0xFF0369A1.toInt())

    fun gradient(id: String, pal: Palette): IntArray {
        val row = TABLE[id]
        if (row != null) return row[if (pal.light) 0 else 1].split(' ').map { Color.parseColor(it) }.toIntArray()
        val a = pal.accent
        val base = if (pal.light) 0xFFFFFFFF.toInt() else 0xFF0E1013.toInt()
        return if (pal.light) intArrayOf(Glass.mix(base, a, .12f), 0xFFF3F5F8.toInt(), Glass.mix(base, a, .42f), Glass.mix(base, a, .26f))
        else intArrayOf(Glass.mix(base, a, .09f), 0xFF0C0E12.toInt(), Glass.mix(base, a, .38f), Glass.mix(base, a, .22f))
    }

    fun hue(url: String): Int {
        var h = 7u
        HomeModel.host(url).forEach { h = h * 31u + it.code.toUInt() }
        return HUES[(h % HUES.size.toUInt()).toInt()]
    }

    fun letter(name: String, url: String): String {
        val s = name.trim().ifEmpty { HomeModel.host(url) }.ifEmpty { "?" }
        return s.substring(0, s.offsetByCodePoints(0, 1)).uppercase()
    }

    /** Draws a gradient background into [r]: a linear base and two soft glows. */
    fun paint(c: Canvas, r: RectF, colors: IntArray, p: Paint, corner: Float = 0f) {
        fun fill() = if (corner > 0) c.drawRoundRect(r, corner, corner, p) else c.drawRect(r, p)
        p.alpha = 255
        p.shader = LinearGradient(r.left, r.top, r.left + r.width() * .35f, r.bottom, colors[0], colors[1], Shader.TileMode.CLAMP); fill()
        val s = max(r.width(), r.height())
        p.shader = RadialGradient(r.left + r.width() * .1f, r.top + r.height() * .04f, s * .62f, colors[2], Glass.alpha(colors[2], 0), Shader.TileMode.CLAMP); fill()
        p.shader = RadialGradient(r.left + r.width() * .95f, r.top + r.height() * .92f, s * .58f, colors[3], Glass.alpha(colors[3], 0), Shader.TileMode.CLAMP); fill()
        p.shader = null
    }
}

/** Background of the new tab page: theme colour, gradient, or the user's picture under its scrim. */
@SuppressLint("ViewConstructor")
private class HomeBackdrop(private val ui: Ui) : View(ui.ctx) {
    private val pal = ui.pal
    private val p = Paint(Paint.ANTI_ALIAS_FLAG or Paint.FILTER_BITMAP_FLAG or Paint.DITHER_FLAG)
    private var bg = JSONObject()
    private var preview: Bitmap? = null
    private var previewOf = ""
    private var pic: Bitmap? = null
    private var picOf = ""
    private var fade = 1f
    private var wanted = ""
    /** Tone of the picture now shown, null = theme colours apply. */
    var tone: HomeModel.Tone? = null
        private set
    private val base = if (pal.light) pal.bar else pal.bg
    /** Height without the keyboard: the background must not jump when it opens. */
    private var full = 0

    fun set(b: JSONObject) {
        bg = JSONObject(b.toString())
        val img = bg.optJSONObject("image").takeIf { bg.optString("kind") == "image" }
        tone = img?.let { HomeModel.tone(it.getInt("lo"), it.getInt("hi"), bg.getInt("dim")) }
        if (img == null) { pic = null; picOf = ""; wanted = "" }
        else {
            val s = img.getString("preview")
            if (s != previewOf) {
                previewOf = s
                preview = try { Base64.decode(s.substringAfter(','), Base64.DEFAULT).let { BitmapFactory.decodeByteArray(it, 0, it.size) } } catch (e: Exception) { null }
            }
            load()
        }
        invalidate()
    }

    override fun onSizeChanged(w: Int, h: Int, ow: Int, oh: Int) {
        full = if (w == ow) max(full, h) else h
        if (tone != null) load()
    }

    /** Decodes the picture for this size and blur off the main thread; the tiny preview shows until then. */
    private fun load() {
        val img = bg.optJSONObject("image") ?: return
        if (width == 0 || height == 0) return
        val rev = img.getLong("rev").toString()
        val blur = ui.dp(bg.getInt("blur")).toFloat()
        val key = "$rev/$blur/$width/$full"
        if (key == wanted) return
        wanted = key
        val w = width; val h = full
        HomeStore.io.execute {
            if (key != wanted) return@execute // the slider moved on
            val b = HomeStore.loadPicture(ui.ctx, w, h, blur) ?: return@execute
            post {
                if (key != wanted) return@post
                val first = !picOf.startsWith("$rev/")
                pic = b; picOf = key
                if (first && Motion.on) {
                    fade = 0f
                    android.animation.ValueAnimator.ofFloat(0f, 1f).apply {
                        duration = 220; interpolator = Motion.standard
                        addUpdateListener { fade = it.animatedValue as Float; invalidate() }
                        start()
                    }
                } else { fade = 1f; invalidate() }
            }
        }
    }

    private fun cover(c: Canvas, b: Bitmap, alpha: Float) {
        val s = max(width.toFloat() / b.width, full.toFloat() / b.height)
        val w = b.width * s; val h = b.height * s
        p.alpha = (255 * alpha).toInt()
        c.drawBitmap(b, null, RectF((width - w) / 2, (full - h) / 2, (width + w) / 2, (full + h) / 2), p)
        p.alpha = 255
    }

    override fun onDraw(c: Canvas) {
        val r = RectF(0f, 0f, width.toFloat(), full.toFloat())
        val t = tone
        when {
            t != null -> {
                c.drawColor(Color.parseColor(bg.getJSONObject("image").getString("color")))
                if (pic == null || fade < 1f) preview?.let { cover(c, it, 1f) }
                pic?.let { cover(c, it, fade) }
                // The user's dimming is black, the automatic part follows the text colour.
                c.drawColor(Color.argb((255 * bg.getInt("dim") / 100f).toInt(), 0, 0, 0))
                if (t.light) c.drawColor(Color.argb((255 * t.scrim).toInt(), 0, 0, 0)) else c.drawColor(Color.argb((255 * t.scrim).toInt(), 255, 255, 255))
            }
            bg.optString("kind") == "gradient" -> HomeArt.paint(c, r, HomeArt.gradient(bg.getString("gradient"), pal), p)
            else -> {
                c.drawColor(base)
                if (pal.bg != 0xFF000000.toInt()) { // a breath of the accent; AMOLED stays black
                    p.shader = RadialGradient(width * .05f, 0f, max(width, full) * .6f, Glass.alpha(pal.accent, if (pal.light) 0x1C else 0x18), Glass.alpha(pal.accent, 0), Shader.TileMode.CLAMP)
                    c.drawRect(r, p); p.shader = null
                }
            }
        }
    }
}

/**
 * Children in rows: either a grid of [cols] equal columns (children span some of them and share their
 * row's height) or, with [tile] px, tiles of one size (at least
 * that wide). [order] is the order on screen, so a child can move
 * without leaving the view tree (its touch goes on). Moved children glide to their new place.
 */
@SuppressLint("ViewConstructor")
class HomeCells(ctx: Context, private val gap: Int, private val tile: Int = 0, private val cols: (Int) -> Int) : ViewGroup(ctx) {
    class Span(val span: Int) : LayoutParams(MATCH_PARENT, WRAP_CONTENT)

    val order = ArrayList<View>()
    var center = false
    var dragged: View? = null
    /** Runs after each layout (the dragged view stays under the finger). */
    var afterLayout: (() -> Unit)? = null
    private val slots = HashMap<View, Rect>()

    override fun onViewAdded(v: View) { super.onViewAdded(v); order.add(v) }
    override fun onViewRemoved(v: View) { super.onViewRemoved(v); order.remove(v); slots.remove(v) }
    override fun shouldDelayChildPressedState() = false

    fun slot(v: View): Rect? = slots[v]

    override fun onMeasure(ws: Int, hs: Int) {
        val w = MeasureSpec.getSize(ws)
        val n = if (tile > 0) max(1, min((w + gap) / (tile + gap), 10)) else cols(w)
        val cw = ((w - gap * (n - 1)) / n).let { if (tile > 0) min(it, tile * 5 / 4) else it }
        val old = HashMap(slots)
        slots.clear()
        var y = 0; var i = 0
        while (i < order.size) {
            val row = ArrayList<Pair<View, Int>>(); var used = 0
            while (i < order.size) {
                val s = min((order[i].layoutParams as? Span)?.span ?: 1, n)
                if (used + s > n && row.isNotEmpty()) break
                row.add(order[i] to s); used += s; i++
            }
            var h = 0
            row.forEach { (v, s) -> v.measure(MeasureSpec.makeMeasureSpec(cw * s + gap * (s - 1), MeasureSpec.EXACTLY), 0); h = max(h, v.measuredHeight) }
            var x = if (tile > 0 && center) (w - (cw * used + gap * (used - 1))) / 2 else 0
            row.forEach { (v, s) ->
                if (tile == 0 && v.measuredHeight < h) v.measure(MeasureSpec.makeMeasureSpec(v.measuredWidth, MeasureSpec.EXACTLY), MeasureSpec.makeMeasureSpec(h, MeasureSpec.EXACTLY))
                slots[v] = Rect(x, y, x + v.measuredWidth, y + v.measuredHeight)
                x += cw * s + gap * s
            }
            y += h + gap
        }
        from = old
        setMeasuredDimension(w, max(0, y - gap))
    }

    private var from: Map<View, Rect> = emptyMap()

    override fun onLayout(changed: Boolean, l: Int, t: Int, r: Int, b: Int) {
        for (v in order) {
            val s = slots[v] ?: continue
            val ox = v.left + v.translationX; val oy = v.top + v.translationY
            val known = from.containsKey(v) && v.width > 0
            v.layout(s.left, s.top, s.right, s.bottom)
            if (v === dragged || !known || !Motion.on || !isShown) continue
            if (abs(ox - s.left) < 1 && abs(oy - s.top) < 1) continue
            v.translationX = ox - s.left; v.translationY = oy - s.top
            v.animate().translationX(0f).translationY(0f).setDuration(300).setInterpolator(Motion.enter).start()
        }
        afterLayout?.invoke()
    }
}

/** Drag to reorder inside [cells]; [done] runs when a drag ended in a new order. */
private class Sorter(private val cells: HomeCells, private val scroll: ScrollView, private val movable: (View) -> Boolean, private val done: () -> Unit) {
    private var v: View? = null
    private var gx = 0f; private var gy = 0f
    private var rx = 0f; private var ry = 0f
    private var before: List<View> = emptyList()
    private val at = IntArray(2)
    val active get() = v != null

    fun start(view: View, rawX: Float, rawY: Float) {
        if (v != null) return
        cells.getLocationOnScreen(at)
        v = view; rx = rawX; ry = rawY; before = cells.order.toList()
        view.animate().cancel(); view.translationX = 0f; view.translationY = 0f
        gx = rawX - at[0] - view.left; gy = rawY - at[1] - view.top
        cells.dragged = view
        cells.afterLayout = { place() }
        view.animate().translationZ(view.resources.displayMetrics.density * 14).scaleX(1.02f).scaleY(1.02f).setDuration(140).start()
        view.performHapticFeedback(android.view.HapticFeedbackConstants.LONG_PRESS)
    }

    private fun place() {
        val x = v ?: return
        cells.getLocationOnScreen(at)
        x.translationX = rx - at[0] - gx - x.left
        x.translationY = ry - at[1] - gy - x.top
    }

    fun move(rawX: Float, rawY: Float) {
        val x = v ?: return
        rx = rawX; ry = rawY
        place()
        val px = rx - at[0]; val py = ry - at[1]
        val me = cells.slot(x) ?: return
        val from = cells.order.indexOf(x)
        val to = cells.order.indexOfFirst { o ->
            val s = cells.slot(o)
            if (o === x || s == null || !movable(o) || px < s.left || px > s.right || py < s.top || py > s.bottom) return@indexOfFirst false
            // Only past the middle, else two items of different size would swap back and forth.
            val f = if (abs(s.top - me.top) < 4) (px - s.left) / s.width() else (py - s.top) / s.height()
            if (cells.order.indexOf(o) > from) f > .5f else f < .5f
        }
        if (to >= 0) { cells.order.remove(x); cells.order.add(to, x); cells.requestLayout() }
        if (edge() != 0) { scroll.removeCallbacks(auto); scroll.postOnAnimation(auto) }
    }

    /** Scroll step while the finger is near the top or bottom of the visible part. */
    private fun edge(): Int {
        val s = IntArray(2); scroll.getLocationOnScreen(s)
        val d = scroll.resources.displayMetrics.density
        val bottom = s[1] + scroll.height - scroll.paddingBottom
        return when { ry < s[1] + 48 * d -> (-7 * d).toInt(); ry > bottom - 48 * d -> (7 * d).toInt(); else -> 0 }
    }

    private val auto = Runnable { if (v != null) { val e = edge(); if (e != 0 && scroll.canScrollVertically(e)) { scroll.scrollBy(0, e); move(rx, ry) } } }

    fun end() {
        val x = v ?: return
        v = null; cells.dragged = null; cells.afterLayout = null
        x.animate().translationX(0f).translationY(0f).translationZ(0f).scaleX(1f).scaleY(1f).setDuration(if (Motion.on) 240 else 0).setInterpolator(Motion.enter).start()
        if (cells.order != before) done()
    }

    /** Dragging starts as soon as the finger is on [grip]. */
    @SuppressLint("ClickableViewAccessibility")
    fun grip(grip: View, item: View) = grip.setOnTouchListener { g, e ->
        when (e.actionMasked) {
            MotionEvent.ACTION_DOWN -> { g.parent.requestDisallowInterceptTouchEvent(true); start(item, e.rawX, e.rawY) }
            MotionEvent.ACTION_MOVE -> move(e.rawX, e.rawY)
            MotionEvent.ACTION_UP, MotionEvent.ACTION_CANCEL -> end()
        }
        true
    }

    /** Dragging starts with a long press on the item itself; a tap still clicks. */
    @SuppressLint("ClickableViewAccessibility")
    fun hold(item: View) {
        var x = 0f; var y = 0f
        item.setOnTouchListener { _, e ->
            x = e.rawX; y = e.rawY
            if (!active) return@setOnTouchListener false
            when (e.actionMasked) {
                MotionEvent.ACTION_MOVE -> move(x, y)
                MotionEvent.ACTION_UP, MotionEvent.ACTION_CANCEL -> { item.isPressed = false; end() }
            }
            true
        }
        item.setOnLongClickListener { item.parent.requestDisallowInterceptTouchEvent(true); start(item, x, y); true }
    }
}

/**
 * The new tab page of normal tabs (never incognito): the user's background and widgets, and the panel that
 * changes them while the page shows the result. Layout and rules are [HomeModel]'s, files [HomeStore]'s. One
 * view per window; [MainActivity] puts it over the page area while the tab is at its home address.
 */
@SuppressLint("ViewConstructor", "SetTextI18n")
class HomeView(private val ui: Ui, private val host: HomeHost) : FrameLayout(ui.ctx) {
    private val ctx = ui.ctx
    private val pal = ui.pal
    private val main = Handler(Looper.getMainLooper())
    private var l = HomeStore.layout(ctx)
    private val back = HomeBackdrop(ui)
    private val wide get() = width >= ui.dp(600)

    private val brand = ui.text("", 34f, pal.fg, bold = true)
    private val cells = HomeCells(ctx, ui.dp(12)) { if (it >= ui.dp(600)) 4 else 2 }
    private val column = LinearLayout(ctx).apply {
        orientation = LinearLayout.VERTICAL
        clipChildren = false // widgets glide in from outside the new size
        addView(brand, LinearLayout.LayoutParams(-2, -2).apply { bottomMargin = ui.dp(18) })
        addView(cells, LinearLayout.LayoutParams(-1, -2))
    }
    private val scroll = object : ScrollView(ctx) {
        override fun onLayout(c: Boolean, l: Int, t: Int, r: Int, b: Int) { super.onLayout(c, l, t, r, b); post { tuneLabel() } }
    }.apply { isFillViewport = true; clipToPadding = false; clipChildren = false; isVerticalScrollBarEnabled = false; overScrollMode = View.OVER_SCROLL_IF_CONTENT_SCROLLS }
    private val tuneText = ui.text("Customize", 14f, pal.fg, bold = true).apply { setPadding(ui.dp(8), 0, ui.dp(2), 0) }
    private val tune = ui.row(ui.icon(R.drawable.ic_home_tune, 20, 0), tuneText).apply {
        setPadding(ui.dp(12), 0, ui.dp(12), 0)
        contentDescription = "Customize this page"
        elevation = ui.dp(6).toFloat()
        setOnClickListener { edit(true) }
        Motion.press(this)
    }
    private val panel = FrameLayout(ctx).apply { visibility = GONE; elevation = ui.dp(14).toFloat(); isClickable = true }
    private val panelScroll = ScrollView(ctx).apply { isVerticalScrollBarEnabled = false }
    private val sorter = Sorter(cells, scroll, { true }) { takeOrder(cells) }

    var editing = false
        private set
    private var note = ""

    // What the widgets show; loaded off the main thread by [refresh].
    private var todos = HomeStore.todos(ctx)
    private var notes: List<Notes.Note> = emptyList()
    private var bookmarks: List<Store.Entry> = emptyList()
    private var top: List<JSONObject> = emptyList()
    private var loads: List<Downloads.Item> = emptyList()
    private var weather: JSONObject? = null
    private var weatherError = false
    private var weatherAsked = 0L

    init {
        scroll.addView(column, FrameLayout.LayoutParams(-1, -2, Gravity.CENTER_HORIZONTAL))
        addView(back, LayoutParams(-1, -1))
        addView(scroll, LayoutParams(-1, -1))
        addView(tune, LayoutParams(-2, ui.dp(42), Gravity.BOTTOM or Gravity.END).apply { setMargins(ui.dp(14), ui.dp(14), ui.dp(14), ui.dp(14)) })
        addView(panel)
        brand.setText(android.text.SpannableString("ferrow").apply { setSpan(android.text.style.ForegroundColorSpan(pal.accent), 4, 5, 0) }, TextView.BufferType.SPANNABLE)
        brand.letterSpacing = -.02f
        back.set(l.getJSONObject("bg"))
    }

    // ------------------------------------------------------------ life

    /** Fading out over the web page; touches already go to that page. */
    var leaving = false
        private set

    /** Fades in over the web page, from where a running fade left it. */
    fun appear(animated: Boolean = true) {
        leaving = false
        if (!animated) { animate().cancel(); alpha = 1f; visibility = VISIBLE } else Motion.fade(this, true)
    }

    /** Fades out, then GONE. */
    fun leave() {
        if (visibility != VISIBLE || leaving) return
        animate().cancel()
        val end = Runnable { leaving = false; visibility = GONE; alpha = 1f }
        if (!Motion.on || !isAttachedToWindow) { end.run(); return }
        leaving = true
        animate().alpha(0f).setDuration(Motion.FAST).setInterpolator(Motion.standard).withEndAction(end).start()
    }

    override fun dispatchTouchEvent(e: MotionEvent) = !(leaving && e.actionMasked == MotionEvent.ACTION_DOWN) && super.dispatchTouchEvent(e)

    private var full = 0

    override fun onSizeChanged(w: Int, h: Int, ow: Int, oh: Int) {
        super.onSizeChanged(w, h, ow, oh)
        full = if (w == ow) max(full, h) else h
        if (w == ow && h != full) return // the keyboard
        post { frame(); render(); if (editing) { placePanel(); fillPanel() } }
    }

    override fun onVisibilityChanged(v: View, visibility: Int) {
        super.onVisibilityChanged(v, visibility)
        if (isShown) wake() else sleep()
    }

    override fun onDetachedFromWindow() { super.onDetachedFromWindow(); sleep() }
    override fun onWindowVisibilityChanged(visibility: Int) { super.onWindowVisibilityChanged(visibility); if (visibility == VISIBLE && isShown) wake() else sleep() }
    /** A sheet or dialog closed: notes, bookmarks or downloads may have changed. */
    override fun onWindowFocusChanged(f: Boolean) { super.onWindowFocusChanged(f); if (f && isShown) refresh() }

    private val tick = object : Runnable {
        override fun run() {
            if (!isShown) return
            refresh()
            val busy = widget("downloads") != null && loads.any { it.status == Downloads.RUNNING }
            main.postDelayed(this, if (busy) 1000 else min(15_000, 60_050 - System.currentTimeMillis() % 60_000))
        }
    }

    private fun wake() { main.removeCallbacks(tick); main.post(tick) }
    private fun sleep() { main.removeCallbacks(tick); flush() }

    // ------------------------------------------------------------ data

    private fun widget(t: String) = HomeModel.find(l, t)

    /** Loads what the widgets on the page show; widgets that are not there cost nothing. */
    fun refresh() {
        val nt = widget("notes") != null; val bm = widget("bookmarks") != null; val tp = widget("shortcuts")?.optBoolean("top") == true
        val dl = widget("downloads") != null; val wx = widget("weather") != null && weather == null
        render()
        fetchWeather()
        if (!nt && !bm && !tp && !dl && !wx) return
        Store.io.execute {
            val n = if (nt) Notes.list(ctx).take(8) else emptyList()
            val b = try { if (bm) Store.get(ctx).bookmarks("").take(8) else emptyList() } catch (e: Exception) { emptyList() }
            val t = try { if (tp) HomeStore.topSites(ctx, 16) else emptyList() } catch (e: Exception) { emptyList() }
            // Only the default profile's process runs the download engine; downloads started in incognito stay out.
            val d = try { if (dl && Profile.isDefault) Downloads.recent(ctx, 50).filter { it.status <= Downloads.PAUSED && !it.incognito }.take(8) else emptyList() } catch (e: Exception) { emptyList() }
            val w = if (wx) HomeStore.weather(ctx) else null
            main.post {
                notes = n; bookmarks = b; top = t; loads = d
                if (w != null && weather == null) weather = w
                render()
            }
        }
    }

    /** Asks open-meteo.com for the forecast: only for a city the user chose, at most every 30 minutes. */
    private fun fetchWeather(force: Boolean = false) {
        val key = HomeModel.placeKey(l) ?: return
        if (!isShown) return
        val w = weather ?: HomeStore.weather(ctx)?.also { weather = it }
        if (w?.optString("key") == key && System.currentTimeMillis() / 1000 - w.optLong("at") < 30 * 60) return
        val now = android.os.SystemClock.elapsedRealtime()
        if (!force && weatherAsked != 0L && now - weatherAsked < 5 * 60_000) return
        weatherAsked = now
        HomeStore.io.execute {
            val r = try { HomeModel.parseForecast(HomeStore.get(HomeModel.forecastUrl(key))) } catch (e: Exception) { null }
            main.post {
                if (HomeModel.placeKey(l) != key) return@post
                weatherError = r == null
                if (r != null) weather = HomeStore.saveWeather(ctx, key, r)
                render()
            }
        }
    }

    // ------------------------------------------------------------ changes

    private val saveSoon = Runnable { l = HomeStore.save(ctx, l) }
    private var dirty = false

    private fun changed(panelToo: Boolean = true) {
        dirty = true
        main.removeCallbacks(saveSoon); main.postDelayed(saveSoon, 400)
        back.set(l.getJSONObject("bg"))
        if (panelToo) morph { frame(); render() } else { frame(); render() }
        if (panelToo && editing) fillPanel()
    }

    /**
     * The page changed in the store (a sync): show it. A save still waiting is dropped, because writing
     * the older page over the synced one would delete what came from the other devices; an open editor
     * shows the new page.
     */
    fun reload() {
        main.removeCallbacks(saveSoon)
        dirty = false
        l = HomeStore.layout(ctx)
        todos = HomeStore.todos(ctx)
        back.set(l.getJSONObject("bg"))
        frame(); refresh()
        if (editing) fillPanel()
    }

    /** Writes a change that waits for its moment; call before the view goes away. */
    fun flush() {
        if (!dirty) return
        dirty = false
        main.removeCallbacks(saveSoon)
        l = HomeStore.save(ctx, l)
    }

    private fun widgets() = HomeModel.objects(l.opt("widgets"))
    private fun setWidgets(list: List<JSONObject>) { l.put("widgets", JSONArray(list)) }
    private fun shortcuts() = HomeModel.objects(l.opt("shortcuts"))
    private fun setShortcuts(list: List<JSONObject>) { l.put("shortcuts", JSONArray(list)) }

    /** The widgets in the order of [c]'s views; widgets of a newer Ferrow stay at the end. */
    private fun takeOrder(c: HomeCells) {
        val known = c.order.mapNotNull { widget(it.tag as? String ?: "") }
        setWidgets(known + widgets().filter { w -> known.none { it === w } })
        changed(panelToo = c === cells)
    }

    private fun move(type: String, d: Int) {
        val list = widgets().toMutableList()
        val i = list.indexOfFirst { it.optString("type") == type }
        var j = i + d
        while (j in list.indices && list[j].optString("type") !in TYPES) j += d
        if (i < 0 || j !in list.indices) return
        list.add(j, list.removeAt(i))
        setWidgets(list); changed()
    }

    private fun remove(type: String) { setWidgets(widgets().filter { it.optString("type") != type }); changed() }

    private fun add(type: String) {
        val o = JSONObject().put("type", type).put("size", TYPES.getValue(type).third)
        if (type == "weather") o.put("unit", if (Locale.getDefault().country in setOf("US", "LR", "MM")) "f" else "c")
        setWidgets(widgets() + o)
        l = HomeModel.sanitize(l)
        changed()
        refresh()
        post { views[type]?.let { v -> scroll.smoothScrollTo(0, max(0, column.top + cells.top + v.top - ui.dp(24))) } }
    }

    // ------------------------------------------------------------ page

    /** Padding, width and place of the content for the window size, layout and edit panel. */
    private fun frame() {
        if (width == 0) return
        val side = ui.dp(16); val p = if (editing) panelSize() else 0
        val maxW = ui.dp(when (l.optString("width")) { "narrow" -> 560; "wide" -> 1200; else -> 860 })
        val free = width - 2 * side - if (editing && wide) p + ui.dp(12) else 0
        val left = l.optString("align") == "left"
        scroll.setPadding(side, if (editing) ui.dp(20) else max(ui.dp(24), (full * .08f).toInt()), side + if (editing && wide) p + ui.dp(12) else 0, if (editing && !wide) p + ui.dp(24) else ui.dp(76))
        column.layoutParams = FrameLayout.LayoutParams(min(free, maxW), -2, if (left) Gravity.START else Gravity.CENTER_HORIZONTAL)
        val named = l.optBoolean("brand") && !(editing && !wide)
        if (named != (brand.visibility == VISIBLE)) {
            if (named) { brand.visibility = VISIBLE; if (morphing) { brand.alpha = 0f; brand.animate().alpha(1f).setDuration(Motion.MID).setInterpolator(Motion.standard).start() } }
            else { if (morphing) picture(brand); brand.animate().cancel(); brand.alpha = 1f; brand.visibility = GONE }
        }
        (brand.layoutParams as LinearLayout.LayoutParams).gravity = if (left) Gravity.START else Gravity.CENTER_HORIZONTAL
        cells.visibility = if (l.optBoolean("show")) VISIBLE else GONE
        val t = back.tone
        tune.background = ui.ripple(Glass.surface(ui, pal.card, opacity = if (t == null) 0xFF else 0xE6), Ui.MAX_RADIUS)
    }

    /** The button keeps only its icon on a page that scrolls, so it does not cover a widget. */
    private fun tuneLabel() {
        val tall = scroll.canScrollVertically(1) || scroll.canScrollVertically(-1)
        val v = if (tall) GONE else VISIBLE
        if (tuneText.visibility != v) tuneText.visibility = v
    }

    // Text on the page itself (not on cards) follows the picture.
    private val fg: Int get() = back.tone?.let { if (it.light) 0xFFFFFFFF.toInt() else 0xFF0F1216.toInt() } ?: pal.fg
    private val dim: Int get() = back.tone?.let { if (it.light) 0xFFF1F3F6.toInt() else 0xFF1A1F26.toInt() }
        ?: if (l.getJSONObject("bg").getString("kind") == "gradient") Glass.mix(pal.dim, pal.fg, .45f) else pal.dim
    private val label: Int get() = back.tone?.let { if (it.light) 0x660D1116 else 0x80FFFFFF.toInt() } ?: 0

    private val views = HashMap<String, View>()
    private val sigs = HashMap<String, String>()

    /** Builds the widgets that changed since the last call and puts all in order. */
    fun render() {
        if (width == 0 || sorter.active) return
        brand.setTextColor(fg)
        val want = widgets().filter { it.optString("type") in TYPES }
        val types = want.map { it.getString("type") }
        views.keys.filter { it !in types }.forEach { k -> views.remove(k)?.let { if (morphing) picture(it); cells.removeView(it) }; sigs.remove(k) }
        for (w in want) {
            val t = w.getString("type")
            val sig = "$w|$editing|$wide|${back.tone?.light}|${state(t)}"
            if (sigs[t] == sig) continue
            sigs[t] = sig
            val frame = views[t] as? LinearLayout ?: LinearLayout(ctx).apply {
                orientation = LinearLayout.VERTICAL; tag = t
                views[t] = this
                cells.addView(this, HomeCells.Span(1))
                if (editing && Motion.on) { alpha = 0f; scaleX = .94f; scaleY = .94f; animate().alpha(1f).scaleX(1f).scaleY(1f).setDuration(260).setInterpolator(Motion.enter).start() }
            }
            val size = w.getString("size")
            frame.layoutParams = HomeCells.Span(when (size) { "small" -> 1; "wide" -> 4; else -> 2 })
            val had = frame.childCount == 2
            if (had && !editing && morphing) picture(frame.getChildAt(0))
            frame.removeAllViews()
            paintFrame(frame)
            if (editing) {
                frame.setPadding(ui.dp(6), 0, ui.dp(6), ui.dp(6))
                val bar = controls(t, frame)
                frame.addView(bar, LinearLayout.LayoutParams(-1, ui.dp(40)))
                if (!had && morphing) { bar.alpha = 0f; bar.animate().alpha(1f).setStartDelay(60).setDuration(Motion.FAST).setInterpolator(Motion.standard).start() }
            } else frame.setPadding(0, 0, 0, 0)
            val body = body(w, t)
            // While editing, only shortcuts react (a tap edits them).
            val shell = object : FrameLayout(ctx) { override fun onInterceptTouchEvent(e: MotionEvent) = editing && t != "shortcuts" }
            shell.addView(body, FrameLayout.LayoutParams(-1, -1))
            frame.addView(shell, LinearLayout.LayoutParams(-1, 0, 1f))
            Motion.pressAll(body)
        }
        val order = types.mapNotNull { views[it] }
        if (cells.order != order) { cells.order.clear(); cells.order.addAll(order); cells.requestLayout() }
    }

    /** Accent tint of a widget while editing: fades in and out. */
    private fun paintFrame(frame: LinearLayout) {
        val to = if (editing) Glass.alpha(pal.accent, if (back.tone == null) 0x18 else 0x30) else Glass.alpha(pal.accent, 0)
        val fill = frame.background as? android.graphics.drawable.GradientDrawable
        if (fill == null && !editing) return
        val from = fill?.color?.defaultColor ?: Glass.alpha(pal.accent, 0)
        val d = fill ?: ui.round(from, Ui.MAX_RADIUS).also { frame.background = it }
        tints.remove(frame)?.cancel()
        if (morphing) Motion.color(from, to, Motion.MID) { d.setColor(it) }?.let { tints[frame] = it } else d.setColor(to)
    }

    private val tints = HashMap<View, android.animation.ValueAnimator>()

    // ------------------------------------------------------------ one layout, then a glide

    /** A [morph] is recording: what [frame] and [render] change is animated. */
    private var morphing = false

    /** Where the content of a widget is on screen: its body, without the edit controls above it. */
    private fun spot(f: LinearLayout): RectF? {
        val body = f.getChildAt(f.childCount - 1) ?: return null
        if (f.width == 0 || body.width == 0) return null
        val r = Rect(); offsetDescendantRectToMyCoords(f, r)
        val x = r.left + f.translationX + f.pivotX + (body.left - f.pivotX) * f.scaleX
        val y = r.top + f.translationY + f.pivotY + (body.top - f.pivotY) * f.scaleY
        return RectF(x, y, x + body.width * f.scaleX, y + body.height * f.scaleY)
    }

    /** Leaves a fading picture of [v] where it is now. */
    private fun picture(v: View) {
        if (!v.isShown) return
        val r = Rect(); offsetDescendantRectToMyCoords(v, r)
        val p = v.parent as? View // a control row moves with its widget
        Motion.ghost(this, v, r.left + v.translationX + if (p?.parent === cells) p.translationX else 0f, r.top + v.translationY + if (p?.parent === cells) p.translationY else 0f)
    }

    /**
     * Runs [change] (new padding, width, widgets) with one layout, then lets every widget glide and scale from
     * where its content was on screen to the new place. Started again half way it goes on from there.
     */
    private fun morph(change: () -> Unit) {
        if (!Motion.on || !isShown || width == 0 || morphing) { change(); return }
        val old = HashMap<View, RectF>()
        views.values.forEach { v -> if (v is LinearLayout && v.isShown) spot(v)?.let { old[v] = it } }
        morphing = true
        try { change() } finally { morphing = false }
        Motion.beforeDraw(this) {
            for ((v, o) in old) {
                if (v.parent !== cells || v === cells.dragged) continue
                v.animate().cancel()
                v.translationX = 0f; v.translationY = 0f; v.scaleX = 1f; v.scaleY = 1f
                val n = spot(v as LinearLayout) ?: continue
                if (n.width() < 1f || n.height() < 1f) continue
                val body = v.getChildAt(v.childCount - 1)
                val sx = (o.width() / n.width()).coerceIn(.4f, 2.5f); val sy = (o.height() / n.height()).coerceIn(.4f, 2.5f)
                // Scaled around the content's corner, so the content starts exactly where it was.
                v.pivotX = body.left.toFloat(); v.pivotY = body.top.toFloat()
                v.scaleX = sx; v.scaleY = sy
                v.translationX = o.left - n.left; v.translationY = o.top - n.top
                v.animate().translationX(0f).translationY(0f).translationZ(0f).scaleX(1f).scaleY(1f).alpha(1f).setStartDelay(0).setDuration(Motion.SLOW).setInterpolator(Motion.enter)
                    .withEndAction { if (android.os.Build.VERSION.SDK_INT >= 28) v.resetPivot() else { v.pivotX = v.width / 2f; v.pivotY = v.height / 2f } }.start()
            }
        }
    }

    /** Everything [body] reads besides the layout, as text: the widget is built again when it changes. */
    private fun state(t: String): String = when (t) {
        "shortcuts" -> l.opt("shortcuts").toString() + top.joinToString()
        "clock" -> "${System.currentTimeMillis() / 60_000}"
        "stats" -> Stats.snapshot().let { "${it.total}/${it.today}/${it.week}" }
        "notes" -> notes.joinToString { "${it.id}${it.text}" }
        "bookmarks" -> bookmarks.joinToString { it.url + it.title }
        "closed" -> host.closedTabs.joinToString { "${it.id}" }
        "downloads" -> loads.joinToString { "${it.id}/${it.status}/${it.done}/${it.speed}" }
        "todo" -> todos.joinToString { "${it.id}${it.done}" }
        "weather" -> "$weather$weatherError"
        else -> ""
    }

    private fun controls(t: String, item: View) = ui.row().apply {
        val grip = ui.icon(R.drawable.ic_home_drag, 36, 8, dim, "Drag to move ${TYPES.getValue(t).first}")
        addView(grip)
        addView(ui.text(TYPES.getValue(t).first, 12.5f, dim, bold = true).apply { setSingleLine(); ellipsize = TextUtils.TruncateAt.END }, LinearLayout.LayoutParams(0, -2, 1f))
        addView(ui.icon(R.drawable.ic_close, 36, 10, dim, "Remove ${TYPES.getValue(t).first}") { remove(t) })
        sorter.grip(grip, item)
    }

    // ------------------------------------------------------------ widgets

    private fun card(t: String, action: View? = null, open: (() -> Unit)? = null) = LinearLayout(ctx).apply {
        orientation = LinearLayout.VERTICAL
        background = if (back.tone == null) Glass.surface(ui, pal.card, opacity = 0xFF) else Glass.surface(ui, pal.card, opacity = 0xE6)
        setPadding(ui.dp(14), ui.dp(6), ui.dp(14), ui.dp(12))
        val head = ui.row(ui.icon(TYPES.getValue(t).second, 18, 0, pal.dim), ui.text(TYPES.getValue(t).first, 13f, pal.dim, bold = true).apply {
            setPadding(ui.dp(8), 0, 0, 0); setSingleLine(); ellipsize = TextUtils.TruncateAt.END
            layoutParams = LinearLayout.LayoutParams(0, -2, 1f)
        })
        (action ?: open?.let { ui.icon(R.drawable.ic_forward, 36, 10, pal.dim) })?.let { head.addView(it) }
        if (open != null) { head.background = ui.ripple(null, Ui.MAX_RADIUS); head.contentDescription = "Open ${TYPES.getValue(t).first}"; head.setOnClickListener { open() } }
        addView(head, LinearLayout.LayoutParams(-1, ui.dp(38)))
    }

    private fun LinearLayout.hint(s: String) = addView(ui.text(s, 13.5f, pal.dim).apply { setPadding(0, ui.dp(6), 0, ui.dp(6)) })

    /** "Add a …" line that looks like a field and opens a dialog (no text field on the page: it would steal the keyboard focus). */
    private fun LinearLayout.field(s: String, f: () -> Unit) = addView(ui.text(s, 14.5f, pal.dim).apply {
        gravity = Gravity.CENTER_VERTICAL; setPadding(ui.dp(12), 0, ui.dp(12), 0); setSingleLine(); ellipsize = TextUtils.TruncateAt.END
        background = ui.ripple(ui.round(pal.pill, 8), 8)
        setOnClickListener { f() }
    }, LinearLayout.LayoutParams(-1, ui.dp(42)).apply { bottomMargin = ui.dp(6) })

    private fun badge(s: String, color: Int, size: Int, font: Float, radius: Int) = ui.text(s, font, Color.WHITE, bold = true).apply {
        gravity = Gravity.CENTER; background = ui.round(color, radius); layoutParams = LinearLayout.LayoutParams(ui.dp(size), ui.dp(size))
    }

    private fun LinearLayout.line(lead: View?, title: String, end: View? = null, f: (() -> Unit)?) = ui.row().apply {
        lead?.let { addView(it) }
        addView(ui.text(title, 14.5f).apply { setSingleLine(); ellipsize = TextUtils.TruncateAt.END; setPadding(if (lead != null) ui.dp(10) else 0, 0, ui.dp(4), 0) }, LinearLayout.LayoutParams(0, -2, 1f))
        end?.let { addView(it) }
        if (f != null) { background = ui.ripple(null, 8); setOnClickListener { f() } }
    }.also { addView(it, LinearLayout.LayoutParams(-1, ui.dp(42))) }

    private fun siteLine(box: LinearLayout, url: String, title: String, f: () -> Unit) {
        val host = HomeModel.host(url)
        box.line(badge(HomeArt.letter(host, url), HomeArt.hue(url), 24, 12f, 6), title.ifBlank { host }, null, f)
            .setOnLongClickListener { this.host.openUrl(url, true); true }
    }

    private fun body(w: JSONObject, t: String): View {
        val size = w.getString("size"); val rows = when (size) { "small" -> 3; "wide" -> 8; else -> 5 }
        return when (t) {
            "search" -> ui.row(ui.icon(R.drawable.ic_search, 22, 0, pal.dim), ui.text(if (size == "small" && !wide) "Search" else "Search or type URL", 16f, pal.dim).apply { setPadding(ui.dp(12), 0, 0, 0); setSingleLine(); ellipsize = TextUtils.TruncateAt.END }).apply {
                setPadding(ui.dp(16), 0, ui.dp(16), 0)
                minimumHeight = ui.dp(54)
                background = ui.ripple(Glass.surface(ui, pal.card, opacity = if (back.tone == null) 0xFF else 0xEB), Ui.MAX_RADIUS)
                contentDescription = "Search or type URL"
                setOnClickListener { host.homeSearch() }
            }
            "shortcuts" -> tiles(w)
            "clock" -> clock(w)
            "stats" -> if (w.optBoolean("line")) statsLine() else stats(size)
            "notes" -> card(t, open = { host.runAction(Action.NOTES) }).apply {
                field("Write a note") { ask("New note", "Note", "", lines = 4) { Notes.add(ctx, it, "", ""); refresh() } }
                if (notes.isEmpty()) hint("Notes you write here are also in the Notes panel.")
                notes.take(rows - 1).forEach { n ->
                    line(null, n.text.lineSequence().firstOrNull { it.isNotBlank() }?.trim() ?: "", null) { ask("Note", "Note", n.text, lines = 4, delete = { Notes.delete(ctx, n.id); refresh() }) { Notes.update(ctx, n.id, it); refresh() } }
                }
            }
            "bookmarks" -> card(t, open = { host.runAction(Action.BOOKMARKS) }).apply {
                if (bookmarks.isEmpty()) hint("Pages you bookmark with the star show up here.")
                bookmarks.take(rows).forEach { b -> siteLine(this, b.url, b.title) { host.openUrl(b.url, false) } }
            }
            "closed" -> card(t).apply {
                val list = host.closedTabs.filter { HomeModel.webUrl(it.url) != null }.take(rows)
                if (list.isEmpty()) hint("Tabs you close show up here until you quit Ferrow.")
                list.forEach { c -> siteLine(this, c.url, c.title) { host.homeReopen(c) } }
            }
            "downloads" -> card(t, open = { host.runAction(Action.DOWNLOADS) }).apply {
                if (loads.isEmpty()) hint(if (Profile.isDefault) "No downloads right now." else "Downloads of every profile are in the Downloads list.")
                loads.take(rows).forEach { d ->
                    val pct = if (d.total > 0) (d.done * 100 / d.total).toInt() else 0
                    val what = when (d.status) { Downloads.PAUSED -> "Paused"; Downloads.QUEUED -> "Waiting"; else -> if (d.total > 0) "$pct %" else Stats.bytes(d.done) }
                    line(null, d.name, ui.text(what, 12.5f, pal.dim)) { host.runAction(Action.DOWNLOADS) }.layoutParams.height = ui.dp(32)
                    addView(android.widget.ProgressBar(ctx, null, android.R.attr.progressBarStyleHorizontal).apply {
                        max = 100; progress = pct; progressTintList = ColorStateList.valueOf(pal.accent); progressBackgroundTintList = ColorStateList.valueOf(pal.pill)
                    }, LinearLayout.LayoutParams(-1, ui.dp(4)).apply { bottomMargin = ui.dp(8) })
                }
            }
            "todo" -> card(t, if (todos.any { it.done }) ui.icon(R.drawable.ic_delete, 36, 10, pal.dim, "Remove finished tasks") { setTodos(todos.filter { !it.done }) } else null).apply {
                field("Add a task") { ask("New task", "Task", "") { s -> setTodos(todos + HomeStore.Todo(System.currentTimeMillis(), HomeModel.text(s, 300), false)) } }
                if (todos.isEmpty()) hint("Nothing to do.")
                // Open tasks first, finished ones below; the rest is counted.
                val list = todos.sortedBy { it.done }; val n = rows + 1
                list.take(n).forEach { x ->
                    val box = ImageView(ctx).apply {
                        layoutParams = LinearLayout.LayoutParams(ui.dp(22), ui.dp(22)); background = ui.round(if (x.done) pal.accent else Glass.mix(pal.pill, pal.fg, .16f), 6)
                        if (x.done) { setImageResource(R.drawable.ic_home_check); imageTintList = ColorStateList.valueOf(pal.onAccent); setPadding(ui.dp(3), ui.dp(3), ui.dp(3), ui.dp(3)) }
                    }
                    val r = line(box, x.text) { x.done = !x.done; setTodos(todos) }
                    r.contentDescription = x.text + if (x.done) ", done" else ", to do"
                    if (x.done) (r.getChildAt(1) as TextView).apply { setTextColor(pal.dim); paintFlags = paintFlags or Paint.STRIKE_THRU_TEXT_FLAG }
                    r.setOnLongClickListener { ask("Task", "Task", x.text, delete = { setTodos(todos - x) }) { s -> setTodos(todos.map { if (it === x) HomeStore.Todo(x.id, HomeModel.text(s, 300), x.done) else it }) }; true }
                }
                if (list.size > n) hint("and ${list.size - n} more")
            }
            else -> weatherCard(w, size)
        }
    }

    private fun setTodos(list: List<HomeStore.Todo>) { todos = list.filter { it.text.isNotEmpty() }; HomeStore.saveTodos(ctx, todos); sigs.remove("todo"); render() }

    private fun tiles(w: JSONObject): View {
        val box = HomeCells(ctx, ui.dp(2), ui.dp(70)) { 4 }
        box.center = l.optString("align") == "center"
        val order = Sorter(box, scroll, { it.tag is JSONObject }) { setShortcuts(box.order.mapNotNull { it.tag as? JSONObject }); changed() }
        val mine = shortcuts()
        fun tile(name: String, lead: View, f: () -> Unit) = LinearLayout(ctx).apply {
            orientation = LinearLayout.VERTICAL; gravity = Gravity.CENTER_HORIZONTAL
            setPadding(ui.dp(4), ui.dp(8), ui.dp(4), ui.dp(8))
            background = ui.ripple(null, Ui.MAX_RADIUS); contentDescription = name
            addView(lead)
            addView(ui.text(name, 12.5f, fg).apply {
                setSingleLine(); ellipsize = TextUtils.TruncateAt.END; gravity = Gravity.CENTER
                setPadding(ui.dp(6), ui.dp(1), ui.dp(6), ui.dp(1)); if (label != 0) background = ui.round(label, 6)
            }, LinearLayout.LayoutParams(-2, -2).apply { topMargin = ui.dp(6) })
            setOnClickListener { f() }
            box.addView(this, HomeCells.Span(1))
        }
        mine.forEachIndexed { i, s ->
            val url = s.getString("url"); val name = s.getString("name")
            val v = tile(name, badge(HomeArt.letter(name, url), HomeArt.hue(url), 50, 20f, Ui.MAX_RADIUS)) { if (editing) editShortcut(i) else host.openUrl(url, false) }
            v.tag = s
            if (editing) order.hold(v) else v.setOnLongClickListener { shortcutMenu(i); true }
        }
        if (w.optBoolean("top")) {
            val have = mine.map { HomeModel.host(it.getString("url")) }.toSet()
            top.filter { HomeModel.host(it.getString("url")) !in have }.take(8).forEach { s ->
                val url = s.getString("url"); val name = s.getString("name")
                tile(name, badge(HomeArt.letter(name, url), HomeArt.hue(url), 50, 20f, Ui.MAX_RADIUS)) { if (!editing) host.openUrl(url, false) }.setOnLongClickListener {
                    choose(name, listOf("Open in new tab" to { host.openUrl(url, true) }, "Add to shortcuts" to { setShortcuts(shortcuts() + s); changed() })); true
                }
            }
        }
        if (mine.size < HomeModel.MAX_SHORTCUTS) tile("Add", ui.icon(R.drawable.ic_add, 50, 14, fg).apply {
            background = ui.round(Glass.alpha(if (back.tone == null) pal.pill else pal.card, if (back.tone == null) 0xC0 else 0xA0), Ui.MAX_RADIUS)
            if (back.tone != null) imageTintList = ColorStateList.valueOf(pal.fg)
        }) { editShortcut(-1) }
        return box
    }

    private fun shortcutMenu(i: Int) {
        val s = shortcuts().getOrNull(i) ?: return
        fun shift(d: Int) { val a = shortcuts().toMutableList(); a.add(i + d, a.removeAt(i)); setShortcuts(a); changed() }
        choose(s.getString("name"), listOfNotNull(
            "Open in new tab" to { host.openUrl(s.getString("url"), true) }, "Edit" to { editShortcut(i) },
            if (i > 0) "Move earlier" to { shift(-1) } else null, if (i < shortcuts().size - 1) "Move later" to { shift(1) } else null,
            "Remove" to { setShortcuts(shortcuts().filterIndexed { j, _ -> j != i }); changed() }))
    }

    private fun clock(w: JSONObject): View {
        val now = Calendar.getInstance(); val h = now.get(Calendar.HOUR_OF_DAY); val size = w.getString("size")
        val h24 = when (w.optString("hours")) { "12" -> false; "24" -> true; else -> DateFormat.is24HourFormat(ctx) }
        val left = l.optString("align") == "left"
        return LinearLayout(ctx).apply {
            orientation = LinearLayout.VERTICAL; gravity = (if (left) Gravity.START else Gravity.CENTER_HORIZONTAL) or Gravity.CENTER_VERTICAL
            setPadding(0, ui.dp(4), 0, ui.dp(8))
            fun add(s: CharSequence, f: Float, bold: Boolean) = addView(ui.text(s, f, fg, bold = bold).apply { setSingleLine() }, LinearLayout.LayoutParams(-2, -2))
            if (w.optBoolean("greeting")) add(if (h < 5) "Good night" else if (h < 12) "Good morning" else if (h < 18) "Good afternoon" else "Good evening", 17f, true)
            val time = String.format(Locale.US, if (h24) "%02d:%02d" else "%d:%02d", if (h24) h else if (h % 12 == 0) 12 else h % 12, now.get(Calendar.MINUTE))
            add(android.text.SpannableStringBuilder(time).apply {
                if (!h24) { append(if (h < 12) " AM" else " PM"); setSpan(android.text.style.RelativeSizeSpan(.32f), time.length, length, 0) }
            }, if (size == "small") 40f else 60f, true)
            add(SimpleDateFormat(if (size == "small") "EEE, MMM d" else "EEEE, MMMM d", Locale.US).format(now.time), 14.5f, true)
        }
    }

    private fun statsLine(): View {
        val s = Stats.snapshot()
        val text = android.text.SpannableStringBuilder()
        fun num(n: Long) { val a = text.length; text.append(Sheet.fmt(n)); text.setSpan(android.text.style.StyleSpan(android.graphics.Typeface.BOLD), a, text.length, 0); text.setSpan(android.text.style.ForegroundColorSpan(fg), a, text.length, 0) }
        num(s.today); text.append(" blocked today · "); num(s.total); text.append(" in all")
        val row = ui.row(ui.icon(R.drawable.ic_shield, 16, 0, pal.accent), ui.text(text, 13f, dim).apply { setPadding(ui.dp(8), 0, 0, 0); setSingleLine(); ellipsize = TextUtils.TruncateAt.END }).apply {
            setPadding(ui.dp(12), ui.dp(8), ui.dp(12), ui.dp(8))
            background = ui.ripple(if (label != 0) ui.round(label, 8) else null, 8)
            contentDescription = "${s.today} ads and trackers blocked today, ${s.total} in all"
            setOnClickListener { host.runAction(Action.SHIELD) }
        }
        return FrameLayout(ctx).apply { addView(row, FrameLayout.LayoutParams(-2, -2, if (l.optString("align") == "left") Gravity.START else Gravity.CENTER_HORIZONTAL)) }
    }

    private fun stats(size: String): View {
        val s = Stats.snapshot()
        return card("stats", open = { host.runAction(Action.SHIELD) }).apply {
            fun cell(n: Long, what: String) = LinearLayout(ctx).apply { orientation = LinearLayout.VERTICAL; addView(ui.text(Sheet.fmt(n), if (size == "small") 26f else 22f, bold = true).apply { setSingleLine() }); addView(ui.text(what, 12.5f, pal.dim)) }
            if (size == "small") { addView(cell(s.today, "Today")); addView(cell(s.total, "All time").apply { setPadding(0, ui.dp(8), 0, 0) }); return@apply }
            addView(LinearLayout(ctx).apply { listOf(s.today to "Today", s.week to "7 days", s.total to "All time").forEach { (n, t) -> addView(cell(n, t), LinearLayout.LayoutParams(0, -2, 1f)) } })
            val f = SimpleDateFormat("EEE", Locale.US); val now = System.currentTimeMillis()
            addView(BarChart(ctx, pal, s.last7, List(7) { if (it == 6) "Today" else f.format(Date(now - (6 - it) * 86_400_000L)) }), LinearLayout.LayoutParams(-1, ui.dp(112)).apply { topMargin = ui.dp(6) })
        }
    }

    private fun wx(name: String) = when (name) {
        "sun" -> R.drawable.ic_wx_sun; "moon" -> R.drawable.ic_wx_moon; "part" -> R.drawable.ic_wx_part; "cloud" -> R.drawable.ic_wx_cloud
        "rain" -> R.drawable.ic_wx_rain; "snow" -> R.drawable.ic_wx_snow; "fog" -> R.drawable.ic_wx_fog; else -> R.drawable.ic_wx_storm
    }

    private fun weatherCard(w: JSONObject, size: String): View {
        val city = w.optJSONObject("city")
        val c = card("weather", if (city != null) ui.icon(R.drawable.ic_edit, 36, 10, pal.dim, "Change city") { askCity() } else null)
        if (city == null) { c.field("Choose a city") { askCity() }; c.hint("The forecast comes from open-meteo.com. It gets the city, never your location."); return c }
        val name = city.getString("name")
        val d = weather?.takeIf { it.optString("key") == HomeModel.placeKey(l) }?.optJSONObject("data")
        if (d == null) { c.hint(if (weatherError) "No forecast for $name right now. Ferrow tries again in a few minutes." else "Getting the forecast for $name…"); return c }
        fun deg(x: Double) = "${Math.round(if (w.optString("unit") == "f") x * 9 / 5 + 32 else x)}°"
        val (words, pic) = HomeModel.sky(d.getInt("code")); val days = HomeModel.objects(d.opt("days"))
        c.addView(ui.row(ui.icon(wx(if (!d.optBoolean("day", true) && pic == "sun") "moon" else pic), 44, 0, pal.accent), LinearLayout(ctx).apply {
            orientation = LinearLayout.VERTICAL; setPadding(ui.dp(12), 0, 0, 0)
            addView(ui.text(deg(d.getDouble("temp")), 26f, bold = true))
            addView(ui.text(if (size == "small") name else "$words in $name", 13f, pal.dim).apply { setSingleLine(); ellipsize = TextUtils.TruncateAt.END })
            days.firstOrNull()?.let { x -> if (size != "small") addView(ui.text("High ${deg(x.getDouble("max"))}, low ${deg(x.getDouble("min"))}", 13f, pal.dim)) }
        }))
        if (size != "small" && days.size > 1) c.addView(LinearLayout(ctx).apply {
            setPadding(0, ui.dp(12), 0, 0)
            val inF = SimpleDateFormat("yyyy-MM-dd", Locale.US); val out = SimpleDateFormat("EEE", Locale.US)
            days.drop(1).forEach { x ->
                addView(LinearLayout(ctx).apply {
                    orientation = LinearLayout.VERTICAL; gravity = Gravity.CENTER_HORIZONTAL
                    addView(ui.text(try { out.format(inF.parse(x.getString("date"))!!) } catch (e: Exception) { "" }, 12.5f, pal.dim), LinearLayout.LayoutParams(-2, -2))
                    addView(ui.icon(wx(HomeModel.sky(x.getInt("code")).second), 24, 2, pal.fg, HomeModel.sky(x.getInt("code")).first))
                    addView(ui.text("${deg(x.getDouble("max"))} ${deg(x.getDouble("min"))}", 13f, bold = true), LinearLayout.LayoutParams(-2, -2))
                }, LinearLayout.LayoutParams(0, -2, 1f))
            }
        })
        // The data's licence (CC BY 4.0) asks for this line.
        c.addView(ui.text("Weather data by Open-Meteo.com", 11f, pal.dim).apply {
            setPadding(0, ui.dp(10), 0, 0)
            setOnClickListener { if (!editing) host.openUrl("https://open-meteo.com/", true) }
        })
        return c
    }

    // ------------------------------------------------------------ dialogs

    private fun input(hint: String, value: String, lines: Int = 1) = EditText(ctx).apply {
        this.hint = hint; setText(value); setTextColor(pal.fg); setHintTextColor(pal.dim); backgroundTintList = ColorStateList.valueOf(pal.accent)
        if (lines > 1) { minLines = lines; maxLines = 10; gravity = Gravity.TOP or Gravity.START } else setSingleLine()
        setSelection(text.length)
    }

    private fun form(vararg v: View) = LinearLayout(ctx).apply { orientation = LinearLayout.VERTICAL; setPadding(ui.dp(20), ui.dp(8), ui.dp(20), 0); v.forEach { addView(it, LinearLayout.LayoutParams(-1, -2)) } }

    /** Shows [b] with the keyboard up for [focus]. */
    private fun open(b: android.app.AlertDialog.Builder, focus: View): android.app.AlertDialog = b.create().apply {
        window?.setSoftInputMode(android.view.WindowManager.LayoutParams.SOFT_INPUT_STATE_VISIBLE or android.view.WindowManager.LayoutParams.SOFT_INPUT_ADJUST_RESIZE)
        show(); focus.requestFocus()
    }

    private fun ask(title: String, hint: String, value: String, lines: Int = 1, delete: (() -> Unit)? = null, save: (String) -> Unit) {
        val e = input(hint, value, lines)
        val b = ui.dialog().setTitle(title).setView(form(e)).setPositiveButton("Save") { _, _ -> e.text.toString().trim().takeIf { it.isNotEmpty() }?.let(save) }.setNegativeButton("Cancel", null)
        if (delete != null) b.setNeutralButton("Delete") { _, _ -> delete() }
        open(b, e)
    }

    private fun choose(title: String, items: List<Pair<String, () -> Unit>>) {
        ui.dialog().setTitle(title).setItems(items.map { it.first }.toTypedArray()) { _, i -> items[i].second() }.show()
    }

    private fun editShortcut(i: Int) {
        val s = shortcuts().getOrNull(i)
        val url = input("example.com", s?.optString("url") ?: "").apply { inputType = android.text.InputType.TYPE_CLASS_TEXT or android.text.InputType.TYPE_TEXT_VARIATION_URI }
        val name = input("Name", s?.optString("name") ?: "").apply { inputType = android.text.InputType.TYPE_CLASS_TEXT or android.text.InputType.TYPE_TEXT_FLAG_CAP_WORDS }
        val b = ui.dialog().setTitle(if (s == null) "Add shortcut" else "Edit shortcut").setView(form(url, name)).setPositiveButton("Save", null).setNegativeButton("Cancel", null)
        if (s != null) b.setNeutralButton("Remove") { _, _ -> setShortcuts(shortcuts().filterIndexed { j, _ -> j != i }); changed() }
        val d = open(b, url)
        // Own listener: a wrong address keeps the dialog open.
        d.getButton(android.app.AlertDialog.BUTTON_POSITIVE).setOnClickListener {
            val u = HomeModel.typedUrl(url.text.toString())
            if (u == null) { url.error = "Enter a web address, for example example.com"; url.requestFocus(); return@setOnClickListener }
            val n = HomeModel.shortcut(HomeModel.text(name.text.toString(), 60).ifEmpty { HomeModel.host(u) }, u)
            val list = shortcuts().toMutableList()
            if (i in list.indices) list[i] = n else list.add(n)
            setShortcuts(list); changed(); d.dismiss()
        }
    }

    /** City search: one request per press of Search, nothing while typing. */
    private fun askCity() {
        val e = input("City", "").apply { imeOptions = EditorInfo.IME_ACTION_SEARCH; inputType = android.text.InputType.TYPE_CLASS_TEXT or android.text.InputType.TYPE_TEXT_FLAG_CAP_WORDS }
        val list = LinearLayout(ctx).apply { orientation = LinearLayout.VERTICAL; setPadding(0, ui.dp(8), 0, 0) }
        val d = open(ui.dialog().setTitle("Weather for").setView(form(e, list)).setPositiveButton("Search", null).setNegativeButton("Cancel", null), e)
        fun say(s: String) { list.removeAllViews(); list.addView(ui.text(s, 14f, pal.dim)) }
        say("The city name goes to open-meteo.com when you press Search.")
        fun search() {
            val q = HomeModel.text(e.text.toString(), 80)
            if (q.length < 2) return
            say("Searching…")
            HomeStore.io.execute {
                val r = try { HomeModel.parseCities(HomeStore.get(HomeModel.citiesUrl(q))) } catch (x: Exception) { null }
                main.post {
                    if (!d.isShowing) return@post
                    if (r.isNullOrEmpty()) { say(if (r == null) "The city search did not answer. Check your connection and search again." else "No city with that name."); return@post }
                    list.removeAllViews()
                    r.forEach { c ->
                        list.addView(LinearLayout(ctx).apply {
                            orientation = LinearLayout.VERTICAL; gravity = Gravity.CENTER_VERTICAL; background = ui.ripple(null, 8); setPadding(ui.dp(4), 0, ui.dp(4), 0)
                            addView(ui.text(c.name, 15.5f)); addView(ui.text(c.area, 12.5f, pal.dim).apply { setSingleLine(); ellipsize = TextUtils.TruncateAt.END })
                            setOnClickListener {
                                widget("weather")?.put("city", JSONObject().put("name", c.name).put("lat", c.lat).put("lon", c.lon))
                                l = HomeModel.sanitize(l); weatherError = false
                                changed(); fetchWeather(force = true); d.dismiss()
                            }
                        }, LinearLayout.LayoutParams(-1, ui.dp(50)))
                    }
                }
            }
        }
        d.getButton(android.app.AlertDialog.BUTTON_POSITIVE).setOnClickListener { search() }
        e.setOnEditorActionListener { _, id, _ -> if (id == EditorInfo.IME_ACTION_SEARCH) { search(); true } else false }
    }

    // ------------------------------------------------------------ customize panel

    private fun panelSize() = if (wide) ui.dp(340) else min((full * .54f).toInt(), ui.dp(470))

    private fun placePanel() {
        panel.layoutParams = if (wide) LayoutParams(ui.dp(340), -1, Gravity.END).apply { setMargins(0, ui.dp(12), ui.dp(12), ui.dp(12)) }
        else LayoutParams(-1, panelSize(), Gravity.BOTTOM).apply { setMargins(ui.dp(8), 0, ui.dp(8), ui.dp(8)) }
        panel.background = Glass.surface(ui, pal.card, opacity = 0xFF)
    }

    /** Opens or closes the customize panel; the page above or beside it shows every change at once. */
    fun edit(on: Boolean) {
        if (editing == on) return
        editing = on; note = ""
        Motion.fade(tune, !on)
        if (on) {
            placePanel(); fillPanel()
            val fresh = panel.visibility != VISIBLE // else it is still sliding out: turn around from there
            panel.visibility = VISIBLE
            val off = panelSize() + ui.dp(24).toFloat()
            if (Motion.on) {
                if (fresh) { if (wide) { panel.translationX = off; panel.translationY = 0f } else { panel.translationY = off; panel.translationX = 0f } }
                panel.animate().translationX(0f).translationY(0f).setDuration(Motion.SLOW).setInterpolator(Motion.enter).withEndAction(null).start()
            }
        } else {
            flush()
            val off = panelSize() + ui.dp(24).toFloat()
            val end = Runnable { if (!editing) { panel.visibility = GONE; panel.translationX = 0f; panel.translationY = 0f } }
            if (!Motion.on) end.run() else panel.animate().setDuration(220).setInterpolator(Motion.exit).withEndAction(end).apply { if (wide) translationX(off) else translationY(off) }.start()
        }
        // The new scroll position is part of the same glide.
        morph { frame(); render(); if (on) scroll.scrollTo(0, 0) }
    }

    private fun fillPanel() {
        val y = panelScroll.scrollY
        (panelScroll.parent as? ViewGroup)?.removeView(panelScroll)
        panel.removeAllViews()
        val done = ui.text("Done", 14.5f, pal.onAccent, bold = true).apply {
            gravity = Gravity.CENTER; setPadding(ui.dp(16), 0, ui.dp(16), 0); background = ui.ripple(ui.round(pal.accent, Ui.MAX_RADIUS), Ui.MAX_RADIUS); setOnClickListener { edit(false) }
        }
        val head = ui.row().apply {
            setPadding(ui.dp(16), ui.dp(10), ui.dp(12), ui.dp(6))
            addView(ui.text("Customize", 18f, bold = true), LinearLayout.LayoutParams(0, -2, 1f)); addView(done, LinearLayout.LayoutParams(-2, ui.dp(38)))
        }
        val body = LinearLayout(ctx).apply { orientation = LinearLayout.VERTICAL; setPadding(ui.dp(16), 0, ui.dp(16), ui.dp(16)) }
        panelScroll.removeAllViews(); panelScroll.addView(body)
        panel.addView(LinearLayout(ctx).apply { orientation = LinearLayout.VERTICAL; addView(head); addView(panelScroll, LinearLayout.LayoutParams(-1, 0, 1f)) })
        val bg = l.getJSONObject("bg"); val kind = bg.getString("kind")

        fun title(s: String) = body.addView(ui.text(s, 12.5f, pal.dim, bold = true).apply { setPadding(0, ui.dp(16), 0, ui.dp(8)) })
        title("Background")
        val sw = HomeCells(ctx, ui.dp(8)) { 5 }
        fun swatch(on: Boolean, name: String, paint: (Canvas, RectF, Paint) -> Unit, f: () -> Unit) = sw.addView(object : View(ctx) {
            val p = Paint(Paint.ANTI_ALIAS_FLAG or Paint.FILTER_BITMAP_FLAG)
            val mark = ctx.getDrawable(R.drawable.ic_home_check)!!.mutate().apply { setTint(pal.onAccent) }
            override fun onMeasure(w: Int, h: Int) = setMeasuredDimension(MeasureSpec.getSize(w), ui.dp(46))
            override fun onDraw(c: Canvas) {
                val r = RectF(0f, 0f, width.toFloat(), height.toFloat()); paint(c, r, p)
                if (!on) return
                val s = ui.dp(20); val x = width - s - ui.dp(4); val y = height - s - ui.dp(4)
                p.shader = null; p.color = pal.accent
                c.drawRoundRect(x.toFloat(), y.toFloat(), (x + s).toFloat(), (y + s).toFloat(), ui.dp(6).toFloat(), ui.dp(6).toFloat(), p)
                mark.setBounds(x + ui.dp(3), y + ui.dp(3), x + s - ui.dp(3), y + s - ui.dp(3)); mark.draw(c)
            }
        }.apply { contentDescription = "$name background" + if (on) ", selected" else ""; setOnClickListener { f() }; Motion.press(this) }, HomeCells.Span(1))
        val rad = ui.dp(8).toFloat()
        swatch(kind == "theme", "Plain", { c, r, p -> p.color = if (pal.light) pal.bar else pal.bg; c.drawRoundRect(r, rad, rad, p); if (!pal.light) { p.color = Glass.alpha(pal.pill, 0x70); c.drawRoundRect(r, rad, rad, p) } }) { bg.put("kind", "theme"); changed() }
        HomeModel.GRADIENTS.forEach { g -> swatch(kind == "gradient" && bg.getString("gradient") == g, g.replaceFirstChar { it.uppercase() }, { c, r, p -> HomeArt.paint(c, r, HomeArt.gradient(g, pal), p, rad) }) { bg.put("kind", "gradient").put("gradient", g); changed() } }
        bg.optJSONObject("image")?.let { im ->
            val b = try { Base64.decode(im.getString("preview").substringAfter(','), Base64.DEFAULT).let { BitmapFactory.decodeByteArray(it, 0, it.size) } } catch (e: Exception) { null }
            swatch(kind == "image", "Your picture", { c, r, p ->
                if (b == null) p.color = Color.parseColor(im.getString("color")) else p.shader = android.graphics.BitmapShader(b, Shader.TileMode.CLAMP, Shader.TileMode.CLAMP).apply {
                    val s = max(r.width() / b.width, r.height() / b.height); setLocalMatrix(android.graphics.Matrix().apply { setScale(s, s) })
                }
                c.drawRoundRect(r, rad, rad, p); p.shader = null
            }) { bg.put("kind", "image"); changed() }
        }
        body.addView(sw, LinearLayout.LayoutParams(-1, -2))
        body.addView(button(if (bg.has("image")) "Choose another picture" else "Choose a picture", R.drawable.ic_home_image) { host.homePickPicture() }, LinearLayout.LayoutParams(-1, ui.dp(44)).apply { topMargin = ui.dp(10) })
        if (note.isNotEmpty()) body.addView(ui.text(note, 13f, pal.dim).apply { setPadding(0, ui.dp(8), 0, 0) })
        if (kind == "image") {
            body.addView(slider("Dim", bg.getInt("dim"), 80) { bg.put("dim", it); changed(panelToo = false) })
            body.addView(slider("Blur", bg.getInt("blur"), 40) { bg.put("blur", it); changed(panelToo = false) })
        }

        title("Widgets")
        body.addView(toggle("Show widgets", l.getBoolean("show")) { l.put("show", it); changed() })
        if (l.getBoolean("show")) {
            val list = HomeCells(ctx, ui.dp(8)) { 1 }
            val order = Sorter(list, panelScroll, { true }) { takeOrder(list) }
            val shown = widgets().filter { it.optString("type") in TYPES }
            shown.forEachIndexed { i, w -> list.addView(item(w, i, shown.size, order), HomeCells.Span(1)) }
            body.addView(list, LinearLayout.LayoutParams(-1, -2))
            val rest = TYPES.keys.filter { widget(it) == null }
            rest.chunked(2).forEach { pair ->
                body.addView(LinearLayout(ctx).apply {
                    pair.forEachIndexed { i, t -> addView(button(TYPES.getValue(t).first, R.drawable.ic_add) { add(t) }, LinearLayout.LayoutParams(0, ui.dp(42), 1f).apply { if (i > 0) marginStart = ui.dp(8) }) }
                    if (pair.size == 1) addView(View(ctx), LinearLayout.LayoutParams(0, 1, 1f).apply { marginStart = ui.dp(8) })
                }, LinearLayout.LayoutParams(-1, -2).apply { topMargin = ui.dp(8) })
            }
        }

        title("Layout")
        body.addView(option("Position", seg(listOf("center" to "Centred", "left" to "Left"), l.getString("align")) { l.put("align", it); sigs.clear(); changed() }))
        if (wide) body.addView(option("Width", seg(listOf("narrow" to "Narrow", "normal" to "Normal", "wide" to "Wide"), l.getString("width")) { l.put("width", it); changed() }))
        body.addView(toggle("Ferrow name", l.getBoolean("brand")) { l.put("brand", it); changed() })
        body.addView(ui.text("Colours follow the theme and accent in Settings.", 13f, pal.dim).apply { setPadding(0, ui.dp(6), 0, ui.dp(14)) })
        body.addView(button("Reset to default", 0) {
            ui.dialog().setTitle("Reset this page?").setMessage("Background, widgets, shortcuts and layout go back to the default, and your picture is removed from Ferrow. Notes, to-dos and bookmarks stay.")
                .setPositiveButton("Reset") { _, _ -> main.removeCallbacks(saveSoon); dirty = false; l = HomeStore.reset(ctx); weather = null; note = ""; sigs.clear(); back.set(l.getJSONObject("bg")); frame(); render(); fillPanel() }
                .setNegativeButton("Cancel", null).show()
        }, LinearLayout.LayoutParams(-1, ui.dp(44)))
        panelScroll.post { panelScroll.scrollTo(0, y) }
    }

    private fun button(s: String, icon: Int, f: () -> Unit) = ui.row().apply {
        gravity = Gravity.CENTER; setPadding(ui.dp(10), 0, ui.dp(10), 0)
        if (icon != 0) addView(ui.icon(icon, 18, 0))
        addView(ui.text(s, 14f, bold = true).apply { setSingleLine(); ellipsize = TextUtils.TruncateAt.END; setPadding(if (icon != 0) ui.dp(8) else 0, 0, 0, 0) })
        background = ui.ripple(ui.round(pal.pill, Ui.MAX_RADIUS), Ui.MAX_RADIUS); contentDescription = if (icon == R.drawable.ic_add) "Add $s" else s
        setOnClickListener { f() }; Motion.press(this, .97f)
    }

    private fun option(s: String, end: View) = ui.row().apply { minimumHeight = ui.dp(46); addView(ui.text(s, 14.5f), LinearLayout.LayoutParams(0, -2, 1f)); addView(end) }

    private fun toggle(s: String, on: Boolean, set: (Boolean) -> Unit) = option(s, ui.switch(on)).apply { background = ui.ripple(null, 8); setOnClickListener { set(!on) } }

    private fun seg(items: List<Pair<String, String>>, cur: String, set: (String) -> Unit) = ui.row().apply {
        background = ui.round(pal.pill, 8); setPadding(ui.dp(2), ui.dp(2), ui.dp(2), ui.dp(2))
        items.forEach { (v, s) ->
            addView(ui.text(s, 13f, if (v == cur) pal.onAccent else pal.fg, bold = v == cur).apply {
                gravity = Gravity.CENTER; minWidth = ui.dp(40); setPadding(ui.dp(10), 0, ui.dp(10), 0); isSelected = v == cur
                background = ui.ripple(if (v == cur) ui.round(pal.accent, 7) else null, 7); setOnClickListener { if (v != cur) set(v) }
            }, LinearLayout.LayoutParams(-2, ui.dp(34)))
        }
    }

    private fun slider(s: String, v: Int, max: Int, set: (Int) -> Unit) = ui.row().apply {
        minimumHeight = ui.dp(46)
        addView(ui.text(s, 14.5f), LinearLayout.LayoutParams(ui.dp(56), -2))
        addView(SeekBar(ctx).apply {
            this.max = max; progress = v; contentDescription = s
            progressTintList = ColorStateList.valueOf(pal.accent); thumbTintList = ColorStateList.valueOf(pal.accent)
            setOnSeekBarChangeListener(object : SeekBar.OnSeekBarChangeListener {
                override fun onProgressChanged(b: SeekBar, p: Int, user: Boolean) { if (user) set(p) }
                override fun onStartTrackingTouch(b: SeekBar) { b.parent.requestDisallowInterceptTouchEvent(true) }
                override fun onStopTrackingTouch(b: SeekBar) {}
            })
        }, LinearLayout.LayoutParams(0, -2, 1f))
    }

    /** One widget in the panel's list: grip, name, move buttons, remove; size and options below. */
    private fun item(w: JSONObject, i: Int, n: Int, order: Sorter) = LinearLayout(ctx).apply {
        val t = w.getString("type"); val name = TYPES.getValue(t).first
        orientation = LinearLayout.VERTICAL; tag = t
        background = ui.round(if (pal.light) pal.bar else Glass.mix(pal.card, pal.pill, .55f), Ui.MAX_RADIUS); setPadding(ui.dp(2), 0, ui.dp(8), ui.dp(4))
        val grip = ui.icon(R.drawable.ic_home_drag, 40, 10, pal.dim, "Drag to move $name")
        order.grip(grip, this)
        addView(ui.row().apply {
            addView(grip)
            addView(ui.text(name, 14.5f, bold = true).apply { setSingleLine(); ellipsize = TextUtils.TruncateAt.END }, LinearLayout.LayoutParams(0, -2, 1f))
            addView(ui.icon(R.drawable.ic_up, 38, 9, pal.fg, "Move $name up") { move(t, -1) }.apply { if (i == 0) { isEnabled = false; alpha = .3f } })
            addView(ui.icon(R.drawable.ic_down, 38, 9, pal.fg, "Move $name down") { move(t, 1) }.apply { if (i == n - 1) { isEnabled = false; alpha = .3f } })
            addView(ui.icon(R.drawable.ic_close, 38, 10, pal.fg, "Remove $name") { remove(t) })
        })
        fun put(v: View) = addView(v, LinearLayout.LayoutParams(-1, -2).apply { marginStart = ui.dp(10) })
        fun set(k: String, v: Any) { w.put(k, v); changed() }
        val size = w.getString("size")
        // Phones have two columns, so medium and wide look the same there.
        put(option("Size", if (wide) seg(listOf("small" to "S", "medium" to "M", "wide" to "W"), size) { set("size", it) }
            else seg(listOf("small" to "Half", "medium" to "Full"), if (size == "small") size else "medium") { set("size", it) }))
        when (t) {
            "shortcuts" -> put(toggle("Add most visited sites", w.optBoolean("top")) { set("top", it); refresh() })
            "stats" -> put(toggle("One quiet line", w.optBoolean("line")) { set("line", it) })
            "clock" -> {
                put(option("Hours", seg(listOf("auto" to "Auto", "12" to "12", "24" to "24"), w.optString("hours")) { set("hours", it) }))
                put(toggle("Greeting", w.optBoolean("greeting")) { set("greeting", it) })
            }
            "weather" -> put(option("Unit", seg(listOf("c" to "°C", "f" to "°F"), w.optString("unit")) { set("unit", it) }))
        }
    }

    /** The picture the user picked: copied, turned, scaled and encoded again in the background. */
    fun pictureChosen(uri: Uri) {
        note = "Preparing your picture…"
        if (editing) fillPanel()
        HomeStore.io.execute {
            val facts = HomeStore.importPicture(ctx, uri)
            main.post {
                note = if (facts == null) "This picture could not be opened. Try a JPEG, PNG or WebP file." else ""
                if (facts != null) { l.getJSONObject("bg").put("kind", "image").put("image", facts); sigs.clear(); changed() } else if (editing) fillPanel()
            }
        }
    }

    companion object {
        /** Name, icon and first size of every widget this build knows. */
        private val TYPES = linkedMapOf(
            "search" to Triple("Search", R.drawable.ic_search, "wide"), "shortcuts" to Triple("Shortcuts", R.drawable.ic_home_grid, "wide"),
            "clock" to Triple("Clock", R.drawable.ic_home_clock, "medium"), "stats" to Triple("Ad blocker", R.drawable.ic_shield, "medium"),
            "notes" to Triple("Notes", R.drawable.ic_note, "medium"), "bookmarks" to Triple("Bookmarks", R.drawable.ic_star, "medium"),
            "closed" to Triple("Recently closed", R.drawable.ic_history, "medium"), "downloads" to Triple("Downloads", R.drawable.ic_download, "medium"),
            "todo" to Triple("To-do", R.drawable.ic_home_todo, "medium"), "weather" to Triple("Weather", R.drawable.ic_wx_cloud, "medium"),
        )
    }
}
