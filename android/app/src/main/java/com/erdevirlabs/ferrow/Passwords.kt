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
    data class Login(val id: Long, val origin: String, val username: String, val password: String, val created: Long, val used: Long, val changed: Long = 0)

    override fun onCreate(db: SQLiteDatabase) {
        db.execSQL("CREATE TABLE logins(id INTEGER PRIMARY KEY AUTOINCREMENT, origin TEXT NOT NULL, username TEXT NOT NULL, " +
            "secret BLOB NOT NULL, created INTEGER, used INTEGER, changed INTEGER, UNIQUE(origin, username))")
        db.execSQL("CREATE INDEX logins_origin ON logins(origin)")
    }

    override fun onUpgrade(db: SQLiteDatabase, old: Int, new: Int) {}

    fun all(): List<Login> = query("SELECT $COLS FROM logins ORDER BY origin, username COLLATE NOCASE", emptyArray())

    /**
     * Logins to offer on a page of [origin]; [name] = the login name already chosen there ("" = none). Which ones and in
     * what order: [PwMatch.offer]. Only offered for a tap; [PasswordUi] labels other hosts.
     */
    fun forOrigin(origin: String, name: String = ""): List<Login> {
        val o = origin(origin) ?: return emptyList()
        val host = Uri.parse(o).host ?: return emptyList()
        val rows = query("SELECT $COLS FROM logins WHERE origin LIKE ? ORDER BY used DESC", arrayOf("%${site(host) ?: host}%"))
        return PwMatch.offer(rows, o, name, ::site)
    }

    /** Logins saved for exactly [origin]. */
    fun on(origin: String): List<Login> = query("SELECT $COLS FROM logins WHERE origin=? ORDER BY used DESC", arrayOf(origin))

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
                out.add(Login(c.getLong(0), c.getString(1), c.getString(2) ?: "", pw, c.getLong(4), c.getLong(5), c.getLong(6)))
            }
        }
        return out
    }

    companion object {
        private const val COLS = "id,origin,username,secret,created,used,changed"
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

        /**
         * Registrable domain of [host] by the Public Suffix List of the core ("m.facebook.com" -> "facebook.com"); null for IP
         * addresses, localhost and hosts that belong to many owners (github.io), which then only match themselves.
         */
        fun site(host: String): String? = Native.registrableDomain(host.lowercase().trimEnd('.')).ifEmpty { null }

        /** scheme://host[:port], lowercase; a bare host gets https. Null for anything that is not http(s). */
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

/** Which saved logins fit a page. Same rules as `fit` and `offer` in desktop/src/vault.rs. */
object PwMatch {
    /** First labels that name the same service: www.shop.com, m.shop.com and login.shop.com are one place to sign in. */
    private val SAME = setOf("www", "m", "mobile", "touch", "login", "signin", "auth", "sso", "id", "account", "accounts", "secure", "giris")

    /** [host] without such labels, never shorter than its registrable domain [site]. */
    private fun service(host: String, site: String): String {
        var h = host
        while (h != site && h.substringBefore('.') in SAME) h = h.substringAfter('.')
        return h
    }

    /**
     * 0 the same origin, 1 the same service (or its http row on an https page), 2 another host of the same registrable
     * domain, null = never offered. [site] = registrable domain; null for an IP address or a shared host itself.
     */
    fun fit(page: String, saved: String, site: (String) -> String?): Int? {
        if (page == saved) return 0
        val (ps, ph, pp) = parts(page)
        val (ss, sh, sp) = parts(saved)
        // A password saved on https never goes to an http page.
        if (pp != sp || !(ss == ps || (ps == "https" && ss == "http"))) return null
        if (ph == sh) return 1
        val s = site(ph) ?: return null
        if (site(sh) != s) return null
        return if (service(ph, s) == service(sh, s)) 1 else 2
    }

    private fun parts(origin: String): Triple<String, String, String> {
        val rest = origin.substringAfter("://")
        val i = rest.lastIndexOf(':').takeIf { it >= 0 && !rest.endsWith(']') } ?: rest.length
        return Triple(origin.substringBefore("://"), rest.substring(0, i), rest.substring(i))
    }

    /**
     * [rows] (last used first) that fit, best first. Other hosts of the domain (mail.firm.com on shop.firm.com) only when
     * this service has no login of its own. One row per name: the best fit, then the password changed last, so an old
     * password saved under a second address is not offered next to the current one. A [name] that is saved leaves only that login.
     */
    fun offer(rows: List<Passwords.Login>, page: String, name: String, site: (String) -> String?): List<Passwords.Login> {
        val fits = rows.mapNotNull { r -> fit(page, r.origin, site)?.let { it to r } }.sortedBy { it.first }
        val near = fits.filter { it.first < 2 }.ifEmpty { fits }
        val best = LinkedHashMap<String, Pair<Int, Passwords.Login>>()
        for (c in near) {
            val key = c.second.username.lowercase()
            val b = best[key]
            if (b == null || (b.first == c.first && c.second.changed > b.second.changed)) best[key] = c
        }
        best[name.lowercase()]?.takeIf { name.isNotEmpty() }?.let { return listOf(it.second) }
        return best.values.map { it.second }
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
