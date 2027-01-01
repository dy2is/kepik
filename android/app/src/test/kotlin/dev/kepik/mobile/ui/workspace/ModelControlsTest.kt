package dev.kepik.mobile.ui.workspace

import androidx.compose.foundation.layout.Column
import androidx.compose.foundation.rememberScrollState
import androidx.compose.foundation.verticalScroll
import androidx.compose.runtime.Composable
import androidx.compose.runtime.getValue
import androidx.compose.runtime.mutableStateOf
import androidx.compose.runtime.setValue
import androidx.compose.ui.Modifier
import androidx.compose.ui.semantics.SemanticsProperties
import androidx.compose.ui.semantics.getOrNull
import androidx.compose.ui.test.SemanticsMatcher
import androidx.compose.ui.test.assertIsDisplayed
import androidx.compose.ui.test.assertIsNotEnabled
import androidx.compose.ui.test.assertIsOn
import androidx.compose.ui.test.assertIsSelected
import androidx.compose.ui.test.assertTouchHeightIsEqualTo
import androidx.compose.ui.test.hasSetTextAction
import androidx.compose.ui.test.hasText
import androidx.compose.ui.test.isSelectable
import androidx.compose.ui.test.junit4.StateRestorationTester
import androidx.compose.ui.test.junit4.v2.createComposeRule
import androidx.compose.ui.test.onNodeWithContentDescription
import androidx.compose.ui.test.onNodeWithText
import androidx.compose.ui.test.performClick
import androidx.compose.ui.test.performScrollTo
import androidx.compose.ui.test.performTextInput
import androidx.compose.ui.unit.dp
import dev.kepik.mobile.R
import dev.kepik.mobile.data.AttachmentItem
import dev.kepik.mobile.data.ComposerInputs
import dev.kepik.mobile.data.ConnectionState
import dev.kepik.mobile.data.FactSource
import dev.kepik.mobile.data.FakeKepikApi
import dev.kepik.mobile.data.InputFact
import dev.kepik.mobile.data.KepikApi
import dev.kepik.mobile.data.ModelFact
import dev.kepik.mobile.data.ModelOverride
import dev.kepik.mobile.data.ModelOverrideResult
import dev.kepik.mobile.data.ProviderConnectResult
import dev.kepik.mobile.data.ProviderModelItem
import dev.kepik.mobile.data.ProviderStatusSnapshot
import dev.kepik.mobile.data.REASONING_LEVELS
import dev.kepik.mobile.data.ReasoningState
import dev.kepik.mobile.data.ReportedFacts
import dev.kepik.mobile.data.WireJson
import dev.kepik.mobile.ui.session.SessionTranscript
import dev.kepik.mobile.ui.session.SessionUiState
import dev.kepik.mobile.ui.theme.KepikAccent
import dev.kepik.mobile.ui.theme.KepikTheme
import kotlinx.coroutines.CompletableDeferred
import kotlinx.serialization.json.JsonObject
import org.junit.Assert.assertEquals
import org.junit.Assert.assertFalse
import org.junit.Assert.assertNull
import org.junit.Assert.assertTrue
import org.junit.Rule
import org.junit.Test
import org.junit.runner.RunWith
import org.robolectric.RobolectricTestRunner
import org.robolectric.RuntimeEnvironment
import org.robolectric.annotation.Config

@RunWith(RobolectricTestRunner::class)
@Config(sdk = [35], qualifiers = "fr-rFR-w360dp-h1600dp-xhdpi")
class ModelControlsTest {
  @get:Rule val compose = createComposeRule()

  private fun label(id: Int, vararg args: Any) = RuntimeEnvironment.getApplication().getString(id, *args)

  private fun show(content: @Composable () -> Unit) {
    compose.setContent {
      KepikTheme(accent = KepikAccent.Iris, reduceMotion = true) {
        Column(Modifier.verticalScroll(rememberScrollState())) { content() }
      }
    }
  }

  private val full =
    ReasoningState(
      supported = true,
      levels = REASONING_LEVELS,
      effort = null,
      `override` = "default",
      choices = listOf("default") + REASONING_LEVELS,
      origin = "reported",
      serviceDefault = "high",
      configurable = true,
    )

  @Test
  fun everyLevelIsNamedInOrderAndTheHighlightFollowsTheChoiceNotTheResult() {
    var reasoning by mutableStateOf(full)
    var picked: String? = null
    show { ReasoningEffortSelector(reasoning, enabled = true, onSelectReasoning = { picked = it }) }
    val shown =
      compose.onAllNodes(isSelectable()).fetchSemanticsNodes().map { it.config[SemanticsProperties.Text].single().text }
    assertEquals(
      listOf("Auto", "Sans réflexion", "Minimale", "Faible", "Moyenne", "Élevée", "Très élevée", "Max", "Activée"),
      shown,
    )
    compose.onNodeWithText("Auto").assertIsSelected().assertTouchHeightIsEqualTo(48.dp)
    assertEquals(1, compose.onAllNodes(SemanticsMatcher.expectValue(SemanticsProperties.Selected, true)).fetchSemanticsNodes().size)
    compose.onNodeWithText(label(R.string.reasoning_auto_help_default, "Élevée")).assertIsDisplayed()
    compose.onNodeWithText(label(R.string.reasoning_origin_reported)).assertIsDisplayed()
    compose.onNodeWithText("Sans réflexion").performClick()
    compose.runOnIdle {
      assertEquals("none", picked)
      reasoning = full.copy(`override` = "none", effort = null)
    }
    compose.onNodeWithText("Sans réflexion").assertIsSelected()
  }

  @Test
  fun autoNamesTheLevelKepikSends() {
    val verified = full.copy(effort = "high", origin = "verified", serviceDefault = null, choices = listOf("default", "off", "high"))
    var reasoning by mutableStateOf(verified)
    show { ReasoningEffortSelector(reasoning, enabled = true, onSelectReasoning = {}) }
    compose.onNodeWithText("Auto (Élevée)").assertIsSelected()
    compose.onNodeWithText(label(R.string.reasoning_auto_help_sent, "Élevée")).assertIsDisplayed()
    compose.onNodeWithText(label(R.string.reasoning_auto_help)).assertDoesNotExist()
    // `off` is the choice that sends nothing, and another choice says nothing about Auto.
    compose.runOnIdle { reasoning = verified.copy(effort = "off") }
    compose.onNodeWithText("Auto").assertIsSelected()
    compose.onNodeWithText(label(R.string.reasoning_auto_help)).assertIsDisplayed()
    compose.runOnIdle { reasoning = verified.copy(`override` = "high") }
    compose.onNodeWithText("Auto").assertIsDisplayed()
    compose.onNodeWithText("Élevée").assertIsSelected()
  }

  @Test
  fun offMeansTheModelDecidesAndIsNeverCalledOff() {
    show { ReasoningEffortSelector(ReasoningState(supported = true, levels = listOf("low"), `override` = "off"), true, {}) }
    compose.onNodeWithText("Au choix du modèle").assertIsSelected()
    compose.onNodeWithText("Désactivé").assertDoesNotExist()
  }

  @Test
  fun theDaemonsListIsUsedAsItIsAndAnOlderDaemonKeepsItsOwn() {
    assertEquals(listOf("default", "low"), reasoningChoices(full.copy(choices = listOf("default", "low"))))
    assertEquals(
      listOf("default", "off", "low", "max"),
      reasoningChoices(ReasoningState(supported = true, levels = listOf("off", "low", "max"))),
    )
    assertFalse(showsReasoning(null))
    assertFalse(showsReasoning(ReasoningState()))
    assertTrue(showsReasoning(ReasoningState(choices = listOf("default"))))
  }

  @Test
  fun aModelWithoutKnownLevelsExplainsItselfAndLeadsToItsDetails() {
    var opened = 0
    var reasoning by mutableStateOf(ReasoningState(configurable = true, choices = listOf("default")))
    show { ReasoningEffortSelector(reasoning, true, {}, onSetLevels = { opened++ }) }
    compose.onNodeWithText(label(R.string.reasoning_unknown_levels)).assertIsDisplayed()
    compose.onNodeWithText(label(R.string.reasoning_set_levels)).performClick()
    compose.runOnIdle {
      assertEquals(1, opened)
      reasoning = reasoning.copy(configurable = false)
    }
    compose.onNodeWithText(label(R.string.reasoning_no_levels)).assertIsDisplayed()
    compose.onNodeWithText(label(R.string.reasoning_set_levels)).assertDoesNotExist()
  }

  private fun pill(group: Int, choice: String) =
    compose.onNodeWithContentDescription(label(R.string.model_fact_choice, label(group), choice))

  @Test
  fun eachFactIsAutoYesOrNoAndAutoShowsTheServicesWord() {
    var row by mutableStateOf(ProviderModelItem("m", vision = false, reasoningLevels = listOf("low")))
    show { ModelOverrideEditor(row, enabled = true, onChange = { row = row.withOverride(it) }) }
    pill(R.string.model_fact_images, "Auto (service : non)").assertIsSelected().assertTouchHeightIsEqualTo(48.dp)
    pill(R.string.model_fact_video, "Auto").assertIsSelected()
    compose.onNodeWithText(label(R.string.model_details_note)).assertIsDisplayed()
    compose.onNodeWithText(label(R.string.model_fact_set_by_you)).assertDoesNotExist()

    pill(R.string.model_fact_images, "Oui").performClick()
    pill(R.string.model_fact_images, "Oui").assertIsSelected()
    compose.onNodeWithText(label(R.string.model_fact_set_by_you)).assertIsDisplayed()
    compose.runOnIdle {
      assertEquals(ModelOverride(mapOf(ModelFact.Vision to true)), row.overrides)
      assertEquals(ReportedFacts(mapOf(ModelFact.Vision to false)), row.reported)
    }
    pill(R.string.model_fact_images, "Auto (service : non)").performClick()
    compose.runOnIdle { assertTrue(row.overrides.isEmpty) }

    pill(R.string.model_levels_title, "Auto (Faible)").assertIsSelected()
    pill(R.string.model_levels_title, "Activée").assertDoesNotExist()
    pill(R.string.model_levels_title, "Élevée").performClick()
    pill(R.string.model_levels_title, "Sans réflexion").performClick()
    pill(R.string.model_levels_title, "Élevée").assertIsOn()
    compose.runOnIdle { assertEquals(listOf("none", "high"), row.overrides.reasoningLevels) }

    pill(R.string.model_field_title, "thinking").assertDoesNotExist()
    compose.onNodeWithText(label(R.string.model_advanced)).performClick()
    pill(R.string.model_field_title, "Auto (reasoning_effort)").assertIsSelected()
    // The daemon rejects 'high' in the on/off field. The levels go back to Auto, as the line says.
    compose.onNodeWithText(label(R.string.model_field_resets)).assertIsDisplayed()
    pill(R.string.model_field_title, "thinking").performClick()
    compose.runOnIdle { assertEquals(ModelOverride(reasoningField = "thinking"), row.overrides) }
    compose.onNodeWithText(label(R.string.model_field_resets)).assertDoesNotExist()

    pill(R.string.model_fact_reasoning, "Non").performClick()
    pill(R.string.model_levels_title, "Activée").assertIsNotEnabled()
  }

  @Test
  fun nativeGeminiOnlyOffersItsFixedFieldLevels() {
    val row = ProviderModelItem("m", reasoningProtocol = "gemini", reasoningLevels = listOf("on", "max"))
    assertEquals(listOf("minimal", "low", "medium", "high", "xhigh"), offeredLevels(row))
    assertTrue("max" in offeredLevels(ProviderModelItem("gemini-4-neon")))
    show { ModelDetailRoute(FakeKepikApi(), "google", "m", ProviderModelItem("m"), null, true, {}, {}, {}) }
    pill(R.string.model_levels_title, "Très élevée").assertIsDisplayed()
    pill(R.string.model_levels_title, "Sans réflexion").assertDoesNotExist()
    pill(R.string.model_levels_title, "Max").assertDoesNotExist()
    compose.onNodeWithText(label(R.string.model_advanced)).assertDoesNotExist()
  }

  @Test
  fun aDefaultGeminiSessionSavesWithItsEmptyProviderAndNoField() {
    val sent = mutableListOf<Pair<String, JsonObject>>()
    val fake = FakeKepikApi(latencyMillis = 0)
    val client = object : KepikApi by fake {
      override suspend fun providersSetModelOverride(
        provider: String, model: String, patch: JsonObject, sessionId: String?,
      ): ModelOverrideResult {
        sent += provider to patch
        return fake.providersSetModelOverride(provider, model, patch, sessionId)
      }
    }
    show { ModelDetailRoute(client, "", "m", ProviderModelItem("m"), null, true, {}, {}, {}, sessionProtocol = "gemini") }
    compose.onNodeWithText(label(R.string.model_advanced)).assertDoesNotExist()
    pill(R.string.model_levels_title, "Max").assertDoesNotExist()
    pill(R.string.model_levels_title, "Élevée").performClick()
    compose.runOnIdle {
      assertEquals("" to WireJson.parseToJsonElement("""{"reasoning_levels":["high"]}"""), sent.single())
    }
  }

  @Test
  fun requestFieldsAndLevelsCannotFormAnInvalidPatch() {
    var row by mutableStateOf(ProviderModelItem("m").withOverride(ModelOverride(reasoningField = "thinking")))
    show { ModelOverrideEditor(row, true, { row = row.withOverride(it) }) }
    pill(R.string.model_levels_title, "Élevée").assertDoesNotExist()
    pill(R.string.model_levels_title, "Activée").performClick()
    // A field that can carry the levels keeps them.
    pill(R.string.model_field_title, "reasoning").performClick()
    pill(R.string.model_levels_title, "Élevée").performClick()
    compose.runOnIdle { assertEquals(listOf("high", "on"), row.overrides.reasoningLevels) }
    pill(R.string.model_field_title, "reasoning_effort").performClick()
    compose.runOnIdle { assertEquals(ModelOverride(reasoningField = "reasoning_effort"), row.overrides) }
    pill(R.string.model_levels_title, "Activée").assertDoesNotExist()
  }

  @Test
  fun nativeReasoningIsReadOnlyAndOtherFactsRemainEditable() {
    var next: ModelOverride? = null
    val model = ProviderModelItem(
      id = "m",
      reasoning = true,
      reasoningLevels = listOf("low", "max"),
      reasoningConfigurable = false,
    )
    show { ModelOverrideEditor(model, enabled = true, onChange = { next = it }) }
    compose.onNodeWithText(label(R.string.model_native_reasoning)).assertIsDisplayed()
    compose.onNodeWithText("Faible, Max").assertIsDisplayed()
    pill(R.string.model_fact_reasoning, "Oui").assertDoesNotExist()
    compose.onNodeWithText(label(R.string.model_advanced)).assertDoesNotExist()
    pill(R.string.model_fact_images, "Oui").performClick()
    compose.runOnIdle { assertEquals(true, next?.facts?.get(ModelFact.Vision)) }
  }

  @Test
  fun aModelNamespaceNeverIdentifiesASecondModel() {
    val bare = ProviderModelItem("m")
    val scoped = ProviderModelItem("org/m")
    assertNull(findModelRow(listOf(bare), "org/m", "custom-1"))
    assertEquals(scoped, findModelRow(listOf(bare, scoped), "org/m", "custom-1"))
    assertEquals(bare, findModelRow(listOf(bare), "deepseek/m", "deepseek"))
  }

  @Test
  fun removingTheLastLevelReturnsToAuto() {
    assertEquals(listOf("low", "max"), toggleLevel(listOf("max"), "low"))
    assertNull(toggleLevel(listOf("low"), "low"))
  }

  @Test
  fun aSavedModelSendsOnlyTheChangedKeyAndShowsTheReturnedRow() {
    val sent = mutableListOf<JsonObject>()
    val changed = mutableListOf<ProviderModelItem>()
    val fake = FakeKepikApi(latencyMillis = 0)
    val client = object : KepikApi by fake {
      override suspend fun providersSetModelOverride(
        provider: String, model: String, patch: JsonObject, sessionId: String?,
      ): ModelOverrideResult {
        sent += patch
        assertEquals("s-active", sessionId)
        return fake.providersSetModelOverride(provider, model, patch, sessionId)
      }
    }
    var statuses = 0
    show {
      ModelDetailRoute(
        client = client,
        providerId = "deepseek",
        modelId = "deepseek/deepseek-chat",
        initialRow = null,
        savedOverride = null,
        connected = true,
        onStatusUpdated = { statuses++ },
        onRowChanged = { changed += checkNotNull(it.row) },
        sessionId = "s-active",
        onBack = {},
      )
    }
    compose.waitForIdle()
    pill(R.string.model_fact_images, "Oui").performClick()
    compose.waitForIdle()
    pill(R.string.model_fact_images, "Oui").assertIsSelected()
    compose.runOnIdle {
      assertEquals(listOf(WireJson.parseToJsonElement("""{"vision":true}""")), sent)
      assertEquals("deepseek-chat" to true, changed.single().let { it.id to it.vision })
      assertEquals(2, statuses)
    }
  }

  @Test
  fun aFailedSaveKeepsTheOldChoiceAndSaysWhy() {
    val client = object : KepikApi by FakeKepikApi(latencyMillis = 0) {
      override suspend fun providersSetModelOverride(
        provider: String, model: String, patch: JsonObject, sessionId: String?,
      ): ModelOverrideResult =
        error("daemon refused")
    }
    show {
      ModelDetailRoute(client, "p", "m", ProviderModelItem("m"), null, true, {}, { error("must not report") }, {})
    }
    pill(R.string.model_fact_images, "Oui").performClick()
    compose.onNodeWithText("daemon refused").assertIsDisplayed()
    pill(R.string.model_fact_images, "Auto").assertIsSelected()
  }

  @Test
  fun tapsShowAtOnceAndAreSentInOrder() {
    val sent = mutableListOf<JsonObject>()
    val gates = List(3) { CompletableDeferred<Unit>() }
    val fake = FakeKepikApi(latencyMillis = 0)
    val client = object : KepikApi by fake {
      override suspend fun providersSetModelOverride(
        provider: String, model: String, patch: JsonObject, sessionId: String?,
      ): ModelOverrideResult {
        gates[sent.size.also { sent += patch }].await()
        return fake.providersSetModelOverride(provider, model, patch, sessionId).copy(row = null)
      }
    }
    var open by mutableStateOf(true)
    show { if (open) ModelDetailRoute(client, "p", "m", ProviderModelItem("m"), null, true, {}, {}, {}) }
    pill(R.string.model_fact_images, "Oui").performClick()
    pill(R.string.model_fact_images, "Oui").assertIsSelected()
    pill(R.string.model_fact_images, "Non").performClick()
    pill(R.string.model_fact_audio, "Oui").performClick()
    pill(R.string.model_fact_images, "Non").assertIsSelected()
    pill(R.string.model_fact_audio, "Oui").assertIsSelected()
    fun json(text: String) = WireJson.parseToJsonElement(text)
    compose.runOnIdle { assertEquals(listOf(json("""{"vision":true}""")), sent) }
    // Leaving the page keeps what was already shown as chosen.
    compose.runOnIdle { open = false }
    compose.runOnIdle { gates.forEach { it.complete(Unit) } }
    compose.waitForIdle()
    assertEquals(listOf(json("""{"vision":true}"""), json("""{"vision":false,"audio":true}""")), sent)
  }

  @Test
  fun aFailedListIsNotAMissingModelAndCanBeRetried() {
    var answer: () -> List<ProviderModelItem> = { error("network down") }
    val stored = ModelOverride(mapOf(ModelFact.Audio to true))
    val fake = FakeKepikApi(latencyMillis = 0)
    val client = object : KepikApi by fake {
      override suspend fun providersConnect(
        provider: String, refresh: Boolean, manualReload: Boolean, manualModel: String?,
      ): ProviderConnectResult {
        val result = fake.providersConnect("deepseek", refresh, manualReload)
        return result.copy(models = answer(), status = result.status.copy(overrides = mapOf("p" to mapOf("m" to stored))))
      }
    }
    var connected by mutableStateOf(true)
    val before = ModelOverride(mapOf(ModelFact.Vision to true))
    show { ModelDetailRoute(client, "p", "m", null, before, connected, {}, {}, {}) }
    val missing = label(R.string.model_details_missing)
    compose.onNodeWithText("network down").assertIsDisplayed()
    compose.onNodeWithText(missing).assertDoesNotExist()
    pill(R.string.model_fact_images, "Oui").assertIsSelected()
    // A list without the model is another matter, and brings the saved choices of now.
    answer = { emptyList() }
    compose.onNodeWithText(label(R.string.action_retry)).performClick()
    compose.onNodeWithText(missing).assertIsDisplayed()
    compose.onNodeWithText("network down").assertDoesNotExist()
    compose.onNodeWithText(label(R.string.action_retry)).assertDoesNotExist()
    pill(R.string.model_fact_images, "Auto").assertIsSelected()
    pill(R.string.model_fact_audio, "Oui").assertIsSelected()
  }

  @Test
  fun aReconnectionAsksForTheListAgain() {
    var calls = 0
    val fake = FakeKepikApi(latencyMillis = 0)
    val client = object : KepikApi by fake {
      override suspend fun providersConnect(
        provider: String, refresh: Boolean, manualReload: Boolean, manualModel: String?,
      ): ProviderConnectResult {
        if (calls++ == 0) error("network down")
        return fake.providersConnect(provider, refresh, manualReload).copy(models = listOf(ProviderModelItem("m", vision = true)))
      }
    }
    var connected by mutableStateOf(true)
    show { ModelDetailRoute(client, "deepseek", "m", null, null, connected, {}, {}, {}) }
    compose.onNodeWithText("network down").assertIsDisplayed()
    compose.runOnIdle { connected = false }
    compose.runOnIdle { connected = true }
    pill(R.string.model_fact_images, "Auto (service : oui)").assertIsSelected()
    compose.onNodeWithText("network down").assertDoesNotExist()
  }

  @Test
  fun aNewPreviewOrARotationKeepsTheChoicesOfTheSameAddress() {
    var saved: Pair<List<String>, Map<String, JsonObject>>? = null
    val fake = FakeKepikApi(latencyMillis = 0)
    val client = object : KepikApi by fake {
      override suspend fun providersSaveCustom(
        previewId: String,
        replace: Boolean,
        hidden: List<String>,
        key: String?,
        overrides: Map<String, JsonObject>,
      ): ProviderStatusSnapshot {
        saved = hidden to overrides
        return fake.providersSaveCustom(previewId, replace, hidden, key, overrides)
      }
    }
    val restoration = StateRestorationTester(compose)
    restoration.setContent {
      KepikTheme(accent = KepikAccent.Iris, reduceMotion = true) {
        Column(Modifier.verticalScroll(rememberScrollState())) {
          CustomProviderWizardView(client, connected = true, onSaved = {}, onBack = {})
        }
      }
    }
    fun field(id: Int) = compose.onNode(hasSetTextAction() and hasText(label(id)))
    fun back() = compose.onNodeWithContentDescription(label(R.string.action_back)).performClick()
    fun preview() {
      compose.onNodeWithText(label(R.string.providers_custom_preview)).performScrollTo().performClick()
      compose.waitForIdle()
    }
    fun save() {
      compose.onNodeWithText(label(R.string.providers_custom_save)).performScrollTo().performClick()
      compose.waitForIdle()
    }
    val expected =
      listOf("custom-model-1") to mapOf("custom-model-2" to WireJson.parseToJsonElement("""{"vision":true}"""))
    field(R.string.providers_custom_name_label).performTextInput("Mon service")
    field(R.string.providers_custom_url_label).performTextInput("http://localhost:9/v1")
    preview()
    val first = dev.kepik.mobile.ui.components.formatModelDisplayName("custom-model-1", "custom-model-1")
    compose.onNodeWithText(first).performClick()
    compose.onNode(detailsOf("custom-model-2")).performClick()
    pill(R.string.model_fact_images, "Oui").performClick()
    back()
    back()
    field(R.string.providers_custom_name_label).performTextInput(" bis")
    preview()
    save()
    assertEquals(expected, saved)

    saved = null
    restoration.emulateSavedInstanceStateRestore()
    preview()
    save()
    assertEquals(expected, saved)

    // Another address is another service.
    back()
    field(R.string.providers_custom_url_label).performTextInput("/other")
    preview()
    save()
    assertEquals(emptyList<String>() to emptyMap<String, JsonObject>(), saved)
  }

  @Test
  fun choicesMadeWhileAddingAProviderAreSentWithIt() {
    var sent: Map<String, JsonObject>? = null
    var saved: ProviderStatusSnapshot? = null
    val fake = FakeKepikApi(latencyMillis = 0)
    val client = object : KepikApi by fake {
      override suspend fun providersSaveCustom(
        previewId: String,
        replace: Boolean,
        hidden: List<String>,
        key: String?,
        overrides: Map<String, JsonObject>,
      ): ProviderStatusSnapshot {
        sent = overrides
        return fake.providersSaveCustom(previewId, replace, hidden, key, overrides)
      }
    }
    show { CustomProviderWizardView(client, connected = true, onSaved = { saved = it }, onBack = {}) }
    compose.onNode(hasSetTextAction() and hasText(label(R.string.providers_custom_name_label))).performTextInput("Mon service")
    compose.onNode(hasSetTextAction() and hasText(label(R.string.providers_custom_url_label))).performTextInput("http://localhost:9/v1")
    compose.onNodeWithText(label(R.string.providers_custom_preview)).performScrollTo().performClick()
    compose.waitForIdle()
    compose.onNode(detailsOf("custom-model-2")).performClick()
    pill(R.string.model_fact_images, "Oui").performClick()
    pill(R.string.model_fact_audio, "Non").performClick()
    compose.onNodeWithContentDescription(label(R.string.action_back)).performClick()
    compose.onNodeWithText(label(R.string.providers_custom_save)).performScrollTo().performClick()
    compose.waitForIdle()
    assertEquals(
      mapOf("custom-model-2" to WireJson.parseToJsonElement("""{"vision":true,"audio":false}""")),
      sent,
    )
    val stored = checkNotNull(saved).overrides.values.single()
    assertEquals(mapOf(ModelFact.Vision to true, ModelFact.Audio to false), stored["custom-model-2"]?.facts)
  }

  private fun detailsOf(model: String): SemanticsMatcher {
    val name = dev.kepik.mobile.ui.components.formatModelDisplayName(model, model)
    val wanted = label(R.string.model_details_open, name)
    return SemanticsMatcher("details of $model") { node ->
      node.config.getOrNull(SemanticsProperties.ContentDescription)?.contains(wanted) == true
    }
  }

  @Test
  fun theComposerSaysWhatTheModelWillNotReceive() {
    val image = AttachmentItem(id = "i", name = "photo.png", mediaType = "image/png")
    fun inputs(source: FactSource) = ComposerInputs(vision = InputFact(false, source, sendable = true))
    var state by mutableStateOf(
      SessionUiState(
        sessionId = "s",
        connection = ConnectionState.Connected,
        loading = false,
        transcript = SessionTranscript(model = "m", composerInputs = inputs(FactSource.Person)),
      ),
    )
    compose.setContent {
      KepikTheme(accent = KepikAccent.Iris, reduceMotion = true) {
        ActiveSessionWorkspaceContent(
          state = state,
          knownProjects = emptyList(),
          hasBackgroundActivity = false,
          topCallbacks = WorkspaceTopCallbacks({}, {}, {}, {}),
          actions = WorkspaceSessionActions(),
        )
      }
    }
    val refused = label(R.string.notice_images_refused)
    val remark = label(R.string.notice_images_unsupported)
    compose.onNodeWithText(refused).assertDoesNotExist()
    compose.runOnIdle { state = state.copy(pendingAttachments = listOf(image)) }
    compose.onNodeWithText(refused).assertIsDisplayed()
    compose.runOnIdle { state = state.copy(transcript = state.transcript.copy(composerInputs = inputs(FactSource.Service))) }
    compose.onNodeWithText(remark).assertIsDisplayed()
    compose.runOnIdle { state = state.copy(transcript = state.transcript.copy(composerInputs = null)) }
    compose.onNodeWithText(remark).assertDoesNotExist()
  }
}
