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
    /** Locked tabs cannot be closed (swipe, X, close all, back) until unlocked. */
    var locked = false
    var loading = false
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
