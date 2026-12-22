package com.erdevirlabs.ferrow

import android.content.Context
import android.os.SystemClock
import android.view.KeyEvent
import android.view.MotionEvent
import android.view.ViewConfiguration
import android.view.inputmethod.EditorInfo
import android.view.inputmethod.InputConnection
import android.webkit.WebView
import kotlin.math.abs

/**
 * WebView of a tab. Knows when the user really touched it (the page cannot fake this, unlike the tap report of the
 * page script), and in [incognito] asks the keyboard not to learn from page fields.
 */
class PageView(ctx: Context, private val incognito: Boolean) : WebView(ctx) {
    @Volatile private var touchedAt = -TOUCH_MS

    /** The user touched the page or pressed a key in it a moment ago. */
    val touched: Boolean get() = SystemClock.uptimeMillis() - touchedAt < TOUCH_MS

    /**
     * May the page start sound and video by itself? As in Chrome: not before the first tap on the page or the
     * first use of the camera or microphone, so that calls and "next video" work and a fresh page stays quiet.
     */
    var mayPlay: Boolean
        get() = !settings.mediaPlaybackRequiresUserGesture
        set(on) { if (on != mayPlay) settings.mediaPlaybackRequiresUserGesture = !on }

    /**
     * Camera or microphone is about to be allowed: the page may play the stream. A video element that was there before
     * the first tap stays locked by the engine, so streams that wait in one are started here.
     */
    fun streamAllowed() {
        mayPlay = true
        loadUrl("javascript:$PLAY_STREAMS_JS")
    }

    private val slop = ViewConfiguration.get(ctx).scaledTouchSlop
    private var downX = 0f
    private var downY = 0f

    override fun dispatchTouchEvent(e: MotionEvent): Boolean {
        when (e.actionMasked) {
            MotionEvent.ACTION_DOWN -> { downX = e.x; downY = e.y }
            MotionEvent.ACTION_UP -> {
                touchedAt = SystemClock.uptimeMillis()
                if (abs(e.x - downX) <= slop && abs(e.y - downY) <= slop) mayPlay = true
            }
        }
        return super.dispatchTouchEvent(e)
    }

    override fun dispatchKeyEvent(e: KeyEvent): Boolean {
        if (e.action == KeyEvent.ACTION_UP && (e.keyCode == KeyEvent.KEYCODE_ENTER || e.keyCode == KeyEvent.KEYCODE_SPACE || e.keyCode == KeyEvent.KEYCODE_DPAD_CENTER))
            touchedAt = SystemClock.uptimeMillis()
        return super.dispatchKeyEvent(e)
    }

    override fun onCreateInputConnection(out: EditorInfo): InputConnection? {
        val c = super.onCreateInputConnection(out)
        if (incognito) out.imeOptions = out.imeOptions or EditorInfo.IME_FLAG_NO_PERSONALIZED_LEARNING
        return c
    }

    companion object {
        /** A string that evaluateJavascript gave back, or "". */
        fun text(json: String?): String = try { org.json.JSONTokener(json ?: "").nextValue() as? String ?: "" } catch (e: org.json.JSONException) { "" }

        /**
         * Origin of the page that is really in [view], as its document says (`location` cannot be faked). Not
         * `WebView.getUrl()`: that is already the next address while Ferrow loads it and the old page still runs.
         * [done] gets null for pages without a web origin and when there is no view.
         */
        fun realOrigin(view: WebView?, done: (String?) -> Unit) {
            if (view == null) return done(null)
            view.evaluateJavascript("location.origin") { done(text(it).takeIf(WebRules::isWeb)) }
        }

        private const val TOUCH_MS = 8000L
        private const val PLAY_STREAMS_JS = "void(function(){var n=0,t=setInterval(function(){" +
            "document.querySelectorAll('video[autoplay],audio[autoplay]').forEach(function(m){if(m.srcObject&&m.paused)m.play().catch(function(){})});" +
            "if(++n>12)clearInterval(t)},300)})()"
    }
}

/** Counts crashes of a tab's page: after [LIMIT] of them within [WINDOW_MS] it is no longer loaded again by itself. */
class CrashGuard {
    private val times = ArrayDeque<Long>()

    /** Notes a crash at [now]; true when it is one too many. */
    fun crashed(now: Long): Boolean {
        times.addLast(now)
        while (times.isNotEmpty() && now - times.first() > WINDOW_MS) times.removeFirst()
        return times.size >= LIMIT
    }

    fun reset() = times.clear()

    companion object {
        const val LIMIT = 3
        const val WINDOW_MS = 60_000L
    }
}
