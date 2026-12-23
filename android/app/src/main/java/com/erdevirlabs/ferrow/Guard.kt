package com.erdevirlabs.ferrow

import android.Manifest
import android.app.Activity
import android.app.AlertDialog
import android.app.DownloadManager
import android.content.Context
import android.content.Intent
import android.content.pm.PackageManager
import android.webkit.CookieManager
import java.net.HttpURLConnection
import java.net.URL

/** Confirm sheets ignore touches while another app draws over them (tapjacking, older Android versions). */
fun Sheet.guardTouches() { dialog.window?.decorView?.filterTouchesWhenObscured = true }

fun AlertDialog.guardTouches() { window?.decorView?.filterTouchesWhenObscured = true }

/** Requests Ferrow makes itself in place of a page: headers are decided again at every redirect. */
object WebFetch {
    /**
     * Opens [url] and follows up to 8 redirects by hand; the response code is already read. [page] = the page that asked:
     * its address is sent as Referer by [WebRules.referer]. Cookies come from this process's cookie store for the
     * address of each hop, with [cookiesFrom] set only for addresses of that page's own site. [prepare] sets further headers.
     */
    fun open(url: String, page: String, cookiesFrom: String? = null, prepare: (HttpURLConnection) -> Unit): HttpURLConnection {
        var at = url
        for (hop in 0..8) {
            val c = URL(at).openConnection() as HttpURLConnection
            c.instanceFollowRedirects = false
            c.connectTimeout = 15000
            c.readTimeout = 30000
            prepare(c)
            WebRules.referer(page, at).takeIf { it.isNotEmpty() }?.let { c.setRequestProperty("Referer", it) }
            val host = WebRules.parse(at)?.host.orEmpty()
            if (cookiesFrom == null || WebRules.sameSite(WebRules.parse(cookiesFrom)?.host.orEmpty(), host, Native::registrableDomain))
                CookieManager.getInstance().getCookie(at)?.let { c.setRequestProperty("Cookie", it) }
            val code = c.responseCode
            if (code !in setOf(301, 302, 303, 307, 308)) return c
            val next = WebRules.redirect(at, c.getHeaderField("Location"), httpsOnly = WebRules.isHttps(at))
            c.disconnect()
            at = next ?: throw java.io.IOException("Redirect to an address that is not allowed")
        }
        throw java.io.IOException("Too many redirects")
    }
}

/** Questions before a file is saved or opened that the user may not have asked for. */
object DownloadGuard {
    /** One question at a time: a page that starts many downloads gets one, the rest are dropped. */
    private var openIn: java.lang.ref.WeakReference<Activity>? = null

    /** Asks before saving [name] from [url]: an app package, or a download no tap started. [save] runs on "Download". */
    fun ask(act: Activity, ui: Ui, name: String, mime: String, url: String, page: String, save: () -> Unit) {
        // A screen that was destroyed under its question (theme change) no longer counts.
        if (openIn?.get()?.let { it === act || !it.isDestroyed } == true || act.isFinishing) return
        val sh = Sheet(ui)
        val app = WebRules.isAppPackage(name, mime)
        val from = WebRules.parse(url)?.host ?: WebRules.parse(page)?.host ?: "this page"
        sh.title(if (app) "Download this app file?" else "Download this file?", from, R.drawable.ic_download)
        sh.note(name, ui.pal.fg)
        sh.note(if (app) "App files can install software on your device. Download it only when you trust $from." else "The page started this download by itself.")
        sh.guardTouches()
        sh.button("Download", primary = !app) { sh.dismiss(); save() }
        sh.button("Cancel", primary = app) { sh.dismiss() }
        sh.onDismiss = { openIn = null }
        openIn = java.lang.ref.WeakReference(act)
        sh.show()
    }

    /** Warns before an app package goes to the system installer. */
    fun askOpen(act: Activity, item: Downloads.Item, open: () -> Unit) {
        val ui = Ui(act, Palette.of(act, Prefs(act)))
        // Android ends the installer without a word when the app that asks has no install permission (Google Play build).
        val files = !mayInstall(act) && Downloads.mimeOf(item.name, item.mime) == APK
        ui.dialog().setTitle("Install this app?")
            .setMessage("${item.name}\n\n" + (if (item.host.isNotEmpty()) "Downloaded from ${item.host}. " else "") +
                "Apps from outside a store can read your data or cost you money. Continue only when you trust the source." +
                (if (files) "\n\nThe Google Play version of Ferrow cannot start the installer. Your phone's Files app can: tap the file there." else ""))
            .setPositiveButton(if (files) "Open Files" else "Continue") { _, _ -> if (files) openFiles(act) else open() }
            .setNegativeButton("Cancel", null).show().guardTouches()
    }

    private const val APK = "application/vnd.android.package-archive"

    /** True when this build may hand an APK to the system installer (only the `github` flavor asks for the permission). */
    private fun mayInstall(ctx: Context): Boolean = try {
        ctx.packageManager.getPackageInfo(ctx.packageName, PackageManager.GET_PERMISSIONS).requestedPermissions
            ?.contains(Manifest.permission.REQUEST_INSTALL_PACKAGES) == true
    } catch (e: Exception) { false }

    /** The phone's own list of the Downloads folder; its Files app may start the installer. */
    private fun openFiles(act: Activity) = try {
        act.startActivity(Intent(DownloadManager.ACTION_VIEW_DOWNLOADS).addFlags(Intent.FLAG_ACTIVITY_NEW_TASK))
    } catch (e: Exception) { Downloads.toast(act, "Open your Files app, then the Downloads folder") }
}
