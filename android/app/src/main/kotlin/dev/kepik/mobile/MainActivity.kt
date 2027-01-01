package dev.kepik.mobile

import android.Manifest
import android.content.Context
import android.content.Intent
import android.content.pm.PackageManager
import android.os.Build
import android.os.Bundle
import android.util.Log
import androidx.activity.ComponentActivity
import androidx.activity.compose.setContent
import androidx.compose.foundation.background
import androidx.compose.foundation.isSystemInDarkTheme
import androidx.compose.foundation.layout.Box
import androidx.compose.foundation.layout.fillMaxSize
import androidx.compose.material3.MaterialTheme
import androidx.compose.runtime.Composable
import androidx.compose.runtime.CompositionLocalProvider
import androidx.compose.runtime.getValue
import androidx.compose.runtime.remember
import androidx.compose.ui.Modifier
import androidx.compose.ui.graphics.Color
import androidx.lifecycle.Lifecycle
import androidx.lifecycle.ProcessLifecycleOwner
import androidx.lifecycle.compose.collectAsStateWithLifecycle
import dev.kepik.mobile.data.AppSettings
import dev.kepik.mobile.data.ConnectionState
import dev.kepik.mobile.data.DisplayThemeMode
import dev.kepik.mobile.data.KepikClient
import dev.kepik.mobile.data.ReasoningFoldStore
import dev.kepik.mobile.data.ReasoningFolds
import dev.kepik.mobile.data.ReasoningView
import dev.kepik.mobile.data.SettingsStore
import dev.kepik.mobile.data.ThemeMode as SettingsThemeMode
import dev.kepik.mobile.service.SessionAlerts
import dev.kepik.mobile.service.TurnNotifier
import dev.kepik.mobile.ui.sessions.PC_SYSTEM_SEED
import dev.kepik.mobile.ui.sessions.extractConnectionError
import dev.kepik.mobile.ui.sessions.isPcDynamic
import dev.kepik.mobile.ui.sessions.unreachableDaemon
import dev.kepik.mobile.ui.theme.KepikAccent
import dev.kepik.mobile.ui.theme.KepikColorStyle
import dev.kepik.mobile.ui.theme.KepikFallbackSeed
import dev.kepik.mobile.ui.theme.KepikTheme
import dev.kepik.mobile.ui.theme.ThemeMode as UiThemeMode
import dev.kepik.mobile.ui.theme.enableKepikEdgeToEdge
import dev.kepik.mobile.ui.workspace.LocalReasoningDisplay
import dev.kepik.mobile.ui.workspace.ReasoningDisplay
import kotlinx.coroutines.CoroutineScope
import kotlinx.coroutines.Dispatchers
import kotlinx.coroutines.SupervisorJob
import kotlinx.coroutines.flow.Flow
import kotlinx.coroutines.flow.MutableStateFlow
import kotlinx.coroutines.flow.first
import kotlinx.coroutines.launch

private const val NOTIFICATION_PERMISSION_REQUEST = 4102

class MainActivity : ComponentActivity() {
  private val pendingSessionId = MutableStateFlow<String?>(null)

  override fun onCreate(savedInstanceState: Bundle?) {
    super.onCreate(savedInstanceState)
    enableKepikEdgeToEdge()
    val app = KepikApp.init(applicationContext)
    if (savedInstanceState == null) {
      pendingSessionId.value = extractNotificationSessionId(intent)
    }
    if (
      Build.VERSION.SDK_INT >= Build.VERSION_CODES.TIRAMISU &&
        checkSelfPermission(Manifest.permission.POST_NOTIFICATIONS) !=
          PackageManager.PERMISSION_GRANTED
    ) {
      requestPermissions(
        arrayOf(Manifest.permission.POST_NOTIFICATIONS),
        NOTIFICATION_PERMISSION_REQUEST,
      )
    }

    setContent {
      val settings by app.settings.collectAsStateWithLifecycle(initialValue = null)
      val deepLinkSessionId by pendingSessionId.collectAsStateWithLifecycle()
      val current = settings
      if (current == null) {
        KepikTheme {
          Box(Modifier.fillMaxSize().background(MaterialTheme.colorScheme.background))
        }
      } else {
        val reasoningDisplay =
          remember(current.reasoningView) { ReasoningDisplay(current.reasoningView, app.reasoningFolds) }
        AppTheme(current) {
          CompositionLocalProvider(LocalReasoningDisplay provides reasoningDisplay) {
            KepikRoot(
              app = app,
              settings = current,
              pendingSessionId = deepLinkSessionId,
              onConsumePendingSession = { pendingSessionId.value = null },
            )
          }
        }
      }
    }
  }

  override fun onNewIntent(intent: Intent) {
    super.onNewIntent(intent)
    setIntent(intent)
    extractNotificationSessionId(intent)?.let { sessionId ->
      pendingSessionId.value = sessionId
    }
  }

  private fun extractNotificationSessionId(intent: Intent?): String? =
    intent?.getStringExtra(TurnNotifier.EXTRA_SESSION_ID)?.trim()?.takeIf { it.isNotEmpty() }
}

@Composable
private fun AppTheme(settings: AppSettings, content: @Composable () -> Unit) {
  val darkTheme =
    when (settings.displayMode) {
      DisplayThemeMode.System -> isSystemInDarkTheme()
      DisplayThemeMode.Light -> false
      DisplayThemeMode.Dark -> true
    }
  val style = KepikColorStyle.fromWire(settings.colorStyle)
  val dynamic =
    settings.themeMode == SettingsThemeMode.Dynamic ||
      (settings.themeMode == SettingsThemeMode.Pc && isPcDynamic(settings.seedColor))
  if (dynamic) {
    KepikTheme(
      accent = KepikAccent.System,
      darkTheme = darkTheme,
      colorStyle = style,
      reduceMotion = settings.reduceMotion,
      content = content,
    )
  } else {
    val seed =
      if (settings.seedColor == PC_SYSTEM_SEED) KepikFallbackSeed
      else Color(settings.seedColor)
    KepikTheme(
      mode = UiThemeMode.Seed,
      seed = seed,
      darkTheme = darkTheme,
      colorStyle = style,
      reduceMotion = settings.reduceMotion,
      content = content,
    )
  }
}

/**
 * Application-scoped singleton: one socket, one settings store, one coroutine scope.
 *
 * The singleton survives activity recreation. [init] is idempotent and [start] runs the
 * first-launch decision once: connect to the saved daemon when the user has paired before,
 * otherwise stay on onboarding.
 */
class KepikApp private constructor(context: Context) {
  private val appContext = context.applicationContext

  val scope: CoroutineScope = CoroutineScope(SupervisorJob() + Dispatchers.Main.immediate)

  val settingsStore: SettingsStore = SettingsStore(appContext)
  val settings: Flow<AppSettings> = settingsStore.settings
  val reasoningFolds: ReasoningFolds = ReasoningFolds(scope, ReasoningFoldStore(appContext))

  /** Exact cause of the latest transport failure, for the pairing and settings sheets. */
  val lastError: MutableStateFlow<String?> = MutableStateFlow(null)

  private val preferences =
    appContext.getSharedPreferences(PREFERENCES_NAME, Context.MODE_PRIVATE)

  /** True once pairing succeeded; the daemon URL is meaningful from then on. */
  var onboarded: Boolean
    get() = preferences.getBoolean(KEY_ONBOARDED, false)
    private set(value) {
      preferences.edit().putBoolean(KEY_ONBOARDED, value).apply()
    }

  val client: KepikClient =
    KepikClient(
      scope = scope,
      logger = { message, error ->
        Log.w(TAG, message, error)
        extractConnectionError(message)?.let { lastError.value = unreachableDaemon(it) }
      },
      onSnapshot = { snapshot -> scope.launch { alerts.onSnapshot(snapshot) } },
    )

  private val alerts: SessionAlerts =
    SessionAlerts(
      scope = scope,
      allowed = { event ->
        val enabled = settingsStore.settings.first().notifications
        val foreground =
          ProcessLifecycleOwner.get().lifecycle.currentState.isAtLeast(Lifecycle.State.STARTED)
        TurnNotifier.shouldNotify(enabled, foreground, event)
      },
      title = { id -> client.sessions().firstOrNull { it.sessionId == id }?.title },
      show = { id, title, alert -> TurnNotifier.show(appContext, id, title, alert) },
      clearWaiting = { id -> TurnNotifier.clearWaiting(appContext, id) },
    )

  init {
    TurnNotifier.ensureChannels(appContext)
    scope.launch {
      client.state.collect { state ->
        if (state == ConnectionState.Connected) lastError.value = null
      }
    }
    scope.launch { client.events.collect(alerts::onEvent) }
  }

  fun start() {
    scope.launch {
      if (!onboarded) return@launch
      val current = settingsStore.settings.first()
      lastError.value = null
      try {
        client.connect(current.serverUrl)
      } catch (failure: Exception) {
        lastError.value = unreachableDaemon(failure.message)
      }
    }
  }

  suspend fun saveServerUrl(url: String) {
    settingsStore.update(serverUrl = url)
    settingsStore.recordRecentUrl(url)
    onboarded = true
  }

  suspend fun setThemeMode(mode: SettingsThemeMode) {
    settingsStore.update(themeMode = mode)
  }

  suspend fun setSeedColor(seedColor: Long) {
    settingsStore.update(seedColor = seedColor)
  }

  suspend fun applyPcTheme(
    seedColor: Long,
    displayMode: DisplayThemeMode? = null,
    colorStyle: String? = null,
  ) {
    settingsStore.update(
      themeMode = SettingsThemeMode.Pc,
      seedColor = seedColor,
      displayMode = displayMode,
      colorStyle = colorStyle,
    )
  }

  suspend fun setDisplayMode(displayMode: DisplayThemeMode) {
    settingsStore.update(displayMode = displayMode)
  }

  suspend fun setColorStyle(colorStyle: String) {
    settingsStore.update(colorStyle = colorStyle)
  }

  suspend fun setReduceMotion(reduceMotion: Boolean) {
    settingsStore.update(reduceMotion = reduceMotion)
  }

  suspend fun setReasoningView(view: ReasoningView) {
    settingsStore.update(reasoningView = view)
  }

  suspend fun setNotifications(enabled: Boolean) {
    settingsStore.update(notifications = enabled)
  }

  suspend fun reconnect(url: String) {
    lastError.value = null
    client.connect(url)
  }

  fun disconnect() {
    client.disconnect()
  }

  companion object {
    private const val TAG = "KepikApp"
    private const val PREFERENCES_NAME = "kepik_app"
    private const val KEY_ONBOARDED = "onboarded"

    @Volatile private var instance: KepikApp? = null

    fun init(context: Context): KepikApp {
      instance?.let { return it }
      return synchronized(this) {
        instance ?: KepikApp(context).also {
          instance = it
          it.start()
        }
      }
    }

    val current: KepikApp
      get() = instance ?: error("KepikApp.init() has not been called")
  }
}
