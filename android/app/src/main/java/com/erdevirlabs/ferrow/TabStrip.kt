package com.erdevirlabs.ferrow

import android.content.ClipData
import android.content.res.ColorStateList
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
 * moving = tab menu.
 */
class TabStrip(private val ui: Ui, private val host: TabHost) {
    private val pal = ui.pal
    private val chips = LinearLayout(ui.ctx).apply {
        orientation = LinearLayout.HORIZONTAL
        gravity = Gravity.CENTER_VERTICAL
        setPadding(ui.dp(4), 0, ui.dp(4), 0)
    }
    private val scroll = HorizontalScrollView(ui.ctx).apply {
        isHorizontalScrollBarEnabled = false
        overScrollMode = View.OVER_SCROLL_NEVER
        addView(chips)
    }
    val view = LinearLayout(ui.ctx).apply {
        orientation = LinearLayout.HORIZONTAL
        gravity = Gravity.CENTER_VERTICAL
        setBackgroundColor(pal.bar)
        setPadding(0, ui.dp(4), 0, 0)
        addView(scroll, LinearLayout.LayoutParams(0, ui.dp(40), 1f))
        // Ferrow look: "+" is a small accent disc, not a bare icon.
        addView(ui.icon(R.drawable.ic_add, 30, 6, pal.onAccent, "New tab") { host.openNewTab() }.apply {
            background = ui.ripple(ui.round(pal.accent, 15), 15)
            layoutParams = LinearLayout.LayoutParams(ui.dp(30), ui.dp(30)).apply { setMargins(ui.dp(4), 0, ui.dp(10), 0) }
        })
    }

    // Drag state: index the dragged chip started at and where it is now.
    private var dragFrom = -1
    private var dragNow = -1

    init {
        chips.setOnDragListener { _, e -> onDrag(e) }
    }

    fun refresh() {
        if (dragFrom >= 0) return
        chips.removeAllViews()
        host.tabs.forEachIndexed { i, t -> chips.addView(chip(i, t)) }
        scrollToActive()
    }

    private fun scrollToActive() {
        chips.post {
            val c = chips.getChildAt(host.active) ?: return@post
            val left = c.left - ui.dp(24)
            val right = c.right + ui.dp(24) - scroll.width
            if (scroll.scrollX > left) scroll.smoothScrollTo(left, 0)
            else if (scroll.scrollX < right) scroll.smoothScrollTo(right, 0)
        }
    }

    private fun chip(i: Int, t: Tab): View {
        val isActive = i == host.active
        val icon = ImageView(ui.ctx).apply {
            val b = t.icon
            if (b != null) { setImageBitmap(b); imageTintList = null }
            else { setImageResource(R.drawable.ic_globe); imageTintList = ColorStateList.valueOf(pal.dim) }
            layoutParams = LinearLayout.LayoutParams(ui.dp(18), ui.dp(18)).apply { setMargins(ui.dp(11), 0, ui.dp(8), 0) }
        }
        val title = ui.text(t.label(host.homeUrl), 13f, if (isActive) pal.fg else pal.dim, bold = isActive).apply {
            setSingleLine()
            ellipsize = TextUtils.TruncateAt.END
        }
        val row = LinearLayout(ui.ctx).apply {
            orientation = LinearLayout.HORIZONTAL
            gravity = Gravity.CENTER_VERTICAL
            // Capsules: the current tab is tinted with the accent and outlined, the rest are quiet.
            background = if (isActive) ui.ripple(ui.round(ui.tint(pal.accent, 0x24), 17, 1, ui.tint(pal.accent, 0x60)), 17)
                else ui.ripple(ui.round(ui.tint(pal.fg, 0x0A), 17), 17)
            addView(icon)
            addView(title, LinearLayout.LayoutParams(0, -2, 1f).apply { rightMargin = ui.dp(if (isActive || t.locked) 0 else 10) })
            if (t.locked) addView(ui.icon(R.drawable.ic_lock, if (isActive) 32 else 26, 9, pal.accent, "Locked tab, tap to unlock") { host.toggleLock(host.tabs.indexOf(t)) })
            else if (isActive) addView(ui.icon(R.drawable.ic_close, 32, 9, pal.dim, "Close tab") { host.closeTab(host.tabs.indexOf(t)) })
            contentDescription = "Tab: " + t.label(host.homeUrl) + (if (t.locked) " (locked)" else "") + if (isActive) " (current)" else ""
            setOnClickListener { host.switchTo(host.tabs.indexOf(t)) }
            setOnLongClickListener { v ->
                dragFrom = host.tabs.indexOf(t)
                dragNow = dragFrom
                v.startDragAndDrop(ClipData.newPlainText("tab", t.url), View.DragShadowBuilder(v), t, 0)
                v.alpha = 0.35f
                true
            }
        }
        row.layoutParams = LinearLayout.LayoutParams(ui.dp(if (isActive) 164 else 132), ui.dp(34)).apply { setMargins(ui.dp(3), 0, ui.dp(3), 0) }
        return row
    }

    private fun onDrag(e: DragEvent): Boolean {
        if (dragFrom < 0) return false
        when (e.action) {
            DragEvent.ACTION_DRAG_LOCATION -> {
                val target = (0 until chips.childCount).firstOrNull { e.x >= chips.getChildAt(it).left && e.x < chips.getChildAt(it).right }
                if (target != null && target != dragNow) {
                    val v = chips.getChildAt(dragNow)
                    chips.removeViewAt(dragNow)
                    chips.addView(v, target)
                    dragNow = target
                }
                // Scroll when the finger is near an edge.
                val x = e.x - scroll.scrollX
                if (x < ui.dp(48)) scroll.scrollBy(-ui.dp(12), 0) else if (x > scroll.width - ui.dp(48)) scroll.scrollBy(ui.dp(12), 0)
            }
            DragEvent.ACTION_DRAG_ENDED -> {
                val from = dragFrom
                val to = dragNow
                dragFrom = -1
                dragNow = -1
                if (from != to) host.moveTab(from, to)
                else chips.getChildAt(from)?.let { host.tabMenu(from, it) }
                refresh()
            }
        }
        return true
    }
}
