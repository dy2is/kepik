package dev.kepik.mobile.ui.theme

import org.junit.Assert.assertEquals
import org.junit.Assert.assertTrue
import org.junit.Test

class TonalTest {
    @Test
    fun toneCurve_hitsBlackAndWhite() {
        assertEquals(0.0, toneToOklabLightness(0.0), 1e-9)
        assertEquals(1.0, toneToOklabLightness(100.0), 1e-9)
    }

    @Test
    fun toneCurve_isMonotonic() {
        var previous = -1.0
        for (tone in 0..100) {
            val lightness = toneToOklabLightness(tone.toDouble())
            assertTrue("tone $tone must be lighter than the previous one", lightness > previous)
            previous = lightness
        }
    }

    @Test
    fun oklch_roundTripsEveryAccentSeed() {
        KepikAccent.entries.mapNotNull { it.seedArgb }.forEach { seed ->
            val oklch = argbToOklch(seed)
            val roundTrip = oklchToArgb(oklch.lightness, oklch.chroma, oklch.hue)
            assertChannelClose(seed, roundTrip, tolerance = 2)
        }
    }

    @Test
    fun toneArgb_isDeterministic() {
        repeat(5) {
            assertEquals(
                toneArgb(hueDegrees = 195.0, chroma = 0.09, tone = 40.0),
                toneArgb(hueDegrees = 195.0, chroma = 0.09, tone = 40.0),
            )
        }
    }

    @Test
    fun contrastRatio_knownExtremes() {
        assertEquals(21.0, contrastRatio(0xFFFFFFFF.toInt(), 0xFF000000.toInt()), 0.01)
        assertEquals(1.0, contrastRatio(0xFF336699.toInt(), 0xFF336699.toInt()), 1e-9)
    }

    @Test
    fun oklchToArgb_staysInGamutForHighChroma() {
        val color = oklchToArgb(lightness = 0.5, chroma = 0.4, hueDegrees = 140.0)
        assertEquals(0xFF, (color ushr 24) and 0xFF)
    }

    private fun assertChannelClose(expected: Int, actual: Int, tolerance: Int) {
        for (shift in intArrayOf(16, 8, 0)) {
            val expectedChannel = (expected shr shift) and 0xFF
            val actualChannel = (actual shr shift) and 0xFF
            assertTrue(
                "channel $shift: expected ~$expectedChannel, got $actualChannel",
                kotlin.math.abs(expectedChannel - actualChannel) <= tolerance,
            )
        }
    }
}
