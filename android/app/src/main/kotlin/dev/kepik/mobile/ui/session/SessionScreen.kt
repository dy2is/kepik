package dev.kepik.mobile.ui.session

import android.content.ClipData
import android.content.res.Configuration
import androidx.activity.compose.BackHandler
import androidx.compose.foundation.background
import androidx.compose.foundation.layout.Box
import androidx.compose.foundation.layout.Column
import androidx.compose.foundation.layout.WindowInsets
import androidx.compose.foundation.layout.fillMaxSize
import androidx.compose.foundation.layout.fillMaxWidth
import androidx.compose.foundation.layout.imePadding
import androidx.compose.foundation.layout.navigationBarsPadding
import androidx.compose.foundation.lazy.rememberLazyListState
import androidx.compose.material3.MaterialTheme
import androidx.compose.material3.Scaffold
import androidx.compose.runtime.Composable
import androidx.compose.runtime.Immutable
import androidx.compose.runtime.getValue
import androidx.compose.runtime.mutableStateOf
import androidx.compose.runtime.remember
import androidx.compose.runtime.rememberCoroutineScope
import androidx.compose.runtime.saveable.rememberSaveable
import androidx.compose.runtime.setValue
import androidx.compose.ui.Modifier
import androidx.compose.ui.platform.ClipEntry
import androidx.compose.ui.platform.LocalClipboard
import androidx.compose.ui.tooling.preview.Preview
import androidx.lifecycle.compose.collectAsStateWithLifecycle
import androidx.lifecycle.viewmodel.compose.viewModel
import dev.kepik.mobile.data.ConnectionState
import dev.kepik.mobile.data.FakeKepikApi
import dev.kepik.mobile.data.KepikApi
import dev.kepik.mobile.ui.theme.KepikTheme
import dev.kepik.mobile.ui.theme.rememberReducedMotion
import java.util.Locale
import kotlinx.coroutines.launch

/** Callbacks the stateless session screen needs. */
@Immutable
data class SessionActions(
  val onBack: () -> Unit,
  val onDraftChange: (String) -> Unit,
  val onSend: () -> Unit,
  val onStop: () -> Unit,
  val onApprove: (String) -> Unit,
  val onDeny: (String) -> Unit,
  val onAnswer: (String, String) -> Unit,
  val onRefresh: () -> Unit,
  val onLoadEarlier: () -> Unit,
  val onCopySessionId: () -> Unit,
  val onApproveDecision: (String, String) -> Unit = { gateId, _ -> onApprove(gateId) },
  val onDismissAsk: (String) -> Unit = onDeny,
  val onTogglePlan: () -> Unit = {},
  val onOpenModelSheet: () -> Unit = {},
  val onEditQueued: (String, String) -> Unit = { _, _ -> },
  val onCancelQueued: (String) -> Unit = {},
  val onEditTurn: (String, String) -> Unit = { _, _ -> },
  val onForkTurn: (String) -> Unit = {},
  val onOverrideRefusal: (String?) -> Unit = {},
  val onDismissComposerError: () -> Unit = {},
)

@Composable
fun SessionScreen(
  sessionId: String,
  client: KepikApi,
  onBack: () -> Unit,
  modifier: Modifier = Modifier,
  onOpenSession: (String) -> Unit = {},
) {
  val viewModel: SessionViewModel =
    viewModel(key = "session:$sessionId") { SessionViewModel(client, sessionId) }
  val state by viewModel.state.collectAsStateWithLifecycle()
  val clipboard = LocalClipboard.current
  val scope = rememberCoroutineScope()

  SessionScreenContent(
    state = state,
    actions =
      SessionActions(
        onBack = onBack,
        onDraftChange = viewModel::updateDraft,
        onSend = viewModel::send,
        onStop = viewModel::interrupt,
        onApprove = viewModel::approve,
        onDeny = viewModel::deny,
        onAnswer = viewModel::answer,
        onRefresh = viewModel::refresh,
        onLoadEarlier = viewModel::loadEarlier,
        onCopySessionId = {
          scope.launch {
            clipboard.setClipEntry(
              ClipEntry(ClipData.newPlainText("Session ID", sessionId)),
            )
          }
        },
        onApproveDecision = viewModel::approve,
        onDismissAsk = viewModel::dismissAsk,
        onTogglePlan = viewModel::togglePlanExpanded,
        onEditQueued = viewModel::editQueued,
        onCancelQueued = viewModel::cancelQueued,
        onEditTurn = viewModel::editTurn,
        onForkTurn = { turnId ->
          scope.launch {
            runCatching { viewModel.forkAtTurn(turnId) }
              .onSuccess { forked -> onOpenSession(forked.sessionId) }
          }
        },
        onOverrideRefusal = viewModel::overrideRefusal,
        onDismissComposerError = viewModel::dismissComposerError,
      ),
    modifier = modifier,
    onLoadModelsAndSettings = viewModel::loadModelsAndSettings,
    onSelectModel = viewModel::selectModel,
    onSelectReasoning = viewModel::selectReasoning,
    onSelectPermissionMode = viewModel::selectPermissionMode,
  )
}

@Composable
fun SessionScreenContent(
  state: SessionUiState,
  actions: SessionActions,
  modifier: Modifier = Modifier,
  onLoadModelsAndSettings: () -> Unit = {},
  onSelectModel: (String) -> Unit = {},
  onSelectReasoning: (String) -> Unit = {},
  onSelectPermissionMode: (String) -> Unit = {},
) {
  BackHandler(onBack = actions.onBack)

  val reducedMotion = rememberReducedMotion()
  val listState = rememberLazyListState()
  var showModelSheet by rememberSaveable { mutableStateOf(false) }

  if (showModelSheet) {
    ModelAndReasoningSheet(
      state = state,
      onLoadModelsAndSettings = onLoadModelsAndSettings,
      onSelectModel = onSelectModel,
      onSelectReasoning = onSelectReasoning,
      onSelectPermissionMode = onSelectPermissionMode,
      onDismiss = { showModelSheet = false },
    )
  }

  Scaffold(
    modifier = modifier.fillMaxSize(),
    containerColor = MaterialTheme.colorScheme.background,
    contentColor = MaterialTheme.colorScheme.onBackground,
    contentWindowInsets = WindowInsets(0, 0, 0, 0),
    topBar = {
      SessionTopBar(
        state = state,
        reducedMotion = reducedMotion,
        onBack = actions.onBack,
        onOpenModelSheet = {
          actions.onOpenModelSheet()
          showModelSheet = true
        },
        onRefresh = actions.onRefresh,
        onCopySessionId = actions.onCopySessionId,
        onInterrupt = actions.onStop,
      )
    },
    bottomBar = {
      Column(
        modifier =
          Modifier.fillMaxWidth()
            .background(MaterialTheme.colorScheme.background)
            .imePadding()
            .navigationBarsPadding(),
      ) {
        PlanCard(
          plan = state.transcript.plan,
          expanded = state.planExpanded,
          reducedMotion = reducedMotion,
          onToggleExpanded = actions.onTogglePlan,
        )
        SessionComposer(
          state = state,
          reducedMotion = reducedMotion,
          onDraftChange = actions.onDraftChange,
          onSend = actions.onSend,
          onStop = actions.onStop,
          onOpenModelSheet = {
            actions.onOpenModelSheet()
            showModelSheet = true
          },
          onEditQueued = actions.onEditQueued,
          onCancelQueued = actions.onCancelQueued,
          onDismissError = actions.onDismissComposerError,
        )
      }
    },
  ) { innerPadding ->
    Box(modifier = Modifier.fillMaxSize()) {
      SessionTranscriptList(
        state = state,
        actions = actions,
        listState = listState,
        contentTop = innerPadding.calculateTopPadding(),
        contentBottom = innerPadding.calculateBottomPadding(),
        reducedMotion = reducedMotion,
        modifier = Modifier.fillMaxSize(),
      )
    }
  }
}

internal fun localizedText(en: String, fr: String): String =
  if (Locale.getDefault().language.equals("fr", ignoreCase = true)) fr else en

@Preview(name = "Session · light", showBackground = true, showSystemUi = true, heightDp = 900)
@Composable
private fun SessionScreenLightPreview() {
  KepikTheme(darkTheme = false) { SessionPreviewContent() }
}

@Preview(
  name = "Session · dark",
  showBackground = true,
  showSystemUi = true,
  heightDp = 900,
  uiMode = Configuration.UI_MODE_NIGHT_YES,
)
@Composable
private fun SessionScreenDarkPreview() {
  KepikTheme(darkTheme = true) { SessionPreviewContent() }
}

@Composable
private fun SessionPreviewContent() {
  val state = remember {
    val snapshot = FakeKepikApi().previewSnapshot
    SessionUiState(
      sessionId = snapshot.session.sessionId,
      transcript = SessionReducer().applySnapshot(SessionTranscript(), snapshot),
      connection = ConnectionState.Connected,
      loading = false,
    )
  }
  SessionScreenContent(
    state = state,
    actions =
      SessionActions(
        onBack = {},
        onDraftChange = {},
        onSend = {},
        onStop = {},
        onApprove = {},
        onDeny = {},
        onAnswer = { _, _ -> },
        onRefresh = {},
        onLoadEarlier = {},
        onCopySessionId = {},
      ),
  )
}
