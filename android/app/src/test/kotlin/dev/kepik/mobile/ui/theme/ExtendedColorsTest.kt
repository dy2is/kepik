package dev.kepik.mobile.ui.theme

import org.junit.Assert.assertEquals
import org.junit.Assert.assertTrue
import org.junit.Test

class ExtendedColorsTest {
    @Test
    fun extendedTones_coverAllRolesAndAreOpaque() {
        listOf(false, true).forEach { dark ->
            val tones = kepikExtendedTones(dark)
            assertEquals(ExtendedColorRole.entries.size, tones.size)
            ExtendedColorRole.entries.forEach { role ->
                val argb = tones.getValue(role)
                assertEquals("$role must be opaque", 0xFF, (argb ushr 24) and 0xFF)
            }
        }
    }

    @Test
    fun extendedTones_meetWcagContrastInLightAndDark() {
        listOf(false, true).forEach { dark ->
            val tones = kepikExtendedTones(dark)
            assertPair(tones, ExtendedColorRole.OnSuccess, ExtendedColorRole.Success, 4.5, dark)
            assertPair(
                tones,
                ExtendedColorRole.OnSuccessContainer,
                ExtendedColorRole.SuccessContainer,
                4.5,
                dark,
            )
            assertPair(tones, ExtendedColorRole.OnWarning, ExtendedColorRole.Warning, 4.5, dark)
            assertPair(
                tones,
                ExtendedColorRole.OnWarningContainer,
                ExtendedColorRole.WarningContainer,
                4.5,
                dark,
            )
            assertPair(tones, ExtendedColorRole.DiffAddedFg, ExtendedColorRole.DiffAddedBg, 6.0, dark)
            assertPair(
                tones,
                ExtendedColorRole.DiffRemovedFg,
                ExtendedColorRole.DiffRemovedBg,
                6.0,
                dark,
            )
            assertPair(tones, ExtendedColorRole.DiffHunkFg, ExtendedColorRole.DiffHunkBg, 5.5, dark)
        }
    }

    private fun assertPair(
        tones: Map<ExtendedColorRole, Int>,
        fg: ExtendedColorRole,
        bg: ExtendedColorRole,
        minRatio: Double,
        dark: Boolean,
    ) {
        val ratio = contrastRatio(tones.getValue(fg), tones.getValue(bg))
        assertTrue(
            "dark=$dark $fg on $bg contrast was $ratio, expected >= $minRatio",
            ratio >= minRatio,
        )
    }
}
