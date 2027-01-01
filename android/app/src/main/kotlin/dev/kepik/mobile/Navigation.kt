package dev.kepik.mobile

import android.content.ClipData
import androidx.activity.compose.BackHandler
import androidx.compose.animation.AnimatedContent
import androidx.compose.animation.EnterTransition
import androidx.compose.animation.ExitTransition
import androidx.compose.animation.fadeIn
import androidx.compose.animation.fadeOut
import androidx.compose.animation.togetherWith
import androidx.compose.material3.DrawerValue
import androidx.compose.material3.ExperimentalMaterial3ExpressiveApi
import androidx.compose.material3.MaterialTheme
import androidx.compose.material3.ModalNavigationDrawer
import androidx.compose.material3.rememberDrawerState
import androidx.compose.runtime.Composable
import androidx.compose.runtime.LaunchedEffect
import androidx.compose.runtime.getValue
import androidx.compose.runtime.key
import androidx.compose.runtime.mutableStateOf
import androidx.compose.runtime.remember
import androidx.compose.runtime.rememberCoroutineScope
import androidx.compose.runtime.rememberUpdatedState
import androidx.compose.runtime.saveable.rememberSaveable
import androidx.compose.runtime.setValue
import androidx.compose.ui.platform.ClipEntry
import androidx.compose.ui.platform.LocalClipboard
import androidx.compose.ui.platform.LocalContext
import androidx.compose.ui.platform.LocalResources
import androidx.lifecycle.compose.collectAsStateWithLifecycle
import androidx.lifecycle.viewmodel.compose.viewModel
import dev.kepik.mobile.data.AppSettings
import dev.kepik.mobile.data.AttachmentItem
import dev.kepik.mobile.data.AttachmentUploadMessages
import dev.kepik.mobile.data.CapabilitiesSnapshot
import dev.kepik.mobile.data.ConnectionState
import dev.kepik.mobile.data.KepikClient
import dev.kepik.mobile.data.KepikException
import dev.kepik.mobile.data.ModelsCatalog
import dev.kepik.mobile.data.PendingUpload
import dev.kepik.mobile.data.ProviderStatusSnapshot
import dev.kepik.mobile.data.uploadSelection
import dev.kepik.mobile.ui.session.sessionLocalized
import dev.kepik.mobile.ui.sessions.OnboardingRoute
import dev.kepik.mobile.ui.sessions.SessionsViewModel
import dev.kepik.mobile.ui.sessions.SettingsActions
import dev.kepik.mobile.ui.sessions.SettingsSheet
import dev.kepik.mobile.ui.sessions.isManagedConversationPath
import dev.kepik.mobile.ui.theme.rememberReducedMotion
import dev.kepik.mobile.ui.workspace.ActiveSessionWorkspace
import dev.kepik.mobile.ui.workspace.KepikDrawerSheet
import dev.kepik.mobile.ui.workspace.WelcomeWorkspace
import dev.kepik.mobile.ui.workspace.WorkspaceTopCallbacks
import kotlinx.coroutines.CancellationException
import kotlinx.coroutines.Job
import kotlinx.coroutines.async
import kotlinx.coroutines.coroutineScope
import kotlinx.coroutines.launch

@Composable
fun KepikRoot(
  app: KepikApp,
  settings: AppSettings,
  pendingSessionId: String? = null,
  onConsumePendingSession: () -> Unit = {},
) {
  var paired by rememberSaveable { mutableStateOf(app.onboarded) }
  val settingsActions = remember(app) { app.settingsActions() }

  if (!paired) {
    OnboardingRoute(
      client = app.client,
      lastError = { app.lastError.value },
      saveServerUrl = { url -> app.saveServerUrl(url) },
      recentUrls = settings.recentUrls,
      onPaired = { paired = true },
      settingsStore = app.settingsStore,
    )
  } else {
    KepikWorkspaceRoot(
      app = app,
      settings = settings,
      settingsActions = settingsActions,
      pendingSessionId = pendingSessionId,
      onConsumePendingSession = onConsumePendingSession,
    )
  }
}

@OptIn(ExperimentalMaterial3ExpressiveApi::class)
@Composable
private fun KepikWorkspaceRoot(
  app: KepikApp,
  settings: AppSettings,
  settingsActions: SettingsActions,
  pendingSessionId: String?,
  onConsumePendingSession: () -> Unit,
) {
  val drawerState = rememberDrawerState(DrawerValue.Closed)
  val scope = rememberCoroutineScope()
  val context = LocalContext.current
  // An upload or a queued message can outlive a language change.
  val resources by rememberUpdatedState(LocalResources.current)
  val clipboard = LocalClipboard.current

  var activeSessionId by rememberSaveable { mutableStateOf<String?>(null) }
  var showSettings by rememberSaveable { mutableStateOf(false) }

  val sessionsViewModel: SessionsViewModel =
    viewModel { SessionsViewModel(app.client, { app.lastError.value }, app.settingsStore) }
  val sessionsState by sessionsViewModel.state.collectAsStateWithLifecycle()
  val connection by app.client.state.collectAsStateWithLifecycle()

  var selectedFolder by rememberSaveable { mutableStateOf<String?>(null) }
  var selectedProvider by rememberSaveable { mutableStateOf<String?>(null) }
  var selectedModel by rememberSaveable { mutableStateOf<String?>(null) }
  var modelsCatalog by remember { mutableStateOf<ModelsCatalog?>(null) }
  var loadingLegacyModels by remember { mutableStateOf(false) }
  var modelsJob by remember { mutableStateOf<Job?>(null) }
  var providerStatus by remember { mutableStateOf<ProviderStatusSnapshot?>(null) }
  var capabilities by remember { mutableStateOf<CapabilitiesSnapshot?>(null) }
  var defaultPermissionMode by remember { mutableStateOf("ask") }
  var permissionOverride by rememberSaveable { mutableStateOf<String?>(null) }
  var welcomeDraft by rememberSaveable { mutableStateOf("") }
  var welcomeAttachments by remember { mutableStateOf<List<AttachmentItem>>(emptyList()) }
  var welcomeUploading by remember { mutableStateOf(false) }
  var welcomeUploadJob by remember { mutableStateOf<Job?>(null) }
  var welcomeSending by remember { mutableStateOf(false) }
  var welcomeError by remember { mutableStateOf<String?>(null) }
  val welcomeSender = remember(app) { WelcomeSender(app.client) }

  fun cancelWelcomeUpload() {
    welcomeUploadJob?.cancel()
    welcomeUploadJob = null
    welcomeUploading = false
  }

  fun resetToWelcome() {
    cancelWelcomeUpload()
    activeSessionId = null
    selectedFolder = null
    welcomeAttachments = emptyList()
    welcomeError = null
    welcomeSender.forget()
  }

  LaunchedEffect(pendingSessionId) {
    val targetSessionId = pendingSessionId?.trim()?.takeIf { it.isNotEmpty() } ?: return@LaunchedEffect
    cancelWelcomeUpload()
    // Nothing may cover the conversation that the notification opens.
    showSettings = false
    scope.launch { drawerState.close() }
    activeSessionId = targetSessionId
    onConsumePendingSession()
  }

  fun loadModels() {
    if (app.client.state.value != ConnectionState.Connected) return
    if (modelsJob?.isActive == true) return
    modelsJob =
      scope.launch {
        loadingLegacyModels = true
        try {
          coroutineScope {
            val catalogDeferred = async { runCatching { app.client.modelsCatalog("") }.getOrNull() }
            val statusDeferred = async { runCatching { app.client.providersStatus() }.getOrNull() }
            val capsDeferred = async { runCatching { app.client.capabilities() }.getOrNull() }

            catalogDeferred.await()?.let { catalog ->
              modelsCatalog = catalog
              if (selectedModel.isNullOrBlank() && catalog.current.isNotBlank()) {
                selectedModel = catalog.current
              }
            }
            statusDeferred.await()?.let { status ->
              providerStatus = status
              if (selectedModel.isNullOrBlank() && !status.defaultModel.isNullOrBlank()) {
                selectedModel = status.defaultModel
              }
            }
            capsDeferred.await()?.let { caps ->
              capabilities = caps
            }
          }
        } finally {
          loadingLegacyModels = false
        }
      }
  }

  LaunchedEffect(connection) {
    if (connection == ConnectionState.Connected) {
      loadModels()
      runCatching { app.client.permissionsGlobal() }
        .onSuccess { defaultPermissionMode = it.mode }
    }
  }

  LaunchedEffect(drawerState.isOpen) {
    if (drawerState.isOpen) {
      sessionsViewModel.refresh()
    }
  }

  BackHandler(enabled = drawerState.isOpen || activeSessionId != null) {
    if (drawerState.isOpen) {
      scope.launch { drawerState.close() }
    } else if (activeSessionId != null) {
      resetToWelcome()
    }
  }

  val hasBackgroundActivity =
    remember(sessionsState.sessions, activeSessionId) {
      sessionsState.sessions.any { it.running && it.sessionId != activeSessionId }
    }

  val topCallbacks =
    remember(app, settings.serverUrl) {
      WorkspaceTopCallbacks(
        onOpenDrawer = { scope.launch { drawerState.open() } },
        onNewConversation = {
          resetToWelcome()
        },
        onOpenSettings = { showSettings = true },
        onReconnect = {
          scope.launch {
            runCatching { app.reconnect(settings.serverUrl) }
          }
        },
      )
    }

  fun uploadWelcomeAttachments(files: List<PendingUpload>) {
    if (welcomeUploading || welcomeSending || files.isEmpty()) return
    val job =
      scope.launch {
        welcomeUploading = true
        welcomeError = null
        try {
          app.client.uploadSelection(
            sessionId = null,
            pending = welcomeAttachments,
            files = files,
            messages = AttachmentUploadMessages.fromContext(context),
          ) { item ->
            welcomeAttachments = welcomeAttachments + item
          }
        } catch (cancellation: CancellationException) {
          throw cancellation
        } catch (failure: Exception) {
          welcomeError =
            failure.message?.takeIf { it.isNotBlank() }
              ?: resources.getString(R.string.attachment_error_upload_failed)
        } finally {
          welcomeUploading = false
        }
      }
    welcomeUploadJob = job
    job.invokeOnCompletion {
      if (welcomeUploadJob === job) {
        welcomeUploadJob = null
      }
    }
  }

  fun sendFromWelcome() {
    val prompt = welcomeDraft.trim()
    val stagedAttachments = welcomeAttachments
    if ((prompt.isEmpty() && stagedAttachments.isEmpty()) || welcomeSending || welcomeUploading) {
      return
    }
    val folder =
      selectedFolder?.trim()?.takeIf { it.isNotEmpty() && !isManagedConversationPath(it) }
    scope.launch {
      welcomeSending = true
      welcomeError = null
      try {
        val createdId =
          welcomeSender.send(
            WelcomeMessage(
              text = prompt,
              attachments = stagedAttachments,
              folder = folder,
              provider = selectedProvider?.trim()?.takeIf { it.isNotEmpty() },
              model = selectedModel?.trim()?.takeIf { it.isNotEmpty() },
              permission = permissionOverride,
            ),
          )
        welcomeDraft = ""
        welcomeAttachments = emptyList()
        permissionOverride = null
        activeSessionId = createdId
        sessionsViewModel.refresh()
      } catch (cancellation: CancellationException) {
        throw cancellation
      } catch (failure: Exception) {
        welcomeError =
          when {
            failure is KepikException &&
              failure.code == KepikClient.CODE_EXPIRED &&
              KepikClient.isDefaultExpiredMessage(failure.message) ->
              resources.getString(R.string.error_queue_expired)
            failure is KepikException && failure.code == KepikClient.CODE_NOT_CONNECTED ->
              resources.getString(R.string.connection_error_not_connected)
            else ->
              failure.message?.takeIf { it.isNotBlank() }
                ?: resources.getString(R.string.connection_error_unreachable)
          }
      } finally {
        welcomeSending = false
      }
    }
  }

  ModalNavigationDrawer(
    drawerState = drawerState,
    drawerContent = {
      KepikDrawerSheet(
        drawerState = drawerState,
        sessionsState = sessionsState,
        activeSessionId = activeSessionId,
        connection = connection,
        onNewConversation = {
          scope.launch { drawerState.close() }
          resetToWelcome()
        },
        onSelectSession = { sid ->
          cancelWelcomeUpload()
          scope.launch { drawerState.close() }
          activeSessionId = sid
        },
        onQueryChange = sessionsViewModel::onQueryChange,
        onClearQuery = sessionsViewModel::clearQuery,
        onTogglePin = sessionsViewModel::togglePin,
        onCopySessionId = { sid ->
          scope.launch {
            clipboard.setClipEntry(
              ClipEntry(ClipData.newPlainText(sessionLocalized("Session ID", "Identifiant de la session"), sid)),
            )
          }
        },
        onOpenSettings = {
          scope.launch { drawerState.close() }
          showSettings = true
        },
        onRefresh = { sessionsViewModel.refresh() },
      )
    },
  ) {
    val motionScheme = MaterialTheme.motionScheme
    val reducedMotion = rememberReducedMotion()
    AnimatedContent(
      targetState = activeSessionId,
      transitionSpec = {
        if (reducedMotion) {
          EnterTransition.None togetherWith ExitTransition.None
        } else {
          fadeIn(animationSpec = motionScheme.defaultEffectsSpec()) togetherWith
            fadeOut(animationSpec = motionScheme.fastEffectsSpec())
        }
      },
      label = "workspace-screen-transition",
    ) { sid ->
      if (sid == null) {
        WelcomeWorkspace(
          selectedFolder = selectedFolder,
          knownProjects = sessionsState.knownProjects,
          selectedModel = selectedModel,
          modelsCatalog = modelsCatalog,
          permissionMode = permissionOverride ?: defaultPermissionMode,
          connection = connection,
          hasBackgroundActivity = hasBackgroundActivity,
          draft = welcomeDraft,
          sending = welcomeSending,
          errorMessage = welcomeError,
          onDraftChange = {
            welcomeDraft = it
            welcomeSender.draftChanged(it)
            if (welcomeError != null) welcomeError = null
          },
          onSend = ::sendFromWelcome,
          onSelectFolder = {
            selectedFolder = it?.trim()?.takeIf { path -> path.isNotEmpty() && !isManagedConversationPath(path) }
            welcomeError = null
          },
          onSelectModel = {
            selectedProvider = null
            selectedModel = it
          },
          onSelectPermissionMode = { permissionOverride = it },
          onLoadModels = ::loadModels,
          topCallbacks = topCallbacks,
          loadingLegacyModels = loadingLegacyModels,
          client = app.client,
          selectedProvider = selectedProvider,
          providerStatus = providerStatus,
          capabilities = capabilities,
          attachments = welcomeAttachments,
          uploadingAttachments = welcomeUploading,
          onUploadAttachments = ::uploadWelcomeAttachments,
          onRemoveAttachment = { id ->
            welcomeAttachments = welcomeAttachments.filterNot { it.id == id }
          },
          onSelectProviderModel = { provider, model ->
            selectedProvider = provider.takeIf { it.isNotBlank() }
            selectedModel = model
          },
          onProviderStatusUpdated = { updated -> providerStatus = updated },
        )
      } else {
        key(sid) {
          ActiveSessionWorkspace(
            sessionId = sid,
            active = sid == activeSessionId,
            client = app.client,
            knownProjects = sessionsState.knownProjects,
            hasBackgroundActivity = hasBackgroundActivity,
            topCallbacks = topCallbacks,
            onOpenSession = { newSessionId ->
              if (newSessionId.isNotBlank()) {
                cancelWelcomeUpload()
                activeSessionId = newSessionId
              }
            },
          )
        }
      }
    }
  }

  if (showSettings) {
    SettingsSheet(
      settings = settings,
      client = app.client,
      actions = settingsActions,
      lastError = { app.lastError.value },
      onDismiss = { showSettings = false },
    )
  }
}

private fun KepikApp.settingsActions(): SettingsActions {
  val app = this
  return SettingsActions(
    saveServerUrl = { url -> app.saveServerUrl(url) },
    setThemeMode = { mode -> app.setThemeMode(mode) },
    setSeedColor = { seed -> app.setSeedColor(seed) },
    applyPcTheme = { seed, displayMode, colorStyle ->
      app.applyPcTheme(seed, displayMode, colorStyle)
    },
    setDisplayMode = { mode -> app.setDisplayMode(mode) },
    setColorStyle = { style -> app.setColorStyle(style) },
    setReduceMotion = { reduced -> app.setReduceMotion(reduced) },
    setReasoningView = { view -> app.setReasoningView(view) },
    setNotifications = { enabled -> app.setNotifications(enabled) },
    reconnect = { url -> app.reconnect(url) },
    disconnect = { app.disconnect() },
  )
}
