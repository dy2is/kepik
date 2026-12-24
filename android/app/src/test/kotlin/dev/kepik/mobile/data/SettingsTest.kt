package dev.kepik.mobile.data

import org.junit.Assert.assertEquals
import org.junit.Assert.assertTrue
import org.junit.Test

class SettingsTest {

  @Test
  fun appSettingsDefaultsMatchContract() {
    val settings = AppSettings()

    assertEquals(DEFAULT_SERVER_URL, settings.serverUrl)
    assertTrue(settings.serverUrl.startsWith("ws"))
    assertEquals(ThemeMode.Dynamic, settings.themeMode)
    assertEquals(0xFF00668AL, settings.seedColor)
    assertTrue(settings.notifications)
  }

  @Test
  fun themeModeParsesWireValues() {
    assertEquals(ThemeMode.Dynamic, ThemeMode.fromWire("dynamic"))
    assertEquals(ThemeMode.Seed, ThemeMode.fromWire("seed"))
    assertEquals(ThemeMode.Pc, ThemeMode.fromWire("pc"))
    assertEquals(ThemeMode.Pc, ThemeMode.fromWire("  PC  "))
    assertEquals(ThemeMode.Seed, ThemeMode.fromWire("  SEED  "))
    assertEquals(ThemeMode.Dynamic, ThemeMode.fromWire(null))
    assertEquals(ThemeMode.Dynamic, ThemeMode.fromWire("sepia"))
  }

  @Test
  fun themeModeWritesContractValues() {
    assertEquals("dynamic", ThemeMode.Dynamic.wire)
    assertEquals("seed", ThemeMode.Seed.wire)
    assertEquals("pc", ThemeMode.Pc.wire)
  }
}
