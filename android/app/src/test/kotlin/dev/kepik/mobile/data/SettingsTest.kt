package dev.kepik.mobile.data

import org.junit.Assert.assertEquals
import org.junit.Assert.assertFalse
import org.junit.Assert.assertTrue
import org.junit.Test

class SettingsTest {

  @Test
  fun appSettingsDefaultsMatchContract() {
    val settings = AppSettings()

    assertEquals(DEFAULT_SERVER_URL, settings.serverUrl)
    assertTrue(settings.serverUrl.startsWith("ws"))
    assertEquals(ThemeMode.Dynamic, settings.themeMode)
    assertEquals(0xFF008993L, settings.seedColor)
    assertTrue(settings.notifications)
    assertTrue(settings.pinnedSessions.isEmpty())
    assertTrue(settings.recentUrls.isEmpty())
  }

  @Test
  fun togglePinnedInSetAddsAndRemovesIds() {
    val added = togglePinnedInSet(emptySet(), "s_1")
    assertTrue("s_1" in added)
    val removed = togglePinnedInSet(added, "s_1")
    assertFalse("s_1" in removed)
  }

  @Test
  fun recordRecentUrlDeduplicatesAndBoundsToFive() {
    var urls = emptyList<String>()
    for (i in 1..7) {
      urls = recordRecentUrlInList(urls, "wss://host-$i.ts.net/")
    }
    assertEquals(5, urls.size)
    assertEquals("wss://host-7.ts.net/", urls.first())
    assertEquals("wss://host-3.ts.net/", urls.last())

    val promoted = recordRecentUrlInList(urls, "wss://host-4.ts.net/")
    assertEquals(5, promoted.size)
    assertEquals("wss://host-4.ts.net/", promoted.first())
    assertEquals(promoted, decodeRecentUrls(encodeRecentUrls(promoted)))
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
  fun reasoningViewIsAutomaticUnlessTheSavedValueIsKnown() {
    assertEquals(ReasoningView.Auto, AppSettings().reasoningView)
    for (view in ReasoningView.entries) assertEquals(view, ReasoningView.fromWire(view.wire))
    assertEquals(ReasoningView.Auto, ReasoningView.fromWire(null))
    assertEquals(ReasoningView.Auto, ReasoningView.fromWire("sometimes"))
  }

  @Test
  fun themeModeWritesContractValues() {
    assertEquals("dynamic", ThemeMode.Dynamic.wire)
    assertEquals("seed", ThemeMode.Seed.wire)
    assertEquals("pc", ThemeMode.Pc.wire)
  }
}
