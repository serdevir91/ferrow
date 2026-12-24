package com.erdevirlabs.ferrow

import android.app.Activity
import android.app.Dialog
import android.content.Context
import android.os.Handler
import android.os.Looper
import android.os.SystemClock
import android.view.Gravity
import android.view.KeyEvent
import android.view.ViewGroup
import android.view.WindowManager
import android.widget.LinearLayout
import java.io.File
import java.security.MessageDigest
import java.security.SecureRandom

/**
 * Screen lock and automatic closing of the incognito window. The lock is a full-screen window of its own: it also
 * covers open sheets and dialogs, and it is put up while the window is hidden, so nothing shows for a moment.
 */
class IncognitoGuard(
    private val act: Activity, private val ui: Ui, private val prefs: () -> Prefs,
    private val close: () -> Unit, private val normalTabs: () -> Unit,
) {
    private val main = Handler(Looper.getMainLooper())
    private var cover: Dialog? = null
    private var leftAt = 0L
    /** Uptime of the last start of one of Ferrow's own screens (downloads, settings, player) from this window. */
    private var ownScreenAt = 0L
    private var asking = false
    private var asked = false
    /** The user has shown the screen lock in this incognito session, or opened it with the lock already in place. */
    private var trusted = false
    /** Runs once after the next unlock. */
    var afterUnlock: (() -> Unit)? = null
    private val timeUp = Runnable { if (!act.isFinishing) close() }

    val locked get() = cover != null
    private fun lockOn() = prefs().incognitoLock && ScreenLock.available(act)

    fun ownScreen() { ownScreenAt = SystemClock.elapsedRealtime() }

    /** The window is no longer visible. */
    fun left() {
        if (act.isFinishing || act.isChangingConfigurations) return
        val now = SystemClock.elapsedRealtime()
        if (leftAt == 0L) leftAt = now
        val minutes = prefs().incognitoClose
        main.removeCallbacks(timeUp)
        if (minutes > 0) main.postDelayed(timeUp, minutes * 60_000L)
        if (!asking && lockOn() && now - ownScreenAt > 1500) lock()
    }

    /** Before the window shows again. False when the tabs were closed instead. */
    fun back(): Boolean {
        main.removeCallbacks(timeUp)
        val away = if (leftAt == 0L) 0 else SystemClock.elapsedRealtime() - leftAt
        leftAt = 0L
        val minutes = prefs().incognitoClose
        // The timer does not run while Android has the process frozen.
        if (minutes > 0 && away >= minutes * 60_000L) { close(); return false }
        if (!asking && away > OWN_SCREEN_MS && lockOn()) lock()
        return true
    }

    /** One of Ferrow's own screens closed itself because the user left the app from there ([RESULT_LEFT]). */
    fun leftFromOwnScreen() { if (lockOn()) lock() }

    // A moment later: the window may only come up for an instant while another one leaves.
    private val question = Runnable { if (locked && !asking && !asked) unlock() }
    fun resumed() { if (locked) main.postDelayed(question, 300) }
    fun paused() = main.removeCallbacks(question)

    /** Runs [f] after the screen lock was shown once in this session (private downloads of an empty window). */
    fun trusted(f: () -> Unit) {
        if (trusted || !lockOn()) { f(); return }
        asking = true
        ScreenLock.ask(act, "Private downloads") { ok -> asking = false; if (ok) { trusted = true; f() } }
    }

    fun release() { main.removeCallbacks(timeUp); main.removeCallbacks(question); cover?.let { try { it.dismiss() } catch (e: Exception) {} }; cover = null }

    private fun lock() {
        asked = false
        trusted = false
        if (cover != null) return
        val pal = ui.pal
        val d = Dialog(act, android.R.style.Theme_Material_NoActionBar)
        d.setCancelable(false)
        val col = LinearLayout(act).apply {
            orientation = LinearLayout.VERTICAL
            gravity = Gravity.CENTER
            setBackgroundColor(pal.bg)
            setPadding(ui.dp(32), ui.dp(32), ui.dp(32), ui.dp(32))
            addView(ui.icon(R.drawable.ic_lock, 64, 16, pal.accentText))
            addView(ui.text("Incognito tabs are locked", 20f, pal.fg, bold = true).apply { gravity = Gravity.CENTER; setPadding(0, ui.dp(16), 0, ui.dp(24)) })
            fun button(text: String, primary: Boolean, f: () -> Unit) = addView(ui.text(text, 15.5f, if (primary) pal.onAccent else pal.fg, bold = true).apply {
                gravity = Gravity.CENTER
                background = ui.ripple(ui.round(if (primary) pal.accent else pal.pill, 10), 10)
                setOnClickListener { f() }
            }, LinearLayout.LayoutParams(ui.dp(280), ui.dp(50)).apply { topMargin = ui.dp(10) })
            button("Unlock", true) { unlock() }
            button("Normal tabs", false) { normalTabs() }
            button("Close incognito tabs", false) { close() }
        }
        d.setContentView(col, ViewGroup.LayoutParams(-1, -1))
        d.setOnKeyListener { _, code, e -> if (code == KeyEvent.KEYCODE_BACK && e.action == KeyEvent.ACTION_UP) { normalTabs(); true } else false }
        d.window?.apply {
            if (!prefs().incognitoScreenshots) addFlags(WindowManager.LayoutParams.FLAG_SECURE)
            setLayout(-1, -1)
            setWindowAnimations(0)
        }
        try { d.show(); cover = d } catch (e: Exception) { close() } // never the tabs without the lock
    }

    private fun unlock() {
        if (asking) return
        asking = true
        asked = true
        ScreenLock.ask(act, "Unlock incognito tabs") { ok ->
            asking = false
            if (ok) { trusted = true; cover?.let { try { it.dismiss() } catch (e: Exception) {} }; cover = null; afterUnlock?.invoke() }
            afterUnlock = null
        }
    }

    companion object {
        /** Activity result: the screen closed because the app was left, not by the user. */
        const val RESULT_LEFT = 17
        /** Back from one of Ferrow's own screens within this time: no question. */
        private const val OWN_SCREEN_MS = 60_000L
    }
}

/**
 * Sites that always open in incognito, for all profiles. Only salted hashes are stored, so neither the settings
 * screen nor the file shows which sites they are. Any process may write it (incognito has no other shared file).
 */
object IncognitoSites {
    private class Data(val salt: String, val hashes: Set<String>)
    @Volatile private var cached: Pair<Long, Data>? = null

    private fun file(ctx: Context) = File(ctx.filesDir, "incognito_sites")

    /** First line salt, then one hash per line. */
    fun parse(text: String): Pair<String, Set<String>> {
        val l = text.lines().map { it.trim() }.filter { it.isNotEmpty() }
        return (l.firstOrNull() ?: "") to l.drop(1).toSet()
    }

    fun hash(salt: String, site: String): String =
        MessageDigest.getInstance("SHA-256").digest("$salt|${site.lowercase()}".toByteArray()).joinToString("") { "%02x".format(it) }

    private fun read(ctx: Context): Data {
        val f = file(ctx)
        val stamp = f.lastModified() * 31 + f.length()
        cached?.let { if (it.first == stamp) return it.second }
        val (salt, set) = try { parse(f.readText()) } catch (e: Exception) { "" to emptySet() }
        return Data(salt, set).also { cached = stamp to it }
    }

    private fun write(ctx: Context, salt: String, set: Set<String>) {
        val f = file(ctx)
        if (set.isEmpty()) { f.delete(); cached = null; return }
        val tmp = File(f.path + ".tmp")
        try { tmp.writeText((listOf(salt) + set).joinToString("\n")); if (!tmp.renameTo(f)) tmp.delete() } catch (e: Exception) { tmp.delete() }
        cached = null
    }

    fun site(url: String?): String? {
        val host = WebRules.parse(url)?.host?.lowercase()?.trimEnd('.')?.takeIf { it.isNotEmpty() } ?: return null
        return Native.registrableDomain(host).ifEmpty { host }
    }

    fun count(ctx: Context) = read(ctx).hashes.size

    fun has(ctx: Context, url: String?): Boolean {
        val d = read(ctx)
        if (d.hashes.isEmpty()) return false
        return hash(d.salt, site(url) ?: return false) in d.hashes
    }

    fun set(ctx: Context, url: String, on: Boolean) {
        val site = site(url) ?: return
        val d = read(ctx)
        val salt = d.salt.ifEmpty { ByteArray(16).also { SecureRandom().nextBytes(it) }.joinToString("") { "%02x".format(it) } }
        val h = hash(salt, site)
        write(ctx, salt, if (on) d.hashes + h else d.hashes - h)
    }

    fun clear(ctx: Context) = write(ctx, "", emptySet())
}
