package com.erdevirlabs.ferrow

import org.json.JSONArray
import org.json.JSONObject
import org.junit.AfterClass
import org.junit.Assert.assertEquals
import org.junit.Assert.assertFalse
import org.junit.Assert.assertNull
import org.junit.Assert.assertTrue
import org.junit.Assume.assumeTrue
import org.junit.BeforeClass
import org.junit.Test
import java.io.File
import java.net.HttpURLConnection
import java.net.URL

/** A device with in-memory stores, the same rules as `AndroidLocal`. */
class MemDevice(val me: String, val name: String = me) : SyncLocal, SyncShadowStore {
    class Login(val password: String, val created: Long, val changed: Long)
    class Note(val text: String, val time: Long)

    val bookmarks = LinkedHashMap<String, Pair<String, Long>>()
    val history = LinkedHashMap<String, Triple<String, Int, Long>>()
    val notes = LinkedHashMap<Long, Note>()
    val logins = LinkedHashMap<Pair<String, String>, Login>()
    val tabs = LinkedHashMap<Long, Pair<String, String>>()
    var shadowRows: Map<String, SyncShadow> = emptyMap()
    var kinds = SyncKinds.KNOWN
    var passphrase: String? = null
    var lastUpload: String? = null
    var nextNote = 1L
    /** Like ShadowDb.noteids: sync id -> local id of notes from other devices, kept across sign-out. */
    val noteIds = HashMap<String, String>()

    // Item stores (new tab page, settings): the same core calls as AndroidLocal, prefs in a map.
    var layout: JSONObject = HomeModel.default()
    var todos = JSONArray()
    val prefs = HashMap<String, Any?>()
    var items = "{}"

    override fun itemsOf(kinds: List<String>): JSONObject {
        val out = JSONArray()
        val o = JSONObject().put("items", out)
        if (SyncKinds.SETTING in kinds) SyncPrefs.items(prefs, out)
        if (SyncKinds.HOME in kinds) o.put("home", JSONObject().put("layout", JSONObject(layout.toString())).put("default", HomeModel.default())
            .put("todos", JSONArray(todos.toString())).put("picture", JSONObject.NULL))
        return o
    }

    override fun applyItems(records: List<SyncRecord>, home: JSONObject?) {
        val ed = MapEditor(prefs)
        records.filter { it.kind == SyncKinds.SETTING && !it.deleted }.forEach { SyncPrefs.apply(ed, it.id, (it.data as? JSONObject)?.opt("value")) }
        if (home != null) { layout = HomeModel.sanitize(home.getJSONObject("layout")); todos = home.getJSONArray("todos") }
    }

    // Cards and addresses, as AndroidLocal keeps them.
    val forms = LinkedHashMap<String, Forms.Form>()
    var formsHave = emptySet<String>()
    var reseal = false
    var locked = 0
    fun card(id: String, number: String, changed: Long) = Forms.Form("card", id, mapOf("number" to number, "month" to "8", "year" to "2031"), 1, changed).also { forms[it.key] = it }

    override fun sealed(): JSONObject = JSONObject().put("local", JSONArray(forms.values.map { it.json() })).put("have", JSONArray(formsHave)).put("reseal", reseal)
    override fun applySealed(settled: JSONObject, before: JSONArray) {
        HomeModel.objects(settled.get("put")).forEach { o -> Forms.Form.of(o).let { forms[it.key] = it } }
        HomeModel.objects(settled.get("delete")).forEach { forms.remove(it.getString("kind") + "\n" + it.getString("id")) }
        formsHave = settled.getJSONArray("have").let { h -> (0 until h.length()).map { h.getString(it) }.toSet() }
        locked = settled.getInt("locked"); reseal = false
    }

    override fun itemState() = items
    override fun saveItemState(s: String) { items = s }

    fun links() = HomeModel.objects(layout.opt("shortcuts")).map { it.getString("url") }

    override fun load() = shadowRows
    override fun replace(rows: Collection<SyncShadow>) { shadowRows = rows.associateBy { it.key } }

    override fun items(kinds: Set<String>, me: String, pwKey: ByteArray?, historySince: Long): List<SyncItem> {
        val out = ArrayList<SyncItem>()
        if (SyncKinds.BOOKMARK in kinds) bookmarks.forEach { (u, v) -> out.add(SyncItem(SyncKinds.BOOKMARK, u, u, JSONObject().put("url", u).put("title", v.first).put("created", v.second), v.second, 0)) }
        if (SyncKinds.HISTORY in kinds) history.filter { it.value.third >= historySince }.forEach { (u, v) -> out.add(SyncItem(SyncKinds.HISTORY, u, u, JSONObject().put("url", u).put("title", v.first).put("visits", v.second).put("last", v.third), v.third, v.third)) }
        if (SyncKinds.NOTE in kinds) {
            val ids = noteIds.entries.associate { (sid, lid) -> lid to sid }
            notes.forEach { (id, n) -> out.add(SyncItem(SyncKinds.NOTE, ids[id.toString()] ?: "$me-$id", id.toString(), JSONObject().put("text", n.text).put("url", "").put("title", "").put("time", n.time), n.time, n.time)) }
        }
        if (SyncKinds.PASSWORD in kinds && pwKey != null) logins.forEach { (k, l) ->
            val f = JSONObject().put("origin", k.first).put("username", k.second).put("password", l.password).put("created", l.created).put("changed", l.changed)
            out.add(SyncItem(SyncKinds.PASSWORD, SyncIds.passwordId(pwKey, k.first, k.second), "${k.first}\n${k.second}", f, l.changed, l.changed, SyncIds.fp(pwKey, f)))
        }
        if (SyncKinds.TAB in kinds) tabs.forEach { (id, t) -> out.add(SyncItem(SyncKinds.TAB, "$me:$id", id.toString(), JSONObject().put("url", t.first).put("title", t.second), 0, 0)) }
        return out
    }

    override fun apply(records: List<SyncRecord>, pwKey: ByteArray?): Map<String, String> {
        val lids = HashMap<String, String>()
        for (r in records) {
            val d = r.data as? JSONObject
            when (r.kind) {
                SyncKinds.BOOKMARK -> if (r.deleted) bookmarks.remove(r.id) else bookmarks[r.id] = d!!.optString("title") to d.optLong("created", r.updated)
                SyncKinds.HISTORY -> if (r.deleted) history.remove(r.id) else history[r.id] = Triple(d!!.optString("title"), d.optInt("visits", 1), d.optLong("last"))
                SyncKinds.NOTE -> {
                    val lid = noteIds[r.id]?.toLong() ?: r.id.removePrefix("$me-").takeIf { r.id.startsWith("$me-") }?.toLong()
                    if (r.deleted) { lid?.let { notes.remove(it) }; noteIds.remove(r.id) } else {
                        val id = lid ?: (1000 + nextNote++)
                        notes[id] = Note(d!!.optString("text"), d.optLong("time"))
                        lids[r.key] = id.toString()
                        if (!r.id.startsWith("$me-")) noteIds[r.id] = id.toString()
                    }
                }
                SyncKinds.PASSWORD -> {
                    val byId = logins.keys.associateBy { SyncIds.passwordId(pwKey!!, it.first, it.second) }
                    if (r.deleted) byId[r.id]?.let { logins.remove(it) }
                    else logins[d!!.getString("origin") to d.getString("username")] = Login(d.getString("password"), d.getLong("created"), d.getLong("changed"))
                }
            }
        }
        return lids
    }

    fun sync(drive: SyncDrive, now: Long): SyncResult {
        val r = SyncRun(drive, this, this, null, SyncConfig(me, name, kinds, passphrase)).run(now, lastUpload)
        lastUpload = r.uploadHash
        return r
    }

    /** Other devices' tabs from the shadow: device -> urls. */
    fun remoteTabs(): Map<String, List<String>> = shadowRows.values.filter { it.kind == SyncKinds.TAB && !SyncEngine.isMyTab(it.id, me) }
        .groupBy({ it.id.substringBefore(':') }, { JSONObject(it.data).getString("url") })
}

/** SharedPreferences.Editor over a map (JVM tests have no Android prefs). */
class MapEditor(private val m: MutableMap<String, Any?>) : android.content.SharedPreferences.Editor {
    override fun putString(k: String, v: String?) = apply { m[k] = v }
    override fun putStringSet(k: String, v: MutableSet<String>?) = apply { m[k] = v }
    override fun putInt(k: String, v: Int) = apply { m[k] = v }
    override fun putLong(k: String, v: Long) = apply { m[k] = v }
    override fun putFloat(k: String, v: Float) = apply { m[k] = v }
    override fun putBoolean(k: String, v: Boolean) = apply { m[k] = v }
    override fun remove(k: String) = apply { m.remove(k) }
    override fun clear() = apply { m.clear() }
    override fun commit() = true
    override fun apply() {}
}

class SyncPrefsTest {
    /** Every pref in Prefs.kt is synced, synced as sites, or named as this device's own: a new one cannot be forgotten. */
    @Test fun everyPrefIsClassified() {
        val root = File(System.getProperty("ferrow.root") ?: "../..")
        val src = File(root, "android/app/src/main/java/com/erdevirlabs/ferrow/Prefs.kt").readText()
        val keys = Regex("""by (?:str|bool|int|long)\("(\w+)"""").findAll(src).map { it.groupValues[1] }.toSet() +
            Regex("""getStringSet\("(\w+)"""").findAll(src).map { it.groupValues[1] }
        assertTrue(keys.size > 30)
        val known = SyncPrefs.SYNCED.keys + SyncPrefs.COMMON.keys + SyncPrefs.AS_SITES + SyncPrefs.LOCAL
        assertEquals(emptySet<String>(), keys - known)
        assertTrue("maxLive" !in SyncPrefs.SYNCED)
    }

    @Test fun accentsAndTypes() {
        assertEquals("sky", SyncPrefs.accentOf("#38BDF8"))
        assertEquals("orange", SyncPrefs.accentOf("#FF7000"))
        assertNull(SyncPrefs.accentOf("red"))
        val m = HashMap<String, Any?>()
        val ed = MapEditor(m)
        assertTrue(SyncPrefs.apply(ed, "common.theme", "black"))
        assertFalse(SyncPrefs.apply(ed, "common.theme", "neon"))
        assertTrue(SyncPrefs.apply(ed, "android.textZoom", 999.0))
        assertFalse(SyncPrefs.apply(ed, "android.adblock", "yes"))
        assertFalse(SyncPrefs.apply(ed, "android.maxLive", 2))
        assertFalse(SyncPrefs.apply(ed, "desktop.tabs", "left"))
        assertEquals(mapOf("theme" to "black", "textZoom" to 300), m)
        val out = JSONArray()
        SyncPrefs.items(mapOf("accent" to "orange", "adblock" to false, "textZoom" to "bad"), out)
        val byId = (0 until out.length()).map { out.getJSONObject(it) }.associateBy { it.getString("id") }
        assertEquals("#FF7A1A", byId.getValue("common.accent").getJSONObject("data").get("value"))
        assertFalse(byId.getValue("common.accent").getBoolean("default"))
        assertTrue(byId.getValue("common.theme").getBoolean("default"))
        assertFalse(byId.getValue("android.adblock").getBoolean("default"))
        assertTrue("a wrong type counts as the default", byId.getValue("android.textZoom").getBoolean("default"))
    }
}

class SyncEngineTest {
    private val now = 1_800_000_000_000L

    @Test fun firstSyncUsesRowTimesAndUnchangedRowsKeepShadowData() {
        val item = SyncItem(SyncKinds.BOOKMARK, "https://a.test/", "https://a.test/", JSONObject().put("url", "https://a.test/").put("title", "A").put("created", 100L), 100, 0)
        val first = SyncEngine.localRecords(listOf(item), emptyMap(), SyncKinds.KNOWN, "me", now)
        assertEquals(1, first.size)
        assertEquals(100L, first[0].updated)
        // Shadow data with a key Android does not know: kept as is when the row did not change.
        val shadow = SyncShadow(SyncKinds.BOOKMARK, "https://a.test/", 500, false, """{"url":"https://a.test/","title":"A","created":100,"folder":"Work"}""", "https://a.test/", "")
        val same = SyncEngine.localRecords(listOf(item), mapOf(shadow.key to shadow), SyncKinds.KNOWN, "me", now)
        assertEquals(500L, same[0].updated)
        assertEquals("Work", (same[0].data as JSONObject).getString("folder"))
        // A rename: new updated, unknown key still there.
        val renamed = SyncItem(SyncKinds.BOOKMARK, "https://a.test/", "https://a.test/", JSONObject().put("url", "https://a.test/").put("title", "B").put("created", 100L), 100, 0)
        val r = SyncEngine.localRecords(listOf(renamed), mapOf(shadow.key to shadow), SyncKinds.KNOWN, "me", now).single()
        assertEquals(now, r.updated)
        assertEquals("B", (r.data as JSONObject).getString("title"))
        assertEquals("Work", (r.data as JSONObject).getString("folder"))
    }

    @Test fun missingRowsBecomeTombstonesOnlyForEnabledKinds() {
        val b = SyncShadow(SyncKinds.BOOKMARK, "u", 10, false, """{"url":"u"}""", "u", "")
        val h = SyncShadow(SyncKinds.HISTORY, "h", 10, false, """{"url":"h"}""", "h", "")
        val other = SyncShadow(SyncKinds.TAB, "dev2:1", 10, false, """{"url":"https://x"}""", "", "")
        val unknown = SyncShadow("setting", "theme", 10, false, "\"dark\"", "", "")
        val rows = listOf(b, h, other, unknown).associateBy { it.key }
        val out = SyncEngine.localRecords(emptyList(), rows, setOf(SyncKinds.BOOKMARK, SyncKinds.TAB), "me", now).associateBy { it.key }
        assertTrue(out.getValue(b.key).deleted)
        assertEquals(now, out.getValue(b.key).updated)
        assertNull(out[h.key]) // history sync off: nothing about it is sent
        assertFalse(out.getValue(other.key).deleted) // another device's cached tab goes back to the merge unchanged
        assertEquals("dark", out.getValue(unknown.key).data)
    }

    @Test fun passwordIdsAreKeyedAndStable() {
        val k1 = SyncIds.key("correct horse battery")
        val k2 = SyncIds.key("another passphrase")
        val a = SyncIds.passwordId(k1, "https://bank.test", "me")
        assertEquals(a, SyncIds.passwordId(SyncIds.key("correct horse battery"), "https://bank.test", "me"))
        assertTrue(a != SyncIds.passwordId(k2, "https://bank.test", "me"))
        assertEquals(32, a.length)
        assertFalse(a.contains("bank"))
    }

    @Test fun deviceFileNames() {
        assertEquals("ferrow-d1.sync", SyncDrive.fileName("d1"))
        assertEquals("d1", SyncDrive.deviceOf("ferrow-d1.sync"))
        assertNull(SyncDrive.deviceOf("ferrow-.sync"))
        assertNull(SyncDrive.deviceOf("notes.txt"))
        assertEquals("a\\'b\\\\c", SyncDrive.quote("a'b\\c"))
        assertEquals("a%20b%2Fc~", SyncDrive.enc("a b/c~"))
    }
}

/** Full cycles: two devices through the fake Drive (core/tests/drive_server.py) and the Rust merge. */
class SyncCycleTest {
    companion object {
        private var server: Process? = null
        private var base = ""
        private var native = false
        private lateinit var tmp: File

        @BeforeClass @JvmStatic fun start() {
            native = try { Native.syncDecode(ByteArray(0), null); true } catch (e: Throwable) { false }
            val root = File(System.getProperty("ferrow.root") ?: "../..")
            val script = File(root, "core/tests/drive_server.py")
            if (!script.isFile) return
            tmp = kotlin.io.path.createTempDirectory("ferrow-sync").toFile()
            val port = File(tmp, "port")
            server = ProcessBuilder("python3", script.path, port.path, File(tmp, "log").path).redirectErrorStream(true).start()
            repeat(100) { if (port.isFile) return@repeat; Thread.sleep(50) }
            base = "http://127.0.0.1:" + port.readText().trim()
        }

        @AfterClass @JvmStatic fun stop() { server?.destroy() }
    }

    private fun drive() = SyncDrive(TestTokens("$base/token"), "$base/drive/v3", "$base/upload/drive/v3")
    private fun need() = assumeTrue("needs libferrow host build + python3", native && base.isNotEmpty())

    /** The fake userinfo endpoint, the photo without a token, and what is not accepted as a photo. */
    @Test fun accountPhoto() {
        assumeTrue("needs python3", base.isNotEmpty())
        fun mode(m: String) = (URL("$base/_photo?mode=$m").openConnection() as HttpURLConnection).run { requestMethod = "POST"; responseCode }
        val token = TestTokens("$base/token").get()
        mode("userinfo")
        val png = AccountPhoto.fetch(token, base)
        assertTrue(png != null && AccountPhoto.isPhoto(png))
        // No picture = null; a refused token is told apart (it gets one retry).
        mode("none")
        assertNull(AccountPhoto.fetch(token, base))
        org.junit.Assert.assertThrows(SyncAuthException::class.java) { AccountPhoto.fetch("wrong", base) }
        mode("idtoken")
        assertFalse(AccountPhoto.isPhoto("<svg xmlns='x'></svg>".toByteArray()))
        assertEquals("https://h/a=s256-c", AccountPhoto.sized("https://h/a=s96-c"))
        assertEquals("https://h/a?x=1", AccountPhoto.sized("https://h/a?x=1"))
    }

    @Test fun newTabPageAndSettingsTravel() {
        need()
        val d = drive()
        d.findFolder()?.let { d.delete(it) }
        val all = SyncKinds.KNOWN + SyncKinds.HOME_PAGE + SyncKinds.SETTINGS
        val a = MemDevice("a1a1").apply { kinds = all }
        val b = MemDevice("b2b2").apply { kinds = all }
        var t = 1_800_000_000_000L
        a.layout.getJSONArray("shortcuts").put(HomeModel.shortcut("Mine", "https://mine.test/"))
        a.layout.put("align", "left")
        a.todos.put(JSONObject().put("id", 1).put("text", "buy milk").put("done", false))
        a.prefs["theme"] = "black"; a.prefs["accent"] = "orange"; a.prefs["textZoom"] = 120; a.prefs["maxLive"] = 3
        a.sync(d, t)
        b.sync(d, ++t)
        assertEquals("https://mine.test/", b.links().last())
        assertEquals(9, b.links().size)
        assertEquals("left", b.layout.getString("align"))
        assertEquals("buy milk", b.todos.getJSONObject(0).getString("text"))
        assertEquals(mapOf("theme" to "black", "accent" to "orange", "textZoom" to 120), b.prefs)
        // Quiet afterwards on both sides.
        for (x in listOf(a, b, a, b)) {
            val r = x.sync(d, ++t)
            assertEquals(0, r.applied)
            assertFalse("${x.me} uploads nothing new", r.uploaded)
        }
        // A removal and a to-do done on B reach A.
        b.layout.put("shortcuts", JSONArray(HomeModel.objects(b.layout.get("shortcuts")).filter { it.getString("url") != "https://www.google.com" }))
        b.todos.getJSONObject(0).put("done", true)
        b.sync(d, ++t)
        a.sync(d, ++t)
        assertFalse("https://www.google.com" in a.links())
        assertTrue(a.todos.getJSONObject(0).getBoolean("done"))
        assertEquals(0, b.sync(d, ++t).applied)
    }

    /** A toggle turned off and on again must not turn what changed meanwhile into deletions. */
    @Test fun cardsTravelOnlyWithThePassphrase() {
        need()
        val d = drive()
        d.findFolder()?.let { d.delete(it) }
        val all = SyncKinds.KNOWN + SyncKinds.FORMS
        val a = MemDevice("a1a1").apply { kinds = all; passphrase = "one passphrase" }
        val b = MemDevice("b2b2").apply { kinds = all }
        val off = MemDevice("c3c3").apply { passphrase = "one passphrase" }
        var t = 1_800_000_000_000L
        a.card("c1", "4242424242424242", t)
        a.card("c2", "5555555555554444", t)
        a.sync(d, t)
        assertFalse(a.shadowRows.values.any { "4242" in it.data })
        b.sync(d, ++t); off.sync(d, ++t)
        assertEquals("locked without a passphrase", 0 to 2, b.forms.size to b.locked)
        assertTrue("the toggle is off", off.forms.isEmpty())
        b.passphrase = "one passphrase"; b.reseal = true
        b.sync(d, ++t)
        assertEquals(a.forms, b.forms)
        for (x in listOf(a, b, a, b)) assertFalse("${x.me} uploads nothing new", x.sync(d, ++t).let { t++; x.sync(d, ++t) }.uploaded)
        b.forms.remove("card\nc2")
        b.card("c1", "4000056655665556", ++t)
        b.sync(d, ++t); a.sync(d, ++t)
        assertEquals(b.forms, a.forms)
        assertEquals(1, a.forms.size)
    }

    @Test fun toggleOffAndOnKeepsOtherDevicesChanges() {
        need()
        val d = drive()
        d.findFolder()?.let { d.delete(it) }
        val all = SyncKinds.KNOWN + SyncKinds.HOME_PAGE + SyncKinds.SETTINGS
        val a = MemDevice("a3a3").apply { kinds = all }
        val b = MemDevice("b4b4").apply { kinds = all }
        var t = 1_800_000_000_000L
        a.layout.getJSONArray("shortcuts").put(HomeModel.shortcut("First", "https://first.test/"))
        a.sync(d, t)
        b.sync(d, ++t)
        assertEquals("https://first.test/", b.links().last())
        b.kinds = all - SyncKinds.HOME_PAGE - SyncKinds.SETTINGS
        a.layout.getJSONArray("shortcuts").put(HomeModel.shortcut("Second", "https://second.test/"))
        a.prefs["accent"] = "green"
        a.sync(d, ++t)
        b.sync(d, ++t)
        assertFalse("off: nothing taken", "https://second.test/" in b.links())
        b.kinds = all
        b.sync(d, ++t)
        a.sync(d, ++t)
        assertTrue("https://second.test/" in a.links())
        assertTrue("https://first.test/" in a.links())
        assertTrue("https://second.test/" in b.links())
        assertEquals("green", a.prefs["accent"])
        assertEquals("green", b.prefs["accent"])
    }

    @Test fun bookmarksHistoryNotesTabsPasswordsTravel() {
        need()
        val d = drive()
        val folder = d.findFolder()
        if (folder != null) d.delete(folder)
        val a = MemDevice("aaaa", "Phone A")
        val b = MemDevice("bbbb", "Phone B")
        var t = 1_800_000_000_000L

        // A bookmark, a visit, a note and two tabs on A.
        a.bookmarks["https://a.test/"] = "A site" to t - 1000
        a.history["https://h.test/"] = Triple("H", 3, t - 500)
        a.notes[42] = MemDevice.Note("remember the milk", t - 200)
        a.tabs[7] = "https://tab.test/1" to "Tab one"
        a.tabs[8] = "https://tab.test/2" to "Tab two"
        a.sync(d, t)
        val rb = b.sync(d, ++t)
        assertEquals("A site", b.bookmarks["https://a.test/"]?.first)
        assertEquals(3, b.history["https://h.test/"]?.second)
        assertEquals("remember the milk", b.notes.values.single().text)
        assertEquals(listOf("https://tab.test/1", "https://tab.test/2"), b.remoteTabs()["aaaa"]?.sorted())
        assertEquals("Phone A", rb.devices.getJSONObject(0).getString("name"))

        // A second sync on both sides changes nothing and uploads nothing.
        val again = a.sync(d, ++t)
        assertEquals(0, again.applied)
        val againB = b.sync(d, ++t)
        assertEquals(0, againB.applied)
        assertFalse(againB.uploaded)

        // Delete on B, edit the note on B; A follows. A closes a tab; B drops it.
        b.bookmarks.remove("https://a.test/")
        val noteId = b.notes.keys.single()
        b.notes[noteId] = MemDevice.Note("remember the oat milk", t)
        b.sync(d, ++t)
        a.tabs.remove(8)
        a.sync(d, ++t)
        assertNull(a.bookmarks["https://a.test/"])
        assertEquals("remember the oat milk", a.notes[42]?.text)
        assertEquals(1, a.notes.size)
        b.sync(d, ++t)
        assertEquals(listOf("https://tab.test/1"), b.remoteTabs()["aaaa"])

        // Passwords: A with a passphrase; B without gets none; B with the same one gets it; C with another one is told.
        a.passphrase = "correct horse battery"
        a.logins["https://bank.test" to "me"] = MemDevice.Login("hunter2-SECRET", t, t)
        a.sync(d, ++t)
        b.sync(d, ++t)
        assertTrue(b.logins.isEmpty())
        b.passphrase = "correct horse battery"
        b.sync(d, ++t)
        assertEquals("hunter2-SECRET", b.logins["https://bank.test" to "me"]?.password)
        val log = File(tmp, "log").readText()
        assertFalse("password never travels in clear", log.contains("hunter2"))
        val c = MemDevice("cccc").apply { passphrase = "wrong passphrase!" }
        val rc = c.sync(d, ++t)
        assertEquals("wrong_passphrase", rc.errors["aaaa"])
        assertTrue(c.logins.isEmpty())
        assertNull(c.bookmarks["https://a.test/"])

        // Password delete on B reaches A; second syncs stay quiet.
        b.logins.clear()
        b.sync(d, ++t)
        a.sync(d, ++t)
        assertTrue(a.logins.isEmpty())
        assertEquals(0, a.sync(d, ++t).applied)
        assertEquals(0, b.sync(d, ++t).applied)
    }

    @Test fun unknownFieldsFromAnotherPlatformSurviveAnEdit() {
        need()
        val d = drive()
        d.findFolder()?.let { d.delete(it) }
        val folder = d.findOrCreateFolder()
        val desk = JSONObject().put("device", "desk1").put("name", "Desktop").put("platform", "windows").put("written", 1_800_000_000_000L)
            .put("records", JSONArray().put(JSONObject().put("kind", "bookmark").put("id", "https://w.test/").put("updated", 1_700_000_000_000L).put("deleted", false)
                .put("data", JSONObject().put("url", "https://w.test/").put("title", "W").put("folder", "Work"))))
        d.create(folder, SyncDrive.fileName("desk1"), Native.syncEncode(desk.toString(), null)!!)
        val a = MemDevice("aaaa")
        a.sync(d, 1_800_000_000_001L)
        assertEquals("W", a.bookmarks["https://w.test/"]?.first)
        a.bookmarks["https://w.test/"] = "W renamed" to a.bookmarks["https://w.test/"]!!.second
        a.sync(d, 1_800_000_000_002L)
        val mine = d.list(folder).first { it.name == SyncDrive.fileName("aaaa") }
        val snap = JSONObject(Native.syncDecode(d.download(mine.id), null))
        val rec = (0 until snap.getJSONArray("records").length()).map { snap.getJSONArray("records").getJSONObject(it) }.first { it.getString("id") == "https://w.test/" }
        assertEquals("W renamed", rec.getJSONObject("data").getString("title"))
        assertEquals("Work", rec.getJSONObject("data").getString("folder"))
    }

    @Test fun historyThatAgesOutIsNotDeletedElsewhere() {
        need()
        val d = drive()
        d.findFolder()?.let { d.delete(it) }
        val day = 86_400_000L
        var t = 1_800_000_000_000L
        val a = MemDevice("aaaa")
        val b = MemDevice("bbbb")
        a.history["https://old.test/"] = Triple("Old", 1, t)
        a.sync(d, t)
        b.sync(d, ++t)
        assertEquals("Old", b.history["https://old.test/"]?.first)
        // 91 days later: the entry left both windows; neither side may send a tombstone for it.
        t += 91 * day
        a.sync(d, t)
        b.sync(d, ++t)
        assertTrue(a.shadowRows.values.none { it.kind == SyncKinds.HISTORY })
        assertEquals("Old", b.history["https://old.test/"]?.first)
        assertEquals("Old", a.history["https://old.test/"]?.first)
    }

    @Test fun noteFromAnotherDeviceIsNotDuplicatedAfterSignOut() {
        need()
        val d = drive()
        d.findFolder()?.let { d.delete(it) }
        var t = 1_800_000_000_000L
        val a = MemDevice("aaaa")
        val b = MemDevice("bbbb")
        a.notes[5] = MemDevice.Note("one note", t)
        a.sync(d, t)
        b.sync(d, ++t)
        assertEquals(1, b.notes.size)
        b.shadowRows = emptyMap(); b.lastUpload = null // sign out + sign in again
        b.sync(d, ++t)
        a.sync(d, ++t)
        b.sync(d, ++t)
        assertEquals(1, a.notes.size)
        assertEquals(1, b.notes.size)
    }

    @Test fun expiredTokenIsRefreshedOnce() {
        need()
        val d = drive()
        d.findOrCreateFolder()
        (URL("$base/_expire").openConnection() as HttpURLConnection).run { requestMethod = "POST"; responseCode; disconnect() }
        d.findOrCreateFolder() // 401 -> new token -> OK
    }
}
