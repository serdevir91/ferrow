package com.erdevirlabs.ferrow

import org.junit.Assert.assertEquals
import org.junit.Assert.assertTrue
import org.junit.Test

class ErrorPageTest {
    @Test fun knowsTheErrorName() {
        assertEquals("NAME_NOT_RESOLVED", ErrorPage.name("net::ERR_NAME_NOT_RESOLVED"))
        assertEquals("", ErrorPage.name("<b>net::ERR_X</b>"))
        assertEquals("", ErrorPage.name(""))
    }

    @Test fun picksTheText() {
        assertEquals("No internet connection", ErrorPage.texts("net::ERR_INTERNET_DISCONNECTED", "a.b").title)
        assertEquals("Cannot find a.b", ErrorPage.texts("net::ERR_NAME_NOT_RESOLVED", "a.b").title)
        assertEquals("a.b takes too long", ErrorPage.texts("net::ERR_CONNECTION_TIMED_OUT", "a.b").title)
        assertEquals("Cannot connect to a.b", ErrorPage.texts("net::ERR_CONNECTION_REFUSED", "a.b").title)
        assertEquals("This page did not load", ErrorPage.texts("net::ERR_FAILED", "a.b").title)
        assertTrue(ErrorPage.texts("", "").text.startsWith("This page"))
    }
}
