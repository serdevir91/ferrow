package com.erdevirlabs.ferrow

import android.net.Uri
import org.json.JSONArray
import org.json.JSONObject
import java.io.File
import java.util.Locale

/**
 * A Chrome extension unpacked into `<profile files>/extensions/<id>/pkg` (see [Extensions]): the manifest
 * read once, plus what Ferrow builds from it (content-script JavaScript, served files, support level).
 * Pages of the extension live on the fake origin `https://<id>.ferrow-ext/` ([origin]), served by
 * [ExtRuntime.intercept].
 */
class WebExt(val id: String, val dir: File) {
    val manifest: JSONObject = JSONObject(File(dir, "manifest.json").readText().trimStart('﻿'))
    val mv: Int = manifest.optInt("manifest_version", 2)
    /** Lower-cased message name to {message, placeholders}: UI language over the default locale. */
    val msgs: JSONObject = JSONObject()
    val origin = "https://$id.$HOST/"

    init {
        val def = manifest.optString("default_locale")
        val loc = Locale.getDefault()
        val order = listOf(def, "en", loc.language, loc.language + "_" + loc.country).filter { it.isNotEmpty() }.distinct()
        for (l in order) {
            val f = File(dir, "_locales/$l/messages.json").takeIf { it.isFile } ?: continue
            try {
                val o = JSONObject(f.readText().trimStart('﻿'))
                o.keys().forEach { k -> msgs.put(k.lowercase(), o.get(k)) }
            } catch (e: Exception) {}
        }
    }

    fun t(s: String): String = Regex("__MSG_(\\w+)__").replace(s) { m ->
        msgs.optJSONObject(m.groupValues[1].lowercase())?.optString("message") ?: m.value
    }

    val name: String get() = t(manifest.optString("name", id)).ifBlank { id }
    val version: String get() = manifest.optString("version")
    val description: String get() = t(manifest.optString("description"))

    class Cs(val matches: List<String>, val excludeMatches: List<String>, val includeGlobs: List<String>, val excludeGlobs: List<String>,
             val js: List<String>, val css: List<String>, val runAt: String, val allFrames: Boolean, val aboutBlank: Boolean,
             val mainWorld: Boolean = false) {
        private val inc by lazy { matches.mapNotNull { Extensions.matchPattern(it) } }
        private val exc by lazy { excludeMatches.mapNotNull { Extensions.matchPattern(it) } }
        private val gi by lazy { includeGlobs.map { Extensions.glob(it) } }
        private val ge by lazy { excludeGlobs.map { Extensions.glob(it) } }
        fun appliesTo(url: String): Boolean = inc.any { it.containsMatchIn(url) } && exc.none { it.containsMatchIn(url) } &&
            (gi.isEmpty() || gi.any { it.containsMatchIn(url) }) && ge.none { it.containsMatchIn(url) }
    }

    val contentScripts: List<Cs> by lazy {
        val a = manifest.optJSONArray("content_scripts") ?: JSONArray()
        (0 until a.length()).mapNotNull { a.optJSONObject(it) }.map { c ->
            Cs(strings(c.optJSONArray("matches")), strings(c.optJSONArray("exclude_matches")), strings(c.optJSONArray("include_globs")),
                strings(c.optJSONArray("exclude_globs")), strings(c.optJSONArray("js")), strings(c.optJSONArray("css")),
                when (c.optString("run_at")) { "document_start" -> "start"; "document_end" -> "end"; else -> "idle" },
                c.optBoolean("all_frames"), c.optBoolean("match_about_blank") || c.optBoolean("match_origin_as_fallback"),
                c.optString("world") == "MAIN")
        }
    }

    /**
     * Path of the background page inside the package: the extension's own MV2 page, or a generated page
     * beside the MV3 service worker script (so its relative URLs resolve like in the worker) or at the
     * root for MV2 scripts. Null = no background.
     */
    val background: String? by lazy {
        val b = manifest.optJSONObject("background") ?: return@lazy null
        val sw = b.optString("service_worker").removePrefix("/")
        when {
            b.optString("page").isNotEmpty() -> b.optString("page").removePrefix("/")
            sw.isNotEmpty() -> sw.substringBeforeLast('/', "").let { if (it.isEmpty()) BG_PAGE else "$it/$BG_PAGE" }
            b.optJSONArray("scripts") != null -> BG_PAGE
            else -> null
        }
    }

    /** MV3 service worker background (gets worker globals such as `WorkerGlobalScope` in its page). */
    val isWorker: Boolean get() = manifest.optJSONObject("background")?.optString("service_worker")?.isNotEmpty() == true

    /** HTML of the generated background page (or the extension's own MV2 background page). */
    fun backgroundHtml(): String {
        val b = manifest.optJSONObject("background") ?: JSONObject()
        val page = b.optString("page")
        if (page.isNotEmpty()) return withApi(file(page), "bg")
        val module = b.optString("type") == "module"
        val scripts = b.optString("service_worker").takeIf { it.isNotEmpty() }?.let { listOf(it) } ?: strings(b.optJSONArray("scripts"))
        val sb = StringBuilder("<!doctype html><html><head><meta charset=\"utf-8\"><script src=\"/$API_JS?ctx=bg\"></script>")
        for (s in scripts) sb.append("<script src=\"/").append(s.removePrefix("/")).append("\"").append(if (module) " type=\"module\"" else "").append("></script>")
        return sb.append("</head><body></body></html>").toString()
    }

    private fun actionObj(): JSONObject? = manifest.optJSONObject("action") ?: manifest.optJSONObject("browser_action") ?: manifest.optJSONObject("page_action")
    val popup: String? get() = actionObj()?.optString("default_popup")?.takeIf { it.isNotEmpty() }?.removePrefix("/")
    val options: String? get() = (manifest.optJSONObject("options_ui")?.optString("page") ?: manifest.optString("options_page")).takeIf { !it.isNullOrEmpty() }?.removePrefix("/")
    val hasAction: Boolean get() = actionObj() != null

    /** Best icon file (path inside the package) near [size] px. */
    fun icon(size: Int = 48): String? {
        val sets = listOfNotNull(manifest.optJSONObject("icons"), actionObj()?.optJSONObject("default_icon"))
        for (o in sets) {
            val sizes = o.keys().asSequence().mapNotNull { it.toIntOrNull() }.sorted().toList()
            val pick = sizes.firstOrNull { it >= size } ?: sizes.lastOrNull() ?: continue
            return o.optString(pick.toString()).removePrefix("/")
        }
        return actionObj()?.optString("default_icon")?.takeIf { it.isNotEmpty() }?.removePrefix("/")
    }

    /** API permissions (manifest `permissions` without host patterns). */
    val permissions: List<String> by lazy { (strings(manifest.optJSONArray("permissions")) + strings(manifest.optJSONArray("optional_permissions"))).filter { !isHost(it) }.distinct() }

    /** Host permissions (MV3 `host_permissions`, MV2 host patterns in `permissions`). */
    val hosts: List<String> by lazy {
        (strings(manifest.optJSONArray("host_permissions")) + strings(manifest.optJSONArray("optional_host_permissions")) +
            strings(manifest.optJSONArray("permissions")).filter { isHost(it) }).distinct()
    }
    private val hostRx by lazy { hosts.mapNotNull { Extensions.matchPattern(it) } }
    fun hostAllowed(url: String) = hostRx.any { it.containsMatchIn(url) }

    /** Sites the content scripts run on. */
    val sites: List<String> get() = contentScripts.flatMap { it.matches }.distinct()

    // ------------------------------------------------------------ web_accessible_resources

    private class War(val globs: List<Regex>, val matches: List<Regex>?)
    private val war: List<War> by lazy {
        val a = manifest.optJSONArray("web_accessible_resources") ?: return@lazy emptyList()
        if (mv < 3) return@lazy listOf(War((0 until a.length()).map { pathGlob(a.optString(it)) }, null))
        (0 until a.length()).mapNotNull { a.optJSONObject(it) }.map { o ->
            War(strings(o.optJSONArray("resources")).map { pathGlob(it) }, strings(o.optJSONArray("matches")).mapNotNull { Extensions.matchPattern(it) })
        }
    }
    /** May page [pageUrl] load [path] (web_accessible_resources)? */
    fun accessible(path: String, pageUrl: String?): Boolean = war.any { w ->
        w.globs.any { it.matches(path) } && (w.matches == null || pageUrl == null || w.matches.any { it.containsMatchIn(pageUrl) })
    }

    private fun pathGlob(g: String): Regex = Regex("^" + g.removePrefix("/").split("*").joinToString(".*") { Regex.escape(it) } + "$")

    // ------------------------------------------------------------ content scripts

    /** File [p] of the package, or null when it is missing or points outside the package (`..`, links). */
    fun inside(p: String): File? = try {
        File(dir, p.removePrefix("/")).takeIf { it.isFile && it.canonicalPath.startsWith(dir.canonicalPath + File.separator) }
    } catch (e: java.io.IOException) { null }

    private fun file(p: String): String = inside(p)?.readText() ?: ""

    /** CSS with chrome-extension:// URLs pointed at the fake origin. */
    fun fixCss(css: String): String = css.replace("chrome-extension://__MSG_@@extension_id__/", origin)
        .replace("__MSG_@@extension_id__", id).replace("chrome-extension://$id/", origin)

    /**
     * Content-script parts as a JS array literal, built once: [{r: run_at, a: all_frames, b: match_about_blank, w: world MAIN,
     * m: matches (JS regex sources), x: excludes, c: css, f: function(chrome, browser)}]. [frames] = the
     * variant for same-origin frames: f = function(window, chrome, browser) with the frame window as scope.
     */
    fun partsJs(frames: Boolean): String {
        val c = if (frames) framesCache else topCache
        if (c != null) return c
        val sb = StringBuilder("[")
        for (cs in contentScripts) {
            val js = cs.js.joinToString("\n;\n") { file(it) }
            val css = cs.css.joinToString("\n") { fixCss(file(it)) }
            sb.append("{r:").append(JSONObject.quote(cs.runAt)).append(",a:").append(cs.allFrames).append(",b:").append(cs.aboutBlank).append(",w:").append(cs.mainWorld)
                .append(",m:").append(JSONArray(cs.matches.mapNotNull { jsPattern(it) })).append(",x:").append(JSONArray(cs.excludeMatches.mapNotNull { jsPattern(it) }))
                .append(",c:").append(if (css.isBlank()) "null" else JSONObject.quote(css))
            if (js.isBlank()) sb.append(",f:null")
            else if (frames) sb.append(",f:function(window,chrome,browser,N){with(window){with(N){return (function(){\n").append(js).append("\n}).call(window)}}}")
            else sb.append(",f:function(chrome,browser,fetch,XMLHttpRequest){return (function(){\n").append(js).append("\n}).call(window)}")
            sb.append("},\n")
        }
        val out = sb.append("]").toString()
        if (frames) framesCache = out else topCache = out
        return out
    }
    @Volatile private var topCache: String? = null
    @Volatile private var framesCache: String? = null

    /** Parts that apply to the top page [url] (true/false per content_scripts entry). */
    fun topFlags(url: String): List<Boolean> = contentScripts.map { it.appliesTo(url) }

    /** Content scripts may run somewhere in a page at [url] (top page or, with all_frames, a frame). */
    fun runsOn(url: String): Boolean = contentScripts.any { it.allFrames || it.appliesTo(url) }

    // ------------------------------------------------------------ declarativeNetRequest

    class Ruleset(val id: String, val path: String, val enabled: Boolean)
    val rulesets: List<Ruleset> by lazy {
        val a = manifest.optJSONObject("declarative_net_request")?.optJSONArray("rule_resources") ?: return@lazy emptyList()
        (0 until a.length()).mapNotNull { a.optJSONObject(it) }.map { Ruleset(it.optString("id"), it.optString("path"), it.optBoolean("enabled")) }
    }

    fun readRules(path: String): JSONArray = try { JSONArray(file(path)) } catch (e: Exception) { JSONArray() }

    // ------------------------------------------------------------ support

    enum class Level(val label: String) { YES("Supported"), PART("Partly"), NO("Not supported") }
    class Feature(val name: String, val level: Level, val note: String = "")

    /** What works in Ferrow, for the install sheet and the details screen. */
    fun features(): List<Feature> {
        val out = ArrayList<Feature>()
        if (contentScripts.isNotEmpty()) out.add(Feature("Changes pages (content scripts)", if (contentScripts.any { it.allFrames }) Level.PART else Level.YES,
            if (contentScripts.any { it.allFrames }) "Frames from other sites are not reached; no true document start" else "No true document start: may flash while a page loads"))
        if (popup != null) out.add(Feature("Toolbar popup", Level.YES, "Menu > Extensions"))
        if (options != null) out.add(Feature("Options page", Level.YES))
        if (background != null) out.add(Feature(if (mv >= 3) "Background service worker" else "Background page", Level.YES,
            if (mv >= 3) "Runs as a hidden page" else ""))
        if (rulesets.isNotEmpty()) out.add(Feature("Request rules (declarativeNetRequest)", Level.PART, "Block, allow and upgrade rules only"))
        for (p in permissions) {
            val (lvl, note) = PERMS[p.substringBefore('.')] ?: (Level.NO to "")
            if (lvl == null) continue
            out.add(Feature(p, lvl, note))
        }
        return out
    }

    /** Overall level: Not supported when nothing would run, Partly when a requested feature is missing. */
    fun level(): Level {
        val f = features()
        if (contentScripts.isEmpty() && popup == null && options == null && rulesets.isEmpty()) return Level.NO
        return if (f.any { it.level != Level.YES }) Level.PART else Level.YES
    }

    companion object {
        const val HOST = "ferrow-ext"
        const val API_JS = "__ferrow/api.js"
        const val BG_PAGE = "_ferrow_background.html"

        /** Permission -> level (null = not worth listing) and a short note. */
        private val PERMS: Map<String, Pair<Level?, String>> = mapOf(
            "storage" to (null to ""), "unlimitedStorage" to (null to ""), "activeTab" to (null to ""), "tabs" to (Level.YES to "Basic tab info, messages, open and update"),
            "alarms" to (Level.YES to "While Ferrow runs"), "scripting" to (Level.PART to "Top frame of a tab"), "background" to (null to ""),
            "clipboardWrite" to (null to ""), "clipboardRead" to (Level.PART to "Through the page"), "notifications" to (Level.PART to "Shown as a Ferrow notice"),
            "declarativeNetRequest" to (Level.PART to "Block, allow and upgrade rules"), "declarativeNetRequestWithHostAccess" to (Level.PART to "Block, allow and upgrade rules"),
            "declarativeNetRequestFeedback" to (Level.NO to ""), "contextMenus" to (Level.NO to "No long-press menu entries"), "menus" to (Level.NO to "No long-press menu entries"),
            "fontSettings" to (Level.PART to "Empty font list"), "idle" to (Level.PART to "Always active"), "commands" to (Level.NO to "No keyboard shortcuts"),
            "offscreen" to (Level.NO to ""), "sidePanel" to (Level.NO to ""), "identity" to (Level.NO to "No Google sign-in for extensions"),
            "webRequest" to (Level.NO to ""), "webRequestBlocking" to (Level.NO to ""), "webNavigation" to (Level.NO to ""),
            "cookies" to (Level.NO to ""), "downloads" to (Level.NO to ""), "history" to (Level.NO to ""), "bookmarks" to (Level.NO to ""),
            "management" to (Level.NO to ""), "nativeMessaging" to (Level.NO to ""), "proxy" to (Level.NO to ""), "privacy" to (Level.NO to ""),
            "tabGroups" to (Level.NO to ""), "tabCapture" to (Level.NO to ""), "desktopCapture" to (Level.NO to ""), "debugger" to (Level.NO to ""),
            "tts" to (Level.NO to ""), "ttsEngine" to (Level.NO to ""), "topSites" to (Level.NO to ""), "sessions" to (Level.NO to ""),
            "search" to (Level.NO to ""), "pageCapture" to (Level.NO to ""), "userScripts" to (Level.NO to ""), "system" to (Level.NO to ""),
            "geolocation" to (null to ""), "favicon" to (Level.NO to ""), "power" to (Level.NO to ""), "gcm" to (Level.NO to ""),
            "contentSettings" to (Level.NO to ""), "browsingData" to (Level.NO to ""), "readingList" to (Level.NO to ""),
            "webAuthenticationProxy" to (Level.NO to ""), "printing" to (Level.NO to ""), "dns" to (Level.NO to ""),
        )

        private fun isHost(p: String) = p == "<all_urls>" || p.contains("://")

        fun strings(a: JSONArray?): List<String> = if (a == null) emptyList() else (0 until a.length()).mapNotNull { a.optString(it).takeIf { s -> s.isNotEmpty() } }

        /** Chrome match pattern to a JavaScript regex source (null when invalid). */
        fun jsPattern(p: String): String? {
            fun esc(s: String) = s.replace(Regex("[.*+?^\${}()|\\[\\]\\\\/]")) { "\\" + it.value }
            if (p == "<all_urls>" || p == "*") return "^(https?|file|ftp):"
            val m = Regex("^(\\*|https?|file|ftp|wss?)://([^/]*)(/.*)?$").find(p.trim()) ?: return null
            val scheme = if (m.groupValues[1] == "*") "https?" else m.groupValues[1]
            val h = m.groupValues[2]
            val host = when {
                h == "*" -> "[^/]*"
                h.startsWith("*.") -> "([^/]*\\.)?" + esc(h.substring(2))
                else -> esc(h)
            }
            val path = m.groupValues[3].ifEmpty { "/*" }.split("*").joinToString(".*") { esc(it) }
            return "^$scheme://$host(:\\d+)?$path$"
        }

        /** Extension id when [url] is on the fake origin. */
        fun idOf(url: Uri): String? = url.host?.takeIf { it.endsWith(".$HOST") }?.removeSuffix(".$HOST")

        /** [html] with the chrome.* runtime script as the first script of the page. */
        fun withApi(html: String, ctx: String): String {
            val tag = "<script src=\"/$API_JS?ctx=$ctx\"></script>"
            val head = Regex("<head[^>]*>", RegexOption.IGNORE_CASE).find(html)
            if (head != null) return html.substring(0, head.range.last + 1) + tag + html.substring(head.range.last + 1)
            val htm = Regex("<html[^>]*>", RegexOption.IGNORE_CASE).find(html)
            if (htm != null) return html.substring(0, htm.range.last + 1) + "<head>" + tag + "</head>" + html.substring(htm.range.last + 1)
            val dt = Regex("<!doctype[^>]*>", RegexOption.IGNORE_CASE).find(html)
            return if (dt != null) html.substring(0, dt.range.last + 1) + tag + html.substring(dt.range.last + 1) else tag + html
        }

        val MIME = mapOf("html" to "text/html", "htm" to "text/html", "js" to "text/javascript", "mjs" to "text/javascript",
            "css" to "text/css", "json" to "application/json", "png" to "image/png", "jpg" to "image/jpeg", "jpeg" to "image/jpeg",
            "gif" to "image/gif", "svg" to "image/svg+xml", "webp" to "image/webp", "ico" to "image/x-icon", "bmp" to "image/bmp",
            "woff" to "font/woff", "woff2" to "font/woff2", "ttf" to "font/ttf", "otf" to "font/otf", "wasm" to "application/wasm",
            "txt" to "text/plain", "map" to "application/json", "xml" to "application/xml", "mp3" to "audio/mpeg", "ogg" to "audio/ogg",
            "wav" to "audio/wav", "mp4" to "video/mp4", "webm" to "video/webm")

        fun mime(path: String) = MIME[path.substringAfterLast('.', "").lowercase()] ?: "application/octet-stream"
    }
}
