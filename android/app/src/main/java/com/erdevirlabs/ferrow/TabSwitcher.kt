package com.erdevirlabs.ferrow

import android.content.ClipData
import android.content.res.ColorStateList
import android.text.TextUtils
import android.view.DragEvent
import android.view.Gravity
import android.view.MotionEvent
import android.view.View
import android.view.ViewConfiguration
import android.view.ViewGroup
import android.widget.AbsListView
import android.widget.BaseAdapter
import android.widget.FrameLayout
import android.widget.GridView
import android.widget.ImageView
import android.widget.LinearLayout
import kotlin.math.abs

/**
 * Full-screen tab manager: a grid of cards with page thumbnails.
 * Tap = open, swipe sideways = close (with undo), long-press and drag = reorder, ✕ = close.
 */
class TabSwitcher(
    private val ui: Ui,
    private val host: TabHost,
    private val actionsAtBottom: Boolean,
    private val onMenu: (View) -> Unit,
    private val onHide: () -> Unit,
) {
    private val pal = ui.pal
    private val title = ui.text("", 18f, pal.fg, bold = true)
    private val grid = GridView(ui.ctx).apply {
        numColumns = 2
        val s = ui.dp(10)
        horizontalSpacing = s
        verticalSpacing = s
        setPadding(s, s, s, s)
        clipToPadding = false
        stretchMode = GridView.STRETCH_COLUMN_WIDTH
        selector = android.graphics.drawable.ColorDrawable(0)
        overScrollMode = View.OVER_SCROLL_NEVER
    }
    private val adapter = object : BaseAdapter() {
        override fun getCount() = host.tabs.size
        override fun getItem(i: Int) = host.tabs[i]
        override fun getItemId(i: Int) = host.tabs[i].id
        override fun hasStableIds() = true
        override fun getView(i: Int, convert: View?, parent: ViewGroup?) = card(i)
    }
    val view: FrameLayout

    private var dragFrom = -1
    private var dragNow = -1

    init {
        grid.adapter = adapter
        grid.setOnDragListener { _, e -> onDrag(e) }
        val bar = ui.row(
            title.apply { setPadding(ui.dp(18), 0, 0, 0) },
        ).apply {
            setBackgroundColor(pal.bar)
            title.layoutParams = LinearLayout.LayoutParams(0, -2, 1f)
            addView(ui.icon(R.drawable.ic_add, desc = "New tab") { host.openNewTab(); hide() })
            lateinit var more: View
            more = ui.icon(R.drawable.ic_more, desc = "More") { onMenu(more) }
            addView(more)
            addView(ui.text("Done", 15f, pal.accent, bold = true).apply {
                setPadding(ui.dp(14), ui.dp(14), ui.dp(18), ui.dp(14))
                background = ui.ripple(null, 20)
                setOnClickListener { hide() }
            })
        }
        val column = LinearLayout(ui.ctx).apply {
            orientation = LinearLayout.VERTICAL
            setBackgroundColor(pal.bg)
            if (!actionsAtBottom) addView(bar, LinearLayout.LayoutParams(-1, ui.dp(56)))
            addView(grid, LinearLayout.LayoutParams(-1, 0, 1f))
            if (actionsAtBottom) addView(bar, LinearLayout.LayoutParams(-1, ui.dp(56)))
        }
        view = FrameLayout(ui.ctx).apply {
            addView(column, FrameLayout.LayoutParams(-1, -1))
            visibility = View.GONE
            isClickable = true // swallow touches meant for the page underneath
        }
    }

    val isShown get() = view.visibility == View.VISIBLE

    fun show() {
        refresh()
        view.visibility = View.VISIBLE
        grid.post { grid.setSelection(host.active) }
    }

    fun hide() {
        if (view.visibility == View.GONE) return
        view.visibility = View.GONE
        onHide()
    }

    fun refresh() {
        if (dragFrom >= 0) return
        title.text = if (host.tabs.size == 1) "1 tab" else "${host.tabs.size} tabs"
        adapter.notifyDataSetChanged()
    }

    private fun card(i: Int): View {
        val t = host.tabs[i]
        val isActive = i == host.active
        val icon = ImageView(ui.ctx).apply {
            val b = t.icon
            if (b != null) setImageBitmap(b) else { setImageResource(R.drawable.ic_globe); imageTintList = ColorStateList.valueOf(pal.dim) }
            layoutParams = LinearLayout.LayoutParams(ui.dp(16), ui.dp(16)).apply { setMargins(ui.dp(10), 0, ui.dp(6), 0) }
        }
        val label = ui.text(t.label(host.homeUrl), 12.5f, pal.fg).apply { setSingleLine(); ellipsize = TextUtils.TruncateAt.END }
        val header = ui.row(icon).apply {
            addView(label, LinearLayout.LayoutParams(0, -2, 1f))
            addView(ui.icon(R.drawable.ic_close, 34, 9, pal.dim, "Close tab") { closeAnimated(this.parent as View, t) })
        }
        val thumb = TopCropImageView(ui.ctx).apply { setBackgroundColor(if (pal.light) 0xFFF6F7F9.toInt() else 0xFF2A2E35.toInt()) }
        thumb.show(t.thumb)
        val frame = FrameLayout(ui.ctx).apply {
            addView(thumb, FrameLayout.LayoutParams(-1, -1))
            if (t.thumb == null) addView(ui.text(Prefs.host(t.url).ifBlank { "New tab" }, 13f, pal.dim).apply {
                gravity = Gravity.CENTER
            }, FrameLayout.LayoutParams(-1, -1))
            if (t.view == null && !isActive) addView(ui.text("sleeping", 10.5f, pal.dim).apply {
                setPadding(ui.dp(6), ui.dp(2), ui.dp(6), ui.dp(2))
                background = ui.round(pal.bar, 8)
            }, FrameLayout.LayoutParams(-2, -2, Gravity.BOTTOM or Gravity.END).apply { setMargins(0, 0, ui.dp(6), ui.dp(6)) })
        }
        val card = LinearLayout(ui.ctx).apply {
            orientation = LinearLayout.VERTICAL
            background = ui.round(pal.card, 14, if (isActive) 2 else 1, if (isActive) pal.accent else pal.stroke)
            clipToOutline = true
            val pad = ui.dp(if (isActive) 2 else 1)
            setPadding(pad, pad, pad, pad)
            addView(header, LinearLayout.LayoutParams(-1, ui.dp(38)))
            addView(frame, LinearLayout.LayoutParams(-1, ui.dp(196)))
            layoutParams = AbsListView.LayoutParams(-1, -2)
        }
        card.contentDescription = "Tab card: " + t.label(host.homeUrl)
        swipeToClose(card, t)
        return card
    }

    /** Horizontal swipe closes the tab; a tap opens it; a long press starts a reorder drag. */
    private fun swipeToClose(card: View, t: Tab) {
        val slop = ViewConfiguration.get(ui.ctx).scaledTouchSlop
        var downX = 0f
        var downY = 0f
        var swiping = false
        var moved = false
        val longPress = Runnable {
            if (moved) return@Runnable
            dragFrom = host.tabs.indexOf(t)
            dragNow = dragFrom
            card.startDragAndDrop(ClipData.newPlainText("tab", t.url), View.DragShadowBuilder(card), t, 0)
            card.alpha = 0.3f
        }
        card.setOnTouchListener { v, e ->
            when (e.actionMasked) {
                MotionEvent.ACTION_DOWN -> {
                    downX = e.rawX; downY = e.rawY; swiping = false; moved = false
                    v.postDelayed(longPress, ViewConfiguration.getLongPressTimeout().toLong())
                }
                MotionEvent.ACTION_MOVE -> {
                    val dx = e.rawX - downX
                    val dy = e.rawY - downY
                    if (!moved && (abs(dx) > slop || abs(dy) > slop)) { moved = true; v.removeCallbacks(longPress) }
                    if (!swiping && abs(dx) > slop && abs(dx) > abs(dy) * 1.5f) {
                        swiping = true
                        v.parent.requestDisallowInterceptTouchEvent(true)
                    }
                    if (swiping) {
                        v.translationX = dx
                        v.alpha = 1f - (abs(dx) / v.width).coerceAtMost(0.8f)
                    }
                }
                MotionEvent.ACTION_UP -> {
                    v.removeCallbacks(longPress)
                    val dx = e.rawX - downX
                    when {
                        swiping && abs(dx) > v.width / 3f -> v.animate().translationX(if (dx > 0) v.width * 1.2f else -v.width * 1.2f)
                            .alpha(0f).setDuration(140).withEndAction { host.closeTab(host.tabs.indexOf(t)); refresh() }.start()
                        swiping -> v.animate().translationX(0f).alpha(1f).setDuration(140).start()
                        !moved && dragFrom < 0 -> { host.switchTo(host.tabs.indexOf(t)); hide() }
                    }
                }
                MotionEvent.ACTION_CANCEL -> {
                    v.removeCallbacks(longPress)
                    v.animate().translationX(0f).alpha(if (dragFrom >= 0) 0.3f else 1f).setDuration(140).start()
                }
            }
            true
        }
    }

    private fun closeAnimated(card: View, t: Tab) {
        card.animate().alpha(0f).scaleX(0.9f).scaleY(0.9f).setDuration(120).withEndAction {
            host.closeTab(host.tabs.indexOf(t)); refresh()
        }.start()
    }

    private fun onDrag(e: DragEvent): Boolean {
        if (dragFrom < 0) return false
        when (e.action) {
            DragEvent.ACTION_DRAG_LOCATION -> {
                val p = grid.pointToPosition(e.x.toInt(), e.y.toInt())
                if (p != AbsListView.INVALID_POSITION && p != dragNow) {
                    host.moveTab(dragNow, p)
                    dragNow = p
                    adapter.notifyDataSetChanged()
                    grid.post { grid.getChildAt(dragNow - grid.firstVisiblePosition)?.alpha = 0.3f }
                }
                val edge = ui.dp(80)
                if (e.y < edge) grid.smoothScrollBy(-ui.dp(40), 60) else if (e.y > grid.height - edge) grid.smoothScrollBy(ui.dp(40), 60)
            }
            DragEvent.ACTION_DRAG_ENDED -> {
                dragFrom = -1
                dragNow = -1
                refresh()
            }
        }
        return true
    }
}
