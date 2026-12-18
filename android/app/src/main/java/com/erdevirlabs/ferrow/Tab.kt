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
