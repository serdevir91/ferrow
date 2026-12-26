package com.erdevirlabs.ferrow

import org.json.JSONArray
import org.json.JSONObject
import java.security.MessageDigest
import javax.crypto.Mac
import javax.crypto.SecretKeyFactory
import javax.crypto.spec.PBEKeySpec
import javax.crypto.spec.SecretKeySpec

/**
 * Sync cycle without Android classes (unit-tested on the JVM): local stores -> records, merge in
 * Rust (`Native.syncMerge`), apply, upload. See docs/ARCHITECTURE.md "Sync (Android)".
 *
 * Local changes are found by comparing the stores with the shadow (the record set of the last
 * sync, `sync.db`): a new or changed row becomes a record with a new `updated`, a row that is gone
 * becomes a tombstone. Unchanged rows are sent as the shadow record itself, so `data` fields Ferrow
 * for Android does not know (written by another platform) survive.
 */
object SyncKinds {
    const val BOOKMARK = "bookmark"
    const val HISTORY = "history"
    const val NOTE = "note"
    const val PASSWORD = "password"
    const val TAB = "tab"
    val KNOWN = setOf(BOOKMARK, HISTORY, NOTE, PASSWORD, TAB)

    // Items (`ferrow_core::items`, docs/ARCHITECTURE.md "Sync items"); the toggles are HOME_PAGE and SETTINGS.
    const val HOME = "home"
    const val TODO = "todo"
    const val SETTING = "setting"
    const val SITE = "site"
    const val SCRIPT = "script"
    const val EXTENSION = "extension"
    /** Toggle: payment cards and addresses. */
    const val FORMS = "forms"
    /** Record kinds of [FORMS]: each record is encrypted by itself (`ferrow_core::sync::sealed`), so a device without the passphrase passes them on. */
    val SEALED = listOf("card", "address")
    /** Toggle (not a record kind): new tab page and to-dos. */
    const val HOME_PAGE = "homepage"
    /** Toggle: settings, site lists, scripts, extensions. */
    const val SETTINGS = "settings"
    /** Missing items of these are deletions; the rest of the shadow is passed on. */
    val OWNED = listOf(HOME, TODO, SCRIPT, EXTENSION, "$SITE\nallow:", "$SITE\nneverpw:", "$SITE\nlist:")

    val ITEMS = listOf(HOME, TODO, SETTING, SITE, SCRIPT, EXTENSION)

    /** Item kinds of the enabled toggles. */
    fun items(toggles: Set<String>): List<String> =
        (if (HOME_PAGE in toggles) listOf(HOME, TODO) else emptyList()) + (if (SETTINGS in toggles) listOf(SETTING, SITE, SCRIPT, EXTENSION) else emptyList())

    fun key(kind: String, id: String) = "$kind\u0000$id"
}

/**
 * One local row as a sync item. [fields] = the `data` keys this store keeps. [rowTime] = when the row
 * was made or last written (0 = unknown), used for a record the shadow does not know yet; [editTime] =
 * when the row was last edited (0 = unknown: "now" is used). [lid] = the store's own key. [fp] =
 * fingerprint for passwords (their plaintext never goes into the shadow).
 */
class SyncItem(val kind: String, val id: String, val lid: String, val fields: JSONObject, val rowTime: Long, val editTime: Long, val fp: String = "")

/** One shadow row: the record as last synced ([data] = JSON text, "" for passwords) plus the local key. */
data class SyncShadow(val kind: String, val id: String, val updated: Long, val deleted: Boolean, val data: String, val lid: String, val fp: String) {
    val key get() = SyncKinds.key(kind, id)
}

/** The stores of one profile. */
interface SyncLocal {
    /** Current rows of [kinds]; history only with `last` >= [historySince]. Passwords need [pwKey] (ids and fingerprints). */
    fun items(kinds: Set<String>, me: String, pwKey: ByteArray?, historySince: Long): List<SyncItem>
    /** Upserts or deletes ([SyncRecord.deleted]) the records in the stores; returns key -> local key of each written row. */
    fun apply(records: List<SyncRecord>, pwKey: ByteArray?): Map<String, String>

    /** Item stores of [kinds]: {"items":[{kind,id,data,default}], "home":{layout,default,todos,picture}} (home only with "home"). */
    fun itemsOf(kinds: List<String>): JSONObject = JSONObject()
    /** Applies item records; [home] = {"layout","todos"} worked out by the core when home or to-do records came. */
    fun applyItems(records: List<SyncRecord>, home: JSONObject?) {}
    /** The new tab picture file's bytes, or null. */
    fun picture(): ByteArray? = null
    /** Another device's picture, applied with the next [applyItems]. */
    fun pictureIn(bytes: ByteArray) {}
    /** Echo state of the items (`items::State` JSON). */
    fun itemState(): String = "{}"
    fun saveItemState(s: String) {}

    /** Cards and addresses: {"local":[form],"have":[key],"reseal"} (`sealed_json`). */
    fun sealed(): JSONObject = JSONObject()
    /** Applies {"put","delete","locked","have"}; a form that no longer is as in [before] was changed meanwhile and stays. */
    fun applySealed(settled: JSONObject, before: JSONArray) {}
}

interface SyncShadowStore {
    fun load(): Map<String, SyncShadow>
    /** Replaces the whole shadow in one transaction. */
    fun replace(rows: Collection<SyncShadow>)
}

/** Remote file bytes by Drive id + md5, so unchanged files are not downloaded again. */
interface SyncCache {
    fun get(id: String, md5: String?): ByteArray?
    fun put(id: String, md5: String?, bytes: ByteArray)
    fun retain(ids: Set<String>)
}

class SyncRecord(val kind: String, val id: String, val updated: Long, val deleted: Boolean, val data: Any?) {
    val key get() = SyncKinds.key(kind, id)
    fun json(): JSONObject = JSONObject().put("kind", kind).put("id", id).put("updated", updated).put("deleted", deleted).put("data", data ?: JSONObject.NULL)

    companion object {
        fun of(o: JSONObject) = SyncRecord(o.getString("kind"), o.getString("id"), o.getLong("updated"), o.optBoolean("deleted"), o.opt("data").takeIf { it != JSONObject.NULL })
    }
}

class SyncConfig(
    val me: String,
    val name: String,
    /** Enabled kinds among [SyncKinds.KNOWN] and the toggles. "password" only counts with a [passphrase]. */
    val kinds: Set<String>,
    val passphrase: String?,
    val platform: String = "android",
)

class SyncResult(
    val applied: Int,
    val uploaded: Boolean,
    /** Other devices from the merge: {device, name, platform, written, locked_passwords, tabs}. */
    val devices: JSONArray,
    /** Remote files that could not be read: device -> error code ("wrong_passphrase", "version", "corrupt", ...). */
    val errors: Map<String, String>,
    val uploadHash: String,
)

/**
 * Runs one sync cycle. [merge]/[encode] default to the Rust core; [lastUpload] = hash of the last
 * uploaded record set (skips the upload when nothing changed and the file is there).
 */
class SyncRun(
    private val drive: SyncDrive,
    private val local: SyncLocal,
    private val shadow: SyncShadowStore,
    private val cache: SyncCache?,
    private val cfg: SyncConfig,
    private val merge: (String, Array<ByteArray>, String, Long, String?) -> String = Native::syncMerge,
    private val encode: (String, String?) -> ByteArray? = Native::syncEncode,
    private val items: (String) -> String = Native::syncItems,
    private val sealed: (String) -> String = Native::syncSealed,
) {
    private fun call(req: JSONObject): JSONObject {
        val o = JSONObject(items(req.toString()))
        if (o.has("error")) throw IllegalStateException("sync items: ${o.optString("error")}")
        return o
    }

    private fun callSealed(req: JSONObject): JSONObject {
        val o = JSONObject(sealed(req.toString()))
        if (o.has("error")) throw IllegalStateException("sync forms: ${o.optString("error")}")
        return o
    }

    private fun rows(list: Collection<SyncShadow>) = JSONArray().apply { list.forEach { put(SyncRecord(it.kind, it.id, it.updated, it.deleted, if (it.deleted) null else SyncEngine.parse(it.data)).json()) } }
    private fun recs(list: Collection<SyncRecord>) = JSONArray().apply { list.forEach { put(it.json()) } }

    fun run(now: Long, lastUpload: String?): SyncResult {
        val folder = drive.findOrCreateFolder()
        val files = drive.list(folder)
        val remoteFiles = files.filter { f -> SyncDrive.deviceOf(f.name).let { it != null && it != cfg.me } }
        val remotes = remoteFiles.map { f ->
            cache?.get(f.id, f.md5) ?: drive.download(f.id).also { cache?.put(f.id, f.md5, it) }
        }
        cache?.retain(remoteFiles.map { it.id }.toSet())

        val pass = cfg.passphrase?.takeIf { it.isNotEmpty() }
        val kinds = cfg.kinds.filter { it in SyncKinds.KNOWN && (it != SyncKinds.PASSWORD || pass != null) }.toSet()
        val pwKey = pass?.let { SyncIds.key(it) }
        val old = shadow.load()
        val items = local.items(kinds, cfg.me, pwKey, SyncEngine.historyCutoff(now))
        // Item kinds: the core diffs them (same code as the desktop); the old rules never see them.
        val ik = SyncKinds.items(cfg.kinds)
        // Item kinds of a toggle that is off: not sent, not taken, their shadow rows kept as they are, so
        // turning the toggle on again diffs the unchanged stores against the old shadow (no false deletions).
        val sk = if (SyncKinds.FORMS in cfg.kinds) SyncKinds.SEALED else emptyList()
        val off = SyncKinds.ITEMS + SyncKinds.SEALED - ik.toSet() - sk.toSet()
        val itemRows = old.values.filter { it.kind in ik }
        val records = SyncEngine.localRecords(items, old.filterValues { it.kind !in ik && it.kind !in sk && it.kind !in off }, kinds, cfg.me, now)
        val state = try { JSONObject(local.itemState()) } catch (e: Exception) { JSONObject() }
        var home: JSONObject? = null
        var pic: Pair<String, ByteArray>? = null
        val localArr = JSONArray().apply { records.forEach { put(it.json()) } }
        if (ik.isNotEmpty()) {
            val src = local.itemsOf(ik)
            home = src.optJSONObject("home")
            if (home != null) {
                val b = if (home.opt("picture") is JSONObject) local.picture() else null
                if (b != null) { pic = pictureName(b) to b; home.getJSONObject("picture").put("file", pic.first) } else home.put("picture", JSONObject.NULL)
            }
            val req = JSONObject().put("op", "diff").put("kinds", JSONArray(ik)).put("state", state).put("home", home ?: JSONObject.NULL)
                .put("items", src.optJSONArray("items") ?: JSONArray()).put("shadow", rows(itemRows)).put("owned", JSONArray(SyncKinds.OWNED)).put("now", now)
            val out = call(req).getJSONArray("records")
            for (i in 0 until out.length()) localArr.put(out.get(i))
        }
        val forms = if (sk.isEmpty()) null else local.sealed()
        val formRows = forms?.optJSONArray("local") ?: JSONArray()
        if (forms != null) {
            val out = callSealed(JSONObject().put("op", "prepare").put("pass", pass ?: JSONObject.NULL).put("local", formRows)
                .put("shadow", rows(old.values.filter { it.kind in sk })).put("have", forms.optJSONArray("have") ?: JSONArray())
                .put("reseal", forms.optBoolean("reseal")).put("now", now)).getJSONArray("records")
            for (i in 0 until out.length()) localArr.put(out.get(i))
        }
        val localJson = localArr.toString()
        val out = JSONObject(merge(localJson, remotes.toTypedArray(), cfg.me, now, pass))
        if (out.has("error") && !out.has("upload")) throw IllegalStateException("sync merge: ${out.optString("message")}")
        val allowed = { r: SyncRecord -> r.kind !in off && (r.kind !in SyncKinds.KNOWN || r.kind in kinds) }
        val apply = out.getJSONArray("apply_local").records().filter(allowed).toMutableList()
        val upload = out.getJSONArray("upload").records().filter(allowed)
        if (ik.isNotEmpty()) pictures(apply, upload, itemRows, state, ik, pic, folder, files)
        val errors = LinkedHashMap<String, String>()
        out.optJSONArray("errors")?.let { a ->
            for (i in 0 until a.length()) {
                val e = a.getJSONObject(i)
                val dev = remoteFiles.getOrNull(e.optInt("index", -1))?.let { SyncDrive.deviceOf(it.name) } ?: "?"
                errors[dev] = e.optString("error")
            }
        }

        val lids = if (apply.isEmpty()) emptyMap() else local.apply(apply.filter { it.kind !in ik && it.kind !in sk }, pwKey)
        if (forms != null) local.applySealed(callSealed(JSONObject().put("op", "settle").put("pass", pass ?: JSONObject.NULL).put("local", formRows)
            .put("merged", recs(upload.filter { it.kind in sk } + apply.filter { it.kind in sk && it.deleted }))), formRows)
        if (ik.isNotEmpty()) {
            val itemApply = apply.filter { it.kind in ik }
            val after = recs(upload.filter { it.kind in ik })
            if (itemApply.isNotEmpty()) {
                val h = if (home != null && itemApply.any { it.kind == SyncKinds.HOME || it.kind == SyncKinds.TODO })
                    call(JSONObject().put("op", "apply").put("kinds", JSONArray(ik)).put("state", state).put("home", home).put("shadow", after)
                        .put("before", rows(itemRows)).put("records", recs(itemApply))) else null
                local.applyItems(itemApply, h)
            }
            val now2 = local.itemsOf(ik)
            val st = call(JSONObject().put("op", "settle").put("kinds", JSONArray(ik)).put("state", state).put("home", now2.optJSONObject("home") ?: JSONObject.NULL)
                .put("items", now2.optJSONArray("items") ?: JSONArray()).put("shadow", after).put("records", recs(itemApply)))
            local.saveItemState(st.getJSONObject("state").toString())
        }
        // Shadow first (the stores already changed), then the upload: a failed upload is simply retried next time.
        val byKey = items.associateBy { SyncKinds.key(it.kind, it.id) }
        shadow.replace(SyncEngine.newShadow(upload, apply, old, byKey, lids, kinds, cfg.me, pwKey) + old.values.filter { it.kind in off })

        val uploadJson = JSONArray().apply { upload.forEach { put(it.json()) } }.toString()
        val hash = SyncIds.sha256Hex("${cfg.name}\n${pass != null}\n$uploadJson")
        val mine = files.any { it.name == SyncDrive.fileName(cfg.me) }
        var uploaded = false
        if (!mine || hash != lastUpload) {
            val snap = "{\"device\":${JSONObject.quote(cfg.me)},\"name\":${JSONObject.quote(cfg.name)},\"platform\":${JSONObject.quote(cfg.platform)}," +
                "\"written\":$now,\"records\":$uploadJson}"
            val bytes = encode(snap, pass) ?: throw IllegalStateException("sync encode failed")
            drive.putDeviceFile(folder, files, cfg.me, bytes)
            uploaded = true
        }
        return SyncResult(apply.size, uploaded, out.optJSONArray("devices") ?: JSONArray(), errors, hash)
    }

    private fun JSONArray.records(): List<SyncRecord> = (0 until length()).map { SyncRecord.of(getJSONObject(it)) }

    private fun live(r: SyncRecord?): String? = (r?.takeIf { !it.deleted }?.data as? JSONObject)?.optString("file")?.takeIf { isPictureName(it) }

    /**
     * The new tab picture lies next to the sync files: ours is uploaded once, another device's is downloaded
     * and applied together with the layout, the one we replaced is deleted.
     */
    private fun pictures(apply: MutableList<SyncRecord>, upload: List<SyncRecord>, before: List<SyncShadow>, state: JSONObject,
                         ik: List<String>, pic: Pair<String, ByteArray>?, folder: String, files: List<SyncDrive.File>) {
        if (SyncKinds.HOME !in ik) return
        fun isPic(kind: String, id: String) = kind == SyncKinds.HOME && id == PICTURE
        val merged = live(upload.firstOrNull { isPic(it.kind, it.id) })
        val mine = pic?.first
        if (merged != null) {
            if (merged == mine) {
                if (files.none { it.name == merged }) drive.create(folder, merged, pic.second)
            } else files.firstOrNull { it.name == merged && it.size <= MAX_PICTURE }?.let { f ->
                val b = drive.download(f.id)
                if (b.size <= MAX_PICTURE) {
                    local.pictureIn(b)
                    for (id in listOf(PICTURE, "layout")) if (apply.none { it.kind == SyncKinds.HOME && it.id == id })
                        upload.firstOrNull { it.kind == SyncKinds.HOME && it.id == id && !it.deleted }?.let { apply.add(it) }
                }
            }
        }
        val adopted = state.optJSONArray("adopted")?.let { a -> (0 until a.length()).map { a.optString(it) } } ?: emptyList()
        val old = before.firstOrNull { isPic(it.kind, it.id) && it.kind in adopted }?.let { live(SyncRecord(it.kind, it.id, it.updated, it.deleted, SyncEngine.parse(it.data))) }
        if (old != null && old != merged && mine == merged) files.firstOrNull { it.name == old }?.let { f -> try { drive.delete(f.id) } catch (e: DriveException) { if (e.status != 404) throw e } }
    }

    companion object {
        const val PICTURE = "picture"
        const val MAX_PICTURE = 12L shl 20

        /** Same as `ferrow_core::items::picture_name`. */
        fun pictureName(jpeg: ByteArray) = "ferrow-bg-" + java.security.MessageDigest.getInstance("SHA-256").digest(jpeg).take(8).joinToString("") { "%02x".format(it) } + ".jpg"
        fun isPictureName(n: String) = Regex("ferrow-bg-[0-9a-f]{16}\\.jpg").matches(n)
    }
}

object SyncEngine {
    /** The `data` keys of each kind that Android stores (and compares). */
    val FIELDS = mapOf(
        SyncKinds.BOOKMARK to listOf("url", "title", "created"),
        SyncKinds.HISTORY to listOf("url", "title", "visits", "last"),
        SyncKinds.NOTE to listOf("text", "url", "title", "time"),
        SyncKinds.PASSWORD to listOf("origin", "username", "password", "created", "changed"),
        SyncKinds.TAB to listOf("url", "title"),
    )

    /** History older than this is neither read nor deleted (same 90 days as the core). */
    fun historyCutoff(now: Long) = now - 90L * 24 * 60 * 60 * 1000

    /** True when [owner]'s tab id. */
    fun isMyTab(id: String, me: String) = id.startsWith("$me:")

    /**
     * This device's records for the merge: [items] of the enabled [kinds] diffed with the shadow [old],
     * plus shadow tombstones, other devices' cached tabs and kinds Android does not know (passed through).
     */
    fun localRecords(items: List<SyncItem>, old: Map<String, SyncShadow>, kinds: Set<String>, me: String, now: Long): List<SyncRecord> {
        val out = ArrayList<SyncRecord>(items.size + 16)
        val seen = HashSet<String>(items.size * 2)
        for (it in items) {
            val k = SyncKinds.key(it.kind, it.id)
            if (!seen.add(k)) continue
            val s = old[k]
            if (s != null && !s.deleted && unchanged(it, s)) {
                out.add(SyncRecord(s.kind, s.id, s.updated, false, if (it.kind == SyncKinds.PASSWORD) it.fields else parse(s.data)))
                continue
            }
            val data = (if (s != null && it.kind != SyncKinds.PASSWORD) parse(s.data) as? JSONObject else null) ?: JSONObject()
            for (f in it.fields.keys()) data.put(f, it.fields.get(f))
            val updated = if (s == null) (if (it.rowTime > 0) it.rowTime else now)
                else maxOf(if (it.editTime > 0) it.editTime else now, s.updated + 1)
            out.add(SyncRecord(it.kind, it.id, updated, false, data))
        }
        for (s in old.values) {
            val k = s.key
            if (k in seen) continue
            val known = s.kind in SyncKinds.KNOWN
            when {
                !known -> out.add(SyncRecord(s.kind, s.id, s.updated, s.deleted, parse(s.data)))
                s.kind !in kinds -> {}
                s.kind == SyncKinds.TAB && !isMyTab(s.id, me) -> if (!s.deleted) out.add(SyncRecord(s.kind, s.id, s.updated, false, parse(s.data)))
                s.deleted -> out.add(SyncRecord(s.kind, s.id, s.updated, true, null))
                // Aged out of the 90-day window (not deleted): drop it, a tombstone would delete it elsewhere.
                s.kind == SyncKinds.HISTORY && historyLast(s) < historyCutoff(now) -> {}
                else -> out.add(SyncRecord(s.kind, s.id, maxOf(now, s.updated + 1), true, null))
            }
        }
        return out
    }

    /**
     * Shadow after a sync: the uploaded set ([upload], already filtered to allowed kinds) plus other
     * devices' tabs (the old ones with [apply]'s tab changes). Passwords keep only a fingerprint.
     */
    fun newShadow(upload: List<SyncRecord>, apply: List<SyncRecord>, old: Map<String, SyncShadow>, items: Map<String, SyncItem>,
                  lids: Map<String, String>, kinds: Set<String>, me: String, pwKey: ByteArray?): List<SyncShadow> {
        val out = LinkedHashMap<String, SyncShadow>()
        fun lid(k: String) = lids[k] ?: items[k]?.lid ?: old[k]?.lid ?: ""
        for (r in upload) {
            val k = r.key
            if (r.kind == SyncKinds.PASSWORD) {
                val fp = if (r.deleted || pwKey == null) "" else SyncIds.fp(pwKey, fieldsOf(r.kind, r.data))
                out[k] = SyncShadow(r.kind, r.id, r.updated, r.deleted, "", lid(k), fp)
            } else {
                out[k] = SyncShadow(r.kind, r.id, r.updated, r.deleted, if (r.deleted) "" else text(r.data), lid(k), "")
            }
        }
        if (SyncKinds.TAB in kinds) {
            val tabs = LinkedHashMap<String, SyncShadow>()
            old.values.filter { it.kind == SyncKinds.TAB && !isMyTab(it.id, me) && !it.deleted }.forEach { tabs[it.key] = it }
            for (r in apply) {
                if (r.kind != SyncKinds.TAB || isMyTab(r.id, me)) continue
                if (r.deleted) tabs.remove(r.key) else tabs[r.key] = SyncShadow(r.kind, r.id, r.updated, false, text(r.data), "", "")
            }
            tabs.forEach { (k, v) -> if (k !in out) out[k] = v }
        }
        return out.values.toList()
    }

    private fun historyLast(s: SyncShadow): Long = (parse(s.data) as? JSONObject)?.optLong("last", s.updated) ?: s.updated

    /** Whether the store row still equals the shadow record (only keys the record has are compared). */
    fun unchanged(it: SyncItem, s: SyncShadow): Boolean {
        if (it.kind == SyncKinds.PASSWORD) return it.fp.isNotEmpty() && it.fp == s.fp
        val d = parse(s.data) as? JSONObject ?: return false
        for (f in it.fields.keys()) {
            if (!d.has(f)) continue
            if (!same(it.fields.opt(f), d.opt(f))) return false
        }
        return true
    }

    private fun same(a: Any?, b: Any?): Boolean = when {
        a is Number && b is Number -> if (a is Double || a is Float || b is Double || b is Float) a.toDouble() == b.toDouble() else a.toLong() == b.toLong()
        else -> (a?.toString() ?: "") == (b?.toString() ?: "")
    }

    /** The known [kind] fields of a record's data. */
    fun fieldsOf(kind: String, data: Any?): JSONObject {
        val d = data as? JSONObject ?: return JSONObject()
        val o = JSONObject()
        for (f in FIELDS[kind] ?: emptyList()) if (d.has(f)) o.put(f, d.get(f))
        return o
    }

    fun parse(s: String): Any? = if (s.isEmpty()) null else try { org.json.JSONTokener(s).nextValue() } catch (e: Exception) { null }

    private fun text(v: Any?): String = when (v) { null, JSONObject.NULL -> ""; is JSONObject, is JSONArray -> v.toString(); else -> JSONObject.wrap(v)?.toString() ?: "" }
}

/** Password record ids and fingerprints, keyed by the sync passphrase (never guessable from the origin alone). */
object SyncIds {
    private const val SALT = "ferrow-sync-ids-v1"
    private const val ITERATIONS = 210_000
    @Volatile private var cache: Pair<String, ByteArray>? = null

    /** PBKDF2-HMAC-SHA256(passphrase, "ferrow-sync-ids-v1", 210 000) — slow, cached per passphrase. */
    fun key(passphrase: String): ByteArray {
        cache?.let { (p, k) -> if (p == passphrase) return k }
        val spec = PBEKeySpec(passphrase.toCharArray(), SALT.toByteArray(), ITERATIONS, 256)
        val k = SecretKeyFactory.getInstance("PBKDF2WithHmacSHA256").generateSecret(spec).encoded
        spec.clearPassword()
        cache = passphrase to k
        return k
    }

    private fun hmac(key: ByteArray, s: String): ByteArray =
        Mac.getInstance("HmacSHA256").run { init(SecretKeySpec(key, "HmacSHA256")); doFinal(s.toByteArray()) }

    /** Record id of a login: hex of HMAC-SHA256(key, "login\n<origin>\n<username>"), 32 chars. */
    fun passwordId(key: ByteArray, origin: String, username: String): String = hex(hmac(key, "login\n$origin\n$username")).take(32)

    /** Fingerprint of the password fields (shadow change check without storing the password). */
    fun fp(key: ByteArray, fields: JSONObject): String {
        val sb = StringBuilder("fp")
        for (f in SyncEngine.FIELDS.getValue(SyncKinds.PASSWORD)) sb.append('\n').append(fields.opt(f)?.toString() ?: "")
        return hex(hmac(key, sb.toString())).take(32)
    }

    fun sha256Hex(s: String) = hex(MessageDigest.getInstance("SHA-256").digest(s.toByteArray()))

    private fun hex(b: ByteArray) = b.joinToString("") { "%02x".format(it) }
}
