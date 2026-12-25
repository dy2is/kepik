package dev.kepik.mobile

import androidx.compose.animation.EnterTransition
import androidx.compose.animation.ExitTransition
import androidx.compose.animation.fadeIn
import androidx.compose.animation.fadeOut
import androidx.compose.animation.slideInHorizontally
import androidx.compose.animation.slideOutHorizontally
import androidx.compose.animation.togetherWith
import androidx.compose.material3.ExperimentalMaterial3ExpressiveApi
import androidx.compose.material3.MaterialTheme
import androidx.compose.runtime.Composable
import androidx.compose.runtime.LaunchedEffect
import androidx.compose.runtime.remember
import androidx.navigation3.runtime.NavKey
import androidx.navigation3.runtime.entryProvider
import androidx.navigation3.runtime.rememberNavBackStack
import androidx.navigation3.ui.NavDisplay
import dev.kepik.mobile.data.AppSettings
import dev.kepik.mobile.ui.session.SessionScreen
import dev.kepik.mobile.ui.sessions.OnboardingRoute
import dev.kepik.mobile.ui.sessions.SessionsScreen
import dev.kepik.mobile.ui.sessions.SettingsActions
import dev.kepik.mobile.ui.theme.rememberReducedMotion
import kotlinx.serialization.Serializable

@Serializable data object Onboarding : NavKey

@Serializable data object Sessions : NavKey

@Serializable data class Session(val sessionId: String) : NavKey

@OptIn(ExperimentalMaterial3ExpressiveApi::class)
@Composable
fun KepikRoot(
  app: KepikApp,
  settings: AppSettings,
  pendingSessionId: String? = null,
  onConsumePendingSession: () -> Unit = {},
) {
  val backStack = rememberNavBackStack(if (app.onboarded) Sessions else Onboarding)
  val settingsActions = remember(app) { app.settingsActions() }
  val reducedMotion = rememberReducedMotion()
  val motionScheme = MaterialTheme.motionScheme

  LaunchedEffect(pendingSessionId, app.onboarded) {
    val targetSessionId = pendingSessionId?.takeIf { it.isNotBlank() } ?: return@LaunchedEffect
    if (!app.onboarded) return@LaunchedEffect
    if (backStack.none { it == Sessions }) {
      backStack.clear()
      backStack.add(Sessions)
    }
    val top = backStack.lastOrNull()
    if (top !is Session || top.sessionId != targetSessionId) {
      backStack.add(Session(targetSessionId))
    }
    onConsumePendingSession()
  }

  val forwardTransition = {
    if (reducedMotion) {
      EnterTransition.None togetherWith ExitTransition.None
    } else {
      (slideInHorizontally(animationSpec = motionScheme.slowSpatialSpec()) { it / 4 } +
        fadeIn(animationSpec = motionScheme.defaultEffectsSpec())) togetherWith
        (slideOutHorizontally(animationSpec = motionScheme.slowSpatialSpec()) { -it / 6 } +
          fadeOut(animationSpec = motionScheme.fastEffectsSpec()))
    }
  }

  val backTransition = {
    if (reducedMotion) {
      EnterTransition.None togetherWith ExitTransition.None
    } else {
      (slideInHorizontally(animationSpec = motionScheme.slowSpatialSpec()) { -it / 6 } +
        fadeIn(animationSpec = motionScheme.defaultEffectsSpec())) togetherWith
        (slideOutHorizontally(animationSpec = motionScheme.slowSpatialSpec()) { it / 4 } +
          fadeOut(animationSpec = motionScheme.fastEffectsSpec()))
    }
  }

  NavDisplay(
    backStack = backStack,
    onBack = { backStack.removeLastOrNull() },
    transitionSpec = { forwardTransition() },
    popTransitionSpec = { backTransition() },
    predictivePopTransitionSpec = { _ -> backTransition() },
    entryProvider =
      entryProvider {
        entry<Onboarding> {
          OnboardingRoute(
            client = app.client,
            lastError = { app.lastError.value },
            saveServerUrl = { url -> app.saveServerUrl(url) },
            recentUrls = settings.recentUrls,
            onPaired = {
              backStack.clear()
              backStack.add(Sessions)
            },
          )
        }
        entry<Sessions> {
          SessionsScreen(
            client = app.client,
            settings = settings,
            settingsActions = settingsActions,
            settingsStore = app.settingsStore,
            lastError = { app.lastError.value },
            onOpenSession = { sessionId -> backStack.add(Session(sessionId)) },
          )
        }
        entry<Session> { key ->
          SessionScreen(
            sessionId = key.sessionId,
            client = app.client,
            onBack = { backStack.removeLastOrNull() },
            onOpenSession = { newSessionId ->
              if (newSessionId.isNotBlank() && newSessionId != key.sessionId) {
                backStack.add(Session(newSessionId))
              }
            },
          )
        }
      },
  )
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
