package com.erdevirlabs.ferrow

import android.app.Activity
import android.content.Intent
import android.net.Uri
import android.os.Handler
import android.os.Looper
import android.webkit.WebView
import org.json.JSONObject
import java.net.HttpURLConnection
import java.net.URL
import java.text.SimpleDateFormat
import java.util.Locale
import java.util.TimeZone
import kotlin.concurrent.thread

/**
 * Pages are drawn by the Chromium of the phone (Android System WebView or Chrome), which Google Play updates;
 * Ferrow has none of its own. This asks Google's public version list once a day whether a newer stable one is out
 * for everybody and sends the user to its Play page, because Play often waits days with it. The request carries
 * no data about the user.
 */
object EngineUpdate {
    private const val INTERVAL_MS = 24L * 3600_000
    private const val PATIENCE_MS = 3L * 24 * 3600_000
    /** Providers Google publishes versions for, and the name of their list. Others (vendor builds) show only their version. */
    private val LISTS = mapOf("com.google.android.webview" to "webview", "com.android.chrome" to "android")
    private val main by lazy { Handler(Looper.getMainLooper()) }

    class Engine(val pkg: String, val version: String)

    val installed: Engine? by lazy {
        try { WebView.getCurrentWebViewPackage()?.let { Engine(it.packageName, it.versionName ?: "") } } catch (e: Exception) { null }
    }

    /** Major version for user agents and the Chrome Web Store. */
    val major: String by lazy { installed?.version?.substringBefore('.')?.takeIf { v -> v.isNotEmpty() && v.all(Char::isDigit) } ?: "159" }

    /** The newer version found by the last check, or null. The installed one can have moved on since then. */
    fun newer(p: Prefs): String? = p.engineLatest.takeIf { it.isNotEmpty() && less(installed?.version ?: return null, it) }

    /** Daily check; [notice] gets one message per new version, not while a sheet or dialog covers it (next return then). */
    fun autoCheck(act: Activity, p: Prefs, notice: (String) -> Unit) {
        val now = System.currentTimeMillis()
        if (!p.autoUpdate) return
        fun tell() {
            val v = newer(p) ?: return
            if (v == p.engineSeen || act.isFinishing || !act.hasWindowFocus()) return
            p.engineSeen = v
            notice("Web engine update: Chromium ${v.substringBefore('.')}. See Settings, About")
        }
        if (now - p.engineCheckAt in 0 until INTERVAL_MS) return tell()
        p.engineCheckAt = now
        check(p) { tell() }
    }

    /** Looks now. [done] runs on the main thread with the newer version, or null when there is none or the check failed. */
    fun check(p: Prefs, done: (String?) -> Unit) {
        val e = installed ?: return done(null)
        val list = LISTS[e.pkg] ?: return done(null)
        thread(name = "engine-check", isDaemon = true) {
            val v = try { newest(get(list), e.version, System.currentTimeMillis()) } catch (x: Exception) { null }
            main.post { p.engineLatest = v ?: ""; done(v) }
        }
    }

    fun openStore(act: Activity) {
        val pkg = installed?.pkg ?: return
        try {
            act.startActivity(Intent(Intent.ACTION_VIEW, Uri.parse("market://details?id=$pkg")).setPackage("com.android.vending"))
        } catch (e: Exception) {
            try { act.startActivity(Intent(Intent.ACTION_VIEW, Uri.parse("https://play.google.com/store/apps/details?id=$pkg"))) } catch (e: Exception) {}
        }
    }

    private fun get(list: String): String {
        val c = URL("https://versionhistory.googleapis.com/v1/chrome/platforms/$list/channels/stable/versions/all/releases" +
            "?filter=endtime=none&order_by=version%20desc&pageSize=20").openConnection() as HttpURLConnection
        c.setRequestProperty("User-Agent", "Ferrow")
        c.connectTimeout = 15000; c.readTimeout = 15000
        try {
            if (c.responseCode != 200) throw IllegalStateException("HTTP ${c.responseCode}")
            return c.inputStream.bufferedReader().use { it.readText() }
        } finally { c.disconnect() }
    }

    /**
     * The version in the release list [json] that most phones get, when [have] is older. A new major version counts at
     * once; a smaller update only after three days, because Play installs those by itself.
     */
    fun newest(json: String, have: String, now: Long): String? {
        val list = JSONObject(json).optJSONArray("releases") ?: return null
        val iso = SimpleDateFormat("yyyy-MM-dd'T'HH:mm:ss", Locale.US).apply { timeZone = TimeZone.getTimeZone("UTC") }
        val best = (0 until list.length()).map { list.getJSONObject(it) }
            .filter { it.optDouble("fraction", 0.0) >= 0.5 }
            .maxWithOrNull { a, b -> compare(a.getString("version"), b.getString("version")) } ?: return null
        val v = best.getString("version")
        if (!less(have, v)) return null
        val since = try { iso.parse(best.getJSONObject("serving").getString("startTime").take(19))?.time } catch (e: Exception) { null } ?: 0L
        return v.takeIf { less(have.substringBefore('.'), v.substringBefore('.')) || now - since > PATIENCE_MS }
    }

    private fun less(a: String, b: String) = compare(a, b) < 0

    private fun compare(a: String, b: String): Int {
        val x = a.split('.').map { it.toLongOrNull() ?: 0 }
        val y = b.split('.').map { it.toLongOrNull() ?: 0 }
        for (i in 0 until maxOf(x.size, y.size)) (x.getOrElse(i) { 0 }).compareTo(y.getOrElse(i) { 0 }).let { if (it != 0) return it }
        return 0
    }
}
