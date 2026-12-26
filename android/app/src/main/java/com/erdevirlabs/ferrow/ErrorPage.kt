package com.erdevirlabs.ferrow

import org.json.JSONArray
import org.json.JSONObject

/**
 * Ferrow's page in place of WebView's own "Webpage not available" (black text on any background). It is written into
 * the error document of the engine, so the address, the history and "back" stay as they are.
 */
object ErrorPage {
    class Texts(val title: String, val text: String, val tips: List<String>)

    private val NET = listOf("Check Wi-Fi and mobile data.", "A VPN or private DNS can be the cause: try without it.")
    private val LATER = listOf("The site may be down or busy: try again in a moment.") + NET
    private val NAME = listOf("Check the address for typing mistakes.") + NET

    /** [description] = the engine's text for the error, such as `net::ERR_NAME_NOT_RESOLVED`. */
    fun texts(description: String, host: String): Texts {
        val e = name(description)
        val h = host.ifEmpty { "This page" }
        return when {
            e == "INTERNET_DISCONNECTED" -> Texts("No internet connection", "This device is offline. The page opens by itself when the connection is back.", NET)
            e == "NETWORK_CHANGED" || e == "NETWORK_IO_SUSPENDED" -> Texts("The network changed", "The connection was cut while the page was loading.", listOf("Try again."))
            e.startsWith("NAME_") || e.startsWith("DNS_") || e == "ICANN_NAME_COLLISION" -> Texts("Cannot find $h", "There is no server with this name, or its address could not be looked up.", NAME)
            e.endsWith("TIMED_OUT") -> Texts("$h takes too long", "The server did not answer in time.", LATER)
            e == "TOO_MANY_REDIRECTS" -> Texts("The page forwards in a circle", "$h sends the browser from one address to the next without end.", listOf("Clearing the cookies of this site often helps."))
            e.startsWith("CERT_") || e.startsWith("SSL_") || e.startsWith("ECH_") -> Texts("No secure connection", "$h did not set up a safe encrypted connection, so Ferrow did not open it.", listOf("Check the date and time of this device.") + LATER)
            e.startsWith("BLOCKED_BY") -> Texts("This page was blocked", "$h, or a rule of this device, does not allow it to open here.", emptyList())
            e == "CACHE_MISS" -> Texts("This page needs its form again", "It was the answer to a form. Ferrow does not send a form twice by itself.", listOf("Go back and send the form again."))
            e == "EMPTY_RESPONSE" || e.startsWith("INVALID_") || e.startsWith("HTTP2") || e.startsWith("QUIC") || e.startsWith("CONTENT_") -> Texts("$h sent no usable answer", "The server answered, but not with a page.", LATER)
            e.startsWith("CONNECTION_") || e.startsWith("ADDRESS_") || e.startsWith("PROXY_") || e.startsWith("TUNNEL_") -> Texts("Cannot connect to $h", "The server refused or dropped the connection.", LATER)
            else -> Texts("This page did not load", "$h could not be opened.", LATER)
        }
    }

    /** `net::ERR_X` without the prefix; anything else = empty. */
    fun name(description: String) = Regex("^net::ERR_([A-Z0-9_]{1,60})$").find(description.trim())?.groupValues?.get(1) ?: ""

    /** Script that writes the page; every text goes in as text, never as HTML. Answers 1; a second run changes nothing and answers 0. */
    fun script(url: String, description: String, pal: Palette): String {
        val host = WebRules.parse(url)?.host ?: ""
        val t = texts(description, WebRules.stripFormat(host))
        val e = name(description)
        val data = JSONObject().put("u", if (WebRules.isWeb(url)) url else "").put("h", host).put("t", t.title).put("p", t.text)
            .put("l", JSONArray(t.tips)).put("c", if (e.isEmpty()) "" else "ERR_$e").put("off", e == "INTERNET_DISCONNECTED").put("css", css(pal))
        // U+2028 and "</" are safe here: this is a script value, not markup.
        return "($JS)($data)"
    }

    private fun hex(c: Int) = String.format("#%06x", c and 0xFFFFFF)

    private fun css(p: Palette) = ":root{color-scheme:${if (p.light) "light" else "dark"}}*{box-sizing:border-box}" +
        "body{margin:0;min-height:100vh;display:grid;place-items:center;padding:32px 24px;background:${hex(p.bg)};color:${hex(p.fg)};font:16px/1.5 sans-serif}" +
        "main{width:100%;max-width:480px;animation:r .42s cubic-bezier(.2,.8,.2,1) both}@keyframes r{from{opacity:0;transform:translateY(14px)}}" +
        "@media(prefers-reduced-motion:reduce){main{animation:none}}" +
        ".i{width:52px;height:52px;border-radius:10px;background:${hex(p.accent)}26;color:${hex(p.accentText)};display:grid;place-items:center;font:700 26px sans-serif;margin-bottom:20px}" +
        "h1{font-size:22px;line-height:1.3;margin:0 0 8px;overflow-wrap:anywhere}p,li,small{color:${hex(p.dim)}}p{margin:0 0 12px;overflow-wrap:anywhere}" +
        "ul{margin:0 0 22px;padding-left:18px}li{margin:4px 0}small{display:block;margin-top:18px;font-size:12px}" +
        "button{font:600 15px sans-serif;border:0;border-radius:10px;padding:13px 24px;background:${hex(p.accent)};color:${hex(p.onAccent)};transition:transform .16s}button:active{transform:scale(.96)}"

    private const val JS = "function(d){if(window.__ferrowError)return 0;window.__ferrowError=1;" +
        "var D=document,m=function(n,t,c){var e=D.createElement(n);if(t)e.textContent=t;if(c)e.className=c;return e};" +
        "var go=function(){if(d.u)location.replace(d.u)};" +
        "D.documentElement.removeAttribute('style');D.head.textContent='';D.body.textContent='';D.body.removeAttribute('style');" +
        "var v=m('meta');v.name='viewport';v.content='width=device-width,initial-scale=1';D.head.append(v,m('title',d.h||'Page not loaded'),m('style',d.css));" +
        "var a=m('main');a.append(m('div','!','i'),m('h1',d.t),m('p',d.p));" +
        "if(d.l.length){var u=m('ul');d.l.forEach(function(t){u.append(m('li',t))});a.append(u)}" +
        "if(d.u){var b=m('button','Try again');b.onclick=go;a.append(b)}" +
        "if(d.c)a.append(m('small',d.c));D.body.append(a);" +
        "if(d.off)addEventListener('online',go);return 1}"
}
