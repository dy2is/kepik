package dev.kepik.mobile.ui.session

import android.graphics.Bitmap
import android.view.accessibility.AccessibilityNodeInfo
import androidx.activity.compose.setContent
import androidx.test.ext.junit.rules.ActivityScenarioRule
import androidx.test.ext.junit.runners.AndroidJUnit4
import androidx.test.platform.app.InstrumentationRegistry
import dev.kepik.mobile.MainActivity
import dev.kepik.mobile.data.ConnectionState
import dev.kepik.mobile.data.GateKind
import dev.kepik.mobile.data.PendingGate
import dev.kepik.mobile.ui.theme.KepikTheme
import dev.kepik.mobile.ui.workspace.ActiveSessionWorkspaceContent
import dev.kepik.mobile.ui.workspace.WorkspaceSessionActions
import dev.kepik.mobile.ui.workspace.WorkspaceTopCallbacks
import java.io.File
import org.junit.Rule
import org.junit.Test
import org.junit.runner.RunWith

/**
 * Renders the gate cards on a real device and writes PNG evidence. The live
 * daemon had no pending gate at capture time, so the fixture supplies the two
 * gate shapes the transcript must support.
 *
 * This deliberately uses ActivityScenario + UiAutomation rather than the
 * Compose test rule: the module's instrumentation runtime resolves mismatched
 * coroutines-test artifacts, while the product runtime is healthy.
 */
@RunWith(AndroidJUnit4::class)
class SessionGateScreenshotTest {

  @get:Rule val activityRule = ActivityScenarioRule(MainActivity::class.java)

  @Test
  fun captureGateCards() {
    render(approvalState())
    capture("gate-approval.png")

    render(askState())
    capture("gate-ask.png")
  }

  @Test
  fun captureTranscriptInternals() {
    render(transcriptState())
    capture("transcript-internals.png")
    dumpAccessibleText("transcript-ui.txt")
  }

  private fun dumpAccessibleText(name: String) {
    val instrumentation = InstrumentationRegistry.getInstrumentation()
    instrumentation.waitForIdleSync()
    val root = instrumentation.uiAutomation.rootInActiveWindow ?: return
    val text = StringBuilder()
    fun walk(node: AccessibilityNodeInfo?) {
      if (node == null) return
      node.text?.toString()?.takeIf { it.isNotBlank() }?.let { text.appendLine(it) }
      node.contentDescription?.toString()?.takeIf { it.isNotBlank() }?.let {
        text.appendLine(it)
      }
      for (index in 0 until node.childCount) {
        walk(node.getChild(index))
      }
    }
    walk(root)
    val directory = instrumentation.targetContext.getExternalFilesDir(null)
    File(directory, name).writeText(text.toString())
  }

  private fun render(state: SessionUiState) {
    activityRule.scenario.onActivity { activity ->
      activity.setContent {
        KepikTheme(darkTheme = true) {
          ActiveSessionWorkspaceContent(
            state = state,
            knownProjects = listOf("C:\\Users\\Dysis\\Documents\\Projects\\kepik"),
            hasBackgroundActivity = false,
            topCallbacks = noopTopCallbacks(),
            actions = noopActions(),
          )
        }
      }
    }
    Thread.sleep(900)
  }

  private fun capture(name: String) {
    val instrumentation = InstrumentationRegistry.getInstrumentation()
    instrumentation.waitForIdleSync()
    val bitmap = instrumentation.uiAutomation.takeScreenshot()
    val directory = instrumentation.targetContext.getExternalFilesDir(null)
    val file = File(directory, name)
    file.outputStream().use { stream ->
      bitmap.compress(Bitmap.CompressFormat.PNG, 100, stream)
    }
  }

  private fun approvalState(): SessionUiState =
    previewState(
      PendingGate(
        gateId = "g_approve_preview",
        sessionId = "s_preview",
        kind = GateKind.Approval,
        description = "Edit `crates/kepik-daemon/src/wire.rs` and run the daemon tests.",
        preview =
          """
          --- a/crates/kepik-daemon/src/wire.rs
          +++ b/crates/kepik-daemon/src/wire.rs
          @@ -812,7 +812,9 @@
           pub(crate) fn journal_replay(
               session_id: &str,
          +    since: Option<u64>,
               events: impl IntoIterator<Item = JournalEvent>,
          ```
          """
            .trimIndent(),
        options = emptyList(),
        multiple = false,
      )
    )

  private fun askState(): SessionUiState =
    previewState(
      PendingGate(
        gateId = "g_ask_preview",
        sessionId = "s_preview",
        kind = GateKind.Ask,
        description = "Which transport should the reconnect use?",
        preview = null,
        options =
          listOf(
            "Exponential backoff (1s to 30s)",
            "Fixed 5s retry",
            "Manual reconnect only",
          ),
        multiple = false,
      )
    )

  private fun previewState(gate: PendingGate): SessionUiState =
    SessionUiState(
      sessionId = "s_preview",
      transcript =
        SessionTranscript(
          items =
            listOf(
              TranscriptItem.User("u1", "Please update the reconnect path."),
              TranscriptItem.Assistant(
                "a1",
                "I'll edit `wire.rs` and then run the daemon tests. The bearer " +
                  "`<system_token>` stays valid.\n\n" +
                  "| run | result |\n|---|---|\n| clean | 18.1 s |\n| extension | never completes |",
                streaming = false,
              ),
              TranscriptItem.Tool(
                id = "tool:c1",
                callId = "c1",
                name = "edit",
                target = "crates/kepik-daemon/src/wire.rs",
                status = "ok",
                output = "Applied 1 edit",
              ),
              TranscriptItem.Gate(gate),
            ),
          model = "claude-sonnet-4.5",
          cwd = "C:\\Users\\Dysis\\Documents\\Projects\\kepik",
          title = "Wire protocol review",
        ),
      connection = ConnectionState.Connected,
      loading = false,
    )

  private fun transcriptState(): SessionUiState =
    SessionUiState(
      sessionId = "s_preview",
      transcript =
        SessionTranscript(
          items =
            listOf(
              TranscriptItem.User("u1", "Why did the extension break the login?"),
              TranscriptItem.Assistant(
                "a1",
                "The clean run still mints a token in **18.1 s**. The extension " +
                  "navigates the managed tab away from the widget.\n\n" +
                  "| run | extension loaded | result |\n|---|---|---|\n" +
                  "| clean instance | no | token at 18.1 s |\n" +
                  "| relay profile | yes | interrupted |\n\n" +
                  "The request uses `Bearer <system_token>`; that token is still valid.",
                streaming = false,
              ),
              TranscriptItem.Tool(
                id = "tool:c1",
                callId = "c1",
                name = "exec",
                target = "bash pi_relay_diag.sh",
                status = "ok",
                output = "exit 0\nrelay healthy",
              ),
              TranscriptItem.Tool(
                id = "tool:c2",
                callId = "c2",
                name = "list_dir",
                target = "scratch",
                status = "refused",
                output = null,
              ),
              TranscriptItem.Notice(
                id = "n1",
                text =
                  "provider stream failed: Responses stream reported an error " +
                    "(subscription_sharing_usage_limit_exceeded) " +
                    "{\"error\":{\"message\":\"This prompt is longer than the free tier allows\", " +
                    "\"type\":\"invalid_request_error\",\"param\":\"\",\"code\":\"free_rate_limited\"}}",
                error = true,
              ),
            ),
          model = "claude-sonnet-4.5",
          cwd = "C:\\Users\\Dysis\\Documents\\Projects\\kepik",
          title = "Wire protocol review",
        ),
      connection = ConnectionState.Connected,
      loading = false,
    )

  private fun noopTopCallbacks(): WorkspaceTopCallbacks =
    WorkspaceTopCallbacks(
      onOpenDrawer = {},
      onNewConversation = {},
      onOpenSettings = {},
      onReconnect = {},
    )

  private fun noopActions(): WorkspaceSessionActions = WorkspaceSessionActions()
}
