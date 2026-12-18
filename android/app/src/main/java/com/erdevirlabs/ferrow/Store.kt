package com.erdevirlabs.ferrow

import android.content.ContentValues
import android.content.Context
import android.database.sqlite.SQLiteDatabase
import android.database.sqlite.SQLiteOpenHelper
import java.util.concurrent.Executors

/** History and bookmarks in SQLite. Call from [io]; results go back to the caller's thread via post. */
class Store private constructor(ctx: Context) : SQLiteOpenHelper(ctx, "ferrow.db", null, 1) {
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
    }

    fun renameBookmark(url: String, title: String) {
        writableDatabase.update("bookmarks", ContentValues().apply { put("title", title) }, "url=?", arrayOf(url))
    }

    fun deleteHistory(url: String) { writableDatabase.delete("history", "url=?", arrayOf(url)) }
    fun clearHistory() { writableDatabase.delete("history", null, null) }

    companion object {
        @Volatile private var instance: Store? = null
        fun get(ctx: Context): Store = instance ?: synchronized(this) { instance ?: Store(ctx.applicationContext).also { instance = it } }

        /** Single background thread for all database work. */
        val io = Executors.newSingleThreadExecutor { r -> Thread(r, "store").apply { isDaemon = true } }
    }
}
