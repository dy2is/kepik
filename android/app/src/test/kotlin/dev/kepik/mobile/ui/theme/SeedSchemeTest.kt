package dev.kepik.mobile.ui.theme

import org.junit.Assert.assertEquals
import org.junit.Assert.assertNull
import org.junit.Assert.assertTrue
import org.junit.Test

class SeedSchemeTest {
    @Test
    fun accentSeeds_matchTheDesktopPresets() {
        assertEquals(0x4D5FCD, KepikAccent.Iris.seedArgb!! and 0xFFFFFF)
        assertEquals(0x008993, KepikAccent.Lagoon.seedArgb!! and 0xFFFFFF)
        assertEquals(0x688D39, KepikAccent.Moss.seedArgb!! and 0xFFFFFF)
        assertEquals(0xD05A17, KepikAccent.Ember.seedArgb!! and 0xFFFFFF)
        assertEquals(0xBC3C6E, KepikAccent.Rose.seedArgb!! and 0xFFFFFF)
        assertNull(KepikAccent.System.seedArgb)
        assertEquals(KepikAccent.Lagoon, KepikAccent.Default)
    }

    @Test
    fun accentLabels_matchTheDesktopNames() {
        assertEquals(
            listOf("System", "Iris", "Lagoon", "Moss", "Ember", "Rose"),
            KepikAccent.entries.map { it.label },
        )
    }

    @Test
    fun accentKeys_roundTrip() {
        KepikAccent.entries.forEach { accent ->
            assertEquals(accent, KepikAccent.fromKey(accent.key))
        }
        assertEquals(KepikAccent.Default, KepikAccent.fromKey("unknown"))
        assertEquals(KepikAccent.Default, KepikAccent.fromKey(null))
        assertEquals(KepikAccent.Rose, KepikAccent.fromKey(" ROSE "))
    }

    @Test
    fun tones_areDeterministic() {
        KepikAccent.entries.mapNotNull { it.seedArgb }.forEach { seed ->
            assertEquals(kepikTones(seed, dark = false), kepikTones(seed, dark = false))
            assertEquals(kepikTones(seed, dark = true), kepikTones(seed, dark = true))
        }
    }

    @Test
    fun tones_coverEveryRoleAndAreOpaque() {
        KepikAccent.entries.mapNotNull { it.seedArgb }.forEach { seed ->
            listOf(false, true).forEach { dark ->
                val tones = kepikTones(seed, dark)
                assertEquals(ColorRole.entries.size, tones.size)
                ColorRole.entries.forEach { role ->
                    val color = tones.getValue(role)
                    assertEquals("$role must be opaque", 0xFF, (color ushr 24) and 0xFF)
                }
            }
        }
    }

    @Test
    fun lightSchemes_areReadable() {
        KepikAccent.entries.mapNotNull { it.seedArgb }.forEach { seed ->
            val tones = kepikTones(seed, dark = false)
            assertReadable(tones, "light")
        }
    }

    @Test
    fun darkSchemes_areReadable() {
        KepikAccent.entries.mapNotNull { it.seedArgb }.forEach { seed ->
            val tones = kepikTones(seed, dark = true)
            assertReadable(tones, "dark")
        }
    }

    @Test
    fun surfaces_carryTheSeedHue() {
        val seedArgb = KepikAccent.Lagoon.seedArgb ?: error("Lagoon must have a seed")
        val tones = kepikTones(seedArgb, dark = false)
        val container = argbToOklch(tones.getValue(ColorRole.SurfaceContainer))
        val seed = argbToOklch(seedArgb)
        val rawDiff = kotlin.math.abs(container.hue - seed.hue)
        val hueDistance = kotlin.math.min(rawDiff, 360.0 - rawDiff)
        assertTrue("surface container hue should stay near the seed hue (+15° Expressive), was $hueDistance", hueDistance < 45.0)
    }

    @Test
    fun containerSteps_areVisible() {
        listOf(false, true).forEach { dark ->
            KepikAccent.entries.mapNotNull { it.seedArgb }.forEach { seed ->
                val tones = kepikTones(seed, dark)
                val levels = listOf(
                    ColorRole.SurfaceContainerLowest,
                    ColorRole.SurfaceContainerLow,
                    ColorRole.SurfaceContainer,
                    ColorRole.SurfaceContainerHigh,
                    ColorRole.SurfaceContainerHighest,
                )
                levels.zipWithNext().forEach { (prev, next) ->
                    val prevTone = argbTone(tones.getValue(prev))
                    val nextTone = argbTone(tones.getValue(next))
                    val delta = if (dark) nextTone - prevTone else prevTone - nextTone
                    assertTrue(
                        "dark=$dark seed=${seed.toString(16)} $prev ($prevTone) -> $next ($nextTone) delta was $delta, expected >= 1.5 L*",
                        delta >= 1.5,
                    )
                }
            }
        }
    }

    private fun assertReadable(tones: Map<ColorRole, Int>, mode: String) {
        assertContrast(tones, ColorRole.OnPrimary, ColorRole.Primary, 4.5, mode)
        assertContrast(tones, ColorRole.OnSecondary, ColorRole.Secondary, 4.5, mode)
        assertContrast(tones, ColorRole.OnTertiary, ColorRole.Tertiary, 4.5, mode)
        assertContrast(tones, ColorRole.OnSurface, ColorRole.Surface, 7.0, mode)
        assertContrast(tones, ColorRole.OnSurfaceVariant, ColorRole.Surface, 4.5, mode)
        assertContrast(tones, ColorRole.OnPrimaryContainer, ColorRole.PrimaryContainer, 4.5, mode)
        assertContrast(tones, ColorRole.OnSecondaryContainer, ColorRole.SecondaryContainer, 4.5, mode)
        assertContrast(tones, ColorRole.OnTertiaryContainer, ColorRole.TertiaryContainer, 4.5, mode)
        assertContrast(tones, ColorRole.OnError, ColorRole.Error, 4.5, mode)
    }

    @Test
    fun tonalSpotScheme_hasDistinctSecondaryAndTertiary() {
        KepikAccent.entries.mapNotNull { it.seedArgb }.forEach { seed ->
            listOf(false, true).forEach { dark ->
                val tones = kepikTones(seed, dark)
                val secondary = argbToOklch(tones.getValue(ColorRole.Secondary))
                val tertiary = argbToOklch(tones.getValue(ColorRole.Tertiary))
                assertTrue(
                    "dark=$dark secondary chroma should carry tint, was ${secondary.chroma}",
                    secondary.chroma >= 0.015,
                )
                assertTrue(
                    "dark=$dark tertiary chroma should be expressive, was ${tertiary.chroma}",
                    tertiary.chroma >= 0.035,
                )
            }
        }
    }

    @Test
    fun contrastOnArgb_alwaysExceedsWcagMinimum() {
        val backgrounds = KepikAccent.entries.mapNotNull { it.seedArgb } + listOf(
            0xFFFFFFFF.toInt(),
            0xFF000000.toInt(),
            0xFFF5E653.toInt(),
            0xFFB8F3FF.toInt(),
            0xFF1A1C1E.toInt(),
        )
        backgrounds.forEach { bg ->
            val fg = contrastOnArgb(bg)
            val ratio = contrastRatio(fg, bg)
            assertTrue("contrast for 0x${bg.toString(16)} was $ratio, expected >= 4.5", ratio >= 4.5)
        }
    }

    @Test
    fun allColorStyles_produceReadableDeterministicSchemes() {
        val seed = KepikAccent.Iris.seedArgb!!
        KepikColorStyle.entries.forEach { style ->
            listOf(false, true).forEach { dark ->
                val tones = kepikTones(seed, dark, style)
                assertEquals(ColorRole.entries.size, tones.size)
                assertEquals(tones, kepikTones(seed, dark, style))
                assertReadable(tones, "$style/${if (dark) "dark" else "light"}")
            }
        }
    }

    private fun assertContrast(
        tones: Map<ColorRole, Int>,
        foreground: ColorRole,
        background: ColorRole,
        minimum: Double,
        mode: String,
    ) {
        val ratio = contrastRatio(tones.getValue(foreground), tones.getValue(background))
        assertTrue(
            "$mode $foreground on $background was $ratio, expected >= $minimum",
            ratio >= minimum,
        )
    }
}
