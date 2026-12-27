package com.erdevirlabs.ferrow

import org.junit.Assert.assertArrayEquals
import org.junit.Assert.assertEquals
import org.junit.Assert.assertNull
import org.junit.Test

class DesktopSiteTest {
    @Test fun mobileHostsGetTheirDesktopAddress() {
        assertEquals("https://en.wikipedia.org/wiki/Web#a?b", DesktopSite.address("https://en.m.wikipedia.org/wiki/Web#a?b"))
        assertEquals("https://facebook.com/x?y=m.z", DesktopSite.address("https://m.facebook.com/x?y=m.z"))
        assertEquals("http://site.com.tr:8080/", DesktopSite.address("http://M.site.com.tr:8080/"))
        assertEquals("https://twitter.com/", DesktopSite.address("https://mobile.twitter.com/"))
    }

    @Test fun otherHostsStay() {
        for (u in listOf("https://www.site.com/m/", "https://m.co/", "https://forum.x.m.site.com/", "https://mail.site.com/", "https://10.0.2.2/", "file:///m.a.b/", "about:blank", "not a url"))
            assertNull(u, DesktopSite.address(u))
    }

    @Test fun youtubeIsAskedAsATablet() {
        assertEquals("https://www.youtube.com/watch?v=a|b&t=1&app=desktop&persist_app=0", DesktopSite.youtubePage("https://m.youtube.com/watch?v=a|b&t=1#x"))
        assertEquals("https://www.youtube.com/?app=desktop&persist_app=0", DesktopSite.youtubePage("https://m.youtube.com/?app=m&persist_app=1"))
        for (u in listOf("https://m.youtube.com/?app=desktop", "https://m.youtube.com/signin?next=x", "https://www.youtube.com/", "https://m.site.com/?u=//m.youtube.com/"))
            assertNull(u, DesktopSite.youtubePage(u))
        for (u in listOf("https://www.youtube.com/watch?v=a|b", "https://m.youtube.com", "http://youtube.com/#a")) assertEquals(u, true, DesktopSite.asTablet(u))
        for (u in listOf("https://music.youtube.com/", "https://studio.youtube.com/", "https://notyoutube.com/", "about:blank")) assertEquals(u, false, DesktopSite.asTablet(u))
    }

    @Test fun tabletHintsKeepAndroid() {
        val h = DesktopSite.tabletHints(mapOf("MOBILE" to true, "PLATFORM" to "Android", "MODEL" to "Pixel 9", "FORM_FACTORS" to arrayOf("Mobile")))
        assertEquals(false, h["MOBILE"]); assertEquals("Android", h["PLATFORM"]); assertEquals("", h["MODEL"])
        assertArrayEquals(arrayOf("Tablet"), h["FORM_FACTORS"] as Array<*>)
    }

    @Test fun hintsSayDesktop() {
        val h = DesktopSite.hints(mapOf("MOBILE" to true, "PLATFORM" to "Android", "FULL_VERSION" to "158.0.1", "MODEL" to "Pixel 9", "FORM_FACTORS" to arrayOf("Mobile"),
            "BRAND_VERSION_LIST" to arrayOf(arrayOf("Chromium", "158", "158.0.1"), arrayOf("Android WebView", "158", "158.0.1"))))
        assertEquals(false, h["MOBILE"]); assertEquals("Linux", h["PLATFORM"]); assertEquals("", h["MODEL"]); assertEquals("158.0.1", h["FULL_VERSION"])
        assertArrayEquals(arrayOf("Desktop"), h["FORM_FACTORS"] as Array<*>)
        @Suppress("UNCHECKED_CAST") val b = h["BRAND_VERSION_LIST"] as Array<Array<String>>
        assertArrayEquals(arrayOf("Google Chrome", "158", "158.0.1"), b[1]); assertEquals("Chromium", b[0][0])
    }
}
