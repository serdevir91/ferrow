package com.erdevirlabs.ferrow

import android.content.Context
import android.graphics.Bitmap
import android.graphics.BitmapFactory
import android.graphics.Canvas
import android.graphics.Color
import android.graphics.Matrix
import android.media.ExifInterface
import android.net.Uri
import android.util.Base64
import org.json.JSONArray
import org.json.JSONObject
import java.io.ByteArrayOutputStream
import java.io.File
import java.net.HttpURLConnection
import java.net.URL
import java.net.URLEncoder
import java.util.concurrent.Executors
import kotlin.math.abs
import kotlin.math.max
import kotlin.math.roundToInt
import kotlin.math.roundToLong

/**
 * Layout model of the new tab page: one versioned JSON document, the same as the desktop app's
 * (`desktop/src/home.rs`; both sides run the cases of `desktop/src/home_fixture.json`). No Android
 * classes here, so it runs in JVM tests.
 */
object HomeModel {
    const val VERSION = 1
    val WIDGETS = listOf("search", "shortcuts", "clock", "stats", "notes", "bookmarks", "closed", "downloads", "todo", "weather")
    val GRADIENTS = listOf("aurora", "dusk", "ocean", "meadow", "ember", "lilac", "graphite", "accent")
    const val MAX_WIDGETS = 24
    const val MAX_SHORTCUTS = 24
    private val HEX = Regex("#[0-9a-fA-F]{6}")
    private val PREVIEW = Regex("data:image/jpeg;base64,[A-Za-z0-9+/=]*")
    private val TYPE = Regex("[a-z0-9_-]{1,32}")

    private fun num(v: Any?) = (v as? Number)?.toDouble()
    private fun pick(v: Any?, allowed: List<String>, def: String) = (v as? String)?.takeIf { it in allowed } ?: def
    private fun int(v: Any?, lo: Int, hi: Int, def: Int) = (num(v)?.roundToLong() ?: def.toLong()).coerceIn(lo.toLong(), hi.toLong()).toInt()

    /** Trimmed user text without control characters, at most [max] characters. */
    fun text(v: Any?, max: Int): String {
        val s = (v as? String)?.trim()?.filter { !it.isISOControl() } ?: return ""
        return if (s.codePointCount(0, s.length) <= max) s else s.substring(0, s.offsetByCodePoints(0, max))
    }

    /** An http(s) address, or null. */
    fun webUrl(v: Any?): String? {
        val u = (v as? String)?.trim() ?: return null
        val ok = u.length <= 2000 && (u.startsWith("https://") || u.startsWith("http://")) && u.none { it.isISOControl() || it.isWhitespace() }
        return u.takeIf { ok }
    }

    /** What the user typed as a web address: "example.com" gets https, anything else is refused. */
    fun typedUrl(s: String): String? {
        val t = s.trim()
        val u = webUrl(if (t.startsWith("http://") || t.startsWith("https://")) t else if (t.contains("://") || t.contains(":") && !Regex("[^:/]+:\\d+(/.*)?").matches(t)) return null else "https://$t") ?: return null
        val h = host(u)
        return u.takeIf { h.isNotEmpty() && (h.contains('.') || h.startsWith("localhost")) && !h.startsWith('.') && !h.endsWith('.') }
    }

    fun host(url: String): String = url.substringAfter("://").substringBefore('/').substringBefore('?').substringBefore('#').substringAfterLast('@').removePrefix("www.")

    fun shortcut(name: String, url: String): JSONObject = JSONObject().put("name", name).put("url", url)

    /** What a new user sees: search, shortcuts and one quiet line about blocked ads. */
    fun default(): JSONObject = JSONObject().put("v", VERSION)
        .put("bg", JSONObject().put("kind", "theme").put("gradient", "aurora").put("dim", 0).put("blur", 0))
        .put("align", "center").put("width", "normal").put("show", true).put("brand", true)
        .put("shortcuts", JSONArray(listOf(
            shortcut("Google", "https://www.google.com"), shortcut("YouTube", "https://www.youtube.com"),
            shortcut("Wikipedia", "https://www.wikipedia.org"), shortcut("GitHub", "https://github.com"),
            shortcut("Reddit", "https://www.reddit.com"), shortcut("News", "https://news.google.com"),
            shortcut("Maps", "https://maps.google.com"), shortcut("Translate", "https://translate.google.com"))))
        .put("widgets", JSONArray(listOf(
            JSONObject().put("type", "search").put("size", "wide"),
            JSONObject().put("type", "shortcuts").put("size", "wide").put("top", false),
            JSONObject().put("type", "stats").put("size", "wide").put("line", true))))

    private fun image(v: JSONObject?): JSONObject? {
        val rev = (num(v?.opt("rev")) ?: 0.0).toLong()
        if (v == null || rev <= 0) return null
        return JSONObject().put("rev", rev).put("color", (v.opt("color") as? String)?.takeIf { HEX.matches(it) } ?: "#808080")
            .put("lo", int(v.opt("lo"), 0, 255, 0)).put("hi", int(v.opt("hi"), 0, 255, 255))
            .put("preview", (v.opt("preview") as? String)?.takeIf { it.length <= 6000 && PREVIEW.matches(it) } ?: "")
    }

    private fun widget(w: JSONObject): JSONObject? {
        val t = w.opt("type") as? String ?: return null
        // From a newer Ferrow: kept as it is, the page skips it.
        if (t !in WIDGETS) return w.takeIf { TYPE.matches(t) && it.toString().length <= 4096 }
        val o = JSONObject().put("type", t).put("size", pick(w.opt("size"), listOf("small", "medium", "wide"), "medium"))
        when (t) {
            "shortcuts" -> o.put("top", w.opt("top") == true)
            "stats" -> o.put("line", w.opt("line") == true)
            "clock" -> o.put("hours", pick(w.opt("hours"), listOf("auto", "12", "24"), "auto")).put("greeting", w.opt("greeting") != false)
            "weather" -> {
                o.put("unit", pick(w.opt("unit"), listOf("c", "f"), "c"))
                val c = w.optJSONObject("city")
                val lat = num(c?.opt("lat")); val lon = num(c?.opt("lon")); val name = text(c?.opt("name"), 80)
                // Two decimals (about 1 km): enough for a forecast.
                if (lat != null && lon != null && name.isNotEmpty() && abs(lat) <= 90 && abs(lon) <= 180)
                    o.put("city", JSONObject().put("name", name).put("lat", (lat * 100).roundToLong() / 100.0).put("lon", (lon * 100).roundToLong() / 100.0))
            }
        }
        return o
    }

    /** Repairs any layout (old file, newer file) into a valid one. */
    fun sanitize(v: Any?): JSONObject {
        if (v !is JSONObject) return default()
        val b = v.optJSONObject("bg") ?: JSONObject()
        val img = image(b.optJSONObject("image"))
        val kind = pick(b.opt("kind"), listOf("theme", "gradient", "image"), "theme").let { if (it == "image" && img == null) "theme" else it }
        val bg = JSONObject().put("kind", kind).put("gradient", pick(b.opt("gradient"), GRADIENTS, "aurora"))
            .put("dim", int(b.opt("dim"), 0, 80, 0)).put("blur", int(b.opt("blur"), 0, 40, 0))
        if (img != null) bg.put("image", img)
        val shortcuts = objects(v.opt("shortcuts")).mapNotNull { s ->
            webUrl(s.opt("url"))?.let { u -> shortcut(text(s.opt("name"), 60).ifEmpty { host(u) }, u) }
        }.take(MAX_SHORTCUTS)
        val widgets = objects(v.opt("widgets")).mapNotNull { widget(it) }.distinctBy { it.getString("type") }.take(MAX_WIDGETS)
        return JSONObject().put("v", VERSION).put("bg", bg).put("align", pick(v.opt("align"), listOf("center", "left"), "center"))
            .put("width", pick(v.opt("width"), listOf("narrow", "normal", "wide"), "normal"))
            .put("show", v.opt("show") != false).put("brand", v.opt("brand") != false)
            .put("shortcuts", JSONArray(shortcuts)).put("widgets", JSONArray(widgets))
    }

    /** The objects of a JSON array; everything else in it is skipped. */
    fun objects(a: Any?): List<JSONObject> = (a as? JSONArray)?.let { x -> (0 until x.length()).mapNotNull { x.opt(it) as? JSONObject } } ?: emptyList()

    fun find(layout: JSONObject, type: String): JSONObject? = objects(layout.opt("widgets")).firstOrNull { it.opt("type") == type }

    /** "38.41,27.14" of the weather widget's city, null = nothing to ask for. */
    fun placeKey(layout: JSONObject): String? = find(layout, "weather")?.optJSONObject("city")?.let { "${it.getDouble("lat")},${it.getDouble("lon")}" }

    /** Light or dark text on a picture and the strength of the scrim under it. */
    class Tone(val light: Boolean, val scrim: Float)

    /**
     * Text colour for a picture with dark parts [lo] and bright parts [hi] (0..255) after the user's own
     * dimming [dim] (percent), and the scrim that text needs for 4.5:1. Same rule as the desktop page.
     */
    fun tone(lo: Int, hi: Int, dim: Int): Tone {
        val d = dim / 100f; val l = lo / 255f * (1 - d); val h = hi / 255f * (1 - d)
        val a = max(0f, 1 - .465f / max(h, .001f)); val b = max(0f, (.487f - l) / (1 - l))
        return if (a <= b + .08f) Tone(true, a) else Tone(false, b)
    }

    // ------------------------------------------------------------ weather (open-meteo.com, no key)

    fun citiesUrl(q: String) = "https://geocoding-api.open-meteo.com/v1/search?name=${URLEncoder.encode(q, "UTF-8").replace("+", "%20")}&count=6&language=en&format=json"

    fun forecastUrl(key: String) = "https://api.open-meteo.com/v1/forecast?latitude=${key.substringBefore(',')}&longitude=${key.substringAfter(',')}" +
        "&current=temperature_2m,apparent_temperature,weather_code,is_day&daily=weather_code,temperature_2m_max,temperature_2m_min&forecast_days=4&timezone=auto"

    class City(val name: String, val area: String, val lat: Double, val lon: Double)

    fun parseCities(v: JSONObject): List<City> = objects(v.opt("results")).mapNotNull { r ->
        val name = text(r.opt("name"), 60); val lat = num(r.opt("latitude")); val lon = num(r.opt("longitude"))
        if (name.isEmpty() || lat == null || lon == null) null
        else City(name, listOf(text(r.opt("admin1"), 40), text(r.opt("country"), 40)).filter { it.isNotEmpty() }.joinToString(", "), lat, lon)
    }

    /** Forecast reduced to what the widget shows (Celsius), the same shape as `home_weather.json` on the desktop. */
    fun parseForecast(v: JSONObject): JSONObject? {
        val c = v.optJSONObject("current") ?: return null
        val d = v.optJSONObject("daily") ?: return null
        val temp = num(c.opt("temperature_2m")) ?: return null
        val code = num(c.opt("weather_code"))?.toInt() ?: return null
        val days = JSONArray()
        for (i in 0 until 4) {
            val date = d.optJSONArray("time")?.opt(i) as? String ?: continue
            val k = num(d.optJSONArray("weather_code")?.opt(i)) ?: continue
            val hi = num(d.optJSONArray("temperature_2m_max")?.opt(i)) ?: continue
            val lo = num(d.optJSONArray("temperature_2m_min")?.opt(i)) ?: continue
            days.put(JSONObject().put("date", date).put("code", k.toInt()).put("max", hi).put("min", lo))
        }
        return JSONObject().put("temp", temp).put("code", code).put("day", num(c.opt("is_day")) != 0.0).put("days", days)
    }

    /** WMO weather code as words and icon name. */
    fun sky(code: Int): Pair<String, String> = when {
        code <= 1 -> "Clear" to "sun"; code == 2 -> "Partly cloudy" to "part"; code == 3 -> "Cloudy" to "cloud"; code <= 48 -> "Fog" to "fog"
        code <= 57 -> "Drizzle" to "rain"; code <= 67 -> "Rain" to "rain"; code <= 77 -> "Snow" to "snow"; code <= 82 -> "Showers" to "rain"
        code <= 86 -> "Snow showers" to "snow"; else -> "Thunderstorm" to "storm"
    }
}

/**
 * Files of the new tab page, all inside the profile's folder ([Profile.files]): `home.json` (layout),
 * `home_todos.json`, `home_weather.json` (last forecast) and `home_bg.jpg` (the user's picture). Never used
 * from incognito. Main thread only, except [importPicture], [loadPicture] and the weather calls.
 */
object HomeStore {
    class Todo(val id: Long, val text: String, var done: Boolean)

    val io = Executors.newSingleThreadExecutor { r -> Thread(r, "home").apply { isDaemon = true } }
    private var cached: JSONObject? = null

    private fun file(ctx: Context, name: String) = File(Profile.files(ctx), name)
    fun picture(ctx: Context) = file(ctx, "home_bg.jpg")

    private fun read(f: File): String? = try { if (f.isFile) f.readText() else null } catch (e: Exception) { null }
    private fun write(f: File, bytes: ByteArray) = try {
        val tmp = File(f.path + ".tmp")
        tmp.writeBytes(bytes)
        tmp.renameTo(f)
    } catch (e: Exception) { false }

    fun layout(ctx: Context): JSONObject = cached ?: run {
        val s = read(file(ctx, "home.json"))
        (if (s == null) HomeModel.default() else HomeModel.sanitize(try { JSONObject(s) } catch (e: Exception) { null })).also { cached = it }
    }

    fun save(ctx: Context, l: JSONObject): JSONObject {
        val c = HomeModel.sanitize(l)
        cached = c
        val b = c.toString().toByteArray(); val f = file(ctx, "home.json")
        io.execute { write(f, b) }
        Sync.touch()
        return c
    }

    /** Back to the default page; the picture goes, notes, to-dos and bookmarks stay. */
    fun reset(ctx: Context): JSONObject {
        val pic = picture(ctx); val w = file(ctx, "home_weather.json")
        io.execute { pic.delete(); w.delete() }
        return save(ctx, HomeModel.default())
    }

    fun todos(ctx: Context): List<Todo> = try {
        HomeModel.objects(JSONArray(read(file(ctx, "home_todos.json")) ?: "[]")).mapNotNull { o ->
            HomeModel.text(o.opt("text"), 500).takeIf { it.isNotEmpty() }?.let { Todo(o.optLong("id"), it, o.optBoolean("done")) }
        }
    } catch (e: Exception) { emptyList() }

    fun saveTodos(ctx: Context, list: List<Todo>) {
        val a = JSONArray()
        list.take(200).forEach { a.put(JSONObject().put("id", it.id).put("text", it.text).put("done", it.done)) }
        write(file(ctx, "home_todos.json"), a.toString().toByteArray())
        Sync.touch()
    }

    /** `{key, at (seconds), data}` of the last forecast. */
    fun weather(ctx: Context): JSONObject? = try { read(file(ctx, "home_weather.json"))?.let { JSONObject(it) } } catch (e: Exception) { null }
    fun saveWeather(ctx: Context, key: String, data: JSONObject): JSONObject {
        val o = JSONObject().put("key", key).put("at", System.currentTimeMillis() / 1000).put("data", data)
        write(file(ctx, "home_weather.json"), o.toString().toByteArray())
        return o
    }

    /** GET of a small JSON answer (worker thread); the only network use of the new tab page. */
    fun get(url: String): JSONObject {
        val c = URL(url).openConnection() as HttpURLConnection
        try {
            c.connectTimeout = 15_000; c.readTimeout = 15_000
            c.setRequestProperty("User-Agent", "Ferrow")
            if (c.responseCode != 200) throw java.io.IOException("HTTP ${c.responseCode}")
            return JSONObject(c.inputStream.use { it.readBytes().decodeToString() })
        } finally { c.disconnect() }
    }

    // ------------------------------------------------------------ the user's picture

    private fun scaled(b: Bitmap, max: Int): Bitmap {
        val k = max.toFloat() / max(b.width, b.height)
        return if (k >= 1f) b else Bitmap.createScaledBitmap(b, max(1, (b.width * k).roundToInt()), max(1, (b.height * k).roundToInt()), true)
    }

    private fun jpeg(b: Bitmap, q: Int) = ByteArrayOutputStream().also { b.compress(Bitmap.CompressFormat.JPEG, q, it) }.toByteArray()

    /**
     * Copies the picture into the profile folder: turned upright, at most 2048 px, encoded again (so no
     * EXIF and no place). Returns the facts for the layout. Worker thread; null when it is not a picture.
     */
    fun importPicture(ctx: Context, uri: Uri): JSONObject? = try {
        val cr = ctx.contentResolver
        val o = BitmapFactory.Options().apply { inJustDecodeBounds = true }
        cr.openInputStream(uri)!!.use { BitmapFactory.decodeStream(it, null, o) }
        if (o.outWidth <= 0 || o.outHeight <= 0) throw IllegalArgumentException("not a picture")
        o.inSampleSize = 1
        while (max(o.outWidth, o.outHeight) / (o.inSampleSize * 2) >= 2048) o.inSampleSize *= 2
        o.inJustDecodeBounds = false
        var b = cr.openInputStream(uri)!!.use { BitmapFactory.decodeStream(it, null, o) } ?: throw IllegalArgumentException("not a picture")
        val m = Matrix()
        val turn = try { cr.openInputStream(uri)!!.use { ExifInterface(it).getAttributeInt(ExifInterface.TAG_ORIENTATION, 1) } } catch (e: Exception) { 1 }
        when (turn) {
            2 -> m.setScale(-1f, 1f); 3 -> m.setRotate(180f); 4 -> m.setScale(1f, -1f)
            5 -> { m.setRotate(90f); m.postScale(-1f, 1f) }; 6 -> m.setRotate(90f)
            7 -> { m.setRotate(-90f); m.postScale(-1f, 1f) }; 8 -> m.setRotate(-90f)
        }
        b = scaled(b, 2048)
        if (!m.isIdentity) b = Bitmap.createBitmap(b, 0, 0, b.width, b.height, m, true)
        if (b.hasAlpha()) b = Bitmap.createBitmap(b.width, b.height, Bitmap.Config.ARGB_8888).also { Canvas(it).apply { drawColor(0xFF888888.toInt()); drawBitmap(b, 0f, 0f, null) } }
        val s = scaled(b, 64)
        val px = IntArray(s.width * s.height).also { s.getPixels(it, 0, s.width, 0, 0, s.width, s.height) }
        val lum = px.map { Color.red(it) * .2126 + Color.green(it) * .7152 + Color.blue(it) * .0722 }.sorted()
        fun avg(f: (Int) -> Int) = px.sumOf { f(it).toLong() } / px.size
        val facts = JSONObject().put("rev", System.currentTimeMillis() / 1000)
            .put("color", String.format("#%02x%02x%02x", avg(Color::red), avg(Color::green), avg(Color::blue)))
            .put("lo", lum[(lum.size * .1).toInt()].roundToInt()).put("hi", lum[(lum.size * .9).toInt()].roundToInt())
            .put("preview", "data:image/jpeg;base64," + Base64.encodeToString(jpeg(scaled(b, 24), 60), Base64.NO_WRAP))
        if (write(picture(ctx), jpeg(b, 88))) facts else null
    } catch (e: Throwable) { android.util.Log.w("Ferrow", "new tab picture", e); null }

    /** The picture at about [w] x [h] px (cover), with [blur] px baked in. Worker thread. */
    fun loadPicture(ctx: Context, w: Int, h: Int, blur: Float): Bitmap? = try {
        val f = picture(ctx).path
        val o = BitmapFactory.Options().apply { inJustDecodeBounds = true }
        BitmapFactory.decodeFile(f, o)
        // A blurred picture needs few pixels: shrink until the blur is about 6 px wide.
        val k = max(1f, blur / 6f)
        val tw = w / k; val th = h / k
        o.inSampleSize = 1
        while (o.outWidth / (o.inSampleSize * 2) >= tw && o.outHeight / (o.inSampleSize * 2) >= th) o.inSampleSize *= 2
        o.inJustDecodeBounds = false
        val b = BitmapFactory.decodeFile(f, o)
        if (b == null || blur < 1f) b else {
            val s = max(tw / b.width, th / b.height).coerceAtMost(1f)
            val small = Bitmap.createScaledBitmap(b, max(1, (b.width * s).roundToInt()), max(1, (b.height * s).roundToInt()), true)
            blurred(small, max(1, (blur / k / 1.6f).roundToInt()))
        }
    } catch (e: Throwable) { null }

    /** Three box passes, close to a gaussian. */
    private fun blurred(src: Bitmap, r: Int): Bitmap {
        val w = src.width; val h = src.height
        var a = IntArray(w * h).also { src.getPixels(it, 0, w, 0, 0, w, h) }
        var b = IntArray(w * h)
        repeat(3) { box(a, b, w, h, r); box(b, a, h, w, r) } // each pass also transposes, so two give the picture back
        return Bitmap.createBitmap(a, w, h, Bitmap.Config.ARGB_8888)
    }

    /** Horizontal box blur of [s] (w x h) written transposed into [d] (h x w). */
    private fun box(s: IntArray, d: IntArray, w: Int, h: Int, r: Int) {
        val n = 2 * r + 1
        for (y in 0 until h) {
            var cr = 0; var cg = 0; var cb = 0
            fun at(x: Int) = s[y * w + x.coerceIn(0, w - 1)]
            for (x in -r..r) { val p = at(x); cr += p shr 16 and 255; cg += p shr 8 and 255; cb += p and 255 }
            for (x in 0 until w) {
                d[x * h + y] = (255 shl 24) or (cr / n shl 16) or (cg / n shl 8) or (cb / n)
                val o = at(x - r); val i = at(x + r + 1)
                cr += (i shr 16 and 255) - (o shr 16 and 255); cg += (i shr 8 and 255) - (o shr 8 and 255); cb += (i and 255) - (o and 255)
            }
        }
    }

    /** Most visited sites by host, as shortcuts ([Store.io] thread). */
    fun topSites(ctx: Context, n: Int): List<JSONObject> {
        val m = LinkedHashMap<String, Long>()
        Store.get(ctx).readableDatabase.rawQuery("SELECT url,visits FROM history ORDER BY visits DESC, last DESC LIMIT 500", null).use { c ->
            while (c.moveToNext()) {
                val u = HomeModel.webUrl(c.getString(0)) ?: continue
                val origin = u.substringBefore("://") + "://" + u.substringAfter("://").substringBefore('/').substringBefore('?').substringBefore('#')
                m[origin] = (m[origin] ?: 0) + c.getLong(1)
            }
        }
        return m.entries.sortedByDescending { it.value }.take(n).map { HomeModel.shortcut(HomeModel.host(it.key), it.key) }
    }
}
