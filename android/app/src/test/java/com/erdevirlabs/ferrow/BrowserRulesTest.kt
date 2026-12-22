package com.erdevirlabs.ferrow

import android.view.KeyEvent
import com.erdevirlabs.ferrow.SitePerms.Verdict
import org.junit.Assert.assertEquals
import org.junit.Assert.assertFalse
import org.junit.Assert.assertNull
import org.junit.Assert.assertTrue
import org.junit.Test

class BrowserRulesTest {
    // ---- keyboard

    private fun key(code: Int, ctrl: Boolean = true, shift: Boolean = false, alt: Boolean = false) = Keys.map(code, ctrl, shift, alt)

    @Test fun desktopShortcuts() {
        assertEquals(Keys.Cmd.NEW_TAB, key(KeyEvent.KEYCODE_T)?.cmd)
        assertEquals(Keys.Cmd.REOPEN_TAB, key(KeyEvent.KEYCODE_T, shift = true)?.cmd)
        assertEquals(Keys.Cmd.CLOSE_TAB, key(KeyEvent.KEYCODE_W)?.cmd)
        assertEquals(Keys.Cmd.ADDRESS, key(KeyEvent.KEYCODE_L)?.cmd)
        assertEquals(Keys.Cmd.FIND, key(KeyEvent.KEYCODE_F)?.cmd)
        assertEquals(Keys.Cmd.RELOAD, key(KeyEvent.KEYCODE_R)?.cmd)
        assertEquals(Keys.Cmd.NEXT_TAB, key(KeyEvent.KEYCODE_TAB)?.cmd)
        assertEquals(Keys.Cmd.PREVIOUS_TAB, key(KeyEvent.KEYCODE_TAB, shift = true)?.cmd)
        assertEquals(Keys.Hit(Keys.Cmd.TAB_NUMBER, 0), key(KeyEvent.KEYCODE_1))
        assertEquals(Keys.Hit(Keys.Cmd.TAB_NUMBER, 7), key(KeyEvent.KEYCODE_8))
        assertEquals(Keys.Cmd.LAST_TAB, key(KeyEvent.KEYCODE_9)?.cmd)
    }

    @Test fun typingIsNeverAShortcut() {
        assertNull(key(KeyEvent.KEYCODE_T, ctrl = false))
        assertNull(key(KeyEvent.KEYCODE_TAB, ctrl = false))
        assertNull(key(KeyEvent.KEYCODE_L, alt = true)) // AltGr
        assertNull(key(KeyEvent.KEYCODE_C))
        assertNull(key(KeyEvent.KEYCODE_V))
        assertNull(key(KeyEvent.KEYCODE_R, shift = true))
    }

    // ---- site permissions

    private val site = "https://meet.example/room"

    @Test fun onlyHttpsPagesAsk() {
        assertEquals(Verdict.ASK, SitePerms.decide(site, "https://meet.example/", null))
        assertEquals(Verdict.DENY, SitePerms.decide("http://meet.example/", "http://meet.example/", null))
        assertEquals(Verdict.DENY, SitePerms.decide("http://meet.example/", "http://meet.example/", true))
        assertEquals(Verdict.DENY, SitePerms.decide(null, "https://meet.example/", true))
        assertEquals(Verdict.DENY, SitePerms.decide("file:///android_asset/home.html", "file://", null))
    }

    @Test fun storedDecisionWins() {
        assertEquals(Verdict.ALLOW, SitePerms.decide(site, "https://meet.example/", true))
        assertEquals(Verdict.DENY, SitePerms.decide(site, "https://meet.example/", false))
    }

    @Test fun foreignFramesNeverAsk() {
        assertEquals(Verdict.DENY, SitePerms.decide(site, "https://ads.example/", null))
        assertEquals(Verdict.DENY, SitePerms.decide(site, "http://ads.example/", true))
        assertEquals(Verdict.ALLOW, SitePerms.decide(site, "https://ads.example/", true))
        assertEquals(Verdict.DENY, SitePerms.decide(site, "https://meet.example:8443/", null))
        // Protected video in an embedded player asks in the name of the top site.
        assertEquals(Verdict.ASK, SitePerms.decide(site, "https://player.example/", null, askAcross = true))
    }

    // ---- file fields

    private val ext = mapOf("pdf" to "application/pdf", "jpg" to "image/jpeg")

    @Test fun acceptLists() {
        fun m(vararg a: String) = FileTypes.mimes(a.toList()) { ext[it] }
        assertEquals(listOf("image/*"), m("image/*"))
        assertEquals(listOf("application/pdf", "image/jpeg"), m(".pdf, .JPG"))
        assertEquals(listOf("image/png", "video/mp4"), m("image/png", "video/mp4"))
        assertEquals(emptyList<String>(), m(""))
        assertEquals(emptyList<String>(), m("*/*"))
        assertEquals(emptyList<String>(), m(".pdf", ".unknown"))
        assertEquals(emptyList<String>(), m("image/png", "nonsense"))
        assertTrue(FileTypes.images(m("image/*")))
        assertFalse(FileTypes.images(m("")))
        assertTrue(FileTypes.videos(m("video/mp4")))
    }

    // ---- crash loop

    @Test fun thirdCrashInAMinuteStops() {
        val g = CrashGuard()
        assertFalse(g.crashed(0))
        assertFalse(g.crashed(10_000))
        assertTrue(g.crashed(20_000))
        assertFalse(CrashGuard().run { crashed(0); crashed(50_000); crashed(120_000) })
    }
}
