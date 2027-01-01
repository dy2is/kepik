package dev.kepik.mobile.ui.workspace

import androidx.compose.runtime.getValue
import androidx.compose.runtime.mutableStateOf
import androidx.compose.runtime.setValue
import androidx.compose.ui.test.assertCountEquals
import androidx.compose.ui.test.assertHeightIsEqualTo
import androidx.compose.ui.test.assertIsDisplayed
import androidx.compose.ui.test.assertIsEnabled
import androidx.compose.ui.test.assertIsNotEnabled
import androidx.compose.ui.test.assertWidthIsEqualTo
import androidx.compose.ui.test.junit4.v2.createComposeRule
import androidx.compose.ui.test.onAllNodesWithText
import androidx.compose.ui.test.onNodeWithContentDescription
import androidx.compose.ui.test.onNodeWithText
import androidx.compose.ui.test.performClick
import androidx.compose.ui.unit.dp
import dev.kepik.mobile.R
import dev.kepik.mobile.data.AttachmentItem
import dev.kepik.mobile.data.ConnectionState
import dev.kepik.mobile.data.FakeKepikApi
import dev.kepik.mobile.data.SubagentItem
import dev.kepik.mobile.ui.session.SessionTranscript
import dev.kepik.mobile.ui.session.SessionUiState
import dev.kepik.mobile.ui.theme.KepikAccent
import dev.kepik.mobile.ui.theme.KepikTheme
import org.junit.Assert.assertEquals
import org.junit.Rule
import org.junit.Test
import org.junit.runner.RunWith
import org.robolectric.RobolectricTestRunner
import org.robolectric.RuntimeEnvironment
import org.robolectric.annotation.Config

@RunWith(RobolectricTestRunner::class)
@Config(sdk = [35], qualifiers = "fr-rFR-w320dp-h760dp-xhdpi")
class SessionControlsTest {
  @get:Rule val compose = createComposeRule()

  private var state by mutableStateOf(
    SessionUiState(
      sessionId = "parent",
      connection = ConnectionState.Connected,
      loading = false,
      transcript = SessionTranscript(
        running = true,
        cwd = "/projects/a-long-project-name-for-compact-screens",
        model = "a-long-model-name-for-compact-screens",
      ),
    )
  )

  private fun label(id: Int) = RuntimeEnvironment.getApplication().getString(id)

  private fun show(actions: WorkspaceSessionActions = WorkspaceSessionActions()) {
    val client = FakeKepikApi(latencyMillis = 0)
    compose.setContent {
      KepikTheme(accent = KepikAccent.Iris) {
        ActiveSessionWorkspaceContent(
          state = state,
          knownProjects = emptyList(),
          hasBackgroundActivity = false,
          topCallbacks = WorkspaceTopCallbacks({}, {}, {}, {}),
          actions = actions,
          client = client,
        )
      }
    }
  }

  @Test
  fun pendingSendHidesOnlyTheRemovalActionUntilRejection() {
    val file = AttachmentItem(id = "doc", name = "draft.txt")
    val remove = label(R.string.attachment_remove)
    var removed: String? = null
    state = state.copy(sending = true, pendingAttachments = listOf(file))
    show(WorkspaceSessionActions(onRemoveAttachment = { removed = it }))
    compose.onNodeWithText(file.name).assertIsDisplayed()
    compose.onNodeWithContentDescription(remove).assertDoesNotExist()
    compose.runOnIdle { state = state.copy(sending = false, composerError = "rejected") }
    compose.onNodeWithContentDescription(remove).assertIsDisplayed().performClick()
    compose.runOnIdle { assertEquals(file.id, removed) }
  }

  @Test
  fun stopAndSendStayIndependentWithTextOrAnAttachmentAtCompactWidth() {
    val stop = label(R.string.session_stop)
    val send = label(R.string.session_send)
    var stops = 0
    var sends = 0
    show(WorkspaceSessionActions(onStop = { stops++ }, onSend = { sends++ }))
    compose.onNodeWithContentDescription(stop).assertIsDisplayed()
    compose.onNodeWithContentDescription(send).assertDoesNotExist()

    compose.runOnIdle { state = state.copy(draft = "Keep this") }
    for (action in listOf(stop, send)) {
      compose.onNodeWithContentDescription(action)
        .assertIsDisplayed().assertIsEnabled().assertWidthIsEqualTo(48.dp).assertHeightIsEqualTo(48.dp)
    }
    compose.onNodeWithContentDescription(stop).performClick()
    compose.runOnIdle {
      assertEquals(1, stops)
      assertEquals(0, sends)
      assertEquals("Keep this", state.draft)
      state = state.copy(interrupting = true)
    }
    compose.onNodeWithContentDescription(stop).assertIsNotEnabled()
    val file = AttachmentItem(id = "doc", name = "draft.txt")
    compose.runOnIdle {
      state = state.copy(interrupting = false, draft = "", pendingAttachments = listOf(file))
    }
    compose.onNodeWithContentDescription(stop).assertIsDisplayed().assertIsEnabled()
    compose.onNodeWithContentDescription(send).performClick()
    compose.runOnIdle {
      assertEquals(1, stops)
      assertEquals(1, sends)
      assertEquals(listOf(file), state.pendingAttachments)
      state = state.copy(transcript = state.transcript.copy(running = false, canResumeTurn = true))
    }
    compose.onNodeWithContentDescription(stop).assertDoesNotExist()
    compose.onNodeWithContentDescription(send).assertIsEnabled()
    compose.runOnIdle { state = state.copy(pendingAttachments = emptyList()) }
    compose.onNodeWithContentDescription(label(R.string.session_resume_turn)).assertIsEnabled()
  }

  @Test
  fun openChildSheetReflectsTheParentsFinalStatus() {
    val child = SubagentItem(handle = "worker-1", childSessionId = "child")
    state = state.copy(transcript = state.transcript.copy(subagents = listOf(child)))
    show()
    compose.onNodeWithText(child.handle).performClick()
    // The test client's thread closes before the parent receives its finish event.
    compose.onNodeWithText(label(R.string.subagent_status_unknown)).assertIsDisplayed()
    compose.runOnIdle {
      val finished = child.copy(status = "aborted")
      state = state.copy(transcript = state.transcript.copy(subagents = listOf(finished)))
    }
    compose.onAllNodesWithText(label(R.string.tool_status_stopped)).assertCountEquals(2)
    compose.onNodeWithText(label(R.string.subagent_status_unknown)).assertDoesNotExist()
  }
}
