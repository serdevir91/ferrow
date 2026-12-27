package com.erdevirlabs.ferrow

import android.content.Context
import android.os.Handler
import android.os.Looper
import org.json.JSONArray
import org.json.JSONObject
import java.io.File
import java.util.concurrent.FutureTask

/**
 * The item stores of one profile for sync (docs/ARCHITECTURE.md "Sync items"): settings, site lists,
 * Chrome Web Store extensions, user scripts and the new tab page. The rules are in the Rust core; this
 * file only reads and writes the stores. Filter lists are app-wide, so only the default profile syncs them.
 */
object SyncPrefs {
    /** Synced as `android.<key>`, with the default value (its type decides how a value is written). */
    val SYNCED: Map<String, Any> = linkedMapOf(
        "addressTop" to false, "tabStrip" to true, "bottomBar" to false,
        "rowButtons" to Prefs.DEFAULT_ROW.joinToString(",") { it.name }, "barButtons" to Prefs.DEFAULT_BAR.joinToString(",") { it.name },
        "swipeTabs" to true, "engine" to Engine.GOOGLE.name, "homeUrl" to "", "textZoom" to 100, "darkenPages" to false,
        "desktopDefault" to false, "adblock" to true, "block3pCookies" to true, "restoreTabs" to true, "edgeForward" to true, "pullRefresh" to true,
        "shieldInAddress" to false, "videoPlayer" to true, "videoInline" to true, "strictPopups" to true, "pdfViewer" to true, "blockTapAds" to true, "newTabNext" to true,
        "savePasswords" to true, "saveCards" to true, "saveAddresses" to true, "dlConnections" to 4, "suggestions" to true, "remoteSuggestions" to true,
        "incognitoScreenshots" to false, "incognitoClose" to 0, "privateDownloads" to true, "autoUpdate" to true,
        "customSearch" to "", "httpsOnly" to false,
        // Tablets have their own bars (Prefs): these reach other tablets, phones only pass them on.
        "tabletAddressTop" to true, "tabletTabStrip" to true, "tabletBottomBar" to false,
        "tabletRowButtons" to Prefs.TABLET_ROW.joinToString(",") { it.name }, "tabletDesktopSites" to true,
    )
    /** Shared with the desktop as `common.<key>`. */
    val COMMON = mapOf("theme" to "dark", "accent" to "sky")
    /** Synced another way (site records): `allowSites`, `neverSaveSites`. */
    val AS_SITES = setOf("allowSites", "neverSaveSites")
    /** Never synced: this device's memory, tabs, update state, one-time questions. */
    val LOCAL = setOf("maxLive", "gestureTipShown", "defaultAsked", "lastUpdateCheck", "laterUpdate", "laterUpdateAt", "engineCheckAt", "engineLatest", "engineSeen",
        "session", "active", "tabs", "askedStorage", "askedNotify", "sitePlayers", "incognitoLock", "tabletTabs")

    fun hex(color: Int) = "#%06X".format(color and 0xFFFFFF)

    /** The accent name nearest to a `#RRGGBB` colour. */
    fun accentOf(hex: String): String? {
        val c = hex.removePrefix("#").takeIf { it.length == 6 }?.toIntOrNull(16) ?: return null
        fun d(a: Int) = listOf(16, 8, 0).sumOf { s -> ((a shr s and 0xFF) - (c shr s and 0xFF)).let { it * it } }
        return Palette.ACCENTS.minByOrNull { d(it.value) }?.key
    }

    /** Pref values as setting items `{kind,id,data,default}`. */
    fun items(sp: Map<String, *>, out: JSONArray) {
        fun item(id: String, v: Any?, def: Any) = out.put(JSONObject().put("kind", SyncKinds.SETTING).put("id", id)
            .put("data", JSONObject().put("value", v ?: def)).put("default", v == null || v == def))
        item("common.theme", sp["theme"], "dark")
        val accent = (sp["accent"] as? String)?.takeIf { it in Palette.ACCENTS } ?: "sky"
        item("common.accent", hex(Palette.ACCENTS.getValue(accent)), hex(Palette.ACCENTS.getValue("sky")))
        for ((k, def) in SYNCED) item("android.$k", sp[k]?.takeIf { it::class == def::class }, def)
    }

    /** Addresses from sync or a backup file are opened later without a question: only what the settings screen accepts too. */
    private fun valid(key: String, v: String): Boolean = v.isEmpty() || when (key) {
        "homeUrl" -> WebRules.isWeb(v)
        "customSearch" -> WebRules.searchTemplate(v) == v
        else -> true
    }

    /** One setting of a Ferrow backup file (pref name, not record id). Same rules as sync; false = ignored. */
    fun restore(ed: android.content.SharedPreferences.Editor, key: String, v: Any?): Boolean = when (key) {
        "theme" -> apply(ed, "common.theme", v)
        "accent" -> (v as? String)?.takeIf { it in Palette.ACCENTS }?.let { ed.putString("accent", it); true } ?: false
        else -> apply(ed, "android.$key", v)
    }

    /** Writes one setting record; false = not a pref Ferrow for Android has. */
    fun apply(ed: android.content.SharedPreferences.Editor, id: String, v: Any?): Boolean {
        when {
            id == "common.theme" -> (v as? String)?.takeIf { it in setOf("system", "light", "dark", "black") }?.let { ed.putString("theme", it) } ?: return false
            id == "common.accent" -> accentOf(v as? String ?: return false)?.let { ed.putString("accent", it) } ?: return false
            id.startsWith("android.") -> {
                val k = id.removePrefix("android.")
                when (val def = SYNCED[k] ?: return false) {
                    is Boolean -> ed.putBoolean(k, v as? Boolean ?: return false)
                    is Int -> ed.putInt(k, ((v as? Number)?.toInt() ?: return false).let { if (k == "textZoom") it.coerceIn(50, 300) else if (k == "dlConnections") it.coerceIn(1, 8) else it })
                    is String -> ed.putString(k, (v as? String)?.take(4000)?.takeIf { valid(k, it) } ?: return false)
                    else -> return false
                }
            }
            else -> return false
        }
        return true
    }
}

/** [SyncLocal]'s item part for [AndroidLocal]. Blocking; never on the main thread (the new tab page is read there). */
class AndroidItems(private val ctx: Context) {
    private val main = Handler(Looper.getMainLooper())
    private val sp get() = ctx.getSharedPreferences(Profile.name("ferrow"), Context.MODE_PRIVATE)

    private fun <T> onMain(f: () -> T): T = if (Looper.myLooper() == Looper.getMainLooper()) f() else FutureTask(f).also { main.post(it) }.get()

    fun itemsOf(kinds: List<String>): JSONObject {
        val out = JSONArray()
        val o = JSONObject().put("items", out)
        fun item(kind: String, id: String, data: JSONObject) = out.put(JSONObject().put("kind", kind).put("id", id).put("data", data))
        if (SyncKinds.SETTING in kinds) {
            SyncPrefs.items(sp.all, out)
            if (Profile.isDefault) out.put(JSONObject().put("kind", SyncKinds.SETTING).put("id", "android.myFilters")
                .put("data", JSONObject().put("value", Filters.myFilters(ctx))).put("default", Filters.myFilters(ctx).isEmpty()))
        }
        if (SyncKinds.SITE in kinds) {
            val p = Prefs(ctx)
            p.allowSites.sorted().forEach { item(SyncKinds.SITE, "allow:$it", JSONObject()) }
            p.neverSaveSites.sorted().forEach { item(SyncKinds.SITE, "neverpw:$it", JSONObject()) }
            if (Profile.isDefault) Filters.customLists(ctx).forEach { item(SyncKinds.SITE, "list:$it", JSONObject()) }
        }
        val exts = if (SyncKinds.EXTENSION in kinds || SyncKinds.SCRIPT in kinds) Extensions.readAll(ctx) else emptyList()
        if (SyncKinds.EXTENSION in kinds) exts.filter { it.type == "chrome" && it.storeId.isNotEmpty() }.forEach { item(SyncKinds.EXTENSION, it.storeId, JSONObject().put("name", it.name)) }
        if (SyncKinds.SCRIPT in kinds) exts.filter { it.type == "userscript" }.forEach { item(SyncKinds.SCRIPT, it.id, script(it)) }
        if (SyncKinds.HOME in kinds) o.put("home", onMain {
            val l = HomeStore.layout(ctx)
            val img = l.optJSONObject("bg")?.optJSONObject("image")
            val pic = if (img != null && HomeStore.picture(ctx).isFile)
                JSONObject().put("preview", img.opt("preview")).put("color", img.opt("color")).put("lo", img.opt("lo")).put("hi", img.opt("hi")) else JSONObject.NULL
            val todos = JSONArray().apply { HomeStore.todos(ctx).forEach { put(JSONObject().put("id", it.id).put("text", it.text).put("done", it.done)) } }
            JSONObject().put("layout", JSONObject(l.toString())).put("default", HomeModel.default()).put("todos", todos).put("picture", pic)
        })
        return o
    }

    private fun script(e: Extensions.Ext) = JSONObject().put("name", e.name).put("version", e.version).put("description", e.description)
        .put("author", e.author).put("source", e.source).put("homepage", e.homepage)
        .put("parts", JSONArray().apply { e.parts.forEach { p ->
            put(JSONObject().put("matches", JSONArray(p.matches)).put("excludeMatches", JSONArray(p.excludeMatches)).put("includes", JSONArray(p.includes))
                .put("excludes", JSONArray(p.excludes)).put("runAt", p.runAt).put("js", p.js).put("css", p.css))
        } })

    private fun strings(a: JSONArray?) = if (a == null) emptyList() else (0 until a.length()).map { a.optString(it) }

    fun applyItems(records: List<SyncRecord>, home: JSONObject?) {
        Sync.quiet {
            val ed = sp.edit()
            val p = Prefs(ctx)
            val allow = p.allowSites.toMutableSet(); val never = p.neverSaveSites.toMutableSet()
            var sites = false
            for (r in records) {
                val d = r.data as? JSONObject
                when (r.kind) {
                    SyncKinds.SETTING -> if (!r.deleted) {
                        if (r.id == "android.myFilters") { if (Profile.isDefault) d?.optString("value")?.let { if (it != Filters.myFilters(ctx)) Filters.setMyFilters(ctx, it) } }
                        else SyncPrefs.apply(ed, r.id, d?.opt("value"))
                    }
                    SyncKinds.SITE -> {
                        val (k, v) = r.id.substringBefore(':') to r.id.substringAfter(':')
                        if (v.isEmpty() || v.length > 2000) continue
                        when (k) {
                            "allow" -> { sites = true; if (r.deleted) allow.remove(v) else allow.add(v) }
                            "neverpw" -> { sites = true; if (r.deleted) never.remove(v) else never.add(v) }
                            "list" -> if (Profile.isDefault && WebRules.isHttps(v)) {
                                if (r.deleted) { if (v in Filters.customLists(ctx)) Filters.removeCustomList(ctx, v) }
                                else if (v !in Filters.customLists(ctx)) Filters.addCustomList(ctx, v) {}
                            }
                        }
                    }
                    SyncKinds.SCRIPT -> applyScript(r)
                }
            }
            if (sites) { ed.putStringSet("allowSites", allow); ed.putStringSet("neverSaveSites", never) }
            ed.commit()
            if (home != null || records.any { it.kind == SyncKinds.HOME && it.id == SyncRun.PICTURE }) onMain { applyHome(records, home) }
        }
        // Open screens re-read prefs and the new tab page (settings-only applies too).
        if (records.isNotEmpty()) Sync.itemsApplied++
    }

    /** A script from another device arrives turned off: code that runs on every page needs the user's OK on each device. */
    private fun applyScript(r: SyncRecord) {
        val e = Extensions.readAll(ctx).firstOrNull { it.id == r.id }
        if (r.deleted) { if (e != null && e.type == "userscript") onMain { Extensions.remove(ctx, e) }; return }
        val d = r.data as? JSONObject ?: return
        val pa = d.optJSONArray("parts") ?: return
        val parts = (0 until pa.length()).mapNotNull { pa.optJSONObject(it) }.map { p ->
            Extensions.Part(strings(p.optJSONArray("matches")), strings(p.optJSONArray("excludeMatches")), strings(p.optJSONArray("includes")),
                strings(p.optJSONArray("excludes")), p.optString("runAt", "end").takeIf { it in setOf("start", "end", "idle") } ?: "end", p.optString("js"), p.optString("css"))
        }
        if (e != null && (e.type != "userscript" || e.parts.map { it.js + it.css } == parts.map { it.js + it.css })) return
        val name = d.optString("name").ifBlank { "User script" }.take(200)
        onMain {
            Extensions.save(ctx, Extensions.Ext(r.id, name, d.optString("version"), d.optString("description"), d.optString("author"), "userscript",
                d.optString("source"), d.optString("homepage"), System.currentTimeMillis(), false, false, parts,
                "Came from another device through sync. Turn it on to run it here."))
        }
    }

    private fun applyHome(records: List<SyncRecord>, home: JSONObject?) {
        var layout = home?.optJSONObject("layout") ?: HomeStore.layout(ctx)
        val pic = records.firstOrNull { it.kind == SyncKinds.HOME && it.id == SyncRun.PICTURE }
        val inFile = pictureFile()
        if (pic != null && pic.deleted) {
            HomeStore.picture(ctx).delete()
            layout.optJSONObject("bg")?.remove("image")
        } else if (pic != null && inFile.isFile) {
            val d = pic.data as? JSONObject ?: JSONObject()
            if (inFile.renameTo(HomeStore.picture(ctx))) layout.optJSONObject("bg")?.put("image", JSONObject().put("rev", System.currentTimeMillis() / 1000)
                .put("color", d.opt("color")).put("lo", d.opt("lo")).put("hi", d.opt("hi")).put("preview", d.opt("preview")))
        } else layout.optJSONObject("bg")?.let { b -> HomeStore.layout(ctx).optJSONObject("bg")?.optJSONObject("image")?.let { b.put("image", it) } }
        layout = HomeStore.save(ctx, layout)
        home?.optJSONArray("todos")?.let { a ->
            val list = HomeStore.todos(ctx)
            var next = (list.maxOfOrNull { it.id } ?: 0) + 1
            HomeStore.saveTodos(ctx, (0 until a.length()).mapNotNull { a.optJSONObject(it) }.mapNotNull { t ->
                HomeModel.text(t.opt("text"), 500).takeIf { it.isNotEmpty() }?.let { HomeStore.Todo(if (t.has("id")) t.optLong("id") else next++, it, t.optBoolean("done")) }
            })
        }
    }

    fun picture(): ByteArray? = HomeStore.picture(ctx).takeIf { it.isFile && it.length() <= SyncRun.MAX_PICTURE }?.readBytes()

    private fun pictureFile() = File(Profile.files(ctx), "sync_picture_in.jpg")
    fun pictureIn(bytes: ByteArray) { pictureFile().writeBytes(bytes) }

    fun state(): String = Sync.prefs(ctx).getString("items", "{}") ?: "{}"
    fun saveState(s: String) { Sync.prefs(ctx).edit().putString("items", s).apply() }
}
