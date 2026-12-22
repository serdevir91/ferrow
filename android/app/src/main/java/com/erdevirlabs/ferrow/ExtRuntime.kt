package com.erdevirlabs.ferrow

import android.annotation.SuppressLint
import android.content.Context
import android.net.Uri
import android.os.Handler
import android.os.Looper
import android.util.Base64
import android.util.Log
import android.webkit.ConsoleMessage
import android.webkit.CookieManager
import android.webkit.JavascriptInterface
import android.webkit.RenderProcessGoneDetail
import android.webkit.WebChromeClient
import android.webkit.WebResourceRequest
import android.webkit.WebResourceResponse
import android.webkit.WebView
import android.webkit.WebViewClient
import org.json.JSONArray
import org.json.JSONObject
import java.io.ByteArrayInputStream
import java.io.File
import java.io.FileInputStream
import java.lang.ref.WeakReference
import java.net.HttpURLConnection
import java.net.URL
import java.security.SecureRandom
import java.util.concurrent.ConcurrentHashMap
import java.util.concurrent.Executors

/**
 * Chrome extension runtime (one per process). Content scripts run in tab pages (injected by
 * [inject]); background pages / service workers run in one hidden WebView per enabled extension,
 * started on first need ([bg]); popup and options pages are WebViews in [ExtPages]. All of them talk to
 * Kotlin through the `__ferrowExt` JavaScript interface ([Bridge]) with a random token per injection
 * or page; Kotlin resolves the extension and tab from the token and the WebView, never from page data.
 * JavaScript side: assets/ext/api.js.
 *
 * Storage: `<profile files>/extensions/<id>/storage/<area>.json` (session in memory). The incognito
 * process keeps writes in memory only.
 */
@SuppressLint("SetJavaScriptEnabled", "JavascriptInterface")
object ExtRuntime {
    /** The browser window of this process (MainActivity). */
    interface Host {
        val extTabs: List<Tab>
        val extActive: Tab?
        val extIncognito: Boolean
        fun extOpenTab(url: String, active: Boolean): Tab?
        fun extShowTab(tab: Tab)
        fun extCloseTab(tab: Tab)
        fun extNotice(text: String)
        val extUi: Ui
        fun extManage()
    }

    const val TAG = "FerrowExt"
    private const val CONTENT = 0
    private const val BG = 1
    private const val PAGE = 2
    private const val IDLE_MS = 5 * 60_000L

    private var hostRef: WeakReference<Host>? = null
    var host: Host?
        get() = hostRef?.get()
        set(v) { hostRef = v?.let { WeakReference(it) } }
    lateinit var app: Context
        private set
    private val main = Handler(Looper.getMainLooper())
    private val io = Executors.newCachedThreadPool()
    private val rnd = SecureRandom()
    private val incognito: Boolean get() = Profile.incognitoProcess

    fun init(ctx: Context) {
        if (::app.isInitialized) return
        app = ctx.applicationContext
        // Debug builds: chrome://inspect for extension pages and tabs.
        if (app.applicationInfo.flags and android.content.pm.ApplicationInfo.FLAG_DEBUGGABLE != 0) WebView.setWebContentsDebuggingEnabled(true)
    }

    // ------------------------------------------------------------ installed extensions

    /** Enabled Chrome extension [id] usable here (incognito needs the user's permission). */
    fun web(id: String): WebExt? {
        val e = Extensions.list.firstOrNull { it.id == id } ?: return null
        if (!e.enabled || (incognito && !e.incognito)) return null
        return e.web
    }

    fun enabledWeb(): List<WebExt> = Extensions.list.filter { it.enabled && (!incognito || it.incognito) }.mapNotNull { it.web }

    private val apiSrc: String by lazy { app.assets.open("ext/api.js").use { it.readBytes().toString(Charsets.UTF_8) } }

    // ------------------------------------------------------------ contexts

    private class Ctx(val token: String, val ext: String, val kind: Int, view: WebView, val tabId: Long) {
        val view = WeakReference(view)
    }

    private val ctxs = ConcurrentHashMap<String, Ctx>()

    private fun token(): String = ByteArray(16).also { rnd.nextBytes(it) }.joinToString("") { "%02x".format(it) }

    private fun register(ext: String, kind: Int, view: WebView, tabId: Long): String {
        val t = token()
        if (ctxs.size > 400) ctxs.values.removeAll { it.view.get() == null }
        if (kind != CONTENT) ctxs.values.removeAll { it.view.get() === view && it.kind == kind }
        ctxs[t] = Ctx(t, ext, kind, view, tabId)
        return t
    }

    private fun ctxsOf(ext: String, kind: Int? = null) = ctxs.values.filter { it.ext == ext && (kind == null || it.kind == kind) && it.view.get() != null }

    /** One context per page: content scripts of one extension in one tab share a dispatcher. */
    private fun receivers(ext: String) = ctxsOf(ext).distinctBy { if (it.kind == CONTENT) it.view.get() as Any else it }

    /** Sends [o] into the context's page. [done] gets true when a receiver was there. */
    private fun deliver(c: Ctx, o: JSONObject, done: ((Boolean) -> Unit)? = null) {
        main.post {
            val v = c.view.get()
            if (v == null) { done?.invoke(false); return@post }
            val js = if (c.kind == CONTENT) "(function(){'use strict';var f=${hub(v, c.ext)};return typeof f==='function'?f($o):false})()"
            else "(window.__ferrowExtIn?window.__ferrowExtIn($o):false)"
            v.evaluateJavascript(js) { r -> done?.invoke(r == "true") }
        }
    }

    private fun reply(c: Ctx, id: Int, v: Any?, err: String? = null) {
        if (id == 0) return
        deliver(c, JSONObject().put("t", "ret").put("id", id).apply { if (err != null) put("e", err) else put("v", v ?: JSONObject.NULL) })
    }

    /**
     * Content scripts share the page's JavaScript world, so their hub hides in a closure behind the function
     * `__ferrowWX(key, name[, value])`. [key] is random per page and never readable from the page; [mark] is what the
     * real function answers for '#', so a function the page planted under that name first is never used.
     */
    private class HubKey(val key: String, val mark: String)
    private val hubKeys = java.util.WeakHashMap<WebView, HubKey>() // UI thread
    private fun hubKey(v: WebView) = hubKeys.getOrPut(v) { HubKey(token(), token()) }

    /** JS expression: entry [name] of the page's hub, or undefined. */
    private fun hub(v: WebView, name: String): String = hubKey(v).let { k ->
        "(function(W){return typeof W==='function'&&W('${k.key}','#')==='${k.mark}'?W('${k.key}',${JSONObject.quote(name)}):undefined})(window.__ferrowWX)" }

    // ------------------------------------------------------------ activeTab

    /** Extension id to the page the user opened it on (chrome `activeTab`); gone at the next page load. */
    private val grants = ConcurrentHashMap<String, WeakReference<WebView>>()

    /** The user opened the popup of [ext] from Ferrow's own menu: it may use the page in front until that page changes. */
    fun userInvoked(ext: String) { host?.extActive?.view?.let { grants[ext] = WeakReference(it) } }

    private fun granted(w: WebExt, t: Tab): Boolean = "activeTab" in w.permissions && t.view != null && grants[w.id]?.get() === t.view

    // ------------------------------------------------------------ tab hooks (MainActivity)

    /** Adds the extension bridge to a tab WebView. */
    fun attach(view: WebView) {
        view.addJavascriptInterface(Bridge(view, true), "__ferrowExt")
    }

    /** A tab starts a new page: its content-script contexts and ports end. */
    fun pageStarted(view: WebView) {
        hubKeys.remove(view)
        grants.values.removeAll { val v = it.get(); v == null || v === view }
        val gone = ctxs.values.filter { it.kind == CONTENT && it.view.get() === view }
        if (gone.isEmpty()) return
        gone.forEach { ctxs.remove(it.token) }
        closePorts(gone.map { it.token }.toSet())
    }

    /**
     * Starts the background of [id] (after install or update: runtime.onInstalled), or of every enabled extension once per
     * process (runtime.onStartup, as at browser start). MV3 workers stop again after [IDLE_MS] without use.
     */
    fun wake(id: String? = null) {
        main.post { (if (id != null) listOfNotNull(web(id)) else enabledWeb()).filter { it.background != null }.forEach { w -> bg(w) {} } }
    }
    private var warmed = false

    /** Runs the content scripts of every enabled Chrome extension matching [url] in [tab]. Safe to call several times per page. */
    fun inject(view: WebView, tab: Tab, url: String) {
        if (!url.startsWith("http") || ExtInstall.isStore(url)) return
        if (!warmed) { warmed = true; main.postDelayed({ wake() }, 3000) }
        for (w in enabledWeb()) {
            if (w.contentScripts.isEmpty() || !w.runsOn(url)) continue
            view.evaluateJavascript(contentJs(view, tab.id, w, url, true), null)
        }
    }

    private fun contentJs(view: WebView, tabId: Long, w: WebExt, url: String, parts: Boolean): String {
        val t = register(w.id, CONTENT, view, tabId)
        val id = JSONObject.quote(w.id)
        val k = hubKey(view)
        val sb = StringBuilder(apiSrc.length + 4096)
        // Strict code: `caller` / `arguments` never lead the page into this closure. The extension's own code (P) stays outside it, as it may be sloppy.
        sb.append("(function(P){'use strict';var K='").append(k.key).append("',S='").append(k.mark).append("',W=window.__ferrowWX;")
            .append("if(!W){W=(function(K,S){var M=Object.create(null);M['#']=S;return function(k,n,v){if(k!==K)return;if(v!==undefined)M[n]=v;return M[n]}})(K,S);")
            .append("try{Object.defineProperty(window,'__ferrowWX',{value:W})}catch(e){return}}")
            .append("if(typeof W!=='function'||window.__ferrowWX!==W||W(K,'#')!==S||W(K,").append(id).append("))return;var B=window.__ferrowExt;if(!B||!B.post)return;\n")
            .append(apiSrc)
            .append("\nvar G=function(n){return W(K,n)},T=").append(JSONObject.quote(t)).append(",hub=__fxMake(").append(cfg(w, "content")).append(",function(s){return B.post(T,s)});")
            .append("W(K,").append(id).append(",function(o){hub.in(o);return true});var c0;W(K,").append(id).append("+':c',function(){return c0||(c0=hub.api(0,location.href))});\n")
            .append("if(P)__fxRun(hub,P,").append(JSONArray(w.topFlags(url))).append(",").append(id).append(",G);\n")
        return sb.append("})(").append(if (parts) w.partsJs(false) else "null").append(");").toString()
    }

    private fun cfg(w: WebExt, ctx: String): JSONObject = JSONObject().put("id", w.id).put("ctx", ctx).put("base", w.origin)
        .put("manifest", w.manifest).put("msgs", w.msgs).put("lang", java.util.Locale.getDefault().toLanguageTag())
        .put("perms", JSONArray(w.permissions + w.hosts)).put("hosts", JSONArray(w.hosts.mapNotNull { WebExt.jsPattern(it) }))
        .put("sw", w.isWorker).put("incognito", incognito).put("incognitoAllowed", Extensions.list.firstOrNull { it.id == w.id }?.incognito == true)

    /** A tab finished loading: tabs.onUpdated for running background pages. */
    fun tabUpdated(tab: Tab, loading: Boolean) {
        if (bgs.isEmpty()) return
        val info = JSONObject().put("status", if (loading) "loading" else "complete")
        for ((id, b) in bgs) {
            val w = web(id) ?: continue
            val tj = tabJson(tab, w) ?: continue
            if (!loading && tj.has("url")) info.put("url", tab.url)
            if (b.ready) b.ctx?.let { deliver(it, ev("tabs.onUpdated", JSONArray().put(tab.id).put(info).put(tj))) }
        }
    }

    fun tabRemoved(tabId: Long) {
        for ((_, b) in bgs) if (b.ready) b.ctx?.let { deliver(it, ev("tabs.onRemoved", JSONArray().put(tabId).put(JSONObject().put("windowId", 1).put("isWindowClosing", false)))) }
    }

    private fun ev(name: String, args: JSONArray) = JSONObject().put("t", "ev").put("e", name).put("a", args)

    // ------------------------------------------------------------ requests (fake origin)

    private val notFound get() = WebResourceResponse("text/plain", "utf-8", 404, "Not Found", mapOf("Access-Control-Allow-Origin" to "*"), ByteArrayInputStream(ByteArray(0)))

    /**
     * Requests to `https://<id>.ferrow-ext/`. [own] = the extension a background, popup or options WebView belongs
     * to: it gets every file of that one. Tabs ([own] null), other extensions and pages of other sites framed inside
     * an extension page only get web_accessible_resources. Null = not an extension URL.
     */
    fun intercept(view: WebView, req: WebResourceRequest, own: String?, pageUrl: String?): WebResourceResponse? {
        val u = req.url
        val id = WebExt.idOf(u) ?: return null
        val w = web(id) ?: return notFound
        val path = Uri.decode((u.path ?: "/").removePrefix("/")).ifEmpty { "index.html" }
        val from = req.requestHeaders?.entries?.firstOrNull { it.key.equals("Referer", true) }?.value.orEmpty()
        val foreign = own != id || (!req.isForMainFrame && from.isNotEmpty() && WebExt.idOf(Uri.parse(from)) != id)
        if (foreign) {
            if (!w.accessible(path, if (own == null) pageUrl else from.ifEmpty { null })) return notFound
            return file(w, path, mapOf("Access-Control-Allow-Origin" to "*"), view) ?: notFound
        }
        if (path == WebExt.API_JS) {
            val kind = if (u.getQueryParameter("ctx") == "bg" && bgs[id]?.view === view) BG else PAGE
            val t = register(id, kind, view, -1)
            // The Referer can be missing: a page of another origin must not get this token into its own window either.
            val js = apiSrc + "\n(function(){if(location.origin!==" + JSONObject.quote(w.origin.removeSuffix("/")) + ")return;var B=window.__ferrowExt,T=" + JSONObject.quote(t) + ",cfg=" + cfg(w, if (kind == BG) "bg" else "page") + PAGE_BOOT
            return WebResourceResponse("text/javascript", "utf-8", 200, "OK", mapOf("Cache-Control" to "no-store"), ByteArrayInputStream(js.toByteArray()))
        }
        if (path == w.background) return html(w.backgroundHtml())
        return file(w, path, emptyMap(), view) ?: notFound
    }

    private fun html(s: String) = WebResourceResponse("text/html", "utf-8", 200, "OK", mapOf("Cache-Control" to "no-store"), ByteArrayInputStream(s.toByteArray()))

    private fun file(w: WebExt, path: String, headers: Map<String, String>, view: WebView): WebResourceResponse? {
        val f = w.inside(path) ?: return null
        val mime = WebExt.mime(path)
        if (mime == "text/html" && headers.isEmpty()) return html(WebExt.withApi(f.readText(), "page"))
        if (mime == "text/css") return WebResourceResponse(mime, "utf-8", 200, "OK", headers, ByteArrayInputStream(w.fixCss(f.readText()).toByteArray()))
        val text = mime.startsWith("text/") || mime == "application/json"
        return WebResourceResponse(mime, if (text) "utf-8" else null, 200, "OK", headers, FileInputStream(f))
    }

    /** Boot of the runtime in extension pages; ends the `(function(){...` opened in [intercept]. */
    private const val PAGE_BOOT = """;
var hub=__fxMake(cfg,function(s){return B.post(T,s)}),c=hub.api(0,location.href);
try{Object.defineProperty(window,'chrome',{value:c,writable:true,configurable:true})}catch(e){window.chrome=c}
window.browser=c;window.__ferrowExtIn=function(o){hub.in(o);return true};
__fxFetch(hub,function(){return true});
if(cfg.ctx==='bg'){
 self.importScripts=function(){for(var i=0;i<arguments.length;i++){var url=new URL(arguments[i],location.href).href,x=new XMLHttpRequest();x.open('GET',url,false);x.send();(0,eval)(x.responseText+'\n//# sourceURL='+url)}};
 self.registration={scope:location.origin+'/',active:{state:'activated'},navigationPreload:{enable:function(){return Promise.resolve()}},showNotification:function(t,o){return c.notifications.create('',{title:t,message:(o&&o.body)||''})},getNotifications:function(){return Promise.resolve([])},unregister:function(){return Promise.resolve(false)},update:function(){return Promise.resolve()}};
 self.clients={matchAll:function(){return Promise.resolve([])},claim:function(){return Promise.resolve()},get:function(){return Promise.resolve()},openWindow:function(u){return c.tabs.create({url:u})}};
 self.skipWaiting=function(){return Promise.resolve()};
 if(cfg.sw)['WorkerGlobalScope','ServiceWorkerGlobalScope'].forEach(function(n){var f=function(){};Object.defineProperty(f,'name',{value:n});Object.defineProperty(f,Symbol.hasInstance,{value:function(o){return o===self}});self[n]=f});
}
})();"""

    // ------------------------------------------------------------ background pages

    private class Bg(val ext: String, val view: WebView) {
        var ready = false
        var ctx: Ctx? = null
        val queue = ArrayList<(Ctx) -> Unit>()
        var used = System.currentTimeMillis()
    }

    private val bgs = HashMap<String, Bg>()
    private val startedOnce = HashSet<String>()

    /** Runs [then] with the background context of [w], starting its WebView first when needed. */
    private fun bg(w: WebExt, then: (Ctx) -> Unit) {
        main.post {
            if (w.background == null) return@post
            val b = bgs[w.id] ?: startBg(w)
            b.used = System.currentTimeMillis()
            val c = b.ctx
            if (b.ready && c != null) then(c) else b.queue.add(then)
        }
    }

    private fun startBg(w: WebExt): Bg {
        val v = WebView(app)
        val b = Bg(w.id, v)
        bgs[w.id] = b
        v.settings.javaScriptEnabled = true
        v.settings.domStorageEnabled = true
        v.addJavascriptInterface(Bridge(v, false), "__ferrowExt")
        v.webViewClient = ExtClient(w.id) { url ->
            if (bgs[w.id] !== b) return@ExtClient
            val c = ctxs.values.firstOrNull { it.kind == BG && it.view.get() === v && it.ext == w.id }
            if (c == null) { Log.w(TAG, "background of ${w.id} has no runtime ($url)"); return@ExtClient }
            b.ctx = c
            b.ready = true
            Log.i(TAG, "background ready: ${w.name}")
            startupEvents(w, c)
            val q = ArrayList(b.queue); b.queue.clear()
            q.forEach { it(c) }
        }
        v.webChromeClient = LogChrome(w.name)
        v.layout(0, 0, 360, 640)
        v.loadUrl(w.origin + (w.background ?: return b))
        scheduleIdle()
        return b
    }

    private fun startupEvents(w: WebExt, c: Ctx) {
        val e = Extensions.list.firstOrNull { it.id == w.id } ?: return
        val reason = e.installReason
        if (reason.isNotEmpty() && !incognito) {
            val d = JSONObject().put("reason", reason)
            if (reason == "update" && e.previousVersion.isNotEmpty()) d.put("previousVersion", e.previousVersion)
            deliver(c, ev("runtime.onInstalled", JSONArray().put(d)))
            Extensions.clearInstallReason(app, e)
        } else if (startedOnce.add(w.id)) deliver(c, ev("runtime.onStartup", JSONArray()))
        startedOnce.add(w.id)
    }

    /** Stops the background of [id] (disabled, removed, updated or idle). */
    fun stop(id: String) {
        main.post {
            val b = bgs.remove(id) ?: return@post
            b.ctx?.let { closePorts(setOf(it.token)); ctxs.remove(it.token) }
            b.view.destroy()
            alarms.keys.filter { it.startsWith("$id\u0000") }.forEach { k -> alarms.remove(k)?.let { main.removeCallbacks(it.run) } }
        }
    }

    /** The extension list changed: stop backgrounds of extensions that are no longer enabled. */
    fun refresh() {
        main.post { bgs.keys.toList().forEach { if (web(it) == null) stop(it) } }
    }

    private val idleCheck = object : Runnable {
        override fun run() {
            val now = System.currentTimeMillis()
            for ((id, b) in bgs.toMap()) {
                val w = web(id)
                // MV3 workers sleep when idle, as in Chrome; open ports and alarms keep them (alarms restart them anyway).
                if (w == null || (w.mv >= 3 && now - b.used > IDLE_MS && ports.values.none { it.a.ext == id })) stop(id)
            }
            if (bgs.isNotEmpty()) main.postDelayed(this, 60_000)
        }
    }

    private fun scheduleIdle() { main.removeCallbacks(idleCheck); main.postDelayed(idleCheck, 60_000) }

    private open class LogChrome(val name: String) : WebChromeClient() {
        override fun onConsoleMessage(m: ConsoleMessage): Boolean {
            Log.d(TAG, "[$name] ${m.message()} (${m.sourceId()?.substringAfterLast('/')}:${m.lineNumber()})")
            return true
        }
    }

    /** WebViewClient of background, popup and options WebViews. Links to the web open in a tab. */
    open class ExtClient(private val ext: String, private val loaded: (String) -> Unit = {}) : WebViewClient() {
        override fun shouldInterceptRequest(view: WebView, req: WebResourceRequest): WebResourceResponse? =
            intercept(view, req, ext, null)

        override fun shouldOverrideUrlLoading(view: WebView, req: WebResourceRequest): Boolean {
            if (WebExt.idOf(req.url) == ext) return false
            if (!req.isForMainFrame) return false
            val s = req.url.scheme
            if (s == "http" || s == "https") host?.extOpenTab(req.url.toString(), true)
            return true
        }

        override fun onPageFinished(view: WebView, url: String) = loaded(url)

        override fun onRenderProcessGone(view: WebView, detail: RenderProcessGoneDetail): Boolean {
            // One renderer per app: a recycle or crash ends every background page; they start again on next use.
            main.post { bgs.keys.toList().forEach { stop(it) } }
            onGone(view)
            return true
        }

        open fun onGone(view: WebView) {}
    }

    // ------------------------------------------------------------ extension pages (popup, options)

    /** A popup / options WebView: bridge + client. Call [pageClosed] when it goes away. */
    fun pageView(ctx: Context, ext: String, fit: Boolean = false, onGone: () -> Unit): WebView = WebView(ctx).apply {
        settings.javaScriptEnabled = true
        settings.domStorageEnabled = true
        addJavascriptInterface(Bridge(this, false), "__ferrowExt")
        val v = this
        webViewClient = object : ExtClient(ext, { if (fit) v.evaluateJavascript(FIT_JS, null) }) { override fun onGone(view: WebView) { main.post(onGone) } }
        webChromeClient = object : LogChrome(ext) { override fun onCloseWindow(window: WebView) { main.post(onGone) } }
    }

    /** Popups are made for a desktop-sized box; scale one down when it is wider than the sheet. */
    private const val FIT_JS = "(function(){function f(){var d=document.documentElement;d.style.zoom='';var w=innerWidth,s=Math.max(d.scrollWidth,document.body?document.body.scrollWidth:0);if(s>w+2)d.style.zoom=(w/s).toFixed(3)}f();setTimeout(f,400);setTimeout(f,1500)})()"

    fun pageClosed(view: WebView) {
        val gone = ctxs.values.filter { it.view.get() === view }
        gone.forEach { ctxs.remove(it.token) }
        closePorts(gone.map { it.token }.toSet())
        view.destroy()
    }

    // ------------------------------------------------------------ bridge

    private class Bridge(view: WebView, val tab: Boolean) {
        private val ref = WeakReference(view)

        @JavascriptInterface
        fun post(token: String, json: String): String {
            val c = ctxs[token] ?: return err("Extension context invalidated.")
            if (c.view.get() !== ref.get()) return err("Extension context invalidated.")
            if (tab != (c.kind == CONTENT)) return err("Not allowed.")
            if (web(c.ext) == null) return err("Extension context invalidated.")
            return try {
                val o = JSONObject(json)
                handle(c, o.optInt("id"), o.getString("m"), o.optJSONArray("a") ?: JSONArray())
            } catch (e: Exception) {
                Log.w(TAG, "call failed: ${e.message}")
                err(e.message ?: "Error")
            }
        }

        /** Chrome Web Store page: "Add to Ferrow" was tapped. The id comes from the WebView's own URL. */
        @JavascriptInterface
        fun storeInstall() {
            if (!tab) return
            main.post {
                val v = ref.get() ?: return@post
                val id = ExtInstall.storeId(v.url ?: return@post) ?: return@post
                val h = host ?: return@post
                ExtInstall.fromStore(h.extUi, id)
            }
        }
    }

    private fun err(m: String) = JSONObject().put("e", m).toString()
    private fun ok(v: Any?) = JSONObject().put("v", v ?: JSONObject.NULL).toString()

    /** One call from JavaScript. Returns the answer, or "" when it comes later through [reply]. */
    private fun handle(c: Ctx, id: Int, m: String, a: JSONArray): String {
        val w = web(c.ext) ?: return err("Extension context invalidated.")
        // Content scripts live in the page's own JavaScript world: whatever they may do, the page may do too.
        if (c.kind == CONTENT) ExtPolicy.refuse(m, a, sessionOpen = w.id in sessionOpen, own = w.origin)?.let { return err(it) }
        bgs[c.ext]?.used = System.currentTimeMillis()
        when (m) {
            "storage.access" -> {
                if (a.optString(0) == "session") { if (a.optString(1) == "TRUSTED_AND_UNTRUSTED_CONTEXTS") sessionOpen.add(w.id) else sessionOpen.remove(w.id) }
                return ok(null)
            }
            "storage.get" -> return ok(storage(w.id, a.getString(0)).let { s -> synchronized(s) { pick(s, a.opt(1)) } })
            "storage.bytes" -> return ok(storage(w.id, a.getString(0)).let { s -> synchronized(s) { pick(s, a.opt(1)).toString().length } })
            "storage.set" -> { storageSet(w.id, a.getString(0), a.getJSONObject(1)); return ok(null) }
            "storage.remove" -> { storageRemove(w.id, a.getString(0), a.getJSONArray(1)); return ok(null) }
            "storage.clear" -> { storageClear(w.id, a.getString(0)); return ok(null) }
            "report" -> { Extensions.reportApi(app, w.id, a.optString(0)); return ok(null) }
            "permissions.contains" -> return ok(permits(w, a.optJSONObject(0)))
            "alarms.create" -> { alarmCreate(w, a.optString(0), a.optJSONObject(1) ?: JSONObject()); return ok(null) }
            "alarms.get" -> return ok(alarms["${w.id}\u0000${a.optString(0)}"]?.json())
            "alarms.all" -> return ok(JSONArray(alarms.values.filter { it.ext == w.id }.map { it.json() }))
            "alarms.clear" -> return ok(alarmClear(w.id, a.optString(0)))
            "alarms.clearAll" -> { alarms.values.filter { it.ext == w.id }.forEach { alarmClear(w.id, it.name) }; return ok(true) }
            "action.badge" -> { badges[w.id] = a.optJSONObject(0)?.takeUnless { it.isNull("text") }?.optString("text") ?: ""; return ok(null) }
            "action.popup" -> { a.optJSONObject(0)?.let { o -> popups[w.id] = if (o.isNull("popup")) "" else o.optString("popup").removePrefix("/") }; return ok(null) }
            "dnr.enabled" -> return ok(JSONArray(ExtDnr.enabledSets(app, w)))
            "dnr.update" -> { ExtDnr.updateSets(app, w, a.optJSONObject(0) ?: JSONObject()); return ok(null) }
            "connect" -> return ok(connect(c, w, a.optString(0), a.opt(1) as? Int, a.optString(2)))
            "tabs.connect" -> return ok(tabConnect(c, w, a.optLong(0), a.optString(1), if (a.isNull(2)) null else a.optInt(2)))
            "pmsg" -> { portMessage(c, a.getInt(0), a.opt(1)); return ok(null) }
            "pclose" -> { portClose(c, a.getInt(0)); return ok(null) }
            "resp" -> { response(a.getInt(0), a.optJSONObject(1) ?: JSONObject().put("none", 1), c); return ok(null) }
            "fetch" -> { io.execute { proxyFetch(c, id, w, a) }; return "" }
        }
        main.post {
            try { mainCall(c, id, w, m, a) } catch (e: Exception) { Log.w(TAG, "$m failed", e); reply(c, id, null, e.message ?: "Error") }
        }
        return ""
    }

    private fun mainCall(c: Ctx, id: Int, w: WebExt, m: String, a: JSONArray) {
        val h = host
        when (m) {
            "send" -> sendMessage(c, id, w, a.opt(0), if (a.isNull(1)) 0 else a.optInt(1), a.optString(2))
            "tabs.send" -> tabSend(c, id, w, a.optLong(0), a.opt(1), if (a.isNull(2)) null else a.optInt(2))
            "frames" -> {
                val v = c.view.get() ?: return
                val k = hubKey(v)
                v.evaluateJavascript("(function(W,F){'use strict';if(typeof W==='function'&&W('${k.key}','#')==='${k.mark}')W('${k.key}',${JSONObject.quote(w.id + ":f")},F)})(window.__ferrowWX,${w.partsJs(true)})") { reply(c, id, null) }
            }
            "tabs.query" -> reply(c, id, JSONArray(query(w, a.optJSONObject(0) ?: JSONObject())))
            "tabs.get" -> reply(c, id, tabById(a.optLong(0))?.let { tabJson(it, w) }, if (tabById(a.optLong(0)) == null) "No tab with id: ${a.optLong(0)}." else null)
            "tabs.current" -> reply(c, id, if (c.kind == CONTENT) tabById(c.tabId)?.let { tabJson(it, w) } else null)
            "tabs.create" -> {
                val d = a.optJSONObject(0) ?: JSONObject()
                val url = resolve(w, d.optString("url", ""))
                if (!ExtPolicy.mayOpen(url, w.origin)) { reply(c, id, null, "Cannot open this address."); return }
                if (WebExt.idOf(Uri.parse(url)) == w.id) { ExtPages.open(w, url.removePrefix(w.origin)); reply(c, id, null); return }
                val t = h?.extOpenTab(url.ifEmpty { "about:blank" }, d.optBoolean("active", true))
                reply(c, id, t?.let { tabJson(it, w) })
            }
            "tabs.update" -> {
                val t = (if (a.isNull(0)) h?.extActive else tabById(a.optLong(0))) ?: run { reply(c, id, null, "No tab."); return }
                val d = a.optJSONObject(1) ?: JSONObject()
                d.optString("url").takeIf { it.isNotEmpty() }?.let { u ->
                    val url = resolve(w, u)
                    if (!ExtPolicy.mayOpen(url, w.origin)) { reply(c, id, null, "Cannot open this address."); return }
                    t.view?.loadUrl(url) ?: run { t.url = url }
                }
                if (d.optBoolean("active") || d.optBoolean("highlighted")) h?.extShowTab(t)
                reply(c, id, tabJson(t, w))
            }
            "tabs.remove" -> {
                val ids = a.optJSONArray(0) ?: JSONArray()
                (0 until ids.length()).mapNotNull { tabById(ids.optLong(it)) }.forEach { h?.extCloseTab(it) }
                reply(c, id, null)
            }
            "tabs.reload" -> { (if (a.isNull(0)) h?.extActive else tabById(a.optLong(0)))?.view?.reload(); reply(c, id, null) }
            "tabs.duplicate" -> { val t = tabById(a.optLong(0)); reply(c, id, t?.let { h?.extOpenTab(it.url, true) }?.let { tabJson(it, w) }) }
            "tabs.capture" -> capture(c, id, w, a)
            "scripting.run" -> scriptRun(c, id, w, a)
            "scripting.css" -> scriptCss(c, id, w, a)
            "runtime.options" -> { ExtPages.options(w); reply(c, id, null) }
            "action.open" -> { ExtPages.popup(w); reply(c, id, null) }
            "runtime.reload" -> { stop(w.id); reply(c, id, null) }
            "notify" -> {
                val o = a.optJSONObject(1) ?: JSONObject()
                h?.extNotice(listOf(o.optString("title"), o.optString("message")).filter { it.isNotBlank() }.joinToString(": ").ifBlank { w.name })
                reply(c, id, a.optString(0).ifEmpty { token().take(8) })
            }
            else -> reply(c, id, null, "chrome.$m is not supported in Ferrow.")
        }
    }

    private fun resolve(w: WebExt, url: String): String = when {
        url.isEmpty() -> ""
        Regex("^[a-z][a-z0-9+.-]*:", RegexOption.IGNORE_CASE).containsMatchIn(url) -> url.replace(Regex("^chrome-extension://${w.id}/"), w.origin)
        else -> w.origin + url.removePrefix("/")
    }

    // ------------------------------------------------------------ messaging

    private class Pending(val from: Ctx, val id: Int, var left: Int) { val to = ArrayList<Ctx>() }

    /** The same end of a conversation: one context, or content scripts of one extension in one page (they share a dispatcher). */
    private fun same(a: Ctx, b: Ctx) = a === b || a.kind == CONTENT && b.kind == CONTENT && a.ext == b.ext && a.view.get() != null && a.view.get() === b.view.get()
    private val pending = HashMap<Int, Pending>()
    private var nextMid = 1

    private fun sender(c: Ctx, w: WebExt, frameId: Int, url: String): JSONObject {
        val s = JSONObject().put("id", w.id)
        if (c.kind == CONTENT) {
            val t = tabById(c.tabId)
            val top = t?.view?.url ?: t?.url ?: ""
            // The page can call this too: only frames of the tab's own site exist here, so anything else is made up.
            val u = if (frameId != 0 && (WebRules.sameOrigin(url, top) || url == "about:blank" || url == "about:srcdoc")) url else top
            s.put("url", u).put("frameId", frameId).put("documentId", c.token.take(16) + ":" + frameId)
            try { s.put("origin", WebRules.origin(if (u.startsWith("about:")) top else u)) } catch (e: Exception) {}
            t?.let { tabJson(it, w, full = true) }?.let { s.put("tab", it) }
        } else s.put("url", c.view.get()?.url ?: w.origin).put("origin", w.origin.removeSuffix("/"))
        return s
    }

    /** runtime.sendMessage: to the background and open extension pages (never back to the sender). */
    private fun sendMessage(c: Ctx, id: Int, w: WebExt, msg: Any?, frameId: Int, url: String) {
        val targets = ctxsOf(w.id).filter { it.kind != CONTENT && it.token != c.token && !(it.kind == BG && bgs[w.id]?.ctx !== it) }.toMutableList()
        val needBg = w.background != null && bgs[w.id]?.ready != true && c.kind != BG
        if (targets.isEmpty() && !needBg) { reply(c, id, null, "Could not establish connection. Receiving end does not exist."); return }
        val mid = nextMid++
        val p = Pending(c, id, targets.size + if (needBg) 1 else 0)
        pending[mid] = p
        val o = JSONObject().put("t", "msg").put("mid", mid).put("msg", msg ?: JSONObject.NULL).put("sender", sender(c, w, frameId, url))
        p.to.addAll(targets)
        targets.forEach { t -> deliver(t, o) { got -> if (!got) response(mid, JSONObject().put("none", 1)) } }
        if (needBg) bg(w) { b -> p.to.add(b); deliver(b, o) { got -> if (!got) response(mid, JSONObject().put("none", 1)) } }
    }

    /** tabs.sendMessage: to the extension's content scripts in a tab. */
    /** Content context of [w] in the tab's current WebView (a recycled or restored tab leaves stale ones behind). */
    private fun tabCtx(w: WebExt, tabId: Long): Ctx? {
        val v = tabById(tabId)?.view ?: return null
        return ctxsOf(w.id, CONTENT).lastOrNull { it.tabId == tabId && it.view.get() === v }
    }

    private fun tabSend(c: Ctx, id: Int, w: WebExt, tabId: Long, msg: Any?, frameId: Int?) {
        val target = tabCtx(w, tabId)
        if (target == null) { reply(c, id, null, "Could not establish connection. Receiving end does not exist."); return }
        val mid = nextMid++
        pending[mid] = Pending(c, id, 1).apply { to.add(target) }
        val o = JSONObject().put("t", "msg").put("mid", mid).put("msg", msg ?: JSONObject.NULL).put("sender", sender(c, w, 0, ""))
        if (frameId != null) o.put("frameId", frameId)
        deliver(target, o) { got -> if (!got) { pending.remove(mid); reply(c, id, null, "Could not establish connection. Receiving end does not exist.") } }
    }

    /** A receiver ([by], null = Ferrow) answered message [mid]: {r: value}, {e: error} or {none: 1} (no listener answers). */
    private fun response(mid: Int, r: JSONObject, by: Ctx? = null) {
        main.post {
            val p = pending[mid] ?: return@post
            if (by != null && p.to.none { same(it, by) }) return@post
            if (r.has("none")) {
                p.left--
                if (p.left <= 0) { pending.remove(mid); reply(p.from, p.id, JSONObject().put("none", 1)) }
                return@post
            }
            pending.remove(mid)
            if (r.has("e")) reply(p.from, p.id, null, r.optString("e")) else reply(p.from, p.id, JSONObject().put("r", r.opt("r") ?: JSONObject.NULL))
        }
    }

    private class End(val token: String, val ext: String)
    private class Port(val a: End, var b: End?)
    private val ports = ConcurrentHashMap<Int, Port>()
    @Volatile private var nextPid = 1

    /** runtime.connect: a port to the background (or an open extension page). Returns the port id at once. */
    private fun connect(c: Ctx, w: WebExt, name: String, frameId: Int?, url: String): Int {
        val pid = synchronized(this) { nextPid++ }
        val port = Port(End(c.token, w.id), null)
        ports[pid] = port
        main.post {
            val o = JSONObject().put("t", "connect").put("pid", pid).put("name", name).put("sender", sender(c, w, frameId ?: 0, url))
            val page = ctxsOf(w.id).firstOrNull { it.kind == PAGE && it.token != c.token }
            fun to(t: Ctx) { port.b = End(t.token, w.id); deliver(t, o) { got -> if (!got) portClose(t, pid) } }
            when {
                w.background != null && c.kind != BG -> bg(w) { to(it) }
                page != null -> to(page)
                else -> portClose(null, pid)
            }
        }
        return pid
    }

    private fun tabConnect(c: Ctx, w: WebExt, tabId: Long, name: String, frameId: Int?): Int {
        val pid = synchronized(this) { nextPid++ }
        val port = Port(End(c.token, w.id), null)
        ports[pid] = port
        main.post {
            val t = tabCtx(w, tabId)
            if (t == null) { portClose(null, pid); return@post }
            port.b = End(t.token, w.id)
            val o = JSONObject().put("t", "connect").put("pid", pid).put("name", name).put("sender", sender(c, w, 0, ""))
            if (frameId != null) o.put("frameId", frameId)
            deliver(t, o) { got -> if (!got) portClose(t, pid) }
        }
        return pid
    }

    private fun isEnd(e: End?, c: Ctx): Boolean = e != null && (e.token == c.token || ctxs[e.token]?.let { same(it, c) } == true)

    private fun portMessage(c: Ctx, pid: Int, msg: Any?) {
        val p = ports[pid] ?: return
        if (p.a.ext != c.ext) return
        bgs[p.a.ext]?.used = System.currentTimeMillis()
        main.post {
            val first = isEnd(p.a, c)
            if (!first && !isEnd(p.b, c)) return@post // not this caller's port
            // The far end may not be known yet (background still loading): wait for it.
            fun send(tries: Int) {
                val e = if (first) p.b else p.a
                if (e == null) { if (tries < 100 && ports[pid] === p) main.postDelayed({ send(tries + 1) }, 100); return }
                ctxs[e.token]?.let { deliver(it, JSONObject().put("t", "pmsg").put("pid", pid).put("msg", msg ?: JSONObject.NULL)) }
            }
            send(0)
        }
    }

    /** Ends port [pid] and tells the other side ([from] = the side that closed it, null = Ferrow). */
    private fun portClose(from: Ctx?, pid: Int) {
        val p = ports[pid] ?: return
        if (from != null && !isEnd(p.a, from) && !isEnd(p.b, from)) return
        if (ports.remove(pid) == null) return
        val o = JSONObject().put("t", "pclose").put("pid", pid)
        listOfNotNull(p.a, p.b).filter { from == null || !isEnd(it, from) }.forEach { e -> ctxs[e.token]?.let { deliver(it, o) } }
    }

    private fun closePorts(tokens: Set<String>) {
        ports.entries.filter { it.value.a.token in tokens || it.value.b?.token in tokens }.forEach { (pid, p) ->
            ports.remove(pid)
            val o = JSONObject().put("t", "pclose").put("pid", pid)
            listOfNotNull(p.a, p.b).filter { it.token !in tokens }.forEach { e -> ctxs[e.token]?.let { deliver(it, o) } }
        }
    }

    // ------------------------------------------------------------ tabs

    private fun tabById(id: Long): Tab? = host?.extTabs?.firstOrNull { it.id == id }

    /** Tab as chrome.tabs.Tab. url/title only with the "tabs" permission or host access (as in Chrome). */
    private fun tabJson(t: Tab, w: WebExt, full: Boolean = false): JSONObject? {
        val h = host ?: return null
        val tabs = h.extTabs
        val i = tabs.indexOf(t)
        val active = h.extActive === t
        val o = JSONObject().put("id", t.id).put("index", i).put("windowId", 1).put("active", active).put("highlighted", active)
            .put("selected", active).put("pinned", false).put("incognito", h.extIncognito).put("status", if (t.loading) "loading" else "complete")
            .put("discarded", t.view == null).put("autoDiscardable", true).put("audible", false).put("groupId", -1)
            .put("mutedInfo", JSONObject().put("muted", false)).put("openerTabId", if (t.opener != 0L) t.opener else JSONObject.NULL)
        if (full || "tabs" in w.permissions || w.hostAllowed(t.url) || granted(w, t))
            o.put("url", t.url).put("title", t.title).put("favIconUrl", "").put("pendingUrl", if (t.loading) t.url else JSONObject.NULL)
        return o
    }

    private fun query(w: WebExt, q: JSONObject): List<JSONObject> {
        val h = host ?: return emptyList()
        val urls = when (val u = q.opt("url")) { is String -> listOf(u); is JSONArray -> WebExt.strings(u); else -> emptyList() }.mapNotNull { Extensions.matchPattern(it) }
        val title = q.optString("title").takeIf { it.isNotEmpty() }?.let { Extensions.glob(it) }
        return h.extTabs.filter { t ->
            (!q.has("active") || q.optBoolean("active") == (h.extActive === t)) &&
                (!q.has("highlighted") || q.optBoolean("highlighted") == (h.extActive === t)) &&
                (!q.has("status") || q.optString("status") == if (t.loading) "loading" else "complete") &&
                (!q.has("pinned") || !q.optBoolean("pinned")) &&
                (!q.has("index") || q.optInt("index") == h.extTabs.indexOf(t)) &&
                (!q.has("discarded") || q.optBoolean("discarded") == (t.view == null)) &&
                (urls.isEmpty() || urls.any { it.containsMatchIn(t.url) }) && (title == null || title.matches(t.title))
        }.mapNotNull { tabJson(it, w) }
    }

    /** chrome.scripting.executeScript / tabs.executeScript (top frame; [a] = tabId, code, files, allFrames). */
    private fun scriptRun(c: Ctx, id: Int, w: WebExt, a: JSONArray) {
        val t = (if (a.isNull(0)) (if (c.kind == CONTENT) tabById(c.tabId) else host?.extActive) else tabById(a.optLong(0)))
        val v = t?.view ?: run { reply(c, id, null, "No tab with id: ${a.opt(0)}."); return }
        if (!canAccess(w, t)) { reply(c, id, null, "Cannot access contents of the page."); return }
        val code = if (!a.isNull(1)) "return " + a.getString(1) else (a.optJSONArray(2)?.let { WebExt.strings(it) } ?: emptyList())
            .joinToString("\n;\n") { w.inside(it)?.readText() ?: "" }
        v.evaluateJavascript(contentJs(v, t.id, w, v.url ?: "", false)) {
            v.evaluateJavascript("(function(chrome,browser){try{var r=(function(){\n$code\n})();return r&&typeof r.then==='function'?null:r}catch(e){console.error(e);return null}}).apply(window,(function(){'use strict';var f=${hub(v, w.id + ":c")},c=typeof f==='function'?f():undefined;return [c,c]})())") { r ->
                val res = try { JSONArray("[$r]").opt(0) } catch (e: Exception) { null }
                reply(c, id, JSONArray().put(JSONObject().put("frameId", 0).put("documentId", "0").put("result", res ?: JSONObject.NULL)))
            }
        }
    }

    private fun scriptCss(c: Ctx, id: Int, w: WebExt, a: JSONArray) {
        val t = (if (a.isNull(0)) host?.extActive else tabById(a.optLong(0)))
        val v = t?.view ?: run { reply(c, id, null, "No tab."); return }
        if (!canAccess(w, t)) { reply(c, id, null, "Cannot access contents of the page."); return }
        val css = if (!a.isNull(1)) a.getString(1) else (a.optJSONArray(2)?.let { WebExt.strings(it) } ?: emptyList())
            .joinToString("\n") { w.fixCss(w.inside(it)?.readText() ?: "") }
        v.evaluateJavascript("(function(c){try{var s=new CSSStyleSheet();s.replaceSync(c);document.adoptedStyleSheets=document.adoptedStyleSheets.concat([s])}catch(e){var st=document.createElement('style');st.textContent=c;(document.head||document.documentElement).appendChild(st)}})(${JSONObject.quote(css)})") { reply(c, id, null) }
    }

    /** Script / CSS / capture access to a tab: its site is in the host permissions, or the user opened the extension on it (activeTab). */
    private fun canAccess(w: WebExt, t: Tab): Boolean {
        val u = t.view?.url ?: t.url
        if (!u.startsWith("http") || ExtInstall.isStore(u)) return false
        return w.hostAllowed(u) || granted(w, t)
    }

    /** tabs.captureVisibleTab: the active tab's WebView drawn into a PNG / JPEG data URL. */
    private fun capture(c: Ctx, id: Int, w: WebExt, a: JSONArray) {
        val t = host?.extActive
        val v = t?.view
        if (t == null || v == null || v.width == 0 || !canAccess(w, t)) { reply(c, id, null, "Cannot access contents of the page."); return }
        val bmp = android.graphics.Bitmap.createBitmap(v.width, v.height, android.graphics.Bitmap.Config.ARGB_8888)
        v.draw(android.graphics.Canvas(bmp))
        val o = a.optJSONObject(0)
        val jpeg = o?.optString("format") == "jpeg"
        val q = o?.optInt("quality", 92)?.coerceIn(0, 100) ?: 92
        io.execute {
            val out = java.io.ByteArrayOutputStream()
            bmp.compress(if (jpeg) android.graphics.Bitmap.CompressFormat.JPEG else android.graphics.Bitmap.CompressFormat.PNG, q, out)
            bmp.recycle()
            reply(c, id, "data:image/${if (jpeg) "jpeg" else "png"};base64," + Base64.encodeToString(out.toByteArray(), Base64.NO_WRAP))
        }
    }

    private fun permits(w: WebExt, q: JSONObject?): Boolean {
        if (q == null) return true
        val ps = q.optJSONArray("permissions")?.let { WebExt.strings(it) } ?: emptyList()
        val os = q.optJSONArray("origins")?.let { WebExt.strings(it) } ?: emptyList()
        return ps.all { it in w.permissions } && os.all { o -> o in w.hosts || "<all_urls>" in w.hosts || w.hostAllowed(o.replace("*", "x")) }
    }

    // ------------------------------------------------------------ action state

    val badges = ConcurrentHashMap<String, String>()
    val popups = ConcurrentHashMap<String, String>()

    // ------------------------------------------------------------ storage

    private val stores = HashMap<String, JSONObject>()
    private val writes = HashSet<String>()
    /** Extensions that opened `storage.session` to content scripts (`setAccessLevel`); closed by default, like in Chrome. */
    private val sessionOpen: MutableSet<String> = ConcurrentHashMap.newKeySet()

    private fun storeFile(id: String, area: String) = File(Extensions.dataDir(app, id), "storage/$area.json")

    private fun storage(id: String, area: String): JSONObject {
        if (area !in setOf("local", "sync", "session")) throw IllegalArgumentException("Unknown storage area $area.")
        synchronized(stores) {
            return stores.getOrPut("$id/$area") {
                if (area == "session") JSONObject()
                else try { storeFile(id, area).takeIf { it.isFile }?.let { JSONObject(it.readText()) } ?: JSONObject() } catch (e: Exception) { JSONObject() }
            }
        }
    }

    private fun pick(s: JSONObject, q: Any?): JSONObject {
        val o = JSONObject()
        when (q) {
            null, JSONObject.NULL -> s.keys().forEach { o.put(it, s.get(it)) }
            is String -> if (s.has(q)) o.put(q, s.get(q))
            is JSONArray -> for (i in 0 until q.length()) q.optString(i).let { if (s.has(it)) o.put(it, s.get(it)) }
            is JSONObject -> q.keys().forEach { k -> o.put(k, if (s.has(k)) s.get(k) else q.get(k)) }
        }
        return o
    }

    private fun storageSet(id: String, area: String, items: JSONObject) {
        val s = storage(id, area)
        val ch = JSONObject()
        synchronized(s) {
            items.keys().forEach { k ->
                val nv = items.get(k)
                val ov = s.opt(k)
                if (ov?.toString() == nv.toString()) return@forEach
                ch.put(k, JSONObject().put("newValue", nv).apply { if (ov != null) put("oldValue", ov) })
                s.put(k, nv)
            }
        }
        changed(id, area, ch)
    }

    private fun storageRemove(id: String, area: String, keys: JSONArray) {
        val s = storage(id, area)
        val ch = JSONObject()
        synchronized(s) {
            for (i in 0 until keys.length()) { val k = keys.optString(i); s.opt(k)?.let { ch.put(k, JSONObject().put("oldValue", it)); s.remove(k) } }
        }
        changed(id, area, ch)
    }

    private fun storageClear(id: String, area: String) {
        val s = storage(id, area)
        val ch = JSONObject()
        synchronized(s) { s.keys().asSequence().toList().forEach { k -> ch.put(k, JSONObject().put("oldValue", s.get(k))); s.remove(k) } }
        changed(id, area, ch)
    }

    private fun changed(id: String, area: String, ch: JSONObject) {
        if (ch.length() == 0) return
        if (area != "session" && !incognito) {
            val key = "$id/$area"
            val first = synchronized(writes) { writes.add(key) }
            if (first) io.execute {
                Thread.sleep(300) // coalesce bursts of writes
                synchronized(writes) { writes.remove(key) }
                val s = storage(id, area)
                val text = synchronized(s) { s.toString() }
                val f = storeFile(id, area).apply { parentFile?.mkdirs() }
                val tmp = File(f.path + ".tmp")
                tmp.writeText(text)
                tmp.renameTo(f)
            }
        }
        val o = ev("storage", JSONArray().put(ch).put(area))
        receivers(id).filter { it.kind != CONTENT || area != "session" || id in sessionOpen }.forEach { deliver(it, o) }
    }

    /** Drops the in-memory storage of [id] (removed or replaced). */
    fun forget(id: String) {
        synchronized(stores) { stores.keys.removeAll { it.startsWith("$id/") } }
        sessionOpen.remove(id)
        grants.remove(id)
        stop(id)
        ExtDnr.forget(id)
    }

    // ------------------------------------------------------------ alarms

    private class Alarm(val ext: String, val name: String, var at: Long, val period: Double?) {
        lateinit var run: Runnable
        fun json(): JSONObject = JSONObject().put("name", name).put("scheduledTime", at.toDouble()).apply { if (period != null) put("periodInMinutes", period) }
    }

    private val alarms = ConcurrentHashMap<String, Alarm>()

    private fun alarmCreate(w: WebExt, name: String, info: JSONObject) {
        alarmClear(w.id, name)
        val now = System.currentTimeMillis()
        val period = if (info.has("periodInMinutes")) info.optDouble("periodInMinutes").coerceAtLeast(0.5) else null
        val at = when {
            info.has("when") -> info.optDouble("when").toLong()
            info.has("delayInMinutes") -> now + (info.optDouble("delayInMinutes").coerceAtLeast(0.5) * 60_000).toLong()
            period != null -> now + (period * 60_000).toLong()
            else -> now + 30_000
        }
        val al = Alarm(w.id, name, at, period)
        al.run = Runnable {
            if (alarms["${w.id}\u0000$name"] !== al) return@Runnable
            val o = ev("alarms.onAlarm", JSONArray().put(al.json()))
            if (al.period != null) { al.at = System.currentTimeMillis() + (al.period * 60_000).toLong(); main.postDelayed(al.run, (al.period * 60_000).toLong()) }
            else alarms.remove("${w.id}\u0000$name")
            web(w.id)?.let { bg(it) { c -> deliver(c, o) } }
        }
        alarms["${w.id}\u0000$name"] = al
        main.postDelayed(al.run, (at - now).coerceAtLeast(0))
    }

    private fun alarmClear(id: String, name: String): Boolean {
        val al = alarms.remove("$id\u0000$name") ?: return false
        main.removeCallbacks(al.run)
        return true
    }

    // ------------------------------------------------------------ fetch for extension pages

    /** A content script reads one of its extension's own files (the page's CSP would block the request). */
    private fun ownFile(c: Ctx, id: Int, w: WebExt, url: String) {
        val path = Uri.decode(url.removePrefix(w.origin).substringBefore('?').substringBefore('#'))
        val f = w.inside(path)
        if (f == null) {
            reply(c, id, JSONObject().put("status", 404).put("statusText", "Not Found").put("url", url).put("body", ""))
            return
        }
        val mime = WebExt.mime(path)
        val bytes = if (mime == "text/css") w.fixCss(f.readText()).toByteArray() else f.readBytes()
        reply(c, id, JSONObject().put("status", 200).put("statusText", "OK").put("url", url)
            .put("headers", JSONObject().put("content-type", mime)).put("body", Base64.encodeToString(bytes, Base64.NO_WRAP)))
    }

    /**
     * fetch / XMLHttpRequest from a background or extension page to another site. Sites in the host
     * permissions get no CORS check and the user's cookies, like Chrome. Other sites get a CORS check
     * for origin `chrome-extension://<id>` without cookies: a non-simple request needs a passing
     * preflight, a simple one needs Access-Control-Allow-Origin on the response. The request itself
     * carries no Origin header (Google APIs reject a foreign one, Chrome's own requests pass).
     */
    private fun proxyFetch(c: Ctx, id: Int, w: WebExt, a: JSONArray) {
        try {
            var url = a.getString(0)
            if (url.startsWith(w.origin)) { ownFile(c, id, w, url); return }
            var method = a.optString(1, "GET").uppercase()
            val headers = a.optJSONObject(2) ?: JSONObject()
            var body = if (a.isNull(3)) null else a.optString(3)
            val creds = a.optString(4) != "omit"
            val origin = "chrome-extension://${w.id}"
            var cors = !w.hostAllowed(url)
            val checked = if (cors) preflight(url, method, headers, origin) else null
            if (checked == false) { reply(c, id, null, "Failed to fetch"); return }
            val cm = CookieManager.getInstance()
            repeat(10) {
                val conn = URL(url).openConnection() as HttpURLConnection
                conn.instanceFollowRedirects = false
                conn.connectTimeout = 15000
                conn.readTimeout = 30000
                conn.requestMethod = method
                headers.keys().forEach { k -> conn.setRequestProperty(k, headers.optString(k)) }
                if (headers.optString("user-agent").isEmpty()) conn.setRequestProperty("User-Agent", ua)
                if (!cors && creds && !incognito) cm.getCookie(url)?.let { conn.setRequestProperty("Cookie", it) }
                if (body != null && method != "GET" && method != "HEAD") { conn.doOutput = true; conn.outputStream.use { it.write(body!!.toByteArray()) } }
                val code = conn.responseCode
                if (!cors && creds && !incognito) conn.headerFields["Set-Cookie"]?.forEach { cm.setCookie(url, it) }
                if (code in 301..308 && code != 304 && conn.getHeaderField("Location") != null) {
                    url = URL(URL(url), conn.getHeaderField("Location")).toString()
                    if (code == 303 || ((code == 301 || code == 302) && method == "POST")) { method = "GET"; body = null }
                    conn.disconnect()
                    cors = cors || !w.hostAllowed(url)
                    return@repeat
                }
                if (cors && checked != true && !allows(conn.getHeaderField("Access-Control-Allow-Origin"), origin)) { conn.disconnect(); reply(c, id, null, "Failed to fetch"); return }
                val stream = if (code >= 400) conn.errorStream else conn.inputStream
                val bytes = stream?.use { s -> s.readBytes() } ?: ByteArray(0)
                val h = JSONObject()
                conn.headerFields.forEach { (k, v) -> if (k != null && !k.equals("set-cookie", true)) h.put(k.lowercase(), v.joinToString(", ")) }
                conn.disconnect()
                reply(c, id, JSONObject().put("status", code).put("statusText", conn.responseMessage ?: "").put("headers", h).put("url", url)
                    .put("body", Base64.encodeToString(bytes, Base64.NO_WRAP)))
                return
            }
            reply(c, id, null, "Failed to fetch")
        } catch (e: Exception) {
            reply(c, id, null, "Failed to fetch")
        }
    }

    private fun allows(acao: String?, origin: String) = acao != null && (acao.trim() == "*" || acao.trim().equals(origin, true))

    private val SIMPLE_HEADERS = setOf("accept", "accept-language", "content-language", "content-type", "user-agent")
    private val SIMPLE_TYPES = setOf("application/x-www-form-urlencoded", "multipart/form-data", "text/plain")

    /** CORS preflight for a request to a site outside the host permissions: null = simple request (none sent), true = allowed. */
    private fun preflight(url: String, method: String, headers: JSONObject, origin: String): Boolean? {
        val custom = headers.keys().asSequence().map { it.lowercase() }.filter { it !in SIMPLE_HEADERS }.toList()
        val type = headers.keys().asSequence().firstOrNull { it.equals("content-type", true) }?.let { headers.optString(it).substringBefore(';').trim().lowercase() }
        if (method in setOf("GET", "HEAD", "POST") && custom.isEmpty() && (type == null || type in SIMPLE_TYPES)) return null
        val conn = URL(url).openConnection() as HttpURLConnection
        return try {
            conn.instanceFollowRedirects = false
            conn.connectTimeout = 15000
            conn.readTimeout = 15000
            conn.requestMethod = "OPTIONS"
            conn.setRequestProperty("Origin", origin)
            conn.setRequestProperty("Access-Control-Request-Method", method)
            val asked = custom + (if (type != null && type !in SIMPLE_TYPES) listOf("content-type") else emptyList())
            if (asked.isNotEmpty()) conn.setRequestProperty("Access-Control-Request-Headers", asked.joinToString(","))
            conn.responseCode in 200..299 && allows(conn.getHeaderField("Access-Control-Allow-Origin"), origin)
        } catch (e: Exception) {
            false
        } finally {
            conn.disconnect()
        }
    }

    private val ua: String by lazy { try { android.webkit.WebSettings.getDefaultUserAgent(app) } catch (e: Exception) { "Mozilla/5.0 (Linux; Android)" } }
}
