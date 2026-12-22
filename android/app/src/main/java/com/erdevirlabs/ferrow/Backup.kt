package com.erdevirlabs.ferrow

import android.content.Context
import android.database.sqlite.SQLiteDatabase
import android.net.Uri
import android.provider.OpenableColumns
import android.util.Base64
import android.util.JsonReader
import android.util.JsonToken
import android.util.JsonWriter
import org.json.JSONArray
import org.json.JSONObject
import java.io.BufferedReader
import java.io.File
import java.io.InputStream
import java.io.InputStreamReader
import java.io.OutputStreamWriter
import java.io.RandomAccessFile
import java.io.Reader
import java.io.Writer
import java.security.SecureRandom
import java.time.Instant
import java.time.LocalDateTime
import java.time.OffsetDateTime
import java.time.ZoneId
import java.time.format.DateTimeFormatter
import javax.crypto.Cipher
import javax.crypto.SecretKeyFactory
import javax.crypto.spec.GCMParameterSpec
import javax.crypto.spec.PBEKeySpec
import javax.crypto.spec.SecretKeySpec

/** Streaming RFC 4180 CSV reader: quoted fields, doubled quotes, line breaks inside quotes, CRLF or LF, UTF-8 BOM. */
object Csv {
    /** Calls [onRow] for every record; return false from it to stop. */
    fun parse(input: Reader, onRow: (List<String>) -> Boolean) {
        val r = if (input is BufferedReader) input else BufferedReader(input, 64 * 1024)
        val row = ArrayList<String>()
        val field = StringBuilder()
        var quoted = false
        var first = true
        var any = false
        while (true) {
            val c = r.read()
            if (c == -1) break
            if (first) { first = false; if (c == 0xFEFF) continue }
            val ch = c.toChar()
            any = true
            if (quoted) {
                if (ch == '"') {
                    r.mark(1)
                    val n = r.read()
                    if (n == '"'.code) field.append('"') else { quoted = false; if (n != -1) r.reset() }
                } else field.append(ch)
                continue
            }
            when (ch) {
                '"' -> if (field.isEmpty()) quoted = true else field.append(ch)
                ',' -> { row.add(field.toString()); field.setLength(0) }
                '\r' -> {}
                '\n' -> {
                    row.add(field.toString()); field.setLength(0)
                    val done = !(row.size == 1 && row[0].isEmpty()) && !onRow(ArrayList(row))
                    row.clear(); any = false
                    if (done) return
                }
                else -> field.append(ch)
            }
        }
        if (any) {
            row.add(field.toString())
            if (!(row.size == 1 && row[0].isEmpty())) onRow(row)
        }
    }

    fun field(s: String): String =
        if (s.any { it == ',' || it == '"' || it == '\n' || it == '\r' }) "\"" + s.replace("\"", "\"\"") + "\"" else s

    fun line(vararg fields: String) = fields.joinToString(",") { field(it) } + "\r\n"
}

/**
 * Import from other browsers' export files and export of Ferrow's own data.
 * Everything here blocks: call it from a background thread.
 */
object Backup {
    const val FORMAT = "ferrow-backup"
    const val VERSION = 1
    private const val MAX_HISTORY = 100_000
    private const val BATCH = 2_000
    private const val ITERATIONS = 210_000
    /** Microseconds between 1601-01-01 (Windows/Chrome epoch) and 1970-01-01. */
    private const val EPOCH_1601_US = 11_644_473_600_000_000L
    private val SKIP_PREFS = setOf("lastUpdateCheck", "laterUpdate", "laterUpdateAt", "engineCheckAt", "engineLatest", "engineSeen")

    enum class Kind(val label: String) {
        PASSWORDS_CSV("Passwords (CSV)"), HISTORY_CSV("History (CSV)"), BOOKMARKS_HTML("Bookmarks (HTML)"),
        CHROME_BOOKMARKS("Chrome bookmarks file"), TAKEOUT_HISTORY("Google Takeout history"), FERROW("Ferrow backup"),
        CHROME_HISTORY("Chrome history database"), FIREFOX_PLACES("Firefox places.sqlite"), UNKNOWN("Unknown file"),
    }

    /** What one picked file brought in. */
    class Result(val name: String) {
        var kind = Kind.UNKNOWN
        var bookmarks = 0
        var history = 0
        var passwords = 0
        var skipped = 0
        var notes = 0
        var extensions = 0
        var settings = false
        var error: String? = null

        fun summary(): String {
            error?.let { return it }
            val parts = ArrayList<String>()
            if (bookmarks > 0) parts += "${Sheet.fmt(bookmarks.toLong())} bookmarks"
            if (history > 0) parts += "${Sheet.fmt(history.toLong())} history entries"
            if (passwords > 0) parts += "${Sheet.fmt(passwords.toLong())} passwords"
            if (notes > 0) parts += "$notes notes"
            if (extensions > 0) parts += "$extensions extensions"
            if (settings) parts += "settings"
            if (skipped > 0) parts += "${Sheet.fmt(skipped.toLong())} skipped"
            return if (parts.isEmpty()) "Nothing new found" else parts.joinToString(" · ")
        }
    }

    class Detected(val uri: Uri, val name: String, val kind: Kind, val hasPasswords: Boolean, val db: File?)

    class WrongPassphrase : Exception("Wrong passphrase")

    // ------------------------------------------------------------------ time helpers

    fun chromeTimeToMs(us: Long): Long = if (us <= 0) 0 else (us - EPOCH_1601_US) / 1000

    /** Seconds, milliseconds or microseconds since 1970 (guessed from the size) to ms. */
    fun anyEpochToMs(v: Long): Long = when {
        v <= 0 -> 0
        v > 100_000_000_000_000L -> v / 1000      // microseconds
        v > 100_000_000_000L -> v                 // milliseconds
        else -> v * 1000                          // seconds
    }

    fun parseTime(s: String): Long {
        val t = s.trim()
        if (t.isEmpty()) return 0
        t.toLongOrNull()?.let { return anyEpochToMs(it) }
        t.toDoubleOrNull()?.let { return anyEpochToMs(it.toLong()) }
        return try { Instant.parse(t).toEpochMilli() } catch (e: Exception) {
            try { OffsetDateTime.parse(t).toInstant().toEpochMilli() } catch (e: Exception) {
                try { LocalDateTime.parse(t.replace(' ', 'T')).atZone(ZoneId.systemDefault()).toInstant().toEpochMilli() } catch (e: Exception) { 0 }
            }
        }
    }

    private fun isWeb(url: String) = url.startsWith("http://", true) || url.startsWith("https://", true)

    // ------------------------------------------------------------------ detection

    fun displayName(ctx: Context, uri: Uri): String = try {
        ctx.contentResolver.query(uri, arrayOf(OpenableColumns.DISPLAY_NAME), null, null, null)?.use { c ->
            if (c.moveToFirst()) c.getString(0) else null
        } ?: uri.lastPathSegment ?: "file"
    } catch (e: Exception) { uri.lastPathSegment ?: "file" }

    private fun open(ctx: Context, uri: Uri): InputStream = ctx.contentResolver.openInputStream(uri) ?: throw IllegalStateException("Cannot open the file")

    /** Looks at the file content (not the name) to find out what it is. SQLite files are copied to the cache. */
    fun detect(ctx: Context, uri: Uri, index: Int): Detected {
        val name = displayName(ctx, uri)
        val head = ByteArray(8192)
        val n = open(ctx, uri).use { s ->
            var off = 0
            while (off < head.size) { val r = s.read(head, off, head.size - off); if (r <= 0) break; off += r }
            off
        }
        if (n >= 16 && String(head, 0, 15, Charsets.US_ASCII) == "SQLite format 3") {
            val f = File(ctx.cacheDir, "import_$index.db")
            File(ctx.cacheDir, "import_$index.db-journal").delete()
            open(ctx, uri).use { s -> f.outputStream().use { s.copyTo(it, 256 * 1024) } }
            // WAL databases (Firefox, newer Chrome) need a -shm file to open read-only; switch the copy to rollback mode.
            RandomAccessFile(f, "rw").use { raf -> if (raf.length() > 20) { raf.seek(18); raf.write(1); raf.write(1) } }
            val kind = try {
                SQLiteDatabase.openDatabase(f.path, null, SQLiteDatabase.OPEN_READONLY).use { db ->
                    val tables = db.rawQuery("SELECT name FROM sqlite_master WHERE type='table'", null).use { c ->
                        val s = HashSet<String>(); while (c.moveToNext()) s.add(c.getString(0)); s
                    }
                    when {
                        "moz_places" in tables -> Kind.FIREFOX_PLACES
                        "urls" in tables -> Kind.CHROME_HISTORY
                        else -> Kind.UNKNOWN
                    }
                }
            } catch (e: Exception) { Kind.UNKNOWN }
            if (kind == Kind.UNKNOWN) f.delete()
            return Detected(uri, name, kind, false, if (kind == Kind.UNKNOWN) null else f)
        }
        var text = String(head, 0, n, Charsets.UTF_8).removePrefix("\uFEFF")
        val trimmed = text.trimStart()
        val kind = when {
            trimmed.startsWith("{") || trimmed.startsWith("[") -> when {
                text.contains("\"$FORMAT\"") -> Kind.FERROW
                text.contains("\"Browser History\"") -> Kind.TAKEOUT_HISTORY
                text.contains("\"roots\"") -> Kind.CHROME_BOOKMARKS
                else -> Kind.UNKNOWN
            }
            trimmed.startsWith("<") || text.contains("NETSCAPE-Bookmark-file", true) ||
                Regex("<a\\s[^>]*href", RegexOption.IGNORE_CASE).containsMatchIn(text) -> Kind.BOOKMARKS_HTML
            else -> {
                val header = text.lineSequence().firstOrNull()?.lowercase() ?: ""
                when {
                    header.contains("password") -> Kind.PASSWORDS_CSV
                    header.contains("url") -> Kind.HISTORY_CSV
                    else -> Kind.UNKNOWN
                }
            }
        }
        text = ""
        val hasPw = kind == Kind.FERROW && Regex("\"hasPasswords\"\\s*:\\s*true").containsMatchIn(String(head, 0, n, Charsets.UTF_8))
        return Detected(uri, name, kind, hasPw, null)
    }

    // ------------------------------------------------------------------ import

    /** Imports one detected file. [passphrase] is needed only for a Ferrow backup with passwords. */
    fun import(ctx: Context, d: Detected, passphrase: String?): Result {
        val res = Result(d.name).apply { kind = d.kind }
        try {
            when (d.kind) {
                Kind.PASSWORDS_CSV -> importPasswordsCsv(ctx, d.uri, res)
                Kind.HISTORY_CSV -> importHistoryCsv(ctx, d.uri, res)
                Kind.BOOKMARKS_HTML -> importBookmarksHtml(ctx, d.uri, res)
                Kind.CHROME_BOOKMARKS -> importChromeBookmarks(ctx, d.uri, res)
                Kind.TAKEOUT_HISTORY -> importTakeout(ctx, d.uri, res)
                Kind.CHROME_HISTORY -> importChromeHistory(ctx, d.db!!, res)
                Kind.FIREFOX_PLACES -> importFirefox(ctx, d.db!!, res)
                Kind.FERROW -> importFerrow(ctx, d.uri, passphrase, res)
                Kind.UNKNOWN -> res.error = "Not a file Ferrow can import"
            }
        } catch (e: WrongPassphrase) {
            res.error = "Wrong passphrase: passwords were not imported"
        } catch (e: OutOfMemoryError) {
            res.error = "The file is too big"
        } catch (e: Exception) {
            res.error = "Could not read the file: ${e.message ?: e.javaClass.simpleName}"
        } finally {
            d.db?.delete()
        }
        return res
    }

    private fun reader(ctx: Context, uri: Uri): BufferedReader = BufferedReader(InputStreamReader(open(ctx, uri), Charsets.UTF_8), 64 * 1024)

    private fun headerIndex(header: List<String>, vararg names: String): Int {
        val h = header.map { it.trim().removePrefix("\uFEFF").lowercase() }
        for (n in names) { val i = h.indexOf(n); if (i >= 0) return i }
        return -1
    }

    private fun importPasswordsCsv(ctx: Context, uri: Uri, res: Result) {
        val rows = ArrayList<Triple<String, String, String>>()
        var header: List<String>? = null
        var iu = -1; var iuser = -1; var ip = -1
        var total = 0
        reader(ctx, uri).use { r ->
            Csv.parse(r) { row ->
                if (header == null) {
                    header = row
                    iu = headerIndex(row, "url", "origin", "login_uri", "website", "web site", "uri", "login url", "hostname", "origin_url")
                    iuser = headerIndex(row, "username", "login_username", "login", "user", "user name", "email", "username_value")
                    ip = headerIndex(row, "password", "login_password", "pass", "password_value")
                    if (iu < 0 || ip < 0) throw IllegalStateException("No url or password column in this CSV")
                    return@parse true
                }
                total++
                val url = row.getOrNull(iu)?.trim() ?: ""
                val pass = row.getOrNull(ip) ?: ""
                val user = if (iuser >= 0) row.getOrNull(iuser) ?: "" else ""
                if (url.isEmpty() || pass.isEmpty() || Passwords.origin(url) == null) res.skipped++
                else rows.add(Triple(url, user, pass))
                true
            }
        }
        val added = Passwords.get(ctx).importMany(rows)
        res.passwords = added
        res.skipped += rows.size - added
        if (total == 0) res.error = "The CSV file has no passwords"
    }

    private fun importHistoryCsv(ctx: Context, uri: Uri, res: Result) {
        val store = Store.get(ctx)
        val batch = ArrayList<Store.Visit>(BATCH)
        var header: List<String>? = null
        var iu = -1; var ititle = -1; var iv = -1; var itime = -1
        reader(ctx, uri).use { r ->
            Csv.parse(r) { row ->
                if (header == null) {
                    header = row
                    iu = headerIndex(row, "url", "uri", "address")
                    ititle = headerIndex(row, "title", "name")
                    iv = headerIndex(row, "visit_count", "visits", "visitcount", "count")
                    itime = headerIndex(row, "last_visit", "last_visit_time", "last_visit_date", "time", "date", "visit_time", "timestamp")
                    if (iu < 0) throw IllegalStateException("No url column in this CSV")
                    return@parse true
                }
                val url = row.getOrNull(iu)?.trim() ?: ""
                if (!isWeb(url)) { res.skipped++; return@parse true }
                batch.add(Store.Visit(url, if (ititle >= 0) row.getOrNull(ititle) ?: "" else "",
                    if (iv >= 0) row.getOrNull(iv)?.trim()?.toIntOrNull() ?: 1 else 1,
                    if (itime >= 0) parseTime(row.getOrNull(itime) ?: "") else 0))
                if (batch.size >= BATCH) { res.history += store.addHistory(batch); batch.clear() }
                res.history + batch.size < MAX_HISTORY
            }
        }
        res.history += store.addHistory(batch)
    }

    private val ANCHOR = Regex("<a\\s([^>]*)>(.*?)</a>", setOf(RegexOption.IGNORE_CASE, RegexOption.DOT_MATCHES_ALL))
    private val HREF = Regex("href\\s*=\\s*(\"([^\"]*)\"|'([^']*)'|([^\\s>]+))", RegexOption.IGNORE_CASE)
    private val ADD_DATE = Regex("add_date\\s*=\\s*\"?(\\d+)", RegexOption.IGNORE_CASE)
    private val TAG = Regex("<[^>]*>")

    fun htmlDecode(s: String): String {
        if (!s.contains('&')) return s
        return Regex("&(#x[0-9a-fA-F]+|#\\d+|amp|lt|gt|quot|apos|#39|nbsp);").replace(s) { m ->
            val e = m.groupValues[1]
            when {
                e == "amp" -> "&"; e == "lt" -> "<"; e == "gt" -> ">"; e == "quot" -> "\""; e == "apos" -> "'"; e == "nbsp" -> " "
                e.startsWith("#x") -> e.substring(2).toIntOrNull(16)?.let { String(Character.toChars(it)) } ?: m.value
                e.startsWith("#") -> e.substring(1).toIntOrNull()?.let { String(Character.toChars(it)) } ?: m.value
                else -> m.value
            }
        }
    }

    fun htmlEscape(s: String) = s.replace("&", "&amp;").replace("<", "&lt;").replace(">", "&gt;").replace("\"", "&quot;")

    private fun importBookmarksHtml(ctx: Context, uri: Uri, res: Result) {
        // Bookmark files are small; read in 1 MB windows and keep the unfinished tail for the next window.
        val rows = ArrayList<Store.Entry>()
        val now = System.currentTimeMillis()
        reader(ctx, uri).use { r ->
            val buf = CharArray(1 shl 20)
            var carry = ""
            while (true) {
                val n = r.read(buf)
                if (n <= 0 && carry.isEmpty()) break
                val text = carry + (if (n > 0) String(buf, 0, n) else "")
                var end = 0
                for (m in ANCHOR.findAll(text)) {
                    end = m.range.last + 1
                    val attrs = m.groupValues[1]
                    val h = HREF.find(attrs) ?: continue
                    val url = htmlDecode(h.groupValues[2].ifEmpty { h.groupValues[3] }.ifEmpty { h.groupValues[4] }).trim()
                    if (!isWeb(url)) { res.skipped++; continue }
                    val title = htmlDecode(TAG.replace(m.groupValues[2], "")).trim()
                    val added = ADD_DATE.find(attrs)?.groupValues?.get(1)?.toLongOrNull()?.let { anyEpochToMs(it) } ?: 0
                    rows.add(Store.Entry(url, title, if (added > 0) added else now, true))
                }
                if (n <= 0) break
                // Keep text after the last full anchor (at most 64 KB) in case an anchor spans two windows.
                carry = text.substring(end).takeLast(65_536)
            }
        }
        val added = Store.get(ctx).addBookmarks(rows.distinctBy { it.url })
        res.bookmarks = added
    }

    private fun importChromeBookmarks(ctx: Context, uri: Uri, res: Result) {
        val rows = ArrayList<Store.Entry>()
        val now = System.currentTimeMillis()
        fun node(j: JsonReader) {
            var type = ""; var url = ""; var name = ""; var added = 0L
            j.beginObject()
            while (j.hasNext()) {
                when (j.nextName()) {
                    "type" -> type = j.nextString()
                    "url" -> url = j.nextString()
                    "name" -> name = j.nextString()
                    "date_added" -> added = (if (j.peek() == JsonToken.NUMBER) j.nextLong() else j.nextString().toLongOrNull()) ?: 0
                    "children" -> { j.beginArray(); while (j.hasNext()) node(j); j.endArray() }
                    else -> j.skipValue()
                }
            }
            j.endObject()
            if (type == "url") {
                if (isWeb(url)) rows.add(Store.Entry(url, name, chromeTimeToMs(added).takeIf { it > 0 } ?: now, true)) else res.skipped++
            }
        }
        JsonReader(reader(ctx, uri)).use { j ->
            j.beginObject()
            while (j.hasNext()) {
                if (j.nextName() == "roots") {
                    j.beginObject()
                    while (j.hasNext()) {
                        j.nextName()
                        if (j.peek() == JsonToken.BEGIN_OBJECT) node(j) else j.skipValue()
                    }
                    j.endObject()
                } else j.skipValue()
            }
            j.endObject()
        }
        res.bookmarks = Store.get(ctx).addBookmarks(rows.distinctBy { it.url })
    }

    private fun importTakeout(ctx: Context, uri: Uri, res: Result) {
        // One Takeout entry per visit; fold visits per URL.
        val map = LinkedHashMap<String, Store.Visit>()
        JsonReader(reader(ctx, uri)).use { j ->
            j.beginObject()
            while (j.hasNext()) {
                if (j.nextName() != "Browser History") { j.skipValue(); continue }
                j.beginArray()
                while (j.hasNext()) {
                    var url = ""; var title = ""; var time = 0L
                    j.beginObject()
                    while (j.hasNext()) {
                        when (j.nextName()) {
                            "url" -> url = j.nextString()
                            "title" -> title = j.nextString()
                            "time_usec" -> time = (if (j.peek() == JsonToken.NUMBER) j.nextLong() else j.nextString().toLongOrNull()) ?: 0
                            else -> j.skipValue()
                        }
                    }
                    j.endObject()
                    if (!isWeb(url)) { res.skipped++; continue }
                    val ms = time / 1000
                    val old = map[url]
                    if (old != null) map[url] = Store.Visit(url, old.title.ifEmpty { title }, old.visits + 1, maxOf(old.last, ms))
                    else if (map.size < MAX_HISTORY) map[url] = Store.Visit(url, title, 1, ms)
                    else res.skipped++
                }
                j.endArray()
            }
            j.endObject()
        }
        val store = Store.get(ctx)
        map.values.chunked(BATCH).forEach { res.history += store.addHistory(it) }
    }

    private fun importChromeHistory(ctx: Context, f: File, res: Result) {
        val store = Store.get(ctx)
        SQLiteDatabase.openDatabase(f.path, null, SQLiteDatabase.OPEN_READONLY).use { db ->
            val batch = ArrayList<Store.Visit>(BATCH)
            db.rawQuery("SELECT url,title,visit_count,last_visit_time FROM urls ORDER BY last_visit_time DESC LIMIT $MAX_HISTORY", null).use { c ->
                while (c.moveToNext()) {
                    val url = c.getString(0) ?: continue
                    if (!isWeb(url)) { res.skipped++; continue }
                    batch.add(Store.Visit(url, c.getString(1) ?: "", c.getInt(2), chromeTimeToMs(c.getLong(3))))
                    if (batch.size >= BATCH) { res.history += store.addHistory(batch); batch.clear() }
                }
            }
            res.history += store.addHistory(batch)
        }
    }

    private fun importFirefox(ctx: Context, f: File, res: Result) {
        val store = Store.get(ctx)
        SQLiteDatabase.openDatabase(f.path, null, SQLiteDatabase.OPEN_READONLY).use { db ->
            val batch = ArrayList<Store.Visit>(BATCH)
            db.rawQuery("SELECT url,title,visit_count,last_visit_date FROM moz_places WHERE last_visit_date IS NOT NULL ORDER BY last_visit_date DESC LIMIT $MAX_HISTORY", null).use { c ->
                while (c.moveToNext()) {
                    val url = c.getString(0) ?: continue
                    if (!isWeb(url)) { res.skipped++; continue }
                    batch.add(Store.Visit(url, c.getString(1) ?: "", c.getInt(2), c.getLong(3) / 1000))
                    if (batch.size >= BATCH) { res.history += store.addHistory(batch); batch.clear() }
                }
            }
            res.history += store.addHistory(batch)
            val marks = ArrayList<Store.Entry>()
            db.rawQuery("SELECT p.url, b.title, b.dateAdded FROM moz_bookmarks b JOIN moz_places p ON b.fk=p.id WHERE b.type=1", null).use { c ->
                while (c.moveToNext()) {
                    val url = c.getString(0) ?: continue
                    if (!isWeb(url)) continue
                    marks.add(Store.Entry(url, c.getString(1) ?: "", c.getLong(2) / 1000, true))
                }
            }
            res.bookmarks = store.addBookmarks(marks.distinctBy { it.url })
        }
    }

    // ------------------------------------------------------------------ Ferrow backup

    private fun importFerrow(ctx: Context, uri: Uri, passphrase: String?, res: Result) {
        val store = Store.get(ctx)
        var wrongPass = false
        JsonReader(reader(ctx, uri)).use { j ->
            j.beginObject()
            while (j.hasNext()) {
                when (j.nextName()) {
                    "format" -> if (j.nextString() != FORMAT) throw IllegalStateException("Not a Ferrow backup")
                    "bookmarks" -> {
                        val rows = ArrayList<Store.Entry>()
                        j.beginArray()
                        while (j.hasNext()) {
                            var url = ""; var title = ""; var created = 0L
                            j.beginObject()
                            while (j.hasNext()) when (j.nextName()) {
                                "url" -> url = j.nextString(); "title" -> title = j.nextString(); "created" -> created = j.nextLong(); else -> j.skipValue()
                            }
                            j.endObject()
                            if (isWeb(url)) rows.add(Store.Entry(url, title, created, true)) else res.skipped++
                        }
                        j.endArray()
                        res.bookmarks += store.addBookmarks(rows)
                    }
                    "history" -> {
                        val batch = ArrayList<Store.Visit>(BATCH)
                        j.beginArray()
                        while (j.hasNext()) {
                            var url = ""; var title = ""; var visits = 1; var last = 0L
                            j.beginObject()
                            while (j.hasNext()) when (j.nextName()) {
                                "url" -> url = j.nextString(); "title" -> title = j.nextString()
                                "visits" -> visits = j.nextInt(); "last" -> last = j.nextLong(); else -> j.skipValue()
                            }
                            j.endObject()
                            if (!isWeb(url)) { res.skipped++; continue }
                            batch.add(Store.Visit(url, title, visits, last))
                            if (batch.size >= BATCH) { res.history += store.addHistory(batch); batch.clear() }
                        }
                        j.endArray()
                        res.history += store.addHistory(batch)
                    }
                    "settings" -> { readSettings(ctx, j); res.settings = true }
                    "notes" -> res.notes = readNotes(ctx, j)
                    "extensions" -> res.extensions = readExtensions(ctx, j)
                    "passwords" -> {
                        if (passphrase.isNullOrEmpty()) { j.skipValue(); res.skipped++ }
                        else try { res.passwords = readPasswords(ctx, j, passphrase) } catch (e: WrongPassphrase) { wrongPass = true }
                    }
                    else -> j.skipValue()
                }
            }
            j.endObject()
        }
        if (res.extensions > 0) Extensions.load(ctx)
        if (wrongPass) res.error = "Wrong passphrase: passwords were not imported. " + res.copyWithoutError()
    }

    private fun Result.copyWithoutError(): String = Result(name).also {
        it.bookmarks = bookmarks; it.history = history; it.notes = notes; it.extensions = extensions; it.settings = settings; it.skipped = skipped
    }.summary()

    private fun readSettings(ctx: Context, j: JsonReader) {
        val ed = Prefs(ctx).sp.edit()
        j.beginObject()
        while (j.hasNext()) {
            val key = j.nextName()
            var t = ""; var str: String? = null; var bool = false; var num = 0L; var set: MutableSet<String>? = null
            j.beginObject()
            while (j.hasNext()) when (j.nextName()) {
                "t" -> t = j.nextString()
                "v" -> when (j.peek()) {
                    JsonToken.BOOLEAN -> bool = j.nextBoolean()
                    JsonToken.NUMBER -> { val s = j.nextString(); num = s.toDoubleOrNull()?.toLong() ?: 0 }
                    JsonToken.BEGIN_ARRAY -> { set = HashSet(); j.beginArray(); while (j.hasNext()) set!!.add(j.nextString()); j.endArray() }
                    JsonToken.NULL -> j.nextNull()
                    else -> str = j.nextString()
                }
                else -> j.skipValue()
            }
            j.endObject()
            if (key in SKIP_PREFS) continue
            // Same list and checks as sync. A file from somewhere else must not switch off ad blocking per site
            // (allowSites) or bring open tabs (session); hosts without a password prompt are harmless.
            if (key == "neverSaveSites" && t == "ss") { ed.putStringSet(key, set.orEmpty().filter { it.isNotEmpty() && it.length < 254 }.toMutableSet()); continue }
            SyncPrefs.restore(ed, key, when (t) { "s" -> str; "b" -> bool; "i" -> num.toInt(); else -> null })
        }
        j.endObject()
        ed.commit()
    }

    private fun notesFile(ctx: Context) = File(Profile.files(ctx), "notes.json")

    /** Merges notes by id (same file format as [Notes]). */
    private fun readNotes(ctx: Context, j: JsonReader): Int {
        val all = ArrayList(Notes.list(ctx))
        val ids = all.mapTo(HashSet()) { it.id }
        var added = 0
        j.beginArray()
        while (j.hasNext()) {
            val o = JSONObject()
            j.beginObject()
            while (j.hasNext()) {
                val k = j.nextName()
                when (j.peek()) {
                    JsonToken.NUMBER -> o.put(k, j.nextLong())
                    JsonToken.STRING -> o.put(k, j.nextString())
                    else -> j.skipValue()
                }
            }
            j.endObject()
            if (!o.has("id") || !o.has("text") || !o.has("time")) continue
            if (ids.add(o.getLong("id"))) { all.add(Notes.Note(o.getLong("id"), o.getString("text"), o.optString("url"), o.optString("title"), o.getLong("time"))); added++ }
        }
        j.endArray()
        if (added > 0) Notes.write(ctx, all.sortedByDescending { it.time })
        return added
    }

    private fun safeName(s: String) = s.isNotEmpty() && s != "." && s != ".." && !s.contains('/') && !s.contains('\\') && !s.contains('\u0000')

    /**
     * Each user script: id + files (name -> base64). They arrive turned off (code for every page needs the user's OK)
     * and never replace an installed one. Chrome extensions are not in the file as a whole: install those again.
     */
    private fun readExtensions(ctx: Context, j: JsonReader): Int {
        val root = File(Profile.files(ctx), "extensions").apply { mkdirs() }
        var count = 0
        j.beginArray()
        while (j.hasNext()) {
            var id = ""
            val files = LinkedHashMap<String, ByteArray>()
            j.beginObject()
            while (j.hasNext()) when (j.nextName()) {
                "id" -> id = j.nextString()
                "files" -> {
                    j.beginObject()
                    while (j.hasNext()) { val n = j.nextName(); files[n] = Base64.decode(j.nextString(), Base64.NO_WRAP) }
                    j.endObject()
                }
                else -> j.skipValue()
            }
            j.endObject()
            if (!safeName(id) || "meta.json" !in files || !files.keys.all { safeName(it) }) continue
            if (id.startsWith(".")) continue
            val d = File(root, id)
            if (d.exists()) continue
            val meta = try { JSONObject(files.getValue("meta.json").toString(Charsets.UTF_8)) } catch (e: Exception) { continue }
            if (meta.optString("id") != id || meta.optString("type") == "chrome") continue
            meta.put("enabled", false).put("incognito", false)
            files["meta.json"] = meta.toString().toByteArray()
            d.mkdirs()
            files.forEach { (n, b) -> File(d, n).writeBytes(b) }
            count++
        }
        j.endArray()
        return count
    }

    private fun readPasswords(ctx: Context, j: JsonReader, passphrase: String): Int {
        var salt = ByteArray(0); var iv = ByteArray(0); var data = ByteArray(0); var iter = ITERATIONS
        j.beginObject()
        while (j.hasNext()) when (j.nextName()) {
            "salt" -> salt = Base64.decode(j.nextString(), Base64.NO_WRAP)
            "iv" -> iv = Base64.decode(j.nextString(), Base64.NO_WRAP)
            "data" -> data = Base64.decode(j.nextString(), Base64.NO_WRAP)
            "iterations" -> iter = j.nextInt()
            else -> j.skipValue()
        }
        j.endObject()
        val plain = try {
            Cipher.getInstance("AES/GCM/NoPadding").run {
                init(Cipher.DECRYPT_MODE, key(passphrase, salt, iter), GCMParameterSpec(128, iv))
                doFinal(data)
            }
        } catch (e: javax.crypto.AEADBadTagException) { throw WrongPassphrase() }
        val a = JSONArray(String(plain, Charsets.UTF_8))
        val rows = (0 until a.length()).map { a.getJSONObject(it) }.map { Triple(it.getString("url"), it.optString("username"), it.getString("password")) }
        return Passwords.get(ctx).importMany(rows)
    }

    private fun key(passphrase: String, salt: ByteArray, iterations: Int): SecretKeySpec {
        val spec = PBEKeySpec(passphrase.toCharArray(), salt, iterations, 256)
        val k = SecretKeyFactory.getInstance("PBKDF2WithHmacSHA256").generateSecret(spec).encoded
        spec.clearPassword()
        return SecretKeySpec(k, "AES")
    }

    // ------------------------------------------------------------------ export

    class Counts { var bookmarks = 0; var history = 0; var passwords = 0; var notes = 0; var extensions = 0 }

    private fun writer(ctx: Context, uri: Uri): Writer {
        val out = (try { ctx.contentResolver.openOutputStream(uri, "wt") } catch (e: Exception) { null })
            ?: ctx.contentResolver.openOutputStream(uri) ?: throw IllegalStateException("Cannot write the file")
        return OutputStreamWriter(out, Charsets.UTF_8).buffered(64 * 1024)
    }

    /** One JSON file with everything; passwords only with a passphrase (AES-256-GCM, PBKDF2-SHA256 key). */
    fun exportFerrow(ctx: Context, uri: Uri, passphrase: String?): Counts {
        val c = Counts()
        val store = Store.get(ctx)
        writer(ctx, uri).use { w ->
            val j = JsonWriter(w)
            j.beginObject()
            j.name("format").value(FORMAT)
            j.name("version").value(VERSION.toLong())
            j.name("app").value(BuildConfig.VERSION_NAME)
            j.name("created").value(System.currentTimeMillis())
            j.name("hasPasswords").value(!passphrase.isNullOrEmpty())
            if (!passphrase.isNullOrEmpty()) {
                val list = Passwords.get(ctx).all()
                val a = JSONArray()
                list.forEach { a.put(JSONObject().put("url", it.origin).put("username", it.username).put("password", it.password).put("created", it.created)) }
                val salt = ByteArray(16).also { SecureRandom().nextBytes(it) }
                val iv = ByteArray(12).also { SecureRandom().nextBytes(it) }
                val data = Cipher.getInstance("AES/GCM/NoPadding").run {
                    init(Cipher.ENCRYPT_MODE, key(passphrase, salt, ITERATIONS), GCMParameterSpec(128, iv))
                    doFinal(a.toString().toByteArray(Charsets.UTF_8))
                }
                j.name("passwords").beginObject()
                j.name("cipher").value("AES-256-GCM")
                j.name("kdf").value("PBKDF2WithHmacSHA256")
                j.name("iterations").value(ITERATIONS.toLong())
                j.name("salt").value(Base64.encodeToString(salt, Base64.NO_WRAP))
                j.name("iv").value(Base64.encodeToString(iv, Base64.NO_WRAP))
                j.name("data").value(Base64.encodeToString(data, Base64.NO_WRAP))
                j.endObject()
                c.passwords = list.size
            }
            j.name("settings").beginObject()
            for ((k, v) in Prefs(ctx).sp.all) {
                if (k in SKIP_PREFS || v == null) continue
                j.name(k).beginObject()
                when (v) {
                    is String -> { j.name("t").value("s"); j.name("v").value(v) }
                    is Boolean -> { j.name("t").value("b"); j.name("v").value(v) }
                    is Int -> { j.name("t").value("i"); j.name("v").value(v.toLong()) }
                    is Long -> { j.name("t").value("l"); j.name("v").value(v) }
                    is Float -> { j.name("t").value("f"); j.name("v").value(v.toDouble()) }
                    is Set<*> -> { j.name("t").value("ss"); j.name("v").beginArray(); v.forEach { j.value(it.toString()) }; j.endArray() }
                    else -> { j.name("t").value("s"); j.name("v").value(v.toString()) }
                }
                j.endObject()
            }
            j.endObject()
            j.name("bookmarks").beginArray()
            store.allBookmarks().forEach { b ->
                j.beginObject().name("url").value(b.url).name("title").value(b.title).name("created").value(b.time).endObject()
                c.bookmarks++
            }
            j.endArray()
            j.name("history").beginArray()
            store.forEachHistory { h ->
                j.beginObject().name("url").value(h.url).name("title").value(h.title).name("visits").value(h.visits.toLong()).name("last").value(h.last).endObject()
                c.history++
            }
            j.endArray()
            j.name("notes").beginArray()
            val notes = try { JSONArray(notesFile(ctx).takeIf { it.isFile }?.readText() ?: "[]") } catch (e: Exception) { JSONArray() }
            for (i in 0 until notes.length()) {
                val n = notes.optJSONObject(i) ?: continue
                j.beginObject()
                n.keys().forEach { k ->
                    when (val v = n.get(k)) {
                        is Number -> j.name(k).value(v.toLong())
                        else -> j.name(k).value(v.toString())
                    }
                }
                j.endObject()
                c.notes++
            }
            j.endArray()
            j.name("extensions").beginArray()
            File(Profile.files(ctx), "extensions").listFiles()?.filter { it.isDirectory && File(it, "meta.json").isFile }?.forEach { d ->
                j.beginObject().name("id").value(d.name).name("files").beginObject()
                d.listFiles()?.filter { it.isFile }?.forEach { f -> j.name(f.name).value(Base64.encodeToString(f.readBytes(), Base64.NO_WRAP)) }
                j.endObject().endObject()
                c.extensions++
            }
            j.endArray()
            j.endObject()
            j.flush()
        }
        return c
    }

    /** Netscape bookmark file: every browser imports it. */
    fun exportBookmarksHtml(ctx: Context, uri: Uri): Int {
        val list = Store.get(ctx).allBookmarks()
        writer(ctx, uri).use { w ->
            w.write("<!DOCTYPE NETSCAPE-Bookmark-file-1>\n<!-- This is an automatically generated file. It will be read and overwritten. DO NOT EDIT! -->\n")
            w.write("<META HTTP-EQUIV=\"Content-Type\" CONTENT=\"text/html; charset=UTF-8\">\n<TITLE>Bookmarks</TITLE>\n<H1>Bookmarks</H1>\n<DL><p>\n")
            w.write("    <DT><H3>Ferrow</H3>\n    <DL><p>\n")
            list.forEach { b ->
                w.write("        <DT><A HREF=\"${htmlEscape(b.url)}\" ADD_DATE=\"${b.time / 1000}\">${htmlEscape(b.title.ifBlank { b.url })}</A>\n")
            }
            w.write("    </DL><p>\n</DL><p>\n")
        }
        return list.size
    }

    /** Chrome password CSV format (name,url,username,password,note); NOT encrypted. */
    fun exportPasswordsCsv(ctx: Context, uri: Uri): Int {
        val list = Passwords.get(ctx).all()
        writer(ctx, uri).use { w ->
            w.write(Csv.line("name", "url", "username", "password", "note"))
            list.forEach { w.write(Csv.line(Prefs.host(it.origin).ifEmpty { it.origin }, it.origin, it.username, it.password, "")) }
        }
        return list.size
    }

    fun exportHistoryCsv(ctx: Context, uri: Uri): Int {
        var n = 0
        val fmt = DateTimeFormatter.ISO_INSTANT
        writer(ctx, uri).use { w ->
            w.write(Csv.line("url", "title", "visit_count", "last_visit"))
            Store.get(ctx).forEachHistory { h ->
                w.write(Csv.line(h.url, h.title, h.visits.toString(), if (h.last > 0) fmt.format(Instant.ofEpochMilli(h.last)) else ""))
                n++
            }
        }
        return n
    }
}
