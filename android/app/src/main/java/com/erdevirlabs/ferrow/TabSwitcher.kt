package com.erdevirlabs.ferrow

import android.animation.ValueAnimator
import android.content.res.ColorStateList
import android.graphics.Bitmap
import android.text.TextUtils
import android.view.Gravity
import android.view.HapticFeedbackConstants
import android.view.MotionEvent
import android.view.VelocityTracker
import android.view.View
import android.view.ViewConfiguration
import android.view.animation.DecelerateInterpolator
import android.view.animation.OvershootInterpolator
import android.widget.FrameLayout
import android.widget.ImageView
import android.widget.LinearLayout
import kotlin.math.abs
import kotlin.math.roundToInt

/**
 * Full-screen tab manager in the style of the phone's recent apps screen: big page cards side by side,
 * earlier tabs stacked behind the focused card. Swipe sideways = browse, swipe a card up = close it,
 * tap = open, long-press = lock/unlock (a locked tab cannot be closed), ⋮ = tab menu. Bottom: new tab, close all, more.
 */
class TabSwitcher(
    private val ui: Ui,
    private val host: TabHost,
    private val onMenu: (View) -> Unit,
    private val onCloseAll: () -> Unit,
    private val onHide: () -> Unit,
    /** Incognito window? Then the switch chip leads to normal tabs, otherwise to incognito. */
    private val incognito: Boolean = false,
    /** Brings the other window (normal / incognito) to the front; null = no chip (incognito not supported). */
    private val onSwitchProfile: (() -> Unit)? = null,
) {
    private val pal = ui.pal
    private val title = ui.text("", 18f, pal.fg, bold = true)
    private val deck = Deck()
    private lateinit var topBar: View
    private lateinit var bottomBar: View
    private var hiding = false
    private lateinit var glass: View
    /** The browser behind the manager; blurred while it is open (Android 12+). */
    var backdrop: View? = null
    val view: FrameLayout

    init {
        val top = ui.row(title.apply { setPadding(ui.dp(20), 0, 0, 0) }).apply {
            title.layoutParams = LinearLayout.LayoutParams(0, -2, 1f)
            onSwitchProfile?.let { go ->
                val label = if (incognito) "Normal tabs" else "Incognito"
                addView(ui.row(
                    ui.icon(if (incognito) R.drawable.ic_tabs else R.drawable.ic_incognito, 22, 2, pal.accentText),
                    ui.text(label, 13.5f, pal.fg, bold = true).apply { setPadding(ui.dp(6), 0, 0, 0) },
                ).apply {
                    setPadding(ui.dp(10), ui.dp(6), ui.dp(12), ui.dp(6))
                    background = ui.round(pal.pill, 10)
                    contentDescription = if (incognito) "Switch to normal tabs" else "Switch to incognito tabs"
                    setOnClickListener { go() }
                }, LinearLayout.LayoutParams(-2, -2))
            }
            addView(ui.text("Done", 15f, pal.accentText, bold = true).apply {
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
            Motion.press(this)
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
        topBar = top; bottomBar = bottom
        val column = LinearLayout(ui.ctx).apply {
            orientation = LinearLayout.VERTICAL
            // Glass over the blurred page; nearly solid where nothing blurs behind it.
            background = Glass.surface(ui, pal.bg, 0, opacity = when {
                !Glass.blurs -> 0xF7
                pal.bg == 0xFF000000.toInt() -> 0xD4
                else -> 0xBC
            })
            addView(top, LinearLayout.LayoutParams(-1, ui.dp(56)))
            addView(deck, LinearLayout.LayoutParams(-1, 0, 1f))
            addView(bottom, LinearLayout.LayoutParams(-1, -2))
        }
        glass = column
        view = FrameLayout(ui.ctx).apply {
            addView(column, FrameLayout.LayoutParams(-1, -1))
            visibility = View.GONE
            isClickable = true // swallow touches meant for the page underneath
        }
    }

    val isShown get() = view.visibility == View.VISIBLE

    /** The backdrop is blurred by this manager right now. */
    private var blurred = false

    private fun blur(on: Boolean, animate: Boolean = true) {
        if (blurred != on) { blurred = on; Glass.hold(backdrop, on, animate = animate) }
    }

    fun show() {
        val again = hiding
        val open = isShown && !hiding
        hiding = false
        if (!again) deck.pos = host.active.toFloat()
        view.animate().cancel(); deck.animate().cancel()
        view.visibility = View.VISIBLE
        if (again) deck.settleCards()
        refresh()
        blur(true)
        if (!Motion.on) { view.alpha = 1f; deck.scaleX = 1f; deck.scaleY = 1f; deck.alpha = 1f; glass.alpha = 1f; return }
        if (open) return
        if (again) {
            // Opened again while it was closing: turn around from here.
            view.animate().alpha(1f).setDuration(Motion.FAST).setInterpolator(Motion.standard).withEndAction(null).start()
            deck.animate().scaleX(1f).scaleY(1f).alpha(1f).setDuration(Motion.MID).setInterpolator(Motion.enter).start()
            return
        }
        view.alpha = 1f
        // The page shrinks into its card: the deck zooms out from full-screen size while the glass and blur fade in.
        val zoom = 1f / 0.74f
        deck.scaleX = zoom; deck.scaleY = zoom; deck.alpha = 0f
        deck.animate().scaleX(1f).scaleY(1f).alpha(1f).setDuration(380).setInterpolator(Motion.enter).start()
        glass.alpha = 0f
        glass.animate().alpha(1f).setDuration(220).setInterpolator(Motion.standard).start()
        topBar.translationY = -ui.dp(24).toFloat(); topBar.alpha = 0f
        topBar.animate().translationY(0f).alpha(1f).setDuration(360).setStartDelay(60).setInterpolator(Motion.spring).start()
        bottomBar.translationY = ui.dp(40).toFloat(); bottomBar.alpha = 0f
        bottomBar.animate().translationY(0f).alpha(1f).setDuration(400).setStartDelay(60).setInterpolator(Motion.spring).start()
    }

    /** Zooms the deck back toward the page while the glass and blur fade; [animated] false hides at once. */
    fun hide(animated: Boolean = true) {
        if (view.visibility == View.GONE || hiding) return
        blur(false, animated)
        if (!animated || !Motion.on) { hidden(); return }
        hiding = true
        deck.animate().scaleX(1.16f).scaleY(1.16f).setDuration(220).setInterpolator(Motion.exit).start()
        view.animate().alpha(0f).setDuration(220).setInterpolator(Motion.standard).withEndAction { hidden() }.start()
    }

    private fun hidden() {
        hiding = false
        view.visibility = View.GONE
        view.alpha = 1f
        deck.scaleX = 1f; deck.scaleY = 1f
        deck.clear() // the cards hold the page pictures
        onHide()
    }

    /** Opens a tab: its card grows toward full screen while the manager fades. */
    private fun open(t: Tab, card: View) {
        val i = host.tabs.indexOf(t)
        if (hiding || i < 0 || deck.leaves(t)) return
        host.switchTo(i)
        card.bringToFront()
        deck.opening = card
        // The card grows back to full screen (1 / card width share) while the manager fades.
        card.animate().scaleX(1.35f).scaleY(1.35f).setDuration(Motion.MID).setInterpolator(Motion.standard).start()
        hide()
    }

    /** Brings the cards in line with the tabs; cards that stay are kept and only updated. */
    fun refresh() {
        if (isShown) deck.sync()
    }

    /** The page picture of [t] was loaded: it fades in on its own card, nothing else changes. */
    fun thumbLoaded(t: Tab) { deck.card(t)?.showThumb() }

    /** One tab: title row and page picture. Kept while the tab is open; [bind] brings it up to date. */
    private inner class Card(val t: Tab) {
        private var shownIcon: Bitmap? = null
        private var bound = false
        private var locked = false
        private val icon = ImageView(ui.ctx)
        private val label = ui.text("", 14f, pal.fg, bold = true).apply { setSingleLine(); ellipsize = TextUtils.TruncateAt.END }
        private val end = ui.icon(R.drawable.ic_close, 36, 9, pal.dim) {
            val i = host.tabs.indexOf(t)
            if (i >= 0) { if (t.locked) host.toggleLock(i) else deck.closeCard(t) }
        }
        val header = ui.row().apply {
            addView(icon, LinearLayout.LayoutParams(ui.dp(22), ui.dp(22)).apply { setMargins(ui.dp(4), 0, ui.dp(8), 0) })
            addView(label, LinearLayout.LayoutParams(0, -2, 1f))
            val more = ui.icon(R.drawable.ic_more, 32, 8, pal.dim, "Tab menu")
            more.setOnClickListener { val i = host.tabs.indexOf(t); if (i >= 0 && !deck.leaves(t)) host.tabMenu(i, more) }
            more.background = ui.ripple(null, 10)
            addView(more)
            addView(end)
        }
        private val thumb = TopCropImageView(ui.ctx).apply { setBackgroundColor(if (pal.light) 0xFFF6F7F9.toInt() else 0xFF2A2E35.toInt()) }
        /** Site name on a card without a picture yet. */
        private val name = ui.text("", 15f, pal.dim).apply { gravity = Gravity.CENTER }
        private val sleeping = ui.text("sleeping", 11f, pal.dim).apply {
            setPadding(ui.dp(7), ui.dp(3), ui.dp(7), ui.dp(3))
            background = ui.round(pal.bar, 6)
        }
        private val lock = ui.row(ui.icon(R.drawable.ic_lock, 18, 2, pal.onAccent), ui.text("Locked", 11f, pal.onAccent, bold = true)).apply {
            setPadding(ui.dp(5), ui.dp(3), ui.dp(9), ui.dp(3))
            background = ui.round(pal.accent, 6)
        }
        private val frame = FrameLayout(ui.ctx).apply {
            // No outline (owner): the page preview fills the rounded card edge to edge.
            background = ui.round(if (pal.light) 0xFFF6F7F9.toInt() else 0xFF2A2E35.toInt(), 10)
            clipToOutline = true
            addView(name, FrameLayout.LayoutParams(-1, -1))
            addView(thumb, FrameLayout.LayoutParams(-1, -1))
            addView(sleeping, FrameLayout.LayoutParams(-2, -2, Gravity.BOTTOM or Gravity.END).apply { setMargins(0, 0, ui.dp(8), ui.dp(8)) })
            addView(lock, FrameLayout.LayoutParams(-2, -2, Gravity.BOTTOM or Gravity.START).apply { setMargins(ui.dp(8), 0, 0, ui.dp(8)) })
        }
        private var pic: Bitmap? = null
        val root = LinearLayout(ui.ctx).apply {
            orientation = LinearLayout.VERTICAL
            addView(header, LinearLayout.LayoutParams(-1, ui.dp(44)))
            addView(frame, LinearLayout.LayoutParams(-1, 0, 1f))
            tag = t
            setOnClickListener { v -> open(t, v) }
            setOnLongClickListener { v ->
                if (deck.leaves(t)) return@setOnLongClickListener true
                v.performHapticFeedback(HapticFeedbackConstants.LONG_PRESS)
                v.animate().scaleX(0.95f).scaleY(0.95f).setDuration(90).setInterpolator(Motion.standard).withEndAction {
                    v.animate().scaleX(1f).scaleY(1f).setDuration(220).setInterpolator(OvershootInterpolator(2f)).withEndAction(null).start()
                    host.toggleLock(host.tabs.indexOf(t))
                }.start()
                true
            }
        }

        init {
            thumb.visibility = View.GONE; sleeping.visibility = View.GONE; lock.visibility = View.GONE
            showThumb(fade = false)
        }

        fun showThumb(fade: Boolean = true) {
            val b = t.thumb ?: return
            if (b === pic) return
            val first = pic == null
            pic = b
            thumb.show(b)
            if (first && fade) Motion.fade(thumb, true) else if (first) thumb.visibility = View.VISIBLE
        }

        fun bind(isActive: Boolean) {
            val text = t.label(host.homeUrl)
            if (label.text.toString() != text) { label.text = text; root.contentDescription = "Tab card: $text" }
            if (!bound || shownIcon !== t.icon) {
                shownIcon = t.icon
                val b = t.icon
                if (b != null) { icon.setImageBitmap(b); icon.imageTintList = null } else { icon.setImageResource(R.drawable.ic_globe); icon.imageTintList = ColorStateList.valueOf(pal.dim) }
            }
            val site = Prefs.host(t.url).ifBlank { "New tab" }
            if (name.text.toString() != site) name.text = site
            showThumb()
            if (!bound || locked != t.locked) {
                locked = t.locked
                end.setImageResource(if (t.locked) R.drawable.ic_lock else R.drawable.ic_close)
                end.imageTintList = ColorStateList.valueOf(if (t.locked) pal.accentText else pal.dim)
                end.contentDescription = if (t.locked) "Locked, tap to unlock" else "Close tab"
            }
            Motion.fade(lock, t.locked)
            Motion.fade(sleeping, t.view == null && !isActive)
            bound = true
        }
    }

    /** Where a card was, or how far that is from its new place: x, scale, alpha and alpha of its title row. */
    private class Shift(val x: Float, val s: Float, val a: Float, val h: Float)

    /**
     * The card row. [pos] is the focused card index (fractional while moving). Cards right of it lie side by
     * side; cards left of it slide under the focused one, smaller, like the recent apps stack.
     */
    private inner class Deck : FrameLayout(ui.ctx) {
        var pos = 0f
        /** Cards of the open tabs, in tab order. Cards on their way out are still children, but not in here. */
        private val cards = ArrayList<View>()
        private val byTab = HashMap<Tab, Card>()
        /** Tabs whose card flies away; the browser closes them when it is gone. */
        private val closing = LinkedHashSet<Tab>()
        private val slop = ViewConfiguration.get(ui.ctx).scaledTouchSlop
        private val minFling = ViewConfiguration.get(ui.ctx).scaledMinimumFlingVelocity
        private var downX = 0f
        private var downY = 0f
        private var startPos = 0f
        private var mode = 0 // 0 none, 1 browse, 2 dismiss
        private var target: View? = null
        private var vt: VelocityTracker? = null
        private var anim: ValueAnimator? = null
        /** After a change the cards glide from where they were: [Shift] from the new place, faded out by [shiftF]. */
        private val shift = HashMap<View, Shift>()
        private var shiftF = 1f
        private var glide: ValueAnimator? = null
        /** The deck shows cards already: later changes are animated. */
        private var filled = false
        /** The card that grows toward the page after a tap. */
        var opening: View? = null

        init { clipChildren = false; clipToPadding = false }

        private val cardW get() = (width * 0.74f).roundToInt()
        private val step get() = cardW + ui.dp(18)

        fun card(t: Tab) = byTab[t]
        fun leaves(t: Tab) = t in closing

        /** Cards for the tabs as they are now: kept ones move to their place, new ones fade in, closed ones fly away. */
        fun sync() {
            val tabs = host.tabs.filter { it !in closing }
            count(tabs.size)
            val same = cards.size == tabs.size && tabs.indices.all { cards[it].tag === tabs[it] }
            if (!same) {
                val move = Motion.on && isShown && width > 0 && filled
                val old = cards.associateWith { Shift(it.translationX, it.scaleX, it.alpha, header(it)?.alpha ?: 1f) }
                val at = pos.roundToInt()
                val focus = cards.getOrNull(at)
                for (c in cards.filter { it.tag !in tabs }) { byTab.remove(c.tag as Tab); flyOut(c, move) {} }
                cards.clear()
                tabs.forEach { t ->
                    val c = byTab.getOrPut(t) { Card(t) }.root
                    if (c.parent == null) addView(c)
                    cards.add(c)
                }
                // The focused card stays the focused card; when it is gone the next one takes its place.
                val now = cards.indexOf(focus)
                val by = if (now >= 0) now - at else 0
                pos = (pos + by).coerceIn(0f, maxOf(0, cards.size - 1).toFloat())
                startPos += by
                if (mode == 0 && anim?.isRunning == true || mode == 0 && pos != pos.roundToInt().toFloat()) settle(pos.roundToInt().toFloat())
                if (move) glideFrom(old) else { stopGlide(); place() }
            }
            // Later tabs on top, so the earlier ones stack underneath.
            if (opening == null && (0 until childCount).map { getChildAt(it) }.filter { it in cards } != cards) cards.toList().forEach { it.bringToFront() }
            filled = true
            tabs.forEach { byTab[it]?.bind(host.tabs.getOrNull(host.active) === it) }
        }

        private fun count(n: Int) { title.text = if (n == 1) "1 tab" else "$n tabs" }

        /** Drops every card (manager closed); a card still on its way out closes its tab now. */
        fun clear() {
            val late = closing.toList()
            closing.clear()
            anim?.cancel(); stopGlide()
            for (i in 0 until childCount) getChildAt(i).animate().cancel()
            removeAllViews(); cards.clear(); byTab.clear()
            target = null; mode = 0; opening = null; filled = false
            late.forEach { t -> host.tabs.indexOf(t).let { if (it >= 0) host.closeTab(it) } }
        }

        /** Cards moved by hand or grown toward the page go back to their place (manager opened again while closing). */
        fun settleCards() {
            cards.forEach { it.animate().cancel(); if (it.translationY != 0f) it.animate().translationY(0f).alpha(1f).setDuration(Motion.FAST).start() }
            opening?.let { c -> c.animate().scaleX(1f).scaleY(1f).setDuration(Motion.FAST).setInterpolator(Motion.standard).withEndAction { opening = null; sync() }.start() }
            place()
        }

        private fun header(c: View) = (c as? android.view.ViewGroup)?.getChildAt(0)

        override fun onMeasure(w: Int, h: Int) {
            setMeasuredDimension(MeasureSpec.getSize(w), MeasureSpec.getSize(h))
            val cw = (MeasureSpec.getSize(w) * 0.74f).roundToInt()
            val avail = MeasureSpec.getSize(h) - ui.dp(16)
            val screen = resources.displayMetrics
            val ch = minOf(avail, ui.dp(44) + (cw * screen.heightPixels.toFloat() / screen.widthPixels * 0.8f).roundToInt())
            for (i in 0 until childCount) getChildAt(i).measure(MeasureSpec.makeMeasureSpec(cw, MeasureSpec.EXACTLY), MeasureSpec.makeMeasureSpec(maxOf(0, ch), MeasureSpec.EXACTLY))
        }

        override fun onLayout(changed: Boolean, l: Int, t: Int, r: Int, b: Int) {
            for (i in 0 until childCount) getChildAt(i).let { c ->
                val top = (height - c.measuredHeight) / 2
                c.layout(0, top, c.measuredWidth, top + c.measuredHeight)
            }
            place()
        }

        /** Puts every card at its spot for [pos]. Sets translations only, so it is right before the next layout too. */
        fun place() {
            if (width == 0) return
            val left0 = (width - cardW) / 2f
            cards.forEachIndexed { i, c ->
                val d = i - pos
                var x: Float; var s = 1f; var a = 1f
                if (d >= 0) x = left0 + d * step
                else {
                    // Earlier tabs: peek out to the left, a bit smaller each.
                    val k = (-d).coerceAtMost(4f)
                    x = left0 - k * cardW * 0.16f
                    s = 1f - k * 0.05f
                    if (-d > 3.5f) a = 0f
                }
                // Only the focused card and the ones to its right show their title row.
                var h = if (d >= 0) 1f else (1f + d * 2f).coerceIn(0f, 1f)
                shift[c]?.let { o -> val k = 1f - shiftF; x += o.x * k; s += o.s * k; a += o.a * k; h += o.h * k }
                c.translationX = x
                if (c !== opening) { c.scaleX = s; c.scaleY = s }
                // A card pulled up (or springing back) has its own alpha.
                if (!(c === target && mode == 2) && c.translationY == 0f) c.alpha = a.coerceIn(0f, 1f)
                header(c)?.alpha = h.coerceIn(0f, 1f)
                c.visibility = if (c.translationX > width || c.alpha == 0f && a <= 0f && shift[c] == null) View.INVISIBLE else View.VISIBLE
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
                        pos = (startPos - (e.x - downX) / step).coerceIn(-0.3f, maxOf(0.3f, cards.size - 0.7f)) // no card at all while the last one flies away
                        place()
                    } else if (mode == 2) {
                        val c = target ?: return true
                        // A locked card only stretches a little (rubber band) and springs back.
                        val raw = (e.y - downY).coerceAtMost(0f)
                        val dy = if ((c.tag as Tab).locked) raw * 0.25f else raw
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
                            val t = c.tag as Tab
                            val far = -c.translationY > c.height * 0.25f || (vy < -minFling * 6 && e.actionMasked == MotionEvent.ACTION_UP)
                            if (t.locked && (far || -c.translationY > c.height * 0.05f)) host.closeTab(host.tabs.indexOf(t)) // explains the lock
                            if (far && !t.locked) closeCard(t)
                            else c.animate().translationY(0f).alpha(1f).setDuration(380).setInterpolator(Motion.spring).start()
                        }
                    }
                    else if (pos != pos.roundToInt().toFloat() && cards.isNotEmpty()) settle(pos.roundToInt().coerceIn(0, cards.size - 1).toFloat()) // a touch stopped it half way
                    mode = 0; target = null
                }
            }
            return true
        }

        private fun settle(to: Float) {
            anim?.cancel()
            if (!Motion.on) { pos = to; place(); return }
            anim = ValueAnimator.ofFloat(pos, to).apply {
                duration = (180 + 90 * abs(to - pos)).toLong().coerceAtMost(360)
                interpolator = DecelerateInterpolator(1.6f)
                addUpdateListener { pos = it.animatedValue as Float; place() }
                start()
            }
        }

        /** The card flies up while its neighbours close the gap; then the browser closes the tab. */
        fun closeCard(t: Tab) {
            if (t in closing) return
            val i = host.tabs.indexOf(t)
            if (i < 0) return
            val c = byTab[t]?.root
            if (t.locked || c == null || !Motion.on) { host.closeTab(i); return } // a locked tab is refused there, with a message
            closing.add(t)
            val at = cards.indexOf(c)
            byTab.remove(t); cards.remove(c)
            val old = cards.associateWith { Shift(it.translationX, it.scaleX, it.alpha, header(it)?.alpha ?: 1f) }
            if (at < pos || pos > cards.size - 1) pos = (pos - 1f).coerceIn(0f, maxOf(0, cards.size - 1).toFloat())
            flyOut(c, true) {
                // Still marked as closing: the browser's own refresh in closeTab leaves this card alone.
                host.tabs.indexOf(t).let { if (it >= 0) host.closeTab(it) }
                closing.remove(t)
                refresh()
            }
            count(cards.size)
            glideFrom(old)
            if (pos != pos.roundToInt().toFloat()) settle(pos.roundToInt().toFloat())
        }

        private fun flyOut(c: View, move: Boolean, then: () -> Unit) {
            c.animate().cancel()
            c.isClickable = false; c.isLongClickable = false
            if (!move || c.visibility != View.VISIBLE) { removeView(c); then(); return }
            c.animate().translationY(-c.height.toFloat()).alpha(0f).scaleX(0.9f).scaleY(0.9f).setDuration(200)
                .setInterpolator(Motion.exit).withEndAction { removeView(c); then() }.start()
        }

        private fun stopGlide() { glide.let { glide = null; it?.cancel() }; shift.clear(); shiftF = 1f }

        /** Moves the cards from where they were ([old]) to their new places; cards not in it fade in. */
        private fun glideFrom(old: Map<View, Shift>) {
            stopGlide()
            place()
            cards.forEach { c ->
                val h = header(c)?.alpha ?: 1f
                shift[c] = old[c]?.let { Shift(it.x - c.translationX, it.s - c.scaleX, it.a - c.alpha, it.h - h) } ?: Shift(0f, -0.14f, -1f, 0f)
            }
            shiftF = 0f
            place() // before the next frame: nothing shows at its new place first
            glide = ValueAnimator.ofFloat(0f, 1f).apply {
                duration = Motion.SLOW
                interpolator = Motion.spring
                addUpdateListener { shiftF = it.animatedValue as Float; place() }
                addListener(object : android.animation.AnimatorListenerAdapter() {
                    override fun onAnimationEnd(a: android.animation.Animator) { if (glide === a) { stopGlide(); place() } }
                })
                start()
            }
        }
    }
}
