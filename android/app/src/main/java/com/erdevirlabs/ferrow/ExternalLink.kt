package com.erdevirlabs.ferrow

import android.app.Activity
import android.content.ActivityNotFoundException
import android.content.Intent
import android.net.Uri

/**
 * Links that belong to other apps (`intent:`, `market:`, `tel:`, own schemes). They open only after a real tap on the
 * page and, but for phone, mail and message links, after a question that names the app and the site.
 */
class ExternalLink(private val act: Activity, private val ui: Ui, private val incognito: Boolean, private val notice: (String) -> Unit) {
    private var open: Sheet? = null

    /** Another tab came to the screen: the question about the old page goes. */
    fun leave() { open?.dismiss() }

    /**
     * [page] = address of the page, [tapped] = the user really touched it, [load] opens a web address in the tab
     * (null for frames: they never move the page).
     */
    fun follow(uri: Uri, page: String?, tapped: Boolean, load: ((String) -> Unit)?) {
        val scheme = uri.scheme?.lowercase() ?: return
        if (scheme == "magnet") {
            if (tapped) Torrents.openLink(act, uri.toString(), incognito) else notice("The page tried to open a torrent")
            return
        }
        val i = try {
            if (scheme == "intent" || scheme == "android-app") Intent.parseUri(uri.toString(), if (scheme == "intent") Intent.URI_INTENT_SCHEME else Intent.URI_ANDROID_APP_SCHEME)
            else Intent(Intent.ACTION_VIEW, uri)
        } catch (e: Exception) { return }
        val fallback = WebRules.fallbackUrl(i.getStringExtra("browser_fallback_url"))
        val data = i.dataString
        // The page decides only what is opened, never how: no component, no extras, no flags (URI grants, new tasks).
        i.addCategory(Intent.CATEGORY_BROWSABLE)
        i.component = null
        i.selector = null
        i.clipData = null
        i.replaceExtras(null as android.os.Bundle?)
        i.flags = 0
        if (i.data?.scheme?.lowercase() in LOCAL) return
        val target = try { act.packageManager.resolveActivity(i, 0)?.activityInfo } catch (e: Exception) { null }
        if (i.`package` == act.packageName || target?.packageName == act.packageName) {
            // Meant for a browser, and this is one: a plain web address stays in the tab.
            (if (WebRules.isWeb(data)) data else fallback)?.let { load?.invoke(it) }
            return
        }
        if (target == null && fallback != null) { load?.invoke(fallback); return }
        if (!tapped) { notice("The page tried to open another app"); return }
        // VIEW links of every scheme are visible to Ferrow (manifest <queries>): no answer means no such app.
        if (target == null && i.action == Intent.ACTION_VIEW) { notice(NO_APP); return }
        if (!incognito && scheme in PLAIN) { start(i, fallback, load); return }
        if (open != null || act.isFinishing) return
        val app = target?.takeIf { it.packageName != "android" }?.loadLabel(act.packageManager)?.toString()?.let { WebRules.stripFormat(it).take(40) }
        val sh = Sheet(ui)
        sh.title(if (app != null) "Open $app?" else "Open another app?", WebRules.parse(page)?.host ?: "This page", R.drawable.ic_share)
        sh.note("The site wants to leave Ferrow and open ${app ?: "an app on this device"}." +
            if (incognito) " The other app is not incognito and may keep what you open." else "")
        sh.guardTouches()
        sh.button("Open", primary = true) { sh.dismiss(); start(i, fallback, load) }
        sh.button("Stay in Ferrow") { sh.dismiss() }
        sh.onDismiss = { open = null }
        open = sh
        sh.show()
    }

    private fun start(i: Intent, fallback: String?, load: ((String) -> Unit)?) {
        try { act.startActivity(i) } catch (e: Exception) {
            if (fallback != null) load?.invoke(fallback)
            else notice(if (e is ActivityNotFoundException) NO_APP else "The link could not be opened")
        }
    }

    private companion object {
        const val NO_APP = "No app on this device opens this link"

        /** Schemes that only fill in a dialer, mail or message screen. */
        val PLAIN = setOf("tel", "mailto", "sms", "smsto")
        val LOCAL = setOf("file", "content", "javascript", "data", "about", "blob")
    }
}
