package com.erdevirlabs.ferrow

import org.json.JSONArray
import java.net.HttpURLConnection
import java.net.URL
import java.net.URLEncoder

/** Search suggestions from the chosen engine (OpenSearch JSON: ["query", ["s1", "s2", ...]]). */
object Suggest {
    private fun endpoint(e: Engine): String = when (e) {
        Engine.GOOGLE -> "https://suggestqueries.google.com/complete/search?client=firefox&q="
        Engine.BING -> "https://api.bing.com/osjson.aspx?query="
        Engine.BRAVE -> "https://search.brave.com/api/suggest?q="
        Engine.ECOSIA -> "https://ac.ecosia.org/autocomplete?type=list&q="
        Engine.YANDEX -> "https://suggest.yandex.com/suggest-ff.cgi?part="
        Engine.DUCKDUCKGO, Engine.STARTPAGE -> "https://duckduckgo.com/ac/?type=list&q="
    }

    /** Blocking; call off the UI thread. Empty on any error. */
    fun fetch(e: Engine, q: String): List<String> = try {
        val c = URL(endpoint(e) + URLEncoder.encode(q, "UTF-8")).openConnection() as HttpURLConnection
        c.connectTimeout = 2500
        c.readTimeout = 2500
        c.setRequestProperty("User-Agent", "Mozilla/5.0 (Android) Ferrow")
        try {
            if (c.responseCode != 200) emptyList() else {
                val a = JSONArray(c.inputStream.use { it.readBytes() }.toString(Charsets.UTF_8)).getJSONArray(1)
                (0 until a.length()).map { a.getString(it) }.filter { it.isNotBlank() && !it.equals(q, true) }.take(5)
            }
        } finally { c.disconnect() }
    } catch (x: Exception) { emptyList() }
}
