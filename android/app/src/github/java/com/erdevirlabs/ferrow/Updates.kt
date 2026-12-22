package com.erdevirlabs.ferrow

import android.app.Activity
import android.app.AlertDialog
import android.app.PendingIntent
import android.content.BroadcastReceiver
import android.content.Context
import android.content.Intent
import android.content.pm.PackageInstaller
import android.os.Build
import android.os.Handler
import android.os.Looper
import android.widget.LinearLayout
import android.widget.ProgressBar
import android.widget.Toast
import org.json.JSONArray
import java.io.File
import java.net.HttpURLConnection
import java.net.URL
import java.security.MessageDigest
import kotlin.concurrent.thread

/** A GitHub release: tag, release notes and asset name -> download URL. */
class Release(val tag: String, val notes: String, val assets: Map<String, String>)

/**
 * Self-update from GitHub Releases (this build is distributed there, not on Play):
 * check, download the APK for this ABI, verify it against SHA256SUMS.txt, install with PackageInstaller.
 * Flavor `github` only; the `play` flavor has its own Updates (Play In-App Updates).
 */
object Updates {
    const val REPO = "serdevir91/ferrow"
    const val RELEASES_URL = "https://github.com/$REPO/releases"
    const val AUTO_INTERVAL_MS = 12L * 3600_000
    private const val REMIND_AFTER_MS = 3L * 24 * 3600_000

    private val main = Handler(Looper.getMainLooper())

    /** Calls [done] (on a background thread) with the newest release when it is newer than [current], else null. */
    fun check(current: String, done: (Release?) -> Unit) {
        thread(name = "update-check", isDaemon = true) {
            val rel = try {
                // /releases (not /latest) so pre-releases count while Ferrow is in beta.
                val r = JSONArray(get("https://api.github.com/repos/$REPO/releases?per_page=1")).getJSONObject(0)
                val list = r.getJSONArray("assets")
                val assets = (0 until list.length()).map { list.getJSONObject(it) }
                    .associate { it.getString("name") to it.getString("browser_download_url") }
                Release(r.getString("tag_name"), r.optString("body", ""), assets)
            } catch (e: Exception) {
                null
            }
            done(if (rel != null && isNewer(rel.tag, current)) rel else null)
        }
    }

    /** Automatic check, at most every 12 h; does not nag again about a version the user put off for 3 days. */
    fun autoCheck(act: Activity, ui: Ui, p: Prefs, openUrl: (String) -> Unit, beforeInstall: () -> Unit) {
        val now = System.currentTimeMillis()
        if (!p.autoUpdate || now - p.lastUpdateCheck < AUTO_INTERVAL_MS) return
        p.lastUpdateCheck = now
        check(BuildConfig.VERSION_NAME) { rel ->
            if (rel == null) return@check
            if (rel.tag == p.laterUpdate && now - p.laterUpdateAt < REMIND_AFTER_MS) return@check
            main.post { if (!act.isFinishing) prompt(act, ui, rel, openUrl, beforeInstall) { p.laterUpdate = rel.tag; p.laterUpdateAt = now } }
        }
    }

    /** Settings "Check for updates": toast when current, else the update dialog. */
    fun manual(act: Activity, ui: Ui, p: Prefs, openUrl: (String) -> Unit) {
        Toast.makeText(act, "Checking for updates…", Toast.LENGTH_SHORT).show()
        check(BuildConfig.VERSION_NAME) { rel ->
            main.post {
                if (act.isFinishing) return@post
                p.lastUpdateCheck = System.currentTimeMillis()
                // The browser already saved its tabs when the settings screen opened.
                if (rel == null) Toast.makeText(act, "Ferrow is up to date", Toast.LENGTH_SHORT).show()
                else prompt(act, ui, rel, openUrl, {})
            }
        }
    }

    /** "Update available" dialog; Update now downloads and installs inside the app. */
    fun prompt(act: Activity, ui: Ui, rel: Release, openUrl: (String) -> Unit, beforeInstall: () -> Unit, onLater: () -> Unit = {}) {
        val notes = rel.notes.lines().filter { it.isNotBlank() }.take(12).joinToString("\n")
            .replace(Regex("[*`#]"), "").let { if (it.length > 700) it.take(700) + "…" else it }
        ui.dialog().setTitle("Ferrow ${rel.tag.removePrefix("v")} is available")
            .setMessage(notes.ifEmpty { "A new version is ready." } + "\n\nFerrow restarts to install it; your tabs are kept.")
            .setPositiveButton("Update now") { _, _ -> download(act, ui, rel, beforeInstall) }
            .setNegativeButton("Later") { _, _ -> onLater() }
            .setNeutralButton("Details") { _, _ -> openUrl("$RELEASES_URL/tag/${rel.tag}") }
            .show()
    }

    /** The APK for this device: its main ABI, else the universal one. */
    fun apkName(rel: Release): String? {
        val v = rel.tag.removePrefix("v")
        val abi = Build.SUPPORTED_ABIS.firstOrNull()
        return listOf("ferrow-$v-$abi.apk", "ferrow-$v-universal.apk").firstOrNull { it in rel.assets }
    }

    private class UnsignedException : Exception()

    private fun download(act: Activity, ui: Ui, rel: Release, beforeInstall: () -> Unit) {
        val name = apkName(rel)
        val sumsUrl = rel.assets["SHA256SUMS.txt"]
        val sigUrl = rel.assets["SHA256SUMS.txt.sig"]
        if (name == null || sumsUrl == null) { fail(act, "This release has no APK for your phone."); return }
        val bar = ProgressBar(act, null, android.R.attr.progressBarStyleHorizontal).apply { max = 100; isIndeterminate = true }
        val box = LinearLayout(act).apply { setPadding(ui.dp(24), ui.dp(16), ui.dp(24), 0); addView(bar, LinearLayout.LayoutParams(-1, -2)) }
        val cancel = java.util.concurrent.atomic.AtomicBoolean(false)
        val dlg: AlertDialog = ui.dialog().setTitle("Downloading Ferrow ${rel.tag.removePrefix("v")}").setView(box)
            .setNegativeButton("Cancel") { _, _ -> cancel.set(true) }.setCancelable(false).show()
        thread(name = "update-download", isDaemon = true) {
            val dir = File(act.cacheDir, "update").apply { deleteRecursively(); mkdirs() }
            val apk = File(dir, name)
            val err = try {
                // The checksums count only with the signature of the release key, which GitHub does not have.
                val sums = get(sumsUrl)
                if (sigUrl == null || !Native.releaseSums(sums, get(sigUrl))) throw UnsignedException()
                val want = sums.lines().map { it.trim().split(Regex("\\s+")) }
                    .firstOrNull { it.size >= 2 && it.last().removePrefix("*") == name }?.first()?.lowercase()
                    ?: throw IllegalStateException("no checksum for $name")
                val md = MessageDigest.getInstance("SHA-256")
                val c = open(rel.assets.getValue(name))
                val total = c.contentLengthLong
                c.inputStream.use { input ->
                    apk.outputStream().use { out ->
                        val buf = ByteArray(64 * 1024)
                        var done = 0L
                        var shown = -1
                        while (true) {
                            if (cancel.get()) throw InterruptedException()
                            val n = input.read(buf)
                            if (n < 0) break
                            out.write(buf, 0, n); md.update(buf, 0, n); done += n
                            val pct = if (total > 0) (done * 100 / total).toInt() else -1
                            if (pct != shown) { shown = pct; main.post { bar.isIndeterminate = pct < 0; if (pct >= 0) bar.progress = pct } }
                        }
                    }
                }
                val got = md.digest().joinToString("") { "%02x".format(it) }
                if (got != want) throw SecurityException("checksum mismatch")
                null
            } catch (e: InterruptedException) {
                ""
            } catch (e: UnsignedException) {
                "This release is not signed by Ferrow. It was not installed."
            } catch (e: SecurityException) {
                "The download is damaged (checksum mismatch). Try again later."
            } catch (e: Exception) {
                "Download failed. Check your connection and try again."
            }
            main.post {
                if (dlg.isShowing) dlg.dismiss()
                when {
                    err == "" -> apk.delete()
                    err != null -> { apk.delete(); fail(act, err) }
                    else -> { beforeInstall(); install(act, apk) }
                }
            }
        }
    }

    /** APK being installed, and whether the "install unknown apps" permission was missing at commit. */
    internal var pendingApk: File? = null
    internal var neededPermission = false

    internal fun install(ctx: Context, apk: File) {
        pendingApk = apk
        neededPermission = !ctx.packageManager.canRequestPackageInstalls()
        try {
            val installer = ctx.packageManager.packageInstaller
            val params = PackageInstaller.SessionParams(PackageInstaller.SessionParams.MODE_FULL_INSTALL).apply {
                setAppPackageName(ctx.packageName)
                // Android 12+: no confirm screen once Ferrow itself installed the current version.
                if (Build.VERSION.SDK_INT >= 31) setRequireUserAction(PackageInstaller.SessionParams.USER_ACTION_NOT_REQUIRED)
            }
            val id = installer.createSession(params)
            installer.openSession(id).use { s ->
                s.openWrite("ferrow.apk", 0, apk.length()).use { out -> apk.inputStream().use { it.copyTo(out) }; s.fsync(out) }
                val intent = Intent(ctx, UpdateReceiver::class.java).setPackage(ctx.packageName)
                val flags = PendingIntent.FLAG_UPDATE_CURRENT or (if (Build.VERSION.SDK_INT >= 31) PendingIntent.FLAG_MUTABLE else 0)
                s.commit(PendingIntent.getBroadcast(ctx, id, intent, flags).intentSender)
            }
        } catch (e: Exception) {
            fail(ctx, "Could not start the installer: ${e.message}")
        }
    }

    /** Removes a downloaded APK left from an earlier update. */
    fun cleanup(ctx: Context) { thread(isDaemon = true) { File(ctx.cacheDir, "update").deleteRecursively() } }

    internal fun fail(ctx: Context, msg: String) = Toast.makeText(ctx, msg, Toast.LENGTH_LONG).show()

    private fun open(url: String): HttpURLConnection {
        val c = URL(url).openConnection() as HttpURLConnection
        c.setRequestProperty("User-Agent", "Ferrow/${BuildConfig.VERSION_NAME}")
        c.setRequestProperty("Accept", "application/vnd.github+json")
        c.connectTimeout = 15000
        c.readTimeout = 30000
        c.instanceFollowRedirects = true
        if (c.responseCode !in 200..299) throw IllegalStateException("HTTP ${c.responseCode}")
        return c
    }

    private fun get(url: String): String = open(url).inputStream.bufferedReader().use { it.readText() }

    /** True when [tag] ("v1.2.3" or "v1.2.3-beta") is a later version than [current]. A final release beats its pre-releases. */
    fun isNewer(tag: String, current: String): Boolean {
        fun parse(v: String): Pair<List<Int>, String> {
            val s = v.trim().removePrefix("v")
            val core = s.substringBefore('-')
            val pre = if ('-' in s) s.substringAfter('-') else ""
            return core.split('.').map { it.toIntOrNull() ?: 0 }.let { it + List(maxOf(0, 3 - it.size)) { 0 } } to pre
        }
        val (a, ap) = parse(tag)
        val (b, bp) = parse(current)
        for (i in 0 until maxOf(a.size, b.size)) {
            val x = a.getOrElse(i) { 0 }
            val y = b.getOrElse(i) { 0 }
            if (x != y) return x > y
        }
        return when {
            ap == bp -> false
            ap.isEmpty() -> true
            bp.isEmpty() -> false
            else -> ap > bp
        }
    }
}

/** Gets the PackageInstaller result: shows the system confirm screen when needed, or the error. */
class UpdateReceiver : BroadcastReceiver() {
    override fun onReceive(ctx: Context, intent: Intent) {
        when (val status = intent.getIntExtra(PackageInstaller.EXTRA_STATUS, PackageInstaller.STATUS_FAILURE)) {
            PackageInstaller.STATUS_PENDING_USER_ACTION -> {
                @Suppress("DEPRECATION")
                val confirm = if (Build.VERSION.SDK_INT >= 33) intent.getParcelableExtra(Intent.EXTRA_INTENT, Intent::class.java)
                else intent.getParcelableExtra(Intent.EXTRA_INTENT)
                confirm?.addFlags(Intent.FLAG_ACTIVITY_NEW_TASK)?.let { ctx.startActivity(it) }
            }
            PackageInstaller.STATUS_SUCCESS -> {}
            PackageInstaller.STATUS_FAILURE_ABORTED -> {
                // Android drops the session when the user first has to allow "install unknown apps";
                // once allowed, start the install again with the APK already downloaded.
                val apk = Updates.pendingApk
                if (Updates.neededPermission && apk != null && apk.exists() && ctx.packageManager.canRequestPackageInstalls()) {
                    Updates.install(ctx.applicationContext, apk)
                } else {
                    Updates.pendingApk = null
                    Updates.fail(ctx, "Update cancelled")
                }
            }
            else -> Updates.fail(ctx, "Update failed ($status): ${intent.getStringExtra(PackageInstaller.EXTRA_STATUS_MESSAGE) ?: "unknown error"}")
        }
    }
}
