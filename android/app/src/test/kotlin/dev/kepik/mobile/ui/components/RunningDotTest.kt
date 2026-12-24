package dev.kepik.mobile.ui.components

import org.junit.Assert.assertEquals
import org.junit.Test

class RunningDotTest {
    @Test
    fun elapsed_formatsMinutesAndSeconds() {
        assertEquals("0:00", formatElapsed(0))
        assertEquals("0:01", formatElapsed(1_000))
        assertEquals("1:23", formatElapsed(83_000))
        assertEquals("59:59", formatElapsed(3_599_000))
    }

    @Test
    fun elapsed_formatsHours() {
        assertEquals("1:00:00", formatElapsed(3_600_000))
        assertEquals("1:01:01", formatElapsed(3_661_000))
    }

    @Test
    fun elapsed_neverGoesNegative() {
        assertEquals("0:00", formatElapsed(-5_000))
    }

    @Test
    fun latency_formatsMillisAndSeconds() {
        assertEquals("42 ms", formatLatency(42))
        assertEquals("999 ms", formatLatency(999))
        assertEquals("1.0 s", formatLatency(1_000))
        assertEquals("2.4 s", formatLatency(2_400))
    }

    @Test
    fun latency_neverGoesNegative() {
        assertEquals("0 ms", formatLatency(-10))
    }
}
