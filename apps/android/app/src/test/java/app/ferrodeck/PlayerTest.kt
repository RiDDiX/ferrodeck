package app.ferrodeck

import org.junit.Assert.assertEquals
import org.junit.Test
import uniffi.ferrodeck_ffi.LyricLine

class PlayerTest {
    @Test
    fun spectrumOnlyAcceleratesTheFocusedPlayer() {
        assertEquals(1000L, refreshDelay(false, true, true))
        assertEquals(100L, refreshDelay(true, false, true))
        assertEquals(100L, refreshDelay(true, true, false))
        assertEquals(200L, refreshDelay(true, false, false))
    }

    @Test
    fun checkCustomCacheLimit() {
        assertEquals(true, validCacheSize("768"))
        for (invalid in listOf("", "0", "-1", "2.5", ULong.MAX_VALUE.toString())) {
            assertEquals(false, validCacheSize(invalid))
        }
    }

    @Test
    fun currentTimeKeepsCompleteHours() {
        assertEquals("0:00", clock(-1.0))
        assertEquals("0:59", clock(59.99))
        assertEquals("1:00", clock(60.0))
        assertEquals("12:01:02", clock(43262.75))
    }

    @Test
    fun equalizerUsesHalfDecibelsAndSnapsToZero() {
        assertEquals(-24f, halfDb(-24f))
        assertEquals(-1.5f, halfDb(-1.59f))
        assertEquals(0f, halfDb(-.5f))
        assertEquals(0f, halfDb(.5f))
        assertEquals(1.5f, halfDb(1.37f))
        assertEquals(12f, halfDb(12f))
    }

    @Test
    fun lyricsFollowThePosition() {
        val lines = listOf(LyricLine(2.0, "One"), LyricLine(5.0, "Two"))
        assertEquals(listOf(-1, 0, 0, 1), listOf(1.9, 2.0, 4.9, 60.0).map { currentLine(lines, it) })
    }

    @Test
    fun meteredNetworksHaveTheirOwnLimit() {
        val options = Options(wifi = 0, mobile = 128)
        assertEquals(0u, options.limit(metered = false))
        assertEquals(128u, options.limit(metered = true))
    }
}
