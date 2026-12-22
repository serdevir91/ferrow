package com.erdevirlabs.ferrow

import android.content.Context
import org.json.JSONArray
import org.json.JSONObject
import java.io.File
import java.net.HttpURLConnection
import java.net.URL

/**
 * Installed extensions of this profile:
 *  - user scripts (Greasemonkey / Tampermonkey `.user.js`, with the common GM_* functions; values in the
 *    site's localStorage), run by [scriptFor] in the page (like `@grant none`) on the top frame;
 *  - Chrome extensions (type "chrome", .crx / .zip / Chrome Web Store), unpacked to `pkg/` and run by
 *    Ferrow's own runtime ([WebExt], [ExtRuntime], [ExtInstall], [ExtPages]);
 *  - older installs of type "webext" (content scripts copied into parts, from before the runtime).
 *
 * Files: <profile files>/extensions/<id>/meta.json (+ part<N>.js / part<N>.css, or pkg/ and storage/).
 * Folders starting with "." are staging areas.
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
        val dir: File? = null, val meta: JSONObject = JSONObject(),
    ) {
        /** The unpacked Chrome extension (type "chrome"), read on first use. */
        val web: WebExt? by lazy {
            if (type != "chrome" || dir == null) null
            else try { WebExt(id, File(dir, "pkg")) } catch (e: Exception) { android.util.Log.w(MainActivity.TAG, "extension $id: ${e.message}"); null }
        }
        val sites: List<String> get() = web?.sites?.ifEmpty { listOf("No pages") } ?: parts.flatMap { it.sites }.distinct()
        val kind: String get() = when (type) { "userscript" -> "User script"; "chrome" -> "Chrome extension"; else -> "Chrome extension (content scripts)" }
        /** "install" / "update" until the background page got runtime.onInstalled. */
        val installReason: String get() = meta.optString("installReason")
        val previousVersion: String get() = meta.optString("previousVersion")
        /** chrome.* calls the extension made that Ferrow does not have. */
        val missingApis: List<String> get() = meta.optJSONArray("apis")?.let { a -> (0 until a.length()).map { a.optString(it) } } ?: emptyList()
        /** Web Store id when installed from the Chrome Web Store (updates). */
        val storeId: String get() = meta.optString("storeId")
    }

    @Volatile var list: List<Ext> = emptyList()
        private set

    fun root(ctx: Context) = File(Profile.files(ctx), "extensions").apply { mkdirs() }

    /** Folder of extension [id] (meta.json, pkg/, storage/). */
    fun dataDir(ctx: Context, id: String) = File(root(ctx), id)

    /** Reads all installed extensions (meta + code; scripts are small). */
    fun load(ctx: Context) {
        list = readAll(ctx)
        ExtRuntime.refresh()
    }

    /** The installed extensions as on disk; changes nothing (any thread, e.g. sync in a background process). */
    fun readAll(ctx: Context): List<Ext> {
        val out = ArrayList<Ext>()
        root(ctx).listFiles()?.filter { it.isDirectory && !it.name.startsWith(".") && File(it, "meta.json").isFile }?.forEach { d ->
            try { out.add(read(d)) } catch (e: Exception) { android.util.Log.w(MainActivity.TAG, "extension ${d.name}: ${e.message}") }
        }
        return out.sortedBy { it.installed }
    }

    private fun read(d: File): Ext {
        val m = JSONObject(File(d, "meta.json").readText())
        if (m.optString("type") == "chrome") return Ext(m.getString("id"), m.optString("name"), m.optString("version"), m.optString("description"),
            m.optString("author"), "chrome", m.optString("source"), m.optString("homepage"), m.optLong("installed"), m.optBoolean("enabled", true),
            m.optBoolean("incognito", false), emptyList(), m.optString("warning"), d, m)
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
        Sync.touch()
    }

    fun setFlags(ctx: Context, e: Ext) {
        val f = File(File(root(ctx), e.id), "meta.json")
        val m = JSONObject(f.readText()).put("enabled", e.enabled).put("incognito", e.incognito)
        f.writeText(m.toString())
        e.meta.put("enabled", e.enabled).put("incognito", e.incognito)
        ExtRuntime.refresh()
    }

    /** Changes meta.json fields of [id] (not from the incognito process, which writes nothing). */
    fun setMeta(ctx: Context, id: String, change: (JSONObject) -> Unit) {
        if (Profile.incognitoProcess) return
        synchronized(this) {
            val f = File(File(root(ctx), id), "meta.json")
            if (!f.isFile) return
            val m = JSONObject(f.readText())
            change(m)
            val tmp = File(f.path + ".tmp")
            tmp.writeText(m.toString())
            tmp.renameTo(f)
            list.firstOrNull { it.id == id }?.meta?.let { change(it) }
        }
    }

    fun clearInstallReason(ctx: Context, e: Ext) = setMeta(ctx, e.id) { it.remove("installReason"); it.remove("previousVersion") }

    /** Remembers a chrome.* API [path] the extension used that Ferrow lacks (shown in its details). */
    fun reportApi(ctx: Context, id: String, path: String) {
        val e = list.firstOrNull { it.id == id } ?: return
        if (path.isBlank() || path in e.missingApis || e.missingApis.size > 60) return
        setMeta(ctx, id) { m -> m.put("apis", (m.optJSONArray("apis") ?: JSONArray()).put(path)) }
        if (Profile.incognitoProcess) e.meta.put("apis", (e.meta.optJSONArray("apis") ?: JSONArray()).put(path))
    }

    fun remove(ctx: Context, e: Ext) {
        File(root(ctx), e.id).deleteRecursively()
        if (e.type == "chrome") ExtRuntime.forget(e.id)
        load(ctx)
        Sync.touch()
    }

    /** Extensions that run on [url]. */
    fun active(url: String, incognito: Boolean): List<Ext> =
        if (!url.startsWith("http")) emptyList()
        else list.filter { it.enabled && (!incognito || it.incognito) && (it.parts.any { p -> p.appliesTo(url) } || it.web?.contentScripts?.any { c -> c.appliesTo(url) } == true) }

    /** JavaScript running every matching extension on [url]; null when none applies. Safe to inject twice. */
    fun scriptFor(url: String, incognito: Boolean): String? {
        val exts = active(url, incognito)
        if (exts.isEmpty()) return null
        val sb = StringBuilder("(function(){if(window.__ferrowUS)return;try{Object.defineProperty(window,'__ferrowUS',{value:1})}catch(e){return}\n")
        sb.append("function __when(at,f){if(!document.documentElement){var o=new MutationObserver(function(){if(document.documentElement){o.disconnect();__when(at,f)}});o.observe(document,{childList:true})}else if(at==='start'||document.readyState!=='loading')f();else document.addEventListener('DOMContentLoaded',f);}\n")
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

    /** True for a .crx or .zip (Chrome extension package); those install through [ExtInstall]. */
    fun isPackage(b: ByteArray): Boolean = b.size > 4 && ((b[0] == 'C'.code.toByte() && b[1] == 'r'.code.toByte() && b[2] == '2'.code.toByte() && b[3] == '4'.code.toByte()) ||
        (b[0] == 'P'.code.toByte() && b[1] == 'K'.code.toByte()))

    /** Parses a user script. Throws with a user-readable message. */
    fun parse(bytes: ByteArray, source: String): Ext {
        val head = String(bytes, 0, minOf(bytes.size, 4096), Charsets.UTF_8)
        if (head.contains("==UserScript==")) return userScript(String(bytes, Charsets.UTF_8), source)
        throw IllegalArgumentException("Not a user script or a Chrome extension.")
    }

    /** Downloads [url] over https (every redirect too): this is code that will run. Blocking; call off the UI thread. */
    fun download(url: String): ByteArray {
        if (!WebRules.isHttps(url)) throw IllegalArgumentException("Only https addresses can be installed from.")
        var u = url
        repeat(6) {
            val c = URL(u).openConnection() as HttpURLConnection
            c.instanceFollowRedirects = false
            c.connectTimeout = 15000
            c.readTimeout = 30000
            c.setRequestProperty("User-Agent", "Mozilla/5.0 (Linux; Android) Ferrow/${BuildConfig.VERSION_NAME}")
            try {
                val code = c.responseCode
                if (code in 300..399) {
                    u = WebRules.redirect(u, c.getHeaderField("Location"), httpsOnly = true) ?: throw IllegalArgumentException("The download was sent to an address without https.")
                    return@repeat
                }
                if (code != 200) throw IllegalArgumentException("Download failed (HTTP $code).")
                val len = c.contentLengthLong
                if (len > MAX_BYTES) throw IllegalArgumentException("The file is too big.")
                return c.inputStream.use { ins ->
                    val out = java.io.ByteArrayOutputStream()
                    val buf = ByteArray(64 * 1024)
                    while (true) {
                        val n = ins.read(buf)
                        if (n < 0) break
                        if (out.size() + n > MAX_BYTES) throw IllegalArgumentException("The file is too big.")
                        out.write(buf, 0, n)
                    }
                    out.toByteArray()
                }
            } finally { c.disconnect() }
        }
        throw IllegalArgumentException("Too many redirects.")
    }

    private const val MAX_BYTES = 30L shl 20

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
        val requires = meta["require"].orEmpty().filter { it.isNotBlank() }.joinToString("\n") {
            if (!WebRules.isHttps(it)) throw IllegalArgumentException("This script loads other code without https: $it")
            String(download(it), Charsets.UTF_8)
        }
        val runAt = when (one("run-at")) { "document-start" -> "start"; "document-idle" -> "idle"; else -> "end" }
        val part = Part(meta["match"].orEmpty(), meta["exclude-match"].orEmpty(), meta["include"].orEmpty(), meta["exclude"].orEmpty(),
            runAt, if (requires.isEmpty()) code else requires + "\n" + code, "")
        val ns = one("namespace")
        val grants = meta["grant"].orEmpty().filter { it != "none" && it !in SUPPORTED_GRANTS }
        return Ext(scriptId(ns, name, source), name, one("version"), one("description"), one("author"), "userscript", source,
            one("homepageURL").ifBlank { one("homepage") }, System.currentTimeMillis(), true, false, listOf(part),
            if (grants.isEmpty()) "" else "Not available here: " + grants.joinToString(", "))
    }

    private val SUPPORTED_GRANTS = setOf("GM_addStyle", "GM_getValue", "GM_setValue", "GM_deleteValue", "GM_listValues", "GM_openInTab",
        "GM_setClipboard", "GM_notification", "GM_log", "GM_xmlhttpRequest", "GM.xmlHttpRequest", "GM_registerMenuCommand", "unsafeWindow",
        "GM.getValue", "GM.setValue", "GM.deleteValue", "GM.listValues", "GM.addStyle", "GM.openInTab", "GM.setClipboard", "GM.notification",
        "GM_info", "GM.info", "window.close", "window.focus", "GM_unregisterMenuCommand", "GM.registerMenuCommand")

    private fun idOf(s: String) = "x" + Integer.toHexString(s.hashCode())

    /**
     * Id of a user script. The short id (also used by copies synced from older versions) stays for the first source; the
     * same name from another source gets an id of its own, so a site can never offer an "update" of someone else's script.
     */
    private fun scriptId(ns: String, name: String, source: String): String {
        val short = idOf("us:$ns:$name")
        if (!WebRules.isWeb(source)) return short // a file the user picked
        val from = WebRules.scriptSource(source)
        val long = "x" + java.security.MessageDigest.getInstance("SHA-256").digest("$ns\n$name\n$from".toByteArray()).take(12).joinToString("") { "%02x".format(it) }
        val old = list.firstOrNull { it.id == short }
        return if (list.none { it.id == long } && (old == null || old.name == name && WebRules.scriptSource(old.source) == from)) short else long
    }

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
