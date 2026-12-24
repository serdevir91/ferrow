package com.erdevirlabs.ferrow

import android.Manifest
import android.app.Activity
import android.content.Context
import android.webkit.GeolocationPermissions
import android.webkit.PermissionRequest
import java.util.concurrent.ConcurrentHashMap

/**
 * What a site may use: camera, microphone, location, protected media. Kept per profile in the prefs `siteperms`
 * ("kind|https://host" to true or false), never synced; "once" answers and everything from incognito live in memory only.
 */
object SitePerms {
    /** [askAcross]: an embedded player of another site may ask, in the name of the top site (protected video in embeds). */
    enum class Kind(val key: String, val label: String, val verb: String, val icon: Int, val needs: List<String>, val askAcross: Boolean = false) {
        CAMERA("camera", "Camera", "use your camera", R.drawable.ic_perm_camera, listOf(Manifest.permission.CAMERA)),
        MICROPHONE("microphone", "Microphone", "use your microphone", R.drawable.ic_perm_mic, listOf(Manifest.permission.RECORD_AUDIO)),
        LOCATION("location", "Location", "know your location", R.drawable.ic_perm_location,
            listOf(Manifest.permission.ACCESS_FINE_LOCATION, Manifest.permission.ACCESS_COARSE_LOCATION)),
        PROTECTED("protected", "Protected video", "play protected video", R.drawable.ic_dl_play, emptyList(), askAcross = true),
    }

    enum class Verdict { ALLOW, DENY, ASK }

    /**
     * The answer to a request of a frame at [frame] in a page at [top]; [stored] = the decision for the top site.
     * https only; a frame of another site never asks and gets something only when the top site already may.
     */
    fun decide(top: String?, frame: String?, stored: Boolean?, askAcross: Boolean = false): Verdict {
        if (!WebRules.isHttps(top) || !WebRules.isHttps(frame)) return Verdict.DENY
        return when {
            stored != null -> if (stored) Verdict.ALLOW else Verdict.DENY
            askAcross || WebRules.sameOrigin(top, frame) -> Verdict.ASK
            else -> Verdict.DENY
        }
    }

    private const val PREFS = "siteperms"
    /** Decisions of this process only: "Allow once", and all of incognito. */
    private val session = ConcurrentHashMap<String, Boolean>()
    private fun sp(ctx: Context) = ctx.applicationContext.getSharedPreferences(Profile.name(PREFS), Context.MODE_PRIVATE)
    private fun key(k: Kind, origin: String) = "${k.key}|$origin"

    fun get(ctx: Context, k: Kind, url: String?): Boolean? {
        val o = WebRules.origin(url).ifEmpty { return null }
        session[key(k, o)]?.let { return it }
        if (Profile.incognitoProcess) return null
        val p = sp(ctx)
        return if (p.contains(key(k, o))) p.getBoolean(key(k, o), false) else null
    }

    /** True while the site has [k] only until it is left ("Allow once"). */
    fun once(k: Kind, url: String?) = !Profile.incognitoProcess && session[key(k, WebRules.origin(url))] == true

    /** Stores a decision; null = ask again. [once] and incognito keep it in memory. */
    fun set(ctx: Context, k: Kind, url: String?, allow: Boolean?, once: Boolean = false) {
        val o = WebRules.origin(url).ifEmpty { return }
        session.remove(key(k, o))
        if (allow != null && (once || Profile.incognitoProcess)) { session[key(k, o)] = allow; return }
        if (Profile.incognitoProcess) return
        sp(ctx).edit().apply { if (allow == null) remove(key(k, o)) else putBoolean(key(k, o), allow) }.apply()
    }

    /** "Allow once" ends when no tab shows the site any more ([open] = addresses of all tabs). */
    fun left(open: List<String>) {
        if (session.isEmpty() || Profile.incognitoProcess) return
        val here = open.map { WebRules.origin(it) }.toSet()
        session.keys.removeAll { it.substringAfter('|') !in here }
    }

    /** Stored decisions by site, for Settings. */
    fun all(ctx: Context): Map<String, List<Pair<Kind, Boolean>>> {
        val out = sortedMapOf<String, MutableList<Pair<Kind, Boolean>>>()
        for ((k, v) in sp(ctx).all) {
            val kind = Kind.entries.firstOrNull { it.key == k.substringBefore('|') } ?: continue
            out.getOrPut(k.substringAfter('|')) { ArrayList() }.add(kind to (v as? Boolean ?: continue))
        }
        return out
    }

    /** Removes the decisions about every site whose origin [match] accepts. */
    fun forget(ctx: Context, match: (String) -> Boolean) {
        session.keys.removeAll { match(it.substringAfter('|')) }
        if (Profile.incognitoProcess) return
        val ed = sp(ctx).edit()
        sp(ctx).all.keys.filter { match(it.substringAfter('|')) }.forEach { ed.remove(it) }
        ed.apply()
    }

    fun clearAll(ctx: Context) { session.clear(); sp(ctx).edit().clear().apply() }
}

/** The permission questions of the pages in one browser window. All calls on the main thread. */
class SitePermUi(private val act: Activity, private val ui: Ui, private val runtime: RuntimeAsk, private val notice: (String) -> Unit) {
    private var open: Sheet? = null
    private var openFor: Any? = null
    /** Closed without an answer, per kind and site: after three times the site no longer asks in this session. */
    private val ignored = HashMap<String, Int>()

    /** Camera, microphone and protected media. [top] = origin of the page ([PageView.realOrigin]), [shown] = its tab is the one on screen, [granted] runs before a yes. */
    fun request(r: PermissionRequest, top: String?, shown: Boolean, granted: () -> Unit) {
        val kinds = r.resources.map {
            when (it) {
                PermissionRequest.RESOURCE_VIDEO_CAPTURE -> SitePerms.Kind.CAMERA
                PermissionRequest.RESOURCE_AUDIO_CAPTURE -> SitePerms.Kind.MICROPHONE
                PermissionRequest.RESOURCE_PROTECTED_MEDIA_ID -> SitePerms.Kind.PROTECTED
                else -> null
            }
        }
        if (kinds.isEmpty() || null in kinds || (Profile.incognitoProcess && SitePerms.Kind.PROTECTED in kinds)) { r.deny(); return }
        decide(kinds.filterNotNull(), top, r.origin.toString(), shown, r) { ok -> if (ok) { granted(); r.grant(r.resources) } else r.deny() }
    }

    /** The page's location request; Ferrow remembers the answer itself, WebView never does (`retain` = false). */
    fun location(origin: String, cb: GeolocationPermissions.Callback, top: String?, shown: Boolean) =
        decide(listOf(SitePerms.Kind.LOCATION), top, origin, shown, LOCATION_TAG) { ok -> cb.invoke(origin, ok, false) }

    fun cancelled(tag: Any) { if (openFor == tag) open?.dismiss() }
    /** Another tab came to the screen: the question about the old page goes (answer no, and it may ask again). */
    fun leave() { moved = true; open?.dismiss() }
    private var moved = false
    fun locationCancelled() = cancelled(LOCATION_TAG)

    private fun decide(kinds: List<SitePerms.Kind>, top: String?, frame: String, shown: Boolean, tag: Any, done: (Boolean) -> Unit) {
        val v = kinds.map { it to SitePerms.decide(top, frame, SitePerms.get(act, it, top), it.askAcross) }
        val ask = v.filter { it.second == SitePerms.Verdict.ASK }.map { it.first }
        val site = WebRules.origin(top)
        when {
            v.any { it.second == SitePerms.Verdict.DENY } -> done(false)
            ask.isEmpty() -> grant(kinds, done)
            !shown || open != null || act.isFinishing || ask.any { (ignored["${it.key}|$site"] ?: 0) >= 3 } -> done(false)
            else -> sheet(ask, top, site, tag) { ok -> if (ok) grant(kinds, done) else done(false) }
        }
    }

    /** The site may; Android has to agree too, and is asked only now. */
    private fun grant(kinds: List<SitePerms.Kind>, done: (Boolean) -> Unit) {
        val location = SitePerms.Kind.LOCATION in kinds
        runtime.ask(kinds.flatMap { it.needs }, any = location) { ok ->
            if (!ok) notice("Android does not let Ferrow use the ${kinds.filter { it.needs.isNotEmpty() }.joinToString(" and ") { it.label.lowercase() }}. Change it in the app's Android settings")
            done(ok)
        }
    }

    private fun sheet(ask: List<SitePerms.Kind>, top: String?, site: String, tag: Any, done: (Boolean) -> Unit) {
        var answered = false
        val sh = Sheet(ui)
        fun answer(allow: Boolean, once: Boolean) {
            answered = true
            ask.forEach { SitePerms.set(act, it, top, allow, once) }
            sh.dismiss()
            done(allow)
        }
        sh.title(site.removePrefix("https://"), "wants to " + ask.joinToString(" and ") { it.verb }, ask[0].icon)
        if (SitePerms.Kind.PROTECTED in ask) sh.note("Some video sites need this to play. The site gets an identifier of this device.")
        sh.guardTouches()
        if (Profile.incognitoProcess) sh.button("Allow until incognito closes", primary = true) { answer(true, true) }
        else {
            sh.button("Allow once", primary = true) { answer(true, true) }
            sh.button("Allow for this site") { answer(true, false) }
        }
        sh.button("Block") { answer(false, false) }
        open = sh; openFor = tag; moved = false
        sh.onDismiss = {
            open = null; openFor = null
            if (!answered) { if (!moved) ask.forEach { ignored.merge("${it.key}|$site", 1, Int::plus) }; done(false) }
        }
        sh.show()
    }

    /** Rows of the site sheet: every permission this site has a decision for; a tap changes it. */
    fun rows(sh: Sheet, url: String) {
        for (k in SitePerms.Kind.entries) {
            val v = SitePerms.get(act, k, url) ?: continue
            val state = if (!v) "Blocked" else if (SitePerms.once(k, url)) "Allowed this time" else "Allowed"
            sh.item(k.icon, k.label, "$state. Tap to change") { sh.dismiss(); change(k, url) }
        }
    }

    private fun change(k: SitePerms.Kind, url: String) {
        val now = SitePerms.get(act, k, url)
        val names = arrayOf("Ask every time", "Allow", "Block")
        ui.dialog().setTitle("${k.label} on ${WebRules.origin(url).removePrefix("https://")}")
            .setSingleChoiceItems(names, when (now) { null -> 0; true -> 1; false -> 2 }) { d, i ->
                SitePerms.set(act, k, url, listOf(null, true, false)[i])
                ignored.remove("${k.key}|${WebRules.origin(url)}")
                d.dismiss()
                notice("${k.label}: ${names[i].lowercase()}. Reload the page to apply")
            }.setNegativeButton("Cancel", null).show()
    }

    private companion object { const val LOCATION_TAG = "location" }
}
