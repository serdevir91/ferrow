package com.erdevirlabs.ferrow

import android.content.Context
import org.json.JSONArray
import org.json.JSONObject
import java.io.ByteArrayInputStream
import java.io.File
import java.net.HttpURLConnection
import java.net.URL
import java.util.zip.ZipInputStream

/**
 * Extensions on Android. System WebView cannot run Chrome extensions, so Ferrow runs the part that
 * works inside a page:
 *  - user scripts (Greasemonkey / Tampermonkey `.user.js`, with the common GM_* functions), and
 *  - content scripts and styles of Chrome extensions (.crx / .zip / Chrome Web Store link).
 * Background pages, popups and most chrome.* APIs do not exist here; storage is per site.
 * Scripts run in the page (like `@grant none`), on the top frame, at document start or end.
 *
 * Files: <profile files>/extensions/<id>/meta.json + part<N>.js / part<N>.css.
 */
object Extensions {
    class Part(val matches: List<String>, val excludeMatches: List<String>, val includes: List<String>,
               val excludes: List<String>, val runAt: String, val js: String, val css: String) {
        private val rx: Triple<List<Regex>, List<Regex>, Boolean> by lazy {
            Triple(matches.mapNotNull { Extensions.matchPattern(it) } + includes.map { Extensions.glob(it) },
                excludeMatches.mapNotNull { Extensions.matchPattern(it) } + excludes.map { Extensions.glob(it) },
                matches.isEmpty() && includes.isEmpty())
        }
        fun appliesTo(url: String): Boolean {
            val (inc, exc, all) = rx
            return (all || inc.any { it.containsMatchIn(url) }) && exc.none { it.containsMatchIn(url) }
        }
        val sites: List<String> get() = (matches + includes).ifEmpty { listOf("All sites") }
    }

    class Ext(
        val id: String, val name: String, val version: String, val description: String, val author: String,
        val type: String, // "userscript" | "webext"
        val source: String, val homepage: String, val installed: Long,
        var enabled: Boolean, var incognito: Boolean, val parts: List<Part>, val warning: String,
    ) {
        val sites: List<String> get() = parts.flatMap { it.sites }.distinct()
        val kind: String get() = if (type == "userscript") "User script" else "Chrome extension (content scripts)"
    }

    @Volatile var list: List<Ext> = emptyList()
        private set

    private fun root(ctx: Context) = File(Profile.files(ctx), "extensions").apply { mkdirs() }

    /** Reads all installed extensions (meta + code; scripts are small). */
    fun load(ctx: Context) {
        val out = ArrayList<Ext>()
        root(ctx).listFiles()?.filter { it.isDirectory }?.forEach { d ->
            try { out.add(read(d)) } catch (e: Exception) { android.util.Log.w(MainActivity.TAG, "extension ${d.name}: ${e.message}") }
        }
        list = out.sortedBy { it.installed }
    }

    private fun read(d: File): Ext {
        val m = JSONObject(File(d, "meta.json").readText())
        val parts = ArrayList<Part>()
        val pa = m.getJSONArray("parts")
        for (i in 0 until pa.length()) {
            val p = pa.getJSONObject(i)
            parts.add(Part(strings(p.optJSONArray("matches")), strings(p.optJSONArray("excludeMatches")),
                strings(p.optJSONArray("includes")), strings(p.optJSONArray("excludes")), p.optString("runAt", "end"),
                File(d, "part$i.js").takeIf { it.isFile }?.readText() ?: "", File(d, "part$i.css").takeIf { it.isFile }?.readText() ?: ""))
        }
        return Ext(m.getString("id"), m.getString("name"), m.optString("version"), m.optString("description"), m.optString("author"),
            m.getString("type"), m.optString("source"), m.optString("homepage"), m.optLong("installed"),
            m.optBoolean("enabled", true), m.optBoolean("incognito", false), parts, m.optString("warning"))
    }

    fun save(ctx: Context, e: Ext) {
        val d = File(root(ctx), e.id).apply { mkdirs() }
        d.listFiles()?.forEach { it.delete() }
        val parts = JSONArray()
        e.parts.forEachIndexed { i, p ->
            parts.put(JSONObject().put("matches", JSONArray(p.matches)).put("excludeMatches", JSONArray(p.excludeMatches))
                .put("includes", JSONArray(p.includes)).put("excludes", JSONArray(p.excludes)).put("runAt", p.runAt))
            if (p.js.isNotEmpty()) File(d, "part$i.js").writeText(p.js)
            if (p.css.isNotEmpty()) File(d, "part$i.css").writeText(p.css)
        }
        File(d, "meta.json").writeText(JSONObject().put("id", e.id).put("name", e.name).put("version", e.version)
            .put("description", e.description).put("author", e.author).put("type", e.type).put("source", e.source)
            .put("homepage", e.homepage).put("installed", e.installed).put("enabled", e.enabled).put("incognito", e.incognito)
            .put("warning", e.warning).put("parts", parts).toString())
        load(ctx)
    }

    fun setFlags(ctx: Context, e: Ext) {
        val f = File(File(root(ctx), e.id), "meta.json")
        val m = JSONObject(f.readText()).put("enabled", e.enabled).put("incognito", e.incognito)
        f.writeText(m.toString())
    }

    fun remove(ctx: Context, e: Ext) {
        File(root(ctx), e.id).deleteRecursively()
        load(ctx)
    }

    /** Extensions that run on [url]. */
    fun active(url: String, incognito: Boolean): List<Ext> =
        if (!url.startsWith("http")) emptyList()
        else list.filter { it.enabled && (!incognito || it.incognito) && it.parts.any { p -> p.appliesTo(url) } }

    /** JavaScript running every matching extension on [url]; null when none applies. Safe to inject twice. */
    fun scriptFor(url: String, incognito: Boolean): String? {
        val exts = active(url, incognito)
        if (exts.isEmpty()) return null
        val sb = StringBuilder("(function(){if(window.__ferrowExt)return;window.__ferrowExt=1;\n")
        sb.append("function __when(at,f){if(at==='start'||document.readyState!=='loading')f();else document.addEventListener('DOMContentLoaded',f);}\n")
        for (e in exts) for (p in e.parts) {
            if (!p.appliesTo(url)) continue
            if (p.css.isNotEmpty()) sb.append("__when('start',function(){var s=document.createElement('style');s.textContent=")
                .append(JSONObject.quote(p.css)).append(";(document.head||document.documentElement).appendChild(s);});\n")
            if (p.js.isNotEmpty()) sb.append("__when(").append(JSONObject.quote(p.runAt)).append(",function(){try{(function(){\n")
                .append(api(e)).append("\n").append(p.js).append("\n}).call(window);}catch(e){console.error('[Ferrow] ")
                .append(e.name.replace("'", "").replace("\\", "")).append("',e);}});\n")
        }
        return sb.append("})();").toString()
    }

    /** GM_* functions for user scripts, a small chrome.* shim for extensions. Values live in the site's localStorage. */
    private fun api(e: Ext): String {
        val info = JSONObject().put("script", JSONObject().put("name", e.name).put("version", e.version).put("description", e.description))
            .put("scriptHandler", "Ferrow").put("version", BuildConfig.VERSION_NAME)
        val k = JSONObject.quote("__ferrow_ext_${e.id}_")
        return """var __k=$k,unsafeWindow=window,GM_info=$info;
function __ls(){try{return window.localStorage}catch(x){return null}}
function GM_addStyle(c){var s=document.createElement('style');s.textContent=c;(document.head||document.documentElement).appendChild(s);return s}
function GM_getValue(k,d){var l=__ls(),v=l&&l.getItem(__k+k);if(v==null)return d;try{return JSON.parse(v)}catch(x){return d}}
function GM_setValue(k,v){var l=__ls();l&&l.setItem(__k+k,JSON.stringify(v))}
function GM_deleteValue(k){var l=__ls();l&&l.removeItem(__k+k)}
function GM_listValues(){var l=__ls();return l?Object.keys(l).filter(function(x){return x.indexOf(__k)===0}).map(function(x){return x.slice(__k.length)}):[]}
function GM_openInTab(u){window.open(u,'_blank')}
function GM_setClipboard(t){try{navigator.clipboard.writeText(t)}catch(x){}}
function GM_notification(t){console.log('[Ferrow notification]',typeof t==='object'?t.text:t)}
function GM_log(){console.log.apply(console,arguments)}
function GM_registerMenuCommand(){return 0}
function GM_unregisterMenuCommand(){}
function GM_getResourceText(){return ''}
function GM_xmlhttpRequest(o){var c=new AbortController();fetch(o.url,{method:o.method||'GET',headers:o.headers,body:o.data,signal:c.signal,credentials:o.anonymous?'omit':'include'}).then(function(r){return r.text().then(function(t){var h='';r.headers.forEach(function(v,n){h+=n+': '+v+'\r\n'});var resp={status:r.status,statusText:r.statusText,responseText:t,response:o.responseType==='json'?JSON.parse(t):t,finalUrl:r.url,responseHeaders:h,readyState:4};o.onload&&o.onload(resp);o.onloadend&&o.onloadend(resp)})}).catch(function(x){o.onerror&&o.onerror(x)});return {abort:function(){c.abort()}}}
var GM={info:GM_info,addStyle:GM_addStyle,getValue:function(k,d){return Promise.resolve(GM_getValue(k,d))},setValue:function(k,v){return Promise.resolve(GM_setValue(k,v))},deleteValue:function(k){return Promise.resolve(GM_deleteValue(k))},listValues:function(){return Promise.resolve(GM_listValues())},openInTab:GM_openInTab,setClipboard:GM_setClipboard,notification:GM_notification,xmlHttpRequest:GM_xmlhttpRequest,registerMenuCommand:GM_registerMenuCommand};
function __store(){return {get:function(q,cb){var o={},ks=q==null?GM_listValues():typeof q==='string'?[q]:Array.isArray(q)?q:Object.keys(q);ks.forEach(function(x){var v=GM_getValue(x,(q&&typeof q==='object'&&!Array.isArray(q))?q[x]:undefined);if(v!==undefined)o[x]=v});cb&&cb(o);return Promise.resolve(o)},set:function(o,cb){Object.keys(o).forEach(function(x){GM_setValue(x,o[x])});cb&&cb();return Promise.resolve()},remove:function(q,cb){[].concat(q).forEach(GM_deleteValue);cb&&cb();return Promise.resolve()},clear:function(cb){GM_listValues().forEach(GM_deleteValue);cb&&cb();return Promise.resolve()}}}
var __ev={addListener:function(){},removeListener:function(){},hasListener:function(){return false}};
var chrome={runtime:{id:${JSONObject.quote(e.id)},getURL:function(){return ''},getManifest:function(){return {name:GM_info.script.name,version:GM_info.script.version}},sendMessage:function(){var cb=arguments[arguments.length-1];if(typeof cb==='function')cb();return Promise.resolve()},connect:function(){return {postMessage:function(){},onMessage:__ev,onDisconnect:__ev,disconnect:function(){}}},onMessage:__ev,onConnect:__ev,lastError:undefined},storage:{local:__store(),sync:__store(),onChanged:__ev},i18n:{getMessage:function(){return ''},getUILanguage:function(){return navigator.language}}},browser=chrome;"""
    }

    // ------------------------------------------------------------ install

    /** Downloads [url] (user script, .crx, .zip or a Chrome Web Store page) and parses it. Blocking; call off the UI thread. */
    fun fetch(url: String): Ext {
        val store = webStoreId(url)
        val target = if (store != null)
            "https://clients2.google.com/service/update2/crx?response=redirect&prodversion=131.0&acceptformat=crx2,crx3&x=id%3D$store%26uc"
        else url
        val bytes = download(target)
        return parse(bytes, url)
    }

    /** Parses a downloaded or picked file. Throws with a user-readable message. */
    fun parse(bytes: ByteArray, source: String): Ext {
        val head = String(bytes, 0, minOf(bytes.size, 4096), Charsets.UTF_8)
        return when {
            bytes.size > 4 && (bytes[0] == 'C'.code.toByte() && bytes[1] == 'r'.code.toByte() && bytes[2] == '2'.code.toByte() && bytes[3] == '4'.code.toByte()) -> webExt(crxZip(bytes), source)
            bytes.size > 2 && bytes[0] == 'P'.code.toByte() && bytes[1] == 'K'.code.toByte() -> webExt(bytes, source)
            head.contains("==UserScript==") -> userScript(String(bytes, Charsets.UTF_8), source)
            else -> throw IllegalArgumentException("Not a user script or a Chrome extension.")
        }
    }

    private fun webStoreId(url: String): String? =
        if (url.contains("chromewebstore.google.com") || url.contains("chrome.google.com/webstore"))
            Regex("/([a-p]{32})(?:[/?#]|$)").find(url)?.groupValues?.get(1) else null

    private fun download(url: String): ByteArray {
        var u = URL(url)
        repeat(6) {
            val c = u.openConnection() as HttpURLConnection
            c.instanceFollowRedirects = false
            c.connectTimeout = 15000
            c.readTimeout = 30000
            c.setRequestProperty("User-Agent", "Mozilla/5.0 (Linux; Android) Ferrow/${BuildConfig.VERSION_NAME}")
            try {
                val code = c.responseCode
                if (code in 300..399) { u = URL(u, c.getHeaderField("Location")); return@repeat }
                if (code != 200) throw IllegalArgumentException("Download failed (HTTP $code).")
                val len = c.contentLengthLong
                if (len > MAX_BYTES) throw IllegalArgumentException("The file is too big.")
                return c.inputStream.use { it.readBytes() }.also { if (it.size > MAX_BYTES) throw IllegalArgumentException("The file is too big.") }
            } finally { c.disconnect() }
        }
        throw IllegalArgumentException("Too many redirects.")
    }

    private const val MAX_BYTES = 30L shl 20

    /** A .crx is a header followed by a zip. */
    private fun crxZip(b: ByteArray): ByteArray {
        fun le(i: Int) = (b[i].toInt() and 0xFF) or ((b[i + 1].toInt() and 0xFF) shl 8) or ((b[i + 2].toInt() and 0xFF) shl 16) or ((b[i + 3].toInt() and 0xFF) shl 24)
        val start = when (le(4)) {
            3 -> 12 + le(8)
            2 -> 16 + le(8) + le(12)
            else -> throw IllegalArgumentException("Unknown .crx version.")
        }
        return b.copyOfRange(start, b.size)
    }

    private fun userScript(code: String, source: String): Ext {
        val meta = HashMap<String, MutableList<String>>()
        val block = Regex("==UserScript==([\\s\\S]*?)==/UserScript==").find(code)?.groupValues?.get(1) ?: ""
        for (line in block.lines()) {
            val m = Regex("^\\s*//\\s*@([\\w:-]+)\\s*(.*)$").find(line) ?: continue
            meta.getOrPut(m.groupValues[1]) { ArrayList() }.add(m.groupValues[2].trim())
        }
        fun one(k: String) = meta[k]?.firstOrNull() ?: ""
        val name = one("name").ifBlank { source.substringAfterLast('/').substringBefore(".user.js").ifBlank { "User script" } }
        // @require files are fetched once at install and put in front of the script.
        val requires = meta["require"].orEmpty().filter { it.startsWith("http") }.joinToString("\n") { String(download(it), Charsets.UTF_8) }
        val runAt = when (one("run-at")) { "document-start" -> "start"; "document-idle" -> "idle"; else -> "end" }
        val part = Part(meta["match"].orEmpty(), meta["exclude-match"].orEmpty(), meta["include"].orEmpty(), meta["exclude"].orEmpty(),
            runAt, if (requires.isEmpty()) code else requires + "\n" + code, "")
        val ns = one("namespace")
        val grants = meta["grant"].orEmpty().filter { it != "none" && it !in SUPPORTED_GRANTS }
        return Ext(idOf("us:$ns:$name"), name, one("version"), one("description"), one("author"), "userscript", source,
            one("homepageURL").ifBlank { one("homepage") }, System.currentTimeMillis(), true, false, listOf(part),
            if (grants.isEmpty()) "" else "Not available here: " + grants.joinToString(", "))
    }

    private val SUPPORTED_GRANTS = setOf("GM_addStyle", "GM_getValue", "GM_setValue", "GM_deleteValue", "GM_listValues", "GM_openInTab",
        "GM_setClipboard", "GM_notification", "GM_log", "GM_xmlhttpRequest", "GM.xmlHttpRequest", "GM_registerMenuCommand", "unsafeWindow",
        "GM.getValue", "GM.setValue", "GM.deleteValue", "GM.listValues", "GM.addStyle", "GM.openInTab", "GM.setClipboard", "GM.notification",
        "GM_info", "GM.info", "window.close", "window.focus", "GM_unregisterMenuCommand", "GM.registerMenuCommand")

    private fun webExt(zip: ByteArray, source: String): Ext {
        val files = HashMap<String, ByteArray>()
        var total = 0L
        ZipInputStream(ByteArrayInputStream(zip)).use { z ->
            while (true) {
                val e = z.nextEntry ?: break
                if (e.isDirectory) continue
                val b = z.readBytes()
                total += b.size
                if (total > MAX_BYTES * 3) throw IllegalArgumentException("The extension is too big.")
                files[e.name.removePrefix("/")] = b
            }
        }
        val manifest = JSONObject(String(files["manifest.json"] ?: throw IllegalArgumentException("No manifest.json in the extension."), Charsets.UTF_8))
        val msgs = HashMap<String, String>()
        val loc = manifest.optString("default_locale")
        for (l in listOf(loc, "en", "en_US").filter { it.isNotEmpty() }) {
            val f = files["_locales/$l/messages.json"] ?: continue
            val o = JSONObject(String(f, Charsets.UTF_8))
            o.keys().forEach { k -> msgs.putIfAbsent(k.lowercase(), o.optJSONObject(k)?.optString("message") ?: "") }
        }
        fun t(s: String) = Regex("__MSG_(\\w+)__").replace(s) { msgs[it.groupValues[1].lowercase()] ?: it.value }
        fun text(p: String) = files[p.removePrefix("/")]?.let { String(it, Charsets.UTF_8) } ?: ""
        val cs = manifest.optJSONArray("content_scripts") ?: JSONArray()
        if (cs.length() == 0) throw IllegalArgumentException("This extension has no content scripts. Ferrow on Android can only run the part of an extension that works inside pages.")
        val parts = ArrayList<Part>()
        for (i in 0 until cs.length()) {
            val c = cs.getJSONObject(i)
            val js = strings(c.optJSONArray("js")).joinToString("\n;\n") { text(it) }
            val css = strings(c.optJSONArray("css")).joinToString("\n") { text(it) }
            val runAt = when (c.optString("run_at")) { "document_start" -> "start"; "document_end" -> "end"; else -> "idle" }
            parts.add(Part(strings(c.optJSONArray("matches")), strings(c.optJSONArray("exclude_matches")),
                strings(c.optJSONArray("include_globs")), strings(c.optJSONArray("exclude_globs")), runAt, js, css))
        }
        val name = t(manifest.optString("name", "Extension"))
        val hasBackground = manifest.has("background")
        return Ext(webStoreId(source) ?: idOf("we:$name"), name, manifest.optString("version"), t(manifest.optString("description")),
            manifest.optString("author"), "webext", source, manifest.optString("homepage_url"), System.currentTimeMillis(), true, false, parts,
            if (hasBackground) "This extension also has a background part, which cannot run here. Some features may not work." else "")
    }

    private fun idOf(s: String) = "x" + Integer.toHexString(s.hashCode())

    private fun strings(a: JSONArray?): List<String> = if (a == null) emptyList() else (0 until a.length()).map { a.getString(it) }

    // ------------------------------------------------------------ URL patterns

    /** Chrome match pattern (scheme, host with optional leading wildcard, path glob; or all_urls) to a regex; null when invalid. */
    fun matchPattern(p: String): Regex? {
        if (p == "<all_urls>" || p == "*") return Regex("^(https?|file|ftp)://")
        val m = Regex("^(\\*|https?|file|ftp|wss?)://([^/]*)(/.*)?$").find(p.trim()) ?: return null
        val scheme = if (m.groupValues[1] == "*") "https?" else m.groupValues[1]
        val h = m.groupValues[2]
        val host = when {
            h == "*" -> "[^/]*"
            h.startsWith("*.") -> "([^/]*\\.)?" + Regex.escape(h.substring(2))
            else -> Regex.escape(h)
        }
        val path = m.groupValues[3].ifEmpty { "/*" }.split("*").joinToString(".*") { if (it.isEmpty()) "" else Regex.escape(it) }
        return try { Regex("^$scheme://$host(:\\d+)?$path$") } catch (e: Exception) { null }
    }

    /** User script @include/@exclude: glob with *, or /regex/. */
    fun glob(g: String): Regex {
        if (g.length > 2 && g.startsWith("/") && g.endsWith("/")) try { return Regex(g.substring(1, g.length - 1)) } catch (e: Exception) {}
        val s = g.replace(".tld", ".__TLD__")
        val rx = s.split("*").joinToString(".*") { if (it.isEmpty()) "" else Regex.escape(it) }.replace(".__TLD__", "\\E\\.[a-z.]+\\Q")
        return Regex("^$rx$")
    }
}
