package com.erdevirlabs.ferrow

import android.app.Activity
import android.content.res.ColorStateList
import android.graphics.Canvas
import android.graphics.ColorFilter
import android.graphics.Paint
import android.graphics.PixelFormat
import android.graphics.RadialGradient
import android.graphics.Shader
import android.graphics.drawable.Drawable
import android.graphics.drawable.GradientDrawable
import android.graphics.drawable.StateListDrawable
import android.text.Editable
import android.text.TextUtils
import android.text.TextWatcher
import android.view.Gravity
import android.view.View
import android.view.ViewGroup
import android.view.animation.PathInterpolator
import android.widget.AbsListView
import android.widget.EditText
import android.widget.FrameLayout
import android.widget.ImageView
import android.widget.LinearLayout
import android.widget.ListView
import android.widget.ScrollView
import android.widget.Switch
import android.widget.TextView

/**
 * Frame of Ferrow's full-screen pages (settings, downloads, library, passwords, extensions, sync, import): an accent
 * glow behind everything, and a large title that shrinks into the top bar while the page scrolls. The page is
 * either [list] (a column in a ScrollView) or a ListView from [useList]. Content is at most [MAX_WIDTH] dp wide.
 */
class Screen(val act: Activity, val ui: Ui, title: String) {
    private val pal = ui.pal
    /** Colour of the page under the cards. */
    val page = if (pal.light) pal.bar else pal.bg

    val list = LinearLayout(act).apply { orientation = LinearLayout.VERTICAL }
    val scroll = ScrollView(act).apply { isVerticalScrollBarEnabled = false; clipToPadding = false; addView(list) }
    private var lv: ListView? = null
    private val body = FrameLayout(act)
    private val bar = View(act).apply { alpha = 0f }
    private val back = ui.icon(R.drawable.ic_back, 44, 10, pal.fg, "Back") { onBack() }
    private val name = ui.text(title, BIG, pal.fg, bold = true).apply { setSingleLine(); letterSpacing = -0.02f; pivotX = 0f; pivotY = 0f }
    private val actions = LinearLayout(act).apply { orientation = LinearLayout.HORIZONTAL; gravity = Gravity.CENTER_VERTICAL }
    private val head = FrameLayout(act)
    val root = FrameLayout(act)
    /** Back arrow of the header. */
    var onBack: () -> Unit = { act.finish() }
    private var offset = 0
    private var insetKey: List<Int> = emptyList()

    var title: String
        get() = name.text.toString()
        set(v) { name.text = v; name.post { collapse(offset) } }

    init {
        root.background = Glow(page, pal)
        bar.background = BarFill(page, ui.dp(FADE).toFloat())
        // The bar runs up behind the status bar and the page down behind the navigation bar.
        root.clipToPadding = false; root.clipChildren = false; head.clipChildren = false; head.clipToPadding = false
        body.addView(scroll, FrameLayout.LayoutParams(-1, -1))
        root.addView(body, FrameLayout.LayoutParams(-1, -1))
        head.addView(bar, FrameLayout.LayoutParams(-1, -1))
        head.addView(back, FrameLayout.LayoutParams(ui.dp(44), ui.dp(44), Gravity.TOP or Gravity.START).apply { setMargins(ui.dp(6), ui.dp(6), 0, 0) })
        head.addView(name, FrameLayout.LayoutParams(-2, -2, Gravity.TOP or Gravity.START))
        head.addView(actions, FrameLayout.LayoutParams(-2, ui.dp(44), Gravity.TOP or Gravity.END).apply { setMargins(0, ui.dp(6), ui.dp(8), 0) })
        root.addView(head, FrameLayout.LayoutParams(-1, ui.dp(BAR + FADE), Gravity.TOP))
        scroll.setOnScrollChangeListener { _, _, y, _, _ -> collapse(y) }
        root.addOnLayoutChangeListener { v, l, _, r, _, _, _, _, _ ->
            val key = listOf(r - l, v.paddingLeft, v.paddingTop, v.paddingRight, v.paddingBottom)
            if (key != insetKey) { insetKey = key; root.post { insets(); collapse(offset) } }
        }
    }

    /** Sets the content view; call once, after the page is built. */
    fun show() {
        act.setContentView(root)
        ui.systemBars(root, page, page)
        insets()
        collapse(0)
    }

    private fun side(): Int = maxOf(0, (root.width - root.paddingLeft - root.paddingRight - ui.dp(MAX_WIDTH)) / 2)

    private fun insets() {
        val s = side()
        val bottom = root.paddingBottom
        (bar.layoutParams as FrameLayout.LayoutParams).topMargin = -root.paddingTop
        (body.layoutParams as FrameLayout.LayoutParams).bottomMargin = -bottom
        bar.requestLayout()
        body.requestLayout()
        for (v in listOfNotNull(scroll, lv)) v.setPadding(s, ui.dp(TOP), s, ui.dp(28) + bottom)
    }

    /** Uses a ListView as the page; rows get the same side margins as cards. */
    fun useList(v: ListView): ListView {
        lv = v
        body.removeAllViews()
        body.addView(v, FrameLayout.LayoutParams(-1, -1))
        v.divider = null
        v.clipToPadding = false
        v.isVerticalScrollBarEnabled = false
        v.setSelector(android.R.color.transparent)
        v.setPadding(0, ui.dp(TOP), 0, ui.dp(28))
        v.setOnScrollListener(object : AbsListView.OnScrollListener {
            override fun onScrollStateChanged(a: AbsListView, s: Int) {}
            override fun onScroll(a: AbsListView, first: Int, n: Int, total: Int) {
                val c = a.getChildAt(0)
                collapse(if (c == null) 0 else if (first == 0) a.paddingTop - c.top else ui.dp(400))
            }
        })
        return v
    }

    /** Title and bar for a page scrolled by [y] px. */
    private fun collapse(y: Int) {
        offset = y
        val f = (y.toFloat() / ui.dp(TOP - BAR)).coerceIn(0f, 1f)
        val e = EASE.getInterpolation(f)
        val x0 = side() + ui.dp(20f); val x1 = ui.dp(54f)
        val y0 = ui.dp(54f); val scale = 1f - (1f - SMALL / BIG) * e
        val y1 = ui.dp(28f) - name.height * (SMALL / BIG) / 2f
        name.scaleX = scale; name.scaleY = scale
        name.translationX = x0 + (x1 - x0) * e
        name.translationY = y0 + (y1 - y0) * e - (if (y < 0) y else 0)
        bar.alpha = f
    }

    private fun Ui.dp(v: Float) = v * ctx.resources.displayMetrics.density

    /** Icon button at the right end of the header. */
    fun action(icon: Int, desc: String, tint: Int = pal.fg, f: () -> Unit): ImageView =
        ui.icon(icon, 44, 11, tint, desc, f).also { actions.addView(it) }

    /** Text button at the right end of the header. */
    fun action(label: String, f: () -> Unit): TextView = ui.text(label, 14f, pal.accentText, bold = true).apply {
        gravity = Gravity.CENTER
        setPadding(ui.dp(12), 0, ui.dp(12), 0)
        background = ui.ripple(null, 10)
        setOnClickListener { f() }
        Motion.press(this)
        actions.addView(this, LinearLayout.LayoutParams(-2, ui.dp(40)))
    }

    /** The page's content rises in one block after the other. Only for the first build of a page. */
    fun enter(col: ViewGroup = list, dx: Int = 0) {
        if (!Motion.on) return
        for (i in 0 until minOf(col.childCount, 14)) col.getChildAt(i).apply {
            alpha = 0f
            translationY = if (dx == 0) ui.dp(14).toFloat() else 0f
            translationX = ui.dp(dx).toFloat()
            animate().alpha(1f).translationY(0f).translationX(0f).setStartDelay(i * 22L).setDuration(300).setInterpolator(Motion.decelerate).start()
        }
    }

    companion object {
        const val MAX_WIDTH = 640
        /** Height of the header at the top of the page and after scrolling, dp. */
        const val TOP = 108
        const val BAR = 56
        private const val FADE = 14
        private const val BIG = 30f
        private const val SMALL = 19f
        private val EASE = PathInterpolator(0.4f, 0f, 0.4f, 1f)

        /** Fixed colours of the icon tiles. */
        const val VIOLET = 0xFF8B5CF6.toInt()
        const val BLUE = 0xFF3B82F6.toInt()
        const val TEAL = 0xFF0D9488.toInt()
        const val SKY = 0xFF0284C7.toInt()
        const val ROSE = 0xFFE11D48.toInt()
        const val GREEN = 0xFF16A34A.toInt()
        const val AMBER = 0xFFD97706.toInt()
        const val INDIGO = 0xFF4F46E5.toInt()
        const val ORANGE = 0xFFEA580C.toInt()
        const val SLATE = 0xFF526074.toInt()
        const val WARN = 0xFFFF4D5E.toInt()
    }
}

/** Header behind the small title: the page colour, fading out over its last [fade] px. */
private class BarFill(private val page: Int, private val fade: Float) : Drawable() {
    private val p = Paint()
    override fun draw(c: Canvas) {
        val b = bounds
        val y = b.bottom - fade
        p.shader = null; p.color = page
        c.drawRect(b.left.toFloat(), b.top.toFloat(), b.right.toFloat(), y, p)
        p.shader = android.graphics.LinearGradient(0f, y, 0f, b.bottom.toFloat(), page, Glass.alpha(page, 0), Shader.TileMode.CLAMP)
        c.drawRect(b.left.toFloat(), y, b.right.toFloat(), b.bottom.toFloat(), p)
    }
    override fun setAlpha(a: Int) {}
    override fun setColorFilter(f: ColorFilter?) {}
    @Deprecated("Deprecated in Java") override fun getOpacity() = PixelFormat.TRANSLUCENT
}

/** Rounded square of [size] px inside an [inset] px margin (an InsetDrawable's padding would make the Switch grow it). */
private class Knob(private val color: Int, private val size: Int, private val inset: Float, private val radius: Float) : Drawable() {
    private val p = Paint(Paint.ANTI_ALIAS_FLAG)
    override fun getIntrinsicWidth() = size
    override fun getIntrinsicHeight() = size
    override fun draw(c: Canvas) {
        p.color = color
        val b = bounds
        c.drawRoundRect(b.left + inset, b.top + inset, b.right - inset, b.bottom - inset, radius, radius, p)
    }
    override fun setAlpha(a: Int) {}
    override fun setColorFilter(f: ColorFilter?) {}
    @Deprecated("Deprecated in Java") override fun getOpacity() = PixelFormat.TRANSLUCENT
}

/** Page colour with two soft accent glows at the top, over the whole window (system bars too). */
private class Glow(private val page: Int, private val pal: Palette) : Drawable() {
    private val p = Paint(Paint.ANTI_ALIAS_FLAG or Paint.DITHER_FLAG)
    private val k = when { pal.light -> 0x3C; page == 0xFF000000.toInt() -> 0x1C; else -> 0x30 }
    override fun draw(c: Canvas) {
        val b = bounds
        p.shader = null; p.color = page
        c.drawRect(b, p)
        val w = b.width().toFloat()
        val second = Glass.mix(pal.accent, 0xFF6D5DF6.toInt(), 0.55f)
        p.color = 0xFF000000.toInt()
        p.shader = RadialGradient(w * .05f, 0f, maxOf(1f, w * .85f), Glass.alpha(pal.accent, k), Glass.alpha(pal.accent, 0), Shader.TileMode.CLAMP)
        c.drawRect(b, p)
        p.shader = RadialGradient(w * 1.02f, w * .1f, maxOf(1f, w * .7f), Glass.alpha(second, k), Glass.alpha(second, 0), Shader.TileMode.CLAMP)
        c.drawRect(b, p)
    }
    override fun setAlpha(a: Int) {}
    override fun setColorFilter(f: ColorFilter?) {}
    @Deprecated("Deprecated in Java") override fun getOpacity() = PixelFormat.OPAQUE
}

// ------------------------------------------------------------ building blocks

/** Card fill. Pure black keeps its own card tone. */
fun Ui.cardBg(top: Boolean = true, bottom: Boolean = true): GradientDrawable = GradientDrawable().apply {
    setColor(pal.card)
    val r = dp(Ui.MAX_RADIUS).toFloat()
    cornerRadii = floatArrayOf(if (top) r else 0f, if (top) r else 0f, if (top) r else 0f, if (top) r else 0f,
        if (bottom) r else 0f, if (bottom) r else 0f, if (bottom) r else 0f, if (bottom) r else 0f)
}

/** White icon on a coloured tile, lit from the top. */
fun Ui.tile(icon: Int, color: Int, size: Int = 38, pad: Int = 9): ImageView = icon(icon, size, pad, 0xFFFFFFFF.toInt()).apply {
    background = GradientDrawable(GradientDrawable.Orientation.TL_BR, intArrayOf(Glass.mix(color, 0xFFFFFFFF.toInt(), .18f), color)).apply {
        cornerRadius = dp(Ui.MAX_RADIUS).toFloat()
    }
}

/** Letter tile of a site, the same colours as the shortcuts of the new tab page. */
fun Ui.siteTile(name: String, url: String, size: Int = 38, sp: Float = 16f): TextView = text(HomeArt.letter(name, url), sp, 0xFFFFFFFF.toInt(), bold = true).apply {
    gravity = Gravity.CENTER
    background = round(HomeArt.hue(url), Ui.MAX_RADIUS)
    layoutParams = LinearLayout.LayoutParams(dp(size), dp(size))
}

/** Search field of a page. */
fun Ui.searchField(hint: String, changed: (String) -> Unit): EditText = EditText(ctx).apply {
    this.hint = hint
    setSingleLine()
    textSize = 15f
    setTextColor(pal.fg)
    setHintTextColor(pal.dim)
    background = round(pal.card, Ui.MAX_RADIUS)
    imeOptions = android.view.inputmethod.EditorInfo.IME_ACTION_SEARCH
    val ic = ctx.getDrawable(R.drawable.ic_search)!!.mutate().apply { setTint(pal.dim); setBounds(0, 0, dp(20), dp(20)) }
    setCompoundDrawablesRelative(ic, null, null, null)
    compoundDrawablePadding = dp(12)
    setPadding(dp(14), 0, dp(14), 0)
    // The field may hold the focus without being used: no blinking cursor before a tap or a key.
    isCursorVisible = false
    setOnTouchListener { _, _ -> isCursorVisible = true; false }
    addTextChangedListener(object : TextWatcher {
        override fun beforeTextChanged(s: CharSequence?, a: Int, b: Int, c: Int) {}
        override fun onTextChanged(s: CharSequence?, a: Int, b: Int, c: Int) {}
        override fun afterTextChanged(s: Editable?) { isCursorVisible = true; changed(s.toString()) }
    })
}

/** Empty page: a large tinted icon, a line and a hint. */
fun Ui.emptyState(icon: Int, title: String, hint: String): LinearLayout = LinearLayout(ctx).apply {
    orientation = LinearLayout.VERTICAL
    gravity = Gravity.CENTER_HORIZONTAL
    setPadding(dp(36), dp(64), dp(36), dp(40))
    addView(FrameLayout(ctx).apply {
        addView(View(ctx).apply { background = round(tint(pal.accent, 0x1A), 10); rotation = -8f }, FrameLayout.LayoutParams(dp(76), dp(76), Gravity.CENTER))
        addView(icon(icon, 76, 20, pal.accentText).apply { background = round(tint(pal.accent, 0x26), 10) }, FrameLayout.LayoutParams(dp(76), dp(76), Gravity.CENTER))
    }, LinearLayout.LayoutParams(dp(100), dp(100)))
    addView(text(title, 18f, pal.fg, bold = true).apply { gravity = Gravity.CENTER; setPadding(0, dp(14), 0, dp(6)) })
    addView(text(hint, 14f, pal.dim).apply { gravity = Gravity.CENTER; setLineSpacing(0f, 1.15f) })
}

/** Ferrow's switch: rounded square thumb on an accent track. */
fun Ui.switch(on: Boolean) = Switch(ctx).apply {
    fun shape(color: Int, r: Int, w: Int, h: Int) = round(color, r).apply { setSize(dp(w), dp(h)) }
    fun states(on: Drawable, off: Drawable) = StateListDrawable().apply { addState(intArrayOf(android.R.attr.state_checked), on); addState(intArrayOf(), off) }
    fun knob(color: Int) = Knob(color, dp(28), dp(4).toFloat(), dp(6).toFloat())
    thumbTintList = null; trackTintList = null
    thumbDrawable = states(knob(0xFFFFFFFF.toInt()), knob(if (pal.light) 0xFFFFFFFF.toInt() else Glass.mix(pal.dim, 0xFFFFFFFF.toInt(), .25f)))
    trackDrawable = states(shape(pal.accent, 9, 50, 28), shape(if (pal.light) 0xFFC9CED6.toInt() else Glass.mix(pal.pill, pal.fg, .08f), 9, 50, 28))
    switchMinWidth = dp(50)
    showText = false
    splitTrack = false
    background = null
    isChecked = on
    isClickable = false
}

/** Options next to each other; the accent tile slides to the chosen one. */
class Segments(private val ui: Ui, private val options: List<Pair<String, String>>, current: String, private val set: (String) -> Unit) : FrameLayout(ui.ctx) {
    private val pal = ui.pal
    private val thumb = View(ui.ctx).apply {
        background = GradientDrawable(GradientDrawable.Orientation.TOP_BOTTOM, intArrayOf(Glass.mix(pal.accent, 0xFFFFFFFF.toInt(), .14f), pal.accent)).apply { cornerRadius = ui.dp(8).toFloat() }
    }
    private val row = LinearLayout(ui.ctx).apply { orientation = LinearLayout.HORIZONTAL }
    private var at = options.indexOfFirst { it.first == current }.coerceAtLeast(0)

    init {
        background = ui.round(if (pal.light) pal.pill else Glass.mix(pal.bg, pal.card, .35f), Ui.MAX_RADIUS)
        val p = ui.dp(3)
        setPadding(p, p, p, p)
        addView(thumb, LayoutParams(0, -1))
        addView(row, LayoutParams(-1, -1))
        options.forEachIndexed { i, o ->
            row.addView(ui.text(o.second, 13.5f, color(i), bold = true).apply {
                gravity = Gravity.CENTER
                setSingleLine(); ellipsize = TextUtils.TruncateAt.END
                setPadding(ui.dp(2), 0, ui.dp(2), 0)
                isSelected = i == at
                setOnClickListener { pick(i) }
            }, LinearLayout.LayoutParams(0, -1, 1f))
        }
    }

    private fun color(i: Int) = if (i == at) pal.onAccent else pal.dim

    /** Moves the tile without calling [set]. */
    fun select(key: String) { val i = options.indexOfFirst { it.first == key }; if (i >= 0 && i != at) move(i) }

    private fun pick(i: Int) {
        if (i == at) return
        move(i)
        // The tile arrives before the page may rebuild.
        postDelayed({ if (isAttachedToWindow && at == i) set(options[i].first) }, if (Motion.on) 170 else 0)
    }

    private fun move(i: Int) {
        at = i
        for (j in options.indices) (row.getChildAt(j) as TextView).apply {
            isSelected = j == i
            val to = color(j)
            Motion.color(currentTextColor, to, 180) { setTextColor(it) }
        }
        thumb.animate().translationX(slot() * i).setDuration(if (Motion.on) 260 else 0).setInterpolator(Motion.standard).start()
    }

    private fun slot() = (width - paddingLeft - paddingRight) / options.size.toFloat()

    override fun onMeasure(w: Int, h: Int) {
        super.onMeasure(w, h)
        val s = ((measuredWidth - paddingLeft - paddingRight) / options.size)
        thumb.measure(MeasureSpec.makeMeasureSpec(s, MeasureSpec.EXACTLY), MeasureSpec.makeMeasureSpec(measuredHeight - paddingTop - paddingBottom, MeasureSpec.EXACTLY))
    }

    override fun onLayout(ch: Boolean, l: Int, t: Int, r: Int, b: Int) {
        super.onLayout(ch, l, t, r, b)
        thumb.layout(paddingLeft, paddingTop, paddingLeft + thumb.measuredWidth, paddingTop + thumb.measuredHeight)
        if (ch) { thumb.animate().cancel(); thumb.translationX = slot() * at }
    }
}

/**
 * Builds cards of rows into a column: [section] starts a card (made when its first row comes), the row functions
 * add to it. With [query] set only rows whose text holds it are added (settings search).
 */
class Rows(private val ui: Ui, private val col: LinearLayout, private val query: String = "") {
    private val pal = ui.pal
    private var card: LinearLayout? = null
    private var title: String? = null
    /** Rows added so far. */
    var count = 0
        private set

    /** Starts a new card under [label] (null = no label). */
    fun section(label: String?) { card = null; title = label }

    private fun margins(top: Int) = LinearLayout.LayoutParams(-1, -2).apply { setMargins(ui.dp(16), ui.dp(top), ui.dp(16), 0) }

    private fun hit(vararg s: String?) = query.isEmpty() || s.any { it != null && it.contains(query, true) } || title?.contains(query, true) == true

    private fun target(): LinearLayout {
        card?.let { return it }
        title?.let { t -> col.addView(ui.text(t, 13.5f, pal.dim, bold = true).apply { setPadding(ui.dp(20), ui.dp(20), ui.dp(20), ui.dp(8)) }) }
        return LinearLayout(ui.ctx).apply {
            orientation = LinearLayout.VERTICAL
            background = ui.cardBg()
            clipToOutline = true
            col.addView(this, margins(if (title == null) 12 else 0))
            card = this
        }
    }

    /** Adds any view as a row of the current card, with a hairline above it when it is not the first. */
    fun add(v: View, lp: LinearLayout.LayoutParams = LinearLayout.LayoutParams(-1, -2), inset: Int = 16) {
        val c = target()
        if (c.childCount > 0) c.addView(View(ui.ctx).apply { setBackgroundColor(Glass.alpha(pal.fg, 0x12)) },
            LinearLayout.LayoutParams(-1, maxOf(1, ui.dp(1) / 2)).apply { marginStart = ui.dp(inset); marginEnd = ui.dp(16) })
        c.addView(v, lp)
        count++
    }

    /** Adds [v] between the cards, over the full card width. */
    fun free(v: View, top: Int = 12, height: Int = -2) {
        if (query.isNotEmpty()) return
        card = null; title = null
        col.addView(v, margins(top).apply { this.height = height })
    }

    /** Small explanation under or between cards. */
    fun note(text: String) {
        if (query.isNotEmpty()) return
        col.addView(ui.text(text, 13f, pal.dim).apply { setPadding(ui.dp(20), ui.dp(10), ui.dp(20), ui.dp(2)); setLineSpacing(0f, 1.12f) })
    }

    private fun texts(title: String, sub: String?, subColor: Int = pal.dim) = LinearLayout(ui.ctx).apply {
        orientation = LinearLayout.VERTICAL
        addView(ui.text(title, 15.5f))
        if (!sub.isNullOrBlank()) addView(ui.text(sub, 13f, subColor).apply { setPadding(0, ui.dp(2), 0, 0) })
    }

    /** A row: optional icon (a [Ui.tile] or any view), title, subtitle, optional end view. Null when the search hides it. */
    fun item(title: String, sub: String? = null, icon: View? = null, end: View? = null, danger: Boolean = false, onClick: (() -> Unit)? = null): LinearLayout? {
        if (!hit(title, sub)) return null
        val t = texts(title, sub)
        if (danger) (t.getChildAt(0) as TextView).setTextColor(Screen.WARN)
        val row = ui.row().apply {
            minimumHeight = ui.dp(58)
            setPadding(ui.dp(16), ui.dp(11), ui.dp(14), ui.dp(11))
            if (icon != null) addView(icon, (icon.layoutParams as? LinearLayout.LayoutParams ?: LinearLayout.LayoutParams(ui.dp(38), ui.dp(38))).apply { marginEnd = ui.dp(14) })
            addView(t, LinearLayout.LayoutParams(0, -2, 1f))
            if (end != null) addView(end, (end.layoutParams as? LinearLayout.LayoutParams ?: LinearLayout.LayoutParams(-2, -2)).apply { marginStart = ui.dp(12) })
            if (onClick != null) { background = ui.ripple(null, 0); setOnClickListener { onClick() } }
        }
        add(row, inset = if (icon != null) 68 else 16)
        return row
    }

    /** A row that opens something: a small arrow at the end, [value] before it. */
    fun link(title: String, sub: String? = null, icon: View? = null, value: String? = null, onClick: () -> Unit): LinearLayout? =
        item(title, sub, icon, ui.row().apply {
            if (value != null) addView(ui.text(value, 13.5f, pal.dim).apply { setSingleLine(); maxWidth = ui.dp(150); ellipsize = TextUtils.TruncateAt.END })
            addView(ui.icon(R.drawable.ic_down, 20, 0, Glass.alpha(pal.dim, 0xC0)).apply { rotation = -90f; (layoutParams as LinearLayout.LayoutParams).marginStart = ui.dp(4) })
        }, onClick = onClick)

    fun toggle(title: String, sub: String? = null, on: Boolean, icon: View? = null, set: (Boolean) -> Unit): LinearLayout? {
        val sw = ui.switch(on)
        return item(title, sub, icon, sw) { sw.isChecked = !sw.isChecked; set(sw.isChecked) }
    }

    /** Short options side by side under the title. */
    fun segments(title: String, options: List<Pair<String, String>>, current: String, sub: String? = null, set: (String) -> Unit) {
        if (!hit(title, sub, *options.map { it.second }.toTypedArray())) return
        add(LinearLayout(ui.ctx).apply {
            orientation = LinearLayout.VERTICAL
            setPadding(ui.dp(16), ui.dp(13), ui.dp(16), ui.dp(14))
            addView(texts(title, sub))
            addView(Segments(ui, options, current, set), LinearLayout.LayoutParams(-1, ui.dp(42)).apply { topMargin = ui.dp(10) })
        })
    }

    /** Long options: the current one at the end, a sheet with all of them on tap. */
    fun choice(title: String, options: List<Pair<String, String>>, current: String, sub: String? = null, set: (String) -> Unit) {
        link(title, sub, value = options.firstOrNull { it.first == current }?.second ?: current) {
            val sh = Sheet(ui)
            sh.title(title, sub)
            options.forEach { (k, label) ->
                val on = k == current
                sh.body.addView(ui.row().apply {
                    minimumHeight = ui.dp(50)
                    setPadding(ui.dp(14), 0, ui.dp(12), 0)
                    background = ui.ripple(ui.round(if (on) ui.tint(pal.accent, 0x2B) else pal.pill, 10), 10)
                    addView(ui.text(label, 15f, pal.fg, bold = on), LinearLayout.LayoutParams(0, -2, 1f))
                    if (on) addView(ui.icon(R.drawable.ic_home_check, 24, 1, pal.accentText))
                    contentDescription = label
                    isSelected = on
                    setOnClickListener { sh.dismiss(); if (!on) set(k) }
                }, LinearLayout.LayoutParams(-1, -2).apply { bottomMargin = ui.dp(8) })
            }
            sh.show()
        }
    }

    /** Colour tiles; the chosen one carries a check mark. */
    fun swatches(title: String, options: Map<String, Int>, current: String, set: (String) -> Unit) {
        if (!hit(title, "colour")) return
        val row = LinearLayout(ui.ctx).apply { orientation = LinearLayout.HORIZONTAL }
        options.forEach { (k, color) ->
            row.addView(FrameLayout(ui.ctx).apply {
                addView(ImageView(ui.ctx).apply {
                    background = GradientDrawable(GradientDrawable.Orientation.TL_BR, intArrayOf(Glass.mix(color, 0xFFFFFFFF.toInt(), .2f), color)).apply { cornerRadius = ui.dp(10).toFloat() }
                    if (k == current) { setImageResource(R.drawable.ic_home_check); imageTintList = ColorStateList.valueOf(Palette.on(color)); ui.dp(8).let { setPadding(it, it, it, it) } }
                    else { scaleX = .84f; scaleY = .84f }
                }, FrameLayout.LayoutParams(ui.dp(38), ui.dp(38), Gravity.CENTER))
                contentDescription = k.replaceFirstChar(Char::uppercase)
                isSelected = k == current
                setOnClickListener { if (k != current) set(k) }
                Motion.press(this, .88f)
            }, LinearLayout.LayoutParams(0, ui.dp(44), 1f))
        }
        add(LinearLayout(ui.ctx).apply {
            orientation = LinearLayout.VERTICAL
            setPadding(ui.dp(16), ui.dp(13), ui.dp(16), ui.dp(12))
            addView(texts(title, null))
            addView(row, LinearLayout.LayoutParams(-1, -2).apply { setMargins(-ui.dp(4), ui.dp(8), -ui.dp(4), 0) })
        })
    }

    /** Full-width button between the cards. */
    fun button(text: String, primary: Boolean = true, onClick: () -> Unit): TextView = ui.text(text, 15.5f, if (primary) pal.onAccent else pal.fg, bold = true).apply {
        gravity = Gravity.CENTER
        background = ui.ripple(ui.round(if (primary) pal.accent else pal.card, 10), 10)
        setOnClickListener { onClick() }
        Motion.press(this, .98f)
        free(this, height = ui.dp(50))
    }
}
