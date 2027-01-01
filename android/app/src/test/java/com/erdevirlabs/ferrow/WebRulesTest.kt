package com.erdevirlabs.ferrow

import org.junit.Assert.assertEquals
import org.junit.Assert.assertFalse
import org.junit.Assert.assertNull
import org.junit.Assert.assertTrue
import org.junit.Test

class WebRulesTest {
    private val domain = { h: String -> if (h.count { it == '.' } == 0 || h == "github.io") "" else if (h.endsWith(".github.io")) h.split('.').takeLast(3).joinToString(".") else h.split('.').takeLast(2).joinToString(".") }

    @Test fun parsesLikeABrowser() {
        assertEquals("https://evil.com", WebRules.origin("https://google.com@evil.com/x"))
        assertEquals("https://google.com", WebRules.origin("https://google.com\\@evil.com/x"))
        assertEquals("http://a.com:8080", WebRules.origin("HTTP://A.com.:8080/p?q#f"))
        assertEquals("https://[::1]:3000", WebRules.origin("https://[::1]:3000/"))
        assertEquals("", WebRules.origin("javascript:alert(1)"))
        assertEquals("", WebRules.origin("file:///etc/hosts"))
        assertFalse(WebRules.sameOrigin("about:blank", "about:blank"))
        assertTrue(WebRules.sameOrigin("https://a.com/1", "https://a.com:443/2"))
        assertFalse(WebRules.sameOrigin("https://a.com/1", "http://a.com/1"))
    }

    @Test fun sameSiteNeedsARegistrableDomain() {
        assertTrue(WebRules.sameSite("m.shop.com", "www.shop.com", domain))
        assertFalse(WebRules.sameSite("a.github.io", "b.github.io", domain))
        assertTrue(WebRules.sameSite("192.168.1.1", "192.168.1.1") { "" })
        assertFalse(WebRules.sameSite("192.168.1.1", "192.168.1.2") { "" })
        assertFalse(WebRules.sameSite("", "", domain))
    }

    @Test fun searchWordsOnlyOnRealEngines() {
        assertEquals("cat videos", WebRules.searchWords("https://www.google.com/search?hl=en&q=cat+videos"))
        assertEquals("cats", WebRules.searchWords("https://duckduckgo.com/?q=cats&ia=web"))
        assertEquals("kedi", WebRules.searchWords("https://yandex.com/search/?text=kedi"))
        assertNull(WebRules.searchWords("https://google.evil.com/search?q=cats"))
        assertNull(WebRules.searchWords("https://www.google.com.evil.com/search?q=cats"))
        assertNull(WebRules.searchWords("http://www.google.com/search?q=cats"))
        assertNull(WebRules.searchWords("https://www.google.com:8443/search?q=cats"))
        assertNull(WebRules.searchWords("https://www.google.com/maps?q=cats"))
        for (q in listOf("mybank.com", "https%3A%2F%2Fmybank.com", "mybank.com+login", "mybank%E3%80%82com", "%E2%80%AEmybank.com", "mybank.com/login", "mybank.com:443"))
            assertNull(q, WebRules.searchWords("https://www.google.com/search?q=$q"))
        assertEquals("version 1.5", WebRules.searchWords("https://www.google.com/search?q=version+1.5"))
        assertEquals("cats", WebRules.searchWords("https://s.example.org/find?a=1&w=cats", "https://s.example.org/find?w=%s"))
        assertNull(WebRules.searchWords("https://s.example.org/other?w=cats", "https://s.example.org/find?w=%s"))
    }

    @Test fun searchTemplates() {
        assertEquals("https://s.example.org/?q=%s", WebRules.searchTemplate(" https://s.example.org/?q=%s "))
        assertEquals("http://192.168.1.5:8888/search?q=%s", WebRules.searchTemplate("http://192.168.1.5:8888/search?q=%s"))
        assertNull(WebRules.searchTemplate("http://s.example.org/?q=%s"))
        assertNull(WebRules.searchTemplate("https://s.example.org/?q="))
        assertNull(WebRules.searchTemplate("https://%s/"))
        assertNull(WebRules.searchTemplate("javascript:%s"))
    }

    private fun typed(s: String) = WebRules.typed(s)?.url

    @Test fun typedAddresses() {
        assertEquals("https://example.com", typed("example.com"))
        assertEquals("http://example.com", WebRules.typed("example.com")!!.retryHttp)
        assertEquals("https://example.com/a?b=c:1", typed("example.com/a?b=c:1"))
        assertEquals("http://localhost", typed("localhost"))
        assertEquals("http://localhost:3000/x", typed("localhost:3000/x"))
        assertEquals("http://192.168.1.1", typed("192.168.1.1"))
        assertEquals("", WebRules.typed("192.168.1.1")!!.retryHttp)
        assertEquals("http://10.0.0.2:8080", typed("10.0.0.2:8080"))
        assertEquals("http://nas:5000", typed("nas:5000"))
        assertEquals("http://nas.local", typed("nas.local"))
        assertEquals("http://[::1]:8080/", typed("[::1]:8080/"))
        assertEquals("https://example.com:443/", typed("example.com:443/"))
        assertEquals("http://example.com:8080", typed("example.com:8080"))
        assertEquals("https://8.8.8.8", typed("8.8.8.8"))
        assertEquals("https://a.com/x", typed("https://a.com/x"))
        assertEquals("", WebRules.typed("https://a.com/x")!!.retryHttp)
        for (s in listOf("cats", "what is example.com", "psalm:23", "me@example.com", "javascript:alert(1)", "javascript://a.com/%0aalert(1)", "")) assertNull(s, typed(s))
    }

    @Test fun localHosts() {
        for (h in listOf("localhost", "a.localhost", "127.0.0.1", "10.1.2.3", "172.16.0.1", "172.31.9.9", "192.168.0.1", "169.254.1.1", "::1", "fd00::1", "fe80::1", "printer.lan")) assertTrue(h, WebRules.isLocal(h))
        for (h in listOf("172.32.0.1", "192.169.0.1", "10.example.com", "8.8.8.8", "localhost.evil.com", "2001:db8::1", "1920.168.0.1")) assertFalse(h, WebRules.isLocal(h))
    }

    @Test fun httpsTwin() {
        assertEquals("https://a.com/x?y#z", WebRules.httpsTwin("http://a.com/x?y#z"))
        assertNull(WebRules.httpsTwin("http://a.com:8080/"))
        assertNull(WebRules.httpsTwin("https://a.com/"))
    }

    @Test fun refererPolicy() {
        val page = "https://user:pw@shop.com/cart?id=7#top"
        assertEquals("https://shop.com/cart?id=7", WebRules.referer(page, "https://shop.com/file"))
        assertEquals("https://shop.com/", WebRules.referer(page, "https://cdn.net/file"))
        assertEquals("https://shop.com/", WebRules.referer(page, "https://shop.com:444/file"))
        assertEquals("", WebRules.referer(page, "http://shop.com/file"))
        assertEquals("http://shop.com/", WebRules.referer("http://shop.com/a", "https://shop.com/b"))
        assertEquals("", WebRules.referer("", "https://shop.com/b"))
        assertEquals("", WebRules.referer("content://x/y", "https://shop.com/b"))
    }

    @Test fun redirects() {
        assertEquals("https://a.com/y", WebRules.redirect("https://a.com/x", "/y"))
        assertEquals("https://b.com/", WebRules.redirect("https://a.com/x", "//b.com/"))
        assertEquals("http://a.com/y", WebRules.redirect("https://a.com/x", "http://a.com/y"))
        assertNull(WebRules.redirect("https://a.com/x", "http://a.com/y", httpsOnly = true))
        assertNull(WebRules.redirect("https://a.com/x", "file:///data/x"))
        assertNull(WebRules.redirect("https://a.com/x", null))
    }

    @Test fun namesAndPackages() {
        assertEquals("invoicefdp.apk", WebRules.stripFormat("invoice\u202Efdp.apk"))
        assertEquals("a\uD83D\uDE00b", WebRules.stripFormat("a\uD83D\uDE00\u200Fb\uDB40\uDC01"))
        assertEquals("invoicefdp.apk", WebRules.fileName("x/../invoice\u202Efdp.apk"))
        assertEquals("b.txt", WebRules.fileName("..\\a\\b\u0000.txt"))
        assertEquals("download", WebRules.fileName("..\u200B"))
        assertTrue(WebRules.isAppPackage("A.APK"))
        assertTrue(WebRules.isAppPackage("a.xapk"))
        assertTrue(WebRules.isAppPackage("a.bin", "application/vnd.android.package-archive"))
        assertFalse(WebRules.isAppPackage("apk.pdf", "application/pdf"))
    }

    @Test fun pagesInsteadOfFiles() {
        assertTrue(WebRules.pageInsteadOfFile("text/html; charset=utf-8", "a b.torrent"))
        assertTrue(WebRules.pageInsteadOfFile("application/xhtml+xml", "x.ZIP"))
        assertFalse(WebRules.pageInsteadOfFile("application/force-download", "a.torrent"))
        assertFalse(WebRules.pageInsteadOfFile(null, "a.torrent"))
        for (n in listOf("page.html", "download.php", "download", ".zip", "Mr. Long title here")) assertFalse(n, WebRules.pageInsteadOfFile("text/html", n))
        assertTrue(WebRules.startsPage("\u00EF\u00BB\u00BF \n<!DOCTYPE HTML>".toByteArray(Charsets.ISO_8859_1)))
        assertTrue(WebRules.startsPage("<Html lang=en>".toByteArray()))
        assertFalse(WebRules.startsPage("d8:announce30:".toByteArray()))
        assertFalse(WebRules.startsPage(ByteArray(0)))
    }

    @Test fun scriptSources() {
        assertEquals("greasyfork.org/scripts/12", WebRules.scriptSource("https://update.greasyfork.org/scripts/12/Name%20A.user.js"))
        assertEquals("greasyfork.org/scripts/12", WebRules.scriptSource("https://greasyfork.org/scripts/12-name/code/x.user.js?v=2"))
        assertEquals("a.com/x.user.js", WebRules.scriptSource("https://www.a.com/x.user.js?v=1"))
        assertFalse(WebRules.scriptSource("https://a.com/x.user.js") == WebRules.scriptSource("https://b.com/x.user.js"))
    }

    @Test fun intentFallback() {
        assertEquals("https://a.com/", WebRules.fallbackUrl("https://a.com/"))
        assertNull(WebRules.fallbackUrl("javascript:alert(1)"))
        assertNull(WebRules.fallbackUrl("intent://x"))
        assertNull(WebRules.fallbackUrl(null))
    }
}
