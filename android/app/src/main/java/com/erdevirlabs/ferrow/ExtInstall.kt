package com.erdevirlabs.ferrow

import android.content.Context
import android.graphics.Bitmap
import android.graphics.BitmapFactory
import android.os.Handler
import android.os.Looper
import android.util.Log
import android.webkit.WebView
import android.widget.ImageView
import android.widget.LinearLayout
import org.json.JSONObject
import java.io.File

/**
 * Installing Chrome extensions: the "Add to Ferrow" button on Chrome Web Store pages ([storeScript]),
 * Web Store links, .crx / .zip files, and the daily update check of Web Store extensions ([dailyCheck]).
 * A package is unpacked by the Rust core (`Native.crxUnpack`) into `extensions/.staging/<id>` and only
 * moved to `extensions/<id>/pkg` when the user confirms, so a cancelled update never touches the
 * installed copy. Extension data (meta.json, storage/) sits next to `pkg/` and survives updates.
 */
object ExtInstall {
    private val main = Handler(Looper.getMainLooper())

    /** A Chrome Web Store page (https, by host): extensions never run there, like in Chrome. */
    fun isStore(url: String): Boolean {
        val u = try { android.net.Uri.parse(url) } catch (e: Exception) { return false }
        if (u.scheme != "https") return false
        return u.host == "chromewebstore.google.com" || (u.host == "chrome.google.com" && u.path.orEmpty().startsWith("/webstore"))
    }

    /** Web Store id in a chromewebstore.google.com / chrome.google.com/webstore detail URL. */
    fun storeId(url: String): String? {
        if (!isStore(url)) return null
        val path = android.net.Uri.parse(url).path ?: return null
        return Regex("/detail/(?:[^/]+/)?([a-p]{32})(?:/|$)").find(path)?.groupValues?.get(1)
    }

    fun crxUrl(id: String) = "https://clients2.google.com/service/update2/crx?response=redirect&prodversion=${EngineUpdate.major}.0.0.0&acceptformat=crx2,crx3&x=id%3D$id%26uc"

    class Staged(val id: String, val dir: File, val web: WebExt, val source: String, val storeId: String)

    /** Unpacks [bytes] into a staging folder ([root] = which one). Throws with a user-readable message. */
    private fun stage(ctx: Context, bytes: ByteArray, store: String, source: String, root: String = ".staging"): Staged {
        val r = File(Extensions.root(ctx), root)
        r.deleteRecursively()
        r.mkdirs()
        val o = JSONObject(Native.crxUnpack(bytes, store, r.path))
        if (o.has("error")) throw IllegalArgumentException(o.getString("error"))
        val id = o.getString("id")
        val dir = File(o.getString("dir"))
        val w = try { WebExt(id, dir) } catch (e: Exception) { throw IllegalArgumentException("manifest.json is not valid.") }
        return Staged(id, dir, w, source, store)
    }

    // ------------------------------------------------------------ entry points (UI thread)

    /** "Add to Ferrow" on a Web Store page, or a Web Store link. */
    fun fromStore(ui: Ui, id: String, done: (() -> Unit)? = null) {
        Notice.show(ui.ctx, ui, "Downloading extension…")
        Thread {
            val r = runCatching { stage(ui.ctx, Extensions.download(crxUrl(id)), id, "https://chromewebstore.google.com/detail/$id") }
            main.post { if (!ui.ctx.isFinishing) handle(ui, r, done) }
        }.start()
    }

    /** Link from the extensions screen: Web Store page, .crx / .zip, or a user script. */
    fun fromUrl(ui: Ui, url: String, done: () -> Unit) {
        storeId(url)?.let { fromStore(ui, it, done); return }
        Notice.show(ui.ctx, ui, "Downloading…")
        Thread {
            val r = runCatching {
                val b = Extensions.download(url)
                if (Extensions.isPackage(b)) stage(ui.ctx, b, "", url) else Extensions.parse(b, url)
            }
            main.post { if (!ui.ctx.isFinishing) handle(ui, r, done) }
        }.start()
    }

    /** A picked file. */
    fun fromBytes(ui: Ui, bytes: ByteArray, name: String, done: () -> Unit) {
        Thread {
            val r = runCatching { if (Extensions.isPackage(bytes)) stage(ui.ctx, bytes, "", name) else Extensions.parse(bytes, name) }
            main.post { if (!ui.ctx.isFinishing) handle(ui, r, done) }
        }.start()
    }

    private fun handle(ui: Ui, r: Result<Any>, done: (() -> Unit)?) {
        Notice.of(ui.ctx, ui).hide()
        r.onSuccess {
            when (it) {
                is Staged -> confirm(ui, it) { done?.invoke() }
                is Extensions.Ext -> ExtensionsActivity.confirm(ui.ctx, ui, it) { done?.invoke() }
            }
        }
        r.onFailure { ui.dialog().setTitle("Cannot install").setMessage(it.message ?: "Download failed").setPositiveButton("OK", null).show() }
    }

    // ------------------------------------------------------------ confirm sheet

    fun iconOf(w: WebExt, size: Int = 64): Bitmap? = try {
        w.icon(size)?.let { w.inside(it) }?.let { BitmapFactory.decodeFile(it.path) }
    } catch (e: Exception) { null }

    fun levelColor(l: WebExt.Level) = when (l) { WebExt.Level.YES -> 0xFF22C55E.toInt(); WebExt.Level.PART -> 0xFFF59E0B.toInt(); WebExt.Level.NO -> 0xFFEF4444.toInt() }

    /** Header row: icon, name, version line. */
    fun header(sh: Sheet, w: WebExt, line: String) {
        val ui = sh.ui
        val icon = ImageView(ui.ctx).apply {
            val b = iconOf(w)
            if (b != null) setImageBitmap(b) else { setImageResource(R.drawable.ic_extension); imageTintList = android.content.res.ColorStateList.valueOf(ui.pal.accent) }
        }
        val texts = LinearLayout(ui.ctx).apply {
            orientation = LinearLayout.VERTICAL
            addView(ui.text(w.name, 17f, ui.pal.fg, bold = true).apply { maxLines = 2 })
            addView(ui.text(line, 13f, ui.pal.dim))
        }
        sh.body.addView(ui.row(icon, texts).apply {
            icon.layoutParams = LinearLayout.LayoutParams(ui.dp(44), ui.dp(44))
            texts.layoutParams = LinearLayout.LayoutParams(0, -2, 1f).apply { marginStart = ui.dp(14) }
            setPadding(0, 0, 0, ui.dp(10))
        })
    }

    /** Sites in host permissions and content-script matches, shortened. */
    fun siteSummary(w: WebExt): List<String> {
        val all = (w.hosts + w.sites).distinct()
        if (all.any { it == "<all_urls>" || it == "*://*/*" || it == "http://*/*" || it == "https://*/*" }) return listOf("All sites")
        return all.map { it.replace(Regex("^\\*://|^https?://"), "").trimEnd('*', '/') }
    }

    /** Fills [sh] with what the extension can do and what works in Ferrow. */
    fun describe(sh: Sheet, w: WebExt) {
        val ui = sh.ui
        val lvl = w.level()
        sh.body.addView(ui.text("Works in Ferrow: ${lvl.label}", 14f, levelColor(lvl), bold = true).apply {
            background = ui.round(ui.tint(levelColor(lvl), 0x26), 8)
            setPadding(ui.dp(12), ui.dp(8), ui.dp(12), ui.dp(8))
        }, LinearLayout.LayoutParams(-2, -2))
        if (w.description.isNotBlank()) sh.note(w.description, ui.pal.fg)
        val sites = siteSummary(w)
        if (sites.isNotEmpty()) {
            sh.label("Can read and change")
            sh.note(sites.take(8).joinToString("\n") + if (sites.size > 8) "\n+${sites.size - 8} more" else "")
        }
        sh.label("What works in Ferrow")
        val feats = w.features()
        if (feats.isEmpty()) sh.note("Nothing this extension does can run on Android.")
        for (f in feats) {
            val row = LinearLayout(ui.ctx).apply {
                orientation = LinearLayout.VERTICAL
                setPadding(0, ui.dp(6), 0, ui.dp(6))
                addView(ui.row(ui.text(f.name, 14f, ui.pal.fg).apply { layoutParams = LinearLayout.LayoutParams(0, -2, 1f) },
                    ui.text(f.level.label, 13f, levelColor(f.level), bold = true)))
                if (f.note.isNotBlank()) addView(ui.text(f.note, 12.5f, ui.pal.dim))
            }
            sh.body.addView(row)
        }
    }

    private fun confirm(ui: Ui, s: Staged, done: () -> Unit) {
        val w = s.web
        val old = Extensions.list.firstOrNull { it.id == s.id }
        val sh = Sheet(ui)
        header(sh, w, listOfNotNull("Chrome extension", w.version.takeIf { it.isNotBlank() }?.let { "v$it" },
            old?.let { "installed v${it.version}" }).joinToString(" · "))
        describe(sh, w)
        sh.note("Install only extensions you trust: they can read and change the pages they run on. Extensions are per profile and off in incognito unless you allow them.")
        var installed = false
        sh.guardTouches()
        sh.button(if (old != null) "Update" else "Install", primary = true) {
            installed = true
            sh.dismiss()
            try {
                commit(ui.ctx, s)
                Notice.show(ui.ctx, ui, "${w.name} ${if (old != null) "updated" else "added to Ferrow"}")
                done()
            } catch (e: Exception) {
                ui.dialog().setTitle("Cannot install").setMessage(e.message ?: "Error").setPositiveButton("OK", null).show()
            }
        }
        sh.button("Cancel") { sh.dismiss() }
        sh.onDismiss = { if (!installed) s.dir.parentFile?.deleteRecursively() }
        sh.show()
    }

    /** Moves a staged package into place and writes meta.json (flags, storage and statistics of an older copy are kept). */
    fun commit(ctx: Context, s: Staged) {
        val d = Extensions.dataDir(ctx, s.id).apply { mkdirs() }
        val metaFile = File(d, "meta.json")
        val old = if (metaFile.isFile) try { JSONObject(metaFile.readText()) } catch (e: Exception) { null } else null
        if (old != null && old.optString("type") != "chrome") {
            // An install from before the runtime (content scripts only): start clean.
            d.listFiles()?.forEach { if (it.name != "storage") it.deleteRecursively() }
        }
        val pkg = File(d, "pkg")
        val prev = File(d, "pkg.old")
        prev.deleteRecursively()
        if (pkg.exists() && !pkg.renameTo(prev)) throw IllegalStateException("Cannot replace the old version.")
        if (!s.dir.renameTo(pkg)) { prev.renameTo(pkg); throw IllegalStateException("Cannot move the extension into place.") }
        prev.deleteRecursively()
        s.dir.parentFile?.deleteRecursively()
        val w = WebExt(s.id, pkg)
        val m = (if (old?.optString("type") == "chrome") old else JSONObject().put("enabled", true).put("incognito", false).put("installed", System.currentTimeMillis()))
        val oldVersion = old?.optString("version").orEmpty()
        m.put("id", s.id).put("type", "chrome").put("name", w.name).put("version", w.version).put("description", w.description)
            .put("author", w.manifest.optString("author")).put("homepage", w.manifest.optString("homepage_url"))
            .put("source", s.source).put("storeId", s.storeId.ifEmpty { old?.optString("storeId").orEmpty() })
            .put("installReason", if (old?.optString("type") == "chrome") "update" else "install").put("previousVersion", oldVersion)
            .put("warning", if (w.level() == WebExt.Level.YES) "" else "Some features of this extension do not work in Ferrow.")
        m.remove("pendingUpdate")
        m.remove("apis")
        val tmp = File(d, "meta.json.tmp")
        tmp.writeText(m.toString())
        tmp.renameTo(metaFile)
        ExtRuntime.forget(s.id)
        Extensions.load(ctx)
        ExtRuntime.wake(s.id)
    }

    // ------------------------------------------------------------ updates

    /** At most once a day: newer versions of Web Store extensions. Same permissions = installed at once; more = waits for the user. */
    fun dailyCheck(ctx: Context) {
        if (Profile.incognitoProcess) return
        val app = ctx.applicationContext
        val stamp = File(Extensions.root(app), ".update_check")
        if (System.currentTimeMillis() - stamp.lastModified() < 24 * 3600_000L) return
        if (Extensions.list.none { it.type == "chrome" && it.storeId.isNotEmpty() }) return
        stamp.writeText(System.currentTimeMillis().toString())
        stamp.setLastModified(System.currentTimeMillis())
        Thread { checkAll(app) }.start()
    }

    /** Checks every Web Store extension now (blocking). Returns how many were updated. */
    fun checkAll(ctx: Context): Int {
        var n = 0
        for (e in Extensions.list.filter { it.type == "chrome" && it.storeId.isNotEmpty() }) {
            try {
                val xml = String(Extensions.download("https://clients2.google.com/service/update2/crx?prodversion=${EngineUpdate.major}.0.0.0&acceptformat=crx2,crx3&x=id%3D${e.storeId}%26v%3D${e.version}%26uc"))
                val codebase = Regex("codebase=\"([^\"]+)\"").find(xml)?.groupValues?.get(1) ?: continue
                val version = Regex("<updatecheck[^>]*\\sversion=\"([^\"]+)\"").find(xml)?.groupValues?.get(1) ?: continue
                if (!newer(version, e.version)) continue
                val s = stage(ctx, Extensions.download(codebase.replace("&amp;", "&").replace(Regex("^http://"), "https://")), e.storeId, e.source, ".staging-update")
                val old = e.web
                val grows = old == null || !(old.permissions.containsAll(s.web.permissions) && old.hosts.containsAll(s.web.hosts) && old.sites.containsAll(s.web.sites))
                if (grows) {
                    Extensions.setMeta(ctx, e.id) { it.put("pendingUpdate", s.web.version) }
                    s.dir.parentFile?.deleteRecursively()
                } else {
                    main.post { try { commit(ctx, s) } catch (x: Exception) { Log.w(MainActivity.TAG, "update ${e.id}: ${x.message}") } }
                    n++
                }
            } catch (x: Exception) {
                Log.w(MainActivity.TAG, "update check ${e.id}: ${x.message}")
            }
        }
        return n
    }

    private fun newer(a: String, b: String): Boolean {
        val x = a.split('.').map { it.toIntOrNull() ?: 0 }
        val y = b.split('.').map { it.toIntOrNull() ?: 0 }
        for (i in 0 until maxOf(x.size, y.size)) {
            val p = x.getOrElse(i) { 0 }; val q = y.getOrElse(i) { 0 }
            if (p != q) return p > q
        }
        return false
    }

    // ------------------------------------------------------------ Web Store page button

    /**
     * Script for Chrome Web Store pages: an "Add to Ferrow" button (in the store's button spot, else a floating pill).
     * The store keeps the views the user left in the page, hidden: only what can be seen counts. Google's "get Chrome"
     * card and the line "switch to Chrome to install" are hidden: the first covers the page on a phone, the second is not true here.
     */
    fun storeScript(url: String): String? {
        return if (isStore(url)) STORE_JS else null
    }

    private val STORE_JS = """(function(){if(window.__ferrowStore)return;window.__ferrowStore=1;
var B=window.__ferrowExt;if(!B||!B.storeInstall)return;
function cur(){var m=location.pathname.match(/\/detail\/(?:[^\/]+\/)?([a-p]{32})(?:[\/?#]|$)/);return m&&m[1]}
function make(pill,t){var b=document.createElement('button');b.type='button';b.setAttribute('data-ferrow','1');
b.textContent='Add to Ferrow';
b.style.cssText='background:#38BDF8;color:#06202F;border:0;border-radius:10px;font:600 14px/1.2 system-ui,sans-serif;padding:10px 18px;cursor:pointer;'+(pill?'position:fixed;left:50%;bottom:20px;transform:translateX(-50%);z-index:2147483647;box-shadow:0 4px 16px rgba(0,0,0,.35);padding:13px 24px;font-size:15px;':'');
if(t){b.style.width=t.offsetWidth+'px';b.style.minHeight=t.offsetHeight+'px';b.style.fontSize='16px'}
b.addEventListener('click',function(e){e.preventDefault();e.stopPropagation();B.storeInstall()},true);return b}
var hidden=[],last=null;
function clear(){[].forEach.call(document.querySelectorAll('[data-ferrow]'),function(x){x.remove()});hidden.forEach(function(x){x.style.display=x.__fxd||''});hidden=[]}
function seen(x){return x.getClientRects().length>0}
function notice(){var h=[].filter.call(document.querySelectorAll('h1'),seen)[0];if(!h)return;
[].forEach.call(document.querySelectorAll('main button'),function(x){if(!seen(x)||!/chrome/i.test(x.textContent)||!(h.compareDocumentPosition(x)&Node.DOCUMENT_POSITION_PRECEDING))return;
var e=x;while(e.parentElement&&!e.parentElement.contains(h)&&e.parentElement.textContent.length<200)e=e.parentElement;e.style.display='none'})}
function place(){notice();var id=cur();if(id!==last){clear();last=id}if(!id)return;
var old=document.querySelector('[data-ferrow]');if(old&&seen(old)&&!old.__pill)return;
var h=[].filter.call(document.querySelectorAll('h1'),seen)[0];
var c=[].filter.call(document.querySelectorAll('button'),function(x){var t=(x.textContent||'').trim();if(!t||t.length>40||!seen(x)||x.hasAttribute('data-ferrow')||x.closest('header'))return false;
if(h&&!(h.compareDocumentPosition(x)&Node.DOCUMENT_POSITION_FOLLOWING))return false;return /chrome|desktop/i.test(t)||x.offsetWidth>innerWidth*0.45});
if(c.length){clear();var t=c[0];t.__fxd=t.style.display;t.parentNode.insertBefore(make(false,t),t);t.style.display='none';hidden.push(t);return}
if(old&&seen(old))return;clear();
if(document.body){var n=make(true);n.__pill=1;document.body.appendChild(n)}}
var st=document.createElement('style');st.textContent='div:has(>iframe[name=callout]){display:none!important}';document.documentElement.appendChild(st);
place();setInterval(place,700)})();"""
}
