package com.erdevirlabs.ferrow

import android.animation.ValueAnimator
import android.graphics.Canvas
import android.graphics.Color
import android.graphics.LinearGradient
import android.graphics.Paint
import android.graphics.Path
import android.graphics.Shader
import android.os.SystemClock
import android.view.HapticFeedbackConstants
import android.view.View
import kotlin.math.abs
import kotlin.math.cos
import kotlin.math.hypot
import kotlin.math.pow
import kotlin.math.sin
import kotlin.math.sqrt

/**
 * "Pull down to refresh" as the Ferrow mark. The [page] slides down with the finger and uncovers a soft curtain that
 * hangs lowest under the finger. On it the wireframe globe of the app icon draws itself line by line; its arrow is the
 * last piece, so the mark is complete exactly when letting go would reload, and the icon's gradient floods the curtain.
 * While the page loads the globe turns and the arrow circles it; when the page is there the arrow flies off to the
 * right and the page springs back. [PageView] finds out when a pull starts; this is only the picture.
 */
class PullRefresh(private val ui: Ui, private val page: View) : View(ui.ctx) {
    private enum class Step { OFF, PULL, BACK, LOAD, CATCH, FLY }

    private val pal = ui.pal
    private val rest = ui.dp(76).toFloat()
    private val r = ui.dp(16).toFloat()
    private val quiet = Glass.mix(pal.bar, pal.accent, 0.10f) or 0xFF000000.toInt()
    private val deep = deeper(pal.accent)
    private val mid = Glass.mix(pal.accent, deep, 0.5f)
    private val line = Paint(Paint.ANTI_ALIAS_FLAG).apply { style = Paint.Style.STROKE }
    private val fill = Paint(Paint.ANTI_ALIAS_FLAG)
    private val flood = Paint(Paint.ANTI_ALIAS_FLAG)
    private val curtain = Path()
    private val head = Path()

    private var step = Step.OFF
    /** Share of the way to a reload; more than 1 = pulled further. */
    private var part = 0f
    private var ready = false
    /** 0 = quiet curtain, 1 = the icon's gradient everywhere. */
    private var lit = 0f
    /** Height of the uncovered place, how much further it hangs under the finger, and where the finger is. */
    private var open = 0f
    private var sag = 0f
    private var fingerX = 0f
    /** 0 = the mark as in the icon, 1 = the arrow circles the globe. */
    private var loose = 0f
    /** Place of the arrow on its way round (degrees; 0 = right, 90 = in front) and turn of the globe. */
    private var angle = 0f
    private var turn = 0f
    private var tilt = 0f
    private var fly = 0f
    private var last = 0L
    private var since = 0L
    private var litAnim: ValueAnimator? = null
    private var openAnim: ValueAnimator? = null
    private var flyAnim: ValueAnimator? = null
    private val away = Runnable { leave() }

    /** A reload started by a pull is running. */
    val busy get() = step == Step.LOAD || step == Step.CATCH || step == Step.FLY

    init {
        visibility = GONE
        importantForAccessibility = IMPORTANT_FOR_ACCESSIBILITY_NO
    }

    override fun onMeasure(w: Int, h: Int) = setMeasuredDimension(MeasureSpec.getSize(w), ui.dp(190))

    override fun onSizeChanged(w: Int, h: Int, ow: Int, oh: Int) {
        flood.shader = LinearGradient(0f, 0f, w.toFloat(), rest * 1.4f, pal.accent, deep, Shader.TileMode.CLAMP)
    }

    /** The finger is [px] below the place where the pull began, [x] from the left edge. */
    fun pull(px: Float, x: Float) {
        if (busy) return
        if (step != Step.PULL) {
            openAnim?.cancel()
            step = Step.PULL
            visibility = VISIBLE
            loose = 0f; angle = 0f; turn = 0f; tilt = 0f; fly = 0f
            fingerX = x
            light(false, now = true)
        }
        part = px.coerceAtLeast(0f) / ui.dp(TRIGGER_DP)
        fingerX += (x - fingerX) * 0.35f
        // Gets heavier past the point where it would reload.
        val over = (part - 1f).coerceAtLeast(0f)
        val more = 1f - 1f / (1f + over * 0.9f)
        place(rest * part.coerceAtMost(1f) + ui.dp(34) * more, ui.dp(22) * part.coerceAtMost(1f) + ui.dp(20) * more)
        if (ready != part >= 1f) {
            light(part >= 1f)
            if (ready) performHapticFeedback(HapticFeedbackConstants.CLOCK_TICK)
        }
    }

    /** The finger left the screen: true = reload now (the globe turns until [done]). */
    fun release(): Boolean {
        if (step != Step.PULL) return false
        if (!ready) { back(); return false }
        step = Step.LOAD
        part = 1f
        since = SystemClock.uptimeMillis()
        last = since
        val from = open; val hung = sag
        openAnim = run(420, Motion.spring) { place(from + (rest - from) * it, (hung * (1f - it)).coerceAtLeast(0f)) }
        postDelayed(away, LONGEST_MS)
        return true
    }

    /** Not pulled far enough, or the gesture was taken away. */
    fun back() {
        if (step != Step.PULL) return
        step = Step.BACK
        light(false)
        val from = open; val hung = sag; val p = part.coerceAtMost(1f)
        openAnim = run(Motion.MID, Motion.standard, { drop() }) { part = p * (1f - it); place(from * (1f - it), hung * (1f - it)) }
    }

    /** The page is there. A very fast one still shows the globe for a moment, else it looks like a flicker. */
    fun done() {
        if (step != Step.LOAD) return
        removeCallbacks(away)
        postDelayed(away, (SHORTEST_MS - (SystemClock.uptimeMillis() - since)).coerceAtLeast(0))
    }

    /** Another tab is on screen now: gone at once. */
    fun drop() {
        removeCallbacks(away)
        step = Step.OFF // first: a cancelled animator still reports its end
        listOf(litAnim, openAnim, flyAnim).forEach { it?.cancel() }
        part = 0f; ready = false; lit = 0f; open = 0f; sag = 0f
        page.translationY = 0f
        visibility = GONE
    }

    private fun leave() {
        removeCallbacks(away)
        if (step != Step.LOAD) return
        if (!Motion.on) { drop(); return }
        step = Step.CATCH
        invalidate()
    }

    /** The arrow is in front of the globe: off it goes, and the curtain closes behind it. */
    private fun flyOff() {
        step = Step.FLY
        openAnim?.cancel()
        val from = open
        flyAnim = run(FLY_MS, null) { fly = it; invalidate() }
        openAnim = run(CLOSE_MS, Motion.standard, { if (step == Step.FLY) drop() }, FLY_MS / 2) { place(from * (1f - it), 0f) }
    }

    private fun place(h: Float, hang: Float) {
        open = h.coerceAtLeast(0f); sag = hang
        page.translationY = open
        invalidate()
    }

    private fun light(on: Boolean, now: Boolean = false) {
        ready = on
        litAnim?.cancel()
        val from = lit; val to = if (on) 1f else 0f
        if (now) { lit = to; return }
        litAnim = run(if (on) 380 else Motion.MID, Motion.standard) { lit = from + (to - from) * it; invalidate() }
    }

    private fun run(ms: Long, curve: android.animation.TimeInterpolator?, end: () -> Unit = {}, delay: Long = 0, step: (Float) -> Unit) =
        ValueAnimator.ofFloat(0f, 1f).apply {
            duration = ms; startDelay = delay; interpolator = curve
            addUpdateListener { step(it.animatedValue as Float) }
            addListener(object : android.animation.AnimatorListenerAdapter() {
                private var cancelled = false
                override fun onAnimationCancel(a: android.animation.Animator) { cancelled = true }
                override fun onAnimationEnd(a: android.animation.Animator) { if (!cancelled) end() }
            })
            start()
        }

    override fun onDetachedFromWindow() { drop(); super.onDetachedFromWindow() }

    // ------------------------------------------------------------ picture

    /** One frame further while the globe turns. */
    private fun tick() {
        val now = SystemClock.uptimeMillis()
        val s = ((now - last) / 1000f).coerceIn(0f, 0.05f)
        last = now
        loose = (loose + s / 0.28f).coerceAtMost(1f)
        turn += s * 150f
        if (step == Step.LOAD) {
            tilt += (TILT - tilt) * (s * 7f).coerceAtMost(1f)
            angle -= s * 400f * (0.35f + 0.65f * loose)
        } else if (step == Step.CATCH) {
            tilt -= tilt * (s * 14f).coerceAtMost(1f)
            val left = ((angle - 90f) % 360f + 360f) % 360f
            val way = s * 760f
            if (left <= way || left > 359f) { angle = 90f; flyOff() } else angle -= way
        }
        invalidate()
    }

    override fun onDraw(c: Canvas) {
        if (step == Step.OFF || open <= 0f) return
        if (busy && Motion.on) tick()
        val w = width.toFloat()
        val wide = w * 0.46f
        val low = open + sag
        curtain.rewind()
        curtain.moveTo(0f, 0f); curtain.lineTo(w, 0f); curtain.lineTo(w, open)
        if (sag > 0.5f) {
            curtain.lineTo(fingerX + wide, open)
            curtain.cubicTo(fingerX + wide * 0.5f, open, fingerX + wide * 0.42f, low, fingerX, low)
            curtain.cubicTo(fingerX - wide * 0.42f, low, fingerX - wide * 0.5f, open, fingerX - wide, open)
        }
        curtain.lineTo(0f, open); curtain.close()

        // The mark is centred as a whole; the globe takes the middle once the arrow is off.
        val cx = w / 2f - 0.56f * r * (1f - loose)
        val cy = open - rest / 2f + sag * 0.3f
        fill.color = quiet
        c.drawPath(curtain, fill)
        c.save()
        c.clipPath(curtain)
        if (lit > 0f) c.drawCircle(cx, cy, lit * hypot(w * 0.62f, low), flood)
        val size = 0.72f + 0.28f * part.coerceAtMost(1f)
        c.translate(cx, cy)
        c.scale(size, size)
        val ink = Glass.mix(pal.accentText, Color.WHITE, (lit * 2f).coerceAtMost(1f))
        val front = sin(Math.toRadians(angle.toDouble())) > 0
        if (loose > 0f && !front) arrow(c, ink, behind = true)
        if (loose > 0f) trail(c, ink, behind = true)
        globe(c, ink)
        if (loose > 0f) trail(c, ink, behind = false)
        if (loose == 0f || front) arrow(c, ink, behind = false)
        c.restore()
    }

    /** Share of [part] between [a] and [b], eased. */
    private fun grown(a: Float, b: Float): Float {
        val t = ((part - a) / (b - a)).coerceIn(0f, 1f)
        return t * t * (3f - 2f * t)
    }

    /** Proportions of `ic_launcher_foreground.xml`, in radii of the globe. */
    private fun globe(c: Canvas, ink: Int) {
        // Makes room for the arrow while it goes round.
        val r = r * (1f - 0.12f * loose)
        val fade = if (step == Step.FLY) (1f - fly * 1.4f).coerceAtLeast(0f) else 1f
        if (fade == 0f) return
        line.color = ink
        line.strokeCap = Paint.Cap.BUTT
        // Rim: from the left, both ways round.
        val rim = 180f * grown(0.05f, 0.55f)
        line.strokeWidth = r * 0.2f
        line.alpha = (255 * fade).toInt()
        c.drawArc(-r, -r, r, r, 180f - rim, rim * 2f, false, line)
        // Meridians: open out of the middle line, later they wander over the front of the globe.
        val wide = grown(0.3f, 0.75f)
        line.strokeWidth = r * 0.14f
        if (wide > 0f) for (k in 0 until 8) {
            val a = Math.toRadians((22.5f + 45f * k + turn).toDouble())
            val seen = ((cos(a).toFloat() - 0.38f) / 0.3f).coerceIn(0f, 1f)
            if (seen == 0f) continue
            val x = r * sin(a).toFloat() * wide
            line.alpha = (255 * seen * wide * fade).toInt()
            c.drawArc(-abs(x), -r, abs(x), r, if (x > 0) -90f else 90f, 180f, false, line)
        }
        // Parallels grow from the middle.
        val long = r * sqrt(1f - 0.557f * 0.557f) * grown(0.45f, 0.85f)
        line.alpha = (255 * fade).toInt()
        if (long > 0f) { c.drawLine(-long, -r * 0.557f, long, -r * 0.557f, line); c.drawLine(-long, r * 0.557f, long, r * 0.557f, line) }
        // The equator is the shaft of the arrow; it lets go of the head when the page loads.
        val out = grown(0.55f, 1f)
        if (out > 0f) { line.strokeWidth = r * 0.24f; c.drawLine(-r, 0f, -r + r * (2f + 0.5f * (1f - loose)) * out, 0f, line) }
    }

    private fun orbit(a: Float): Pair<Float, Float> {
        val t = Math.toRadians(a.toDouble()); val k = Math.toRadians(tilt.toDouble())
        val x = (WAY + 0.22f * loose) * r * cos(t); val y = 0.66 * r * sin(t) * loose
        return (x * cos(k) - y * sin(k)).toFloat() to (x * sin(k) + y * cos(k)).toFloat()
    }

    private fun flown() = fly.pow(1.7f) * (width / 2f + ui.dp(70))

    private fun arrow(c: Canvas, ink: Int, behind: Boolean) {
        val out = grown(0.7f, 1f)
        if (out == 0f) return
        val at = orbit(angle)
        val x: Float; val y: Float; val dir: Float
        if (loose == 0f) { x = r * (-1f + (1f + WAY) * out) + r * 0.3f * (part - 1f).coerceIn(0f, 0.8f); y = 0f; dir = 0f }
        else {
            val ahead = orbit(angle - 4f)
            x = at.first + flown(); y = at.second * (1f - fly)
            dir = if (step == Step.FLY) 0f else Math.toDegrees(kotlin.math.atan2((ahead.second - at.second).toDouble(), (ahead.first - at.first).toDouble())).toFloat() * loose
        }
        val s = r * (1f - 0.22f * loose) * out
        head.rewind(); head.moveTo(s * 0.36f, 0f); head.lineTo(-s * 0.36f, -s * 0.46f); head.lineTo(-s * 0.36f, s * 0.46f); head.close()
        c.save()
        c.translate(x, y); c.rotate(dir)
        if (loose > 0f && !behind) { // keeps clear of the globe's lines
            line.color = mid; line.strokeWidth = r * 0.26f * loose * (1f - fly * 5f).coerceAtLeast(0.01f); line.strokeJoin = Paint.Join.ROUND
            c.drawPath(head, line)
        }
        fill.color = ink
        if (behind) fill.alpha = 165
        c.drawPath(head, fill)
        c.restore()
    }

    /** What the arrow leaves behind on its way, thinner and fainter towards the end. */
    private fun trail(c: Canvas, ink: Int, behind: Boolean) {
        line.strokeCap = Paint.Cap.BUTT
        if (step == Step.FLY) {
            if (behind) return
            val to = flown() - r * 0.4f; val from = to - ui.dp(110) * fly.coerceAtMost(0.8f)
            val y = orbit(90f).second * (1f - fly)
            for (i in 0 until PIECES) {
                val t = (i + 1f) / PIECES
                line.color = ink; line.alpha = (210 * t * t).toInt(); line.strokeWidth = r * 0.22f * t
                c.drawLine(from + (to - from) * i / PIECES, y, from + (to - from) * t, y, line)
            }
            return
        }
        val long = 150f * loose
        for (i in PIECES - 1 downTo 0) {
            val a = angle + 12f + long * i / PIECES; val b = angle + 12f + long * (i + 1) / PIECES
            if ((sin(Math.toRadians((a + b) / 2.0)) > 0) == behind) continue
            val t = 1f - i.toFloat() / PIECES
            val p = orbit(a); val q = orbit(b)
            line.color = ink; line.alpha = ((if (behind) 150 else 235) * t).toInt(); line.strokeWidth = r * 0.22f * t
            c.drawLine(p.first, p.second, q.first, q.second, line)
        }
    }

    private companion object {
        /** Finger way that reloads. */
        const val TRIGGER_DP = 112
        const val SHORTEST_MS = 900L
        const val LONGEST_MS = 15_000L
        const val FLY_MS = 380L
        const val CLOSE_MS = 300L
        const val PIECES = 24
        /** Half the arrow's way across, in radii: where its head sits in the icon. */
        const val WAY = 1.78f
        const val TILT = -20f

        /** The far end of the icon's gradient: its blue for the default accent, else a darker shade of the accent. */
        fun deeper(c: Int): Int {
            if (c == Palette.ACCENTS["sky"]) return 0xFF2563EB.toInt()
            val hsv = FloatArray(3).also { Color.colorToHSV(c, it) }
            hsv[1] = (hsv[1] + 0.08f).coerceAtMost(1f); hsv[2] *= 0.72f
            return Color.HSVToColor(hsv)
        }
    }
}
