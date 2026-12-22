package com.erdevirlabs.ferrow

import org.junit.Assert.assertEquals
import org.junit.Assert.assertNull
import org.junit.Test

class EngineUpdateTest {
    private fun rel(v: String, fraction: Double, day: Int) =
        """{"serving":{"startTime":"2026-12-${"%02d".format(day)}T10:00:00.123456Z"},"fraction":$fraction,"version":"$v"}"""

    private val json = """{"releases":[${rel("160.0.8195.60", 0.0025, 16)},${rel("159.0.8154.107", 0.995, 17)},${rel("159.0.8154.59", 0.0, 16)}]}"""
    private val day = 24L * 3600_000
    private val dec17 = 1_797_501_600_000L // 2026-12-17T10:00:00Z

    @Test fun majorVersionCountsAtOnce() = assertEquals("159.0.8154.107", EngineUpdate.newest(json, "158.0.8100.40", dec17 + 1000))

    @Test fun smallUpdateWaitsThreeDays() {
        assertNull(EngineUpdate.newest(json, "159.0.8154.58", dec17 + day))
        assertEquals("159.0.8154.107", EngineUpdate.newest(json, "159.0.8154.58", dec17 + 4 * day))
    }

    @Test fun currentOrStagedRolloutIsQuiet() {
        assertNull(EngineUpdate.newest(json, "159.0.8154.107", dec17 + 9 * day))
        assertNull(EngineUpdate.newest(json, "160.0.8195.60", dec17 + 9 * day))
        assertNull(EngineUpdate.newest("""{"releases":[${rel("160.0.8195.60", 0.0025, 1)}]}""", "159.0.1.1", dec17))
        assertNull(EngineUpdate.newest("{}", "159.0.1.1", dec17))
    }
}
