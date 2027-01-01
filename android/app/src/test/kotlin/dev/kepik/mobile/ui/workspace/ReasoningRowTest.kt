package dev.kepik.mobile.ui.workspace

import androidx.compose.foundation.layout.Column
import androidx.compose.runtime.CompositionLocalProvider
import androidx.compose.runtime.getValue
import androidx.compose.runtime.mutableStateOf
import androidx.compose.runtime.setValue
import androidx.compose.ui.geometry.Offset
import androidx.compose.ui.semantics.SemanticsActions
import androidx.compose.ui.semantics.SemanticsProperties
import androidx.compose.ui.semantics.getOrNull
import androidx.compose.ui.test.SemanticsMatcher
import androidx.compose.ui.test.SemanticsNodeInteraction
import androidx.compose.ui.test.assertHeightIsAtLeast
import androidx.compose.ui.test.assertIsDisplayed
import androidx.compose.ui.test.hasClickAction
import androidx.compose.ui.test.hasText
import androidx.compose.ui.test.junit4.v2.createComposeRule
import androidx.compose.ui.test.onNodeWithText
import androidx.compose.ui.test.onRoot
import androidx.compose.ui.test.performClick
import androidx.compose.ui.test.performSemanticsAction
import androidx.compose.ui.test.performTouchInput
import androidx.compose.ui.unit.dp
import dev.kepik.mobile.data.ConnectionState
import dev.kepik.mobile.data.ReasoningFolds
import dev.kepik.mobile.data.ReasoningView
import dev.kepik.mobile.ui.session.SessionTranscript
import dev.kepik.mobile.ui.session.SessionUiState
import dev.kepik.mobile.ui.session.TranscriptItem
import dev.kepik.mobile.ui.theme.KepikAccent
import dev.kepik.mobile.ui.theme.KepikTheme
import org.junit.Assert.assertEquals
import org.junit.Assert.assertNull
import org.junit.Assert.assertTrue
import org.junit.Rule
import org.junit.Test
import org.junit.runner.RunWith
import org.robolectric.RobolectricTestRunner
import org.robolectric.annotation.Config

@RunWith(RobolectricTestRunner::class)
@Config(sdk = [35], qualifiers = "fr-rFR-w360dp-h700dp-xhdpi")
class ReasoningRowTest {
  @get:Rule val compose = createComposeRule()

  private val folds = ReasoningFolds()
  private var view by mutableStateOf(ReasoningView.Auto)
  private var hold by mutableStateOf(false)
  private var item by mutableStateOf(thinking("Je compare deux pistes."))

  private fun thinking(text: String, live: Boolean = true, elapsed: Long? = null, summary: Boolean = false) =
    TranscriptItem.Thinking("thinking:s:r1", text, summary, elapsed, live, responseId = "r1")

  private fun showRow(reducedMotion: Boolean = true) {
    compose.setContent {
      KepikTheme(accent = KepikAccent.Iris, reduceMotion = reducedMotion) {
        CompositionLocalProvider(LocalReasoningDisplay provides ReasoningDisplay(view, folds)) {
          Column { ThinkingDisclosureRow(item, reducedMotion, holdOpen = hold) }
        }
      }
    }
  }

  private fun header(): SemanticsNodeInteraction =
    compose.onNode(hasClickAction() and SemanticsMatcher.keyIsDefined(SemanticsProperties.StateDescription))

  private fun set(change: () -> Unit) {
    compose.runOnIdle(change)
    compose.waitForIdle()
  }

  @Test
  fun automaticOpensWhileThinkingAndFoldsWhenItEnds() {
    showRow()
    compose.onNodeWithText("Je compare deux pistes.").assertIsDisplayed()
    set { item = item.copy(live = false, elapsedMs = 12_400) }
    compose.onNodeWithText("Je compare deux pistes.").assertDoesNotExist()
    compose.onNodeWithText("A réfléchi 12 s").assertIsDisplayed()
  }

  @Test
  fun theOtherTwoPreferencesIgnoreWhetherTheModelThinks() {
    view = ReasoningView.Folded
    showRow()
    compose.onNodeWithText("Je compare deux pistes.").assertDoesNotExist()
    set {
      view = ReasoningView.Open
      item = item.copy(live = false)
    }
    compose.onNodeWithText("Je compare deux pistes.").assertIsDisplayed()
  }

  @Test
  fun thePersonsChoiceWinsOverThePreferenceAndTheEndOfTheReasoning() {
    showRow()
    header().performClick()
    compose.onNodeWithText("Je compare deux pistes.").assertDoesNotExist()
    set { view = ReasoningView.Open }
    compose.onNodeWithText("Je compare deux pistes.").assertDoesNotExist()
    header().performClick()
    set {
      view = ReasoningView.Folded
      item = item.copy(live = false)
    }
    compose.onNodeWithText("Je compare deux pistes.").assertIsDisplayed()
    assertEquals(true, folds.choice("thinking:s:r1"))
  }

  @Test
  fun aReaderElsewhereKeepsTheRowOpenUntilTheyComeBack() {
    showRow()
    set {
      hold = true
      item = item.copy(live = false)
    }
    compose.onNodeWithText("Je compare deux pistes.").assertIsDisplayed()
    set { hold = false }
    compose.onNodeWithText("Je compare deux pistes.").assertDoesNotExist()
    set { hold = true }
    compose.onNodeWithText("Je compare deux pistes.").assertDoesNotExist()
  }

  @Test
  fun theHeaderIsATallButtonThatSaysItsState() {
    showRow()
    header().assertHeightIsAtLeast(48.dp)
    fun state() = header().fetchSemanticsNode().config[SemanticsProperties.StateDescription]
    assertEquals("Déplié", state())
    header().performSemanticsAction(SemanticsActions.Collapse)
    compose.waitForIdle()
    assertEquals("Replié", state())
    assertNull(header().fetchSemanticsNode().config.getOrNull(SemanticsActions.Collapse))
    header().performSemanticsAction(SemanticsActions.Expand)
    compose.onNodeWithText("Je compare deux pistes.").assertIsDisplayed()
  }

  @Test
  fun theNameReadAloudDoesNotChangeWithTheClock() {
    showRow()
    fun name() = header().fetchSemanticsNode().config[SemanticsProperties.Text].map { it.text }
    set { item = item.copy(elapsedMs = 4_000) }
    assertEquals(listOf("Réflexion"), name())
    set { item = item.copy(elapsedMs = 5_000) }
    assertEquals(listOf("Réflexion"), name())
  }

  @Test
  fun aSummaryIsNamedAsOne() {
    item = thinking("Résumé.", live = false, elapsed = 72_000, summary = true)
    showRow()
    compose.onNodeWithText("Résumé de la réflexion · 1 min 12 s").assertIsDisplayed()
    set { item = item.copy(elapsedMs = 900) }
    compose.onNodeWithText("Résumé de la réflexion").assertIsDisplayed()
  }

  @Test
  fun timesUnderOneSecondOrUnknownAreNotShown() {
    assertNull(formatReasoningTime(null))
    assertNull(formatReasoningTime(999))
    assertEquals("1 s", formatReasoningTime(1_000))
    assertEquals("59 s", formatReasoningTime(59_999))
    assertEquals("1 min", formatReasoningTime(60_000))
    assertEquals("2 min 5 s", formatReasoningTime(125_000))
  }

  @Test
  fun reducedMotionFoldsInOneStepAndNeverAnimates() {
    showRow(reducedMotion = true)
    compose.mainClock.autoAdvance = false
    header().performClick()
    repeat(3) { compose.mainClock.advanceTimeByFrame() }
    compose.onNodeWithText("Je compare deux pistes.").assertDoesNotExist()
  }

  @Test
  fun markdownIsRenderedAndNewTextIsThereAtOnce() {
    item = thinking("Un **mot**")
    showRow()
    compose.onNode(hasText("Un mot", substring = true)).assertIsDisplayed()
    compose.mainClock.autoAdvance = false
    compose.runOnUiThread {
      // Publish the delta even while the test clock (and Robolectric's main queue) is paused.
      androidx.compose.runtime.snapshots.Snapshot.withMutableSnapshot {
        item = item.copy(text = "Un **mot** de plus")
      }
    }
    repeat(3) { compose.mainClock.advanceTimeByFrame() }
    compose.onNode(hasText("Un mot de plus", substring = true)).assertIsDisplayed()
  }

  // -------------------------------------------------------------------------
  // Following the end of the conversation
  // -------------------------------------------------------------------------

  private fun lines(range: IntRange) = range.joinToString("\n\n") { "Ligne $it" }

  private var chat by mutableStateOf(SessionUiState(sessionId = "s", connection = ConnectionState.Connected, loading = false))

  private fun showChat(first: TranscriptItem.Thinking) {
    item = first
    chat = chat.copy(transcript = SessionTranscript(running = true, items = listOf(TranscriptItem.User("u", "Bonjour"), first)))
    compose.setContent {
      KepikTheme(accent = KepikAccent.Iris, reduceMotion = true) {
        CompositionLocalProvider(LocalReasoningDisplay provides ReasoningDisplay(view, folds)) {
          ActiveSessionWorkspaceContent(
            state = chat,
            knownProjects = emptyList(),
            hasBackgroundActivity = false,
            topCallbacks = WorkspaceTopCallbacks({}, {}, {}, {}),
            actions = WorkspaceSessionActions(),
          )
        }
      }
    }
  }

  private fun update(next: TranscriptItem.Thinking, vararg more: TranscriptItem) = set {
    item = next
    chat = chat.copy(transcript = chat.transcript.copy(items = listOf(TranscriptItem.User("u", "Bonjour"), next) + more))
  }

  @Test
  fun openLiveReasoningIsFollowedToItsLastLine() {
    showChat(thinking(lines(1..3)))
    for (end in listOf(20, 40, 60)) {
      update(thinking(lines(1..end)))
      compose.onNodeWithText("Ligne $end").assertIsDisplayed()
      compose.onNodeWithText("Derniers messages").assertDoesNotExist()
    }
  }

  @Test
  fun aReaderWhoScrolledUpIsNotMoved() {
    showChat(thinking(lines(1..40)))
    update(thinking(lines(1..60)))
    compose.onRoot().performTouchInput {
      down(center)
      repeat(10) { moveBy(Offset(0f, 60f)) }
      advanceEventTime(300)
      moveBy(Offset.Zero)
      up()
    }
    compose.waitForIdle()
    compose.onNodeWithText("Derniers messages").assertIsDisplayed()
    val seen = compose.onNodeWithText("Ligne 48").assertIsDisplayed().fetchSemanticsNode().positionInRoot
    update(thinking(lines(1..80)))
    assertEquals(seen, compose.onNodeWithText("Ligne 48").fetchSemanticsNode().positionInRoot)
    // The answer starts: folding now would throw the reader to another place.
    update(thinking(lines(1..80), live = false), TranscriptItem.Assistant("a", "Réponse", streaming = true))
    assertEquals(seen, compose.onNodeWithText("Ligne 48").fetchSemanticsNode().positionInRoot)
    compose.onNodeWithText("Derniers messages").performClick()
    compose.waitForIdle()
    compose.onNodeWithText("Réponse", substring = true).assertIsDisplayed()
    compose.onNodeWithText("Ligne 48").assertDoesNotExist()
  }

  @Test
  fun foldedReasoningDoesNotScrollTheList() {
    val live = thinking("12345")
    assertEquals(5, streamedLength(live, null, ReasoningView.Auto))
    assertEquals(0, streamedLength(live, null, ReasoningView.Folded))
    assertEquals(0, streamedLength(live, false, ReasoningView.Open))
    assertEquals(5, streamedLength(live, true, ReasoningView.Folded))
    assertEquals(0, streamedLength(live.copy(live = false), true, ReasoningView.Open))
    assertEquals(3, streamedLength(TranscriptItem.Assistant("a", "abc", streaming = true), null, ReasoningView.Folded))
    assertTrue(streamedLength(null, null, ReasoningView.Open) == 0)
  }
}
