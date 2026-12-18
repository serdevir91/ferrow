package com.erdevirlabs.ferrow

import java.net.HttpURLConnection
import java.net.URL
import kotlin.concurrent.thread

/** Checks GitHub Releases for a newer version (this build is distributed there). */
object Updates {
    const val REPO = "serdevir91/ferrow"
    const val RELEASES_URL = "https://github.com/$REPO/releases"

    /** Calls [done] with the newest tag when it differs from [current], else null. */
    fun check(current: String, done: (String?) -> Unit) {
        thread(name = "update-check", isDaemon = true) {
            val tag = try {
                // /releases (not /latest) so pre-releases count while Ferrow is in beta.
                val c = URL("https://api.github.com/repos/$REPO/releases?per_page=1").openConnection() as HttpURLConnection
                c.setRequestProperty("Accept", "application/vnd.github+json")
                c.connectTimeout = 10000
                c.readTimeout = 10000
                val body = c.inputStream.bufferedReader().use { it.readText() }
                Regex("\"tag_name\"\\s*:\\s*\"([^\"]+)\"").find(body)?.groupValues?.get(1)
            } catch (e: Exception) {
                null
            }
            done(if (tag != null && isNewer(tag, current)) tag else null)
        }
    }

    /** True when [tag] ("v1.2.3" or "v1.2.3-beta") is a later version than [current]. A final release beats its pre-releases. */
    fun isNewer(tag: String, current: String): Boolean {
        fun parse(v: String): Pair<List<Int>, String> {
            val s = v.trim().removePrefix("v")
            val core = s.substringBefore('-')
            val pre = if ('-' in s) s.substringAfter('-') else ""
            return core.split('.').map { it.toIntOrNull() ?: 0 }.let { it + List(maxOf(0, 3 - it.size)) { 0 } } to pre
        }
        val (a, ap) = parse(tag)
        val (b, bp) = parse(current)
        for (i in 0 until maxOf(a.size, b.size)) {
            val x = a.getOrElse(i) { 0 }
            val y = b.getOrElse(i) { 0 }
            if (x != y) return x > y
        }
        return when {
            ap == bp -> false
            ap.isEmpty() -> true
            bp.isEmpty() -> false
            else -> ap > bp
        }
    }
}
