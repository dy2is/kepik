package dev.kepik.mobile

import androidx.compose.runtime.Composable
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
import kotlinx.serialization.Serializable

@Serializable data object Onboarding : NavKey

@Serializable data object Sessions : NavKey

@Serializable data class Session(val sessionId: String) : NavKey

@Composable
fun KepikRoot(app: KepikApp, settings: AppSettings) {
  val backStack = rememberNavBackStack(if (app.onboarded) Sessions else Onboarding)
  val settingsActions = remember(app) { app.settingsActions() }

  NavDisplay(
    backStack = backStack,
    onBack = { backStack.removeLastOrNull() },
    entryProvider =
      entryProvider {
        entry<Onboarding> {
          OnboardingRoute(
            client = app.client,
            lastError = { app.lastError.value },
            saveServerUrl = { url -> app.saveServerUrl(url) },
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
            lastError = { app.lastError.value },
            onOpenSession = { sessionId -> backStack.add(Session(sessionId)) },
          )
        }
        entry<Session> { key ->
          SessionScreen(
            client = app.client,
            sessionId = key.sessionId,
            onBack = { backStack.removeLastOrNull() },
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
