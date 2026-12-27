package com.erdevirlabs.ferrow

import android.graphics.Bitmap
import android.os.Bundle
import android.webkit.WebView
import java.util.concurrent.ConcurrentHashMap
import java.util.concurrent.atomic.AtomicInteger
import java.util.concurrent.atomic.AtomicIntegerArray
import java.util.concurrent.atomic.AtomicLong

/**
 * One browser tab. [view] is null while the tab sleeps (hibernated): only [state] (navigation
 * history) is kept, so form text and JS state are lost. [icon] survives sleep and restarts; page
 * thumbnails live on disk (filesDir/tabs/<id>.jpg) and are in [thumb] only while the tab manager is open.
 */
class Tab(var url: String, val id: Long = nextId.incrementAndGet()) {
    var title = ""
    var view: WebView? = null
    var state: Bundle? = null
    var lastUsed = System.nanoTime()
    var desktop = false
    /** Desktop address Ferrow made out of a mobile one, and that one: the way back when the first does not exist. */
    var desktopTry: Pair<String, String>? = null
    /** Locked tabs cannot be closed (swipe, X, close all, back) until unlocked. */
    var locked = false
    var loading = false
    /** Load progress of the page, 0..100. */
    var progress = 0
    /** Address of the page itself, from the request on (network thread); certificate and sign-in questions check it. */
    @Volatile var mainUrl = ""
    /** http address a typed name may be retried with once (PageTrust). */
    var httpRetry = ""
    /** http address that was sent to https (PageTrust). */
    @Volatile var httpFrom = ""
    /** A certificate or sign-in question that waits until the tab is on screen. */
    var question: (() -> Sheet?)? = null
    /** Uptime of the last load the user started from Ferrow's own surface (address bar, menus, links of other apps). */
    var askedAt = 0L
    /** Address and script of the error page that takes the place of WebView's own (ErrorPage); null = the page loaded. */
    var failed: Pair<String, String>? = null
    /** The tab shows an error page: no lock in the address bar. */
    var broken = false
    val crashes = CrashGuard()
    /** Messages (alert, confirm, prompt) of the page load [dialogPage], and whether the user stopped them (JsDialogs). */
    var dialogs = 0
    var dialogPage = -1
    var dialogsOff = false
    /** Page loads started here (tells a real load from an address change inside the page). */
    var loads = 0
    var opener = 0L  // id of the tab that opened this one; back on its first page returns there

    var thumb: Bitmap? = null
    var icon: Bitmap? = null
    var iconDirty = false
    /** Host of the last page that started loading here; the icon is dropped when it changes. */
    var pageHost: String? = null
    // Blocked on the current page: total, per kind (Native.KINDS) and per blocked host.
    val blocked = AtomicInteger()
    val blockedKinds = AtomicIntegerArray(Native.KINDS.size)
    val blockedHosts = ConcurrentHashMap<String, AtomicInteger>()
    /** Video and HLS addresses the current page loaded (any frame), newest first; Ferrow's player picks from them. */
    val media = java.util.concurrent.ConcurrentLinkedDeque<String>()
    /** Last tap on the page: when, and whether it hit a link/button (popups from other taps are suspicious). */
    @Volatile var tapAt = 0L
    @Volatile var tapOnLink = true
    /** What that tap hit ([PopupRules]) and the address of the tapped link, "" when there was none. */
    @Volatile var tapHit = PopupRules.CONTROL
    @Volatile var tapHref = ""
    /** The load that runs now began at the tapped link: its server may send it on to another site. */
    @Volatile var chained = false
    /** The tapped link was opened in a window of its own. */
    @Volatile var tapServed = false
    /** Windows opened from here whose first address is not known yet. */
    var waiting = 0
    /** The tapped link, opened again by Ferrow after an ad took its place; not refused a second time. */
    @Volatile var follow = ""
    /** The page that opened this window, until the window shows another site or is touched: it may still turn into an ad. */
    @Volatile var bornOn: String? = null
    /** Pop-ups blocked on this page; the last few can be opened from the site sheet. */
    val popupsBlocked = AtomicInteger()
    val popupUrls = java.util.concurrent.ConcurrentLinkedDeque<String>()
    /** A window was opened from this tab at this uptime: a jump to another site right after it is an ad. */
    @Volatile var popupAt = 0L
    /** Ferrow's page script runs in this tab's WebView from document start (PagePlayer). */
    var early = false
    /** Set while this tab is a pop-up that is not shown yet (tap-to-ad check); the tab that opened it. */
    @Volatile var popupFrom: Tab? = null
    @Volatile var popupSuspicious = false
    /** The page plays its video itself (the player failed or the user chose so) until the next page. */
    @Volatile var pagePlaysVideo = false
    /** URL a media document was last handed to the player for (no second hand-over on reloads). */
    var playerUrl: String? = null

    fun resetBlocked() {
        blocked.set(0)
        for (i in 0 until blockedKinds.length()) blockedKinds.set(i, 0)
        blockedHosts.clear()
    }

    fun label(home: String): String = when {
        title.isNotBlank() -> title
        url.startsWith(home) || url.isBlank() -> "New tab"
        else -> Prefs.host(url).ifBlank { url }
    }

    companion object {
        val nextId = AtomicLong(System.currentTimeMillis())
    }
}

/** A closed tab that can be reopened (undo / recently closed). */
class ClosedTab(val id: Long, val url: String, val title: String, val state: Bundle?, val index: Int, val icon: Bitmap?)
