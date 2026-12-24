package com.erdevirlabs.ferrow

import android.content.ContentValues
import android.content.Context
import android.database.sqlite.SQLiteDatabase
import android.database.sqlite.SQLiteOpenHelper
import java.util.concurrent.Executors

/** History and bookmarks in SQLite. Call from [io]; results go back to the caller's thread via post. */
class Store private constructor(ctx: Context, name: String) : SQLiteOpenHelper(ctx, name, null, 1) {
    data class Entry(val url: String, val title: String, val time: Long, val bookmark: Boolean)

    override fun onCreate(db: SQLiteDatabase) {
        db.execSQL("CREATE TABLE history(url TEXT PRIMARY KEY, title TEXT, visits INTEGER, last INTEGER)")
        db.execSQL("CREATE INDEX history_last ON history(last)")
        db.execSQL("CREATE TABLE bookmarks(url TEXT PRIMARY KEY, title TEXT, created INTEGER)")
    }

    override fun onUpgrade(db: SQLiteDatabase, old: Int, new: Int) {}

    fun visit(url: String, title: String) {
        // No UPSERT: SQLite on Android 8-10 is older than 3.24.
        val db = writableDatabase
        val now = System.currentTimeMillis()
        db.beginTransaction()
        try {
            db.execSQL("UPDATE history SET visits=visits+1, last=?, title=CASE WHEN ?<>'' THEN ? ELSE title END WHERE url=?",
                arrayOf<Any>(now, title, title, url))
            db.execSQL("INSERT OR IGNORE INTO history(url,title,visits,last) VALUES(?,?,1,?)", arrayOf<Any>(url, title, now))
            db.setTransactionSuccessful()
        } finally {
            db.endTransaction()
        }
        Sync.touch()
    }

    fun history(query: String, limit: Int = 500): List<Entry> = list(
        "SELECT url,title,last FROM history WHERE url LIKE ?1 OR title LIKE ?1 ORDER BY last DESC LIMIT $limit", query, false)

    fun bookmarks(query: String): List<Entry> = list(
        "SELECT url,title,created FROM bookmarks WHERE url LIKE ?1 OR title LIKE ?1 ORDER BY created DESC", query, true)

    /** Bookmarks first, then most visited history, matching [q]. */
    fun suggest(q: String, limit: Int = 7): List<Entry> {
        val b = list("SELECT url,title,created FROM bookmarks WHERE url LIKE ?1 OR title LIKE ?1 LIMIT $limit", q, true)
        val h = list("SELECT url,title,last FROM history WHERE url LIKE ?1 OR title LIKE ?1 ORDER BY visits DESC, last DESC LIMIT ${limit * 2}", q, false)
        val seen = b.map { it.url }.toHashSet()
        return (b + h.filter { seen.add(it.url) }).take(limit)
    }

    private fun list(sql: String, q: String, bookmark: Boolean): List<Entry> {
        val out = ArrayList<Entry>()
        readableDatabase.rawQuery(sql, arrayOf("%${q.trim()}%")).use { c ->
            while (c.moveToNext()) out.add(Entry(c.getString(0), c.getString(1) ?: "", c.getLong(2), bookmark))
        }
        return out
    }

    fun isBookmarked(url: String): Boolean =
        readableDatabase.rawQuery("SELECT 1 FROM bookmarks WHERE url=?", arrayOf(url)).use { it.moveToFirst() }

    fun setBookmark(url: String, title: String, on: Boolean) {
        if (on) writableDatabase.insertWithOnConflict("bookmarks", null, ContentValues().apply {
            put("url", url); put("title", title); put("created", System.currentTimeMillis())
        }, SQLiteDatabase.CONFLICT_REPLACE)
        else writableDatabase.delete("bookmarks", "url=?", arrayOf(url))
        Sync.touch()
    }

    fun renameBookmark(url: String, title: String) {
        writableDatabase.update("bookmarks", ContentValues().apply { put("title", title) }, "url=?", arrayOf(url))
        Sync.touch()
    }

    /** One history row for import and export: [last] in ms since 1970. */
    data class Visit(val url: String, val title: String, val visits: Int, val last: Long)

    /**
     * Imports history rows in one transaction. A known URL keeps the larger visit count and the newer
     * time; its title is filled only when empty. Returns the number of rows written.
     */
    fun addHistory(rows: List<Visit>): Int {
        if (rows.isEmpty()) return 0
        val db = writableDatabase
        db.beginTransaction()
        try {
            val upd = db.compileStatement("UPDATE history SET visits=MAX(visits,?), last=MAX(last,?), title=CASE WHEN IFNULL(title,'')='' THEN ? ELSE title END WHERE url=?")
            val ins = db.compileStatement("INSERT OR IGNORE INTO history(url,title,visits,last) VALUES(?,?,?,?)")
            for (r in rows) {
                upd.clearBindings()
                upd.bindLong(1, maxOf(1, r.visits).toLong()); upd.bindLong(2, r.last); upd.bindString(3, r.title); upd.bindString(4, r.url)
                if (upd.executeUpdateDelete() == 0) {
                    ins.clearBindings()
                    ins.bindString(1, r.url); ins.bindString(2, r.title); ins.bindLong(3, maxOf(1, r.visits).toLong()); ins.bindLong(4, r.last)
                    ins.executeInsert()
                }
            }
            db.setTransactionSuccessful()
        } finally {
            db.endTransaction()
        }
        Sync.touch()
        return rows.size
    }

    /** Imports bookmarks in one transaction; existing bookmarks stay as they are. Returns how many were new. */
    fun addBookmarks(rows: List<Entry>): Int {
        if (rows.isEmpty()) return 0
        val db = writableDatabase
        var added = 0
        db.beginTransaction()
        try {
            val ins = db.compileStatement("INSERT OR IGNORE INTO bookmarks(url,title,created) VALUES(?,?,?)")
            for (r in rows) {
                ins.clearBindings()
                ins.bindString(1, r.url); ins.bindString(2, r.title); ins.bindLong(3, r.time)
                if (ins.executeInsert() != -1L) added++
            }
            db.setTransactionSuccessful()
        } finally {
            db.endTransaction()
        }
        if (added > 0) Sync.touch()
        return added
    }

    /** All bookmarks, newest first (export). */
    fun allBookmarks(): List<Entry> = list("SELECT url,title,created FROM bookmarks WHERE ?1=?1 ORDER BY created DESC", "", true)

    /** Streams all history rows, newest first, without loading them all (export). */
    fun forEachHistory(block: (Visit) -> Unit) {
        readableDatabase.rawQuery("SELECT url,title,visits,last FROM history ORDER BY last DESC", null).use { c ->
            while (c.moveToNext()) block(Visit(c.getString(0), c.getString(1) ?: "", c.getInt(2), c.getLong(3)))
        }
    }

    fun deleteHistory(url: String) { writableDatabase.delete("history", "url=?", arrayOf(url)); Sync.touch() }
    /** Deletes the history of every page [match] accepts and returns the addresses. */
    fun deleteHistory(match: (String) -> Boolean): List<String> {
        val gone = ArrayList<String>()
        forEachHistory { if (match(it.url)) gone.add(it.url) }
        val db = writableDatabase
        db.beginTransaction()
        try { gone.forEach { db.delete("history", "url=?", arrayOf(it)) }; db.setTransactionSuccessful() } finally { db.endTransaction() }
        if (gone.isNotEmpty()) Sync.touch()
        return gone
    }

    /** Deletes the history of pages last visited since [since] (0 = all). */
    fun clearHistory(since: Long = 0) { writableDatabase.delete("history", "last>=?", arrayOf(since.toString())); Sync.touch() }

    /** History visited since [since], newest first (sync; the core caps the count). */
    fun historyForSync(since: Long): List<Visit> {
        val out = ArrayList<Visit>()
        readableDatabase.rawQuery("SELECT url,title,visits,last FROM history WHERE last>=? ORDER BY last DESC", arrayOf(since.toString())).use { c ->
            while (c.moveToNext()) out.add(Visit(c.getString(0), c.getString(1) ?: "", c.getInt(2), c.getLong(3)))
        }
        return out
    }

    /**
     * Sync apply: rows end up exactly as given (title, created / visits, last), deletes by URL. One
     * transaction, no change signal (the shadow already has these records).
     */
    fun applySync(putB: List<Entry>, delB: List<String>, putH: List<Visit>, delH: List<String>) {
        val db = writableDatabase
        db.beginTransaction()
        try {
            for (b in putB) db.insertWithOnConflict("bookmarks", null, ContentValues().apply {
                put("url", b.url); put("title", b.title); put("created", b.time)
            }, SQLiteDatabase.CONFLICT_REPLACE)
            for (u in delB) db.delete("bookmarks", "url=?", arrayOf(u))
            for (h in putH) db.insertWithOnConflict("history", null, ContentValues().apply {
                put("url", h.url); put("title", h.title); put("visits", maxOf(1, h.visits)); put("last", h.last)
            }, SQLiteDatabase.CONFLICT_REPLACE)
            for (u in delH) db.delete("history", "url=?", arrayOf(u))
            db.setTransactionSuccessful()
        } finally {
            db.endTransaction()
        }
    }

    companion object {
        @Volatile private var instance: Store? = null
        /** This process's profile (`ferrow.db`, or `p<n>_ferrow.db`). */
        fun get(ctx: Context): Store = instance ?: synchronized(this) { instance ?: Store(ctx.applicationContext, Profile.name("ferrow.db")).also { instance = it } }

        /** Another profile's database (copy between profiles); the caller closes it. */
        fun open(ctx: Context, slot: Int): Store = Store(ctx.applicationContext, Profile.name("ferrow.db", slot))

        /** Single background thread for all database work. */
        val io = Executors.newSingleThreadExecutor { r -> Thread(r, "store").apply { isDaemon = true } }
    }
}
