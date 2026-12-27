package com.erdevirlabs.ferrow

import android.webkit.WebView
import java.net.URI

/**
 * "Desktop site" of a tab. A user agent alone changes little: servers ask the client hints (Sec-CH-UA-Mobile) first,
 * and most sites are one responsive page that follows the width of the window. So a desktop tab says "not mobile" in
 * the user agent and the client hints and lays the page out [WIDTH] CSS pixels wide. The page's scripts see the real
 * screen and platform: made-up values there are what bot checks look for.
 *
 * YouTube checks more than others: a video in a "Linux computer" that is a phone stopped after a minute in about half of
 * the runs. There a desktop tab says what is true, an Android tablet, and asks for the desktop page by its address.
 *
 * The Chrome Web Store sends phones to a page that only says "available on desktop". Ferrow runs its extensions, so the
 * store is told "computer" in every tab; its pages fit a phone's screen by themselves and stay that wide.
 */
object DesktopSite {
    /** What a view tells a site it is; [STORE] = a computer, but the page keeps the width of the phone. */
    enum class As { PHONE, COMPUTER, TABLET, STORE }

    /** Wide enough for the desktop step of common layouts (Bootstrap 1200, Tailwind 1280). */
    const val WIDTH = 1280

    val userAgent: String
        get() = "Mozilla/5.0 (X11; Linux x86_64) AppleWebKit/537.36 (KHTML, like Gecko) Chrome/${EngineUpdate.major}.0.0.0 Safari/537.36"

    val tabletAgent: String
        get() = "Mozilla/5.0 (Linux; Android 10; K) AppleWebKit/537.36 (KHTML, like Gecko) Chrome/${EngineUpdate.major}.0.0.0 Safari/537.36"

    /** Sites whose desktop page is asked for as a tablet. Not YouTube Music and Studio: those send Android to their apps. */
    fun asTablet(url: String): Boolean =
        try { URI(url.substringBefore('#').substringBefore('?')).host?.lowercase() in YOUTUBE } catch (e: Exception) { false }

    /** YouTube sends tablets to its touch page: the address of the desktop one instead, or null when [url] is no such page. */
    fun youtubePage(url: String): String? {
        if (!asTablet(url) || !url.contains("//m.youtube.com/", ignoreCase = true)) return null
        val u = try { URI(url.substringBefore('#').substringBefore('?')) } catch (e: Exception) { return null }
        val query = url.substringBefore('#').substringAfter('?', "").split('&').filter { it.isNotEmpty() }
        // Asked for already, or on the way through the sign-in: as YouTube wants it.
        if (query.any { it == "app=desktop" } || u.path.orEmpty().startsWith("/signin")) return null
        val rest = query.filter { !it.startsWith("app=") && !it.startsWith("persist_app=") } + listOf("app=desktop", "persist_app=0")
        return "https://www.youtube.com${u.rawPath.orEmpty()}?${rest.joinToString("&")}"
    }

    /** What a tab with "Desktop site" [on] or off tells the site of [url]. */
    fun tells(on: Boolean, url: String): As = when {
        !on -> if (ExtInstall.isStore(url)) As.STORE else As.PHONE
        asTablet(url) -> As.TABLET
        else -> As.COMPUTER
    }

    /** The store's start page for its "only available on desktop" page, or null when [url] is another one. */
    fun storeStart(url: String): String? =
        if (ExtInstall.isStore(url) && url.substringBefore('#').substringBefore('?').trimEnd('/').endsWith(".com/unsupported")) "https://chromewebstore.google.com/" else null

    /** Settings of a tab that opens [url]. */
    fun apply(v: WebView, on: Boolean, url: String) {
        val s = v.settings
        val says = tells(on, url)
        if (v is PageView) v.says = says
        s.userAgentString = when (says) { As.PHONE -> null; As.TABLET -> tabletAgent; else -> userAgent }
        s.useWideViewPort = true
        s.loadWithOverviewMode = on
        DocStart.clientHints(v, when (says) { As.PHONE -> null; As.TABLET -> ::tabletHints; else -> ::hints })
        if (v !is PageView) return
        if (on && v.desktopScript == null) v.desktopScript = DocStart.addScript(v, script(v.fitNext))
        else if (!on) { v.desktopScript?.remove(); v.desktopScript = null; v.fitNext = false }
    }

    /** Call before [apply] when "Desktop site" was turned on: a reload brings back the zoom of the phone page. */
    fun fitNext(v: WebView) {
        if (v !is PageView) return
        v.desktopScript?.remove(); v.desktopScript = null
        v.fitNext = true
    }

    /** The page of [fitNext] is there: from now on the user's own zoom stays over a reload. */
    fun fitted(v: WebView) {
        if (v !is PageView || !v.fitNext) return
        v.fitNext = false
        if (v.desktopScript == null) return
        v.desktopScript?.remove()
        v.desktopScript = DocStart.addScript(v, script(false))
    }

    /** True when [v] tells the site of [url] the wrong thing; its settings are right after this, the page has to load again. */
    fun follow(v: WebView, on: Boolean, url: String): Boolean {
        if (!lies(v, on, url)) return false
        apply(v, on, url)
        return true
    }

    /** [follow]'s question alone. */
    fun lies(v: WebView, on: Boolean, url: String): Boolean = v is PageView && WebRules.isWeb(url) && v.says != tells(on, url)

    /** The hints of this phone's web engine [phone], told as Chrome on a Linux computer. */
    fun hints(phone: Map<String, Any?>): Map<String, Any?> = told(phone, "Desktop") +
        mapOf("PLATFORM" to "Linux", "PLATFORM_VERSION" to "", "ARCHITECTURE" to "x86", "BITNESS" to 64)

    /** The same, told as Chrome on an Android tablet. */
    fun tabletHints(phone: Map<String, Any?>): Map<String, Any?> = told(phone, "Tablet")

    private fun told(phone: Map<String, Any?>, form: String) = phone + mapOf(
        "BRAND_VERSION_LIST" to (phone["BRAND_VERSION_LIST"] as? Array<*>)?.map { b ->
            val l = (b as Array<*>).map { it.toString() }
            (if (l.firstOrNull() == "Android WebView") listOf("Google Chrome") + l.drop(1) else l).toTypedArray()
        }?.toTypedArray(),
        "MODEL" to "", "MOBILE" to false,
    ) + (if ("FORM_FACTORS" in phone) mapOf("FORM_FACTORS" to arrayOf(form)) else emptyMap())

    private val YOUTUBE = setOf("youtube.com", "www.youtube.com", "m.youtube.com")

    /** The desktop address of a page on a mobile host (m.site.com, en.m.site.org, mobile.site.com), or null. */
    fun address(url: String): String? {
        val u = try { URI(url) } catch (e: Exception) { return null }
        val host = u.host?.lowercase() ?: return null
        if (u.scheme != "http" && u.scheme != "https") return null
        val labels = host.split('.')
        // The site's own name (last two labels) stays: m.co is a site, not a mobile host.
        val at = labels.dropLast(2).indexOfFirst { it == "m" || it == "mobile" || it == "touch" }
        if (at !in 0..1) return null
        val rest = labels.filterIndexed { i, _ -> i != at }.joinToString(".")
        val from = url.indexOf(host, ignoreCase = true)
        return url.replaceRange(from, from + host.length, rest)
    }

    /**
     * Runs before the page's scripts. The page's viewport tag is rewritten the moment the parser adds it, so its first
     * layout is wide already. A page that sets the tag back again and again wins in the end (no endless loop).
     * A page that was open before as a phone page comes back with that page's zoom (exactly 1, so only a corner of the
     * wide page is on screen): it is brought back to the width of the screen until the user touches it. [fit]: from any zoom.
     * One more pixel of width meanwhile: without a new layout the engine keeps the old zoom.
     * [youtubePage]'s words leave the address once they did their work: links that are shared or saved stay as they were.
     */
    fun script(fit: Boolean) = """(function(){'use strict';
if(!/^https?:/.test(location.protocol))return;
var W=$WIDTH,D=document;
var w=screen.width;
try{if(window.top!==window)return}catch(e){return}
if(location.hostname==='www.youtube.com')D.addEventListener('yt-navigate-finish',function(){try{var s=location.search;if(!/[?&]persist_app=0/.test(s))return;
var q=s.slice(1).split('&').filter(function(x){return x!=='app=desktop'&&x!=='persist_app=0'}).join('&');
history.replaceState(history.state,'',location.pathname+(q?'?'+q:'')+location.hash)}catch(e){}});
var L=Math.max(W,w),B='width='+L,C=B,left=60,seen=false,ob=null;
function fix(m){if(!m||m.nodeName!=='META'||!/^viewport$/i.test(m.getAttribute('name')||''))return;seen=true;
if(m.getAttribute('content')!==C&&left-->0)m.setAttribute('content',C)}
function none(){if(seen||!D.head||!/html/i.test(D.contentType))return;var m=D.createElement('meta');m.name='viewport';m.content=C;seen=true;D.head.appendChild(m)}
function look(l){for(var i=0;i<l.length;i++){var r=l[i];if(r.type==='attributes'){fix(r.target);continue}
for(var j=0;j<r.addedNodes.length;j++){var n=r.addedNodes[j];if(n.nodeName==='META')fix(n);else if(n.nodeName==='HEAD')scan();else if(n.nodeName==='BODY')none()}}}
function scan(){var a=D.querySelectorAll('meta[name="viewport" i]');for(var i=0;i<a.length;i++)fix(a[i])}
ob=new MutationObserver(look);ob.observe(D,{childList:true,subtree:true,attributes:true,attributeFilter:['content','name']});
D.addEventListener('DOMContentLoaded',function(){scan();none();ob.disconnect();
if(D.head)ob.observe(D.head,{childList:true,subtree:true,attributes:true,attributeFilter:['content','name']})});
var V=window.visualViewport,E=$fit,mine=false,end=Date.now()+20000;
function touched(){mine=true}
if(V&&w<L){['touchstart','pointerdown','wheel','keydown'].forEach(function(t){addEventListener(t,touched,{capture:true,once:true,passive:true})});
addEventListener('load',function(){end=Math.min(end,Date.now()+2000)});
(function look2(){if(mine||Date.now()>end)return;
var f=V.width*V.scale/L;
if(D.body&&innerWidth>L*.98&&V.scale>f*1.02&&(E||Math.abs(V.scale-1)<.005)){left+=8;
C='width='+(L+1)+',minimum-scale='+f.toFixed(5)+',maximum-scale='+f.toFixed(5);scan();setTimeout(function(){C=B;scan()},120)}
setTimeout(look2,200)})()}
})();"""
}
