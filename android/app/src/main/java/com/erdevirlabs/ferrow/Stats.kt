package com.erdevirlabs.ferrow

import android.content.Context
import android.content.SharedPreferences
import org.json.JSONObject
import java.util.Calendar

/**
 * Ad-blocking statistics across all tabs: blocked requests per day (last 60 days), per kind
 * ([Native.KINDS]) and per blocked domain. Counted in memory on network threads, written to
 * SharedPreferences "stats" by [save]. Incognito windows count but never write.
 */
object Stats {
    private val lock = Any()
    private var sp: SharedPreferences? = null
    private var persist = true
    private var dirty = false

    private var total = 0L
    private val days = HashMap<Int, Long>()      // day number (days since epoch, local time) -> count
    private val kinds = LongArray(Native.KINDS.size)
    private val domains = HashMap<String, Long>()

    /** Rough average size of a blocked request per kind, bytes (for "data saved"). */
    private val AVG_BYTES = longArrayOf(0, 30_000, 20_000, 60_000, 4_000, 8_000, 80_000)

    fun init(ctx: Context, persist: Boolean) {
        synchronized(lock) {
            if (sp != null) return
            this.persist = persist
            val s = ctx.getSharedPreferences(Profile.name("stats"), Context.MODE_PRIVATE)
            sp = s
            total = s.getLong("total", 0)
            try {
                JSONObject(s.getString("days", "{}")!!).let { o -> o.keys().forEach { days[it.toInt()] = o.getLong(it) } }
                JSONObject(s.getString("kinds", "{}")!!).let { o -> o.keys().forEach { k -> k.toIntOrNull()?.takeIf { it in kinds.indices }?.let { kinds[it] = o.getLong(k) } } }
                JSONObject(s.getString("domains", "{}")!!).let { o -> o.keys().forEach { domains[it] = o.getLong(it) } }
            } catch (e: Exception) { /* start over */ }
        }
    }

    /** Number of the day (days since 1970), not a count. */
    private fun today(): Int {
        val c = Calendar.getInstance()
        return ((c.timeInMillis + c.get(Calendar.ZONE_OFFSET) + c.get(Calendar.DST_OFFSET)) / 86_400_000L).toInt()
    }

    /** One blocked request. Any thread. */
    fun record(kind: Int, host: String) {
        synchronized(lock) {
            total++
            val d = today()
            days[d] = (days[d] ?: 0) + 1
            if (kind in kinds.indices) kinds[kind]++
            if (host.isNotEmpty()) domains[host] = (domains[host] ?: 0) + 1
            dirty = true
        }
    }

    fun save() {
        val s = sp ?: return
        if (!persist) return
        val e = synchronized(lock) {
            if (!dirty) return
            dirty = false
            val cut = today() - 60
            days.keys.removeAll { it < cut }
            // Keep the 300 biggest domains so the file stays small.
            if (domains.size > 400) {
                val keep = domains.entries.sortedByDescending { it.value }.take(300).map { it.key }.toSet()
                domains.keys.retainAll(keep)
            }
            s.edit().putLong("total", total)
                .putString("days", JSONObject(days.mapKeys { it.key.toString() } as Map<*, *>).toString())
                .putString("kinds", JSONObject(kinds.withIndex().associate { it.index.toString() to it.value } as Map<*, *>).toString())
                .putString("domains", JSONObject(domains as Map<*, *>).toString())
        }
        e.apply()
    }

    fun reset() {
        synchronized(lock) { total = 0; days.clear(); kinds.fill(0); domains.clear(); dirty = true }
        save()
    }

    class Snapshot(val total: Long, val today: Long, val week: Long, val last7: LongArray, val kinds: LongArray, val top: List<Pair<String, Long>>) {
        val bytesSaved: Long get() = kinds.withIndex().sumOf { it.value * AVG_BYTES.getOrElse(it.index) { 8_000 } }
        /** About 60 ms of loading per blocked request on a phone connection. */
        val secondsSaved: Long get() = total * 60 / 1000
    }

    fun snapshot(): Snapshot = synchronized(lock) {
        val d = today()
        val last7 = LongArray(7) { i -> days[d - 6 + i] ?: 0 }
        Snapshot(total, days[d] ?: 0, last7.sum(), last7, kinds.copyOf(),
            domains.entries.sortedByDescending { it.value }.take(5).map { it.key to it.value })
    }

    fun bytes(b: Long): String = when {
        b >= 1L shl 30 -> String.format("%.1f GB", b / 1073741824.0)
        b >= 1L shl 20 -> String.format("%.1f MB", b / 1048576.0)
        b in 1..1023 -> "$b B"
        else -> "${b / 1024} KB"
    }

    fun duration(s: Long): String = when {
        s >= 3600 -> "${s / 3600} h ${s % 3600 / 60} min"
        s >= 60 -> "${s / 60} min"
        else -> "$s s"
    }
}
