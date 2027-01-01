package dev.kepik.mobile.ui.workspace

import androidx.compose.ui.test.assertCountEquals
import androidx.compose.ui.test.assertIsDisplayed
import androidx.compose.ui.test.hasScrollToIndexAction
import androidx.compose.ui.test.junit4.v2.createComposeRule
import androidx.compose.ui.test.onAllNodesWithText
import androidx.compose.ui.test.onNodeWithText
import androidx.compose.ui.test.onRoot
import androidx.compose.ui.test.performClick
import androidx.compose.ui.test.performScrollToIndex
import dev.kepik.mobile.data.ConnectionState
import dev.kepik.mobile.data.FakeKepikApi
import dev.kepik.mobile.data.SubagentItem
import dev.kepik.mobile.ui.session.ProviderRetry
import dev.kepik.mobile.ui.session.SessionTranscript
import dev.kepik.mobile.ui.session.SessionUiState
import dev.kepik.mobile.ui.session.TranscriptItem
import dev.kepik.mobile.ui.theme.KepikAccent
import dev.kepik.mobile.ui.theme.KepikTheme
import org.junit.Assert.assertEquals
import org.junit.Assert.assertTrue
import org.junit.Rule
import org.junit.Test
import org.junit.runner.RunWith
import org.robolectric.RobolectricTestRunner
import org.robolectric.annotation.Config

/** What stands below the last message. */
@RunWith(RobolectricTestRunner::class)
@Config(sdk = [35], qualifiers = "fr-rFR-w412dp-h915dp-xhdpi")
class TranscriptTailTest {
  @get:Rule val compose = createComposeRule()

  private fun show(transcript: SessionTranscript, onSelect: (SubagentItem) -> Unit = {}) {
    compose.setContent {
      KepikTheme(accent = KepikAccent.Iris, reduceMotion = true) {
        if (transcript.items.isEmpty() && transcript.subagents.isNotEmpty()) {
          SubagentSegmentedStack("s", transcript.subagents, onSelectSubagent = onSelect, reducedMotion = true)
        } else {
          ActiveSessionWorkspaceContent(
            state =
              SessionUiState(sessionId = "s", connection = ConnectionState.Connected, loading = false, transcript = transcript),
            knownProjects = emptyList(),
            hasBackgroundActivity = false,
            topCallbacks = WorkspaceTopCallbacks({}, {}, {}, {}),
            actions = WorkspaceSessionActions(),
          )
        }
      }
    }
  }

  private fun agent(n: Int, status: String) = SubagentItem("sub_$n", name = "Agent $n", status = status, summary = "Lire")

  @Test
  fun finishedAgentsShareOneRowThatOpensTheirList() {
    val agents = (1..6).map { agent(it, if (it == 4) "failed" else "completed") } + agent(7, "running")
    var selected: SubagentItem? = null
    show(SessionTranscript(subagents = agents)) { selected = it }
    compose.onNodeWithText("Agent 7").assertIsDisplayed()
    compose.onAllNodesWithText("Agent 1").assertCountEquals(0)
    // A failure stays visible while the list is closed.
    compose.onNodeWithText("1 · Échec").assertIsDisplayed()
    compose.onNodeWithText("6 sous-agents terminés").assertIsDisplayed().performClick()
    compose.onNodeWithText("Agent 1").assertIsDisplayed()
    compose.onNodeWithText("Agent 4").performClick()
    compose.runOnIdle { assertEquals(agents[3], selected) }
    compose.onNodeWithText("6 sous-agents terminés").performClick()
    compose.onAllNodesWithText("Agent 1").assertCountEquals(0)
  }

  @Test
  fun aRetryBeforeTheFirstVisibleMessageReplacesTheWelcome() {
    show(SessionTranscript(running = true, providerRetry = ProviderRetry("transport", 1, 2)))
    compose.onNodeWithText("Connexion coupée, nouvel essai dans 2 s").assertIsDisplayed()
  }

  @Test
  fun theWaitForTheServiceAndAnErrorAreShownInWords() {
    show(
      SessionTranscript(
        running = true,
        items =
          listOf(
            TranscriptItem.User("u", "Bonjour"),
            TranscriptItem.Notice("n", "Le service ne répond plus.", error = true, detail = "provider HTTP 524"),
          ),
        providerRetry = ProviderRetry("server", 3, 4),
      )
    )
    compose.onNodeWithText("Service surchargé, nouvel essai dans 4 s (essai 3)").assertIsDisplayed()
    compose.onNodeWithText("Le service ne répond plus.").assertIsDisplayed()
    compose.onAllNodesWithText("provider HTTP 524").assertCountEquals(0)
    compose.onNodeWithText("Afficher les détails").performClick()
    compose.onNodeWithText("provider HTTP 524").assertIsDisplayed()
    compose.onNodeWithText("Masquer les détails").performClick()
    compose.onAllNodesWithText("provider HTTP 524").assertCountEquals(0)
  }

  @Test
  fun theJumpButtonLeavesTheWholeReadingAreaVisible() {
    show(SessionTranscript(items = List(25) { TranscriptItem.User("u$it", "Question $it") }))
    val list = compose.onNode(hasScrollToIndexAction()).performScrollToIndex(0)
    val button = compose.onNodeWithText("Derniers messages").assertIsDisplayed()
    assertTrue(list.fetchSemanticsNode().boundsInRoot.bottom <= button.fetchSemanticsNode().boundsInRoot.top)
    button.performClick()
    compose.onNodeWithText("Question 24").assertIsDisplayed()
  }

  @Test
  @Config(qualifiers = "fr-rFR-w840dp-h860dp-hdpi")
  fun wideScreensKeepTheTranscriptInACenteredReadingColumn() {
    show(SessionTranscript(items = listOf(TranscriptItem.Assistant("a", "Une réponse.", false))))
    val list = compose.onNode(hasScrollToIndexAction()).fetchSemanticsNode().boundsInRoot
    val root = compose.onRoot().fetchSemanticsNode().boundsInRoot
    assertTrue(list.width < root.width * 0.85f)
    assertEquals(root.center.x, list.center.x, 1f)
  }

  @Test
  fun theCustomServiceExplainsThatTheKeyIsOptional() {
    val client = FakeKepikApi(latencyMillis = 0)
    compose.setContent {
      KepikTheme { CustomProviderWizardView(client, connected = true, onSaved = {}, onBack = {}) }
    }
    compose.onNodeWithText("Clé API (facultative)").assertIsDisplayed()
  }
}
