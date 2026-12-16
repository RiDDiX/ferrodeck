package app.ferrodeck

import org.junit.Assert.assertEquals
import org.junit.Test

class PlayerTest {
    @Test
    fun coverTintSkipsTransparentAndNeutralSamples() {
        assertEquals(0xff62d2c1.toInt(), coverColor(intArrayOf(0x00123456, 0xff878788.toInt())))
        assertEquals(0xff506478.toInt(), coverColor(intArrayOf(0x00123456, 0xff506478.toInt())))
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
}
