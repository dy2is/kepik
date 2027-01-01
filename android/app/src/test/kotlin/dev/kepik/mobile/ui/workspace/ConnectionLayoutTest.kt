package dev.kepik.mobile.ui.workspace

import androidx.compose.ui.semantics.SemanticsActions
import androidx.compose.ui.test.assertIsDisplayed
import androidx.compose.ui.test.junit4.v2.createComposeRule
import androidx.compose.ui.test.onNodeWithText
import androidx.compose.ui.test.performSemanticsAction
import androidx.compose.ui.text.TextLayoutResult
import dev.kepik.mobile.data.AppSettings
import dev.kepik.mobile.data.ConnectionState
import dev.kepik.mobile.ui.sessions.SettingsSheetContent
import dev.kepik.mobile.ui.theme.KepikTheme
import org.junit.Assert.assertEquals
import org.junit.Assert.assertFalse
import org.junit.Assert.assertTrue
import org.junit.Rule
import org.junit.Test
import org.junit.runner.RunWith
import org.robolectric.RobolectricTestRunner
import org.robolectric.annotation.Config
import org.robolectric.annotation.GraphicsMode

@RunWith(RobolectricTestRunner::class)
@GraphicsMode(GraphicsMode.Mode.NATIVE)
@Config(sdk = [35], qualifiers = "fr-rFR-w360dp-h800dp-hdpi")
class ConnectionLayoutTest {
  @get:Rule val compose = createComposeRule()

  private fun fullyVisible(label: String) {
    val layouts = mutableListOf<TextLayoutResult>()
    compose.onNodeWithText(label, useUnmergedTree = true).assertIsDisplayed()
      .performSemanticsAction(SemanticsActions.GetTextLayoutResult) { it(layouts) }
    val layout = layouts.single()
    // At fractional densities a rounded text box may report overflow even
    // when the entire line fits. Check the actual width and last visible letter.
    assertEquals(label, 1, layout.lineCount)
    assertFalse(label, layout.didOverflowHeight || layout.isLineEllipsized(0))
    assertTrue(label, layout.multiParagraph.maxIntrinsicWidth <= layout.size.width)
    assertEquals(label, label.length, layout.getLineEnd(0, visibleEnd = true))
  }

  @Test
  fun providerNameFitsBesideTheConnectionActions() {
    compose.setContent {
      KepikTheme {
        ProviderModelsView(
          providerId = "openrouter", providerLabel = "OpenRouter", models = emptyList(),
          currentModel = null, query = "", onQueryChange = {}, reasoning = null,
          loading = false, connected = true, busy = false, error = null, onSelectModel = {},
          onSelectReasoning = {}, onReload = {}, onOpenConnections = {}, onBack = {},
        )
      }
    }
    fullyVisible("OpenRouter")
    fullyVisible("Connexions")
  }

  @Test
  fun theLastServerActionKeepsItsWholeLabel() {
    compose.setContent {
      KepikTheme {
        SettingsSheetContent(
          settings = AppSettings(), connection = ConnectionState.Connected, latencyMs = null,
          serverVersion = null, lastError = null, urlDraft = "", onUrlDraftChange = {},
          checkingPing = false, pingResult = null, pcThemeNote = null, onSaveAndReconnect = {},
          onDisconnect = {}, onRunPing = {}, onSelectThemeMode = {}, onSelectSeed = {}, onToggleNotifications = {},
        )
      }
    }
    fullyVisible("Déconnecter")
  }
}
