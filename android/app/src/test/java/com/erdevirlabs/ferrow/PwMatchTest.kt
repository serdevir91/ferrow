package com.erdevirlabs.ferrow

import org.junit.Assert.assertEquals
import org.junit.Assert.assertNull
import org.junit.Test

class PwMatchTest {
    /** Stand-in for the Public Suffix List: two labels, three under github.io, none for IPs. */
    private val site = { h: String ->
        val p = h.split('.')
        when {
            h.all { it.isDigit() || it == '.' } || h == "github.io" -> null
            h.endsWith(".github.io") -> p.takeLast(3).joinToString(".")
            else -> p.takeLast(2).joinToString(".")
        }
    }
    private fun fit(page: String, saved: String) = PwMatch.fit(page, saved, site)
    private fun row(id: Long, origin: String, name: String, changed: Long) = Passwords.Login(id, origin, name, "x", 0, 0, changed)

    @Test fun fitRules() {
        assertEquals(0, fit("https://a.com", "https://a.com"))
        assertEquals(1, fit("https://a.com", "http://a.com"))
        assertEquals(1, fit("https://www.a.com", "https://m.a.com"))
        assertEquals(1, fit("https://login.shop.a.com", "https://shop.a.com"))
        assertEquals(1, fit("https://login.com", "https://www.login.com"))
        assertEquals(2, fit("https://mail.a.com", "https://shop.a.com"))
        assertNull(fit("http://a.com", "https://a.com"))
        assertNull(fit("https://a.com", "https://a.com:8443"))
        assertNull(fit("https://a.com", "https://nota.com"))
        assertNull(fit("https://bob.github.io", "https://alice.github.io"))
        assertNull(fit("https://www.github.io", "https://github.io"))
        assertEquals(1, fit("https://192.168.1.1", "http://192.168.1.1"))
        assertNull(fit("http://192.168.1.1", "http://192.168.1.2"))
    }

    @Test fun offersOnlyWhatBelongsHere() {
        val rows = listOf(
            row(1, "https://mail.firm.com", "ada", 9),
            row(2, "http://shop.firm.com", "Ada", 1), // old password under the http address
            row(3, "https://shop.firm.com", "ada", 5),
            row(4, "https://www.shop.firm.com", "bob", 1),
            row(5, "https://m.shop.firm.com", "bob", 7),
            row(6, "https://other.com", "ada", 9),
        )
        fun ids(page: String, name: String = "") = PwMatch.offer(rows, page, name, site).map { it.id }
        assertEquals(listOf(3L, 5L), ids("https://shop.firm.com"))
        assertEquals(listOf(5L), ids("https://shop.firm.com", "BOB"))
        assertEquals(listOf(3L, 5L), ids("https://shop.firm.com", "new@x"))
        assertEquals(listOf(1L), ids("https://mail.firm.com"))
        assertEquals(listOf(1L, 5L), ids("https://wiki.firm.com"))
    }
}
