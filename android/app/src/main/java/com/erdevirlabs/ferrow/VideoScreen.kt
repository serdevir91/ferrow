package com.erdevirlabs.ferrow

import android.app.Activity
import android.content.pm.ActivityInfo
import android.graphics.Color
import android.graphics.drawable.GradientDrawable
import android.os.Build
import android.view.Gravity
import android.view.View
import android.view.WindowInsets
import android.view.WindowInsetsController
import android.view.WindowManager
import android.webkit.WebChromeClient
import android.widget.FrameLayout
import android.widget.TextView

/**
 * Full-screen video on the browser's own window (no second activity, no window animation): the page's full-screen
 * view (WebChromeClient.onShowCustomView) and Ferrow's [PlayerView] overlay, both added to the decor view, the
 * player always on top. Owns the window state while either is shown: immersive sticky system bars, display cutout,
 * orientation (saved on entry, restored on exit) and keep-screen-on. [restore] runs after the last one is gone
 * (the browser puts its bar colours back).
 */
class VideoScreen(private val act: Activity, private val restore: () -> Unit) {
    /** The page's own full-screen view, or null. */
    var page: View? = null
        private set
    private var pageCb: WebChromeClient.CustomViewCallback? = null
    var player: PlayerView? = null
        private set
    val active get() = page != null || player != null

    /** Back while the player is up (API 33+): above the WebView's own full-screen back callback. */
    private var backCb: Any? = null
    private var savedOrientation: Int? = null
    private var savedCutout = 0
    private val decor get() = act.window.decorView as FrameLayout

    /** [site] = host of the page, named in a short [hint]: a full-screen page can draw a fake address bar. */
    fun showPage(v: View, cb: WebChromeClient.CustomViewCallback, site: String = "", hint: Boolean = true) {
        if (page != null) hidePage(true)
        page = v
        pageCb = cb
        v.setBackgroundColor(Color.BLACK)
        val i = player?.let { decor.indexOfChild(it) } ?: -1
        if (i >= 0) decor.addView(v, i, FrameLayout.LayoutParams(-1, -1)) else decor.addView(v, FrameLayout.LayoutParams(-1, -1))
        enter()
        if (hint) showHint(site)
    }

    private var hint: TextView? = null

    private fun showHint(site: String) {
        hideHint()
        val d = act.resources.displayMetrics.density
        val t = TextView(act).apply {
            text = "${site.ifEmpty { "This page" }} is full screen. Swipe back to exit."
            textSize = 15f
            setTextColor(Color.WHITE)
            gravity = Gravity.CENTER
            setPadding((16 * d).toInt(), (12 * d).toInt(), (16 * d).toInt(), (12 * d).toInt())
            background = GradientDrawable().apply { setColor(0xE6101418.toInt()); cornerRadius = 10 * d }
        }
        hint = t
        decor.addView(t, FrameLayout.LayoutParams(-2, -2, Gravity.CENTER).apply { setMargins((24 * d).toInt(), 0, (24 * d).toInt(), 0) })
        t.postDelayed({ if (hint === t) t.animate().alpha(0f).setDuration(300).withEndAction { if (hint === t) hideHint() }.start() }, 3500)
    }

    private fun hideHint() { hint?.let { it.animate().cancel(); decor.removeView(it) }; hint = null }

    /** Leaves page full screen; [tellPage] = Ferrow ended it (back key, player), so the WebView must hear it. */
    fun hidePage(tellPage: Boolean) {
        val v = page ?: return
        val cb = pageCb
        page = null
        pageCb = null
        hideHint()
        decor.removeView(v)
        if (tellPage) try { cb?.onCustomViewHidden() } catch (e: Exception) {}
        if (!active) leave()
    }

    /** Puts [pv] over everything with a short fade: it appears in place of the page's video. */
    fun showPlayer(pv: PlayerView) {
        hidePlayer()
        player = pv
        pv.alpha = 0f
        decor.addView(pv, FrameLayout.LayoutParams(-1, -1))
        pv.animate().alpha(1f).setDuration(160).start()
        // Keys (back) go to the player, not to the page's full-screen view under it.
        pv.web.isFocusableInTouchMode = true
        pv.web.requestFocus()
        if (Build.VERSION.SDK_INT >= 33) {
            val cb = android.window.OnBackInvokedCallback { player?.back() }
            act.onBackInvokedDispatcher.registerOnBackInvokedCallback(android.window.OnBackInvokedDispatcher.PRIORITY_OVERLAY, cb)
            backCb = cb
        }
        enter()
    }

    fun hidePlayer() {
        val pv = player ?: return
        player = null
        if (Build.VERSION.SDK_INT >= 33) (backCb as? android.window.OnBackInvokedCallback)?.let { act.onBackInvokedDispatcher.unregisterOnBackInvokedCallback(it) }
        backCb = null
        act.window.clearFlags(WindowManager.LayoutParams.FLAG_KEEP_SCREEN_ON)
        pv.animate().cancel()
        decor.removeView(pv)
        pv.release()
        if (!active) leave()
    }

    fun keepOn(on: Boolean) {
        if (on && player != null) act.window.addFlags(WindowManager.LayoutParams.FLAG_KEEP_SCREEN_ON)
        else act.window.clearFlags(WindowManager.LayoutParams.FLAG_KEEP_SCREEN_ON)
    }

    /** Turns the screen to fit a [w] x [h] video: wide = landscape, tall = portrait, about square = as it is. */
    fun orient(w: Int, h: Int) {
        if (!active || w <= 0 || h <= 0) return
        act.requestedOrientation = when {
            w > h * 1.1 -> ActivityInfo.SCREEN_ORIENTATION_SENSOR_LANDSCAPE
            h > w * 1.1 -> ActivityInfo.SCREEN_ORIENTATION_SENSOR_PORTRAIT
            else -> savedOrientation ?: ActivityInfo.SCREEN_ORIENTATION_UNSPECIFIED
        }
    }

    /** Size unknown (a frame of another site): most videos are wide. */
    fun orientWide() {
        if (active) act.requestedOrientation = ActivityInfo.SCREEN_ORIENTATION_SENSOR_LANDSCAPE
    }

    /** The system shows the bars again after a dialog or the notification shade: hide them again. */
    fun onFocus(hasFocus: Boolean) { if (hasFocus && active) immersive() }

    private fun enter() {
        if (savedOrientation == null) {
            savedOrientation = act.requestedOrientation
            if (Build.VERSION.SDK_INT >= 28) savedCutout = act.window.attributes.layoutInDisplayCutoutMode
        }
        if (Build.VERSION.SDK_INT >= 28) act.window.attributes = act.window.attributes.apply {
            layoutInDisplayCutoutMode = WindowManager.LayoutParams.LAYOUT_IN_DISPLAY_CUTOUT_MODE_SHORT_EDGES
        }
        immersive()
    }

    private fun immersive() {
        if (Build.VERSION.SDK_INT >= 30) act.window.insetsController?.let {
            it.hide(WindowInsets.Type.systemBars())
            it.systemBarsBehavior = WindowInsetsController.BEHAVIOR_SHOW_TRANSIENT_BARS_BY_SWIPE
        } else {
            @Suppress("DEPRECATION")
            act.window.decorView.systemUiVisibility = View.SYSTEM_UI_FLAG_FULLSCREEN or View.SYSTEM_UI_FLAG_HIDE_NAVIGATION or
                View.SYSTEM_UI_FLAG_IMMERSIVE_STICKY or View.SYSTEM_UI_FLAG_LAYOUT_FULLSCREEN or View.SYSTEM_UI_FLAG_LAYOUT_HIDE_NAVIGATION
        }
    }

    private fun leave() {
        act.requestedOrientation = savedOrientation ?: ActivityInfo.SCREEN_ORIENTATION_UNSPECIFIED
        savedOrientation = null
        act.window.attributes = act.window.attributes.apply { screenBrightness = WindowManager.LayoutParams.BRIGHTNESS_OVERRIDE_NONE }
        if (Build.VERSION.SDK_INT >= 28) act.window.attributes = act.window.attributes.apply { layoutInDisplayCutoutMode = savedCutout }
        if (Build.VERSION.SDK_INT >= 30) act.window.insetsController?.show(WindowInsets.Type.systemBars())
        else @Suppress("DEPRECATION") { act.window.decorView.systemUiVisibility = 0 }
        restore()
    }
}
