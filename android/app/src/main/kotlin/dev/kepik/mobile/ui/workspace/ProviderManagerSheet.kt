package dev.kepik.mobile.ui.workspace

import androidx.compose.animation.AnimatedContent
import androidx.compose.animation.AnimatedVisibility
import androidx.compose.animation.EnterTransition
import androidx.compose.animation.ExitTransition
import androidx.compose.animation.fadeIn
import androidx.compose.animation.fadeOut
import androidx.compose.animation.togetherWith
import androidx.compose.foundation.BorderStroke
import androidx.compose.foundation.background
import androidx.compose.foundation.clickable
import androidx.compose.foundation.layout.Arrangement
import androidx.compose.foundation.layout.Box
import androidx.compose.foundation.layout.Column
import androidx.compose.foundation.layout.PaddingValues
import androidx.compose.foundation.layout.Row
import androidx.compose.foundation.layout.Spacer
import androidx.compose.foundation.layout.fillMaxWidth
import androidx.compose.foundation.layout.height
import androidx.compose.foundation.layout.heightIn
import androidx.compose.foundation.layout.navigationBarsPadding
import androidx.compose.foundation.layout.padding
import androidx.compose.foundation.layout.size
import androidx.compose.foundation.layout.width
import androidx.compose.foundation.rememberScrollState
import androidx.compose.foundation.shape.CircleShape
import androidx.compose.foundation.shape.RoundedCornerShape
import androidx.compose.foundation.text.BasicTextField
import androidx.compose.foundation.text.input.clearText
import androidx.compose.foundation.text.input.TextFieldState
import androidx.compose.foundation.verticalScroll
import androidx.compose.material3.BottomSheetDefaults
import androidx.compose.material3.Button
import androidx.compose.material3.ButtonDefaults
import androidx.compose.material3.Checkbox
import androidx.compose.material3.CircularProgressIndicator
import androidx.compose.material3.ExperimentalMaterial3Api
import androidx.compose.material3.FilledTonalButton
import androidx.compose.material3.HorizontalDivider
import androidx.compose.material3.IconButton
import androidx.compose.material3.MaterialTheme
import androidx.compose.material3.ModalBottomSheet
import androidx.compose.material3.OutlinedButton
import androidx.compose.material3.OutlinedSecureTextField
import androidx.compose.material3.OutlinedTextField
import androidx.compose.material3.SheetValue
import androidx.compose.material3.Surface
import androidx.compose.material3.Switch
import androidx.compose.material3.Text
import androidx.compose.material3.TextButton
import androidx.compose.material3.rememberBottomSheetState
import androidx.compose.runtime.Composable
import androidx.compose.runtime.LaunchedEffect
import androidx.compose.runtime.getValue
import androidx.compose.runtime.mutableStateOf
import androidx.compose.runtime.remember
import androidx.compose.runtime.rememberCoroutineScope
import androidx.compose.runtime.saveable.Saver
import androidx.compose.runtime.saveable.rememberSaveable
import androidx.compose.runtime.setValue
import androidx.compose.ui.Alignment
import androidx.compose.ui.Modifier
import androidx.compose.ui.draw.clip
import androidx.compose.ui.graphics.SolidColor
import androidx.compose.ui.res.stringResource
import androidx.compose.ui.text.font.FontWeight
import androidx.compose.ui.text.style.TextOverflow
import androidx.compose.ui.unit.dp
import dev.kepik.mobile.R
import dev.kepik.mobile.data.CustomProviderPreview
import dev.kepik.mobile.data.KepikApi
import dev.kepik.mobile.data.ModelOverride
import dev.kepik.mobile.data.ModelOverrideResult
import dev.kepik.mobile.data.ModelsCatalog
import dev.kepik.mobile.data.ProviderAccountInfo
import dev.kepik.mobile.data.ProviderModelItem
import dev.kepik.mobile.data.ProviderPresetInfo
import dev.kepik.mobile.data.ProviderStatusSnapshot
import dev.kepik.mobile.data.ReasoningState
import dev.kepik.mobile.data.WireJson
import dev.kepik.mobile.data.overrideSlot
import dev.kepik.mobile.data.parseModelOverride
import dev.kepik.mobile.ui.components.KepikIcons
import dev.kepik.mobile.ui.components.KepikSymbol
import dev.kepik.mobile.ui.components.ProviderMark
import dev.kepik.mobile.ui.components.formatModelDisplayName
import dev.kepik.mobile.ui.theme.KepikMotion
import dev.kepik.mobile.ui.theme.KepikShapes
import dev.kepik.mobile.ui.theme.KepikTextStyles
import dev.kepik.mobile.ui.theme.KepikTheme
import dev.kepik.mobile.ui.theme.rememberReducedMotion
import java.util.Locale
import kotlin.math.roundToInt
import kotlinx.coroutines.CancellationException
import kotlinx.coroutines.NonCancellable
import kotlinx.coroutines.launch
import kotlinx.coroutines.withContext
import kotlinx.serialization.json.JsonObject

private sealed interface ProviderSheetRoute {
  data object Sources : ProviderSheetRoute

  data class Models(val providerId: String, val providerLabel: String) : ProviderSheetRoute

  data object ConnectionsManager : ProviderSheetRoute

  data class ProviderDetail(val providerId: String) : ProviderSheetRoute

  data object CustomWizard : ProviderSheetRoute

  /** [row] is null when the model was not picked from a loaded list. */
  data class ModelDetail(
    val providerId: String,
    val modelId: String,
    val row: ProviderModelItem?,
    val back: ProviderSheetRoute,
  ) : ProviderSheetRoute
}

/** A rotation keeps the person in the wizard, where a draft can be lost. Other pages reload. */
private val RouteSaver =
  Saver<ProviderSheetRoute, Boolean>(
    save = { it is ProviderSheetRoute.CustomWizard },
    restore = { if (it) ProviderSheetRoute.CustomWizard else ProviderSheetRoute.Sources },
  )

/**
 * Multi-provider model picker and connections manager modal bottom sheet mirroring Kepik Desktop's
 * `models.rs` + `panels.rs` + `panels/accounts.rs` + `panels/custom.rs`.
 */
@OptIn(ExperimentalMaterial3Api::class)
@Composable
fun ProviderModelPickerSheet(
  client: KepikApi,
  currentModel: String?,
  currentProvider: String?,
  legacyModels: ModelsCatalog?,
  loadingLegacyModels: Boolean,
  onSelectLegacyModel: (String) -> Unit,
  initialStatus: ProviderStatusSnapshot?,
  reasoning: ReasoningState?,
  connected: Boolean,
  busy: Boolean,
  onSelectProviderModel: (providerId: String, modelId: String) -> Unit,
  onSelectReasoning: (String) -> Unit,
  onStatusUpdated: (ProviderStatusSnapshot) -> Unit,
  onDismiss: () -> Unit,
  modifier: Modifier = Modifier,
  onReloadLegacyModels: () -> Unit = {},
  onModelFactsChanged: (ModelOverrideResult) -> Unit = {},
  sessionId: String? = null,
) {
  val sheetState =
    rememberBottomSheetState(
      initialValue = SheetValue.Hidden,
      enabledValues = setOf(SheetValue.Hidden, SheetValue.Expanded),
    )
  val scope = rememberCoroutineScope()
  val reducedMotion = rememberReducedMotion()

  var status by remember { mutableStateOf(initialStatus) }
  var route by
    rememberSaveable(stateSaver = RouteSaver) { mutableStateOf<ProviderSheetRoute>(ProviderSheetRoute.Sources) }

  var loadingStatus by remember { mutableStateOf(initialStatus == null && connected) }
  var statusError by remember { mutableStateOf<String?>(null) }

  var modelsQuery by rememberSaveable { mutableStateOf("") }
  var connectionsQuery by rememberSaveable { mutableStateOf("") }
  var actionBusy by remember { mutableStateOf(false) }
  var detailError by remember { mutableStateOf<String?>(null) }

  var statusAttempt by remember { mutableStateOf(0) }
  LaunchedEffect(client, connected, statusAttempt) {
    if (!connected) {
      loadingStatus = false
      return@LaunchedEffect
    }
    loadingStatus = true
    statusError = null
    try {
      val fresh = client.providersStatus()
      status = fresh
      onStatusUpdated(fresh)
    } catch (cancellation: CancellationException) {
      throw cancellation
    } catch (failure: Exception) {
      statusError = failure.message ?: failure.toString()
      route = ProviderSheetRoute.Sources
    } finally {
      loadingStatus = false
    }
  }

  val detailModel = reasoning?.model?.takeIf { it.isNotBlank() } ?: currentModel
  val openCurrentModel: (() -> Unit)? =
    if (detailModel.isNullOrBlank()) null
    else {
      {
        route =
          ProviderSheetRoute.ModelDetail(
            providerId = reasoning?.provider ?: currentProvider.orEmpty(),
            modelId = detailModel,
            row = reasoning?.row?.takeIf { it.id == detailModel },
            back = route,
          )
      }
    }

  ModalBottomSheet(
    onDismissRequest = onDismiss,
    sheetState = sheetState,
    shape = KepikShapes.Sheet,
    containerColor = MaterialTheme.colorScheme.surfaceContainerLow,
    dragHandle = { BottomSheetDefaults.DragHandle() },
    modifier = modifier,
  ) {
    // Older daemons and installations without vault access still support "models".
    if (statusError != null) {
      ModelReasoningSheetContent(
        currentModel = currentModel,
        modelsCatalog = legacyModels,
        loadingModels = loadingLegacyModels,
        reasoning = reasoning,
        connected = connected,
        busy = busy,
        onSelectModel = { model ->
          onSelectLegacyModel(model)
          onDismiss()
        },
        onSelectReasoning = onSelectReasoning,
        providerNotice = statusError,
        onRetryProviders = {
          statusAttempt++
          onReloadLegacyModels()
        },
      )
      return@ModalBottomSheet
    }
    AnimatedContent(
      targetState = route,
      transitionSpec = {
        if (reducedMotion) {
          EnterTransition.None togetherWith ExitTransition.None
        } else {
          fadeIn(KepikMotion.fastEffects()) togetherWith fadeOut(KepikMotion.fastEffects())
        }
      },
      label = "provider-sheet-route",
    ) { currentRoute ->
      when (currentRoute) {
        is ProviderSheetRoute.Sources -> {
          ProviderPickerSourcesContent(
            status = status,
            currentModel = currentModel,
            reasoning = reasoning,
            connected = connected,
            busy = busy || actionBusy,
            loading = loadingStatus,
            error = statusError,
            onSelectSource = { sourceId, sourceLabel ->
              modelsQuery = ""
              route = ProviderSheetRoute.Models(sourceId, sourceLabel)
            },
            onSelectReasoning = onSelectReasoning,
            onAddConnection = {
              connectionsQuery = ""
              detailError = null
              route = ProviderSheetRoute.ConnectionsManager
            },
            onRetry = { statusAttempt++ },
            onSetLevels = openCurrentModel,
            modifier =
              Modifier.verticalScroll(rememberScrollState()).navigationBarsPadding(),
          )
        }

        is ProviderSheetRoute.Models -> {
          // Keep the catalogue and its request tied to one source, including during
          // outgoing animations. A late reply cannot populate a different source.
          var models by remember(currentRoute) { mutableStateOf<List<ProviderModelItem>>(emptyList()) }
          var loadingModels by remember(currentRoute) { mutableStateOf(connected && models.isEmpty()) }
          var modelsError by remember(currentRoute) { mutableStateOf<String?>(null) }
          var modelsNotice by remember(currentRoute) { mutableStateOf<String?>(null) }
          var reload by remember(currentRoute) { mutableStateOf(0) }
          LaunchedEffect(client, connected, route, reload) {
            if (!connected || route != currentRoute) {
              loadingModels = false
              return@LaunchedEffect
            }
            loadingModels = true
            modelsError = null
            try {
              val result =
                client.providersConnect(
                  currentRoute.providerId,
                  refresh = reload > 0,
                  manualReload = reload > 0,
                )
              if (route != currentRoute) return@LaunchedEffect
              status = result.status
              onStatusUpdated(result.status)
              models = result.models
              modelsNotice = result.notice?.takeIf { it.isNotBlank() }
            } catch (cancellation: CancellationException) {
              throw cancellation
            } catch (failure: Exception) {
              models = emptyList()
              modelsNotice = null
              modelsError = failure.message ?: failure.toString()
            } finally {
              loadingModels = false
            }
          }
          ProviderModelsView(
            providerId = currentRoute.providerId,
            providerLabel =
              currentRoute.providerLabel.ifBlank {
                stringResource(R.string.providers_default_connection)
              },
            models = models,
            currentModel = currentModel.takeIf { overrideSlot(currentRoute.providerId) == overrideSlot(currentProvider) },
            query = modelsQuery,
            onQueryChange = { modelsQuery = it },
            reasoning = reasoning,
            loading = loadingModels,
            connected = connected,
            busy = busy || actionBusy || loadingModels || route != currentRoute,
            error = modelsError,
            onSelectModel = { modelId ->
              onSelectProviderModel(currentRoute.providerId, modelId)
              onDismiss()
            },
            onSelectReasoning = onSelectReasoning,
            onReload = { reload++ },
            onOpenModel = { row ->
              route = ProviderSheetRoute.ModelDetail(currentRoute.providerId, row.id, row, currentRoute)
            },
            onSetLevels = openCurrentModel,
            onOpenConnections = {
              connectionsQuery = ""
              detailError = null
              route = ProviderSheetRoute.ConnectionsManager
            },
            onBack = {
              route = ProviderSheetRoute.Sources
            },
            notice = modelsNotice,
            modifier =
              Modifier.verticalScroll(rememberScrollState()).navigationBarsPadding(),
          )
        }

        is ProviderSheetRoute.ConnectionsManager -> {
          ProviderConnectionsManagerContent(
            status = status,
            query = connectionsQuery,
            onQueryChange = { connectionsQuery = it },
            onSelectProvider = { preset ->
              detailError = null
              route = ProviderSheetRoute.ProviderDetail(preset.id)
            },
            onAddCustomProvider = {
              detailError = null
              route = ProviderSheetRoute.CustomWizard
            },
            onBack = {
              route = ProviderSheetRoute.Sources
            },
            loading = loadingStatus,
            error = statusError,
            modifier =
              Modifier.verticalScroll(rememberScrollState()).navigationBarsPadding(),
          )
        }

        is ProviderSheetRoute.ProviderDetail -> {
          val preset =
            status?.allProviders()?.firstOrNull { it.id == currentRoute.providerId }
          if (preset == null) {
            LaunchedEffect(Unit) { route = ProviderSheetRoute.ConnectionsManager }
          } else {
            val pool = status?.profiles?.get(preset.id)
            val isConnected = status?.isProviderConnected(preset.id) == true
            val hasSavedKey =
              pool?.accounts?.isNotEmpty() == true
            ProviderDetailView(
              preset = preset,
              pool = pool,
              isConnected = isConnected,
              hasSavedKey = hasSavedKey,
              busy = actionBusy || !connected,
              error = detailError,
              onSaveKey = { key ->
                scope.launch {
                  actionBusy = true
                  detailError = null
                  try {
                    val updated = client.providersSaveKey(preset.id, key)
                    status = updated
                    onStatusUpdated(updated)
                  } catch (cancellation: CancellationException) {
                    throw cancellation
                  } catch (failure: Exception) {
                    detailError = failure.message
                  } finally {
                    actionBusy = false
                  }
                }
              },
              onForgetKey = {
                scope.launch {
                  actionBusy = true
                  detailError = null
                  try {
                    val updated = client.providersForgetKey(preset.id)
                    status = updated
                    onStatusUpdated(updated)
                  } catch (cancellation: CancellationException) {
                    throw cancellation
                  } catch (failure: Exception) {
                    detailError = failure.message
                  } finally {
                    actionBusy = false
                  }
                }
              },
              onSelectAccount = { accountId ->
                scope.launch {
                  actionBusy = true
                  detailError = null
                  try {
                    val updated = client.providersSelectAccount(preset.id, accountId)
                    status = updated
                    onStatusUpdated(updated)
                  } catch (cancellation: CancellationException) {
                    throw cancellation
                  } catch (failure: Exception) {
                    detailError = failure.message
                  } finally {
                    actionBusy = false
                  }
                }
              },
              onAutoSwitch = { enabled ->
                scope.launch {
                  actionBusy = true
                  detailError = null
                  try {
                    val updated = client.providersAutoSwitch(preset.id, enabled)
                    status = updated
                    onStatusUpdated(updated)
                  } catch (cancellation: CancellationException) {
                    throw cancellation
                  } catch (failure: Exception) {
                    detailError = failure.message
                  } finally {
                    actionBusy = false
                  }
                }
              },
              onRemoveAccount = { accountId ->
                scope.launch {
                  actionBusy = true
                  detailError = null
                  try {
                    val updated = client.providersRemoveAccount(preset.id, accountId)
                    status = updated
                    onStatusUpdated(updated)
                  } catch (cancellation: CancellationException) {
                    throw cancellation
                  } catch (failure: Exception) {
                    detailError = failure.message
                  } finally {
                    actionBusy = false
                  }
                }
              },
              onRemoveCustom = {
                scope.launch {
                  actionBusy = true
                  detailError = null
                  try {
                    val updated =
                      client.providersRemoveCustom(preset.id, preset.revision.orEmpty())
                    status = updated
                    onStatusUpdated(updated)
                    route = ProviderSheetRoute.ConnectionsManager
                  } catch (cancellation: CancellationException) {
                    throw cancellation
                  } catch (failure: Exception) {
                    detailError = failure.message
                  } finally {
                    actionBusy = false
                  }
                }
              },
              onBrowseModels = {
                modelsQuery = ""
                route = ProviderSheetRoute.Models(preset.id, preset.label)
              },
              onBack = { route = ProviderSheetRoute.ConnectionsManager },
              modifier =
                Modifier.verticalScroll(rememberScrollState()).navigationBarsPadding(),
            )
          }
        }

        is ProviderSheetRoute.ModelDetail -> {
          ModelDetailRoute(
            client = client,
            providerId = currentRoute.providerId,
            modelId = currentRoute.modelId,
            initialRow = currentRoute.row,
            sessionProtocol = reasoning?.takeIf {
              it.provider == currentRoute.providerId && it.model == currentRoute.modelId
            }?.reasoningProtocol,
            savedOverride = status?.overrides?.get(overrideSlot(currentRoute.providerId))?.get(currentRoute.modelId),
            connected = connected,
            onStatusUpdated = { updated ->
              status = updated
              onStatusUpdated(updated)
            },
            onRowChanged = onModelFactsChanged,
            sessionId = sessionId,
            onBack = { route = currentRoute.back },
            modifier =
              Modifier.verticalScroll(rememberScrollState()).navigationBarsPadding(),
          )
        }

        is ProviderSheetRoute.CustomWizard -> {
          CustomProviderWizardView(
            client = client,
            connected = connected,
            onSaved = { updated ->
              status = updated
              onStatusUpdated(updated)
              route = ProviderSheetRoute.Sources
            },
            onBack = { route = ProviderSheetRoute.ConnectionsManager },
            modifier =
              Modifier.verticalScroll(rememberScrollState()).navigationBarsPadding(),
          )
        }
      }
    }
  }
}

// ---------------------------------------------------------------------------
// View 1: Connected Providers (Sources) — exported stateless for screenshots
// ---------------------------------------------------------------------------

@Composable
fun ProviderPickerSourcesContent(
  status: ProviderStatusSnapshot?,
  currentModel: String?,
  reasoning: ReasoningState?,
  connected: Boolean,
  busy: Boolean,
  loading: Boolean,
  error: String?,
  onSelectSource: (sourceId: String, label: String) -> Unit,
  onSelectReasoning: (String) -> Unit,
  onAddConnection: () -> Unit,
  onRetry: () -> Unit,
  modifier: Modifier = Modifier,
  onSetLevels: (() -> Unit)? = null,
) {
  val colors = MaterialTheme.colorScheme
  val sources = status?.connectedSources().orEmpty()

  Column(
    modifier =
      modifier
        .fillMaxWidth()
        .padding(horizontal = 24.dp)
        .padding(top = 8.dp, bottom = 28.dp),
    verticalArrangement = Arrangement.spacedBy(18.dp),
  ) {
    Row(
      modifier = Modifier.fillMaxWidth(),
      verticalAlignment = Alignment.CenterVertically,
      horizontalArrangement = Arrangement.spacedBy(10.dp),
    ) {
      Text(
        text = stringResource(R.string.session_options_model),
        style = MaterialTheme.typography.titleLarge,
        color = colors.onSurface,
        modifier = Modifier.weight(1f),
      )
      if (loading || busy) {
        CircularProgressIndicator(modifier = Modifier.size(18.dp), strokeWidth = 2.dp)
      }
    }

    if (!currentModel.isNullOrBlank()) {
      Text(
        text = formatModelDisplayName(currentModel),
        style = MaterialTheme.typography.bodySmall,
        color = colors.onSurfaceVariant,
      )
    }

    when {
      loading && status == null -> {
        Box(
          modifier = Modifier.fillMaxWidth().padding(vertical = 20.dp),
          contentAlignment = Alignment.Center,
        ) {
          CircularProgressIndicator(modifier = Modifier.size(24.dp), strokeWidth = 2.5.dp)
        }
      }

      error != null && sources.isEmpty() -> {
        Surface(
          shape = RoundedCornerShape(16.dp),
          color = colors.errorContainer,
          contentColor = colors.onErrorContainer,
          modifier = Modifier.fillMaxWidth(),
        ) {
          Row(
            modifier = Modifier.fillMaxWidth().padding(horizontal = 14.dp, vertical = 12.dp),
            verticalAlignment = Alignment.CenterVertically,
            horizontalArrangement = Arrangement.spacedBy(10.dp),
          ) {
            KepikSymbol(glyph = KepikIcons.WARNING, contentDescription = null, size = 18.dp)
            Text(
              text = error,
              style = MaterialTheme.typography.bodySmall,
              modifier = Modifier.weight(1f),
            )
            TextButton(onClick = onRetry) {
              Text(stringResource(R.string.action_retry))
            }
          }
        }
      }

      sources.isEmpty() -> {
        Surface(
          shape = RoundedCornerShape(18.dp),
          color = colors.surfaceContainerHigh,
          modifier = Modifier.fillMaxWidth(),
        ) {
          Text(
            text = stringResource(R.string.providers_no_connections),
            style = MaterialTheme.typography.bodyMedium,
            color = colors.onSurfaceVariant,
            modifier = Modifier.padding(16.dp),
          )
        }
      }

      else -> {
        Column(verticalArrangement = Arrangement.spacedBy(2.dp)) {
          sources.forEachIndexed { index, (sourceId, rawLabel) ->
            val shape = segmentedRowShape(index, sources.size)
            val displayLabel =
              if (sourceId.isEmpty()) {
                stringResource(R.string.providers_default_connection)
              } else {
                rawLabel.ifBlank { sourceId }
              }
            val accountCount =
              status?.profiles?.get(sourceId)?.accounts?.count { it.connected } ?: 0
            val activeAccountLabel =
              status?.profiles?.get(sourceId)?.accounts?.firstOrNull { it.active && it.connected }
                ?.label

            Surface(
              shape = shape,
              color = colors.surfaceContainerHigh,
              contentColor = colors.onSurface,
              modifier =
                Modifier.fillMaxWidth()
                  .clip(shape)
                  .clickable(enabled = connected && !busy) {
                    onSelectSource(sourceId, displayLabel)
                  },
            ) {
              Row(
                modifier = Modifier.fillMaxWidth().padding(horizontal = 14.dp, vertical = 13.dp),
                verticalAlignment = Alignment.CenterVertically,
                horizontalArrangement = Arrangement.spacedBy(12.dp),
              ) {
                if (sourceId.isEmpty()) {
                  KepikSymbol(
                    glyph = KepikIcons.PLUGS_CONNECTED,
                    contentDescription = null,
                    size = 20.dp,
                    tint = colors.primary,
                  )
                } else {
                  ProviderMark(
                    modelId = sourceId,
                    provider = sourceId,
                    size = 22.dp,
                  )
                }

                Column(
                  modifier = Modifier.weight(1f),
                  verticalArrangement = Arrangement.spacedBy(2.dp),
                ) {
                  Text(
                    text = displayLabel,
                    style = MaterialTheme.typography.bodyLarge.copy(fontWeight = FontWeight.Medium),
                    maxLines = 1,
                    overflow = TextOverflow.Ellipsis,
                  )
                  val subtitleText =
                    when {
                      !activeAccountLabel.isNullOrBlank() -> activeAccountLabel
                      sourceId.isEmpty() && !status?.defaultModel.isNullOrBlank() ->
                        formatModelDisplayName(status.defaultModel)
                      else -> null
                    }
                  if (!subtitleText.isNullOrBlank()) {
                    Text(
                      text = subtitleText,
                      style = MaterialTheme.typography.bodySmall,
                      color = colors.onSurfaceVariant,
                      maxLines = 1,
                      overflow = TextOverflow.Ellipsis,
                    )
                  }
                }

                if (accountCount > 0) {
                  Surface(
                    shape = CircleShape,
                    color = colors.secondaryContainer,
                    contentColor = colors.onSecondaryContainer,
                  ) {
                    Text(
                      text = accountCount.toString(),
                      style = KepikTextStyles.Mono,
                      modifier = Modifier.padding(horizontal = 8.dp, vertical = 2.dp),
                    )
                  }
                }

                KepikSymbol(
                  glyph = KepikIcons.CARET_RIGHT,
                  contentDescription = null,
                  size = 18.dp,
                  tint = colors.onSurfaceVariant,
                )
              }
            }
          }
        }
      }
    }

    if (reasoning != null && showsReasoning(reasoning)) {
      HorizontalDivider(color = KepikTheme.colors.hairline)
      ReasoningEffortSelector(
        reasoning = reasoning,
        enabled = connected && !busy,
        onSelectReasoning = onSelectReasoning,
        onSetLevels = onSetLevels,
      )
    }

    FilledTonalButton(
      onClick = onAddConnection,
      shape = CircleShape,
      contentPadding = PaddingValues(horizontal = 18.dp, vertical = 12.dp),
      modifier = Modifier.fillMaxWidth(),
    ) {
      KepikSymbol(
        glyph = KepikIcons.PLUS,
        contentDescription = null,
        size = 18.dp,
      )
      Spacer(Modifier.width(8.dp))
      Text(
        text = stringResource(R.string.providers_add_connection),
        style = MaterialTheme.typography.labelLarge,
      )
    }
  }
}

// ---------------------------------------------------------------------------
// View 2: Provider Models
// ---------------------------------------------------------------------------

@Composable
internal fun ProviderModelsView(
  providerId: String,
  providerLabel: String,
  models: List<ProviderModelItem>,
  currentModel: String?,
  query: String,
  onQueryChange: (String) -> Unit,
  reasoning: ReasoningState?,
  loading: Boolean,
  connected: Boolean,
  busy: Boolean,
  error: String?,
  onSelectModel: (String) -> Unit,
  onSelectReasoning: (String) -> Unit,
  onReload: () -> Unit,
  onOpenConnections: () -> Unit,
  onBack: () -> Unit,
  modifier: Modifier = Modifier,
  notice: String? = null,
  onOpenModel: ((ProviderModelItem) -> Unit)? = null,
  onSetLevels: (() -> Unit)? = null,
) {
  val colors = MaterialTheme.colorScheme
  val selectedId =
    remember(models, currentModel, providerId) {
      currentModel?.let { findModelRow(models, it, providerId)?.id }
    }
  val sortedModels =
    remember(models, query) {
      val needle = query.trim()
      val filtered =
        if (needle.isEmpty()) models
        else {
          models.filter { item ->
            item.label.contains(needle, ignoreCase = true) ||
              item.id.contains(needle, ignoreCase = true) ||
              formatModelDisplayName(item.id, item.label).contains(needle, ignoreCase = true)
          }
        }
      filtered.sortedByDescending { it.chat }
    }

  Column(
    modifier =
      modifier
        .fillMaxWidth()
        .padding(horizontal = 24.dp)
        .padding(top = 8.dp, bottom = 28.dp),
    verticalArrangement = Arrangement.spacedBy(16.dp),
  ) {
    Row(
      modifier = Modifier.fillMaxWidth(),
      verticalAlignment = Alignment.CenterVertically,
      horizontalArrangement = Arrangement.spacedBy(4.dp),
    ) {
      IconButton(onClick = onBack, modifier = Modifier.size(36.dp)) {
        KepikSymbol(
          glyph = KepikIcons.ARROW_LEFT,
          contentDescription = stringResource(R.string.action_back),
          size = 20.dp,
          tint = colors.onSurface,
        )
      }
      if (providerId.isEmpty()) {
        KepikSymbol(
          glyph = KepikIcons.PLUGS_CONNECTED,
          contentDescription = null,
          size = 20.dp,
          tint = colors.primary,
        )
      } else {
        ProviderMark(modelId = providerId, provider = providerId, size = 22.dp)
      }
      Text(
        text = providerLabel,
        style = MaterialTheme.typography.titleMedium,
        color = colors.onSurface,
        modifier = Modifier.weight(1f),
      )
      IconButton(
        onClick = onReload,
        enabled = connected && !loading,
        modifier = Modifier.size(36.dp),
      ) {
        if (loading) {
          CircularProgressIndicator(modifier = Modifier.size(16.dp), strokeWidth = 2.dp)
        } else {
          KepikSymbol(
            glyph = KepikIcons.ARROWS_CLOCKWISE,
            contentDescription = stringResource(R.string.providers_reload),
            size = 18.dp,
            tint = colors.onSurfaceVariant,
          )
        }
      }
      TextButton(
        onClick = onOpenConnections,
        contentPadding = PaddingValues(horizontal = 10.dp, vertical = 4.dp),
      ) {
        Text(
          text = workspaceLocalizedText("Connections", "Connexions"),
          style = MaterialTheme.typography.labelMedium,
          maxLines = 1,
        )
      }
    }

    ProviderSearchPill(
      query = query,
      onQueryChange = onQueryChange,
      placeholder = workspaceLocalizedText("Search models…", "Rechercher un modèle…"),
    )

    if (!notice.isNullOrBlank()) {
      Text(
        text = notice,
        style = MaterialTheme.typography.bodySmall,
        color = colors.onSurfaceVariant,
      )
    }

    when {
      loading && models.isEmpty() -> {
        Box(
          modifier = Modifier.fillMaxWidth().padding(vertical = 20.dp),
          contentAlignment = Alignment.Center,
        ) {
          CircularProgressIndicator(modifier = Modifier.size(24.dp), strokeWidth = 2.5.dp)
        }
      }

      error != null && models.isEmpty() -> {
        Surface(
          shape = RoundedCornerShape(16.dp),
          color = colors.errorContainer,
          contentColor = colors.onErrorContainer,
          modifier = Modifier.fillMaxWidth(),
        ) {
          Row(
            modifier = Modifier.fillMaxWidth().padding(14.dp),
            verticalAlignment = Alignment.CenterVertically,
            horizontalArrangement = Arrangement.spacedBy(10.dp),
          ) {
            KepikSymbol(glyph = KepikIcons.WARNING, contentDescription = null, size = 18.dp)
            Text(
              text = error,
              style = MaterialTheme.typography.bodySmall,
              modifier = Modifier.weight(1f),
            )
            TextButton(onClick = onReload) {
              Text(stringResource(R.string.action_retry))
            }
          }
        }
      }

      sortedModels.isEmpty() -> {
        Text(
          text = workspaceLocalizedText("No matching models", "Aucun modèle correspondant"),
          style = MaterialTheme.typography.bodyMedium,
          color = colors.onSurfaceVariant,
        )
      }

      else -> {
        Column(verticalArrangement = Arrangement.spacedBy(2.dp)) {
          sortedModels.forEachIndexed { index, option ->
            val selected = selectedId == option.id
            val shape = segmentedRowShape(index, sortedModels.size)

            Surface(
              shape = shape,
              color = if (selected) colors.secondaryContainer else colors.surfaceContainerHigh,
              contentColor = if (selected) colors.onSecondaryContainer else colors.onSurface,
              modifier =
                Modifier.fillMaxWidth()
                  .clip(shape)
                  .clickable(enabled = connected && !busy && option.chat) { onSelectModel(option.id) },
            ) {
              Row(
                modifier = Modifier.fillMaxWidth().padding(horizontal = 14.dp, vertical = 12.dp),
                verticalAlignment = Alignment.CenterVertically,
                horizontalArrangement = Arrangement.spacedBy(12.dp),
              ) {
                ProviderMark(
                  modelId = option.id,
                  provider = providerId,
                  size = 22.dp,
                )
                Column(
                  modifier = Modifier.weight(1f),
                  verticalArrangement = Arrangement.spacedBy(2.dp),
                ) {
                  Text(
                    text = formatModelDisplayName(option.id, option.label),
                    style =
                      MaterialTheme.typography.bodyLarge.copy(
                        fontWeight = if (selected) FontWeight.SemiBold else FontWeight.Normal,
                      ),
                    maxLines = 1,
                    overflow = TextOverflow.Ellipsis,
                  )
                  if (!option.chat || option.vision == true || option.contextLength != null) {
                    Row(
                      horizontalArrangement = Arrangement.spacedBy(6.dp),
                      verticalAlignment = Alignment.CenterVertically,
                    ) {
                      if (!option.chat) {
                        CapabilityPill(
                          text = workspaceLocalizedText("No chat", "Hors discussion"),
                          selected = selected,
                        )
                      }
                      if (option.vision == true) {
                        CapabilityPill(text = "Vision", selected = selected)
                      }
                      option.contextLength?.let { ctx ->
                        CapabilityPill(
                          text = formatTokenCountCompact(ctx),
                          selected = selected,
                        )
                      }
                    }
                  }
                }
                if (selected) {
                  KepikSymbol(
                    glyph = KepikIcons.CHECK,
                    contentDescription = null,
                    size = 20.dp,
                    tint = colors.primary,
                  )
                }
                if (onOpenModel != null) {
                  ModelDetailsButton(
                    name = formatModelDisplayName(option.id, option.label),
                    enabled = connected,
                    onClick = { onOpenModel(option) },
                  )
                }
              }
            }
          }
        }
      }
    }

    if (reasoning != null && showsReasoning(reasoning)) {
      HorizontalDivider(color = KepikTheme.colors.hairline)
      ReasoningEffortSelector(
        reasoning = reasoning,
        enabled = connected && !busy,
        onSelectReasoning = onSelectReasoning,
        onSetLevels = onSetLevels,
      )
    }
  }
}

// ---------------------------------------------------------------------------
// View 3: All Providers & Connections Manager — exported stateless
// ---------------------------------------------------------------------------

@Composable
fun ProviderConnectionsManagerContent(
  status: ProviderStatusSnapshot?,
  query: String,
  onQueryChange: (String) -> Unit,
  onSelectProvider: (ProviderPresetInfo) -> Unit,
  onAddCustomProvider: () -> Unit,
  onBack: () -> Unit,
  modifier: Modifier = Modifier,
  loading: Boolean = false,
  error: String? = null,
) {
  val colors = MaterialTheme.colorScheme
  val allProviders = status?.allProviders().orEmpty()
  val needle = query.trim()

  val filtered =
    remember(allProviders, needle) {
      if (needle.isEmpty()) allProviders
      else {
        allProviders.filter { preset ->
          preset.label.contains(needle, ignoreCase = true) ||
            preset.id.contains(needle, ignoreCase = true) ||
            preset.origin?.contains(needle, ignoreCase = true) == true
        }
      }
    }

  val connectedList =
    remember(filtered, status) {
      filtered.filter { status?.isProviderConnected(it.id) == true }
    }
  val customList =
    remember(filtered, status) {
      filtered.filter { it.custom && status?.isProviderConnected(it.id) != true }
    }
  val availableList =
    remember(filtered, status) {
      filtered.filter { !it.custom && status?.isProviderConnected(it.id) != true }
    }

  Column(
    modifier =
      modifier
        .fillMaxWidth()
        .padding(horizontal = 24.dp)
        .padding(top = 8.dp, bottom = 28.dp),
    verticalArrangement = Arrangement.spacedBy(16.dp),
  ) {
    Row(
      modifier = Modifier.fillMaxWidth(),
      verticalAlignment = Alignment.CenterVertically,
      horizontalArrangement = Arrangement.spacedBy(8.dp),
    ) {
      IconButton(onClick = onBack, modifier = Modifier.size(36.dp)) {
        KepikSymbol(
          glyph = KepikIcons.ARROW_LEFT,
          contentDescription = stringResource(R.string.action_back),
          size = 20.dp,
          tint = colors.onSurface,
        )
      }
      Text(
        text = stringResource(R.string.providers_title),
        style = MaterialTheme.typography.titleLarge,
        color = colors.onSurface,
        modifier = Modifier.weight(1f),
      )
      if (loading) {
        CircularProgressIndicator(modifier = Modifier.size(18.dp), strokeWidth = 2.dp)
      }
    }

    ProviderSearchPill(
      query = query,
      onQueryChange = onQueryChange,
      placeholder = stringResource(R.string.providers_search_hint),
    )

    FilledTonalButton(
      onClick = onAddCustomProvider,
      shape = CircleShape,
      contentPadding = PaddingValues(horizontal = 18.dp, vertical = 12.dp),
      modifier = Modifier.fillMaxWidth(),
    ) {
      KepikSymbol(glyph = KepikIcons.PLUS, contentDescription = null, size = 18.dp)
      Spacer(Modifier.width(8.dp))
      Text(
        text = stringResource(R.string.providers_add_custom),
        style = MaterialTheme.typography.labelLarge,
      )
    }

    if (!error.isNullOrBlank()) {
      Text(
        text = error,
        style = MaterialTheme.typography.bodySmall,
        color = colors.error,
      )
    }

    if (connectedList.isNotEmpty()) {
      ProviderSectionBlock(
        title = stringResource(R.string.providers_connected_section),
        providers = connectedList,
        status = status,
        onSelectProvider = onSelectProvider,
      )
    }

    if (customList.isNotEmpty()) {
      ProviderSectionBlock(
        title = stringResource(R.string.providers_custom_section),
        providers = customList,
        status = status,
        onSelectProvider = onSelectProvider,
      )
    }

    if (availableList.isNotEmpty()) {
      ProviderSectionBlock(
        title = stringResource(R.string.providers_available_section),
        providers = availableList,
        status = status,
        onSelectProvider = onSelectProvider,
      )
    }

    if (filtered.isEmpty() && !loading) {
      Text(
        text = workspaceLocalizedText("No matching providers", "Aucun fournisseur correspondant"),
        style = MaterialTheme.typography.bodyMedium,
        color = colors.onSurfaceVariant,
      )
    }
  }
}

@Composable
private fun ProviderSectionBlock(
  title: String,
  providers: List<ProviderPresetInfo>,
  status: ProviderStatusSnapshot?,
  onSelectProvider: (ProviderPresetInfo) -> Unit,
) {
  val colors = MaterialTheme.colorScheme
  Column(verticalArrangement = Arrangement.spacedBy(6.dp)) {
    Text(
      text = title,
      style = MaterialTheme.typography.labelMedium,
      color = colors.onSurfaceVariant,
      modifier = Modifier.padding(start = 4.dp),
    )
    Column(verticalArrangement = Arrangement.spacedBy(2.dp)) {
      providers.forEachIndexed { index, preset ->
        val shape = segmentedRowShape(index, providers.size)
        val connected = status?.isProviderConnected(preset.id) == true
        val activeLabel =
          status?.profiles?.get(preset.id)?.accounts?.firstOrNull { it.active && it.connected }
            ?.label
        val subtitle =
          when {
            !activeLabel.isNullOrBlank() -> activeLabel
            connected -> workspaceLocalizedText("Connected", "Connecté")
            !preset.origin.isNullOrBlank() -> preset.origin
            preset.plan -> workspaceLocalizedText("Subscription plan", "Abonnement")
            else -> null
          }

        Surface(
          shape = shape,
          color = colors.surfaceContainerHigh,
          contentColor = colors.onSurface,
          modifier =
            Modifier.fillMaxWidth()
              .clip(shape)
              .clickable { onSelectProvider(preset) },
        ) {
          Row(
            modifier = Modifier.fillMaxWidth().padding(horizontal = 14.dp, vertical = 12.dp),
            verticalAlignment = Alignment.CenterVertically,
            horizontalArrangement = Arrangement.spacedBy(12.dp),
          ) {
            ProviderMark(modelId = preset.id, provider = preset.id, size = 22.dp)
            Column(
              modifier = Modifier.weight(1f),
              verticalArrangement = Arrangement.spacedBy(2.dp),
            ) {
              Text(
                text = preset.label,
                style = MaterialTheme.typography.bodyLarge.copy(fontWeight = FontWeight.Medium),
                maxLines = 1,
                overflow = TextOverflow.Ellipsis,
              )
              if (!subtitle.isNullOrBlank()) {
                Text(
                  text = subtitle,
                  style = MaterialTheme.typography.bodySmall,
                  color = if (connected) colors.primary else colors.onSurfaceVariant,
                  maxLines = 1,
                  overflow = TextOverflow.Ellipsis,
                )
              }
            }
            KepikSymbol(
              glyph = KepikIcons.CARET_RIGHT,
              contentDescription = null,
              size = 18.dp,
              tint = colors.onSurfaceVariant,
            )
          }
        }
      }
    }
  }
}

// ---------------------------------------------------------------------------
// View 4: Provider Detail & API Key / Multi-Account Management
// ---------------------------------------------------------------------------

@Composable
private fun ProviderDetailView(
  preset: ProviderPresetInfo,
  pool: dev.kepik.mobile.data.ProviderProfilePool?,
  isConnected: Boolean,
  hasSavedKey: Boolean,
  busy: Boolean,
  error: String?,
  onSaveKey: (String) -> Unit,
  onForgetKey: () -> Unit,
  onSelectAccount: (String) -> Unit,
  onAutoSwitch: (Boolean) -> Unit,
  onRemoveAccount: (String) -> Unit,
  onRemoveCustom: () -> Unit,
  onBrowseModels: () -> Unit,
  onBack: () -> Unit,
  modifier: Modifier = Modifier,
) {
  val colors = MaterialTheme.colorScheme
  val apiKeyState = remember(preset.id) { TextFieldState() }
  val accounts = pool?.accounts.orEmpty()

  Column(
    modifier =
      modifier
        .fillMaxWidth()
        .padding(horizontal = 24.dp)
        .padding(top = 8.dp, bottom = 28.dp),
    verticalArrangement = Arrangement.spacedBy(16.dp),
  ) {
    Row(
      modifier = Modifier.fillMaxWidth(),
      verticalAlignment = Alignment.CenterVertically,
      horizontalArrangement = Arrangement.spacedBy(10.dp),
    ) {
      IconButton(onClick = onBack, modifier = Modifier.size(36.dp)) {
        KepikSymbol(
          glyph = KepikIcons.ARROW_LEFT,
          contentDescription = stringResource(R.string.action_back),
          size = 20.dp,
          tint = colors.onSurface,
        )
      }
      ProviderMark(modelId = preset.id, provider = preset.id, size = 24.dp)
      Text(
        text = preset.label,
        style = MaterialTheme.typography.titleLarge,
        color = colors.onSurface,
        maxLines = 1,
        overflow = TextOverflow.Ellipsis,
        modifier = Modifier.weight(1f),
      )
      if (busy) {
        CircularProgressIndicator(modifier = Modifier.size(18.dp), strokeWidth = 2.dp)
      }
    }

    if (
      !preset.origin.isNullOrBlank() ||
        !preset.keyHint.isNullOrBlank() ||
        !preset.env.isNullOrBlank()
    ) {
      Surface(
        shape = RoundedCornerShape(16.dp),
        color = colors.surfaceContainerHigh,
        modifier = Modifier.fillMaxWidth(),
      ) {
        Column(
          modifier = Modifier.fillMaxWidth().padding(14.dp),
          verticalArrangement = Arrangement.spacedBy(4.dp),
        ) {
          preset.origin?.takeIf { it.isNotBlank() }?.let { origin ->
            Text(
              text = origin,
              style = KepikTextStyles.Mono,
              color = colors.onSurfaceVariant,
            )
          }
          preset.keyHint?.takeIf { it.isNotBlank() }?.let { hint ->
            Text(
              text = hint,
              style = MaterialTheme.typography.bodySmall,
              color = colors.onSurfaceVariant,
            )
          }
          preset.env?.takeIf { it.isNotBlank() }?.let { env ->
            Text(
              text = env,
              style = KepikTextStyles.Mono,
              color = colors.onSurfaceVariant,
            )
          }
        }
      }
    }

    if (isConnected) {
      FilledTonalButton(
        onClick = onBrowseModels,
        shape = CircleShape,
        modifier = Modifier.fillMaxWidth(),
      ) {
        KepikSymbol(glyph = KepikIcons.CPU, contentDescription = null, size = 18.dp)
        Spacer(Modifier.width(8.dp))
        Text(workspaceLocalizedText("Browse models", "Voir les modèles"))
      }
    }

    if (!error.isNullOrBlank()) {
      Text(
        text = error,
        style = MaterialTheme.typography.bodySmall,
        color = colors.error,
      )
    }

    // Multi-account pool
    if (accounts.isNotEmpty()) {
      Column(verticalArrangement = Arrangement.spacedBy(8.dp)) {
        Text(
          text = stringResource(R.string.providers_accounts_section),
          style = MaterialTheme.typography.labelMedium,
          color = colors.onSurfaceVariant,
          modifier = Modifier.padding(start = 4.dp),
        )
        Column(verticalArrangement = Arrangement.spacedBy(2.dp)) {
          accounts.forEachIndexed { index, account ->
            AccountPoolRow(
              account = account,
              shape = segmentedRowShape(index, accounts.size),
              busy = busy,
              onSelect = { onSelectAccount(account.id) },
              onRemove = { onRemoveAccount(account.id) },
            )
          }
        }
        Surface(
          shape = RoundedCornerShape(16.dp),
          color = colors.surfaceContainerHigh,
          modifier = Modifier.fillMaxWidth(),
        ) {
          Row(
            modifier = Modifier.fillMaxWidth().padding(horizontal = 14.dp, vertical = 10.dp),
            verticalAlignment = Alignment.CenterVertically,
            horizontalArrangement = Arrangement.spacedBy(12.dp),
          ) {
            Text(
              text = stringResource(R.string.providers_auto_switch),
              style = MaterialTheme.typography.bodyMedium,
              color = colors.onSurface,
              modifier = Modifier.weight(1f),
            )
            Switch(
              checked = pool?.autoSwitch == true,
              onCheckedChange = onAutoSwitch,
              enabled =
                !busy && (pool?.autoSwitch == true ||
                  (isConnected && accounts.count { it.connected && !it.exhausted } >= 2)),
            )
          }
        }
      }
    }

    if (preset.oauthOnly) {
      Surface(
        shape = RoundedCornerShape(16.dp),
        color = colors.surfaceContainerHigh,
        modifier = Modifier.fillMaxWidth(),
      ) {
        Text(
          text =
            workspaceLocalizedText(
              "OAuth sign-in is completed on your PC and synced automatically here. Existing signed-in accounts can be selected and switched above.",
              "La connexion OAuth s’effectue sur votre PC et se synchronise automatiquement ici. Vous pouvez sélectionner ou basculer vos comptes existants ci-dessus.",
            ),
          style = MaterialTheme.typography.bodySmall,
          color = colors.onSurfaceVariant,
          modifier = Modifier.padding(14.dp),
        )
      }
    } else {
      Column(verticalArrangement = Arrangement.spacedBy(10.dp)) {
        Text(
          text =
            if (hasSavedKey) stringResource(R.string.providers_change_key)
            else stringResource(R.string.providers_add_key),
          style = MaterialTheme.typography.labelMedium,
          color = colors.onSurfaceVariant,
          modifier = Modifier.padding(start = 4.dp),
        )
        OutlinedSecureTextField(
          state = apiKeyState,
          placeholder = { Text(stringResource(R.string.providers_key_placeholder)) },
          shape = RoundedCornerShape(16.dp),
          enabled = !busy,
          modifier = Modifier.fillMaxWidth(),
        )
        Button(
          onClick = {
            val trimmed = apiKeyState.text.toString().trim()
            if (trimmed.isNotEmpty()) {
              onSaveKey(trimmed)
              apiKeyState.clearText()
            }
          },
          enabled = !busy && apiKeyState.text.isNotBlank(),
          shape = CircleShape,
          modifier = Modifier.fillMaxWidth(),
        ) {
          Text(stringResource(R.string.providers_save_key))
        }
        if (hasSavedKey) {
          OutlinedButton(
            onClick = onForgetKey,
            enabled = !busy,
            shape = CircleShape,
            colors = ButtonDefaults.outlinedButtonColors(contentColor = colors.error),
            modifier = Modifier.fillMaxWidth(),
          ) {
            Text(stringResource(R.string.providers_forget_key))
          }
        }
      }
    }

    if (preset.custom) {
      HorizontalDivider(color = KepikTheme.colors.hairline)
      OutlinedButton(
        onClick = onRemoveCustom,
        enabled = !busy,
        shape = CircleShape,
        colors = ButtonDefaults.outlinedButtonColors(contentColor = colors.error),
        modifier = Modifier.fillMaxWidth(),
      ) {
        KepikSymbol(glyph = KepikIcons.TRASH, contentDescription = null, size = 18.dp)
        Spacer(Modifier.width(8.dp))
        Text(stringResource(R.string.providers_remove_provider))
      }
    }
  }
}

@Composable
private fun AccountPoolRow(
  account: ProviderAccountInfo,
  shape: RoundedCornerShape,
  busy: Boolean,
  onSelect: () -> Unit,
  onRemove: () -> Unit,
) {
  val colors = MaterialTheme.colorScheme
  val active = account.active && account.connected
  Surface(
    shape = shape,
    color = if (active) colors.secondaryContainer else colors.surfaceContainerHigh,
    contentColor = if (active) colors.onSecondaryContainer else colors.onSurface,
    modifier =
      Modifier.fillMaxWidth()
        .clip(shape)
        .clickable(enabled = !busy) { onSelect() },
  ) {
    Row(
      modifier = Modifier.fillMaxWidth().padding(start = 14.dp, end = 6.dp, top = 10.dp, bottom = 10.dp),
      verticalAlignment = Alignment.CenterVertically,
      horizontalArrangement = Arrangement.spacedBy(10.dp),
    ) {
      KepikSymbol(
        glyph = if (active) KepikIcons.CHECK_CIRCLE else KepikIcons.USER_SWITCH,
        contentDescription = null,
        size = 18.dp,
        filled = active,
        tint = if (active) colors.primary else colors.onSurfaceVariant,
      )
      Column(modifier = Modifier.weight(1f)) {
        Text(
          text = account.label.ifBlank { account.id },
          style = MaterialTheme.typography.bodyMedium.copy(
            fontWeight = if (active) FontWeight.SemiBold else FontWeight.Normal,
          ),
          maxLines = 1,
          overflow = TextOverflow.Ellipsis,
        )
        val statusText =
          when {
            account.exhausted -> workspaceLocalizedText("Limit reached", "Limite atteinte")
            account.connected -> workspaceLocalizedText("Connected", "Connecté")
            else -> workspaceLocalizedText("Disconnected", "Déconnecté")
          }
        Text(
          text = statusText,
          style = MaterialTheme.typography.labelSmall,
          color = if (account.exhausted) colors.error else colors.onSurfaceVariant,
        )
      }
      IconButton(
        onClick = onRemove,
        enabled = !busy,
        modifier = Modifier.size(34.dp),
      ) {
        KepikSymbol(
          glyph = KepikIcons.TRASH,
          contentDescription = stringResource(R.string.providers_remove_provider),
          size = 16.dp,
          tint = colors.onSurfaceVariant,
        )
      }
    }
  }
}

// ---------------------------------------------------------------------------
// View 5: 2-Step Custom Provider Wizard
// ---------------------------------------------------------------------------

/** Choices per model, in the form the daemon takes them. */
private val OverridesSaver =
  Saver<Map<String, ModelOverride>, String>(
    save = { choices -> JsonObject(choices.mapValues { it.value.toWire() }).toString() },
    restore = { saved -> (WireJson.parseToJsonElement(saved) as JsonObject).mapValues { parseModelOverride(it.value) } },
  )

@Composable
internal fun CustomProviderWizardView(
  client: KepikApi,
  connected: Boolean,
  onSaved: (ProviderStatusSnapshot) -> Unit,
  onBack: () -> Unit,
  modifier: Modifier = Modifier,
) {
  val colors = MaterialTheme.colorScheme
  val scope = rememberCoroutineScope()

  var nameDraft by rememberSaveable { mutableStateOf("") }
  var urlDraft by rememberSaveable { mutableStateOf("") }
  var formatSource by rememberSaveable { mutableStateOf("standard") }
  val keyState = remember { TextFieldState() }
  var manualDraft by rememberSaveable { mutableStateOf("") }

  var preview by remember { mutableStateOf<CustomProviderPreview?>(null) }
  // The choices belong to one address and format. They outlive a new preview and a rotation.
  var choicesFor by rememberSaveable { mutableStateOf("") }
  var shownModels by rememberSaveable { mutableStateOf<Map<String, Boolean>>(emptyMap()) }
  var overrides by rememberSaveable(stateSaver = OverridesSaver) { mutableStateOf(emptyMap()) }
  var editing by remember { mutableStateOf<String?>(null) }
  var busy by remember { mutableStateOf(false) }
  var error by remember { mutableStateOf<String?>(null) }

  Column(
    modifier =
      modifier
        .fillMaxWidth()
        .padding(horizontal = 24.dp)
        .padding(top = 8.dp, bottom = 28.dp),
    verticalArrangement = Arrangement.spacedBy(14.dp),
  ) {
    Row(
      modifier = Modifier.fillMaxWidth(),
      verticalAlignment = Alignment.CenterVertically,
      horizontalArrangement = Arrangement.spacedBy(8.dp),
    ) {
      IconButton(
        onClick = {
          if (editing != null) {
            editing = null
          } else if (preview != null) {
            preview = null
            error = null
          } else {
            onBack()
          }
        },
        modifier = Modifier.size(36.dp),
      ) {
        KepikSymbol(
          glyph = KepikIcons.ARROW_LEFT,
          contentDescription = stringResource(R.string.action_back),
          size = 20.dp,
          tint = colors.onSurface,
        )
      }
      Text(
        text = stringResource(R.string.providers_add_custom),
        style = MaterialTheme.typography.titleLarge,
        color = colors.onSurface,
        modifier = Modifier.weight(1f),
      )
      if (busy) {
        CircularProgressIndicator(modifier = Modifier.size(18.dp), strokeWidth = 2.dp)
      }
    }

    if (!error.isNullOrBlank()) {
      Text(
        text = error!!,
        style = MaterialTheme.typography.bodySmall,
        color = colors.error,
      )
    }

    val currentPreview = preview
    val editedModel = currentPreview?.models?.firstOrNull { it.id == editing }
    if (editedModel != null) {
      Text(
        text = formatModelDisplayName(editedModel.id, editedModel.label),
        style = MaterialTheme.typography.titleMedium,
        color = colors.onSurface,
      )
      ModelOverrideEditor(
        row = overrides[editedModel.id]?.let(editedModel::withOverride) ?: editedModel,
        enabled = !busy,
        onChange = { overrides = overrides + (editedModel.id to it) },
      )
    } else if (currentPreview == null) {
      OutlinedTextField(
        value = nameDraft,
        onValueChange = { nameDraft = it },
        label = { Text(stringResource(R.string.providers_custom_name_label)) },
        singleLine = true,
        shape = RoundedCornerShape(16.dp),
        enabled = !busy,
        modifier = Modifier.fillMaxWidth(),
      )

      OutlinedTextField(
        value = urlDraft,
        onValueChange = { urlDraft = it },
        label = { Text(stringResource(R.string.providers_custom_url_label)) },
        placeholder = { Text(stringResource(R.string.providers_custom_url_placeholder)) },
        singleLine = true,
        shape = RoundedCornerShape(16.dp),
        enabled = !busy,
        modifier = Modifier.fillMaxWidth(),
      )

      Column(verticalArrangement = Arrangement.spacedBy(6.dp)) {
        Text(
          text = stringResource(R.string.providers_custom_format_label),
          style = MaterialTheme.typography.labelMedium,
          color = colors.onSurfaceVariant,
          modifier = Modifier.padding(start = 4.dp),
        )
        val formats =
          listOf(
            "standard" to "Standard",
            "ollama" to "Ollama",
            "lmstudio" to "LM Studio",
          )
        Surface(
          shape = RoundedCornerShape(18.dp),
          color = colors.surfaceContainerHigh,
          modifier = Modifier.fillMaxWidth(),
        ) {
          Row(
            modifier = Modifier.fillMaxWidth().padding(4.dp),
            horizontalArrangement = Arrangement.spacedBy(4.dp),
          ) {
            formats.forEach { (id, label) ->
              val selected = formatSource == id
              Box(
                modifier =
                  Modifier.weight(1f)
                    .height(38.dp)
                    .clip(RoundedCornerShape(14.dp))
                    .background(
                      if (selected) colors.secondaryContainer else colors.surfaceContainerHigh,
                    )
                    .clickable(enabled = !busy) { formatSource = id },
                contentAlignment = Alignment.Center,
              ) {
                Text(
                  text = label,
                  style = MaterialTheme.typography.labelMedium.copy(
                    fontWeight = if (selected) FontWeight.SemiBold else FontWeight.Medium,
                  ),
                  color = if (selected) colors.onSecondaryContainer else colors.onSurfaceVariant,
                  maxLines = 1,
                )
              }
            }
          }
        }
      }

      OutlinedSecureTextField(
        state = keyState,
        label = { Text(stringResource(R.string.providers_custom_key_label)) },
        shape = RoundedCornerShape(16.dp),
        enabled = !busy,
        modifier = Modifier.fillMaxWidth(),
      )

      OutlinedTextField(
        value = manualDraft,
        onValueChange = { manualDraft = it },
        label = { Text(stringResource(R.string.providers_custom_manual_label)) },
        singleLine = true,
        shape = RoundedCornerShape(16.dp),
        enabled = !busy,
        modifier = Modifier.fillMaxWidth(),
      )

      Button(
        onClick = {
          scope.launch {
            busy = true
            error = null
            try {
              val manualIds =
                manualDraft.split(',').map { it.trim() }.filter { it.isNotEmpty() }
              val result =
                client.providersPreviewCustom(
                  label = nameDraft.trim(),
                  baseUrl = urlDraft.trim(),
                  source = formatSource,
                  manual = manualIds,
                  key = keyState.text.toString().trim().takeIf { it.isNotEmpty() },
                )
              val source = "$formatSource ${urlDraft.trim()}"
              if (choicesFor != source) {
                shownModels = emptyMap()
                overrides = emptyMap()
                choicesFor = source
              }
              preview = result
              editing = null
            } catch (cancellation: CancellationException) {
              throw cancellation
            } catch (failure: Exception) {
              error = failure.message
            } finally {
              busy = false
            }
          }
        },
        enabled = connected && !busy && nameDraft.isNotBlank() && urlDraft.isNotBlank(),
        shape = CircleShape,
        modifier = Modifier.fillMaxWidth(),
      ) {
        Text(stringResource(R.string.providers_custom_preview))
      }
    } else {
      val isShown = { id: String -> shownModels[id] ?: (id !in currentPreview.hidden) }
      currentPreview.origin?.takeIf { it.isNotBlank() }?.let { origin ->
        Text(
          text = origin,
          style = KepikTextStyles.Mono,
          color = colors.onSurfaceVariant,
        )
      }
      Column(
        modifier = Modifier.fillMaxWidth().heightIn(max = 320.dp).verticalScroll(rememberScrollState()),
        verticalArrangement = Arrangement.spacedBy(2.dp),
      ) {
        currentPreview.models.forEachIndexed { index, model ->
          val visible = isShown(model.id)
          val shape = segmentedRowShape(index, currentPreview.models.size)
          Surface(
            shape = shape,
            color = colors.surfaceContainerHigh,
            modifier =
              Modifier.fillMaxWidth()
                .clip(shape)
                .clickable(enabled = !busy) { shownModels = shownModels + (model.id to !visible) },
          ) {
            Row(
              modifier = Modifier.fillMaxWidth().padding(horizontal = 12.dp, vertical = 8.dp),
              verticalAlignment = Alignment.CenterVertically,
              horizontalArrangement = Arrangement.spacedBy(8.dp),
            ) {
              Checkbox(
                checked = visible,
                enabled = !busy,
                onCheckedChange = { checked -> shownModels = shownModels + (model.id to checked) },
              )
              ProviderMark(modelId = model.id, size = 18.dp)
              Text(
                text = formatModelDisplayName(model.id, model.label),
                style = MaterialTheme.typography.bodyMedium,
                maxLines = 1,
                overflow = TextOverflow.Ellipsis,
                modifier = Modifier.weight(1f),
              )
              ModelDetailsButton(
                name = formatModelDisplayName(model.id, model.label),
                enabled = !busy,
                onClick = { editing = model.id },
              )
            }
          }
        }
      }

      Button(
        onClick = {
          scope.launch {
            busy = true
            error = null
            try {
              val updated =
                client.providersSaveCustom(
                  previewId = currentPreview.previewId,
                  replace = currentPreview.replace,
                  hidden = (currentPreview.hidden + currentPreview.models.map { it.id }).filterNot(isShown),
                  key = keyState.text.toString().trim().takeIf { it.isNotEmpty() },
                  overrides = overridePatches(currentPreview.models, overrides),
                )
              onSaved(updated)
            } catch (cancellation: CancellationException) {
              throw cancellation
            } catch (failure: Exception) {
              error = failure.message
            } finally {
              busy = false
            }
          }
        },
        enabled = connected && !busy,
        shape = CircleShape,
        modifier = Modifier.fillMaxWidth(),
      ) {
        Text(stringResource(R.string.providers_custom_save))
      }
    }
  }
}

// ---------------------------------------------------------------------------
// Shared components
// ---------------------------------------------------------------------------

@Composable
private fun ProviderSearchPill(
  query: String,
  onQueryChange: (String) -> Unit,
  placeholder: String,
) {
  val colors = MaterialTheme.colorScheme
  Surface(
    shape = CircleShape,
    color = colors.surfaceContainerHigh,
    modifier = Modifier.fillMaxWidth(),
  ) {
    Row(
      modifier = Modifier.fillMaxWidth().padding(horizontal = 14.dp, vertical = 10.dp),
      verticalAlignment = Alignment.CenterVertically,
      horizontalArrangement = Arrangement.spacedBy(8.dp),
    ) {
      KepikSymbol(
        glyph = KepikIcons.SEARCH,
        contentDescription = stringResource(R.string.action_search),
        size = 18.dp,
        tint = colors.onSurfaceVariant,
      )
      @Suppress("DEPRECATION")
      BasicTextField(
        value = query,
        onValueChange = onQueryChange,
        singleLine = true,
        textStyle = MaterialTheme.typography.bodyMedium.copy(color = colors.onSurface),
        cursorBrush = SolidColor(colors.primary),
        modifier = Modifier.weight(1f),
        decorationBox = { innerTextField ->
          Box(contentAlignment = Alignment.CenterStart) {
            if (query.isEmpty()) {
              Text(
                text = placeholder,
                style = MaterialTheme.typography.bodyMedium,
                color = colors.onSurfaceVariant.copy(alpha = 0.72f),
              )
            }
            innerTextField()
          }
        },
      )
      AnimatedVisibility(visible = query.isNotEmpty()) {
        KepikSymbol(
          glyph = KepikIcons.X,
          contentDescription = stringResource(R.string.action_clear),
          size = 18.dp,
          tint = colors.onSurfaceVariant,
          modifier = Modifier.clickable { onQueryChange("") },
        )
      }
    }
  }
}

@Composable
private fun CapabilityPill(text: String, selected: Boolean) {
  val colors = MaterialTheme.colorScheme
  Surface(
    shape = CircleShape,
    color =
      if (selected) colors.surface.copy(alpha = 0.35f)
      else colors.surfaceContainerHighest,
    border = BorderStroke(0.5.dp, KepikTheme.colors.hairline),
  ) {
    Text(
      text = text,
      style = KepikTextStyles.Mono,
      color = if (selected) colors.onSecondaryContainer else colors.onSurfaceVariant,
      modifier = Modifier.padding(horizontal = 7.dp, vertical = 1.dp),
    )
  }
}

@Composable
private fun ModelDetailsButton(name: String, enabled: Boolean, onClick: () -> Unit) {
  IconButton(onClick = onClick, enabled = enabled, modifier = Modifier.size(48.dp)) {
    KepikSymbol(
      glyph = KepikIcons.SLIDERS_HORIZONTAL,
      contentDescription = stringResource(R.string.model_details_open, name),
      size = 20.dp,
      tint = MaterialTheme.colorScheme.onSurfaceVariant,
    )
  }
}

/** What to send with `save_provider`: only the models and keys the person changed. */
internal fun overridePatches(
  models: List<ProviderModelItem>,
  edited: Map<String, ModelOverride>,
): Map<String, JsonObject> =
  models
    .mapNotNull { row -> edited[row.id]?.let { row.id to row.overrides.patchTo(it) } }
    .filter { (_, patch) -> patch.isNotEmpty() }
    .toMap()

/** The row of [modelId]. The session may name the model with a connection prefix. */
internal fun findModelRow(
  models: List<ProviderModelItem>,
  modelId: String,
  providerId: String,
): ProviderModelItem? =
  models.firstOrNull { it.id == modelId }
    ?: models.firstOrNull { modelId == "$providerId/${it.id}" && !providerId.startsWith("custom-") }

// ---------------------------------------------------------------------------
// View 6: Model details
// ---------------------------------------------------------------------------

@Composable
internal fun ModelDetailRoute(
  client: KepikApi,
  providerId: String,
  modelId: String,
  initialRow: ProviderModelItem?,
  savedOverride: ModelOverride?,
  connected: Boolean,
  onStatusUpdated: (ProviderStatusSnapshot) -> Unit,
  onRowChanged: (ModelOverrideResult) -> Unit,
  onBack: () -> Unit,
  modifier: Modifier = Modifier,
  sessionId: String? = null,
  sessionProtocol: String? = null,
) {
  val colors = MaterialTheme.colorScheme
  val scope = rememberCoroutineScope()
  // What the daemon confirmed, and the choices it has not confirmed yet.
  var saved by remember { mutableStateOf(initialRow) }
  var waiting by remember { mutableStateOf(JsonObject(emptyMap())) }
  var loaded by remember { mutableStateOf(initialRow != null) }
  var missing by remember { mutableStateOf(false) }
  var loading by remember { mutableStateOf(false) }
  var saving by remember { mutableStateOf(false) }
  var error by remember { mutableStateOf<String?>(null) }
  var attempt by remember { mutableStateOf(0) }
  val row = saved?.let { if (waiting.isEmpty()) it else it.withOverride(it.overrides.patched(waiting)) }

  LaunchedEffect(client, connected, attempt) {
    if (loaded || !connected) return@LaunchedEffect
    fun known(choices: ModelOverride?) = ProviderModelItem(id = modelId).withOverride(choices ?: ModelOverride())
    loading = true
    error = null
    try {
      val result = client.providersConnect(providerId, refresh = false, manualReload = false)
      onStatusUpdated(result.status)
      val found = findModelRow(result.models, modelId, providerId)
      missing = found == null
      saved = found ?: known(result.status.overrides[overrideSlot(providerId)]?.get(modelId))
      loaded = true
    } catch (cancellation: CancellationException) {
      throw cancellation
    } catch (failure: Exception) {
      error = failure.message ?: failure.toString()
      if (saved == null) saved = known(savedOverride)
    } finally {
      loading = false
    }
  }

  // One request at a time, in the order of the taps. Taps made meanwhile wait for the next one.
  fun save() {
    if (saving) return
    saving = true
    scope.launch {
      // Leaving the page must not drop a choice already shown as made.
      withContext(NonCancellable) {
        try {
          while (waiting.isNotEmpty()) {
            val current = saved ?: break
            val sent = waiting
            val result = client.providersSetModelOverride(providerId, current.id, sent, sessionId)
            val updated = result.row?.let {
              it.copy(reasoningConfigurable = it.reasoningConfigurable ?: current.reasoningConfigurable)
            } ?: current.withOverride(current.overrides.patched(sent))
            saved = updated
            if (result.row != null) loaded = true
            waiting = JsonObject(waiting.filter { (key, value) -> sent[key] != value })
            onStatusUpdated(result.status)
            onRowChanged(result.copy(row = updated))
          }
        } catch (failure: Exception) {
          waiting = JsonObject(emptyMap())
          error = failure.message ?: failure.toString()
        } finally {
          saving = false
        }
      }
    }
  }

  Column(
    modifier =
      modifier
        .fillMaxWidth()
        .padding(horizontal = 24.dp)
        .padding(top = 8.dp, bottom = 28.dp),
    verticalArrangement = Arrangement.spacedBy(14.dp),
  ) {
    Row(
      modifier = Modifier.fillMaxWidth(),
      verticalAlignment = Alignment.CenterVertically,
      horizontalArrangement = Arrangement.spacedBy(8.dp),
    ) {
      IconButton(onClick = onBack, modifier = Modifier.size(48.dp)) {
        KepikSymbol(
          glyph = KepikIcons.ARROW_LEFT,
          contentDescription = stringResource(R.string.action_back),
          size = 20.dp,
          tint = colors.onSurface,
        )
      }
      Column(modifier = Modifier.weight(1f)) {
        Text(
          text = stringResource(R.string.model_details_title),
          style = MaterialTheme.typography.titleLarge,
          color = colors.onSurface,
        )
        val exactId = row?.id ?: modelId
        val label = formatModelDisplayName(exactId, row?.label ?: exactId)
        Text(
          text = label,
          style = MaterialTheme.typography.bodyMedium,
          color = colors.onSurfaceVariant,
          maxLines = 1,
          overflow = TextOverflow.Ellipsis,
        )
        if (label != exactId) {
          Text(text = exactId, style = MaterialTheme.typography.bodySmall, color = colors.onSurfaceVariant)
        }
      }
      if (loading || saving) {
        CircularProgressIndicator(modifier = Modifier.size(18.dp), strokeWidth = 2.dp)
      }
    }
    if (!error.isNullOrBlank()) {
      Text(
        text = error.orEmpty(),
        style = MaterialTheme.typography.bodySmall,
        color = colors.error,
      )
    }
    if (saved != null && !loaded && !loading && connected) {
      TextButton(onClick = { attempt++ }) { Text(stringResource(R.string.action_retry)) }
    }
    if (missing) {
      Text(
        text = stringResource(R.string.model_details_missing),
        style = MaterialTheme.typography.bodySmall,
        color = colors.onSurfaceVariant,
      )
    }
    row?.let { current ->
      val protocol = current.reasoningProtocol ?: sessionProtocol ?: "gemini".takeIf { providerId == "google" }
      ModelOverrideEditor(
        row = current.copy(reasoningProtocol = protocol),
        enabled = connected && !loading,
        onChange = { next ->
          error = null
          waiting = JsonObject(waiting + current.overrides.patchTo(next))
          save()
        },
      )
    }
  }
}
private fun formatTokenCountCompact(tokens: Long): String =
  when {
    tokens >= 1_000_000L -> {
      val m = tokens / 1_000_000f
      if (m == m.roundToInt().toFloat()) "${m.roundToInt()}M"
      else String.format(Locale.ROOT, "%.1fM", m)
    }
    tokens >= 1_000L -> {
      val k = tokens / 1_000f
      if (k >= 100f || k == k.roundToInt().toFloat()) "${k.roundToInt()}k"
      else String.format(Locale.ROOT, "%.1fk", k)
    }
    else -> tokens.toString()
  }
