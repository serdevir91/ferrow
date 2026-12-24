package com.erdevirlabs.ferrow

import android.app.Activity
import android.app.PictureInPictureParams
import android.content.pm.ActivityInfo
import android.content.res.Configuration
import android.graphics.Color
import android.os.Build
import android.os.Bundle
import android.util.Rational
import android.view.View
import android.view.WindowInsets
import android.view.WindowInsetsController
import android.view.WindowManager
import android.window.OnBackInvokedDispatcher
import org.json.JSONObject

/**
 * Picture in picture for Ferrow's player ([PlayerView]). Videos normally play in the overlay MainActivity puts over
 * the page; the PiP button there hands the video (with its position) to this activity, which goes straight into
 * picture in picture. Expanded, it is the same full-screen player. Same task as the browser (PiP moves it to its
 * own window); the result goes back through [onClosed].
 * [IncognitoPlayerActivity] is the same in the incognito process (incognito cookies, nothing written).
 */
open class PlayerActivity : Activity(), PlayerView.Host {
    private lateinit var player: PlayerView
    private var aspect = Rational(16, 9)
    private var stopped = false
    private var pipAsked = false
    /** Private download or incognito page: leaving with Home must not put the video in a small window on top. */
    private var hidden = false

    override fun onCreate(savedInstanceState: Bundle?) {
        super.onCreate(savedInstanceState)
        val cfg = try { JSONObject(intent.getStringExtra(EXTRA_CFG) ?: "{}") } catch (e: Exception) { JSONObject() }
        pipAsked = cfg.optBoolean("pip")
        hidden = cfg.optBoolean("private") || Profile.incognitoProcess
        if (hidden && !Prefs(this, Profile.incognitoProcess).incognitoScreenshots) window.addFlags(WindowManager.LayoutParams.FLAG_SECURE)
        cfg.optInt("w").let { w -> val h = cfg.optInt("h"); if (w > 0 && h > 0) aspect = clampAspect(w, h) }
        window.setBackgroundDrawableResource(android.R.color.black)
        if (Build.VERSION.SDK_INT >= 28) window.attributes = window.attributes.apply {
            layoutInDisplayCutoutMode = WindowManager.LayoutParams.LAYOUT_IN_DISPLAY_CUTOUT_MODE_SHORT_EDGES
        }
        @Suppress("DEPRECATION") window.statusBarColor = Color.BLACK
        @Suppress("DEPRECATION") window.navigationBarColor = Color.BLACK
        player = PlayerView(this, cfg, this)
        setContentView(player)
        immersive()
        if (Build.VERSION.SDK_INT >= 33) onBackInvokedDispatcher.registerOnBackInvokedCallback(OnBackInvokedDispatcher.PRIORITY_DEFAULT) { player.back() }
    }

    override fun onPostResume() {
        super.onPostResume()
        // Handed over from the overlay's PiP button: straight into the small window.
        if (pipAsked) { pipAsked = false; enterPip() }
    }

    private fun immersive() {
        if (Build.VERSION.SDK_INT >= 30) {
            window.setDecorFitsSystemWindows(false)
            window.insetsController?.let {
                it.hide(WindowInsets.Type.systemBars())
                it.systemBarsBehavior = WindowInsetsController.BEHAVIOR_SHOW_TRANSIENT_BARS_BY_SWIPE
            }
        } else {
            @Suppress("DEPRECATION")
            window.decorView.systemUiVisibility = View.SYSTEM_UI_FLAG_FULLSCREEN or View.SYSTEM_UI_FLAG_HIDE_NAVIGATION or
                View.SYSTEM_UI_FLAG_IMMERSIVE_STICKY or View.SYSTEM_UI_FLAG_LAYOUT_FULLSCREEN or View.SYSTEM_UI_FLAG_LAYOUT_HIDE_NAVIGATION
        }
    }

    override fun onWindowFocusChanged(hasFocus: Boolean) {
        super.onWindowFocusChanged(hasFocus)
        if (hasFocus) immersive()
    }

    @Deprecated("Pre-33 back handling")
    override fun onBackPressed() = player.back()

    private fun finishWith(t: Double) {
        if (isFinishing) return
        val cb = onClosed
        onClosed = null
        lastPlaying = player.playing
        cb?.invoke(t)
        finish()
    }

    // ------------------------------------------------------------------ PlayerView.Host

    override fun playerClosed(t: Double, playing: Boolean) = finishWith(t)
    override fun playerFallback(t: Double) {
        val file = player.cfg.optString("file")
        if (file.isEmpty()) fallbackUrl = player.cfg.optString("page")
        // A private download Ferrow cannot play: there is no page to go back to, another app may know the format.
        else player.cfg.optString("src").substringAfterLast('/').toLongOrNull()?.let { Downloads.get(this, it) }?.let { Downloads.openWith(this, it.item()) }
        finishWith(t)
    }
    override fun playerPip(t: Double, playing: Boolean) = enterPip()
    override fun playerPlaying(on: Boolean) {
        if (on) window.addFlags(WindowManager.LayoutParams.FLAG_KEEP_SCREEN_ON) else window.clearFlags(WindowManager.LayoutParams.FLAG_KEEP_SCREEN_ON)
        if (Build.VERSION.SDK_INT >= 26) pipParams()?.let { try { setPictureInPictureParams(it) } catch (e: Exception) {} }
    }
    override fun playerSize(w: Int, h: Int) {
        aspect = clampAspect(w, h)
        requestedOrientation = when {
            w > h * 1.1 -> ActivityInfo.SCREEN_ORIENTATION_SENSOR_LANDSCAPE
            h > w * 1.1 -> ActivityInfo.SCREEN_ORIENTATION_SENSOR_PORTRAIT
            else -> ActivityInfo.SCREEN_ORIENTATION_UNSPECIFIED
        }
        if (Build.VERSION.SDK_INT >= 26) pipParams()?.let { try { setPictureInPictureParams(it) } catch (e: Exception) {} }
    }

    // ------------------------------------------------------------------ picture in picture

    private fun pipParams(): PictureInPictureParams? {
        if (Build.VERSION.SDK_INT < 26) return null
        val b = PictureInPictureParams.Builder().setAspectRatio(aspect)
        if (Build.VERSION.SDK_INT >= 31) b.setAutoEnterEnabled(player.playing && !hidden).setSeamlessResizeEnabled(true)
        return b.build()
    }

    private fun enterPip() {
        if (Build.VERSION.SDK_INT < 26 || !packageManager.hasSystemFeature("android.software.picture_in_picture")) return
        try { pipParams()?.let { enterPictureInPictureMode(it) } } catch (e: Exception) {}
    }

    override fun onUserLeaveHint() {
        super.onUserLeaveHint()
        // Home while playing: keep watching in a small window. Paused: the player is done.
        if (player.playing && !hidden && Build.VERSION.SDK_INT in 26..30) enterPip()
        else if (!player.playing) player.closeNow()
    }

    override fun onPictureInPictureModeChanged(inPip: Boolean, newConfig: Configuration) {
        super.onPictureInPictureModeChanged(inPip, newConfig)
        player.pipChanged(inPip)
        // The PiP window was closed (not expanded): the activity is already stopped.
        if (!inPip && stopped) player.closeNow(pauseFirst = true)
    }

    override fun onStart() { super.onStart(); stopped = false }

    override fun onStop() {
        super.onStop()
        stopped = true
        if (Build.VERSION.SDK_INT >= 24 && !isInPictureInPictureMode) player.pause()
        // Behind the incognito lock nothing may stay on top of the locked window.
        if (hidden && !isFinishing && !isChangingConfigurations && !isInPictureInPictureMode && Prefs(this, Profile.incognitoProcess).incognitoLock) {
            setResult(IncognitoGuard.RESULT_LEFT)
            finish()
        }
    }

    override fun onDestroy() {
        if (onClosed != null) lastPlaying = false
        onClosed?.invoke(-1.0)
        onClosed = null
        player.release()
        super.onDestroy()
    }

    companion object {
        const val EXTRA_CFG = "cfg"

        /** Android refuses windows wider or taller than this. */
        fun clampAspect(w: Int, h: Int) = Rational(w, h).let { r -> if (r.toFloat() > 2.39f) Rational(239, 100) else if (r.toFloat() < 0.42f) Rational(42, 100) else r }

        /** Called once when the player closes: the position (s) to put the page's video at, -1 if unknown. */
        @Volatile var onClosed: ((Double) -> Unit)? = null
        /** Set by a fallback: the page should play the video itself. */
        @Volatile var fallbackUrl: String? = null
        /** The player was playing when it closed: the page's video goes on playing. */
        @Volatile var lastPlaying = false
    }
}

/** The player inside the incognito process: incognito cookies, and nothing touches the normal profile. */
class IncognitoPlayerActivity : PlayerActivity()
