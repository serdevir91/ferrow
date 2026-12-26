package com.erdevirlabs.ferrow

import android.content.ContentValues
import android.content.Context
import android.database.sqlite.SQLiteDatabase
import android.database.sqlite.SQLiteOpenHelper
import org.json.JSONArray
import org.json.JSONObject
import java.security.SecureRandom

/**
 * Saved payment cards and addresses in their own database (`forms.db`, per profile). Everything but the kind, the random
 * id and the times is encrypted with the Keystore key of the password store. The security code (CVC) is never stored.
 * Rules, titles and page scripts come from the core (`ferrow_core::forms`). All calls block: run them on [Passwords.io].
 */
class Forms private constructor(ctx: Context) : SQLiteOpenHelper(ctx, Profile.name("forms.db"), null, 1) {
    data class Form(val kind: String, val id: String, val fields: Map<String, String>, val created: Long, val changed: Long) {
        val key get() = "$kind\n$id"
        fun json(): JSONObject = JSONObject().put("kind", kind).put("id", id).put("fields", JSONObject(fields)).put("created", created).put("changed", changed)
        /** Never prints what is in it. */
        override fun toString() = "Form($kind $id)"

        companion object {
            fun fields(o: JSONObject?): Map<String, String> = o?.keys()?.asSequence()?.associateWith { o.optString(it) } ?: emptyMap()
            fun of(o: JSONObject) = Form(o.getString("kind"), o.getString("id"), fields(o.optJSONObject("fields")), o.optLong("created"), o.optLong("changed"))
        }
    }

    /** A form with its two lines for lists; a card shows its last four digits only. */
    class Shown(val form: Form, val title: String, val detail: String)

    /** What to do with a form that was sent on a page: [ask] = known, new or update (then [id] is the outdated one). */
    class Question(val ask: String, val id: String)

    override fun onCreate(db: SQLiteDatabase) {
        db.execSQL("CREATE TABLE forms(kind TEXT NOT NULL, id TEXT NOT NULL, secret BLOB NOT NULL, created INTEGER, changed INTEGER, used INTEGER, PRIMARY KEY(kind, id))")
    }

    override fun onUpgrade(db: SQLiteDatabase, old: Int, new: Int) {}

    /** Forms (last used first) and the keys of rows the Keystore key cannot open. */
    private fun read(kind: String?): Pair<List<Form>, Set<String>> {
        val out = ArrayList<Form>(); val bad = HashSet<String>()
        readableDatabase.rawQuery("SELECT kind,id,secret,created,changed FROM forms" + (if (kind != null) " WHERE kind=?" else "") + " ORDER BY used DESC",
            if (kind != null) arrayOf(kind) else emptyArray()).use { c ->
            while (c.moveToNext()) try {
                out.add(Form(c.getString(0), c.getString(1), Form.fields(JSONObject(Passwords.unseal(c.getBlob(2)))), c.getLong(3), c.getLong(4)))
            } catch (e: Exception) { bad.add("${c.getString(0)}\n${c.getString(1)}") }
        }
        return out to bad
    }

    fun list(kind: String): List<Shown> {
        val l = read(kind).first
        if (l.isEmpty()) return emptyList()
        val t = core(JSONObject().put("op", "titles").put("forms", JSONArray(l.map { it.json() }))).getJSONArray("titles")
        return l.mapIndexed { i, f -> t.getJSONArray(i).let { Shown(f, it.getString(0), it.getString(1)) } }
    }

    fun forSync() = read(null)

    /** Saves a new form ([id] null) or changes one; [merge] keeps its other fields. Returns why it cannot be saved, or null. */
    fun save(kind: String, id: String?, fields: Map<String, String>, merge: Boolean = false): String? {
        val now = System.currentTimeMillis()
        val old = id?.let { i -> read(kind).first.firstOrNull { it.id == i } }
        val want = if (merge && old != null) old.fields + fields.filterValues { it.isNotBlank() } else fields
        val r = core(JSONObject().put("op", "clean").put("kind", kind).put("fields", JSONObject(want)))
        if (r.has("error")) return r.getString("error")
        write(Form(kind, id ?: ByteArray(16).also { SecureRandom().nextBytes(it) }.joinToString("") { "%02x".format(it) },
            Form.fields(r.getJSONObject("fields")), old?.created ?: now, maxOf(now, (old?.changed ?: 0) + 1)), if (old == null) now else null)
        Sync.touch()
        return null
    }

    private fun write(f: Form, used: Long?) {
        val v = ContentValues().apply {
            put("secret", Passwords.seal(JSONObject(f.fields).toString())); put("created", f.created); put("changed", f.changed)
            if (used != null) put("used", used)
        }
        val db = writableDatabase
        if (db.update("forms", v, "kind=? AND id=?", arrayOf(f.kind, f.id)) == 0) {
            v.put("kind", f.kind); v.put("id", f.id)
            db.insertOrThrow("forms", null, v)
        }
    }

    fun delete(kind: String, id: String) { deleteSync(kind, id); Sync.touch() }

    fun markUsed(f: Form) {
        writableDatabase.update("forms", ContentValues().apply { put("used", System.currentTimeMillis()) }, "kind=? AND id=?", arrayOf(f.kind, f.id))
    }

    /** Sync apply: the form ends up exactly as given; no change signal. */
    fun putSync(f: Form) = write(f, null)
    fun deleteSync(kind: String, id: String) { writableDatabase.delete("forms", "kind=? AND id=?", arrayOf(kind, id)) }

    fun question(kind: String, fields: JSONObject): Question {
        val r = core(JSONObject().put("op", "question").put("kind", kind).put("fields", fields).put("forms", JSONArray(read(kind).first.map { it.json() })))
        return Question(r.getString("ask"), r.optString("id"))
    }

    companion object {
        const val CARD = "card"
        const val ADDRESS = "address"
        @Volatile private var instance: Forms? = null
        fun get(ctx: Context): Forms = instance ?: synchronized(this) { instance ?: Forms(ctx.applicationContext).also { instance = it } }

        private fun core(req: JSONObject) = JSONObject(Native.forms(req.toString()))

        /** Page script; [post] = JavaScript that hands the object `o` to the browser. */
        fun captureJs(post: String): String = core(JSONObject().put("op", "capture").put("post", post)).getString("js")

        /** Fills [f] on a page of [origin]; answers ok, none, moved, touched or insecure. */
        fun fillJs(origin: String, f: Form): String = core(JSONObject().put("op", "fill").put("origin", origin).put("form", f.json())).getString("js")

        /** Title and second line of what a page sent. */
        fun title(kind: String, fields: JSONObject): Pair<String, String> {
            val f = Form(kind, "new", Form.fields(fields), 0, 0)
            return core(JSONObject().put("op", "titles").put("forms", JSONArray().put(f.json()))).getJSONArray("titles").getJSONArray(0).let { it.getString(0) to it.getString(1) }
        }
    }
}
