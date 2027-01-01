package dev.kepik.mobile.ui.workspace

import android.graphics.Bitmap
import android.graphics.Canvas
import android.graphics.LinearGradient
import android.graphics.Paint
import android.graphics.Shader
import android.util.Base64
import androidx.compose.foundation.background
import androidx.compose.foundation.layout.Arrangement
import androidx.compose.foundation.layout.Box
import androidx.compose.foundation.layout.Column
import androidx.compose.foundation.layout.Row
import androidx.compose.foundation.layout.fillMaxHeight
import androidx.compose.foundation.layout.fillMaxSize
import androidx.compose.foundation.layout.padding
import androidx.compose.foundation.layout.width
import androidx.compose.foundation.rememberScrollState
import androidx.compose.foundation.shape.RoundedCornerShape
import androidx.compose.foundation.verticalScroll
import androidx.compose.material3.MaterialTheme
import androidx.compose.material3.Surface
import androidx.compose.runtime.Composable
import androidx.compose.ui.Modifier
import androidx.compose.ui.graphics.Color
import androidx.compose.ui.graphics.asAndroidBitmap
import androidx.compose.ui.test.assertIsDisplayed
import androidx.compose.ui.test.captureToImage
import androidx.compose.ui.test.junit4.v2.createComposeRule
import androidx.compose.ui.test.onNodeWithText
import androidx.compose.ui.test.onRoot
import androidx.compose.ui.test.performClick
import androidx.compose.ui.unit.dp
import dev.kepik.mobile.data.AppSettings
import dev.kepik.mobile.data.AttachmentItem
import dev.kepik.mobile.data.CapabilitiesSnapshot
import dev.kepik.mobile.data.ConnectionState
import dev.kepik.mobile.data.ContextUsageState
import dev.kepik.mobile.data.DisplayThemeMode
import dev.kepik.mobile.data.GateKind
import dev.kepik.mobile.data.FakeKepikApi
import dev.kepik.mobile.data.ModelFact
import dev.kepik.mobile.data.ModelOverride
import dev.kepik.mobile.data.ModelOption
import dev.kepik.mobile.data.ModelsCatalog
import dev.kepik.mobile.data.PendingGate
import dev.kepik.mobile.data.PermissionsState
import dev.kepik.mobile.data.PlanState
import dev.kepik.mobile.data.PlanStep
import dev.kepik.mobile.data.PlanStepStatus
import dev.kepik.mobile.data.ProviderAccountInfo
import dev.kepik.mobile.data.ProviderModelItem
import dev.kepik.mobile.data.ProviderPresetInfo
import dev.kepik.mobile.data.ProviderProfilePool
import dev.kepik.mobile.data.ProviderStatusSnapshot
import dev.kepik.mobile.data.ReasoningState
import dev.kepik.mobile.data.SessionSummary
import dev.kepik.mobile.data.SubagentItem
import dev.kepik.mobile.data.ThemeMode
import dev.kepik.mobile.data.WorkingNote
import dev.kepik.mobile.ui.session.SessionTranscript
import dev.kepik.mobile.ui.session.SessionUiState
import dev.kepik.mobile.ui.session.TranscriptEntry
import dev.kepik.mobile.ui.session.TranscriptItem
import dev.kepik.mobile.ui.sessions.OnboardingScreenContent
import dev.kepik.mobile.ui.sessions.OnboardingUiState
import dev.kepik.mobile.ui.sessions.SessionsUiState
import dev.kepik.mobile.ui.sessions.SettingsSheetContent
import dev.kepik.mobile.ui.theme.KepikAccent
import dev.kepik.mobile.ui.theme.KepikTheme
import java.io.ByteArrayOutputStream
import java.io.File
import java.util.Locale
import org.junit.After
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
      "C:\\Users\\Alex\\Documents\\Projects\\relay-hub",
      "C:\\Users\\Alex\\Documents\\Projects\\kepik",
      "C:\\Users\\Alex\\Documents\\Projects\\web-search",
    )

  private val sampleImageBase64: String by lazy {
    val bmp = Bitmap.createBitmap(128, 128, Bitmap.Config.ARGB_8888)
    val canvas = Canvas(bmp)
    val bgPaint =
      Paint(Paint.ANTI_ALIAS_FLAG).apply {
        shader =
          LinearGradient(
            0f,
            0f,
            128f,
            128f,
            intArrayOf(0xFF3E2D6D.toInt(), 0xFF7B57C9.toInt(), 0xFFE58DB2.toInt()),
            null,
            Shader.TileMode.CLAMP,
          )
      }
    canvas.drawRect(0f, 0f, 128f, 128f, bgPaint)
    val sunPaint = Paint(Paint.ANTI_ALIAS_FLAG).apply { color = 0xFFFFE0A3.toInt() }
    canvas.drawCircle(92f, 34f, 18f, sunPaint)
    val hillPaint = Paint(Paint.ANTI_ALIAS_FLAG).apply { color = 0xFF23193F.toInt() }
    canvas.drawCircle(36f, 124f, 56f, hillPaint)
    canvas.drawCircle(104f, 130f, 48f, hillPaint)
    val out = ByteArrayOutputStream()
    bmp.compress(Bitmap.CompressFormat.PNG, 95, out)
    bmp.recycle()
    Base64.encodeToString(out.toByteArray(), Base64.NO_WRAP)
  }

  private val sampleCatalog =
    ModelsCatalog(
      current = "deepseek/deepseek-v4.1-flash",
      models =
        listOf(
          ModelOption("deepseek/deepseek-v4.1-flash", "DeepSeek V4.1 Flash", "deepseek", 128_000L),
          ModelOption("claude-sonnet-4.5", "Claude Sonnet 4.5", "anthropic", 200_000L),
          ModelOption("gpt-6.2-sol", "GPT-6.2 Sol", "openai", 256_000L),
          ModelOption("gemini-2.5-pro", "Gemini 2.5 Pro", "google", 1_000_000L),
        ),
    )

  private val sampleProviderStatus =
    ProviderStatusSnapshot(
      connected = true,
      account = "alex@example.com",
      router = true,
      routerSaved = true,
      defaultAvailable = true,
      defaultModel = "deepseek/deepseek-v4.1-flash",
      canImport = true,
      customProviders = true,
      keys = setOf("openai", "anthropic", "google", "deepseek"),
      saved = setOf("openai", "anthropic", "google", "deepseek"),
      presets =
        listOf(
          ProviderPresetInfo(
            id = "custom-0123456789abcdef0123456789abcdef",
            label = "LM Studio Local",
            custom = true,
            origin = "http://127.0.0.1:1234/v1",
            source = "lmstudio",
            anonymous = true,
          ),
          ProviderPresetInfo(id = "deepseek", label = "DeepSeek", origin = "https://api.deepseek.com"),
          ProviderPresetInfo(id = "xai", label = "xAI", origin = "https://api.x.ai/v1"),
          ProviderPresetInfo(id = "mistral", label = "Mistral", origin = "https://api.mistral.ai/v1"),
          ProviderPresetInfo(id = "groq", label = "Groq", origin = "https://api.groq.com/openai/v1"),
        ),
      profiles =
        mapOf(
          "chatgpt" to
            ProviderProfilePool(
              accounts =
                listOf(
                  ProviderAccountInfo("acc_1", "#1 · alex@example.com", active = true, connected = true),
                  ProviderAccountInfo("acc_2", "#2 · team@example.com", active = false, connected = true),
                ),
              autoSwitch = true,
            ),
          "openrouter" to
            ProviderProfilePool(
              accounts =
                listOf(
                  ProviderAccountInfo("or_1", "#1 · OpenRouter Pro", active = true, connected = true),
                ),
            ),
        ),
    )

  private val sampleProviderModels =
    listOf(
      ProviderModelItem(
        id = "deepseek/deepseek-v4.1-flash",
        label = "DeepSeek V4.1 Flash",
        contextLength = 128_000L,
        vision = true,
        reasoning = true,
        tools = true,
      ),
      ProviderModelItem(
        id = "anthropic/claude-sonnet-4.5",
        label = "Claude Sonnet 4.5",
        contextLength = 200_000L,
        vision = true,
        reasoning = true,
        tools = true,
      ),
      ProviderModelItem(
        id = "openai/gpt-6.2-sol",
        label = "GPT-6.2 Sol",
        contextLength = 400_000L,
        vision = true,
        reasoning = true,
        tools = true,
      ),
      ProviderModelItem(
        id = "google/gemini-2.5-pro",
        label = "Gemini 2.5 Pro",
        contextLength = 1_000_000L,
        vision = true,
        reasoning = true,
        tools = true,
      ),
    )

  private val sampleCapabilities =
    CapabilitiesSnapshot(
      folderless = false,
      mcpEnabled = true,
      mcpHttpServers = listOf("web-search"),
      mcpStdioServers = listOf("github"),
      enabledTools = listOf("read", "edit", "write", "grep", "exec"),
      skills = listOf("pdf", "rust-audit", "android-m3e"),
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
        cwd = "C:\\Users\\Alex\\.kepik\\conversations\\0123456789abcdef0123456789abcdef",
        title = "Discussion rapide sans dossier",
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

  private val locale = Locale.getDefault()

  @Before
  fun setFrenchLocale() {
    Locale.setDefault(Locale.FRANCE)
  }

  @After
  fun restoreLocale() {
    Locale.setDefault(locale)
  }

  private fun captureScreen(
    filename: String,
    accent: KepikAccent = KepikAccent.Iris,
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
    saveScreen(filename)
  }

  private fun saveScreen(filename: String) {
    composeRule.waitForIdle()
    val bitmap = composeRule.onRoot().captureToImage().asAndroidBitmap()
    File(outputDir, filename).outputStream().use { out ->
      bitmap.compress(Bitmap.CompressFormat.PNG, 100, out)
    }
  }

  @Test
  fun capture01_welcomeFolderlessDarkIris() {
    captureScreen("01_welcome_dark_iris.png", accent = KepikAccent.Iris, darkTheme = true) {
      WelcomeWorkspace(
        selectedFolder = null,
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
        providerStatus = sampleProviderStatus,
        capabilities = sampleCapabilities,
      )
    }
  }

  @Test
  fun capture02_drawerDarkIris() {
    captureScreen("02_drawer_dark_iris.png", accent = KepikAccent.Iris, darkTheme = true) {
      Box(modifier = Modifier.fillMaxSize()) {
        WelcomeWorkspace(
          selectedFolder = null,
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
          providerStatus = sampleProviderStatus,
        )
        Box(
          modifier = Modifier.fillMaxSize().background(Color.Black.copy(alpha = 0.45f)),
        )
        Row(modifier = Modifier.fillMaxSize()) {
          Surface(
            modifier = Modifier.width(312.dp).fillMaxHeight(),
            shape = RoundedCornerShape(topEnd = 28.dp, bottomEnd = 28.dp),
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
  fun capture03_chatAttachmentsAndSubagentsDarkIris() {
    val bubbleImage =
      AttachmentItem(
        id = "att_bubble_img",
        name = "mockup_dashboard.png",
        relativePath = "attachments-abc1234567/mockup_dashboard.png",
        mediaType = "image/png",
        sizeBytes = 248_900L,
        isImage = true,
        previewBase64 = sampleImageBase64,
      )
    val bubbleDoc =
      AttachmentItem(
        id = "att_bubble_doc",
        name = "relay_config.toml",
        relativePath = "attachments-abc1234567/relay_config.toml",
        mediaType = "application/toml",
        sizeBytes = 3_420L,
        isImage = false,
        textPreview = "[relay]\nport = 8790\nkeepalive_secs = 30",
      )
    val stagedImage =
      AttachmentItem(
        id = "att_staged_img",
        name = "capture_tel.png",
        relativePath = "attachments-def9876543/capture_tel.png",
        mediaType = "image/png",
        sizeBytes = 192_400L,
        isImage = true,
        previewBase64 = sampleImageBase64,
      )
    val stagedDoc =
      AttachmentItem(
        id = "att_staged_doc",
        name = "attachments_rpc.rs",
        relativePath = "attachments-def9876543/attachments_rpc.rs",
        mediaType = "text/x-rust",
        sizeBytes = 14_820L,
        isImage = false,
        textPreview = "pub(super) fn upload_attachment(&self, params: &Value)",
      )

    val state =
      SessionUiState(
        sessionId = "s_01a2b3c4d5e6f701",
        connection = ConnectionState.Connected,
        loading = false,
        draft = "",
        modelsCatalog = sampleCatalog,
        providerStatus = sampleProviderStatus,
        capabilities = sampleCapabilities,
        pendingAttachments = listOf(stagedImage, stagedDoc),
        planExpanded = false,
        transcript =
          SessionTranscript(
            model = "deepseek/deepseek-v4.1-flash",
            cwd = sampleProjects[0],
            title = "Continue my MiniMax Code session",
            running = false,
            canResumeTurn = true,
            reportableError = true,
            permissions = PermissionsState(mode = "auto"),
            reasoning = ReasoningState(supported = true, levels = listOf("low", "medium", "high"), effort = "high"),
            context =
              ContextUsageState(
                model = "deepseek/deepseek-v4.1-flash",
                contextWindow = 128_000L,
                usedTokens = 18_458L,
                percent = 0.1442f,
              ),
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
                SubagentItem(
                  handle = "w_1",
                  role = "Auditeur",
                  status = "interrupted",
                  summary = "Audit /home/alex/relay-hub (local workspace)",
                  name = "Jasper",
                  childSessionId = "s_child_1",
                ),
                SubagentItem(
                  handle = "w_2",
                  role = "Cloudflare",
                  status = "failed",
                  summary = "Audit farming system and Cloudflare integration",
                  name = "Aksel",
                  childSessionId = "s_child_2",
                ),
                SubagentItem(
                  handle = "w_3",
                  role = "Raspberry Pi",
                  status = "ok",
                  summary = "Audit Raspberry Pi deployment and redundancy",
                  name = "Hiro",
                  childSessionId = "s_child_3",
                ),
              ),
            items =
              listOf(
                TranscriptItem.User(
                  id = "u1",
                  text = "Regarde cette capture et ce fichier de config, puis relance l'audit.",
                  turnId = "t1",
                  attachments = listOf(bubbleImage, bubbleDoc),
                ),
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
                TranscriptItem.Assistant(
                  id = "a1",
                  text =
                    "J'ai analysé la capture et `relay_config.toml`. Le relais répond bien, je peux relancer les sous-agents dès que tu veux.",
                  streaming = false,
                  turnId = "t1",
                ),
                TranscriptItem.Notice(
                  id = "n1",
                  text = "provider stream could not start: provider HTTP 400: prompt limit reached.",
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

  @Composable
  private fun AgentRows() {
    val reports = "**Joy** · `sub_1`\n\nTrois relais sont configurés. **Un seul** répond.\n\nEncore au travail : **Clara** · `sub_2`"
    fun tool(name: String, target: String, status: String, output: String? = null) =
      TranscriptItem.Tool("tool:$name", name, name, target, status, output)
    Column(
      modifier = Modifier.padding(16.dp),
      verticalArrangement = Arrangement.spacedBy(10.dp),
    ) {
      ToolActivityRow(tool("spawn", "Clara", "running", "sub_2"), reducedMotion = true)
      ToolActivityRow(tool("wait_agent", "Joy, Clara", "succeeded", reports), reducedMotion = true)
      ToolActivityRow(tool("mcp_call", "github/list_issues", "succeeded", "[]"), reducedMotion = true)
      ToolBurstCard(
        TranscriptEntry.ToolBurst(
          "burst",
          listOf(tool("spawn", "Joy", "succeeded"), tool("send_message", "Joy", "succeeded")),
        ),
        reducedMotion = true,
      )
      SubagentSegmentedStack(
        "s",
        listOf(
          SubagentItem("sub_1", name = "Joy", status = "completed", summary = "Vérifier les relais"),
          SubagentItem("sub_2", name = "Clara", status = "running", summary = "Lire les tickets", lastTool = "mcp_call"),
        ),
      )
      NoticeRow(TranscriptItem.Notice("n", "Rapports reçus : Joy, Clara", error = false))
    }
  }

  @Test
  fun capture14_agentRows() {
    captureScreen("14_agent_rows_dark.png") { AgentRows() }
    composeRule.onNodeWithText("Attendre les rapports").performClick()
    composeRule.onNodeWithText("Trois relais sont configurés. Un seul répond.").assertIsDisplayed()
    composeRule.onNodeWithText("Outil externe").assertIsDisplayed()
    composeRule.onNodeWithText("2 étapes · Sous-agent, Message entre agents").assertIsDisplayed()
    composeRule.onNodeWithText("Dernier outil : Outil externe").assertIsDisplayed()
    saveScreen("14_agent_rows_dark.png")
  }

  @Test
  fun capture15_agentRowsLight() {
    captureScreen("15_agent_rows_light.png", accent = KepikAccent.Lagoon, darkTheme = false) { AgentRows() }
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
  fun capture05_providerSourcesDarkIris() {
    captureScreen("05_provider_sources_dark.png", accent = KepikAccent.Iris, darkTheme = true) {
      Surface(
        modifier = Modifier.fillMaxSize(),
        color = MaterialTheme.colorScheme.surfaceContainerLow,
      ) {
        ProviderPickerSourcesContent(
          status = sampleProviderStatus,
          currentModel = "deepseek/deepseek-v4.1-flash",
          reasoning =
            ReasoningState(
              supported = true,
              levels = listOf("low", "medium", "high", "max"),
              effort = "high",
            ),
          connected = true,
          busy = false,
          loading = false,
          error = null,
          onSelectSource = { _, _ -> },
          onSelectReasoning = {},
          onAddConnection = {},
          onRetry = {},
          modifier = Modifier.verticalScroll(rememberScrollState()),
        )
      }
    }
  }

  @Test
  fun capture06_providerConnectionsManagerDarkIris() {
    captureScreen("06_provider_connections_dark.png", accent = KepikAccent.Iris, darkTheme = true) {
      Surface(
        modifier = Modifier.fillMaxSize(),
        color = MaterialTheme.colorScheme.surfaceContainerLow,
      ) {
        ProviderConnectionsManagerContent(
          status = sampleProviderStatus,
          query = "",
          onQueryChange = {},
          onSelectProvider = {},
          onAddCustomProvider = {},
          onBack = {},
          modifier = Modifier.verticalScroll(rememberScrollState()),
        )
      }
    }
  }

  @Test
  fun capture07_providerModelsDarkIris() {
    captureScreen("07_provider_models_dark.png", accent = KepikAccent.Iris, darkTheme = true) {
      Surface(
        modifier = Modifier.fillMaxSize(),
        color = MaterialTheme.colorScheme.surfaceContainerLow,
      ) {
        ProviderModelsView(
          providerId = "openrouter",
          providerLabel = "OpenRouter",
          models = sampleProviderModels,
          currentModel = "deepseek/deepseek-v4.1-flash",
          query = "",
          onQueryChange = {},
          reasoning =
            ReasoningState(
              supported = true,
              levels = listOf("low", "medium", "high"),
              effort = "high",
            ),
          loading = false,
          connected = true,
          busy = false,
          error = null,
          onSelectModel = {},
          onSelectReasoning = {},
          onReload = {},
          onOpenConnections = {},
          onBack = {},
          modifier = Modifier.verticalScroll(rememberScrollState()),
        )
      }
    }
  }

  @Test
  fun capture08_plusSheetDesktopParityDarkIris() {
    captureScreen("08_plus_sheet_dark.png", accent = KepikAccent.Iris, darkTheme = true) {
      Surface(
        modifier = Modifier.fillMaxSize(),
        color = MaterialTheme.colorScheme.surfaceContainerLow,
      ) {
        WorkspacePlusSheetContent(
          selectedFolder = null,
          knownProjects = sampleProjects,
          permissionMode = "auto",
          canChangeFolder = true,
          contextUsage =
            ContextUsageState(
              model = "deepseek/deepseek-v4.1-flash",
              contextWindow = 128_000L,
              usedTokens = 18_458L,
              percent = 0.1442f,
            ),
          sessionId = "s_01a2b3c4d5e6f701",
          connected = true,
          busy = false,
          onSelectFolder = {},
          onSelectPermissionMode = {},
          onCopySessionId = {},
          onPickPhotos = {},
          onPickFiles = {},
          capabilities = sampleCapabilities,
          allowNetworkInAuto = true,
          allowReadOutsideProject = false,
          onToggleAllowNetworkInAuto = {},
          onToggleAllowReadOutsideProject = {},
        )
      }
    }
  }

  @Test
  fun capture09_subagentThreadSheetDarkIris() {
    captureScreen("09_subagent_sheet_dark.png", accent = KepikAccent.Iris, darkTheme = true) {
      Surface(
        modifier = Modifier.fillMaxSize(),
        color = MaterialTheme.colorScheme.surfaceContainerLow,
      ) {
        SubagentThreadSheetContent(
          subagent =
            SubagentItem(
              handle = "w_1",
              role = "Auditeur",
              status = "running",
              summary = "Vérification de la configuration réseau",
              name = "Jasper",
              childSessionId = "s_child_1",
              objective = "Auditer le relais Raspberry Pi et Cloudflare",
            ),
          parentSessionId = "s_01a2b3c4d5e6f701",
          transcript =
            SessionTranscript(
              running = true,
              items =
                listOf(
                  TranscriptItem.User("u1", "Audite le relais Raspberry Pi dans relay-hub."),
                  TranscriptItem.Tool(
                    id = "t1",
                    callId = "c1",
                    name = "read",
                    target = "scripts/relay_health.sh",
                    status = "ok",
                    output = "curl -fsS http://127.0.0.1:8790/health",
                  ),
                  TranscriptItem.Tool(
                    id = "t2",
                    callId = "c2",
                    name = "exec",
                    target = "cargo test -p relay",
                    status = "running",
                    output = null,
                  ),
                  TranscriptItem.Assistant(
                    id = "a1",
                    text = "Le script de santé répond correctement. Je vérifie maintenant les tests d'intégration du relais.",
                    streaming = true,
                  ),
                ),
            ),
          loading = false,
          error = null,
          onRefresh = {},
        )
      }
    }
  }

  @Test
  fun capture10_settingsFullDarkIris() {
    captureScreen("10_settings_dark.png", accent = KepikAccent.Iris, darkTheme = true) {
      Surface(
        modifier = Modifier.fillMaxSize(),
        color = MaterialTheme.colorScheme.surfaceContainerLow,
      ) {
        SettingsSheetContent(
          settings =
            AppSettings(
              serverUrl = "wss://windows.example.ts.net/",
              themeMode = ThemeMode.Seed,
              seedColor = KepikAccent.Iris.seedArgb!!.toLong() and 0xFFFFFFFFL,
              displayMode = DisplayThemeMode.Dark,
              colorStyle = "tonal",
              reduceMotion = false,
              notifications = true,
            ),
          connection = ConnectionState.Connected,
          latencyMs = 14L,
          serverVersion = "kepik 0.6.0",
          lastError = null,
          urlDraft = "wss://windows.example.ts.net/",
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
          onSelectDisplayMode = {},
          onSelectColorStyle = {},
          onToggleReduceMotion = {},
          capabilities = sampleCapabilities,
          modifier = Modifier.verticalScroll(rememberScrollState()),
        )
      }
    }
  }

  @Test
  fun capture12_reasoningDarkIris() {
    val items = listOf(
      TranscriptItem.User("u", "Le train de 15 h arrive à 16 h 10. Quand faut-il partir du musée ?"),
      TranscriptItem.Thinking("t1", "Lire les horaires.", summary = true, elapsedMs = 4_100),
      TranscriptItem.Assistant("a", "Je vérifie le temps de marche jusqu’à la gare.", streaming = false),
      TranscriptItem.Thinking("t2", "Vérifier le trajet.", summary = false, elapsedMs = 12_500),
      TranscriptItem.Thinking(
        "t3",
        "Le trajet prend **18 minutes** à pied.\n\n- Départ du train à 15 h\n- Arrivée sur le quai à 14 h 50\n\nAvec une marge de dix minutes",
        summary = false,
        elapsedMs = 2_400,
        live = true,
      ),
    )
    captureScreen("12_reasoning_dark.png", accent = KepikAccent.Iris, darkTheme = true) {
      ActiveSessionWorkspaceContent(
        state = SessionUiState(
          sessionId = "s_android",
          connection = ConnectionState.Connected,
          loading = false,
          transcript = SessionTranscript(model = "flash", title = "Retour du musée", running = true, items = items),
        ),
        knownProjects = emptyList(),
        hasBackgroundActivity = false,
        topCallbacks = noopTop,
        actions = WorkspaceSessionActions(),
      )
    }
  }

  @Test
  fun capture16_longReplyDarkIris() {
    val reply =
      """
      Ton site est lent pour trois raisons, et une seule compte vraiment : la page charge **14 Mo d’images**.

      Commence par les images. Elles représentent 80 % du temps d’attente.

      ## Dans quel ordre corriger

      1. Convertis les images en WebP et limite leur largeur à 1200 pixels.
      2. Supprime les deux polices inutiles.

      | Correction | Durée | Gain attendu |
      | --- | --- | --- |
      | Images | 1 h | Environ 5 secondes sur mobile |
      | Polices | 5 min | 0,3 s |
      """
        .trimIndent()
    captureScreen("16_long_reply_dark.png", accent = KepikAccent.Iris, darkTheme = true) {
      ActiveSessionWorkspaceContent(
        state = SessionUiState(
          sessionId = "s_android",
          connection = ConnectionState.Connected,
          loading = false,
          transcript = SessionTranscript(
            model = "flash",
            title = "Site lent",
            running = false,
            items = listOf(
              TranscriptItem.User("u", "Pourquoi mon site est lent ?"),
              TranscriptItem.Assistant("a", reply, streaming = false),
            ),
          ),
        ),
        knownProjects = emptyList(),
        hasBackgroundActivity = false,
        topCallbacks = noopTop,
        actions = WorkspaceSessionActions(),
      )
    }
  }

  @Test
  fun capture13_overridesLightLagoon() {
    val row = ProviderModelItem("org/flash", vision = false, video = true, reasoning = true, reasoningLevels = listOf("low", "max"))
      .withOverride(ModelOverride(mapOf(ModelFact.Vision to true)))
    val client = FakeKepikApi(latencyMillis = 0)
    captureScreen("13_overrides_light.png", accent = KepikAccent.Lagoon, darkTheme = false) {
      ModelDetailRoute(
        client = client,
        providerId = "custom-1",
        modelId = row.id,
        initialRow = row,
        savedOverride = null,
        connected = true,
        onStatusUpdated = {},
        onRowChanged = {},
        onBack = {},
        modifier = Modifier.verticalScroll(rememberScrollState()),
      )
    }
  }

  @Test
  fun capture11_onboardingDarkIris() {
    captureScreen("11_onboarding_dark.png", accent = KepikAccent.Iris, darkTheme = true) {
      OnboardingScreenContent(
        state =
          OnboardingUiState(
            url = "wss://windows.example.ts.net/",
            connecting = false,
            error = null,
            recentUrls = listOf("wss://windows.example.ts.net/", "ws://10.0.2.2:7777/"),
          ),
        onUrlChange = {},
        onSelectRecent = {},
        onUseLocal = {},
        onConnect = {},
      )
    }
  }
}
