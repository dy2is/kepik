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
import androidx.compose.runtime.saveable.rememberSaveable
import androidx.compose.runtime.setValue
import androidx.compose.ui.platform.ClipEntry
import androidx.compose.ui.platform.LocalClipboard
import androidx.compose.ui.platform.LocalContext
import androidx.lifecycle.compose.collectAsStateWithLifecycle
import androidx.lifecycle.viewmodel.compose.viewModel
import dev.kepik.mobile.data.AppSettings
import dev.kepik.mobile.data.ConnectionState
import dev.kepik.mobile.data.ModelsCatalog
import dev.kepik.mobile.ui.sessions.OnboardingRoute
import dev.kepik.mobile.ui.sessions.SessionsViewModel
import dev.kepik.mobile.ui.sessions.SettingsActions
import dev.kepik.mobile.ui.sessions.SettingsSheet
import dev.kepik.mobile.ui.theme.rememberReducedMotion
import dev.kepik.mobile.ui.workspace.ActiveSessionWorkspace
import dev.kepik.mobile.ui.workspace.KepikDrawerSheet
import dev.kepik.mobile.ui.workspace.WelcomeWorkspace
import dev.kepik.mobile.ui.workspace.WorkspaceTopCallbacks
import kotlinx.coroutines.CancellationException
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
  val clipboard = LocalClipboard.current

  var activeSessionId by rememberSaveable { mutableStateOf<String?>(null) }
  var showSettings by rememberSaveable { mutableStateOf(false) }

  val sessionsViewModel: SessionsViewModel =
    viewModel { SessionsViewModel(app.client, { app.lastError.value }, app.settingsStore) }
  val sessionsState by sessionsViewModel.state.collectAsStateWithLifecycle()
  val connection by app.client.state.collectAsStateWithLifecycle()

  var selectedFolder by rememberSaveable { mutableStateOf<String?>(null) }
  var selectedModel by rememberSaveable { mutableStateOf<String?>(null) }
  var modelsCatalog by remember { mutableStateOf<ModelsCatalog?>(null) }
  var permissionMode by rememberSaveable { mutableStateOf("auto") }
  var welcomeDraft by rememberSaveable { mutableStateOf("") }
  var welcomeSending by remember { mutableStateOf(false) }
  var welcomeError by remember { mutableStateOf<String?>(null) }

  LaunchedEffect(pendingSessionId) {
    val targetSessionId = pendingSessionId?.trim()?.takeIf { it.isNotEmpty() } ?: return@LaunchedEffect
    activeSessionId = targetSessionId
    onConsumePendingSession()
  }

  LaunchedEffect(sessionsState.knownProjects) {
    if (selectedFolder.isNullOrBlank()) {
      sessionsState.knownProjects.firstOrNull()?.let { selectedFolder = it }
    }
  }

  fun loadModels() {
    if (app.client.state.value != ConnectionState.Connected) return
    scope.launch {
      runCatching { app.client.modelsCatalog("") }
        .onSuccess { catalog ->
          modelsCatalog = catalog
          if (selectedModel.isNullOrBlank() && catalog.current.isNotBlank()) {
            selectedModel = catalog.current
          }
        }
    }
  }

  LaunchedEffect(connection) {
    if (connection == ConnectionState.Connected && modelsCatalog == null) {
      loadModels()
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
      activeSessionId = null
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
          activeSessionId = null
          welcomeError = null
        },
        onOpenSettings = { showSettings = true },
        onReconnect = {
          scope.launch {
            runCatching { app.reconnect(settings.serverUrl) }
          }
        },
      )
    }

  fun sendFromWelcome() {
    val prompt = welcomeDraft.trim()
    if (prompt.isEmpty() || welcomeSending) return
    val folder = selectedFolder?.trim()?.takeIf { it.isNotEmpty() }
    if (folder == null) {
      welcomeError = context.getString(R.string.welcome_pick_folder_prompt)
      return
    }
    scope.launch {
      welcomeSending = true
      welcomeError = null
      try {
        val created = app.client.createSession(cwd = folder, model = selectedModel)
        if (permissionMode != "auto") {
          runCatching { app.client.permissions(created.sessionId, permissionMode) }
        }
        app.client.queue(created.sessionId, prompt)
        welcomeDraft = ""
        activeSessionId = created.sessionId
        sessionsViewModel.refresh()
      } catch (cancellation: CancellationException) {
        throw cancellation
      } catch (failure: Exception) {
        welcomeError = failure.message ?: context.getString(R.string.connection_error_unreachable)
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
          activeSessionId = null
          welcomeError = null
        },
        onSelectSession = { sid ->
          scope.launch { drawerState.close() }
          activeSessionId = sid
        },
        onQueryChange = sessionsViewModel::onQueryChange,
        onClearQuery = sessionsViewModel::clearQuery,
        onTogglePin = sessionsViewModel::togglePin,
        onCopySessionId = { sid ->
          scope.launch {
            clipboard.setClipEntry(
              ClipEntry(ClipData.newPlainText("Session ID", sid)),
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
          permissionMode = permissionMode,
          connection = connection,
          hasBackgroundActivity = hasBackgroundActivity,
          draft = welcomeDraft,
          sending = welcomeSending,
          errorMessage = welcomeError,
          onDraftChange = {
            welcomeDraft = it
            if (welcomeError != null) welcomeError = null
          },
          onSend = ::sendFromWelcome,
          onSelectFolder = {
            selectedFolder = it
            welcomeError = null
          },
          onSelectModel = { selectedModel = it },
          onSelectPermissionMode = { permissionMode = it },
          onLoadModels = ::loadModels,
          topCallbacks = topCallbacks,
        )
      } else {
        key(sid) {
          ActiveSessionWorkspace(
            sessionId = sid,
            client = app.client,
            knownProjects = sessionsState.knownProjects,
            hasBackgroundActivity = hasBackgroundActivity,
            topCallbacks = topCallbacks,
            onOpenSession = { newSessionId ->
              if (newSessionId.isNotBlank()) {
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
    applyPcTheme = { seed -> app.applyPcTheme(seed) },
    setNotifications = { enabled -> app.setNotifications(enabled) },
    reconnect = { url -> app.reconnect(url) },
    disconnect = { app.disconnect() },
  )
}
