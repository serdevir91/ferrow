package com.erdevirlabs.ferrow

import android.animation.ValueAnimator
import android.content.ClipData
import android.content.res.ColorStateList
import android.graphics.Bitmap
import android.graphics.Typeface
import android.text.TextUtils
import android.view.DragEvent
import android.view.Gravity
import android.view.View
import android.widget.HorizontalScrollView
import android.widget.ImageView
import android.widget.LinearLayout

/** What the tab strip and the tab switcher need from the browser. */
interface TabHost {
    val tabs: List<Tab>
    val active: Int
    val homeUrl: String
    fun switchTo(index: Int)
    fun closeTab(index: Int)
    fun openNewTab()
    fun moveTab(from: Int, to: Int)
    fun tabMenu(index: Int, anchor: View)
    fun toggleLock(index: Int)
}

/**
 * Tab strip: favicon + title capsules (current tab accent-tinted with a close button), "+" at the end. Tap = switch, long-press and drag = reorder, long-press without
 * moving = tab menu. [wide] (tablets): tabs share the width and shrink when there are many, "+" follows the last one, like on a computer.
 */
class TabStrip(private val ui: Ui, private val host: TabHost, private val wide: Boolean = false) {
    private val pal = ui.pal
    private val chips = LinearLayout(ui.ctx).apply {
        orientation = LinearLayout.HORIZONTAL
        gravity = Gravity.CENTER_VERTICAL
        setPadding(ui.dp(4), 0, ui.dp(4), 0)
        clipChildren = false; clipToPadding = false
    }
    private val scroll = HorizontalScrollView(ui.ctx).apply {
        isHorizontalScrollBarEnabled = false
        overScrollMode = View.OVER_SCROLL_NEVER
        clipChildren = false // a closed chip at the end fades outside the shortened row
        addView(chips)
    }
    val view = LinearLayout(ui.ctx).apply {
        orientation = LinearLayout.HORIZONTAL
        gravity = Gravity.CENTER_VERTICAL
        // No own fill: it sits on the chrome group's glass bar surface (MainActivity).
        setPadding(0, ui.dp(4), 0, 0)
        addView(scroll, LinearLayout.LayoutParams(0, ui.dp(40), if (wide) 0f else 1f))
        // Ferrow look: "+" is a small accent disc, not a bare icon.
        addView(ui.icon(R.drawable.ic_add, 30, 6, pal.onAccent, "New tab") { host.openNewTab() }.apply {
            background = ui.ripple(ui.round(pal.accent, 15), 15)
            layoutParams = LinearLayout.LayoutParams(ui.dp(30), ui.dp(30)).apply { setMargins(ui.dp(4), 0, ui.dp(10), 0) }
        })
    }

    /** One chip per tab, kept as long as the tab lives: title, icon and tint change in place. */
    private val views = HashMap<Tab, Chip>()
    private var lastActive: Tab? = null

    // Drag state: the dragged tab and where its chip is now.
    private var dragTab: Tab? = null
    private var dragNow = -1

    init {
        chips.setOnDragListener { _, e -> onDrag(e) }
        if (wide) view.addOnLayoutChangeListener { _, l, _, r, _, ol, _, or, _ -> if (r - l != or - ol) view.post { fit(); bindAll() } }
    }

    /** Chips are wide enough for a close button on each, not only on the current one. */
    private var allClose = false

    /** Tablets: one width for all chips, so that they fill the strip up to a limit; the strip scrolls when they get too small. */
    private fun fit() {
        val n = chips.childCount
        if (!wide || n == 0 || view.width == 0) return
        val room = view.width - ui.dp(44) // "+"
        val gap = ui.dp(6)
        val w = ((room - ui.dp(8)) / n - gap).coerceIn(ui.dp(96), ui.dp(220))
        allClose = w >= ui.dp(128)
        for (i in 0 until n) chips.getChildAt(i).let { c -> if (c.layoutParams.width != w) { c.layoutParams.width = w; c.requestLayout() } }
        val all = minOf(room, n * (w + gap) + ui.dp(8))
        if (scroll.layoutParams.width != all) { scroll.layoutParams.width = all; scroll.requestLayout() }
    }

    private fun bindAll() = host.tabs.let { l -> l.forEach { views[it]?.bind(it === l.getOrNull(host.active)) } }

    /**
     * Brings the chips in line with the tabs. New chips grow in, closed ones shrink away, the others glide to their
     * place; a call that only changes a title or an icon moves nothing.
     */
    fun refresh() {
        if (dragTab != null) return
        val tabs = host.tabs
        val now = tabs.getOrNull(host.active)
        val same = chips.childCount == tabs.size && tabs.indices.all { chips.getChildAt(it).tag === tabs[it] }
        if (!same) flip {
            for (k in views.keys.filter { it !in tabs }) views.remove(k)?.let { chips.removeView(it.root) }
            tabs.forEachIndexed { i, t ->
                val v = (views.getOrPut(t) { Chip(t) }).root
                if (chips.getChildAt(i) !== v) { chips.removeView(v); chips.addView(v, i) }
            }
            fit()
        }
        bindAll()
        if (!same || now !== lastActive) scrollToActive()
        lastActive = now
    }

    private fun flip(change: () -> Unit) = Motion.flip(chips, 0.7f, { if (it.tag === dragTab) DRAGGED else 1f }, change)

    private fun scrollToActive() {
        chips.post {
            val c = chips.getChildAt(host.active) ?: return@post
            val left = c.left - ui.dp(24)
            val right = c.right + ui.dp(24) - scroll.width
            if (scroll.scrollX > left) scroll.smoothScrollTo(left, 0)
            else if (scroll.scrollX < right) scroll.smoothScrollTo(right, 0)
        }
    }

    private inner class Chip(val t: Tab) {
        private val quiet = ui.tint(pal.fg, 0x0A)
        private val lit = ui.tint(pal.accent, 0x24)
        private var bound = false
        private var active = false
        private var shownIcon: Bitmap? = null
        /** What the end button is now: 0 nothing, 1 close, 2 lock. */
        private var end = 0
        private var tint = quiet
        private var fade: ValueAnimator? = null
        private val fill = ui.round(quiet, 17)
        private val icon = ImageView(ui.ctx).apply {
            layoutParams = LinearLayout.LayoutParams(ui.dp(18), ui.dp(18)).apply { setMargins(ui.dp(11), 0, ui.dp(8), 0) }
        }
        private val title = ui.text("", 13f, pal.dim).apply {
            setSingleLine()
            ellipsize = TextUtils.TruncateAt.END
        }
        private val face: Typeface? = title.typeface
        private val button = ui.icon(R.drawable.ic_close, 32, 9, pal.dim) {
            val i = host.tabs.indexOf(t)
            if (i >= 0) { if (end == 2) host.toggleLock(i) else if (end == 1) host.closeTab(i) }
        }.apply { visibility = View.GONE }
        val root = LinearLayout(ui.ctx).apply {
            orientation = LinearLayout.HORIZONTAL
            gravity = Gravity.CENTER_VERTICAL
            tag = t
            // Capsules: the current tab is tinted with the accent (no outline), the rest are quiet.
            background = ui.ripple(fill, 17)
            addView(icon)
            addView(title, LinearLayout.LayoutParams(0, -2, 1f).apply { rightMargin = ui.dp(10) })
            addView(button)
            setOnClickListener { host.tabs.indexOf(t).let { if (it >= 0) host.switchTo(it) } }
            Motion.press(this, 0.95f)
            setOnLongClickListener { v ->
                val i = host.tabs.indexOf(t)
                if (i < 0) return@setOnLongClickListener false
                dragTab = t
                dragNow = i
                if (!v.startDragAndDrop(ClipData.newPlainText("tab", t.url), View.DragShadowBuilder(v), t, 0)) { dragTab = null; dragNow = -1; return@setOnLongClickListener false }
                v.animate().alpha(DRAGGED).setDuration(Motion.FAST).start()
                true
            }
            // One width for every chip, so a tab switch moves nothing.
            layoutParams = LinearLayout.LayoutParams(ui.dp(148), ui.dp(34)).apply { setMargins(ui.dp(3), 0, ui.dp(3), 0) }
        }

        fun bind(isActive: Boolean) {
            val text = t.label(host.homeUrl)
            if (title.text.toString() != text) title.text = text
            if (!bound || shownIcon !== t.icon) {
                shownIcon = t.icon
                val b = t.icon
                if (b != null) { icon.setImageBitmap(b); icon.imageTintList = null }
                else { icon.setImageResource(R.drawable.ic_globe); icon.imageTintList = ColorStateList.valueOf(pal.dim) }
                if (bound && Motion.on) { icon.animate().cancel(); icon.alpha = 0f; icon.animate().alpha(1f).setDuration(Motion.FAST).setInterpolator(Motion.standard).start() }
            }
            if (!bound || active != isActive) {
                active = isActive
                title.setTextColor(if (isActive) pal.fg else pal.dim)
                title.setTypeface(face, if (isActive) Typeface.BOLD else Typeface.NORMAL)
                fade?.cancel()
                fade = Motion.color(tint, if (isActive) lit else quiet, Motion.MID) { tint = it; fill.setColor(it) }
            }
            val e = if (t.locked) 2 else if (isActive || allClose) 1 else 0
            if (end != e) {
                end = e
                if (e != 0) {
                    button.setImageResource(if (e == 2) R.drawable.ic_lock else R.drawable.ic_close)
                    button.imageTintList = ColorStateList.valueOf(if (e == 2) pal.accentText else pal.dim)
                    button.contentDescription = if (e == 2) "Locked tab, tap to unlock" else "Close tab"
                }
                Motion.fade(button, e != 0)
                (title.layoutParams as LinearLayout.LayoutParams).rightMargin = ui.dp(if (e != 0) 0 else 10)
            }
            bound = true
            val desc = "Tab: $text" + (if (t.locked) " (locked)" else "") + if (isActive) " (current)" else ""
            if (root.contentDescription != desc) root.contentDescription = desc
        }
    }

    private fun onDrag(e: DragEvent): Boolean {
        val t = dragTab ?: return false
        when (e.action) {
            DragEvent.ACTION_DRAG_LOCATION -> {
                val target = (0 until chips.childCount).firstOrNull { e.x >= chips.getChildAt(it).left && e.x < chips.getChildAt(it).right }
                if (target != null && target != dragNow) {
                    val v = chips.getChildAt(dragNow)
                    // The chips in between slide aside.
                    if (v != null) flip {
                        chips.removeViewAt(dragNow)
                        chips.addView(v, target)
                    }
                    dragNow = target
                }
                // Scroll when the finger is near an edge.
                val x = e.x - scroll.scrollX
                if (x < ui.dp(48)) scroll.scrollBy(-ui.dp(12), 0) else if (x > scroll.width - ui.dp(48)) scroll.scrollBy(ui.dp(12), 0)
            }
            DragEvent.ACTION_DRAG_ENDED -> {
                val from = host.tabs.indexOf(t) // -1: the page closed itself during the drag
                val to = dragNow
                dragTab = null
                dragNow = -1
                views[t]?.root?.animate()?.alpha(1f)?.setDuration(Motion.FAST)?.start() // alpha only: a slide may still run
                if (from >= 0) {
                    if (from != to) host.moveTab(from, to)
                    else views[t]?.root?.let { host.tabMenu(from, it) }
                }
                refresh()
            }
        }
        return true
    }

    private companion object {
        /** Alpha of the chip whose picture is under the finger. */
        const val DRAGGED = 0.35f
    }
}
