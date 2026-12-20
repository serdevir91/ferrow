package com.erdevirlabs.ferrow

import android.animation.ArgbEvaluator
import android.animation.ObjectAnimator
import android.animation.StateListAnimator
import android.animation.TimeInterpolator
import android.animation.ValueAnimator
import android.app.Activity
import android.graphics.Bitmap
import android.graphics.RenderEffect
import android.graphics.Shader
import android.graphics.drawable.BitmapDrawable
import android.graphics.drawable.GradientDrawable
import android.graphics.drawable.LayerDrawable
import android.os.Build
import android.os.Handler
import android.os.Looper
import android.os.SystemClock
import android.view.PixelCopy
import android.view.View
import android.view.ViewGroup
import android.view.Window
import android.view.WindowManager
import android.view.animation.DecelerateInterpolator
import android.view.animation.PathInterpolator
import java.util.WeakHashMap
import kotlin.math.cos
import kotlin.math.exp
import kotlin.math.sin
import kotlin.math.sqrt

/**
 * Shared motion for the browser chrome: spring and ease curves, press feedback, colour fades and the
 * crossfade over recreate(). Every animation here goes through ValueAnimator / ViewPropertyAnimator, so the
 * system "Remove animations" setting (animator duration 0) jumps straight to the end state; [on] lets callers
 * skip work that only makes sense while something moves.
 */
object Motion {
    /** False when the user turned animations off (animator duration scale 0). */
    val on: Boolean get() = ValueAnimator.areAnimatorsEnabled()

    /**
     * Damped spring as a plain interpolator (no androidx SpringAnimation): [damping] below 1 overshoots a little.
     * Settles at t = 1 for the default stiffness.
     */
    class Spring(private val damping: Float = 0.72f, private val stiffness: Float = 10f) : TimeInterpolator {
        private val wd = stiffness * sqrt(1f - damping * damping)
        override fun getInterpolation(t: Float): Float {
            if (t >= 1f) return 1f
            val e = exp(-damping * stiffness * t)
            return 1f - e * (cos(wd * t) + damping * stiffness / wd * sin(wd * t))
        }
    }

    /** Lively entry (sheets, cards, notices): a few percent of overshoot. */
    val spring: TimeInterpolator = Spring()
    /** Entry without overshoot (scrims, blur, fades). */
    val enter: TimeInterpolator = PathInterpolator(0.05f, 0.7f, 0.1f, 1f)
    /** Leaving: starts slow, ends fast. */
    val exit: TimeInterpolator = PathInterpolator(0.3f, 0f, 0.8f, 0.15f)
    /** Moves inside the screen (crossfades, colour changes). */
    val standard: TimeInterpolator = PathInterpolator(0.2f, 0f, 0f, 1f)
    val decelerate: TimeInterpolator = DecelerateInterpolator(1.6f)

    /** Scale-down while pressed (StateListAnimator, so it never steals the view's touch listener). */
    fun press(v: View, scale: Float = 0.92f) {
        val down = android.animation.AnimatorSet().apply {
            playTogether(ObjectAnimator.ofFloat(v, View.SCALE_X, scale), ObjectAnimator.ofFloat(v, View.SCALE_Y, scale))
            duration = 90; interpolator = standard
        }
        val up = android.animation.AnimatorSet().apply {
            playTogether(ObjectAnimator.ofFloat(v, View.SCALE_X, 1f), ObjectAnimator.ofFloat(v, View.SCALE_Y, 1f))
            duration = 260; interpolator = spring
        }
        v.stateListAnimator = StateListAnimator().apply {
            addState(intArrayOf(android.R.attr.state_pressed), down)
            addState(intArrayOf(), up)
        }
    }

    /** Press feedback for every tappable view under [root] that has none yet; wide rows shrink less. */
    fun pressAll(root: View) {
        if (root.isClickable && root.hasOnClickListeners() && root.stateListAnimator == null)
            press(root, if (root.layoutParams?.width == ViewGroup.LayoutParams.MATCH_PARENT) 0.98f else 0.93f)
        if (root is ViewGroup) for (i in 0 until root.childCount) pressAll(root.getChildAt(i))
    }

    /** Fades a colour from [from] to [to]; [set] gets every step (and the end colour at once when animations are off). */
    fun color(from: Int, to: Int, duration: Long = 260, set: (Int) -> Unit): ValueAnimator? {
        if (from == to || !on) { set(to); return null }
        return ValueAnimator.ofObject(ArgbEvaluator(), from, to).apply {
            this.duration = duration
            interpolator = standard
            addUpdateListener { set(it.animatedValue as Int) }
            start()
        }
    }

    // ------------------------------------------------------------ crossfade over recreate()

    private var snapshot: Bitmap? = null
    private var snapshotOf: String? = null
    private var snapshotAt = 0L

    /**
     * recreate() with a crossfade: the current window is copied (PixelCopy, GPU side) and the new activity
     * fades that picture out ([fadeIn]), so theme and accent changes never jump.
     */
    fun recreate(a: Activity) {
        val w = a.window
        val d = w.decorView
        if (!on || d.width == 0 || d.height == 0 || a.isFinishing) { a.recreate(); return }
        val bmp = try { Bitmap.createBitmap(d.width, d.height, Bitmap.Config.ARGB_8888) } catch (e: Throwable) { null }
        if (bmp == null) { a.recreate(); return }
        try {
            PixelCopy.request(w, bmp, { res ->
                if (res == PixelCopy.SUCCESS) { snapshot?.recycle(); snapshot = bmp; snapshotOf = a.javaClass.name; snapshotAt = SystemClock.uptimeMillis() }
                else bmp.recycle()
                if (!a.isFinishing && !a.isDestroyed) a.recreate()
            }, Handler(Looper.getMainLooper()))
        } catch (e: Throwable) { bmp.recycle(); a.recreate() }
    }

    /** Call at the end of onCreate: fades out the picture [recreate] took of the old window. */
    fun fadeIn(a: Activity) {
        val bmp = snapshot ?: return
        val mine = snapshotOf == a.javaClass.name && SystemClock.uptimeMillis() - snapshotAt < 4000
        snapshot = null; snapshotOf = null
        if (!mine) { bmp.recycle(); return }
        val d = a.window.decorView
        val pic = BitmapDrawable(a.resources, bmp)
        d.post {
            pic.setBounds(0, 0, d.width, d.height)
            d.overlay.add(pic)
            ValueAnimator.ofInt(255, 0).apply {
                duration = 360
                startDelay = 60 // first real frame of the new window is ready
                interpolator = standard
                addUpdateListener { pic.alpha = it.animatedValue as Int }
                addListener(object : android.animation.AnimatorListenerAdapter() {
                    override fun onAnimationEnd(x: android.animation.Animator) { d.overlay.remove(pic); bmp.recycle() }
                })
                start()
            }
        }
    }
}

/**
 * Glass look: translucent tinted surfaces with a soft vertical sheen (no strokes, owner rule), and a blur of
 * what lies behind an overlay on Android 12+. Blur is only on while a sheet, dialog or the tab manager is open,
 * never while the page scrolls on its own.
 */
object Glass {
    /** RenderEffect blur (Android 12+). */
    val blurs: Boolean get() = Build.VERSION.SDK_INT >= 31

    fun mix(a: Int, b: Int, f: Float): Int {
        fun ch(s: Int) = (((a shr s) and 0xFF) * (1 - f) + ((b shr s) and 0xFF) * f).toInt() and 0xFF
        return (ch(24) shl 24) or (ch(16) shl 16) or (ch(8) shl 8) or ch(0)
    }

    fun alpha(c: Int, a: Int) = (c and 0x00FFFFFF) or (a.coerceIn(0, 255) shl 24)

    /** The lit top of a surface: toward white, stronger on light themes, faint on pure black. */
    fun sheen(pal: Palette, c: Int): Int {
        val k = when { pal.light -> 0.55f; c and 0xFFFFFF == 0 -> 0.035f; else -> 0.06f }
        return mix(c or 0xFF000000.toInt(), 0xFFFFFFFF.toInt(), k)
    }

    /** How opaque a glass surface is: see-through only where something blurred lies behind it. */
    fun opacity(pal: Palette, blurred: Boolean): Int = when {
        !blurred -> 0xF7
        pal.bg == 0xFF000000.toInt() -> 0xE6 // AMOLED stays inky
        pal.light -> 0xD9
        else -> 0xD6
    }

    /**
     * Glass surface: [base] at [opacity] with a sheen over its top third. [radii] = 8 corner radii in px
     * (null = [radiusDp] on every corner, capped at [Ui.MAX_RADIUS]).
     */
    fun surface(ui: Ui, base: Int, radiusDp: Int = Ui.MAX_RADIUS, opacity: Int = opacity(ui.pal, blurs), radii: FloatArray? = null) =
        GradientDrawable(GradientDrawable.Orientation.TOP_BOTTOM,
            intArrayOf(alpha(sheen(ui.pal, base), opacity), alpha(base, opacity), alpha(base, opacity))).apply {
            if (radii != null) cornerRadii = radii else cornerRadius = ui.dp(minOf(radiusDp, Ui.MAX_RADIUS)).toFloat()
        }

    /**
     * Opaque bar surface (address-bar dock, tab strip, bottom toolbar): [Palette.bar] at the system-bar side,
     * the sheen on the page side ([pageBelow] true = page below the bar), so bar and page meet on the lit edge.
     */
    fun bar(pal: Palette, pageBelow: Boolean): GradientDrawable {
        val lit = mix(pal.bar, sheen(pal, pal.bar), 0.55f)
        return GradientDrawable(GradientDrawable.Orientation.TOP_BOTTOM,
            if (pageBelow) intArrayOf(pal.bar, pal.bar, lit) else intArrayOf(lit, pal.bar, pal.bar))
    }

    /** The colour of the edge [bar] shows toward the page. */
    fun barEdge(pal: Palette) = mix(pal.bar, sheen(pal, pal.bar), 0.55f)

    /**
     * Soft fades over the page edges (a view's foreground), so bars and page never meet on a hard line.
     * [top] / [bottom] = colour of the neighbour on that side, 0 = no fade there.
     */
    fun edges(ui: Ui, top: Int, bottom: Int): LayerDrawable? {
        val layers = ArrayList<GradientDrawable>()
        val g = ArrayList<Int>()
        if (top != 0) { layers.add(GradientDrawable(GradientDrawable.Orientation.TOP_BOTTOM, intArrayOf(alpha(top, 0x8C), alpha(top, 0x26), alpha(top, 0)))); g.add(android.view.Gravity.TOP) }
        if (bottom != 0) { layers.add(GradientDrawable(GradientDrawable.Orientation.BOTTOM_TOP, intArrayOf(alpha(bottom, 0x8C), alpha(bottom, 0x26), alpha(bottom, 0)))); g.add(android.view.Gravity.BOTTOM) }
        if (layers.isEmpty()) return null
        return LayerDrawable(layers.toTypedArray()).apply {
            layers.indices.forEach { i ->
                setLayerGravity(i, g[i] or android.view.Gravity.FILL_HORIZONTAL)
                setLayerHeight(i, ui.dp(10))
            }
        }
    }

    // ------------------------------------------------------------ blur behind overlays

    private class Blur { var count = 0; var r = 0f; var anim: ValueAnimator? = null }
    private val held = WeakHashMap<View, Blur>()

    /**
     * Blurs [target] (RenderEffect, Android 12+) while at least one overlay holds it: [on] true = one more
     * holder, false = one less. The radius animates in and out; at 0 the effect is removed so no offscreen
     * layer stays alive while the page scrolls.
     */
    fun hold(target: View?, on: Boolean, radiusDp: Int = 18, animate: Boolean = true) {
        if (!blurs || target == null) return
        val b = held.getOrPut(target) { Blur() }
        b.count = (b.count + if (on) 1 else -1).coerceAtLeast(0)
        val to = if (b.count > 0) target.resources.displayMetrics.density * radiusDp else 0f
        b.anim?.cancel()
        if (!animate || !Motion.on || !target.isAttachedToWindow) { set(target, b, to); return }
        b.anim = ValueAnimator.ofFloat(b.r, to).apply {
            duration = if (to > 0f) 200 else 160 // short: each step re-blurs the whole screen
            interpolator = if (to > 0f) Motion.enter else Motion.standard
            addUpdateListener { set(target, b, it.animatedValue as Float) }
            start()
        }
    }

    /** Drops every blur at once (activity rebuilt its views). */
    fun clear(target: View?) {
        if (!blurs || target == null) return
        held.remove(target)?.let { it.anim?.cancel() }
        target.setRenderEffect(null)
    }

    private fun set(v: View, b: Blur, r: Float) {
        b.r = r
        if (Build.VERSION.SDK_INT < 31) return
        v.setRenderEffect(if (r < 0.5f) null else RenderEffect.createBlurEffect(r, r, Shader.TileMode.CLAMP))
    }

    /** Window blur behind a dialog window (compositor side, Android 12+, when the device allows it). */
    fun blurBehind(w: Window?, ui: Ui): Boolean {
        if (w == null || Build.VERSION.SDK_INT < 31) return false
        val wm = ui.ctx.getSystemService(WindowManager::class.java)
        if (wm?.isCrossWindowBlurEnabled != true) return false
        w.addFlags(WindowManager.LayoutParams.FLAG_BLUR_BEHIND)
        w.attributes = w.attributes.apply { blurBehindRadius = ui.dp(22) }
        return true
    }

    /** Can a separate window blur what is behind it right now? */
    fun windowBlur(ui: Ui): Boolean = Build.VERSION.SDK_INT >= 31 &&
        ui.ctx.getSystemService(WindowManager::class.java)?.isCrossWindowBlurEnabled == true
}
