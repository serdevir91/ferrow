package com.erdevirlabs.ferrow

import android.accounts.Account
import android.accounts.AccountManager
import android.app.Activity
import android.content.Context
import android.graphics.Bitmap
import android.graphics.BitmapFactory
import android.os.Bundle
import android.util.Log
import android.view.Gravity
import android.widget.FrameLayout
import android.widget.ImageView
import org.json.JSONObject
import java.io.File
import java.net.HttpURLConnection
import java.net.URL
import java.util.concurrent.TimeUnit

/**
 * Google account photo of each profile: `files/[p<n>/]account_photo`, a local cache that is never synced.
 * It has its own token scope ([SCOPE]), so sync works the same when Google gives no access to the photo.
 * The consent screen can only appear in [askAndFetch] (the user's own sign-in); the daily [refresh] never
 * asks. Any failure leaves the profile's initial, without a message.
 */
object AccountPhoto {
    private const val TAG = "FerrowPhoto"
    private const val SCOPE = "oauth2:https://www.googleapis.com/auth/userinfo.profile"
    private const val USERINFO = "https://www.googleapis.com/oauth2/v3/userinfo"
    private const val DAY_MS = 24 * 60 * 60_000L
    private const val MAX_BYTES = 1024 * 1024
    /** Pref (`sync`): time of the last try, so a refused or failing photo is not asked for at every start. */
    private const val TRIED = "photoTried"

    private fun file(ctx: Context, s: Int) = File(Profile.files(ctx.applicationContext, s), "account_photo")

    // ------------------------------------------------------------ cache

    private val decoded = HashMap<Int, Pair<Long, Bitmap>>()

    /** Photo of profile [s], or null (not linked, no photo yet). */
    fun get(ctx: Context, s: Int = Profile.slot): Bitmap? {
        val f = file(ctx, s)
        val stamp = f.lastModified()
        if (stamp == 0L || Sync.accountOf(ctx, s).isEmpty()) return null
        synchronized(decoded) {
            decoded[s]?.let { (t, b) -> if (t == stamp) return b }
            val b = try { BitmapFactory.decodeFile(f.path) } catch (e: Throwable) { null } ?: return null
            decoded[s] = stamp to b
            return b
        }
    }

    fun clear(ctx: Context) {
        file(ctx, Profile.slot).delete()
        Sync.prefs(ctx).edit().remove(TRIED).apply()
    }

    // ------------------------------------------------------------ fetch

    /** Part of the user's sign-in, after sync has its own access: Google may show its consent screen over [act]. */
    fun askAndFetch(act: Activity, email: String) {
        val app = act.applicationContext
        Sync.prefs(app).edit().putLong(TRIED, System.currentTimeMillis()).apply()
        if (Sync.testServer(app) != null) { load(app, email, null); return }
        try {
            AccountManager.get(act).getAuthToken(Account(email, Sync.ACCOUNT_TYPE), SCOPE, null, act, { f ->
                val token = try { f.result.getString(AccountManager.KEY_AUTHTOKEN) } catch (e: Exception) { null }
                if (!token.isNullOrEmpty()) load(app, email, token)
            }, null)
        } catch (e: Exception) { Log.i(TAG, "no photo access") }
    }

    /** At most once a day, silent: without access already given nothing happens. */
    fun refresh(ctx: Context) {
        val app = ctx.applicationContext
        val email = Sync.account()
        if (email.isEmpty()) return
        val sp = Sync.prefs(app)
        val now = System.currentTimeMillis()
        if (now - sp.getLong(TRIED, 0) in 0 until DAY_MS) return
        sp.edit().putLong(TRIED, now).apply()
        load(app, email, null)
    }

    private fun load(app: Context, email: String, first: String?) {
        Thread({
            try {
                val test = Sync.testServer(app)
                var token = if (test != null) TestTokens("$test/token").get() else first ?: silentToken(app, email) ?: return@Thread
                val bytes = try { fetch(token, test) } catch (e: SyncAuthException) {
                    // An expired token from the AccountManager cache: one more try with a new one.
                    if (test != null) return@Thread
                    AccountManager.get(app).invalidateAuthToken(Sync.ACCOUNT_TYPE, token)
                    token = silentToken(app, email) ?: return@Thread
                    fetch(token, null)
                } ?: return@Thread
                if (Sync.account() != email) return@Thread
                val f = file(app, Profile.slot)
                val tmp = File(f.path + ".tmp")
                tmp.writeBytes(bytes)
                if (!tmp.renameTo(f)) tmp.delete()
                // Signed out while it was written.
                if (Sync.account() != email) f.delete()
                Sync.changed()
            } catch (e: Exception) { Log.i(TAG, "no photo: ${e.javaClass.simpleName}") }
        }, "account-photo").apply { isDaemon = true }.start()
    }

    /** Token without any screen or notification, or null when Google wants the user's OK first. */
    private fun silentToken(app: Context, email: String): String? {
        val b: Bundle = AccountManager.get(app).getAuthToken(Account(email, Sync.ACCOUNT_TYPE), SCOPE, null, false, null, null)
            .getResult(60, TimeUnit.SECONDS)
        return b.getString(AccountManager.KEY_AUTHTOKEN)
    }

    /** Photo bytes of the token's account, or null when it has none. [test] = base of the fake server (debug builds and tests). */
    internal fun fetch(token: String, test: String? = null): ByteArray? {
        val info = JSONObject(String(http(if (test != null) "$test/oauth2/v3/userinfo" else USERINFO, token, 1 shl 16)))
        val url = info.optString("picture").ifEmpty { return null }
        if (!url.startsWith("https://") && (test == null || !url.startsWith("$test/"))) return null
        // The photo itself is public: it gets no token.
        return http(sized(url), null, MAX_BYTES).takeIf { isPhoto(it) }
    }

    private fun http(url: String, token: String?, limit: Int): ByteArray {
        val c = URL(url).openConnection() as HttpURLConnection
        try {
            c.connectTimeout = 20_000
            c.readTimeout = 30_000
            if (token != null) c.setRequestProperty("Authorization", "Bearer $token")
            val status = c.responseCode
            if (status == 401) throw SyncAuthException("Google refused the photo token")
            if (status != 200) throw DriveException(status, "photo error $status")
            return c.inputStream.use { SyncDrive.read(it, limit) }
        } finally { c.disconnect() }
    }

    /** Google photo addresses end in a size (`=s96-c`): asks for 256 px, sharp at 72 dp. */
    internal fun sized(url: String) = url.replace(Regex("=s\\d+(-c)?$"), "=s256-c")

    /** PNG, JPEG or WebP by its first bytes. */
    internal fun isPhoto(b: ByteArray): Boolean {
        fun at(i: Int, s: String) = b.size >= i + s.length && s.indices.all { b[i + it] == s[it].code.toByte() }
        return at(0, "\u0089PNG\r\n\u001A\n") || at(0, "\u00FF\u00D8\u00FF") || (at(0, "RIFF") && at(8, "WEBP"))
    }

    // ------------------------------------------------------------ view

    /** Square avatar of profile [s]: the account photo, or [letter] on [color]. */
    fun view(ui: Ui, s: Int, letter: String, color: Int, sizeDp: Int, textSp: Float) = FrameLayout(ui.ctx).apply {
        background = ui.round(color, Ui.MAX_RADIUS)
        clipToOutline = true
        val photo = get(ui.ctx, s)
        if (photo != null) addView(ImageView(ui.ctx).apply {
            scaleType = ImageView.ScaleType.CENTER_CROP
            setImageBitmap(photo)
        }, FrameLayout.LayoutParams(-1, -1))
        else addView(ui.text(letter.take(1).uppercase(), textSp, Palette.on(color), bold = true).apply { gravity = Gravity.CENTER },
            FrameLayout.LayoutParams(-1, -1))
        layoutParams = android.widget.LinearLayout.LayoutParams(ui.dp(sizeDp), ui.dp(sizeDp))
    }
}
