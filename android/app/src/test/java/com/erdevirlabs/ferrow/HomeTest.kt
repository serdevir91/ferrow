package com.erdevirlabs.ferrow

import org.json.JSONArray
import org.json.JSONObject
import org.junit.Assert.assertEquals
import org.junit.Assert.assertFalse
import org.junit.Assert.assertNull
import org.junit.Assert.assertTrue
import org.junit.Test
import java.io.File

/** The layout model must answer like the desktop's: both run the cases of desktop/src/home_fixture.json. */
class HomeTest {
    private val fixture = JSONObject(File(System.getProperty("ferrow.root"), "desktop/src/home_fixture.json").readText())

    /** JSON as plain values, so key order and 20 / 20.0 do not matter. */
    private fun plain(v: Any?): Any? = when (v) {
        is JSONObject -> v.keys().asSequence().associateWith { plain(v.get(it)) }
        is JSONArray -> (0 until v.length()).map { plain(v.get(it)) }
        is Number -> v.toDouble()
        else -> v
    }

    @Test fun defaultIsTheDesktopDefault() = assertEquals(plain(fixture.get("default")), plain(HomeModel.default()))

    @Test fun sharedCases() {
        val cases = fixture.getJSONArray("cases")
        assertTrue(cases.length() > 8)
        for (i in 0 until cases.length()) {
            val c = cases.getJSONObject(i)
            val out = HomeModel.sanitize(c.get("in"))
            assertEquals(c.getString("name"), plain(c.get("out")), plain(out))
            assertEquals(c.getString("name") + " (again)", plain(out), plain(HomeModel.sanitize(out)))
        }
    }

    @Test fun textOnPictureIsReadable() {
        fun lin(x: Float) = if (x <= .04045f) x / 12.92 else Math.pow((x + .055) / 1.055, 2.4)
        for (lo in 0..255 step 15) for (hi in lo..255 step 15) for (dim in 0..80 step 20) {
            val t = HomeModel.tone(lo, hi, dim); val d = 1 - dim / 100f
            // The hardest part for light text is the bright one, for dark text the dark one.
            val x = (if (t.light) hi else lo) / 255f * d
            val y = if (t.light) x * (1 - t.scrim) else x + (1 - x) * t.scrim
            val c = if (t.light) 1.05 / (lin(y) + .05) else (lin(y) + .05) / (lin(.07f) + .05)
            assertTrue("lo=$lo hi=$hi dim=$dim contrast=$c", c >= 4.4)
        }
    }

    @Test fun gradientsAreTheDesktopOnes() {
        val html = File(System.getProperty("ferrow.root"), "desktop/src/home.html").readText().substringAfter("const G = {").substringBefore("};")
        fun row(s: String) = Regex("#[0-9a-f]{6}").findAll(s).joinToString(" ") { it.value }
        val rows = Regex("(\\w+): \\[\\[([^]]+)], \\[([^]]+)]]").findAll(html).associate { it.groupValues[1] to listOf(row(it.groupValues[2]), row(it.groupValues[3])) }
        assertEquals(rows, HomeArt.TABLE.mapValues { it.value.toList() })
        assertEquals(HomeModel.GRADIENTS, rows.keys.toList() + "accent")
    }

    @Test fun typedAddresses() {
        assertEquals("https://example.com/a", HomeModel.typedUrl(" example.com/a "))
        assertEquals("http://localhost:3000/", HomeModel.typedUrl("http://localhost:3000/"))
        assertEquals("https://example.com:8080", HomeModel.typedUrl("example.com:8080"))
        listOf("javascript:alert(1)", "file:///etc/passwd", "two words.com", "nothing", "", "data:text/html,x").forEach { assertNull(it, HomeModel.typedUrl(it)) }
    }

    @Test fun weatherAsksOnlyForAChosenCity() {
        val l = HomeModel.default()
        assertNull(HomeModel.placeKey(l))
        l.getJSONArray("widgets").put(JSONObject().put("type", "weather"))
        assertNull(HomeModel.placeKey(HomeModel.sanitize(l)))
        HomeModel.find(l, "weather")!!.put("city", JSONObject().put("name", "Izmir").put("lat", 38.41273).put("lon", 27.13838))
        val key = HomeModel.placeKey(HomeModel.sanitize(l))!!
        assertEquals("38.41,27.14", key)
        assertTrue(HomeModel.forecastUrl(key).startsWith("https://api.open-meteo.com/v1/forecast?latitude=38.41&longitude=27.14&"))
        assertTrue(HomeModel.citiesUrl("New York&x=1").contains("name=New%20York%26x%3D1&"))
        assertFalse(HomeModel.citiesUrl("a").contains("Ferrow"))
    }
}
