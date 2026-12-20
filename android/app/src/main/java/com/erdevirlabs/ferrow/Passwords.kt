package com.erdevirlabs.ferrow

import android.content.ContentValues
import android.content.Context
import android.database.sqlite.SQLiteDatabase
import android.database.sqlite.SQLiteOpenHelper
import android.net.Uri
import android.security.keystore.KeyGenParameterSpec
import android.security.keystore.KeyProperties
import android.util.Log
import java.security.KeyStore
import java.security.SecureRandom
import java.util.concurrent.Executors
import javax.crypto.Cipher
import javax.crypto.KeyGenerator
import javax.crypto.SecretKey
import javax.crypto.spec.GCMParameterSpec

/**
 * Saved logins in their own database (`passwords.db`). Origin and username are plain text; the
 * password is AES-256-GCM encrypted with a key that never leaves the Android Keystore.
 * All calls block: run them on [io].
 */
class Passwords private constructor(ctx: Context, name: String) : SQLiteOpenHelper(ctx, name, null, 1) {
    data class Login(val id: Long, val origin: String, val username: String, val password: String, val created: Long, val used: Long)

    override fun onCreate(db: SQLiteDatabase) {
        db.execSQL("CREATE TABLE logins(id INTEGER PRIMARY KEY AUTOINCREMENT, origin TEXT NOT NULL, username TEXT NOT NULL, " +
            "secret BLOB NOT NULL, created INTEGER, used INTEGER, changed INTEGER, UNIQUE(origin, username))")
        db.execSQL("CREATE INDEX logins_origin ON logins(origin)")
    }

    override fun onUpgrade(db: SQLiteDatabase, old: Int, new: Int) {}

    fun all(): List<Login> = query("SELECT id,origin,username,secret,created,used FROM logins ORDER BY origin, username COLLATE NOCASE", emptyArray())

    /**
     * Logins for [origin]: the same site first (www / bare twin, http rows on an https page), then other hosts of
     * the same registrable domain (saved on m.facebook.com, now on www.facebook.com), like Chrome's suggestions.
     * Only offered for a tap; [PasswordUi] labels them with their host.
     */
    fun forOrigin(origin: String): List<Login> {
        val o = origin(origin) ?: return emptyList()
        val u = Uri.parse(o)
        val host = u.host ?: return emptyList()
        val port = if (u.port > 0) ":${u.port}" else ""
        val twin = if (host.startsWith("www.")) host.removePrefix("www.") else "www.$host"
        val schemes = if (u.scheme == "https") listOf("https", "http") else listOf("http")
        val near = schemes.flatMap { s -> listOf("$s://$host$port", "$s://$twin$port") }.toSet()
        val site = site(host)
        val rows = if (site == null) {
            val marks = near.joinToString(",") { "?" }
            query("SELECT id,origin,username,secret,created,used FROM logins WHERE origin IN ($marks) ORDER BY used DESC", near.toTypedArray())
        } else {
            query("SELECT id,origin,username,secret,created,used FROM logins WHERE origin LIKE ? ORDER BY used DESC", arrayOf("%$site%"))
                .filter { l ->
                    if (l.origin in near) return@filter true
                    val lu = Uri.parse(l.origin)
                    val h = lu.host ?: return@filter false
                    lu.scheme in schemes && (if (lu.port > 0) ":${lu.port}" else "") == port && (h == site || h.endsWith(".$site"))
                }
        }
        return rows.sortedBy { if (it.origin == o) 0 else if (it.origin in near) 1 else 2 }
    }

    fun save(origin: String, username: String, password: String): Long {
        val o = origin(origin) ?: return -1
        if (password.isEmpty()) return -1
        return put(writableDatabase, o, username, password).first.also { Sync.touch() }
    }

    fun delete(id: Long) { writableDatabase.delete("logins", "id=?", arrayOf(id.toString())); Sync.touch() }

    fun markUsed(id: Long) {
        writableDatabase.update("logins", ContentValues().apply { put("used", System.currentTimeMillis()) }, "id=?", arrayOf(id.toString()))
    }

    /** Changes the username and password of row [id]; false if another login already has that username. */
    fun update(id: Long, username: String, password: String): Boolean = try {
        writableDatabase.update("logins", ContentValues().apply {
            put("username", username); put("secret", Crypto.encrypt(password)); put("changed", System.currentTimeMillis())
        }, "id=?", arrayOf(id.toString())) > 0
    } catch (e: android.database.sqlite.SQLiteConstraintException) { false }.also { if (it) Sync.touch() }

    /** Imports (origin-or-url, username, password) triples; returns how many were added or changed. */
    fun importMany(list: List<Triple<String, String, String>>): Int {
        val db = writableDatabase
        var n = 0
        db.beginTransaction()
        try {
            for ((site, user, pass) in list) {
                val o = origin(site) ?: continue
                if (pass.isEmpty()) continue
                if (put(db, o, user, pass).second) n++
            }
            db.setTransactionSuccessful()
        } finally {
            db.endTransaction()
        }
        if (n > 0) Sync.touch()
        return n
    }

    /** No UPSERT (old SQLite): update when the username exists, else insert. Returns id and whether anything changed. */
    private fun put(db: SQLiteDatabase, origin: String, username: String, password: String): Pair<Long, Boolean> {
        val now = System.currentTimeMillis()
        db.rawQuery("SELECT id,secret FROM logins WHERE origin=? AND username=?", arrayOf(origin, username)).use { c ->
            if (c.moveToFirst()) {
                val id = c.getLong(0)
                val same = try { Crypto.decrypt(c.getBlob(1)) == password } catch (e: Exception) { false }
                if (same) return id to false
                db.update("logins", ContentValues().apply { put("secret", Crypto.encrypt(password)); put("changed", now) }, "id=?", arrayOf(id.toString()))
                return id to true
            }
        }
        val id = db.insertWithOnConflict("logins", null, ContentValues().apply {
            put("origin", origin); put("username", username); put("secret", Crypto.encrypt(password))
            put("created", now); put("used", now); put("changed", now)
        }, SQLiteDatabase.CONFLICT_IGNORE)
        return id to (id != -1L)
    }

    /** A login row as stored (password still encrypted with the shared Keystore key). */
    class Raw(val origin: String, val username: String, val secret: ByteArray, val created: Long, val used: Long, val changed: Long)

    fun raw(): List<Raw> {
        val out = ArrayList<Raw>()
        readableDatabase.rawQuery("SELECT origin,username,secret,created,used,changed FROM logins", null).use { c ->
            while (c.moveToNext()) out.add(Raw(c.getString(0), c.getString(1) ?: "", c.getBlob(2), c.getLong(3), c.getLong(4), c.getLong(5)))
        }
        return out
    }

    /**
     * Merges rows of another profile: a new origin + username is added, a known one takes the other
     * password only when that was changed later. Returns how many rows were added or changed.
     */
    fun mergeRaw(rows: List<Raw>): Int {
        val db = writableDatabase
        var n = 0
        db.beginTransaction()
        try {
            for (r in rows) {
                val known = db.rawQuery("SELECT id,changed FROM logins WHERE origin=? AND username=?", arrayOf(r.origin, r.username)).use { c ->
                    if (c.moveToFirst()) c.getLong(0) to c.getLong(1) else null
                }
                val v = ContentValues().apply { put("secret", r.secret); put("changed", r.changed); put("used", r.used) }
                if (known == null) {
                    v.put("origin", r.origin); v.put("username", r.username); v.put("created", r.created)
                    if (db.insertWithOnConflict("logins", null, v, SQLiteDatabase.CONFLICT_IGNORE) != -1L) n++
                } else if (r.changed > known.second) {
                    db.update("logins", v, "id=?", arrayOf(known.first.toString())); n++
                }
            }
            db.setTransactionSuccessful()
        } finally {
            db.endTransaction()
        }
        if (n > 0) Sync.touch()
        return n
    }

    /** A login for sync, decrypted (in memory only). */
    class SyncLogin(val origin: String, val username: String, val password: String, val created: Long, val changed: Long)

    /** All logins the key can open, for sync. */
    fun forSync(): List<SyncLogin> {
        val out = ArrayList<SyncLogin>()
        readableDatabase.rawQuery("SELECT origin,username,secret,created,changed FROM logins", null).use { c ->
            while (c.moveToNext()) {
                val pw = try { Crypto.decrypt(c.getBlob(2)) } catch (e: Exception) { continue }
                out.add(SyncLogin(c.getString(0), c.getString(1) ?: "", pw, c.getLong(3), c.getLong(4)))
            }
        }
        return out
    }

    /** Sync apply: the login ends up exactly as given (password, created, changed); no change signal. */
    fun putSync(origin: String, username: String, password: String, created: Long, changed: Long) {
        val db = writableDatabase
        val v = ContentValues().apply { put("secret", Crypto.encrypt(password)); put("created", created); put("changed", changed) }
        if (db.update("logins", v, "origin=? AND username=?", arrayOf(origin, username)) == 0) {
            v.put("origin", origin); v.put("username", username); v.put("used", 0L)
            db.insertWithOnConflict("logins", null, v, SQLiteDatabase.CONFLICT_IGNORE)
        }
    }

    /** Sync apply: deletes a login; no change signal. */
    fun deleteLogin(origin: String, username: String) { writableDatabase.delete("logins", "origin=? AND username=?", arrayOf(origin, username)) }

    private fun query(sql: String, args: Array<String>): List<Login> {
        val out = ArrayList<Login>()
        readableDatabase.rawQuery(sql, args).use { c ->
            while (c.moveToNext()) {
                // A row the key cannot open (key lost after a restore) is skipped, never shown empty.
                val pw = try { Crypto.decrypt(c.getBlob(3)) } catch (e: Exception) { Log.w(TAG, "cannot decrypt login ${c.getLong(0)}"); continue }
                out.add(Login(c.getLong(0), c.getString(1), c.getString(2) ?: "", pw, c.getLong(4), c.getLong(5)))
            }
        }
        return out
    }

    companion object {
        private const val TAG = "FerrowPasswords"
        @Volatile private var instance: Passwords? = null
        /** This process's profile (`passwords.db`, or `p<n>_passwords.db`). */
        fun get(ctx: Context): Passwords = instance ?: synchronized(this) { instance ?: Passwords(ctx.applicationContext, Profile.name("passwords.db")).also { instance = it } }

        /** Another profile's logins (copy between profiles); the caller closes it. Same Keystore key for all profiles. */
        fun open(ctx: Context, slot: Int): Passwords = Passwords(ctx.applicationContext, Profile.name("passwords.db", slot))

        /** Encrypts a small secret (the sync passphrase) with the Keystore key of the password store. */
        fun seal(s: String): ByteArray = Crypto.encrypt(s)
        fun unseal(b: ByteArray): String = Crypto.decrypt(b)

        /** Single background thread for password database work. */
        val io = Executors.newSingleThreadExecutor { r -> Thread(r, "passwords").apply { isDaemon = true } }

        /** scheme://host[:port], lowercase; a bare host gets https. Null for anything that is not http(s). */
        /** Shared hosting where every subdomain is a different owner: never match across them. */
        private val SHARED = setOf("github.io", "gitlab.io", "herokuapp.com", "blogspot.com", "appspot.com", "netlify.app",
            "vercel.app", "pages.dev", "workers.dev", "web.app", "firebaseapp.com", "azurewebsites.net", "cloudfront.net",
            "wordpress.com", "tumblr.com", "glitch.me", "onrender.com", "fly.dev", "surge.sh", "ngrok.io", "ngrok-free.app",
            "s3.amazonaws.com", "myshopify.com", "wixsite.com", "weebly.com", "substack.com", "neocities.org")
        /** Second-level labels under country domains (example.com.tr, example.co.uk). */
        private val SLD = setOf("co", "com", "net", "org", "gov", "edu", "ac", "gen", "biz", "info", "web", "bel", "av",
            "k12", "tv", "ne", "or", "go", "mil", "nom", "ltd", "plc", "sch", "me")

        /** Registrable domain of [host] ("m.facebook.com" -> "facebook.com"); null for IPs, localhost and shared hosting. */
        fun site(host: String): String? {
            val h = host.lowercase().trimEnd('.')
            if (h.isEmpty() || !h.contains('.') || h.first().isDigit() && h.all { it.isDigit() || it == '.' } || h.contains(':')) return null
            val parts = h.split('.')
            if (SHARED.any { h == it || h.endsWith(".$it") }) {
                val shared = SHARED.first { h == it || h.endsWith(".$it") }
                val n = shared.count { it == '.' } + 2
                return if (parts.size >= n) parts.takeLast(n).joinToString(".") else null
            }
            val n = if (parts.size >= 3 && parts.last().length == 2 && parts[parts.size - 2] in SLD) 3 else 2
            return if (parts.size >= n) parts.takeLast(n).joinToString(".") else null
        }

        fun origin(url: String?): String? {
            var s = url?.trim() ?: return null
            if (s.isEmpty()) return null
            if (!s.contains("://")) s = "https://$s"
            val u = try { Uri.parse(s) } catch (e: Exception) { return null }
            val scheme = u.scheme?.lowercase() ?: return null
            if (scheme != "http" && scheme != "https") return null
            val host = u.host?.lowercase()?.trimEnd('.')?.takeIf { it.isNotEmpty() } ?: return null
            val port = u.port
            val keep = port > 0 && !(scheme == "http" && port == 80) && !(scheme == "https" && port == 443)
            return "$scheme://$host" + (if (keep) ":$port" else "")
        }

        private const val LOWER = "abcdefghijkmnopqrstuvwxyz"
        private const val UPPER = "ABCDEFGHJKLMNPQRSTUVWXYZ"
        private const val DIGITS = "23456789"
        private const val SYMBOLS = "!@#$%^&*-_=+?"

        /** Strong random password: [length] chars with at least one lower, upper, digit and symbol. */
        fun generate(length: Int = 16): String {
            val r = SecureRandom()
            val all = LOWER + UPPER + DIGITS + SYMBOLS
            val chars = mutableListOf(LOWER[r.nextInt(LOWER.length)], UPPER[r.nextInt(UPPER.length)],
                DIGITS[r.nextInt(DIGITS.length)], SYMBOLS[r.nextInt(SYMBOLS.length)])
            while (chars.size < length) chars.add(all[r.nextInt(all.length)])
            for (i in chars.indices.reversed()) { val j = r.nextInt(i + 1); val t = chars[i]; chars[i] = chars[j]; chars[j] = t }
            return chars.joinToString("")
        }
    }
}

/** AES-256-GCM with a non-exportable Android Keystore key. Blob = iv length, iv, ciphertext+tag. */
private object Crypto {
    private const val ALIAS = "ferrow_passwords"
    @Volatile private var cached: SecretKey? = null

    @Synchronized private fun key(): SecretKey {
        cached?.let { return it }
        val ks = KeyStore.getInstance("AndroidKeyStore").apply { load(null) }
        val k = (ks.getKey(ALIAS, null) as? SecretKey) ?: KeyGenerator.getInstance(KeyProperties.KEY_ALGORITHM_AES, "AndroidKeyStore").run {
            init(KeyGenParameterSpec.Builder(ALIAS, KeyProperties.PURPOSE_ENCRYPT or KeyProperties.PURPOSE_DECRYPT)
                .setBlockModes(KeyProperties.BLOCK_MODE_GCM)
                .setEncryptionPaddings(KeyProperties.ENCRYPTION_PADDING_NONE)
                .setKeySize(256)
                .build())
            generateKey()
        }
        cached = k
        return k
    }

    fun encrypt(plain: String): ByteArray {
        val c = Cipher.getInstance("AES/GCM/NoPadding")
        c.init(Cipher.ENCRYPT_MODE, key())
        val iv = c.iv
        val ct = c.doFinal(plain.toByteArray(Charsets.UTF_8))
        return byteArrayOf(iv.size.toByte()) + iv + ct
    }

    fun decrypt(blob: ByteArray): String {
        val n = blob[0].toInt()
        require(n in 12..16 && blob.size > 1 + n)
        val c = Cipher.getInstance("AES/GCM/NoPadding")
        c.init(Cipher.DECRYPT_MODE, key(), GCMParameterSpec(128, blob, 1, n))
        return String(c.doFinal(blob, 1 + n, blob.size - 1 - n), Charsets.UTF_8)
    }
}
