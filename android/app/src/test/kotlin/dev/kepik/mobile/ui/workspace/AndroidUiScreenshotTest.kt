package dev.kepik.mobile.ui.workspace

import android.graphics.Bitmap
import androidx.compose.foundation.background
import androidx.compose.foundation.layout.Box
import androidx.compose.foundation.layout.Column
import androidx.compose.foundation.layout.Row
import androidx.compose.foundation.layout.fillMaxHeight
import androidx.compose.foundation.layout.fillMaxSize
import androidx.compose.foundation.layout.fillMaxWidth
import androidx.compose.foundation.layout.width
import androidx.compose.material3.MaterialTheme
import androidx.compose.material3.Surface
import androidx.compose.runtime.Composable
import androidx.compose.ui.Modifier
import androidx.compose.ui.graphics.Color
import androidx.compose.ui.graphics.asAndroidBitmap
import androidx.compose.ui.test.captureToImage
import androidx.compose.ui.test.junit4.v2.createComposeRule
import androidx.compose.ui.test.onRoot
import androidx.compose.ui.unit.dp
import dev.kepik.mobile.data.AppSettings
import dev.kepik.mobile.data.ConnectionState
import dev.kepik.mobile.data.ContextUsageState
import dev.kepik.mobile.data.GateKind
import dev.kepik.mobile.data.ModelOption
import dev.kepik.mobile.data.ModelsCatalog
import dev.kepik.mobile.data.PendingGate
import dev.kepik.mobile.data.PermissionsState
import dev.kepik.mobile.data.PlanState
import dev.kepik.mobile.data.PlanStep
import dev.kepik.mobile.data.PlanStepStatus
import dev.kepik.mobile.data.ReasoningState
import dev.kepik.mobile.data.SessionSummary
import dev.kepik.mobile.data.SubagentItem
import dev.kepik.mobile.data.ThemeMode
import dev.kepik.mobile.data.WorkingNote
import dev.kepik.mobile.ui.session.SessionTranscript
import dev.kepik.mobile.ui.session.SessionUiState
import dev.kepik.mobile.ui.session.TranscriptItem
import dev.kepik.mobile.ui.sessions.OnboardingScreenContent
import dev.kepik.mobile.ui.sessions.OnboardingUiState
import dev.kepik.mobile.ui.sessions.SessionsUiState
import dev.kepik.mobile.ui.sessions.SettingsSheetContent
import dev.kepik.mobile.ui.theme.KepikAccent
import dev.kepik.mobile.ui.theme.KepikTheme
import java.io.File
import java.util.Locale
import org.junit.Before
import org.junit.Rule
import org.junit.Test
import org.junit.runner.RunWith
import org.robolectric.RobolectricTestRunner
import org.robolectric.annotation.Config
import org.robolectric.annotation.GraphicsMode

@RunWith(RobolectricTestRunner::class)
@GraphicsMode(GraphicsMode.Mode.NATIVE)
@Config(sdk = [35], qualifiers = "fr-rFR-w412dp-h915dp-xhdpi")
class AndroidUiScreenshotTest {

  @get:Rule val composeRule = createComposeRule()

  private val outputDir: File
    get() {
      val override = System.getProperty("kepik.screenshotDir")?.takeIf { it.isNotBlank() }
      val dir = if (override != null) File(override) else File("build/outputs/screenshots")
      dir.mkdirs()
      return dir
    }

  private val sampleProjects =
    listOf(
      "C:\\Users\\Dysis\\Documents\\Projects\\vsllm-hub",
      "C:\\Users\\Dysis\\Documents\\Projects\\kepik",
      "C:\\Users\\Dysis\\Documents\\Projects\\rpi-web-stack",
    )

  private val sampleCatalog =
    ModelsCatalog(
      current = "deepseek/deepseek-v4.1-flash",
      models =
        listOf(
          ModelOption("deepseek/deepseek-v4.1-flash", "DeepSeek V4.1 Flash", "deepseek", 128_000L),
          ModelOption("claude-sonnet-4.5", "Claude Sonnet 4.5", "anthropic", 200_000L),
          ModelOption("gpt-6.2-sol", "GPT-6.2 Sol", "openai", 256_000L),
          ModelOption("gemini-2.5-pro", "Gemini 2.5 Pro", "google", 1_000_000L),
          ModelOption("grok-3-mini", "Grok 3 Mini", "xai", 131_072L),
          ModelOption("moonshot/kimi-k2", "Kimi K2", "moonshot", 128_000L),
          ModelOption("qwen-3-coder", "Qwen 3 Coder", "qwen", 128_000L),
        ),
    )

  private val sampleSessions =
    listOf(
      SessionSummary(
        sessionId = "s_01a2b3c4d5e6f701",
        cwd = sampleProjects[0],
        title = "Continue my MiniMax Code session",
        model = "deepseek/deepseek-v4.1-flash",
        running = true,
        lastEventN = 248L,
      ),
      SessionSummary(
        sessionId = "s_01a2b3c4d5e6f702",
        cwd = sampleProjects[1],
        title = "Refonte UI Android Material 3 Expressive",
        model = "claude-sonnet-4.5",
        running = false,
        lastEventN = 184L,
      ),
      SessionSummary(
        sessionId = "s_01a2b3c4d5e6f703",
        cwd = sampleProjects[0],
        title = "BitLLM sur Windows et Raspberry Pi",
        model = "gpt-6.2-sol",
        running = false,
        lastEventN = 96L,
      ),
      SessionSummary(
        sessionId = "s_01a2b3c4d5e6f704",
        cwd = sampleProjects[2],
        title = "Audit stack MCP recherche web",
        model = "gemini-2.5-pro",
        running = false,
        lastEventN = 52L,
      ),
      SessionSummary(
        sessionId = "s_01a2b3c4d5e6f705",
        cwd = sampleProjects[1],
        title = "Yo! :3",
        model = "deepseek/deepseek-v4.1-flash",
        running = false,
        lastEventN = 14L,
      ),
    )

  private val noopTop =
    WorkspaceTopCallbacks(
      onOpenDrawer = {},
      onNewConversation = {},
      onOpenSettings = {},
      onReconnect = {},
    )

  @Before
  fun setFrenchLocale() {
    Locale.setDefault(Locale.FRANCE)
  }

  private fun captureScreen(
    filename: String,
    accent: KepikAccent = KepikAccent.Rose,
    darkTheme: Boolean = true,
    content: @Composable () -> Unit,
  ) {
    composeRule.setContent {
      KepikTheme(accent = accent, darkTheme = darkTheme) {
        Surface(
          modifier = Modifier.fillMaxSize(),
          color = MaterialTheme.colorScheme.surface,
        ) {
          content()
        }
      }
    }
    composeRule.waitForIdle()
    val bitmap = composeRule.onRoot().captureToImage().asAndroidBitmap()
    File(outputDir, filename).outputStream().use { out ->
      bitmap.compress(Bitmap.CompressFormat.PNG, 100, out)
    }
  }

  @Test
  fun capture01_welcomeDarkIris() {
    captureScreen("01_welcome_dark_iris.png", accent = KepikAccent.Iris, darkTheme = true) {
      WelcomeWorkspace(
        selectedFolder = sampleProjects[0],
        knownProjects = sampleProjects,
        selectedModel = "deepseek/deepseek-v4.1-flash",
        modelsCatalog = sampleCatalog,
        permissionMode = "auto",
        connection = ConnectionState.Connected,
        hasBackgroundActivity = true,
        draft = "",
        sending = false,
        errorMessage = null,
        onDraftChange = {},
        onSend = {},
        onSelectFolder = {},
        onSelectModel = {},
        onSelectPermissionMode = {},
        onLoadModels = {},
        topCallbacks = noopTop,
      )
    }
  }

  @Test
  fun capture02_drawerDarkIris() {
    captureScreen("02_drawer_dark_iris.png", accent = KepikAccent.Iris, darkTheme = true) {
      Box(modifier = Modifier.fillMaxSize()) {
        WelcomeWorkspace(
          selectedFolder = sampleProjects[0],
          knownProjects = sampleProjects,
          selectedModel = "deepseek/deepseek-v4.1-flash",
          modelsCatalog = sampleCatalog,
          permissionMode = "auto",
          connection = ConnectionState.Connected,
          hasBackgroundActivity = true,
          draft = "",
          sending = false,
          errorMessage = null,
          onDraftChange = {},
          onSend = {},
          onSelectFolder = {},
          onSelectModel = {},
          onSelectPermissionMode = {},
          onLoadModels = {},
          topCallbacks = noopTop,
        )
        Box(
          modifier = Modifier.fillMaxSize().background(Color.Black.copy(alpha = 0.45f)),
        )
        Row(modifier = Modifier.fillMaxSize()) {
          Surface(
            modifier = Modifier.width(312.dp).fillMaxHeight(),
            shape = androidx.compose.foundation.shape.RoundedCornerShape(topEnd = 28.dp, bottomEnd = 28.dp),
            color = MaterialTheme.colorScheme.surfaceContainerLow,
          ) {
            KepikDrawerSheetContent(
              sessionsState =
                SessionsUiState(
                  loading = false,
                  sessions = sampleSessions,
                  pinnedSessionIds = setOf("s_01a2b3c4d5e6f702"),
                  latencyMs = 14L,
                ),
              activeSessionId = "s_01a2b3c4d5e6f701",
              connection = ConnectionState.Connected,
              onNewConversation = {},
              onSelectSession = {},
              onQueryChange = {},
              onClearQuery = {},
              onTogglePin = {},
              onCopySessionId = {},
              onOpenSettings = {},
              onRefresh = {},
            )
          }
        }
      }
    }
  }

  @Test
  fun capture03_chatDarkRose() {
    val state =
      SessionUiState(
        sessionId = "s_01a2b3c4d5e6f701",
        connection = ConnectionState.Connected,
        loading = false,
        draft = "Applique le correctif et relance les tests",
        modelsCatalog = sampleCatalog,
        planExpanded = false,
        transcript =
          SessionTranscript(
            model = "deepseek/deepseek-v4.1-flash",
            cwd = sampleProjects[0],
            title = "Continue my MiniMax Code session",
            running = false,
            permissions = PermissionsState(mode = "auto"),
            reasoning = ReasoningState(supported = true, levels = listOf("low", "medium", "high"), effort = "high"),
            context = ContextUsageState(model = "deepseek/deepseek-v4.1-flash", contextWindow = 128_000L, usedTokens = 18_420L, percent = 14.4f),
            plan =
              PlanState(
                steps =
                  listOf(
                    PlanStep("1", "Auditer le relais Raspberry Pi", PlanStepStatus.Done),
                    PlanStep("2", "Vérifier l'intégration Cloudflare côté serveur", PlanStepStatus.Active),
                    PlanStep("3", "Valider les tests d'intégration", PlanStepStatus.Pending),
                  ),
                notes = listOf(WorkingNote("Le démon distant répond en 14 ms via Tailscale.")),
              ),
            subagents =
              listOf(
                SubagentItem("Jasper", "Auditeur", "interrupted", "Audit /home/marty/vsllm-hub (local workspace)"),
                SubagentItem("Aksel", "Cloudflare", "failed", "Audit farming system and Cloudflare integration"),
                SubagentItem("Hiro", "Raspberry Pi", "ok", "Audit Raspberry Pi deployment and redundancy"),
              ),
            items =
              listOf(
                TranscriptItem.User("u1", "Relance l'audit du relais et montre-moi ce qui coince.", turnId = "t1"),
                TranscriptItem.Thinking("th1", "Je vais vérifier les logs du relais et comparer les deux profils."),
                TranscriptItem.Tool(
                  id = "tool:1",
                  callId = "c1",
                  name = "list_dir",
                  target = ".",
                  status = "ok",
                  output = "Cargo.toml\ncrates/\nscripts/",
                ),
                TranscriptItem.Tool(
                  id = "tool:2",
                  callId = "c2",
                  name = "read",
                  target = "crates/relay/src/main.rs",
                  status = "ok",
                  output = "pub fn start_relay() -> Result<()> { Ok(()) }",
                ),
                TranscriptItem.Tool(
                  id = "tool:3",
                  callId = "c3",
                  name = "exec",
                  target = "cargo test -p relay",
                  status = "ok",
                  output = "test result: ok. 12 passed; 0 failed",
                ),
                TranscriptItem.Assistant(
                  id = "a1",
                  text =
                    "J'ai isolé le problème sur le relais local. Le profil propre répond normalement, tandis que le profil étendu coupe la session :\n\n" +
                      "```rust\npub async fn reconnect(url: &str) -> Result<Socket> {\n    connect_with_backoff(url, Duration::from_secs(30)).await\n}\n```\n\n" +
                      "Je peux appliquer le correctif dès que tu valides.",
                  streaming = false,
                  turnId = "t1",
                ),
                TranscriptItem.User("u2", "Relaunch the subagents", turnId = "t2"),
                TranscriptItem.Notice(
                  id = "n1",
                  text = "provider stream could not start: provider HTTP 400: This prompt is longer than the free tier allows.",
                  error = true,
                ),
              ),
          ),
      )

    captureScreen("03_chat_dark_iris.png", accent = KepikAccent.Iris, darkTheme = true) {
      ActiveSessionWorkspaceContent(
        state = state,
        knownProjects = sampleProjects,
        hasBackgroundActivity = true,
        topCallbacks = noopTop,
        actions = WorkspaceSessionActions(),
      )
    }
  }

  @Test
  fun capture04_chatLightLagoonApproval() {
    val diffPreview =
      """
      --- a/crates/kepik-daemon/src/wire.rs
      +++ b/crates/kepik-daemon/src/wire.rs
      @@ -812,6 +812,8 @@
       pub(crate) fn journal_replay(
           session_id: &str,
      +    since: Option<u64>,
           events: impl IntoIterator<Item = JournalEvent>,
       ) -> Vec<Value> {
      -    events.into_iter().map(|e| e.to_json()).collect()
      +    events.into_iter().filter(|e| e.n >= since.unwrap_or(0)).map(|e| e.to_json()).collect()
       }
      """.trimIndent()

    val state =
      SessionUiState(
        sessionId = "s_01a2b3c4d5e6f702",
        connection = ConnectionState.Connected,
        loading = false,
        modelsCatalog = sampleCatalog,
        transcript =
          SessionTranscript(
            model = "claude-sonnet-4.5",
            cwd = sampleProjects[1],
            title = "Wire protocol review",
            running = true,
            permissions = PermissionsState(mode = "ask"),
            items =
              listOf(
                TranscriptItem.User("u1", "Corrige le replay incrémental du journal.", turnId = "t1"),
                TranscriptItem.Assistant(
                  id = "a1",
                  text = "J'ai préparé le patch sur `crates/kepik-daemon/src/wire.rs`. Il filtre proprement les événements à partir de `since_event_n`.",
                  streaming = false,
                  turnId = "t1",
                ),
                TranscriptItem.Gate(
                  PendingGate(
                    gateId = "g_approve_1",
                    sessionId = "s_01a2b3c4d5e6f702",
                    kind = GateKind.Approval,
                    description = "Modifier `crates/kepik-daemon/src/wire.rs` et lancer `cargo test -p kepik-daemon`.",
                    preview = diffPreview,
                    options = emptyList(),
                    multiple = false,
                    scopeKey = "cargo:test",
                    scopeLabel = "cargo test",
                  ),
                ),
              ),
          ),
      )

    captureScreen("04_chat_light_lagoon.png", accent = KepikAccent.Lagoon, darkTheme = false) {
      ActiveSessionWorkspaceContent(
        state = state,
        knownProjects = sampleProjects,
        hasBackgroundActivity = false,
        topCallbacks = noopTop,
        actions = WorkspaceSessionActions(),
      )
    }
  }

  @Test
  fun capture05_onboardingDarkIris() {
    captureScreen("05_onboarding_dark.png", accent = KepikAccent.Iris, darkTheme = true) {
      OnboardingScreenContent(
        state =
          OnboardingUiState(
            url = "wss://windows2dysis.tail9f3c.ts.net/",
            connecting = false,
            error = null,
            recentUrls = listOf("wss://windows2dysis.tail9f3c.ts.net/", "ws://10.0.2.2:7777/"),
          ),
        onUrlChange = {},
        onSelectRecent = {},
        onUseLocal = {},
        onConnect = {},
      )
    }
  }

  @Test
  fun capture06_settingsDarkIris() {
    captureScreen("06_settings_dark.png", accent = KepikAccent.Iris, darkTheme = true) {
      Surface(
        modifier = Modifier.fillMaxSize(),
        color = MaterialTheme.colorScheme.surfaceContainerLow,
      ) {
        SettingsSheetContent(
          settings =
            AppSettings(
              serverUrl = "wss://windows2dysis.tail9f3c.ts.net/",
              themeMode = ThemeMode.Seed,
              seedColor = KepikAccent.Iris.seedArgb!!.toLong() and 0xFFFFFFFFL,
              notifications = true,
            ),
          connection = ConnectionState.Connected,
          latencyMs = 14L,
          serverVersion = "kepik 0.6.0",
          lastError = null,
          urlDraft = "wss://windows2dysis.tail9f3c.ts.net/",
          onUrlDraftChange = {},
          checkingPing = false,
          pingResult = null,
          pcThemeNote = null,
          onSaveAndReconnect = {},
          onDisconnect = {},
          onRunPing = {},
          onSelectThemeMode = {},
          onSelectSeed = {},
          onToggleNotifications = {},
        )
      }
    }
  }

  @Test
  fun capture07_modelSheetDarkIris() {
    captureScreen("07_model_sheet_dark.png", accent = KepikAccent.Iris, darkTheme = true) {
      Surface(
        modifier = Modifier.fillMaxSize(),
        color = MaterialTheme.colorScheme.surfaceContainerLow,
      ) {
        Column(modifier = Modifier.fillMaxWidth()) {
          ModelReasoningSheetContent(
            currentModel = "deepseek/deepseek-v4.1-flash",
            modelsCatalog = sampleCatalog,
            loadingModels = false,
            reasoning =
              ReasoningState(
                supported = true,
                levels = listOf("low", "medium", "high", "max"),
                effort = "high",
              ),
            connected = true,
            busy = false,
            onSelectModel = {},
            onSelectReasoning = {},
          )
        }
      }
    }
  }

  @Test
  fun capture08_plusSheetDarkIris() {
    captureScreen("08_plus_sheet_dark.png", accent = KepikAccent.Iris, darkTheme = true) {
      Surface(
        modifier = Modifier.fillMaxSize(),
        color = MaterialTheme.colorScheme.surfaceContainerLow,
      ) {
        WorkspacePlusSheetContent(
          selectedFolder = sampleProjects[0],
          knownProjects = sampleProjects,
          permissionMode = "auto",
          canChangeFolder = true,
          contextUsage =
            ContextUsageState(
              model = "deepseek/deepseek-v4.1-flash",
              contextWindow = 128_000L,
              usedTokens = 18_420L,
              percent = 14.4f,
            ),
          sessionId = "s_01a2b3c4d5e6f701",
          connected = true,
          busy = false,
          onSelectFolder = {},
          onSelectPermissionMode = {},
          onCopySessionId = {},
        )
      }
    }
  }
}
