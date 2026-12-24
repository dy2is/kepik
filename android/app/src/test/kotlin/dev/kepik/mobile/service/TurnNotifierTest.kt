package dev.kepik.mobile.service

import org.junit.Assert.assertEquals
import org.junit.Assert.assertFalse
import org.junit.Assert.assertTrue
import org.junit.Test

class TurnNotifierTest {
  @Test
  fun shouldNotifyOnlyForCompletedTurnsInTheBackground() {
    assertTrue(TurnNotifier.shouldNotify(true, appInForeground = false, event = "turn_end"))
    assertFalse(TurnNotifier.shouldNotify(false, appInForeground = false, event = "turn_end"))
    assertFalse(TurnNotifier.shouldNotify(true, appInForeground = true, event = "turn_end"))
    assertFalse(TurnNotifier.shouldNotify(true, appInForeground = false, event = "assistant"))
  }

  @Test
  fun titleFallsBackForAnEmptyOrIdShapedTitle() {
    assertEquals("Kepik finished a turn", TurnNotifier.title(null, "s_abc"))
    assertEquals("Kepik finished a turn", TurnNotifier.title("  ", "s_abc"))
    assertEquals("Kepik finished a turn", TurnNotifier.title("s_abc", "s_abc"))
    assertEquals("Relay diagnosis", TurnNotifier.title("Relay diagnosis", "s_abc"))
  }

  @Test
  fun titleAndBodyAreBounded() {
    val longTitle = "x".repeat(80)
    assertEquals(48, TurnNotifier.title(longTitle, "s_abc").length)

    val longBody = "y".repeat(200)
    assertEquals(140, TurnNotifier.body(longBody).length)
  }

  @Test
  fun bodyUsesTheFirstNonBlankLine() {
    assertEquals("first line", TurnNotifier.body("\n\nfirst line\nsecond line"))
    assertEquals("Open Kepik to see the result.", TurnNotifier.body(null))
    assertEquals("Open Kepik to see the result.", TurnNotifier.body("   \n  "))
  }
}
