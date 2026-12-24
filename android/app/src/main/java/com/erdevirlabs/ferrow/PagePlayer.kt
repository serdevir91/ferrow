package com.erdevirlabs.ferrow

import android.app.Activity
import android.media.AudioManager
import android.os.Handler
import android.os.Looper
import android.provider.Settings
import android.view.WindowManager
import android.webkit.JavascriptInterface
import android.webkit.WebView
import org.json.JSONObject
import java.security.SecureRandom

/**
 * App side of `assets/player/page.js`, one per WebView: that script runs first in every frame ([DocStart]) and draws
 * Ferrow's controls over the page's own video, reports taps and asks for the frame's filters. Every call carries
 * [token], which only that script knows; the page's scripts get nothing without it. Calls arrive on WebView's
 * JavaBridge thread.
 */
class PagePlayer(private val act: Activity, private val view: WebView, private val host: Host) {
    interface Host {
        /** Ferrow's player on this page: null = off, false = only in full screen, true = in the page too. */
        fun playerOn(href: String): Boolean?
        fun accent(): String
        fun blocking(): Boolean
        /** Scriptlets and hiding rules for the frame at [href], "" when the usual later way is enough. */
        fun filters(href: String): String
        fun tapped(hit: Int, href: String)
        fun popupsBlocked(): Int
        /** The player goes full screen with a video of this size (0 = unknown). */
        fun goesFull(w: Int, h: Int)
        fun videoSize(w: Int, h: Int)
        fun pip(w: Int, h: Int, now: Boolean)
        /** "Use the site's player" was chosen on the page at [href]. */
        fun sitePlayer(href: String)
        /** The page is no longer visible: must its videos stop? */
        fun stopHidden(): Boolean
    }

    private val token = ByteArray(16).also { SecureRandom().nextBytes(it) }.joinToString("") { "%02x".format(it) }
    private val main = Handler(Looper.getMainLooper())
    private val audio = act.getSystemService(Activity.AUDIO_SERVICE) as AudioManager
    @Volatile private var bright = -1f

    /** False when this WebView cannot run scripts at document start: the caller keeps the older ways. */
    fun attach(): Boolean {
        if (!DocStart.supported) return false
        view.addJavascriptInterface(Bridge(), "__ferrowVid")
        return DocStart.add(view, script(act).replace("__TOKEN__", token))
    }

    private inner class Bridge {
        private fun ok(t: String) = t == token

        @JavascriptInterface fun cfg(t: String, href: String): String {
            if (!ok(t)) return "{}"
            val on = host.playerOn(href)
            return JSONObject().put("ok", true).put("player", on != null).put("inline", on == true).put("accent", host.accent())
                .put("block", host.blocking()).put("yt", YOUTUBE.matches(WebRules.parse(href)?.host ?: "")).toString()
        }
        @JavascriptInterface fun page(t: String, href: String): String = if (ok(t)) host.filters(href) else ""
        @JavascriptInterface fun tap(t: String, hit: Int, href: String) { if (ok(t)) host.tapped(hit, href) }
        @JavascriptInterface fun blocked(t: String): Int = if (ok(t)) host.popupsBlocked() else 0
        @JavascriptInterface fun full(t: String, w: Int, h: Int) { if (ok(t)) host.goesFull(w, h) }
        @JavascriptInterface fun size(t: String, w: Int, h: Int) { if (ok(t)) main.post { host.videoSize(w, h) } }
        @JavascriptInterface fun pip(t: String, w: Int, h: Int) { if (ok(t)) main.post { host.pip(w, h, false) } }
        @JavascriptInterface fun pipNow(t: String) { if (ok(t)) main.post { host.pip(0, 0, true) } }
        @JavascriptInterface fun own(t: String, href: String) { if (ok(t)) main.post { host.sitePlayer(href) } }
        @JavascriptInterface fun away(t: String): Boolean = ok(t) && host.stopHidden()

        /** Media volume 0..1 (no system volume panel). */
        @JavascriptInterface fun volume(t: String): Float {
            if (!ok(t)) return 0f
            return audio.getStreamVolume(AudioManager.STREAM_MUSIC).toFloat() / audio.getStreamMaxVolume(AudioManager.STREAM_MUSIC).coerceAtLeast(1)
        }
        @JavascriptInterface fun setVolume(t: String, f: Float): Float {
            if (!ok(t)) return 0f
            val max = audio.getStreamMaxVolume(AudioManager.STREAM_MUSIC).coerceAtLeast(1)
            try { audio.setStreamVolume(AudioManager.STREAM_MUSIC, Math.round(f.coerceIn(0f, 1f) * max), 0) } catch (e: Exception) {}
            return volume(t)
        }
        /** This window's brightness 0..1 (the system's until the player changed it); VideoScreen puts it back. */
        @JavascriptInterface fun brightness(t: String): Float {
            if (!ok(t)) return 0f
            val w = act.window.attributes.screenBrightness
            if (w >= 0f) return if (bright >= 0f) bright else w
            return try { Settings.System.getInt(act.contentResolver, Settings.System.SCREEN_BRIGHTNESS) / 255f } catch (e: Exception) { 0.5f }
        }
        @JavascriptInterface fun setBrightness(t: String, f: Float) {
            if (!ok(t)) return
            bright = f.coerceIn(0.01f, 1f)
            main.post { act.window.attributes = act.window.attributes.apply { screenBrightness = bright } }
        }
    }

    companion object {
        private var text: String? = null
        private fun script(act: Activity) = text ?: act.assets.open("player/page.js").bufferedReader().use { it.readText() }.also { text = it }

        private val YOUTUBE = Regex("(.+\\.)?youtube(-nocookie)?\\.com")

        /** Protected video and services whose player is the service: Ferrow stays out completely. */
        private val NEVER = listOf("netflix.com", "primevideo.com", "disneyplus.com", "max.com", "hbomax.com", "hulu.com", "spotify.com", "meet.google.com")
        /** Feeds that play while you scroll and have taps of their own: Ferrow's controls only in full screen. */
        private val FEEDS = listOf("tiktok.com", "instagram.com", "facebook.com", "x.com", "twitter.com", "threads.net", "threads.com", "pinterest.com", "snapchat.com")

        private fun under(host: String, list: List<String>) = list.any { host == it || host.endsWith(".$it") }

        /** [Host.playerOn] for a frame's [host] before the user's own choices. */
        fun byHost(host: String): Boolean? = when { under(host, NEVER) -> null; under(host, FEEDS) -> false; else -> true }
    }
}
