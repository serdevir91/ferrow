package com.erdevirlabs.ferrow

import android.app.Dialog
import android.content.Context
import android.content.res.ColorStateList
import android.graphics.Canvas
import android.graphics.Color
import android.graphics.Paint
import android.graphics.RectF
import android.graphics.drawable.ColorDrawable
import android.graphics.drawable.GradientDrawable
import android.os.Build
import android.text.TextUtils
import android.view.Gravity
import android.view.KeyEvent
import android.view.MotionEvent
import android.view.View
import android.view.ViewGroup
import android.view.Window
import android.view.WindowInsets
import android.widget.FrameLayout
import android.widget.LinearLayout
import android.widget.ScrollView
import android.widget.Switch
import android.widget.TextView
import java.text.NumberFormat

/** Bottom sheet: a rounded card that slides up from the bottom; back or a tap outside closes it. */
class Sheet(val ui: Ui) {
    private val pal = ui.pal
    val body = LinearLayout(ui.ctx).apply {
        orientation = LinearLayout.VERTICAL
        setPadding(ui.dp(20), 0, ui.dp(20), ui.dp(16))
    }
    val dialog = Dialog(ui.ctx, if (pal.light) android.R.style.Theme_DeviceDefault_Light_Dialog else android.R.style.Theme_DeviceDefault_Dialog)
    var onDismiss: (() -> Unit)? = null
    private var scroll: ScrollView? = null

    init {
        val card = SheetCard().apply {
            orientation = LinearLayout.VERTICAL
            background = GradientDrawable().apply {
                setColor(pal.card)
                val r = ui.dp(16).toFloat()
                cornerRadii = floatArrayOf(r, r, r, r, 0f, 0f, 0f, 0f)
            }
            // Handle strip; the whole card (see SheetCard) can be dragged down to close.
            addView(FrameLayout(ui.ctx).apply {
                addView(View(ui.ctx).apply { background = ui.round(pal.stroke, 3) },
                    FrameLayout.LayoutParams(ui.dp(40), ui.dp(5), Gravity.CENTER))
            }, LinearLayout.LayoutParams(-1, ui.dp(28)))
            // List at most 78% of the screen (card about 85% with handle and insets): the dimmed strip above stays tappable to close.
            val maxH = (ui.ctx.resources.displayMetrics.heightPixels * 0.78f).toInt()
            scroll = object : ScrollView(ui.ctx) {
                override fun onMeasure(w: Int, h: Int) =
                    super.onMeasure(w, View.MeasureSpec.makeMeasureSpec(maxH, View.MeasureSpec.AT_MOST))
            }.apply { isVerticalScrollBarEnabled = false; addView(body) }
            addView(scroll, LinearLayout.LayoutParams(-1, -2))
            // Keep the content above the navigation bar on edge-to-edge screens.
            setOnApplyWindowInsetsListener { v, insets ->
                val bottom = if (Build.VERSION.SDK_INT >= 30) insets.getInsets(WindowInsets.Type.navigationBars()).bottom
                    else @Suppress("DEPRECATION") insets.systemWindowInsetBottom
                v.setPadding(0, 0, 0, bottom)
                insets
            }
        }
        dialog.requestWindowFeature(Window.FEATURE_NO_TITLE)
        dialog.setContentView(card)
        dialog.setCanceledOnTouchOutside(true)
        dialog.setOnDismissListener { onDismiss?.invoke() }
        // Some skins (MIUI/HyperOS) do not route the back gesture to a dialog with predictive back on: close it ourselves.
        dialog.setOnKeyListener { _, code, e ->
            if (code == KeyEvent.KEYCODE_BACK && e.action == KeyEvent.ACTION_UP) { dismiss(); true } else code == KeyEvent.KEYCODE_BACK
        }
        if (Build.VERSION.SDK_INT >= 33) dialog.onBackInvokedDispatcher.registerOnBackInvokedCallback(
            android.window.OnBackInvokedDispatcher.PRIORITY_OVERLAY) { dismiss() }
        dialog.window?.apply {
            setBackgroundDrawable(ColorDrawable(Color.TRANSPARENT))
            setGravity(Gravity.BOTTOM)
            val w = ui.ctx.resources.displayMetrics.widthPixels
            setLayout(minOf(w, ui.dp(600)), ViewGroup.LayoutParams.WRAP_CONTENT)
            setWindowAnimations(android.R.style.Animation_InputMethod)
            setDimAmount(0.45f)
        }
    }

    fun show() = dialog.show()
    fun dismiss() { if (dialog.isShowing) dialog.dismiss() }

    /**
     * The card takes over a downward drag that starts anywhere on it while its list is scrolled to the top,
     * so the whole sheet can be pulled down to close, not only the handle.
     */
    private inner class SheetCard : LinearLayout(ui.ctx) {
        private val slop = android.view.ViewConfiguration.get(ui.ctx).scaledTouchSlop
        private var x0 = 0f
        private var y0 = 0f
        private val drag = DragToClose()
        override fun onInterceptTouchEvent(e: MotionEvent): Boolean {
            when (e.actionMasked) {
                MotionEvent.ACTION_DOWN -> { x0 = e.rawX; y0 = e.rawY; drag.onTouch(this, e) }
                MotionEvent.ACTION_MOVE -> {
                    val dy = e.rawY - y0
                    if (dy > slop && dy > kotlin.math.abs(e.rawX - x0) * 1.5f && (scroll?.scrollY ?: 0) == 0) return true
                }
            }
            return false
        }
        override fun onTouchEvent(e: MotionEvent) = drag.onTouch(this, e)
    }

    /** Moves the card with the finger; a pull of 1/4 of its height or a fast fling closes the sheet. */
    private inner class DragToClose : View.OnTouchListener {
        private var y0 = 0f
        private var t0 = 0L
        override fun onTouch(v: View, e: MotionEvent): Boolean {
            val card = if (v is SheetCard) v else v.parent as View
            when (e.actionMasked) {
                MotionEvent.ACTION_DOWN -> { y0 = e.rawY; t0 = e.eventTime }
                MotionEvent.ACTION_MOVE -> card.translationY = maxOf(0f, e.rawY - y0)
                MotionEvent.ACTION_UP, MotionEvent.ACTION_CANCEL -> {
                    val dy = e.rawY - y0
                    val fast = dy > ui.dp(40) && e.eventTime - t0 < 250
                    if (e.actionMasked == MotionEvent.ACTION_UP && (dy > card.height / 4f || fast)) {
                        card.animate().translationY(card.height.toFloat()).setDuration(150).withEndAction { dismiss() }.start()
                    } else card.animate().translationY(0f).setDuration(150).start()
                }
            }
            return true
        }
    }

    // ------------------------------------------------------------ building blocks

    fun title(text: String, subtitle: String? = null, iconRes: Int = 0, iconTint: Int = pal.accent, end: View? = null): LinearLayout {
        val texts = LinearLayout(ui.ctx).apply {
            orientation = LinearLayout.VERTICAL
            addView(ui.text(text, 19f, pal.fg, bold = true).apply { setSingleLine(); ellipsize = TextUtils.TruncateAt.END })
            if (subtitle != null) addView(ui.text(subtitle, 13f, pal.dim).apply { setSingleLine(); ellipsize = TextUtils.TruncateAt.MIDDLE })
        }
        return ui.row().apply {
            setPadding(0, ui.dp(4), 0, ui.dp(12))
            if (iconRes != 0) addView(badge(iconRes, iconTint), LinearLayout.LayoutParams(ui.dp(44), ui.dp(44)).apply { marginEnd = ui.dp(14) })
            addView(texts, LinearLayout.LayoutParams(0, -2, 1f))
            if (end != null) addView(end)
            body.addView(this)
        }
    }

    /** Round tinted icon badge. */
    fun badge(iconRes: Int, tint: Int) = ui.icon(iconRes, 44, 11, tint).apply {
        background = ui.round((tint and 0x00FFFFFF) or 0x26000000, 22)
    }

    fun label(text: String, top: Int = 18) = ui.text(text.uppercase(), 12f, pal.dim, bold = true).apply {
        letterSpacing = 0.08f
        setPadding(0, ui.dp(top), 0, ui.dp(8))
        body.addView(this)
    }

    fun note(text: String, color: Int = pal.dim) = ui.text(text, 13f, color).apply {
        setPadding(0, ui.dp(6), 0, ui.dp(2))
        body.addView(this)
    }

    /** A tappable row: icon, title, optional subtitle, optional end view. */
    fun item(iconRes: Int, title: String, subtitle: String? = null, end: View? = null, parent: LinearLayout = body, onClick: (() -> Unit)?): LinearLayout {
        val texts = LinearLayout(ui.ctx).apply {
            orientation = LinearLayout.VERTICAL
            addView(ui.text(title, 15.5f).apply { setSingleLine(); ellipsize = TextUtils.TruncateAt.END })
            if (!subtitle.isNullOrBlank()) addView(ui.text(subtitle, 12.5f, pal.dim).apply { setSingleLine(); ellipsize = TextUtils.TruncateAt.END })
        }
        return ui.row().apply {
            minimumHeight = ui.dp(52)
            setPadding(ui.dp(2), ui.dp(4), 0, ui.dp(4))
            if (iconRes != 0) addView(ui.icon(iconRes, 40, 9, pal.dim), LinearLayout.LayoutParams(ui.dp(40), ui.dp(40)).apply { marginEnd = ui.dp(12) })
            addView(texts, LinearLayout.LayoutParams(0, -2, 1f))
            if (end != null) addView(end)
            if (onClick != null) { background = ui.ripple(null, 12); setOnClickListener { onClick() } }
            parent.addView(this)
        }
    }

    /** Row with a switch; the whole row toggles it. */
    fun toggle(iconRes: Int, title: String, subtitle: String?, on: Boolean, set: (Boolean) -> Unit): Switch {
        val sw = ui.switch(on)
        item(iconRes, title, subtitle, sw) { sw.isChecked = !sw.isChecked; set(sw.isChecked) }
        return sw
    }

    fun divider() = body.addView(View(ui.ctx).apply { setBackgroundColor(pal.stroke) },
        LinearLayout.LayoutParams(-1, ui.dp(1)).apply { setMargins(0, ui.dp(12), 0, ui.dp(4)) })

    /** Row of equal tiles: big number + caption. */
    fun tiles(vararg items: Pair<String, String>, accentFirst: Boolean = false) {
        val row = LinearLayout(ui.ctx).apply { orientation = LinearLayout.HORIZONTAL }
        items.forEachIndexed { i, (value, caption) ->
            val tile = LinearLayout(ui.ctx).apply {
                orientation = LinearLayout.VERTICAL
                gravity = Gravity.CENTER
                setPadding(ui.dp(6), ui.dp(12), ui.dp(6), ui.dp(12))
                background = ui.round(pal.pill, 16)
                addView(ui.text(value, 20f, if (accentFirst && i == 0) pal.accent else pal.fg, bold = true).apply { gravity = Gravity.CENTER; setSingleLine() })
                addView(ui.text(caption, 12f, pal.dim).apply { gravity = Gravity.CENTER; setSingleLine() })
            }
            row.addView(tile, LinearLayout.LayoutParams(0, -2, 1f).apply { if (i > 0) marginStart = ui.dp(8) })
        }
        body.addView(row)
    }

    /** Label, count and a thin proportional bar. */
    fun meter(label: String, count: Long, max: Long, color: Int = pal.accent) {
        val top = ui.row(
            ui.text(label, 14f).apply { setSingleLine(); ellipsize = TextUtils.TruncateAt.MIDDLE },
        ).apply { addView(ui.text(fmt(count), 14f, pal.dim, bold = true)) }
        (top.getChildAt(0).layoutParams as LinearLayout.LayoutParams).apply { width = 0; weight = 1f }
        val track = FrameLayout(ui.ctx).apply { background = ui.round(pal.pill, 3) }
        val fill = View(ui.ctx).apply { background = ui.round(color, 3) }
        track.addView(fill, FrameLayout.LayoutParams(0, -1))
        track.post {
            val f = if (max <= 0) 0f else count.toFloat() / max
            fill.layoutParams = FrameLayout.LayoutParams(maxOf(ui.dp(6), (track.width * f).toInt()), -1)
        }
        body.addView(LinearLayout(ui.ctx).apply {
            orientation = LinearLayout.VERTICAL
            setPadding(0, ui.dp(6), 0, ui.dp(6))
            addView(top)
            addView(track, LinearLayout.LayoutParams(-1, ui.dp(6)).apply { topMargin = ui.dp(6) })
        })
    }

    /** Full-width flat button. */
    fun button(text: String, primary: Boolean = false, onClick: () -> Unit): TextView = ui.text(text, 15f, if (primary) pal.onAccent else pal.fg, bold = true).apply {
        gravity = Gravity.CENTER
        background = ui.ripple(ui.round(if (primary) pal.accent else pal.pill, 22), 22)
        setOnClickListener { onClick() }
        body.addView(this, LinearLayout.LayoutParams(-1, ui.dp(46)).apply { topMargin = ui.dp(12) })
    }

    companion object {
        fun fmt(n: Long): String = NumberFormat.getIntegerInstance().format(n)
    }
}

/** Simple bar chart (last days of blocking); the last bar is highlighted and labelled. */
class BarChart(ctx: Context, private val pal: Palette, private val values: LongArray, private val labels: List<String>) : View(ctx) {
    private val d = ctx.resources.displayMetrics.density
    private val bar = Paint(Paint.ANTI_ALIAS_FLAG)
    private val text = Paint(Paint.ANTI_ALIAS_FLAG).apply { textSize = 11.5f * d; textAlign = Paint.Align.CENTER }
    private val r = RectF()

    override fun onDraw(c: Canvas) {
        val n = values.size
        if (n == 0) return
        val labelH = 20 * d
        val valueH = 18 * d
        val chartH = height - labelH - valueH
        val slot = width.toFloat() / n
        val bw = minOf(slot * 0.56f, 34 * d)
        val max = maxOf(values.maxOrNull() ?: 0, 1)
        for (i in 0 until n) {
            val cx = slot * i + slot / 2
            val h = maxOf(4 * d, chartH * values[i] / max)
            val last = i == n - 1
            bar.color = if (last) pal.accent else (pal.accent and 0x00FFFFFF) or 0x59000000
            r.set(cx - bw / 2, valueH + chartH - h, cx + bw / 2, valueH + chartH)
            c.drawRoundRect(r, 6 * d, 6 * d, bar)
            text.color = if (last) pal.fg else pal.dim
            text.isFakeBoldText = last
            c.drawText(labels.getOrElse(i) { "" }, cx, height - 5 * d, text)
            if (last || values[i] == max) {
                text.color = if (last) pal.accent else pal.dim
                c.drawText(Sheet.fmt(values[i]), cx, valueH + chartH - h - 5 * d, text)
            }
        }
    }
}

fun Ui.switch(on: Boolean) = Switch(ctx).apply {
    isChecked = on
    isClickable = false
    thumbTintList = ColorStateList(arrayOf(intArrayOf(android.R.attr.state_checked), intArrayOf()), intArrayOf(pal.accent, pal.dim))
    trackTintList = ColorStateList(arrayOf(intArrayOf(android.R.attr.state_checked), intArrayOf()),
        intArrayOf((pal.accent and 0x00FFFFFF) or 0x66000000, pal.stroke))
}
