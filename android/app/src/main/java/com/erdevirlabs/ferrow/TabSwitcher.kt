package com.erdevirlabs.ferrow

import android.animation.ValueAnimator
import android.content.res.ColorStateList
import android.text.TextUtils
import android.view.Gravity
import android.view.MotionEvent
import android.view.VelocityTracker
import android.view.View
import android.view.ViewConfiguration
import android.view.animation.DecelerateInterpolator
import android.widget.FrameLayout
import android.widget.ImageView
import android.widget.LinearLayout
import kotlin.math.abs
import kotlin.math.roundToInt

/**
 * Full-screen tab manager in the style of the phone's recent apps screen: big page cards side by side,
 * earlier tabs stacked behind the focused card. Swipe sideways = browse, swipe a card up = close it,
 * tap = open, long-press = tab menu. Bottom: new tab, close all, more.
 */
class TabSwitcher(
    private val ui: Ui,
    private val host: TabHost,
    private val onMenu: (View) -> Unit,
    private val onCloseAll: () -> Unit,
    private val onHide: () -> Unit,
) {
    private val pal = ui.pal
    private val title = ui.text("", 18f, pal.fg, bold = true)
    private val deck = Deck()
    val view: FrameLayout

    init {
        val top = ui.row(title.apply { setPadding(ui.dp(20), 0, 0, 0) }).apply {
            title.layoutParams = LinearLayout.LayoutParams(0, -2, 1f)
            addView(ui.text("Done", 15f, pal.accent, bold = true).apply {
                setPadding(ui.dp(16), ui.dp(14), ui.dp(20), ui.dp(14))
                background = ui.ripple(null, 10)
                setOnClickListener { hide() }
            })
        }
        fun bottomButton(icon: Int, label: String, filled: Boolean, onClick: (View) -> Unit) = LinearLayout(ui.ctx).apply {
            orientation = LinearLayout.VERTICAL
            gravity = Gravity.CENTER_HORIZONTAL
            val tint = if (filled) pal.onAccent else pal.fg
            addView(ui.icon(icon, 52, 14, tint).apply {
                background = ui.round(if (filled) pal.accent else pal.pill, 10)
                isClickable = false
            })
            addView(ui.text(label, 12f, pal.dim).apply { setPadding(0, ui.dp(6), 0, 0) })
            background = ui.ripple(null, 10)
            setPadding(ui.dp(10), ui.dp(6), ui.dp(10), ui.dp(6))
            contentDescription = label
            setOnClickListener { onClick(this) }
        }
        val bottom = LinearLayout(ui.ctx).apply {
            orientation = LinearLayout.HORIZONTAL
            gravity = Gravity.CENTER
            setPadding(0, ui.dp(6), 0, ui.dp(14))
            addView(bottomButton(R.drawable.ic_add, "New tab", true) { host.openNewTab(); hide() })
            addView(bottomButton(R.drawable.ic_close, "Close all", false) { onCloseAll() },
                LinearLayout.LayoutParams(-2, -2).apply { setMargins(ui.dp(28), 0, ui.dp(28), 0) })
            addView(bottomButton(R.drawable.ic_more, "More", false) { v -> onMenu(v) })
        }
        val column = LinearLayout(ui.ctx).apply {
            orientation = LinearLayout.VERTICAL
            setBackgroundColor(pal.bg)
            addView(top, LinearLayout.LayoutParams(-1, ui.dp(56)))
            addView(deck, LinearLayout.LayoutParams(-1, 0, 1f))
            addView(bottom, LinearLayout.LayoutParams(-1, -2))
        }
        view = FrameLayout(ui.ctx).apply {
            addView(column, FrameLayout.LayoutParams(-1, -1))
            visibility = View.GONE
            isClickable = true // swallow touches meant for the page underneath
        }
    }

    val isShown get() = view.visibility == View.VISIBLE

    fun show() {
        deck.pos = host.active.toFloat()
        refresh()
        view.visibility = View.VISIBLE
    }

    fun hide() {
        if (view.visibility == View.GONE) return
        view.visibility = View.GONE
        onHide()
    }

    fun refresh() {
        title.text = if (host.tabs.size == 1) "1 tab" else "${host.tabs.size} tabs"
        deck.rebuild()
    }

    private fun card(t: Tab, isActive: Boolean): View {
        val icon = ImageView(ui.ctx).apply {
            val b = t.icon
            if (b != null) setImageBitmap(b) else { setImageResource(R.drawable.ic_globe); imageTintList = ColorStateList.valueOf(pal.dim) }
        }
        val label = ui.text(t.label(host.homeUrl), 14f, pal.fg, bold = true).apply { setSingleLine(); ellipsize = TextUtils.TruncateAt.END }
        val header = ui.row().apply {
            addView(icon, LinearLayout.LayoutParams(ui.dp(22), ui.dp(22)).apply { setMargins(ui.dp(4), 0, ui.dp(8), 0) })
            addView(label, LinearLayout.LayoutParams(0, -2, 1f))
            addView(ui.icon(R.drawable.ic_close, 36, 9, pal.dim, "Close tab") { deck.closeCard(t) })
        }
        val thumb = TopCropImageView(ui.ctx).apply { setBackgroundColor(if (pal.light) 0xFFF6F7F9.toInt() else 0xFF2A2E35.toInt()) }
        thumb.show(t.thumb)
        val frame = FrameLayout(ui.ctx).apply {
            background = ui.round(pal.card, 10, if (isActive) 2 else 1, if (isActive) pal.accent else pal.stroke)
            clipToOutline = true
            val pad = ui.dp(if (isActive) 2 else 1)
            setPadding(pad, pad, pad, pad)
            addView(thumb, FrameLayout.LayoutParams(-1, -1))
            if (t.thumb == null) addView(ui.text(Prefs.host(t.url).ifBlank { "New tab" }, 15f, pal.dim).apply {
                gravity = Gravity.CENTER
            }, FrameLayout.LayoutParams(-1, -1))
            if (t.view == null && !isActive) addView(ui.text("sleeping", 11f, pal.dim).apply {
                setPadding(ui.dp(7), ui.dp(3), ui.dp(7), ui.dp(3))
                background = ui.round(pal.bar, 6)
            }, FrameLayout.LayoutParams(-2, -2, Gravity.BOTTOM or Gravity.END).apply { setMargins(0, 0, ui.dp(8), ui.dp(8)) })
        }
        return LinearLayout(ui.ctx).apply {
            orientation = LinearLayout.VERTICAL
            addView(header, LinearLayout.LayoutParams(-1, ui.dp(44)))
            addView(frame, LinearLayout.LayoutParams(-1, 0, 1f))
            contentDescription = "Tab card: " + t.label(host.homeUrl)
            tag = t
            setOnClickListener { host.switchTo(host.tabs.indexOf(t)); hide() }
            setOnLongClickListener { v -> host.tabMenu(host.tabs.indexOf(t), v); true }
        }
    }

    /**
     * The card row. [pos] is the focused card index (fractional while moving). Cards right of it lie side by
     * side; cards left of it slide under the focused one, smaller, like the recent apps stack.
     */
    private inner class Deck : FrameLayout(ui.ctx) {
        var pos = 0f
        private val cards = ArrayList<View>()
        private val slop = ViewConfiguration.get(ui.ctx).scaledTouchSlop
        private val minFling = ViewConfiguration.get(ui.ctx).scaledMinimumFlingVelocity
        private var downX = 0f
        private var downY = 0f
        private var startPos = 0f
        private var mode = 0 // 0 none, 1 browse, 2 dismiss
        private var target: View? = null
        private var vt: VelocityTracker? = null
        private var anim: ValueAnimator? = null

        init { clipChildren = false; clipToPadding = false }

        private val cardW get() = (width * 0.74f).roundToInt()
        private val step get() = cardW + ui.dp(18)

        fun rebuild() {
            removeAllViews(); cards.clear()
            host.tabs.forEachIndexed { i, t ->
                val c = card(t, i == host.active)
                cards.add(c)
                addView(c) // later tabs on top, so the earlier ones stack underneath
            }
            pos = pos.coerceIn(0f, maxOf(0, cards.size - 1).toFloat())
            requestLayout()
            post { place() }
        }

        override fun onMeasure(w: Int, h: Int) {
            super.onMeasure(w, h)
            val cw = (MeasureSpec.getSize(w) * 0.74f).roundToInt()
            val avail = MeasureSpec.getSize(h) - ui.dp(16)
            val screen = resources.displayMetrics
            val ch = minOf(avail, ui.dp(44) + (cw * screen.heightPixels.toFloat() / screen.widthPixels * 0.8f).roundToInt())
            cards.forEach { it.measure(MeasureSpec.makeMeasureSpec(cw, MeasureSpec.EXACTLY), MeasureSpec.makeMeasureSpec(ch, MeasureSpec.EXACTLY)) }
        }

        override fun onLayout(changed: Boolean, l: Int, t: Int, r: Int, b: Int) {
            cards.forEach { c ->
                val top = (height - c.measuredHeight) / 2
                c.layout(0, top, c.measuredWidth, top + c.measuredHeight)
            }
            place()
        }

        /** Puts every card at its spot for [pos]. */
        fun place() {
            if (width == 0) return
            val left0 = (width - cardW) / 2f
            cards.forEachIndexed { i, c ->
                val d = i - pos
                if (d >= 0) {
                    c.translationX = left0 + d * step
                    c.scaleX = 1f; c.scaleY = 1f
                    c.alpha = if (c === target && mode == 2) c.alpha else 1f
                } else {
                    // Earlier tabs: peek out to the left, a bit smaller each.
                    val k = (-d).coerceAtMost(4f)
                    c.translationX = left0 - k * cardW * 0.16f
                    val s = 1f - k * 0.05f
                    c.scaleX = s; c.scaleY = s
                    c.alpha = if (-d > 3.5f) 0f else 1f
                }
                // Only the focused card and the ones to its right show their title row.
                (c as? android.view.ViewGroup)?.getChildAt(0)?.alpha = if (d >= 0) 1f else (1f + d * 2f).coerceIn(0f, 1f)
                c.visibility = if (c.translationX > width || c.alpha == 0f) View.INVISIBLE else View.VISIBLE
            }
        }

        private fun cardAt(x: Float, y: Float): View? {
            for (i in cards.indices.reversed()) {
                val c = cards[i]
                if (c.visibility != View.VISIBLE) continue
                val l = c.x; val tp = c.y
                if (x >= l && x <= l + c.width && y >= tp && y <= tp + c.height) return c
            }
            return null
        }

        override fun onInterceptTouchEvent(e: MotionEvent): Boolean {
            when (e.actionMasked) {
                MotionEvent.ACTION_DOWN -> {
                    anim?.cancel()
                    downX = e.x; downY = e.y; startPos = pos; mode = 0
                    target = cardAt(e.x, e.y)
                    vt?.recycle(); vt = VelocityTracker.obtain()
                    vt?.addMovement(e)
                }
                MotionEvent.ACTION_MOVE -> {
                    vt?.addMovement(e)
                    val dx = e.x - downX; val dy = e.y - downY
                    if (abs(dx) > slop && abs(dx) > abs(dy)) { mode = 1; return true }
                    if (-dy > slop && abs(dy) > abs(dx) && target != null) { mode = 2; return true }
                }
            }
            return false
        }

        override fun onTouchEvent(e: MotionEvent): Boolean {
            vt?.addMovement(e)
            when (e.actionMasked) {
                MotionEvent.ACTION_DOWN -> { downX = e.x; downY = e.y; startPos = pos; anim?.cancel(); return true }
                MotionEvent.ACTION_MOVE -> {
                    if (mode == 0) {
                        if (abs(e.x - downX) > slop) mode = 1 else return true
                    }
                    if (mode == 1) {
                        pos = (startPos - (e.x - downX) / step).coerceIn(-0.3f, cards.size - 0.7f)
                        place()
                    } else if (mode == 2) {
                        val c = target ?: return true
                        val dy = (e.y - downY).coerceAtMost(0f)
                        c.translationY = dy
                        c.alpha = 1f - (-dy / c.height).coerceAtMost(0.9f)
                    }
                }
                MotionEvent.ACTION_UP, MotionEvent.ACTION_CANCEL -> {
                    vt?.computeCurrentVelocity(1000)
                    val vx = vt?.xVelocity ?: 0f
                    val vy = vt?.yVelocity ?: 0f
                    vt?.recycle(); vt = null
                    if (mode == 1) {
                        var to = pos.roundToInt().toFloat()
                        if (abs(vx) > minFling * 4) to = if (vx < 0) kotlin.math.ceil(pos) else kotlin.math.floor(pos)
                        if (abs(vx) > ui.dp(2500)) to += if (vx < 0) 1f else -1f
                        settle(to.coerceIn(0f, maxOf(0, cards.size - 1).toFloat()))
                    } else if (mode == 2) {
                        val c = target
                        if (c != null) {
                            val far = -c.translationY > c.height * 0.25f || (vy < -minFling * 6 && e.actionMasked == MotionEvent.ACTION_UP)
                            if (far) closeCard(c.tag as Tab) else c.animate().translationY(0f).alpha(1f).setDuration(160).start()
                        }
                    }
                    mode = 0; target = null
                }
            }
            return true
        }

        private fun settle(to: Float) {
            anim?.cancel()
            anim = ValueAnimator.ofFloat(pos, to).apply {
                duration = 220
                interpolator = DecelerateInterpolator()
                addUpdateListener { pos = it.animatedValue as Float; place() }
                start()
            }
        }

        /** Card flies up, then the tab closes (the browser offers undo). */
        fun closeCard(t: Tab) {
            val c = cards.firstOrNull { it.tag === t } ?: return
            c.animate().translationY(-c.height.toFloat()).alpha(0f).setDuration(160).withEndAction {
                val i = host.tabs.indexOf(t)
                if (i < 0) return@withEndAction
                if (i < pos) pos -= 1f
                host.closeTab(i)
                refresh()
            }.start()
        }
    }
}
