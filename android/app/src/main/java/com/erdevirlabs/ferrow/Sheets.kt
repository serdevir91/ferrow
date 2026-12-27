package com.erdevirlabs.ferrow

import android.app.Dialog
import android.content.Context
import android.content.ContextWrapper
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
import android.view.WindowInsetsController
import android.view.WindowManager
import android.widget.FrameLayout
import android.widget.LinearLayout
import android.widget.ScrollView
import android.widget.Switch
import android.widget.TextView
import java.text.NumberFormat

/**
 * Bottom sheet: a glass card that springs up from the bottom over a fading scrim while the activity behind it
 * blurs (Android 12+); back, a tap outside or pulling the card down closes it. The dialog window fills the
 * screen (scrim behind the system bars too); the card keeps clear of the navigation bar and the keyboard.
 * [alone] = nothing of ours lies behind it that could blur, so the card is opaque.
 */
class Sheet(val ui: Ui, alone: Boolean = false, panel: Boolean = false) {
    private val pal = ui.pal
    /**
     * Tablets: no sheet from the bottom edge but what a computer shows. A menu hangs from the button that opened it, a
     * question stands in the middle, and a panel fills the right edge.
     */
    private val wide = Tablet.window(ui.ctx)
    private var hangs = false
    private var hangsUp = false
    private val side = wide && panel
    val body = LinearLayout(ui.ctx).apply {
        orientation = LinearLayout.VERTICAL
        setPadding(ui.dp(20), 0, ui.dp(20), ui.dp(16))
    }
    val dialog = Dialog(ui.ctx, if (pal.light) android.R.style.Theme_DeviceDefault_Light_NoActionBar else android.R.style.Theme_DeviceDefault_NoActionBar)
    var onDismiss: (() -> Unit)? = null
    private var scroll: ScrollView? = null
    private val card = SheetCard()
    private val scrim = View(ui.ctx).apply {
        setBackgroundColor(when {
            side -> Color.TRANSPARENT
            Glass.blurs -> if (pal.light) 0x38000000 else 0x5C000000
            else -> if (pal.light) 0x59000000 else 0x80000000.toInt()
        })
        isClickable = true
        setOnClickListener { dismiss() }
    }
    /** The card reaches this far below the screen, so the overshoot of its spring never shows a gap under it. */
    private val below get() = if (wide) 0 else ui.dp(32)
    /** What blurs behind the sheet: the activity's content (bars included). */
    private val backdrop: View? = ui.ctx.findViewById(android.R.id.content)
    private var blurHeld = false
    private var closing = false
    private lateinit var holder: FrameLayout
    /** Menu-style entry: scale and fade from this screen x (the button that opened it) instead of sliding. */
    private var fromX = -1f

    init {
        card.apply {
            orientation = LinearLayout.VERTICAL
            val r = ui.dp(16).toFloat()
            background = Glass.surface(ui, pal.card, opacity = if (alone || side) 0xFF else Glass.opacity(pal, Glass.blurs), radii = if (wide) null else floatArrayOf(r, r, r, r, 0f, 0f, 0f, 0f))
            if (wide) addView(View(ui.ctx), LinearLayout.LayoutParams(-1, ui.dp(16)))
            // Handle strip; the whole card (see SheetCard) can be dragged down to close.
            else addView(FrameLayout(ui.ctx).apply {
                addView(View(ui.ctx).apply { background = ui.round(pal.stroke, 3) },
                    FrameLayout.LayoutParams(ui.dp(40), ui.dp(5), Gravity.CENTER))
            }, LinearLayout.LayoutParams(-1, ui.dp(28)))
            // List at most 78% of the screen (card about 85% with handle and insets): the dimmed strip above stays tappable to close.
            val maxH = (ui.ctx.resources.displayMetrics.heightPixels * if (side) 1f else 0.78f).toInt()
            scroll = object : ScrollView(ui.ctx) {
                override fun onMeasure(w: Int, h: Int) {
                    val cap = if (View.MeasureSpec.getMode(h) == View.MeasureSpec.UNSPECIFIED) maxH else minOf(maxH, View.MeasureSpec.getSize(h))
                    super.onMeasure(w, View.MeasureSpec.makeMeasureSpec(cap, View.MeasureSpec.AT_MOST))
                }
            }.apply { isVerticalScrollBarEnabled = false; addView(body) }
            addView(scroll, LinearLayout.LayoutParams(-1, -2))
        }
        val w = ui.ctx.resources.displayMetrics.widthPixels
        // The card sits above the keyboard and below the status bar; its glass runs on behind the navigation bar.
        holder = FrameLayout(ui.ctx).apply {
            if (wide) {
                val m = ui.dp(8)
                card.elevation = ui.dp(12).toFloat()
                addView(card, if (side) FrameLayout.LayoutParams(ui.dp(400), -1, Gravity.END).apply { setMargins(m, m, m, m) }
                    else FrameLayout.LayoutParams(minOf(ui.dp(520), w - 2 * m), -2, Gravity.CENTER).apply { setMargins(m, m, m, m) })
            } else addView(card, FrameLayout.LayoutParams(if (w > ui.dp(600)) ui.dp(600) else -1, -2, Gravity.BOTTOM or Gravity.CENTER_HORIZONTAL).apply { bottomMargin = -below })
            setOnApplyWindowInsetsListener { v, insets ->
                val top: Int; val nav: Int; val ime: Int
                if (Build.VERSION.SDK_INT >= 30) {
                    top = insets.getInsets(WindowInsets.Type.statusBars() or WindowInsets.Type.displayCutout()).top
                    nav = insets.getInsets(WindowInsets.Type.navigationBars()).bottom
                    ime = insets.getInsets(WindowInsets.Type.ime()).bottom
                } else {
                    @Suppress("DEPRECATION") top = insets.systemWindowInsetTop
                    @Suppress("DEPRECATION") nav = insets.stableInsetBottom
                    @Suppress("DEPRECATION") ime = insets.systemWindowInsetBottom
                }
                if (wide) v.setPadding(0, if (hangs) 0 else top, 0, if (hangsUp) 0 else maxOf(ime, nav))
                else {
                    v.setPadding(0, top, 0, maxOf(0, ime - nav))
                    card.setPadding(0, 0, 0, nav + below)
                }
                insets
            }
        }
        val root = FrameLayout(ui.ctx).apply {
            addView(scrim, FrameLayout.LayoutParams(-1, -1))
            addView(holder, FrameLayout.LayoutParams(-1, -1))
        }
        dialog.requestWindowFeature(Window.FEATURE_NO_TITLE)
        dialog.setContentView(root)
        dialog.setOnDismissListener {
            releaseBlur()
            onDismiss?.invoke()
        }
        // Some skins (MIUI/HyperOS) do not route the back gesture to a dialog with predictive back on: close it ourselves.
        dialog.setOnKeyListener { _, code, e ->
            if (code == KeyEvent.KEYCODE_BACK && e.action == KeyEvent.ACTION_UP) { dismiss(); true } else code == KeyEvent.KEYCODE_BACK
        }
        if (Build.VERSION.SDK_INT >= 33) dialog.onBackInvokedDispatcher.registerOnBackInvokedCallback(
            android.window.OnBackInvokedDispatcher.PRIORITY_OVERLAY) { dismiss() }
        dialog.window?.apply {
            setBackgroundDrawable(ColorDrawable(Color.TRANSPARENT))
            setLayout(ViewGroup.LayoutParams.MATCH_PARENT, ViewGroup.LayoutParams.MATCH_PARENT)
            setWindowAnimations(0) // the sheet animates itself
            clearFlags(WindowManager.LayoutParams.FLAG_DIM_BEHIND)
            setSoftInputMode(WindowManager.LayoutParams.SOFT_INPUT_ADJUST_RESIZE)
            addFlags(WindowManager.LayoutParams.FLAG_DRAWS_SYSTEM_BAR_BACKGROUNDS)
            @Suppress("DEPRECATION") statusBarColor = Color.TRANSPARENT
            @Suppress("DEPRECATION") navigationBarColor = Color.TRANSPARENT
            if (Build.VERSION.SDK_INT >= 29) { isNavigationBarContrastEnforced = false; isStatusBarContrastEnforced = false }
            if (Build.VERSION.SDK_INT >= 28) attributes = attributes.apply {
                layoutInDisplayCutoutMode = WindowManager.LayoutParams.LAYOUT_IN_DISPLAY_CUTOUT_MODE_SHORT_EDGES }
            if (Build.VERSION.SDK_INT >= 30) {
                setDecorFitsSystemWindows(false)
                val mask = WindowInsetsController.APPEARANCE_LIGHT_STATUS_BARS or WindowInsetsController.APPEARANCE_LIGHT_NAVIGATION_BARS
                insetsController?.setSystemBarsAppearance(if (pal.light) mask else 0, mask)
            } else {
                @Suppress("DEPRECATION")
                decorView.systemUiVisibility = View.SYSTEM_UI_FLAG_LAYOUT_STABLE or View.SYSTEM_UI_FLAG_LAYOUT_FULLSCREEN or
                    View.SYSTEM_UI_FLAG_LAYOUT_HIDE_NAVIGATION or (if (pal.light) View.SYSTEM_UI_FLAG_LIGHT_STATUS_BAR or View.SYSTEM_UI_FLAG_LIGHT_NAVIGATION_BAR else 0)
            }
        }
    }

    /** Tablets: puts the card right under (or over) [v] like a menu; the page behind stays bright and sharp. */
    private fun hang(v: View) {
        val win = v.rootView
        val at = IntArray(2); v.getLocationInWindow(at)
        val m = ui.dp(8)
        val w = minOf(ui.dp(400), win.width - 2 * m)
        val up = at[1] > win.height / 2
        val left = if (at[0] + v.width / 2 > win.width / 2) at[0] + v.width - w else at[0]
        hangs = true
        hangsUp = up
        scrim.setBackgroundColor(Color.TRANSPARENT)
        card.background = Glass.surface(ui, pal.card, opacity = 0xFF)
        card.layoutParams = FrameLayout.LayoutParams(w, -2, (if (up) Gravity.BOTTOM else Gravity.TOP) or Gravity.LEFT).apply {
            leftMargin = left.coerceIn(m, maxOf(m, win.width - w - m))
            topMargin = if (up) m else at[1] + v.height + ui.dp(4)
            bottomMargin = if (up) win.height - at[1] + ui.dp(4) else m
        }
        card.pivotX = (at[0] + v.width / 2f - (card.layoutParams as FrameLayout.LayoutParams).leftMargin).coerceIn(0f, w.toFloat())
        holder.requestApplyInsets()
    }

    /** Where the card comes from and goes to on tablets. */
    private fun away() = card.apply {
        alpha = 0f
        if (side) translationX = ui.dp(60).toFloat()
        else {
            pivotY = when { !hangs -> height / 2f; hangsUp -> height.toFloat(); else -> 0f }
            if (!hangs) pivotX = width / 2f
            scaleX = 0.94f; scaleY = 0.94f
        }
    }

    /**
     * Shows the sheet; with [from] (the button that opened it) the card grows out of that spot like a menu. [near] is the
     * button for tablets only, where every sheet a button opens hangs from it.
     */
    fun show(from: View? = null, near: View? = from) {
        // A sheet over a screen that is hidden from screenshots is hidden too (a dialog window does not inherit that).
        val secure = android.view.WindowManager.LayoutParams.FLAG_SECURE
        if ((ui.ctx as? android.app.Activity)?.window?.attributes?.flags?.and(secure) == secure) dialog.window?.addFlags(secure)
        if (ui.ctx.isFinishing || dialog.isShowing) return
        if (wide && !side && near != null && near.isShown && near.height in 1..ui.dp(80)) hang(near)
        fromX = from?.let { val xy = IntArray(2); it.getLocationOnScreen(xy); xy[0] + it.width / 2f } ?: -1f
        Motion.pressAll(body)
        closing = false
        if (!blurHeld && !hangs && !side) { blurHeld = true; Glass.hold(backdrop, true) }
        if (Motion.on) {
            scrim.alpha = 0f
            card.alpha = 0f // until it has a size to start from
        }
        dialog.show()
        if (!Motion.on) return
        scrim.animate().alpha(1f).setDuration(260).setInterpolator(Motion.enter).start()
        card.viewTreeObserver.addOnPreDrawListener(object : android.view.ViewTreeObserver.OnPreDrawListener {
            override fun onPreDraw(): Boolean {
                card.viewTreeObserver.removeOnPreDrawListener(this)
                if (closing) return true
                if (wide) {
                    away()
                    card.animate().alpha(1f).scaleX(1f).scaleY(1f).translationX(0f).setDuration(Motion.MID).setInterpolator(Motion.enter).start()
                    return true
                }
                if (fromX >= 0f) {
                    // Menu: scale + fade from the button, a short rise.
                    val xy = IntArray(2); card.getLocationOnScreen(xy)
                    card.pivotX = (fromX - xy[0]).coerceIn(0f, card.width.toFloat())
                    card.pivotY = card.height.toFloat()
                    card.scaleX = 0.86f; card.scaleY = 0.86f
                    card.translationY = ui.dp(24).toFloat()
                    card.animate().alpha(1f).scaleX(1f).scaleY(1f).translationY(0f).setDuration(Motion.SLOW).setInterpolator(Motion.spring).start()
                } else {
                    card.alpha = 1f
                    card.translationY = card.height.toFloat()
                    card.animate().translationY(0f).setDuration(420).setInterpolator(Motion.spring).start()
                }
                return true
            }
        })
    }

    /** View that keeps the old height while the card shrinks ([resize]), its own minimum height, and how far the card slides down. */
    private var kept: View? = null
    private var keptMin = 0
    private var keptBy = 0f

    /**
     * Runs [change] (new content in [part], a view inside the body) and glides the card's top edge to the new
     * height. The card is laid out once or twice, never per frame: growing, it is laid out tall and slides up;
     * shrinking, [part] keeps the old height while the card slides down and gets its own height at the end.
     */
    fun resize(part: View, change: () -> Unit) {
        if (wide || !Motion.on || !dialog.isShowing || card.height == 0 || closing || drag.held) { release(); change(); return }
        val seen = card.height - card.translationY // what shows of the card now, also in the middle of a glide
        release()
        change()
        val room = (card.parent as View).let { it.height - it.paddingTop - it.paddingBottom } + below
        card.measure(View.MeasureSpec.makeMeasureSpec(card.width, View.MeasureSpec.EXACTLY), View.MeasureSpec.makeMeasureSpec(room, View.MeasureSpec.AT_MOST))
        val to = card.measuredHeight
        part.requestLayout()
        val glide = card.animate().setStartDelay(0).setDuration(Motion.MID).setInterpolator(Motion.enter)
        if (to >= seen) {
            card.translationY = to - seen
            glide.translationY(0f).withEndAction(null)
        } else {
            kept = part; keptMin = part.minimumHeight; keptBy = seen - to
            part.minimumHeight = part.measuredHeight + (seen - to).toInt()
            card.translationY = 0f
            glide.translationY(keptBy).withEndAction { release(); card.translationY = 0f }
        }
        glide.start()
    }

    private fun release() { kept?.minimumHeight = keptMin; kept = null; keptBy = 0f }

    /** Closes without telling [onDismiss]: the question is not answered but gone or waiting. */
    fun drop() { onDismiss = null; dismiss() }

    /** Slides (or shrinks) the card away, fades the scrim and the blur, then closes the window. */
    fun dismiss() {
        if (!dialog.isShowing || closing) return
        closing = true
        releaseBlur()
        if (!Motion.on || ui.ctx.isFinishing || card.height == 0) { dialog.dismiss(); return }
        scrim.animate().cancel()
        scrim.animate().alpha(0f).setDuration(200).setInterpolator(Motion.standard).start()
        card.animate().cancel()
        val a = card.animate().setDuration(if (wide) Motion.FAST else 220).setInterpolator(Motion.exit)
        if (wide) { a.alpha(0f); if (side) a.translationX(ui.dp(60).toFloat()) else a.scaleX(0.96f).scaleY(0.96f) }
        else if (fromX >= 0f && card.translationY < card.height / 8f) a.alpha(0f).scaleX(0.9f).scaleY(0.9f).translationY(ui.dp(16).toFloat())
        else a.translationY(card.height.toFloat())
        a.withEndAction { if (dialog.isShowing) dialog.dismiss() }.start()
    }

    private fun releaseBlur() {
        if (!blurHeld) return
        blurHeld = false
        Glass.hold(backdrop, false, animate = !ui.ctx.isFinishing)
    }

    private val drag = DragToClose()

    /**
     * The card takes over a downward drag that starts anywhere on it while its list is scrolled to the top,
     * so the whole sheet can be pulled down to close, not only the handle. A tap never stops the entry animation:
     * the card is caught only when the finger passed the touch slop.
     */
    private inner class SheetCard : LinearLayout(ui.ctx) {
        private val slop = android.view.ViewConfiguration.get(ui.ctx).scaledTouchSlop
        private var x0 = 0f
        private var y0 = 0f

        private fun pulled(e: MotionEvent): Boolean {
            if (wide) return false
            val dy = e.rawY - y0
            return dy > slop && dy > kotlin.math.abs(e.rawX - x0) * 1.5f
        }

        override fun onInterceptTouchEvent(e: MotionEvent): Boolean {
            when (e.actionMasked) {
                MotionEvent.ACTION_DOWN -> { x0 = e.rawX; y0 = e.rawY }
                MotionEvent.ACTION_MOVE -> if (pulled(e) && (scroll?.scrollY ?: 0) == 0) { drag.grab(e); return true }
            }
            return false
        }

        override fun onTouchEvent(e: MotionEvent): Boolean {
            if (!drag.held && e.actionMasked == MotionEvent.ACTION_MOVE && pulled(e)) drag.grab(e)
            if (drag.held) drag.move(e)
            return true
        }
    }

    /** Moves the card with the finger; a pull of 1/4 of its height or a fast fling closes the sheet. */
    private inner class DragToClose {
        /** The finger has the card. */
        var held = false
            private set
        private var y0 = 0f
        private var t0 = 0L
        private var base = 0f

        /** Catches the card where the entry animation has it; what is left of a menu-style entry runs on under the finger. */
        fun grab(e: MotionEvent) {
            if (closing) return
            held = true
            card.animate().cancel(); scrim.animate().cancel()
            if (card.alpha < 1f || card.scaleX != 1f) card.animate().alpha(1f).scaleX(1f).scaleY(1f).setDuration(Motion.FAST).setInterpolator(Motion.standard).withEndAction(null).start()
            y0 = e.rawY; t0 = e.downTime; base = card.translationY
        }

        fun move(e: MotionEvent) {
            if (closing) { held = false; return }
            when (e.actionMasked) {
                MotionEvent.ACTION_MOVE -> {
                    card.translationY = maxOf(minOf(0f, base), base + e.rawY - y0)
                    if (card.height > 0) scrim.alpha = 1f - (card.translationY / card.height).coerceIn(0f, 1f) * 0.7f
                }
                MotionEvent.ACTION_UP, MotionEvent.ACTION_CANCEL -> {
                    held = false
                    val fast = e.rawY - y0 > ui.dp(40) && e.eventTime - t0 < 250
                    if (e.actionMasked == MotionEvent.ACTION_UP && (card.translationY > card.height / 4f || fast)) {
                        fromX = -1f; dismiss()
                    } else {
                        card.animate().translationY(keptBy).alpha(1f).scaleX(1f).scaleY(1f).setDuration(Motion.SLOW).setInterpolator(Motion.spring)
                            .withEndAction { if (kept != null) { release(); card.translationY = 0f } }.start()
                        scrim.animate().alpha(1f).setDuration(Motion.FAST).start()
                    }
                }
            }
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
                addView(ui.text(value, 20f, if (accentFirst && i == 0) pal.accentText else pal.fg, bold = true).apply { gravity = Gravity.CENTER; setSingleLine() })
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

/** A context without Android's autofill service: views made with it are never read or filled by one. */
class NoAutofill(base: Context) : ContextWrapper(base) {
    // "autofill" = Context.AUTOFILL_MANAGER_SERVICE (not visible to the compiler here).
    override fun getSystemService(name: String): Any? = if (name == "autofill") null else super.getSystemService(name)
}
