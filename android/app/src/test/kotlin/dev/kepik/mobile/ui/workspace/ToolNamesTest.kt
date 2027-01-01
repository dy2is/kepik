package dev.kepik.mobile.ui.workspace

import androidx.compose.foundation.layout.Column
import androidx.compose.ui.test.junit4.v2.createComposeRule
import androidx.compose.ui.test.onAllNodesWithText
import androidx.compose.ui.test.onNodeWithText
import androidx.compose.ui.test.performClick
import dev.kepik.mobile.data.SubagentItem
import dev.kepik.mobile.ui.session.TranscriptItem
import dev.kepik.mobile.ui.theme.KepikAccent
import dev.kepik.mobile.ui.theme.KepikTheme
import org.junit.Assert.assertEquals
import org.junit.Rule
import org.junit.Test
import org.junit.runner.RunWith
import org.robolectric.RobolectricTestRunner
import org.robolectric.annotation.Config

/** A built-in tool is shown with words. A tool of a server keeps its own name. */
@RunWith(RobolectricTestRunner::class)
@Config(sdk = [35], qualifiers = "fr-rFR-w360dp-h1600dp-xhdpi")
class ToolNamesTest {
  @get:Rule val compose = createComposeRule()

  private val builtIn =
    listOf(
      "read", "glob", "grep", "list_dir", "edit", "write", "exec", "proc", "fetch", "computer", "spawn",
      "wait_agent", "send_message", "ask", "update_plan", "load_skill", "mcp_search", "mcp_call", "mcp_install",
    )

  private fun words(): Map<String, String> {
    val shown = mutableMapOf<String, String>()
    compose.setContent { (builtIn + "issue_create").forEach { shown[it] = localizedToolVerb(it) } }
    compose.waitForIdle()
    assertEquals("issue_create", shown.remove("issue_create"))
    assertEquals(emptyList<String>(), shown.filter { (name, word) -> name == word }.keys.toList())
    return shown
  }

  @Test
  fun everyBuiltInToolHasFrenchWords() {
    val shown = words()
    assertEquals(
      listOf("Sous-agent", "Attendre les rapports", "Outil externe", "Rechercher des outils externes", "Message entre agents"),
      listOf("spawn", "wait_agent", "mcp_call", "mcp_search", "send_message").map { shown[it] },
    )
  }

  @Test
  @Config(qualifiers = "en-rUS-w360dp-h1600dp-xhdpi")
  fun everyBuiltInToolHasEnglishWords() {
    val shown = words()
    assertEquals(
      listOf("Sub-agent", "Wait for reports", "External tool", "Search external tools", "Message between agents"),
      listOf("spawn", "wait_agent", "mcp_call", "mcp_search", "send_message").map { shown[it] },
    )
  }

  @Test
  fun anOpenRowAndAnAgentNeverShowARawName() {
    compose.setContent {
      KepikTheme(accent = KepikAccent.Iris, reduceMotion = true) {
        Column {
          ToolActivityRow(TranscriptItem.Tool("t", "c", "mcp_call", "github/list", "succeeded", "[]"), reducedMotion = true)
          SubagentSegmentedStack(
            "s",
            listOf(
              SubagentItem("sub_1", name = "Joy", status = "running", summary = "Lire", lastTool = "mcp_call"),
              SubagentItem("sub_2", name = "Clara", status = "completed", summary = "Relire", lastTool = "read"),
            ),
          )
        }
      }
    }
    compose.onNodeWithText("Outil externe").performClick()
    assertEquals(0, compose.onAllNodesWithText("mcp_call", substring = true).fetchSemanticsNodes().size)
    compose.onNodeWithText("outil externe").assertExists()
    compose.onNodeWithText("Dernier outil : Outil externe").assertExists()
    // The last tool only matters while the agent works.
    compose.onNodeWithText("Relire").assertExists()
  }
}
