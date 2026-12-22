package com.erdevirlabs.ferrow

import android.app.Activity
import android.app.AlertDialog
import android.content.Context
import android.content.res.ColorStateList
import android.content.res.Configuration
import android.graphics.Bitmap
import android.graphics.Color
import android.graphics.Matrix
import android.graphics.drawable.GradientDrawable
import android.graphics.drawable.RippleDrawable
import android.os.Build
import android.util.TypedValue
import android.view.Gravity
import android.view.View
import android.view.WindowInsets
import android.view.WindowInsetsController
import android.widget.ImageView
import android.widget.LinearLayout
import android.widget.TextView

/** Colors of the browser chrome for the chosen theme and accent. */
data class Palette(
    val bar: Int, val pill: Int, val fg: Int, val dim: Int, val bg: Int, val card: Int,
    val stroke: Int, val accent: Int, val light: Boolean,
) {
    /** Text color on an accent fill: dark on bright accents (sky), white on the rest. */
    val onAccent: Int get() = on(accent)
    /** The accent as text or icon on a page or card: darker in the light theme, where sky on white is hard to read. */
    val accentText: Int = if (light) readable(accent) else accent

    companion object {
        /** Text color on a fill of [color] (the [onAccent] rule). */
        fun on(color: Int): Int {
            val r = color shr 16 and 0xFF; val g = color shr 8 and 0xFF; val b = color and 0xFF
            return if (r * 299 + g * 587 + b * 114 > 153_000) 0xFF0B1220.toInt() else 0xFFFFFFFF.toInt()
        }

        /** [color] darkened until white behind it gives a contrast of 4.5 (WCAG AA). */
        private fun readable(color: Int): Int {
            val hsv = FloatArray(3).also { android.graphics.Color.colorToHSV(color, it) }
            var c = color
            while (hsv[2] > 0.2f && 1.05f / (android.graphics.Color.luminance(c) + 0.05f) < 4.5f) {
                hsv[2] -= 0.03f; hsv[1] = minOf(1f, hsv[1] + 0.02f)
                c = android.graphics.Color.HSVToColor(hsv)
            }
            return c
        }

        val ACCENTS = linkedMapOf(
            "sky" to 0xFF38BDF8.toInt(), "orange" to 0xFFFF7A1A.toInt(), "blue" to 0xFF3D8BFF.toInt(), "green" to 0xFF2DBE6C.toInt(),
            "purple" to 0xFF9B6BFF.toInt(), "red" to 0xFFFF4D5E.toInt(), "teal" to 0xFF14B8A6.toInt(),
        )

        /** Incognito: always dark, violet tint, so it never looks like a normal window. */
        fun incognito(p: Prefs): Palette = Palette(0xFF1D1828.toInt(), 0xFF2E2740.toInt(), 0xFFEDE9F6.toInt(), 0xFF9C94AE.toInt(),
            0xFF15111D.toInt(), 0xFF241E33.toInt(), 0xFF3A3150.toInt(), ACCENTS[p.accent] ?: ACCENTS.getValue("sky"), false)

        fun of(ctx: Context, p: Prefs, incognito: Boolean): Palette = if (incognito) incognito(p) else of(ctx, p)

        fun of(ctx: Context, p: Prefs): Palette {
            val accent = ACCENTS[p.accent] ?: ACCENTS.getValue("sky")
            val theme = if (p.theme == "system") {
                val night = ctx.resources.configuration.uiMode and Configuration.UI_MODE_NIGHT_MASK == Configuration.UI_MODE_NIGHT_YES
                if (night) "dark" else "light"
            } else p.theme
            return when (theme) {
                "light" -> Palette(0xFFF3F4F6.toInt(), 0xFFE4E6EA.toInt(), 0xFF1B1D21.toInt(), 0xFF6B7078.toInt(),
                    0xFFFFFFFF.toInt(), 0xFFFFFFFF.toInt(), 0xFFD5D8DD.toInt(), accent, true)
                "black" -> Palette(0xFF000000.toInt(), 0xFF1A1A1A.toInt(), 0xFFEDEDED.toInt(), 0xFF8A8A8A.toInt(),
                    0xFF000000.toInt(), 0xFF121212.toInt(), 0xFF2A2A2A.toInt(), accent, false)
                else -> Palette(0xFF15171A.toInt(), 0xFF262A30.toInt(), 0xFFECEEF1.toInt(), 0xFF8A9099.toInt(),
                    0xFF0F1113.toInt(), 0xFF1E2126.toInt(), 0xFF30353C.toInt(), accent, false)
            }
        }
    }
}

/** Small view helpers shared by the activities (no androidx). */
class Ui(val ctx: Activity, val pal: Palette) {
    /** [systemBars] ran once: later colour changes fade. */
    private var barsSet = false

    init { Notice.known(this) }

    fun dp(v: Int) = TypedValue.applyDimension(TypedValue.COMPLEX_UNIT_DIP, v.toFloat(), ctx.resources.displayMetrics).toInt()

    fun round(color: Int, radius: Int, stroke: Int = 0, strokeColor: Int = 0) = GradientDrawable().apply {
        // Owner: no pill-round corners; every shape stays a softly rounded rectangle.
        setColor(color); cornerRadius = dp(minOf(radius, MAX_RADIUS)).toFloat()
        if (stroke > 0) setStroke(dp(stroke), strokeColor)
    }

    /** [color] with alpha [a] (0..255), for accent-tinted fills and strokes. */
    fun tint(color: Int, a: Int) = (color and 0x00FFFFFF) or (a shl 24)

    fun ripple(content: android.graphics.drawable.Drawable? = null, radius: Int = 20): RippleDrawable {
        val mask = round(Color.WHITE, radius)
        return RippleDrawable(ColorStateList.valueOf((pal.fg and 0x00FFFFFF) or 0x33000000), content, mask)
    }

    fun icon(res: Int, sizeDp: Int = 46, padDp: Int = 11, tint: Int = pal.fg, desc: String? = null, onClick: (() -> Unit)? = null) = ImageView(ctx).apply {
        setImageResource(res)
        contentDescription = desc
        imageTintList = ColorStateList.valueOf(tint)
        setPadding(dp(padDp), dp(padDp), dp(padDp), dp(padDp))
        layoutParams = LinearLayout.LayoutParams(dp(sizeDp), dp(sizeDp))
        if (onClick != null) {
            background = ripple(radius = sizeDp / 2)
            isClickable = true
            setOnClickListener { onClick() }
            Motion.press(this, 0.86f)
        }
    }

    fun text(s: CharSequence, size: Float = 15f, color: Int = pal.fg, bold: Boolean = false) = TextView(ctx).apply {
        text = s
        textSize = size
        setTextColor(color)
        if (bold) setTypeface(typeface, android.graphics.Typeface.BOLD)
    }

    fun row(vararg views: View) = LinearLayout(ctx).apply {
        orientation = LinearLayout.HORIZONTAL
        gravity = Gravity.CENTER_VERTICAL
        views.forEach { addView(it) }
    }

    /** Alert dialog on a glass card (radius 10, no outline) with the screen behind it blurred where the device can. */
    fun dialog(): AlertDialog.Builder = object : AlertDialog.Builder(ctx,
        if (pal.light) android.R.style.Theme_DeviceDefault_Light_Dialog_Alert else android.R.style.Theme_DeviceDefault_Dialog_Alert) {
        override fun create(): AlertDialog = super.create().also { d ->
            val w = d.window ?: return@also
            val blurred = Glass.blurBehind(w, this@Ui)
            w.setBackgroundDrawable(android.graphics.drawable.InsetDrawable(
                Glass.surface(this@Ui, pal.card, opacity = Glass.opacity(pal, blurred)), dp(16), dp(24), dp(16), dp(24)))
            w.setDimAmount(if (blurred) 0.28f else 0.5f)
        }
    }

    /** Colors the system bars and pads [root] for them (edge to edge on Android 15+). */
    fun systemBars(root: View, statusColor: Int = pal.bar, navColor: Int = pal.bar) {
        // Later colour changes fade (ArgbEvaluator); the first call sets them at once (no fade from the theme default
        // at every start). Android 15+ draws the bars over our own root background instead.
        if (Build.VERSION.SDK_INT < 35) {
            @Suppress("DEPRECATION") val w = ctx.window
            if (!barsSet) { @Suppress("DEPRECATION") run { w.statusBarColor = statusColor; w.navigationBarColor = navColor } }
            else {
                @Suppress("DEPRECATION") Motion.color(w.statusBarColor, statusColor) { @Suppress("DEPRECATION") w.statusBarColor = it }
                @Suppress("DEPRECATION") Motion.color(w.navigationBarColor, navColor) { @Suppress("DEPRECATION") w.navigationBarColor = it }
            }
            barsSet = true
        }
        if (Build.VERSION.SDK_INT >= 30) {
            val mask = WindowInsetsController.APPEARANCE_LIGHT_STATUS_BARS or WindowInsetsController.APPEARANCE_LIGHT_NAVIGATION_BARS
            ctx.window.insetsController?.setSystemBarsAppearance(if (pal.light) mask else 0, mask)
        } else {
            @Suppress("DEPRECATION")
            ctx.window.decorView.systemUiVisibility = if (pal.light)
                View.SYSTEM_UI_FLAG_LIGHT_STATUS_BAR or View.SYSTEM_UI_FLAG_LIGHT_NAVIGATION_BAR else 0
        }
        root.setOnApplyWindowInsetsListener { v, insets ->
            if (Build.VERSION.SDK_INT >= 30) {
                val b = insets.getInsets(WindowInsets.Type.systemBars() or WindowInsets.Type.ime())
                v.setPadding(b.left, b.top, b.right, b.bottom)
            } else {
                @Suppress("DEPRECATION")
                v.setPadding(insets.systemWindowInsetLeft, insets.systemWindowInsetTop, insets.systemWindowInsetRight, insets.systemWindowInsetBottom)
            }
            insets
        }
    }

    companion object {
        /** Largest corner radius (dp) of any Ferrow shape. */
        const val MAX_RADIUS = 10

        /** Light themes need a light framework theme so dialogs, menus and the page color scheme match. */
        fun applyTheme(a: Activity, p: Prefs, incognito: Boolean = false): Palette {
            val pal = Palette.of(a, p, incognito)
            a.setTheme(if (pal.light) android.R.style.Theme_DeviceDefault_Light_NoActionBar else android.R.style.Theme_DeviceDefault_NoActionBar)
            return pal
        }
    }
}

/** ImageView that scales its picture to the view width and shows the top part (tab thumbnails). */
class TopCropImageView(ctx: Context) : ImageView(ctx) {
    init { scaleType = ScaleType.MATRIX }

    override fun setFrame(l: Int, t: Int, r: Int, b: Int): Boolean {
        val d = drawable
        if (d != null && d.intrinsicWidth > 0) {
            // Cover the whole view (no empty band), top aligned, centred sideways.
            val w = (r - l).toFloat(); val h = (b - t).toFloat()
            val s = maxOf(w / d.intrinsicWidth, h / d.intrinsicHeight)
            imageMatrix = Matrix().apply { setScale(s, s); postTranslate((w - d.intrinsicWidth * s) / 2f, 0f) }
        }
        return super.setFrame(l, t, r, b)
    }

    fun show(b: Bitmap?) {
        setImageBitmap(b)
        requestLayout()
    }
}
