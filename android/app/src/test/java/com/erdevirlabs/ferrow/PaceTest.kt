package com.erdevirlabs.ferrow

import org.junit.Assert.assertFalse
import org.junit.Assert.assertTrue
import org.junit.Test

class PaceTest {
    @Test fun fastThenAlmostNothingIsReplaced() {
        val p = Pace(0)
        assertFalse(p.crawls(4_000, 4 shl 20))
        assertFalse(p.crawls(8_000, 4096))
        assertFalse(p.crawls(12_000, 4096))
        assertTrue(p.crawls(16_000, 4096))
    }

    @Test fun slowNetworkIsLeftAlone() {
        val p = Pace(0)
        for (i in 1..50) assertFalse(p.crawls(i * 4_000L, 4096))
    }
}
