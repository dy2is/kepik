package dev.kepik.mobile.ui.workspace

import android.content.ClipData
import android.content.Intent
import android.net.Uri
import androidx.activity.compose.rememberLauncherForActivityResult
import androidx.activity.result.PickVisualMediaRequest
import androidx.activity.result.contract.ActivityResultContracts
import androidx.compose.animation.AnimatedVisibility
import androidx.compose.animation.EnterTransition
import androidx.compose.animation.ExitTransition
import androidx.compose.animation.expandVertically
import androidx.compose.animation.fadeIn
import androidx.compose.animation.fadeOut
import androidx.compose.animation.scaleIn
import androidx.compose.animation.scaleOut
import androidx.compose.animation.shrinkVertically
import androidx.compose.foundation.background
import androidx.compose.foundation.clickable
import androidx.compose.foundation.layout.Arrangement
import androidx.compose.foundation.layout.Box
import androidx.compose.foundation.layout.Column
import androidx.compose.foundation.layout.PaddingValues
import androidx.compose.foundation.layout.Row
import androidx.compose.foundation.layout.Spacer
import androidx.compose.foundation.layout.fillMaxSize
import androidx.compose.foundation.layout.fillMaxWidth
import androidx.compose.foundation.layout.height
import androidx.compose.foundation.layout.imePadding
import androidx.compose.foundation.layout.navigationBarsPadding
import androidx.compose.foundation.layout.padding
import androidx.compose.foundation.layout.size
import androidx.compose.foundation.layout.statusBarsPadding
import androidx.compose.foundation.layout.widthIn
import androidx.compose.foundation.lazy.LazyColumn
import androidx.compose.foundation.lazy.LazyListState
import androidx.compose.foundation.lazy.itemsIndexed
import androidx.compose.foundation.lazy.rememberLazyListState
import androidx.compose.foundation.shape.CircleShape
import androidx.compose.foundation.shape.RoundedCornerShape
import androidx.compose.material3.AlertDialog
import androidx.compose.material3.CircularProgressIndicator
import androidx.compose.material3.DropdownMenu
import androidx.compose.material3.DropdownMenuItem
import androidx.compose.material3.IconButton
import androidx.compose.material3.MaterialTheme
import androidx.compose.material3.OutlinedTextField
import androidx.compose.material3.Surface
import androidx.compose.material3.Text
import androidx.compose.material3.TextButton
import androidx.compose.runtime.Composable
import androidx.compose.runtime.DisposableEffect
import androidx.compose.runtime.Immutable
import androidx.compose.runtime.LaunchedEffect
import androidx.compose.runtime.getValue
import androidx.compose.runtime.mutableStateOf
import androidx.compose.runtime.remember
import androidx.compose.runtime.rememberCoroutineScope
import androidx.compose.runtime.saveable.rememberSaveable
import androidx.compose.runtime.setValue
import androidx.compose.ui.Alignment
import androidx.compose.ui.Modifier
import androidx.compose.ui.draw.clip
import androidx.compose.ui.platform.ClipEntry
import androidx.compose.ui.platform.LocalClipboard
import androidx.compose.ui.platform.LocalContext
import androidx.compose.ui.res.stringResource
import androidx.compose.ui.semantics.contentDescription
import androidx.compose.ui.semantics.semantics
import androidx.compose.ui.text.font.FontWeight
import androidx.compose.ui.text.style.TextAlign
import androidx.compose.ui.text.style.TextOverflow
import androidx.compose.ui.unit.dp
import androidx.lifecycle.compose.collectAsStateWithLifecycle
import androidx.lifecycle.viewmodel.compose.viewModel
import dev.kepik.mobile.R
import dev.kepik.mobile.data.AttachmentItem
import dev.kepik.mobile.data.AttachmentPreviewResult
import dev.kepik.mobile.data.AttachmentUploadMessages
import dev.kepik.mobile.data.CapabilitiesSnapshot
import dev.kepik.mobile.data.ConnectionState
import dev.kepik.mobile.data.KepikApi
import dev.kepik.mobile.data.ModelsCatalog
import dev.kepik.mobile.data.PendingUpload
import dev.kepik.mobile.data.ModelOverrideResult
import dev.kepik.mobile.data.ProviderStatusSnapshot
import dev.kepik.mobile.data.SubagentItem
import dev.kepik.mobile.data.formatContextPercent
import dev.kepik.mobile.ui.components.KepikIcons
import dev.kepik.mobile.ui.components.KepikSymbol
import dev.kepik.mobile.ui.components.KepikWelcomeMascot
import dev.kepik.mobile.ui.session.SessionMessages
import dev.kepik.mobile.ui.session.SessionUiState
import dev.kepik.mobile.ui.session.SessionViewModel
import dev.kepik.mobile.ui.session.TranscriptEntry
import dev.kepik.mobile.ui.session.TranscriptItem
import dev.kepik.mobile.ui.session.groupTranscriptEntries
import dev.kepik.mobile.ui.session.stableId
import dev.kepik.mobile.ui.sessions.isManagedConversationPath
import dev.kepik.mobile.ui.sessions.projectName
import dev.kepik.mobile.ui.theme.KepikMotion
import dev.kepik.mobile.ui.theme.rememberReducedMotion
import kotlinx.coroutines.launch

@Immutable
data class WorkspaceTopCallbacks(
  val onOpenDrawer: () -> Unit,
  val onNewConversation: () -> Unit,
  val onOpenSettings: () -> Unit,
  val onReconnect: () -> Unit,
)

@Immutable
data class WorkspaceSessionActions(
  val onDraftChange: (String) -> Unit = {},
  val onSend: () -> Unit = {},
  val onStop: () -> Unit = {},
  val onApprove: (String) -> Unit = {},
  val onApproveDecision: (String, String) -> Unit = { gateId, _ -> onApprove(gateId) },
  val onDeny: (String) -> Unit = {},
  val onAnswer: (String, String) -> Unit = { _, _ -> },
  val onDismissAsk: (String) -> Unit = onDeny,
  val onRefresh: () -> Unit = {},
  val onLoadEarlier: () -> Unit = {},
  val onCopySessionId: () -> Unit = {},
  val onTogglePlan: () -> Unit = {},
  val onEditQueued: (String, String) -> Unit = { _, _ -> },
  val onCancelQueued: (String) -> Unit = {},
  val onEditTurn: (String, String) -> Unit = { _, _ -> },
  val onForkTurn: (String) -> Unit = {},
  val onOverrideRefusal: (String?) -> Unit = {},
  val onDismissComposerError: () -> Unit = {},
  val onLoadModelsAndSettings: () -> Unit = {},
  val onSelectModel: (String) -> Unit = {},
  val onSelectReasoning: (String) -> Unit = {},
  val onSelectPermissionMode: (String) -> Unit = {},
  val onUploadAttachments: (List<PendingUpload>) -> Unit = {},
  val onRemoveAttachment: (String) -> Unit = {},
  val onLoadAttachmentPreview: (suspend (String) -> AttachmentPreviewResult?)? = null,
  val onLoadProvidersAndCapabilities: () -> Unit = {},
  val onSwitchProviderModel: (String, String) -> Unit = { _, model -> onSelectModel(model) },
  val onResumeTurn: () -> Unit = {},
  val onArmOperatorNote: (String?) -> Unit = {},
  val onCancelOperatorNote: () -> Unit = {},
  val onSetGlobalPermissions: ((Boolean?, Boolean?) -> Unit)? = null,
  val onSwitchToFullAccess: () -> Unit = { onSelectPermissionMode("full_access") },
  val onReportProblem: () -> Unit = {},
  val onModelFactsChanged: (ModelOverrideResult) -> Unit = {},
)

// ---------------------------------------------------------------------------
// Welcome Workspace
// ---------------------------------------------------------------------------

@Composable
fun WelcomeWorkspace(
  selectedFolder: String?,
  knownProjects: List<String>,
  selectedModel: String?,
  modelsCatalog: ModelsCatalog?,
  permissionMode: String,
  connection: ConnectionState,
  hasBackgroundActivity: Boolean,
  draft: String,
  sending: Boolean,
  errorMessage: String?,
  onDraftChange: (String) -> Unit,
  onSend: () -> Unit,
  onSelectFolder: (String?) -> Unit,
  onSelectModel: (String) -> Unit,
  onSelectPermissionMode: (String) -> Unit,
  onLoadModels: () -> Unit,
  topCallbacks: WorkspaceTopCallbacks,
  modifier: Modifier = Modifier,
  loadingLegacyModels: Boolean = false,
  client: KepikApi? = null,
  selectedProvider: String? = null,
  providerStatus: ProviderStatusSnapshot? = null,
  capabilities: CapabilitiesSnapshot? = null,
  attachments: List<AttachmentItem> = emptyList(),
  uploadingAttachments: Boolean = false,
  onUploadAttachments: (List<PendingUpload>) -> Unit = {},
  onRemoveAttachment: (String) -> Unit = {},
  onSelectProviderModel: (String, String) -> Unit = { _, model -> onSelectModel(model) },
  onProviderStatusUpdated: (ProviderStatusSnapshot) -> Unit = {},
) {
  val colors = MaterialTheme.colorScheme
  val context = LocalContext.current
  val reducedMotion = rememberReducedMotion()
  var showModelSheet by rememberSaveable { mutableStateOf(false) }
  var showPlusSheet by rememberSaveable { mutableStateOf(false) }
  var previewAttachment by remember { mutableStateOf<AttachmentItem?>(null) }

  val photoPickerLauncher =
    rememberLauncherForActivityResult(
      contract = ActivityResultContracts.PickMultipleVisualMedia(),
    ) { uris ->
      if (uris.isEmpty()) return@rememberLauncherForActivityResult
      onUploadAttachments(pendingUploads(context, uris))
    }

  val filePickerLauncher =
    rememberLauncherForActivityResult(
      contract = ActivityResultContracts.OpenMultipleDocuments(),
    ) { uris ->
      if (uris.isEmpty()) return@rememberLauncherForActivityResult
      onUploadAttachments(pendingUploads(context, uris))
    }

  val resolvedModel =
    selectedModel?.takeIf { it.isNotBlank() }
      ?: modelsCatalog?.current?.takeIf { it.isNotBlank() }
      ?: providerStatus?.defaultModel?.takeIf { it.isNotBlank() }

  val hasExplicitFolder =
    !selectedFolder.isNullOrBlank() && !isManagedConversationPath(selectedFolder)

  if (showModelSheet) {
    LaunchedEffect(Unit) { onLoadModels() }
    if (client != null) {
      ProviderModelPickerSheet(
        client = client,
        currentModel = resolvedModel,
        currentProvider = selectedProvider,
        legacyModels = modelsCatalog,
        loadingLegacyModels = loadingLegacyModels,
        onSelectLegacyModel = onSelectModel,
        initialStatus = providerStatus,
        reasoning = null,
        connected = connection == ConnectionState.Connected,
        busy = sending,
        onSelectProviderModel = onSelectProviderModel,
        onSelectReasoning = {},
        onStatusUpdated = onProviderStatusUpdated,
        onDismiss = { showModelSheet = false },
        onReloadLegacyModels = onLoadModels,
      )
    } else {
      ModelReasoningSheet(
        currentModel = resolvedModel,
        modelsCatalog = modelsCatalog,
        loadingModels = loadingLegacyModels,
        reasoning = null,
        connected = connection == ConnectionState.Connected,
        busy = sending,
        onSelectModel = onSelectModel,
        onSelectReasoning = {},
        onDismiss = { showModelSheet = false },
      )
    }
  }

  if (showPlusSheet) {
    WorkspacePlusSheet(
      selectedFolder = selectedFolder,
      knownProjects = knownProjects,
      permissionMode = permissionMode,
      canChangeFolder = true,
      connected = connection == ConnectionState.Connected,
      busy = sending || uploadingAttachments,
      onSelectFolder = onSelectFolder,
      onSelectPermissionMode = onSelectPermissionMode,
      onPickPhotos = {
        photoPickerLauncher.launch(
          PickVisualMediaRequest(ActivityResultContracts.PickVisualMedia.ImageOnly),
        )
      },
      onPickFiles = {
        filePickerLauncher.launch(arrayOf("*/*"))
      },
      capabilities = capabilities,
      onDismiss = { showPlusSheet = false },
    )
  }

  previewAttachment?.let { att ->
    AttachmentPreviewDialog(
      attachment = att,
      loadedPreview = null,
      loading = false,
      onDismiss = { previewAttachment = null },
    )
  }

  Column(
    modifier =
      modifier
        .fillMaxSize()
        .background(colors.surface)
        .imePadding(),
  ) {
    WorkspaceTopBar(
      title = null,
      hasBackgroundActivity = hasBackgroundActivity,
      isActiveSession = false,
      onOpenDrawer = topCallbacks.onOpenDrawer,
      onNewConversation = topCallbacks.onNewConversation,
      onOpenSettings = topCallbacks.onOpenSettings,
    )

    ConnectionStrip(
      connection = connection,
      reducedMotion = reducedMotion,
      onReconnect = topCallbacks.onReconnect,
    )

    Box(
      modifier = Modifier.weight(1f).fillMaxWidth(),
      contentAlignment = Alignment.Center,
    ) {
      Column(
        modifier = Modifier.fillMaxWidth().padding(horizontal = 28.dp),
        horizontalAlignment = Alignment.CenterHorizontally,
      ) {
        KepikWelcomeMascot(size = 136.dp)

        Spacer(modifier = Modifier.height(20.dp))

        if (hasExplicitFolder) {
          Text(
            text = stringResource(R.string.welcome_working_in),
            style = MaterialTheme.typography.titleSmall,
            color = colors.onSurfaceVariant,
          )
          Spacer(modifier = Modifier.height(4.dp))
          Text(
            text = projectName(selectedFolder),
            style = MaterialTheme.typography.headlineLarge,
            color = colors.primary,
            textAlign = TextAlign.Center,
            maxLines = 2,
            overflow = TextOverflow.Ellipsis,
          )
        } else {
          Text(
            text = stringResource(R.string.welcome_headline),
            style = MaterialTheme.typography.headlineMedium,
            color = colors.primary,
            textAlign = TextAlign.Center,
          )
        }
      }
    }

    if (!errorMessage.isNullOrBlank()) {
      InlineErrorNotice(
        message = errorMessage,
        modifier = Modifier.padding(horizontal = 16.dp, vertical = 4.dp),
      )
    }

    KepikComposer(
      draft = draft,
      onDraftChange = onDraftChange,
      onSend = onSend,
      onStop = {},
      selectedFolder = selectedFolder,
      permissionMode = permissionMode,
      selectedModel = resolvedModel,
      running = false,
      sending = sending,
      connected = connection == ConnectionState.Connected,
      reducedMotion = reducedMotion,
      attachments = attachments,
      uploadingAttachments = uploadingAttachments,
      onRemoveAttachment = onRemoveAttachment,
      onPreviewAttachment = { previewAttachment = it },
      onOpenPlusSheet = { showPlusSheet = true },
      onOpenModelSheet = { showModelSheet = true },
      modifier =
        Modifier.navigationBarsPadding()
          .padding(horizontal = 12.dp, vertical = 10.dp),
    )
  }
}

// ---------------------------------------------------------------------------
// Active Session Workspace
// ---------------------------------------------------------------------------

@Composable
fun ActiveSessionWorkspace(
  sessionId: String,
  client: KepikApi,
  knownProjects: List<String>,
  hasBackgroundActivity: Boolean,
  topCallbacks: WorkspaceTopCallbacks,
  onOpenSession: (String) -> Unit,
  active: Boolean = true,
  modifier: Modifier = Modifier,
) {
  val context = LocalContext.current
  val viewModel: SessionViewModel =
    viewModel(key = "session:$sessionId") {
      SessionViewModel(client, sessionId, messages = SessionMessages.fromContext(context))
    }
  val state by viewModel.state.collectAsStateWithLifecycle()
  DisposableEffect(viewModel, active) {
    viewModel.setActive(active)
    onDispose { viewModel.setActive(false) }
  }
  val clipboard = LocalClipboard.current
  val scope = rememberCoroutineScope()

  LaunchedEffect(state.connected) {
    if (state.connected) {
      viewModel.loadProvidersAndCapabilities()
    }
  }

  val actions =
    remember(viewModel, sessionId, onOpenSession, context) {
      WorkspaceSessionActions(
        onDraftChange = viewModel::updateDraft,
        onSend = viewModel::send,
        onStop = viewModel::interrupt,
        onApprove = viewModel::approve,
        onApproveDecision = viewModel::approve,
        onDeny = viewModel::deny,
        onAnswer = viewModel::answer,
        onDismissAsk = viewModel::dismissAsk,
        onRefresh = viewModel::refresh,
        onLoadEarlier = viewModel::loadEarlier,
        onCopySessionId = {
          scope.launch {
            clipboard.setClipEntry(
              ClipEntry(ClipData.newPlainText(workspaceLocalizedText("Session ID", "Identifiant de la session"), sessionId)),
            )
          }
        },
        onTogglePlan = viewModel::togglePlanExpanded,
        onEditQueued = viewModel::editQueued,
        onCancelQueued = viewModel::cancelQueued,
        onEditTurn = viewModel::editTurn,
        onForkTurn = { turnId ->
          scope.launch {
            viewModel.forkAtTurn(turnId)?.let { forked -> onOpenSession(forked.sessionId) }
          }
        },
        onOverrideRefusal = viewModel::overrideRefusal,
        onDismissComposerError = viewModel::dismissComposerError,
        onLoadModelsAndSettings = viewModel::loadModelsAndSettings,
        onSelectModel = viewModel::selectModel,
        onSelectReasoning = viewModel::selectReasoning,
        onSelectPermissionMode = viewModel::selectPermissionMode,
        onUploadAttachments = { files ->
          viewModel.uploadAndStageAttachments(files, AttachmentUploadMessages.fromContext(context))
        },
        onRemoveAttachment = viewModel::removePendingAttachment,
        onLoadAttachmentPreview = { relPath -> viewModel.loadAttachmentPreview(relPath) },
        onLoadProvidersAndCapabilities = viewModel::loadProvidersAndCapabilities,
        onSwitchProviderModel = viewModel::switchProviderModel,
        onModelFactsChanged = viewModel::onModelFactsChanged,
        onResumeTurn = viewModel::resumeTurn,
        onArmOperatorNote = viewModel::armOperatorNote,
        onCancelOperatorNote = viewModel::cancelOperatorNote,
        onSetGlobalPermissions = { allowNetwork, allowOutside ->
          viewModel.setGlobalPermissions(
            allowNetworkInAuto = allowNetwork,
            allowReadOutsideProject = allowOutside,
          )
        },
        onSwitchToFullAccess = { viewModel.selectPermissionMode("full_access") },
        onReportProblem = {
          viewModel.reportProblem { issueUrl ->
            if (issueUrl.isNotBlank()) {
              val intent = Intent(Intent.ACTION_VIEW, Uri.parse(issueUrl))
              runCatching { context.startActivity(intent) }
            }
          }
        },
      )
    }

  ActiveSessionWorkspaceContent(
    state = state,
    knownProjects = knownProjects,
    hasBackgroundActivity = hasBackgroundActivity,
    topCallbacks = topCallbacks,
    actions = actions,
    client = client,
    modifier = modifier,
  )
}

@Composable
fun ActiveSessionWorkspaceContent(
  state: SessionUiState,
  knownProjects: List<String>,
  hasBackgroundActivity: Boolean,
  topCallbacks: WorkspaceTopCallbacks,
  actions: WorkspaceSessionActions,
  modifier: Modifier = Modifier,
  client: KepikApi? = null,
) {
  val colors = MaterialTheme.colorScheme
  val context = LocalContext.current
  val reducedMotion = rememberReducedMotion()
  val listState = rememberLazyListState()
  val clipboard = LocalClipboard.current
  val scope = rememberCoroutineScope()

  var showModelSheet by rememberSaveable { mutableStateOf(false) }
  var showPlusSheet by rememberSaveable { mutableStateOf(false) }
  var actionTarget by remember { mutableStateOf<MessageActionTarget?>(null) }
  var editingTurn by remember { mutableStateOf<Pair<String, String>?>(null) }
  var selectedSubagent by remember(state.sessionId) { mutableStateOf<SubagentItem?>(null) }
  var statusOverride by remember(state.providerStatus) { mutableStateOf(state.providerStatus) }

  var previewTarget by remember { mutableStateOf<AttachmentItem?>(null) }

  fun openAttachmentPreview(attachment: AttachmentItem) {
    previewTarget = attachment
  }

  val photoPickerLauncher =
    rememberLauncherForActivityResult(
      contract = ActivityResultContracts.PickMultipleVisualMedia(),
    ) { uris ->
      if (uris.isEmpty()) return@rememberLauncherForActivityResult
      actions.onUploadAttachments(pendingUploads(context, uris))
    }

  val filePickerLauncher =
    rememberLauncherForActivityResult(
      contract = ActivityResultContracts.OpenMultipleDocuments(),
    ) { uris ->
      if (uris.isEmpty()) return@rememberLauncherForActivityResult
      actions.onUploadAttachments(pendingUploads(context, uris))
    }

  val currentModel =
    state.modelsCatalog?.current?.takeIf { it.isNotBlank() }
      ?: state.transcript.model

  val contextLabel =
    state.transcript.context?.percent?.let { pct ->
      "${stringResource(R.string.context_usage_label)} · ${formatContextPercent(pct)}"
    }

  val permissionMode = state.transcript.permissions?.mode ?: "ask"
  val isFullAccess =
    permissionMode.trim().lowercase() in setOf("full_access", "full_auto")

  if (showModelSheet) {
    LaunchedEffect(Unit) {
      actions.onLoadModelsAndSettings()
      actions.onLoadProvidersAndCapabilities()
    }
    if (client != null) {
      ProviderModelPickerSheet(
        client = client,
        currentModel = currentModel,
        currentProvider = state.transcript.provider,
        legacyModels = state.modelsCatalog,
        loadingLegacyModels = state.loadingModels,
        onSelectLegacyModel = actions.onSelectModel,
        initialStatus = statusOverride ?: state.providerStatus,
        reasoning = state.transcript.reasoning,
        connected = state.connected,
        busy = state.actionBusy,
        onSelectProviderModel = actions.onSwitchProviderModel,
        onSelectReasoning = actions.onSelectReasoning,
        onStatusUpdated = { updated -> statusOverride = updated },
        onDismiss = { showModelSheet = false },
        onReloadLegacyModels = actions.onLoadModelsAndSettings,
        onModelFactsChanged = actions.onModelFactsChanged,
        sessionId = state.sessionId,
      )
    } else {
      ModelReasoningSheet(
        currentModel = currentModel,
        modelsCatalog = state.modelsCatalog,
        loadingModels = state.loadingModels,
        reasoning = state.transcript.reasoning,
        connected = state.connected,
        busy = state.actionBusy,
        onSelectModel = actions.onSelectModel,
        onSelectReasoning = actions.onSelectReasoning,
        onDismiss = { showModelSheet = false },
      )
    }
  }

  if (showPlusSheet) {
    LaunchedEffect(Unit) {
      actions.onLoadModelsAndSettings()
      actions.onLoadProvidersAndCapabilities()
    }
    val allowNetwork =
      state.globalPermissions?.allowNetworkInAuto
        ?: state.transcript.permissions?.allowNetworkInAuto
    val allowOutside =
      state.globalPermissions?.allowReadOutsideProject
        ?: state.transcript.permissions?.allowReadOutsideProject
    WorkspacePlusSheet(
      selectedFolder = state.transcript.cwd,
      knownProjects = knownProjects,
      permissionMode = permissionMode,
      canChangeFolder = false,
      contextUsage = state.transcript.context,
      sessionId = state.sessionId,
      connected = state.connected,
      busy = state.actionBusy || state.uploadingAttachments,
      onSelectFolder = {},
      onSelectPermissionMode = actions.onSelectPermissionMode,
      onCopySessionId = actions.onCopySessionId,
      onPickPhotos = {
        photoPickerLauncher.launch(
          PickVisualMediaRequest(ActivityResultContracts.PickVisualMedia.ImageOnly),
        )
      },
      onPickFiles = {
        filePickerLauncher.launch(arrayOf("*/*"))
      },
      capabilities = state.capabilities,
      allowNetworkInAuto = allowNetwork,
      allowReadOutsideProject = allowOutside,
      onToggleAllowNetworkInAuto =
        actions.onSetGlobalPermissions?.let { setter ->
          { checked -> setter(checked, null) }
        },
      onToggleAllowReadOutsideProject =
        actions.onSetGlobalPermissions?.let { setter ->
          { checked -> setter(null, checked) }
        },
      onDismiss = { showPlusSheet = false },
    )
  }

  actionTarget?.let { target ->
    val isLatestClosed =
      target is MessageActionTarget.AssistantMessage &&
        !state.transcript.running &&
        state.transcript.latestClosedTurnId != null &&
        target.item.turnId == state.transcript.latestClosedTurnId
    MessageActionsSheet(
      target = target,
      connected = state.connected,
      actionBusy = state.actionBusy,
      isLatestClosedAssistantTurn = isLatestClosed,
      onCopy = { text ->
        scope.launch {
          clipboard.setClipEntry(ClipEntry(ClipData.newPlainText("Message", text)))
        }
      },
      onEditTurn = { turnId, currentText ->
        editingTurn = turnId to currentText
      },
      onForkTurn = actions.onForkTurn,
      onOverrideRefusal = actions.onOverrideRefusal,
      onArmOperatorNote = actions.onArmOperatorNote,
      onDismiss = { actionTarget = null },
    )
  }

  editingTurn?.let { (turnId, initialText) ->
    EditTurnDialog(
      initialText = initialText,
      onDismiss = { editingTurn = null },
      onConfirm = { updated ->
        editingTurn = null
        actions.onEditTurn(turnId, updated)
      },
    )
  }

  previewTarget?.let { att ->
    val needsRemotePreview =
      state.connected &&
        att.previewBase64 == null &&
        !att.relativePath.isNullOrBlank() &&
        actions.onLoadAttachmentPreview != null
    var loadedPreview by remember(att) { mutableStateOf<AttachmentPreviewResult?>(null) }
    var loadingPreview by remember(att) { mutableStateOf(needsRemotePreview) }
    LaunchedEffect(att, state.connected) {
      val path = att.relativePath?.takeIf { it.isNotBlank() } ?: run {
        loadingPreview = false
        return@LaunchedEffect
      }
      val loader = actions.onLoadAttachmentPreview ?: run {
        loadingPreview = false
        return@LaunchedEffect
      }
      if (!state.connected || att.previewBase64 != null) {
        loadingPreview = false
        return@LaunchedEffect
      }
      loadingPreview = true
      try {
        loadedPreview = loader(path)
      } finally {
        loadingPreview = false
      }
    }
    AttachmentPreviewDialog(
      attachment = att,
      loadedPreview = loadedPreview,
      loading = loadingPreview,
      onDismiss = { previewTarget = null },
    )
  }

  selectedSubagent?.let { selected ->
    if (client != null) {
      val agent = state.transcript.subagents.firstOrNull {
        it.handle == selected.handle && it.childSessionId == selected.childSessionId
      } ?: selected
      SubagentThreadSheet(
        client = client,
        parentSessionId = state.sessionId,
        subagent = agent,
        onDismiss = { selectedSubagent = null },
      )
    }
  }

  Column(
    modifier =
      modifier
        .fillMaxSize()
        .background(colors.surface)
        .imePadding(),
  ) {
    WorkspaceTopBar(
      title = state.transcript.title?.takeIf { it.isNotBlank() },
      hasBackgroundActivity = hasBackgroundActivity,
      isActiveSession = true,
      onOpenDrawer = topCallbacks.onOpenDrawer,
      onNewConversation = topCallbacks.onNewConversation,
      onOpenSettings = topCallbacks.onOpenSettings,
      onCopySessionId = actions.onCopySessionId,
      contextLabel = contextLabel,
      onRefresh = actions.onRefresh,
      refreshEnabled = state.connected,
    )

    ConnectionStrip(
      connection = state.connection,
      reducedMotion = reducedMotion,
      onReconnect = topCallbacks.onReconnect,
    )

    SessionTranscriptViewport(
      state = state,
      listState = listState,
      reducedMotion = reducedMotion,
      actions = actions,
      onOpenMessageActions = { target -> actionTarget = target },
      onPreviewAttachment = ::openAttachmentPreview,
      onSelectSubagent = { selectedSubagent = it },
      modifier = Modifier.weight(1f).fillMaxWidth(),
    )

    val inlineError = state.composerError ?: state.attachError
    val hasDockContent =
      !state.transcript.plan.isEmpty ||
        state.transcript.queuedItems.isNotEmpty() ||
        state.transcript.pendingGates.isNotEmpty() ||
        !inlineError.isNullOrBlank()

    if (hasDockContent) {
      Column(
        modifier =
          Modifier.fillMaxWidth()
            .padding(horizontal = 12.dp, vertical = 4.dp),
        verticalArrangement = Arrangement.spacedBy(8.dp),
      ) {
        PlanBar(
          plan = state.transcript.plan,
          expanded = state.planExpanded,
          reducedMotion = reducedMotion,
          onToggleExpanded = actions.onTogglePlan,
        )

        QueuedItemsStrip(
          items = state.transcript.queuedItems,
          onEdit = actions.onEditQueued,
          onCancel = actions.onCancelQueued,
        )

        GateDock(
          gates = state.transcript.pendingGates,
          gateBusy = state.gateBusy,
          connected = state.connected,
          onApproveDecision = actions.onApproveDecision,
          onDeny = actions.onDeny,
          onAnswer = actions.onAnswer,
          onDismissAsk = actions.onDismissAsk,
          onSwitchToFullAccess = if (!isFullAccess) actions.onSwitchToFullAccess else null,
        )

        if (!inlineError.isNullOrBlank()) {
          InlineErrorNotice(
            message = inlineError,
            modifier = Modifier.padding(horizontal = 4.dp),
          )
        }
      }
    }

    KepikComposer(
      draft = state.draft,
      onDraftChange = actions.onDraftChange,
      onSend = actions.onSend,
      onStop = actions.onStop,
      selectedFolder = state.transcript.cwd,
      permissionMode = permissionMode,
      selectedModel = currentModel,
      running = state.transcript.running,
      sending = state.sending,
      interrupting = state.interrupting,
      connected = state.connected,
      loading = state.loading,
      reducedMotion = reducedMotion,
      attachments = state.pendingAttachments,
      uploadingAttachments = state.uploadingAttachments,
      onRemoveAttachment = actions.onRemoveAttachment,
      onPreviewAttachment = ::openAttachmentPreview,
      inputs = state.transcript.composerInputs,
      canResumeTurn = state.transcript.canResumeTurn,
      onResumeTurn = actions.onResumeTurn,
      operatorNoteArmed = state.operatorNoteArmed,
      onCancelOperatorNote = actions.onCancelOperatorNote,
      onOpenPlusSheet = { showPlusSheet = true },
      onOpenModelSheet = { showModelSheet = true },
      modifier =
        Modifier.navigationBarsPadding()
          .padding(horizontal = 12.dp, vertical = 10.dp),
    )
  }
}

// ---------------------------------------------------------------------------
// Shared Top Bar, Connection Strip, Transcript Viewport & Dialogs
// ---------------------------------------------------------------------------

@Composable
private fun WorkspaceTopBar(
  title: String?,
  hasBackgroundActivity: Boolean,
  isActiveSession: Boolean,
  onOpenDrawer: () -> Unit,
  onNewConversation: () -> Unit,
  onOpenSettings: () -> Unit,
  onCopySessionId: (() -> Unit)? = null,
  contextLabel: String? = null,
  onRefresh: (() -> Unit)? = null,
  refreshEnabled: Boolean = true,
) {
  val colors = MaterialTheme.colorScheme
  val drawerDesc = stringResource(R.string.drawer_open)
  val newChatDesc = stringResource(R.string.drawer_new_chat)
  val settingsDesc = stringResource(R.string.settings_title)
  val moreDesc = stringResource(R.string.action_more)
  var menuExpanded by remember { mutableStateOf(false) }

  Row(
    modifier =
      Modifier.fillMaxWidth()
        .background(colors.surface)
        .statusBarsPadding()
        .height(56.dp)
        .padding(horizontal = 6.dp),
    verticalAlignment = Alignment.CenterVertically,
  ) {
    IconButton(
      onClick = onOpenDrawer,
      modifier = Modifier.size(48.dp).semantics { contentDescription = drawerDesc },
    ) {
      Box(modifier = Modifier.size(24.dp)) {
        KepikSymbol(
          glyph = KepikIcons.MENU,
          contentDescription = null,
          size = 22.dp,
          tint = colors.onSurface,
          modifier = Modifier.align(Alignment.Center),
        )
        if (hasBackgroundActivity) {
          Box(
            modifier =
              Modifier.size(7.dp)
                .align(Alignment.TopEnd)
                .background(colors.primary, CircleShape)
          )
        }
      }
    }

    Box(
      modifier = Modifier.weight(1f).padding(horizontal = 8.dp),
      contentAlignment = Alignment.Center,
    ) {
      val headerTitle = title?.takeIf { it.isNotBlank() } ?: stringResource(R.string.app_name)
      Text(
        text = headerTitle,
        style =
          MaterialTheme.typography.titleMedium.copy(
            fontWeight = if (title.isNullOrBlank()) FontWeight.SemiBold else FontWeight.Medium,
          ),
        color = colors.onSurface,
        maxLines = 1,
        overflow = TextOverflow.Ellipsis,
      )
    }

    if (isActiveSession) {
      Row(verticalAlignment = Alignment.CenterVertically) {
        IconButton(
          onClick = onNewConversation,
          modifier = Modifier.size(44.dp).semantics { contentDescription = newChatDesc },
        ) {
          KepikSymbol(
            glyph = KepikIcons.NOTE_PENCIL,
            contentDescription = null,
            size = 20.dp,
            tint = colors.onSurface,
          )
        }

        Box {
          IconButton(
            onClick = { menuExpanded = true },
            modifier = Modifier.size(44.dp).semantics { contentDescription = moreDesc },
          ) {
            KepikSymbol(
              glyph = KepikIcons.DOTS_THREE,
              contentDescription = null,
              size = 20.dp,
              tint = colors.onSurfaceVariant,
            )
          }

          DropdownMenu(
            expanded = menuExpanded,
            onDismissRequest = { menuExpanded = false },
          ) {
            onCopySessionId?.let { copyId ->
              DropdownMenuItem(
                text = { Text(stringResource(R.string.session_copy_id)) },
                leadingIcon = {
                  KepikSymbol(
                    glyph = KepikIcons.COPY,
                    contentDescription = null,
                    size = 18.dp,
                  )
                },
                onClick = {
                  menuExpanded = false
                  copyId()
                },
              )
            }
            if (contextLabel != null) {
              DropdownMenuItem(
                text = { Text(contextLabel) },
                leadingIcon = {
                  KepikSymbol(
                    glyph = KepikIcons.INFO,
                    contentDescription = null,
                    size = 18.dp,
                  )
                },
                enabled = false,
                onClick = { menuExpanded = false },
              )
            }
            onRefresh?.let { refresh ->
              DropdownMenuItem(
                text = { Text(stringResource(R.string.action_refresh)) },
                leadingIcon = {
                  KepikSymbol(
                    glyph = KepikIcons.ARROW_CLOCKWISE,
                    contentDescription = null,
                    size = 18.dp,
                  )
                },
                enabled = refreshEnabled,
                onClick = {
                  menuExpanded = false
                  refresh()
                },
              )
            }
            DropdownMenuItem(
              text = { Text(stringResource(R.string.settings_title)) },
              leadingIcon = {
                KepikSymbol(
                  glyph = KepikIcons.GEAR,
                  contentDescription = null,
                  size = 18.dp,
                )
              },
              onClick = {
                menuExpanded = false
                onOpenSettings()
              },
            )
          }
        }
      }
    } else {
      IconButton(
        onClick = onOpenSettings,
        modifier = Modifier.size(48.dp).semantics { contentDescription = settingsDesc },
      ) {
        KepikSymbol(
          glyph = KepikIcons.GEAR,
          contentDescription = null,
          size = 20.dp,
          tint = colors.onSurfaceVariant,
        )
      }
    }
  }
}

@Composable
private fun ConnectionStrip(
  connection: ConnectionState,
  reducedMotion: Boolean,
  onReconnect: () -> Unit,
) {
  val colors = MaterialTheme.colorScheme
  val disconnected = connection != ConnectionState.Connected
  AnimatedVisibility(
    visible = disconnected,
    enter =
      if (reducedMotion) EnterTransition.None
      else expandVertically(KepikMotion.defaultSpatial()) + fadeIn(KepikMotion.fastEffects()),
    exit =
      if (reducedMotion) ExitTransition.None
      else shrinkVertically(KepikMotion.fastSpatial()) + fadeOut(KepikMotion.fastEffects()),
  ) {
    val statusText =
      when (connection) {
        ConnectionState.Connecting -> stringResource(R.string.connection_connecting)
        ConnectionState.Reconnecting -> stringResource(R.string.connection_reconnecting)
        ConnectionState.Failed -> stringResource(R.string.connection_failed)
        ConnectionState.Idle -> stringResource(R.string.connection_idle)
        ConnectionState.Connected -> ""
      }

    Surface(
      shape = RoundedCornerShape(14.dp),
      color = colors.surfaceContainerHigh,
      contentColor = colors.onSurface,
      modifier = Modifier.fillMaxWidth().padding(horizontal = 16.dp, vertical = 4.dp),
    ) {
      Row(
        modifier = Modifier.fillMaxWidth().padding(start = 14.dp, end = 6.dp, top = 4.dp, bottom = 4.dp),
        verticalAlignment = Alignment.CenterVertically,
        horizontalArrangement = Arrangement.spacedBy(10.dp),
      ) {
        KepikSymbol(
          glyph = KepikIcons.CLOUD_SLASH,
          contentDescription = null,
          size = 18.dp,
          tint =
            if (connection == ConnectionState.Failed) colors.error
            else colors.onSurfaceVariant,
        )
        Text(
          text = statusText,
          style = MaterialTheme.typography.bodySmall,
          color = colors.onSurface,
          modifier = Modifier.weight(1f),
        )
        TextButton(
          onClick = onReconnect,
          enabled = connection != ConnectionState.Connecting,
        ) {
          Text(stringResource(R.string.settings_reconnect))
        }
      }
    }
  }
}

@Composable
private fun SessionTranscriptViewport(
  state: SessionUiState,
  listState: LazyListState,
  reducedMotion: Boolean,
  actions: WorkspaceSessionActions,
  onOpenMessageActions: (MessageActionTarget) -> Unit,
  onPreviewAttachment: (AttachmentItem) -> Unit = {},
  onSelectSubagent: (SubagentItem) -> Unit = {},
  modifier: Modifier = Modifier,
) {
  val colors = MaterialTheme.colorScheme
  val scope = rememberCoroutineScope()
  val items = state.transcript.items
  val entries =
    remember(items) {
      groupTranscriptEntries(items).filterNot { entry ->
        entry is TranscriptEntry.Single && entry.item is TranscriptItem.Gate
      }
    }
  val latestAssistantId =
    remember(items) {
      (items.lastOrNull { it is TranscriptItem.Assistant } as? TranscriptItem.Assistant)?.id
    }
  val lastErrorNoticeId =
    remember(items) {
      (items.lastOrNull { it is TranscriptItem.Notice && it.error } as? TranscriptItem.Notice)?.id
    }
  val hasSubagents = state.transcript.subagents.isNotEmpty()
  val retry = state.transcript.providerRetry
  val empty = entries.isEmpty() && !hasSubagents && retry == null

  val reasoningDisplay = LocalReasoningDisplay.current
  val last = items.lastOrNull()
  val follow =
    rememberTranscriptFollow(
      listState = listState,
      rows =
        entries.size + (if (hasSubagents) 1 else 0) + (if (retry != null) 1 else 0) +
          (if (state.hasEarlier && !empty) 1 else 0),
      streamedLength =
        streamedLength(last, last?.let { reasoningDisplay.folds.choice(it.stableId()) }, reasoningDisplay.view),
      reducedMotion = reducedMotion,
    )
  val showJumpPill = !follow.atEnd && entries.isNotEmpty()
  Column(modifier = modifier, horizontalAlignment = Alignment.CenterHorizontally) {
    when {
      state.loading && empty -> {
        Box(
          modifier = Modifier.fillMaxSize(),
          contentAlignment = Alignment.Center,
        ) {
          CircularProgressIndicator(
            modifier = Modifier.size(28.dp),
            strokeWidth = 2.5.dp,
            color = colors.primary,
          )
        }
      }
      empty -> {
        Box(
          modifier = Modifier.fillMaxSize().padding(horizontal = 32.dp),
          contentAlignment = Alignment.Center,
        ) {
          Column(
            horizontalAlignment = Alignment.CenterHorizontally,
            verticalArrangement = Arrangement.spacedBy(10.dp),
          ) {
            KepikWelcomeMascot(size = 88.dp)
            Text(
              text = stringResource(R.string.session_empty_title),
              style = MaterialTheme.typography.titleMedium,
              color = colors.onSurface,
              textAlign = TextAlign.Center,
            )
            Text(
              text = stringResource(R.string.session_empty_body),
              style = MaterialTheme.typography.bodyMedium,
              color = colors.onSurfaceVariant,
              textAlign = TextAlign.Center,
            )
          }
        }
      }
      else -> {
        LazyColumn(
          state = listState,
          modifier = Modifier.weight(1f).widthIn(max = 680.dp).fillMaxWidth(),
          contentPadding = PaddingValues(horizontal = 16.dp, vertical = 12.dp),
          verticalArrangement = Arrangement.spacedBy(10.dp),
        ) {
          if (state.hasEarlier) {
            item(key = "load-earlier") {
              Box(
                modifier = Modifier.fillMaxWidth(),
                contentAlignment = Alignment.Center,
              ) {
                Surface(
                  shape = CircleShape,
                  color = colors.surfaceContainerLow,
                  contentColor = colors.onSurfaceVariant,
                  modifier =
                    Modifier.clip(CircleShape)
                      .clickable(enabled = !state.loadingEarlier, onClick = actions.onLoadEarlier),
                ) {
                  Row(
                    modifier = Modifier.padding(horizontal = 14.dp, vertical = 8.dp),
                    verticalAlignment = Alignment.CenterVertically,
                    horizontalArrangement = Arrangement.spacedBy(8.dp),
                  ) {
                    if (state.loadingEarlier) {
                      CircularProgressIndicator(modifier = Modifier.size(14.dp), strokeWidth = 2.dp)
                    }
                    Text(
                      text = stringResource(R.string.session_load_earlier),
                      style = MaterialTheme.typography.labelLarge,
                    )
                  }
                }
              }
            }
          }

          itemsIndexed(
            items = entries,
            key = { _, entry -> entry.stableId },
          ) { _, entry ->
            val rowModifier = if (reducedMotion) Modifier else Modifier.animateItem()
            when (entry) {
              is TranscriptEntry.ToolBurst ->
                ToolBurstCard(
                  burst = entry,
                  reducedMotion = reducedMotion,
                  modifier = rowModifier,
                )
              is TranscriptEntry.Single ->
                when (val item = entry.item) {
                  is TranscriptItem.User ->
                    UserMessageRow(
                      item = item,
                      onLongPress = { onOpenMessageActions(MessageActionTarget.UserMessage(it)) },
                      onPreviewAttachment = onPreviewAttachment,
                      loadPreview = actions.onLoadAttachmentPreview.takeIf { state.connected },
                      modifier = rowModifier,
                    )
                  is TranscriptItem.Assistant ->
                    AssistantMessageRow(
                      item = item,
                      isLatestAssistant = item.id == latestAssistantId,
                      connected = state.connected,
                      actionBusy = state.actionBusy,
                      onForkTurn = actions.onForkTurn,
                      onOpenActions = { onOpenMessageActions(MessageActionTarget.AssistantMessage(it)) },
                      modifier = rowModifier,
                    )
                  is TranscriptItem.Thinking ->
                    ThinkingDisclosureRow(
                      item = item,
                      reducedMotion = reducedMotion,
                      modifier = rowModifier,
                      holdOpen = !follow.following,
                      onToggled = { open ->
                        if (open && !item.live) scope.launch { follow.pauseForReading() }
                      },
                    )
                  is TranscriptItem.Tool ->
                    ToolActivityRow(
                      item = item,
                      reducedMotion = reducedMotion,
                      modifier = rowModifier,
                    )
                  is TranscriptItem.Notice -> {
                    Column(modifier = rowModifier) {
                      NoticeRow(item = item)
                      if (state.transcript.reportableError && item.id == lastErrorNoticeId) {
                        ReportProblemRow(onClick = actions.onReportProblem)
                      }
                    }
                  }
                  is TranscriptItem.Gate -> Unit
                }
            }
          }

          if (hasSubagents) {
            item(key = "subagents-stack") {
              SubagentSegmentedStack(
                sessionId = state.sessionId,
                subagents = state.transcript.subagents,
                onSelectSubagent = onSelectSubagent,
                reducedMotion = reducedMotion,
                modifier = if (reducedMotion) Modifier else Modifier.animateItem(),
              )
            }
          }

          if (retry != null) {
            item(key = "provider-retry") {
              ProviderRetryRow(retry, modifier = if (reducedMotion) Modifier else Modifier.animateItem())
            }
          }

          item(key = "bottom-anchor") { Spacer(modifier = Modifier.height(2.dp)) }
        }
      }
    }

    AnimatedVisibility(
      visible = showJumpPill,
      enter =
        if (reducedMotion) EnterTransition.None
        else fadeIn(KepikMotion.fastEffects()) + scaleIn(KepikMotion.fastSpatial(), initialScale = 0.88f),
      exit =
        if (reducedMotion) ExitTransition.None
        else fadeOut(KepikMotion.fastEffects()) + scaleOut(KepikMotion.fastSpatial(), targetScale = 0.88f),
      modifier = Modifier.padding(vertical = 4.dp),
    ) {
      Surface(
        onClick = {
          follow.resume()
          scope.launch {
            val targetIndex = (listState.layoutInfo.totalItemsCount - 1).coerceAtLeast(0)
            if (reducedMotion) listState.scrollToItem(targetIndex)
            else listState.animateScrollToItem(targetIndex)
          }
        },
        shape = CircleShape,
        color = colors.surfaceContainerHigh,
        contentColor = colors.onSurface,
        tonalElevation = 2.dp,
        shadowElevation = 4.dp,
      ) {
        Row(
          modifier = Modifier.padding(horizontal = 14.dp, vertical = 8.dp),
          verticalAlignment = Alignment.CenterVertically,
          horizontalArrangement = Arrangement.spacedBy(6.dp),
        ) {
          Text(
            text = workspaceLocalizedText("Latest messages", "Derniers messages"),
            style = MaterialTheme.typography.labelLarge,
          )
          KepikSymbol(
            glyph = KepikIcons.ARROW_DOWN,
            contentDescription = null,
            size = 16.dp,
            tint = colors.onSurface,
          )
        }
      }
    }
  }
}

@Composable
private fun InlineErrorNotice(
  message: String,
  modifier: Modifier = Modifier,
) {
  Row(
    modifier = modifier.fillMaxWidth(),
    verticalAlignment = Alignment.CenterVertically,
    horizontalArrangement = Arrangement.spacedBy(8.dp),
  ) {
    KepikSymbol(
      glyph = KepikIcons.WARNING,
      contentDescription = null,
      size = 16.dp,
      tint = MaterialTheme.colorScheme.error,
    )
    Text(
      text = message,
      style = MaterialTheme.typography.bodySmall,
      color = MaterialTheme.colorScheme.error,
      modifier = Modifier.weight(1f),
    )
  }
}

@Composable
private fun EditTurnDialog(
  initialText: String,
  onDismiss: () -> Unit,
  onConfirm: (String) -> Unit,
) {
  var draft by remember(initialText) { mutableStateOf(initialText) }
  AlertDialog(
    onDismissRequest = onDismiss,
    title = { Text(workspaceLocalizedText("Edit prompt", "Modifier le message")) },
    text = {
      OutlinedTextField(
        value = draft,
        onValueChange = { draft = it },
        modifier = Modifier.fillMaxWidth(),
        maxLines = 6,
        shape = RoundedCornerShape(16.dp),
      )
    },
    confirmButton = {
      TextButton(
        onClick = { onConfirm(draft.trim()) },
        enabled = draft.isNotBlank(),
      ) {
        Text(stringResource(R.string.action_save))
      }
    },
    dismissButton = {
      TextButton(onClick = onDismiss) {
        Text(stringResource(R.string.action_cancel))
      }
    },
  )
}
