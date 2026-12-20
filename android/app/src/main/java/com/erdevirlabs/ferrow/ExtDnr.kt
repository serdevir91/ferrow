package com.erdevirlabs.ferrow

import android.content.Context
import android.net.Uri
import org.json.JSONArray
import org.json.JSONObject
import java.io.File

/**
 * declarativeNetRequest static rules of Chrome extensions, checked in the tab's shouldInterceptRequest
 * before Ferrow's own blocker. Supported: `block`, `allow`, `allowAllRequests` (as allow) with urlFilter /
 * regexFilter, resourceTypes, request and initiator domains. Other actions (redirect, upgradeScheme,
 * modifyHeaders) and dynamic/session rules are not applied; such extensions show as "Partly".
 * Enabled rulesets: `<extension data>/rulesets.json` (default = manifest `enabled`).
 */
object ExtDnr {
    private const val MAX_RULES = 30_000

    private class Rule(val priority: Int, val allow: Boolean, val rx: Regex, val types: Set<String>?, val notTypes: Set<String>,
                       val req: List<String>?, val notReq: List<String>, val init: List<String>?, val notInit: List<String>, val party: String?)

    private val cache = HashMap<String, List<Rule>>()

    fun forget(id: String) { synchronized(cache) { cache.remove(id) } }

    private fun setsFile(ctx: Context, id: String) = File(Extensions.dataDir(ctx, id), "rulesets.json")

    fun enabledSets(ctx: Context, w: WebExt): List<String> {
        val f = setsFile(ctx, w.id)
        if (f.isFile) try { return WebExt.strings(JSONArray(f.readText())) } catch (e: Exception) {}
        return w.rulesets.filter { it.enabled }.map { it.id }
    }

    fun updateSets(ctx: Context, w: WebExt, o: JSONObject) {
        val on = enabledSets(ctx, w).toMutableSet()
        o.optJSONArray("disableRulesetIds")?.let { on.removeAll(WebExt.strings(it).toSet()) }
        o.optJSONArray("enableRulesetIds")?.let { on.addAll(WebExt.strings(it)) }
        if (!Profile.incognitoProcess) setsFile(ctx, w.id).apply { parentFile?.mkdirs() }.writeText(JSONArray(on.toList()).toString())
        forget(w.id)
    }

    private fun rules(ctx: Context, w: WebExt): List<Rule> = synchronized(cache) {
        cache.getOrPut(w.id) {
            val on = enabledSets(ctx, w)
            val out = ArrayList<Rule>()
            for (rs in w.rulesets) {
                if (rs.id !in on) continue
                val a = w.readRules(rs.path)
                for (i in 0 until a.length()) {
                    if (out.size >= MAX_RULES) break
                    parse(a.optJSONObject(i) ?: continue)?.let { out.add(it) }
                }
            }
            out.sortedByDescending { it.priority }
        }
    }

    private fun parse(r: JSONObject): Rule? {
        val type = r.optJSONObject("action")?.optString("type") ?: return null
        if (type != "block" && type != "allow" && type != "allowAllRequests") return null
        val c = r.optJSONObject("condition") ?: JSONObject()
        val rx = try {
            when {
                c.has("regexFilter") -> Regex(c.getString("regexFilter"), if (c.optBoolean("isUrlFilterCaseSensitive")) emptySet() else setOf(RegexOption.IGNORE_CASE))
                c.has("urlFilter") -> Regex(filterRx(c.getString("urlFilter")), if (c.optBoolean("isUrlFilterCaseSensitive")) emptySet() else setOf(RegexOption.IGNORE_CASE))
                else -> Regex("^")
            }
        } catch (e: Exception) { return null }
        fun list(k: String) = c.optJSONArray(k)?.let { WebExt.strings(it) }
        return Rule(r.optInt("priority", 1), type != "block", rx, list("resourceTypes")?.toSet(), list("excludedResourceTypes")?.toSet() ?: emptySet(),
            list("requestDomains"), list("excludedRequestDomains") ?: emptyList(), list("initiatorDomains") ?: list("domains"),
            list("excludedInitiatorDomains") ?: list("excludedDomains") ?: emptyList(), c.optString("domainType").takeIf { it.isNotEmpty() })
    }

    /** urlFilter (`||host^`, `|` anchors, `*`, `^`) to a regex. */
    private fun filterRx(f: String): String {
        var s = f
        val sb = StringBuilder()
        when {
            s.startsWith("||") -> { sb.append("^[a-z][a-z0-9+.-]*://([^/?#]*\\.)?"); s = s.substring(2) }
            s.startsWith("|") -> { sb.append("^"); s = s.substring(1) }
        }
        val end = s.endsWith("|")
        if (end) s = s.dropLast(1)
        for (ch in s) sb.append(when (ch) { '*' -> ".*"; '^' -> "(?:[^a-zA-Z0-9_.%-]|$)"; else -> Regex.escape(ch.toString()) })
        if (end) sb.append("$")
        return sb.toString()
    }

    private fun onDomain(host: String, list: List<String>) = list.any { d -> host == d || host.endsWith(".$d") }

    /** Resource type from the request (best guess: WebView does not report it). */
    fun type(url: String, accept: String, main: Boolean): String {
        if (main) return "main_frame"
        val path = (Uri.parse(url).path ?: "").lowercase()
        return when {
            accept.startsWith("text/html") -> "sub_frame"
            accept.startsWith("text/css") || path.endsWith(".css") -> "stylesheet"
            accept.startsWith("image/") || Regex("\\.(png|jpe?g|gif|webp|svg|ico|avif)$").containsMatchIn(path) -> "image"
            path.endsWith(".js") || path.endsWith(".mjs") -> "script"
            Regex("\\.(woff2?|ttf|otf)$").containsMatchIn(path) -> "font"
            Regex("\\.(mp4|webm|m3u8|mp3|ogg|m4a)$").containsMatchIn(path) -> "media"
            accept.contains("json") || accept == "*/*" -> "xmlhttprequest"
            else -> "other"
        }
    }

    /** True when an enabled extension's rules block this request. */
    fun blocks(ctx: Context, url: String, pageUrl: String?, accept: String, main: Boolean): Boolean {
        val exts = ExtRuntime.enabledWeb().filter { it.rulesets.isNotEmpty() }
        if (exts.isEmpty()) return false
        val t = type(url, accept, main)
        val host = Uri.parse(url).host ?: return false
        val init = if (main) null else pageUrl?.let { Uri.parse(it).host }
        val third = init != null && !host.endsWith(init.removePrefix("www.")) && !init.endsWith(host.removePrefix("www."))
        for (w in exts) {
            val hit = rules(ctx, w).firstOrNull { r ->
                (r.types?.contains(t) ?: (t != "main_frame")) && t !in r.notTypes &&
                    (r.req == null || onDomain(host, r.req)) && !onDomain(host, r.notReq) &&
                    (r.init == null || (init != null && onDomain(init, r.init))) && (init == null || !onDomain(init, r.notInit)) &&
                    (r.party == null || (r.party == "thirdParty") == third) && r.rx.containsMatchIn(url)
            }
            if (hit != null && !hit.allow) return true
        }
        return false
    }
}
