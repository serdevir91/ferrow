package com.erdevirlabs.ferrow

import android.animation.ValueAnimator
import android.graphics.Canvas
import android.graphics.Outline
import android.graphics.Paint
import android.graphics.Path
import android.os.SystemClock
import android.view.HapticFeedbackConstants
import android.view.View
import android.view.ViewOutlineProvider
import android.view.animation.LinearInterpolator
import kotlin.math.cos
import kotlin.math.min
import kotlin.math.sin

/**
 * The disc of "pull down to refresh". It comes out from under the top edge of the page with the finger while its arrow
 * draws itself, takes the accent colour when letting go would reload ([ready]), turns while the page loads and shrinks
 * away. [PageView] finds out when a pull starts; this is only the picture.
 */
class PullRefresh(private val ui: Ui) : View(ui.ctx) {
    private val pal = ui.pal
    private val size = ui.dp(42)
    private val rest = ui.dp(22).toFloat()
    private val far = ui.dp(84).toFloat()
    private val ring = Paint(Paint.ANTI_ALIAS_FLAG).apply { style = Paint.Style.STROKE; strokeWidth = ui.dp(5) / 2f; strokeCap = Paint.Cap.ROUND }
    private val fill = Paint(Paint.ANTI_ALIAS_FLAG)
    private val head = Paint(Paint.ANTI_ALIAS_FLAG)
    private val tip = Path()
    /** Share of the way to a reload; more than 1 = pulled further. */
    private var part = 0f
    /** 0 = quiet disc, 1 = accent disc. */
    private var lit = 0f
    private var turn = 0f
    private var ready = false
    private var litAnim: ValueAnimator? = null
    private var spin: ValueAnimator? = null
    private var since = 0L
    private val away = Runnable { leave() }

    /** A reload started by a pull is running. */
    val busy get() = spin != null

    init {
        visibility = GONE
        elevation = ui.dp(4).toFloat()
        outlineProvider = object : ViewOutlineProvider() { override fun getOutline(v: View, o: Outline) = o.setOval(0, 0, v.width, v.height) }
        importantForAccessibility = IMPORTANT_FOR_ACCESSIBILITY_NO
    }

    override fun onMeasure(w: Int, h: Int) = setMeasuredDimension(size, size)

    /** The finger is [px] below the place where the pull began. */
    fun pull(px: Float) {
        if (busy) return
        if (visibility != VISIBLE || part == 0f) { animate().cancel(); visibility = VISIBLE; alpha = 1f; scaleX = 1f; scaleY = 1f; turn = 0f; light(false, now = true) }
        part = px.coerceAtLeast(0f) / ui.dp(TRIGGER_DP)
        // Goes with the finger at half speed and gets heavier past the point where it would reload.
        val way = if (part <= 1f) part else 1f + (1f - 1f / (1f + (part - 1f) * 0.8f)) * 0.7f
        translationY = -size + (size + rest) * way.coerceAtMost(1f) + (far - rest) * (way - 1f).coerceAtLeast(0f)
        if (ready != part >= 1f) {
            light(part >= 1f)
            if (ready) {
                performHapticFeedback(HapticFeedbackConstants.CLOCK_TICK)
                if (Motion.on) { scaleX = 1.14f; scaleY = 1.14f; animate().scaleX(1f).scaleY(1f).setDuration(Motion.SLOW).setInterpolator(Motion.spring).start() }
            }
        }
        invalidate()
    }

    /** The finger left the screen: true = reload now (the disc stays and turns until [done]). */
    fun release(): Boolean {
        if (busy) return false
        if (!ready) { back(); return false }
        since = SystemClock.uptimeMillis()
        animate().translationY(rest).scaleX(1f).scaleY(1f).setDuration(Motion.MID).setInterpolator(Motion.enter).start()
        spin = ValueAnimator.ofFloat(0f, 1f).apply {
            duration = 900; repeatCount = ValueAnimator.INFINITE; interpolator = LinearInterpolator()
            addUpdateListener { turn = it.animatedValue as Float; invalidate() }
            start()
        }
        postDelayed(away, LONGEST_MS)
        return true
    }

    /** Not pulled far enough, or the gesture was taken away. */
    fun back() {
        if (busy || visibility != VISIBLE) return
        part = 0f
        animate().translationY(-size.toFloat()).setDuration(Motion.MID).setInterpolator(Motion.standard).withEndAction { if (!busy && part == 0f) visibility = GONE }.start()
    }

    /** The page is there. A very fast one still shows the turn for a moment, else it looks like a flicker. */
    fun done() {
        if (!busy) return
        removeCallbacks(away)
        postDelayed(away, (SHORTEST_MS - (SystemClock.uptimeMillis() - since)).coerceAtLeast(0))
    }

    /** Another tab is on screen now: gone at once. */
    fun drop() {
        removeCallbacks(away)
        spin?.cancel(); spin = null
        litAnim?.cancel()
        animate().cancel()
        part = 0f; ready = false
        visibility = GONE
    }

    private fun leave() {
        removeCallbacks(away)
        if (!busy) return
        if (!Motion.on) { drop(); return }
        animate().scaleX(0f).scaleY(0f).alpha(0f).setDuration(Motion.MID).setInterpolator(Motion.exit).withEndAction { drop() }.start()
    }

    private fun light(on: Boolean, now: Boolean = false) {
        ready = on
        litAnim?.cancel()
        val to = if (on) 1f else 0f
        if (now || !Motion.on) { lit = to; return }
        litAnim = ValueAnimator.ofFloat(lit, to).apply { duration = Motion.FAST; addUpdateListener { lit = it.animatedValue as Float; invalidate() }; start() }
    }

    override fun onDetachedFromWindow() { drop(); super.onDetachedFromWindow() }

    override fun onDraw(c: Canvas) {
        val m = size / 2f
        val r = ui.dp(9).toFloat()
        fill.color = Glass.mix(pal.card, pal.accent, lit)
        c.drawCircle(m, m, m, fill)
        val ink = Glass.mix(pal.accentText, pal.onAccent, lit)
        ring.color = ink; head.color = ink
        val start: Float; val sweep: Float
        if (busy) {
            // The arc breathes while it turns.
            sweep = 170f + 90f * sin(turn * 2 * Math.PI).toFloat()
            start = turn * 360f * 2 - sweep / 2
        } else {
            ring.alpha = (90 + 165 * min(part, 1f)).toInt(); head.alpha = ring.alpha
            sweep = 285f * min(part, 1f)
            start = -90f + 60f * part
        }
        c.drawArc(m - r, m - r, m + r, m + r, start, sweep, false, ring)
        if (busy || sweep < 40f) return
        // Arrow head at the end of the arc, pointing on along it.
        val a = Math.toRadians((start + sweep).toDouble())
        val x = m + r * cos(a).toFloat(); val y = m + r * sin(a).toFloat()
        val s = ui.dp(5) * min(part, 1f)
        c.save()
        c.translate(x, y); c.rotate(start + sweep + 90f)
        tip.rewind(); tip.moveTo(s * 1.1f, 0f); tip.lineTo(-s * 0.3f, -s); tip.lineTo(-s * 0.3f, s); tip.close()
        c.drawPath(tip, head)
        c.restore()
    }

    private companion object {
        /** Finger way that reloads. */
        const val TRIGGER_DP = 112
        const val SHORTEST_MS = 650L
        const val LONGEST_MS = 15_000L
    }
}
