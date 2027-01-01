package com.erdevirlabs.ferrow

import java.net.URI
import java.net.URL
import java.net.URLDecoder
import java.util.Locale

/**
 * Address and header rules without any Android class, so they run in unit tests (WebRulesTest): origins, what a
 * typed address means, when the address bar may show search words, and what may be sent along on a redirect.
 */
object WebRules {
    /** The parts of an http(s) address that decide about trust. [host] is lower case, IPv6 without brackets. */
    class Addr(val scheme: String, val host: String, val port: Int, val rest: String) {
        val origin: String get() = "$scheme://" + (if (':' in host) "[$host]" else host) + (if (port == defaultPort(scheme)) "" else ":$port")
        val path: String get() = rest.substringBefore('#').substringBefore('?')
        val query: String get() = rest.substringBefore('#').substringAfter('?', "")
    }

    private fun defaultPort(scheme: String) = if (scheme == "https") 443 else 80

    /** Splits an http(s) address the way browsers do (last `@` ends the user part, `\` counts as `/`); null for all others. */
    fun parse(url: String?): Addr? {
        val s = url?.trim() ?: return null
        val scheme = s.substringBefore("://", "").lowercase(Locale.ROOT)
        if (scheme != "http" && scheme != "https") return null
        val after = s.substring(scheme.length + 3)
        val end = after.indexOfFirst { it == '/' || it == '\\' || it == '?' || it == '#' }.let { if (it < 0) after.length else it }
        val authority = after.substring(0, end).substringAfterLast('@')
        val host: String
        val portText: String
        if (authority.startsWith("[")) {
            val close = authority.indexOf(']')
            if (close < 0) return null
            host = authority.substring(1, close)
            portText = authority.substring(close + 1).removePrefix(":")
        } else {
            host = authority.substringBefore(':')
            portText = authority.substringAfter(':', "")
        }
        if (host.isEmpty() || host.any { it <= ' ' }) return null
        val port = if (portText.isEmpty()) defaultPort(scheme) else portText.toIntOrNull()?.takeIf { it in 1..65535 } ?: return null
        return Addr(scheme, host.lowercase(Locale.ROOT).trimEnd('.'), port, after.substring(end))
    }

    /** `https://host[:port]`, or "" when [url] is not http(s). */
    fun origin(url: String?): String = parse(url)?.origin ?: ""

    fun sameOrigin(a: String?, b: String?): Boolean = origin(a).let { it.isNotEmpty() && it == origin(b) }

    fun isWeb(url: String?): Boolean = parse(url) != null

    fun isHttps(url: String?): Boolean = parse(url)?.scheme == "https"

    /** Same registrable domain ([domainOf] = Public Suffix List lookup, "" when there is none: then the hosts must be equal). */
    fun sameSite(hostA: String, hostB: String, domainOf: (String) -> String): Boolean {
        val a = hostA.lowercase(Locale.ROOT).trimEnd('.'); val b = hostB.lowercase(Locale.ROOT).trimEnd('.')
        if (a.isEmpty() || b.isEmpty()) return false
        if (a == b) return true
        val d = domainOf(a)
        return d.isNotEmpty() && d == domainOf(b)
    }

    // ------------------------------------------------------------ typed addresses

    /** What a typed text opens. [retryHttp] = the http address to try once when https cannot connect ("" = never). */
    class Typed(val url: String, val retryHttp: String = "")

    private val SCHEME = Regex("""^[a-zA-Z][a-zA-Z0-9+.-]*://.*""")
    private val HOST_PORT = Regex("""^([A-Za-z0-9_.-]+|\[[0-9A-Fa-f:.]+]):(\d{1,5})([/?#].*)?$""")
    private val LOCAL_NAMES = listOf("localhost", "local", "lan", "internal", "home.arpa")

    /**
     * Address for [input], or null when it is a search. This device, private addresses and `host:port` open over
     * http; every other bare name over https, with one http retry.
     */
    fun typed(input: String): Typed? {
        val t = input.trim()
        if (t.isEmpty()) return null
        if (t.startsWith("about:", true) || SCHEME.matches(t)) return if (t.startsWith("javascript:", true)) null else Typed(t)
        if (t.any { it.isWhitespace() }) return null
        val m = HOST_PORT.find(t)
        if (m != null) {
            val host = m.groupValues[1]; val port = m.groupValues[2].toInt()
            // "psalm:23" is a search, "nas:5000" and "router:80" are addresses.
            val address = host.contains('.') || host.startsWith("[") || isLocal(host) || port == 80 || port == 443 || port >= 1000
            if (address && port in 1..65535) return Typed((if (port == 443 || port == 8443) "https://" else "http://") + t)
            return null
        }
        val host = if (t.startsWith("[")) t.substringBefore(']').drop(1) else t.takeWhile { it != '/' && it != '?' && it != '#' }
        if (isLocal(host)) return Typed("http://$t")
        if (t.startsWith("[") || !host.contains('.') || host.contains('@') || host.startsWith(".") || host.endsWith("..")) return null
        return Typed("https://$t", "http://$t")
    }

    /** This device or an address of the local network: http is normal there. */
    fun isLocal(host: String): Boolean {
        val h = host.lowercase(Locale.ROOT).trimEnd('.').removePrefix("[").removeSuffix("]")
        if (LOCAL_NAMES.any { h.endsWith(".$it") } || h == "localhost") return true
        if (h.contains(':')) return h == "::1" || Regex("^f[cd][0-9a-f]{2}:.*").matches(h) || Regex("^fe[89ab][0-9a-f]:.*").matches(h)
        val p = h.split('.').map { if (it.length in 1..3) it.toIntOrNull() ?: -1 else -1 }
        if (p.size != 4 || p.any { it !in 0..255 }) return false
        return p[0] == 10 || p[0] == 127 || p[0] == 192 && p[1] == 168 || p[0] == 172 && p[1] in 16..31 || p[0] == 169 && p[1] == 254
    }

    /** The https twin of an http address; null when there is none (own port, not http). */
    fun httpsTwin(url: String): String? {
        val a = parse(url) ?: return null
        if (a.scheme != "http" || a.port != 80) return null
        return "https://" + (if (':' in a.host) "[${a.host}]" else a.host) + a.rest
    }

    // ------------------------------------------------------------ search words in the address bar

    /** Result pages: engine name to its exact hosts, path and query parameter. */
    private class Results(val hosts: Set<String>, val path: String, val param: String)

    private val GOOGLE_TLDS = listOf("com", "com.tr", "de", "fr", "nl", "it", "es", "pl", "be", "at", "ch", "se", "no", "dk", "fi", "pt", "gr", "ie",
        "az", "ca", "co.uk", "co.in", "co.jp", "co.kr", "com.au", "com.br", "com.mx", "com.ar", "com.sa", "com.eg", "com.pk", "ae", "ru", "com.ua")
    private val RESULTS = listOf(
        Results(GOOGLE_TLDS.flatMap { listOf("google.$it", "www.google.$it") }.toSet(), "/search", "q"),
        Results(setOf("duckduckgo.com", "www.duckduckgo.com"), "", "q"),
        Results(setOf("bing.com", "www.bing.com", "cn.bing.com"), "/search", "q"),
        Results(setOf("search.brave.com"), "/search", "q"),
        Results(setOf("startpage.com", "www.startpage.com"), "/do/search", "query"),
        Results(setOf("ecosia.org", "www.ecosia.org"), "/search", "q"),
        Results(setOf("yandex.com", "www.yandex.com", "yandex.com.tr", "yandex.ru", "ya.ru"), "/search", "text"),
    )

    /**
     * The search words when [url] is a results page of a known engine, or of the user's own [custom] `%s` template;
     * null otherwise. Only https and exact hosts count, and words that look like an address are never returned:
     * they would read as the name of another site next to the lock.
     */
    fun searchWords(url: String, custom: String = ""): String? {
        val a = parse(url) ?: return null
        if (a.scheme != "https" || a.port != 443) return null
        val path = a.path.trimEnd('/')
        val param = RESULTS.firstOrNull { a.host in it.hosts && it.path == path }?.param ?: customParam(a, path, custom) ?: return null
        val raw = a.query.split('&').firstOrNull { it.substringBefore('=') == param }?.substringAfter('=', "") ?: return null
        val words = try { URLDecoder.decode(raw, "UTF-8") } catch (e: Exception) { return null }
        val clean = stripFormat(words).filter { it >= ' ' }.trim()
        return clean.takeIf { it.isNotEmpty() && !looksLikeAddress(it) }
    }

    private fun customParam(a: Addr, path: String, custom: String): String? {
        val t = parse(custom.replace("%s", "QQ")) ?: return null
        if (t.scheme != "https" || t.host != a.host || t.port != a.port || t.path.trimEnd('/') != path) return null
        return t.query.split('&').firstOrNull { it.substringAfter('=', "") == "QQ" }?.substringBefore('=')
    }

    /** True for text a reader could take for a site name: `mybank.com`, `https://…`, also as the first of several words. */
    fun looksLikeAddress(text: String): Boolean {
        val first = text.trim().split(Regex("\\s+")).firstOrNull() ?: return false
        if (text.contains("://")) return true
        // Dots of other scripts that look like (or are treated as) a dot in a host name.
        val t = first.replace(Regex("[\u3002\uFF0E\uFF61\u2024\u00B7]"), ".")
        return Regex("""^[^\s.]+(\.[^\s.]+)*\.[^\s.\d][^\s.]*$""").matches(t.substringBefore('/').substringBefore(':'))
    }

    /** A usable custom search address: https (http only for a local host) with `%s` where the words go. */
    fun searchTemplate(input: String): String? {
        val t = input.trim()
        if (!t.contains("%s")) return null
        val a = parse(t.replace("%s", "QQ")) ?: return null
        if (a.host.contains("qq") && !t.substringAfter("://").substringAfter('/', "").contains("%s")) return null
        return t.takeIf { a.scheme == "https" || isLocal(a.host) }
    }

    // ------------------------------------------------------------ redirects

    /**
     * Referer for a request to [target] started by [page]: the full address within one origin, only the origin
     * across origins, nothing when https goes down to http.
     */
    fun referer(page: String?, target: String): String {
        val p = parse(page) ?: return ""
        val t = parse(target) ?: return ""
        if (p.scheme == "https" && t.scheme == "http") return ""
        return if (p.origin == t.origin) p.origin + p.rest.substringBefore('#').ifEmpty { "/" } else p.origin + "/"
    }

    /** Address of a redirect: http(s) only, else null. Never from https down to http when [httpsOnly]. */
    fun redirect(from: String, location: String?, httpsOnly: Boolean = false): String? {
        if (location.isNullOrBlank()) return null
        val to = try { URL(URL(from), location.trim()).toString() } catch (e: Exception) { return null }
        val a = parse(to) ?: return null
        return to.takeIf { !httpsOnly || a.scheme == "https" }
    }

    // ------------------------------------------------------------ names and links

    /** [s] without invisible formatting characters (right-to-left override and friends), which can disguise a name. */
    fun stripFormat(s: String): String {
        val sb = StringBuilder(s.length)
        var i = 0
        while (i < s.length) {
            val c = s.codePointAt(i)
            if (Character.getType(c) != Character.FORMAT.toInt()) sb.appendCodePoint(c)
            i += Character.charCount(c)
        }
        return sb.toString()
    }

    /** No folders, no `..`, no control, reserved or invisible formatting characters (they can hide the real ending), at most 120 characters. */
    fun fileName(raw: String): String {
        var n = raw.substringAfterLast('/').substringAfterLast('\\')
        n = stripFormat(n).filter { it >= ' ' && it != '\u007f' && it !in "<>:\"|?*" }
        n = n.replace("..", ".").trim().trim('.', ' ')
        if (n.isBlank()) n = "download"
        if (n.length > 120) {
            val ext = n.substringAfterLast('.', "").take(10)
            n = if (ext.isNotEmpty() && ext.length < n.length) n.take(119 - ext.length) + "." + ext else n.take(120)
        }
        return n
    }

    private val PAGES = setOf("html", "htm", "xhtml", "xht", "shtml", "mht", "mhtml", "php", "asp", "aspx", "jsp", "jspx", "do", "cgi", "pl", "cfm")

    /** Is an answer of this type suspicious for a download of this name? Endings of scripts tell nothing. Same rules as core `names_a_file`. */
    fun pageInsteadOfFile(contentType: String?, name: String): Boolean {
        val type = contentType?.substringBefore(';')?.trim()?.lowercase(Locale.ROOT)
        if (type != "text/html" && type != "application/xhtml+xml") return false
        val ext = name.substringAfterLast('.', "").lowercase(Locale.ROOT)
        return name.lastIndexOf('.') > 0 && ext.length in 1..8 && ext.all { it in 'a'..'z' || it in '0'..'9' } && ext !in PAGES
    }

    /** Do these first bytes of a body start a web page? */
    fun startsPage(head: ByteArray): Boolean {
        val s = String(head, Charsets.ISO_8859_1).removePrefix("\u00EF\u00BB\u00BF").trimStart().lowercase(Locale.ROOT)
        return listOf("<!doctype html", "<html", "<head", "<body", "<title", "<meta", "<script", "<!--").any { s.startsWith(it) }
    }

    /** Reads a page to its end (at most 2 MB): some servers forget the visit when the connection closes early. */
    fun drain(s: java.io.InputStream) {
        val b = ByteArray(16 * 1024)
        var left = 2 shl 20
        while (left > 0) { val n = s.read(b); if (n < 0) return; left -= n }
    }

    private val PACKAGES = setOf("apk", "apks", "xapk", "apkm", "aab")

    /** Files that install software when opened. */
    fun isAppPackage(name: String, mime: String = ""): Boolean =
        name.substringAfterLast('.', "").lowercase(Locale.ROOT).trim() in PACKAGES || mime.substringBefore(';').trim().equals("application/vnd.android.package-archive", true)

    /**
     * Where a user script comes from, without the parts that change between versions: host + `/scripts/<number>` on
     * script sites, else host + path. A script with the same name from another source is another script.
     */
    fun scriptSource(url: String): String {
        val a = parse(url) ?: return url
        val host = a.host.removePrefix("www.").removePrefix("update.")
        Regex("""/scripts/(\d+)""").find(a.path)?.let { return "$host/scripts/${it.groupValues[1]}" }
        return host + try { URI(null, null, a.path, null).path } catch (e: Exception) { a.path }
    }

    /** `browser_fallback_url` of an `intent:` link: opened only when it is http(s). */
    fun fallbackUrl(s: String?): String? = s?.trim()?.takeIf { isWeb(it) }
}
