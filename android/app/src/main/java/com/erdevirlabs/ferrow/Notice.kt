package com.erdevirlabs.ferrow

import android.app.Activity
import android.text.TextUtils
import android.view.ActionMode
import android.view.Gravity
import android.view.MotionEvent
import android.view.View
import android.view.Window
import android.widget.FrameLayout
import android.widget.TextView
import java.util.WeakHashMap

/**
 * Short status messages ("Dark pages on", "Bookmarked", "Password saved"): a thin bar that slides down at the top
 * of the page area (MainActivity: right under the top toolbar, else under the status bar), leaves after 2 s or at
 * the next touch anywhere. Replaces toasts and the old bottom snackbar; there is no action button (no undo).
 */
class Notice private constructor(private val act: Activity, private val ui: Ui) {
    /** Distance from the top of the content view; MainActivity sets it to the top of the page. */
    var top: () -> Int = { (host.getChildAt(0)?.paddingTop ?: 0) }

    private val host: FrameLayout = act.findViewById(android.R.id.content)
    private val hideTask = Runnable { hide() }
    private val bar = TextView(act).apply {
        textSize = 13.5f
        setTextColor(ui.pal.fg)
        setSingleLine()
        ellipsize = TextUtils.TruncateAt.END
        gravity = Gravity.CENTER
        setPadding(ui.dp(14), ui.dp(8), ui.dp(14), ui.dp(8))
        // Glass card, no outline and no shadow (a shadow shows through a see-through fill).
        // Pill tone, so it stands apart from the page without a border in every theme.
        background = Glass.surface(ui, ui.pal.pill, 10, opacity = Glass.opacity(ui.pal, false))
        visibility = View.GONE
    }
    private var shown = false

    init {
        // Any touch anywhere sends the bar away; the touch itself still goes to the app.
        val cb = act.window.callback
        act.window.callback = object : Window.Callback by cb {
            override fun dispatchTouchEvent(e: MotionEvent): Boolean {
                if (shown && e.actionMasked == MotionEvent.ACTION_DOWN) hide()
                return cb.dispatchTouchEvent(e)
            }
            // Default methods Kotlin's delegation does not forward on every API level.
            override fun onWindowStartingActionMode(c: ActionMode.Callback, type: Int): ActionMode? = cb.onWindowStartingActionMode(c, type)
        }
    }

    fun show(text: String) {
        if (act.isFinishing) return
        act.window.decorView.removeCallbacks(hideTask)
        // setContentView (layout change) empties the content view: put the bar back on top.
        if (bar.parent !== host) {
            (bar.parent as? FrameLayout)?.removeView(bar)
            host.addView(bar, FrameLayout.LayoutParams(-1, -2, Gravity.TOP))
        }
        (bar.layoutParams as FrameLayout.LayoutParams).apply { setMargins(ui.dp(8), top() + ui.dp(6), ui.dp(8), 0) }
        bar.requestLayout()
        bar.bringToFront()
        bar.text = text
        bar.animate().cancel()
        if (!shown) {
            bar.alpha = 0f
            bar.translationY = -ui.dp(24).toFloat()
            bar.scaleX = 0.96f
        }
        bar.visibility = View.VISIBLE
        shown = true
        bar.animate().alpha(1f).translationY(0f).scaleX(1f).setDuration(380).setInterpolator(Motion.spring).withEndAction(null).start()
        act.window.decorView.postDelayed(hideTask, 2000)
    }

    fun hide() {
        if (!shown) return
        shown = false
        act.window.decorView.removeCallbacks(hideTask)
        bar.animate().cancel()
        bar.animate().alpha(0f).translationY(-ui.dp(18).toFloat()).setDuration(200).setInterpolator(Motion.exit)
            .withEndAction { if (!shown) bar.visibility = View.GONE }.start()
    }

    companion object {
        private val all = WeakHashMap<Activity, Notice>()

        fun of(act: Activity, ui: Ui): Notice = all.getOrPut(act) { Notice(act, ui) }

        fun show(act: Activity, ui: Ui, text: String) = of(act, ui).show(text)
    }
}
