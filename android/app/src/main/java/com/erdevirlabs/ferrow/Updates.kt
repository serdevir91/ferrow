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
            done(if (tag != null && tag.removePrefix("v") != current) tag else null)
        }
    }
}
