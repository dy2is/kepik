package dev.kepik.mobile.ui.sessions

import dev.kepik.mobile.ui.theme.KepikAccent
import org.junit.Assert.assertEquals
import org.junit.Assert.assertFalse
import org.junit.Assert.assertNull
import org.junit.Assert.assertTrue
import org.junit.Test

class ThemeSyncTest {

  @Test
  fun `system accent maps to the dynamic sentinel`() {
    val resolved = resolvePcTheme("system", "preferences")
    assertEquals(PC_SYSTEM_SEED, resolved.seedColor)
    assertFalse(resolved.usedFallback)
    assertNull(resolved.note)
    assertTrue(isPcDynamic(resolved.seedColor))
  }

  @Test
  fun `each fixed accent maps to its desktop seed`() {
    assertEquals(
      KepikAccent.Iris.seedArgb!!.toLong() and 0xFFFFFFFFL,
      resolvePcTheme("iris", "preferences").seedColor,
    )
    assertEquals(
      KepikAccent.Lagoon.seedArgb!!.toLong() and 0xFFFFFFFFL,
      resolvePcTheme("lagoon", "preferences").seedColor,
    )
    assertEquals(
      KepikAccent.Rose.seedArgb!!.toLong() and 0xFFFFFFFFL,
      resolvePcTheme("ROSE", "preferences").seedColor,
    )
  }

  @Test
  fun `default source falls back to lagoon with a note`() {
    val resolved = resolvePcTheme("iris", "default")
    assertEquals(KepikAccent.Lagoon.seedArgb!!.toLong() and 0xFFFFFFFFL, resolved.seedColor)
    assertTrue(resolved.usedFallback)
    assertEquals("PC theme unavailable, using Lagoon", resolved.note)
  }

  @Test
  fun `invalid source falls back to lagoon`() {
    val resolved = resolvePcTheme("rose", "invalid")
    assertEquals(KepikAccent.Lagoon.seedArgb!!.toLong() and 0xFFFFFFFFL, resolved.seedColor)
    assertTrue(resolved.usedFallback)
  }

  @Test
  fun `missing or unknown accent falls back to lagoon`() {
    listOf(null, "", "chartreuse").forEach { key ->
      val resolved = resolvePcTheme(key, "preferences")
      assertEquals(KepikAccent.Lagoon.seedArgb!!.toLong() and 0xFFFFFFFFL, resolved.seedColor)
      assertTrue(resolved.usedFallback)
    }
  }

  @Test
  fun `six seed swatches are offered`() {
    assertEquals(6, KepikSeedPresets.size)
    assertEquals(KepikSeedPresets.map { it.name }.toSet().size, KepikSeedPresets.size)
    assertTrue(KepikSeedPresets.all { it.argb in 0..0xFFFFFFFFL })
  }

  @Test
  fun `pc theme projects dark mode and color style alongside accent`() {
    val resolved =
      resolvePcTheme(
        accentKey = "iris",
        source = "preferences",
        dark = true,
        colorStyle = "vibrant",
      )
    assertEquals(KepikAccent.Iris.seedArgb!!.toLong() and 0xFFFFFFFFL, resolved.seedColor)
    assertEquals(dev.kepik.mobile.data.DisplayThemeMode.Dark, resolved.displayMode)
    assertEquals("vibrant", resolved.colorStyle)
    assertFalse(resolved.usedFallback)

    val light = resolvePcTheme("rose", "preferences", dark = false, colorStyle = "EXPRESSIVE")
    assertEquals(dev.kepik.mobile.data.DisplayThemeMode.Light, light.displayMode)
    assertEquals("expressive", light.colorStyle)
  }
}
