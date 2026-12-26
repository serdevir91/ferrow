package com.erdevirlabs.ferrow

import org.junit.Assert.assertEquals
import org.junit.Assert.assertFalse
import org.junit.Assert.assertNotEquals
import org.junit.Assert.assertTrue
import org.junit.Test

class PopupRulesTest {
    private val same = { a: String, b: String -> WebRules.parse(a)?.host?.split('.')?.takeLast(2) == WebRules.parse(b)?.host?.split('.')?.takeLast(2) }
    private fun allowed(url: String, hit: Int, href: String = "", strict: Boolean = false) = PopupRules.allowed(url, hit, href, strict, same)

    @Test fun scriptLinksAreNoTarget() {
        val page = "https://site.com/v/1"
        assertEquals("", PopupRules.target("javascript:void(0)", page))
        assertEquals("", PopupRules.target("$page#", page))
        assertEquals("", PopupRules.target("", page))
        assertEquals("https://other.com/a", PopupRules.target("https://other.com/a", page))
    }

    @Test fun aLinkOpensOnlyItself() {
        assertTrue(allowed("https://www.other.com/b", PopupRules.CONTROL, "https://other.com/a"))
        assertFalse(allowed("https://ad.net/x", PopupRules.CONTROL, "https://other.com/a"))
        assertFalse(allowed("https://ad.net/x", PopupRules.CONTROL, "https://other.com/a", strict = true))
    }

    @Test fun emptyAreaAndPlayerOpenNothing() {
        assertFalse(allowed("https://ad.net/x", PopupRules.EMPTY))
        assertFalse(allowed("https://ad.net/x", PopupRules.PLAYER))
        assertFalse(allowed("https://accounts.google.com/o", PopupRules.EMPTY))
    }

    @Test fun strictModeKeepsSignIn() {
        assertTrue(allowed("https://ad.net/x", PopupRules.CONTROL))
        assertFalse(allowed("https://ad.net/x", PopupRules.CONTROL, strict = true))
        assertTrue(allowed("https://accounts.google.com/o", PopupRules.CONTROL, strict = true))
        assertFalse(allowed("https://accounts.google.com.ad.net/o", PopupRules.CONTROL, strict = true))
    }

    @Test fun strictModeKeepsOtherSignInServices() {
        assertTrue(allowed("https://login.shop.com/auth?client_id=1&redirect_uri=x", PopupRules.CONTROL, strict = true))
        assertFalse(allowed("http://ad.net/auth?client_id=1&redirect_uri=x", PopupRules.CONTROL, strict = true))
        assertFalse(allowed("https://ad.net/auth?client_id=1&redirect_uri=x", PopupRules.EMPTY, strict = true))
    }

    private val page = "https://tube.com/"
    private fun goes(url: String, hit: Int, href: String = "", chained: Boolean = false, opened: Boolean = false, strict: Boolean = true) =
        PopupRules.move(url, page, hit, href, chained, opened, strict, same) == PopupRules.Move.GO

    @Test fun aLinkToAnotherSiteMayMove() {
        assertTrue(goes("https://new.org/", PopupRules.CONTROL, "https://old.com/", chained = true))
        assertTrue(goes("https://old.com/", PopupRules.CONTROL, "https://old.com/", opened = true))
        assertFalse(goes("https://ad.net/", PopupRules.CONTROL, "https://old.com/"))
    }

    @Test fun anOwnLinkIsNotSoldToAnAd() {
        assertFalse(goes("https://ad.net/", PopupRules.CONTROL, "https://tube.com/video/1", chained = true))
        assertFalse(goes("https://ad.net/", PopupRules.CONTROL, "https://tube.com/video/1"))
        assertTrue(goes("https://other.org/a", PopupRules.CONTROL, "https://tube.com/leave?u=https%3A%2F%2Fother.org%2Fa", chained = true))
    }

    @Test fun emptyTapsPlayerAndTabUnders() {
        assertFalse(goes("https://ad.net/", PopupRules.EMPTY))
        assertTrue(goes("https://ad.net/", PopupRules.EMPTY, strict = false))
        assertFalse(goes("https://ad.net/", PopupRules.PLAYER, strict = false))
        assertFalse(goes("https://ad.net/", PopupRules.CONTROL, opened = true, strict = false))
        assertTrue(goes("https://pay.com/", PopupRules.CONTROL))
    }

    @Test fun incognitoSitesAreHashed() {
        val h = IncognitoSites.hash("salt", "Site.com")
        assertEquals(h, IncognitoSites.hash("salt", "site.com"))
        assertNotEquals(h, IncognitoSites.hash("other", "site.com"))
        assertEquals("salt" to setOf(h), IncognitoSites.parse("salt\n$h\n\n"))
        assertEquals("" to emptySet<String>(), IncognitoSites.parse(""))
    }
}
