package dev.kepik.mobile.ui.sessions

import androidx.compose.foundation.BorderStroke
import androidx.compose.foundation.background
import androidx.compose.foundation.border
import androidx.compose.foundation.layout.Arrangement
import androidx.compose.foundation.layout.Box
import androidx.compose.foundation.layout.Column
import androidx.compose.foundation.layout.ExperimentalLayoutApi
import androidx.compose.foundation.layout.FlowRow
import androidx.compose.foundation.layout.Row
import androidx.compose.foundation.layout.fillMaxWidth
import androidx.compose.foundation.layout.heightIn
import androidx.compose.foundation.layout.navigationBarsPadding
import androidx.compose.foundation.layout.padding
import androidx.compose.foundation.layout.size
import androidx.compose.foundation.rememberScrollState
import androidx.compose.foundation.shape.CircleShape
import androidx.compose.foundation.text.KeyboardOptions
import androidx.compose.foundation.verticalScroll
import androidx.compose.material3.BottomSheetDefaults
import androidx.compose.material3.CircularProgressIndicator
import androidx.compose.material3.ExperimentalMaterial3Api
import androidx.compose.material3.FilterChip
import androidx.compose.material3.FilterChipDefaults
import androidx.compose.material3.Icon
import androidx.compose.material3.IconButton
import androidx.compose.material3.MaterialTheme
import androidx.compose.material3.ModalBottomSheet
import androidx.compose.material3.OutlinedButton
import androidx.compose.material3.OutlinedTextField
import androidx.compose.material3.SegmentedButton
import androidx.compose.material3.SegmentedButtonDefaults
import androidx.compose.material3.SheetValue
import androidx.compose.material3.SingleChoiceSegmentedButtonRow
import androidx.compose.material3.Surface
import androidx.compose.material3.Switch
import androidx.compose.material3.Text
import androidx.compose.material3.rememberBottomSheetState
import androidx.compose.runtime.Composable
import androidx.compose.runtime.LaunchedEffect
import androidx.compose.runtime.getValue
import androidx.compose.runtime.mutableStateOf
import androidx.compose.runtime.remember
import androidx.compose.runtime.rememberCoroutineScope
import androidx.compose.runtime.setValue
import androidx.compose.ui.Alignment
import androidx.compose.ui.Modifier
import androidx.compose.ui.graphics.Color
import androidx.compose.ui.res.stringResource
import androidx.compose.ui.text.input.KeyboardType
import androidx.compose.ui.unit.dp
import dev.kepik.mobile.R
import dev.kepik.mobile.data.AppSettings
import dev.kepik.mobile.data.ConnectionState
import dev.kepik.mobile.data.KepikApi
import dev.kepik.mobile.data.ThemeMode
import dev.kepik.mobile.ui.components.ConnectionPill
import dev.kepik.mobile.ui.components.KepikButton
import dev.kepik.mobile.ui.components.KepikGlyphs
import dev.kepik.mobile.ui.components.KepikTextButton
import dev.kepik.mobile.ui.theme.KepikAccent
import dev.kepik.mobile.ui.theme.KepikShapes
import dev.kepik.mobile.ui.theme.KepikSpacing
import dev.kepik.mobile.ui.theme.KepikTextStyles
import dev.kepik.mobile.ui.theme.contrastOnColor
import kotlinx.coroutines.CancellationException
import kotlinx.coroutines.launch
import kotlinx.serialization.json.JsonObject
import kotlinx.serialization.json.JsonPrimitive
import kotlinx.serialization.json.contentOrNull

/** Persistence and connection actions the sheet performs; supplied by the app shell. */
class SettingsActions(
  val saveServerUrl: suspend (String) -> Unit,
  val setThemeMode: suspend (ThemeMode) -> Unit,
  val setSeedColor: suspend (Long) -> Unit,
  val applyPcTheme: suspend (Long) -> Unit,
  val setNotifications: suspend (Boolean) -> Unit,
  val reconnect: suspend (String) -> Unit,
  val disconnect: () -> Unit,
)

@OptIn(ExperimentalMaterial3Api::class, ExperimentalLayoutApi::class)
@Composable
fun SettingsSheet(
  settings: AppSettings,
  connection: ConnectionState,
  client: KepikApi,
  lastError: () -> String?,
  actions: SettingsActions,
  onDismiss: () -> Unit,
  modifier: Modifier = Modifier,
) {
  val sheetState =
    rememberBottomSheetState(
      initialValue = SheetValue.Hidden,
      enabledValues = setOf(SheetValue.Hidden, SheetValue.Expanded),
    )
  val colors = MaterialTheme.colorScheme
  val scope = rememberCoroutineScope()

  ModalBottomSheet(
    onDismissRequest = onDismiss,
    sheetState = sheetState,
    modifier = modifier,
    shape = KepikShapes.Sheet,
    containerColor = colors.surfaceContainer,
    dragHandle = { BottomSheetDefaults.DragHandle() },
  ) {
    var urlDraft by remember { mutableStateOf(settings.serverUrl) }
    var reconnecting by remember { mutableStateOf(false) }
    var reconnectError by remember { mutableStateOf<String?>(null) }
    var syncingPc by remember { mutableStateOf(false) }
    var pcNote by remember { mutableStateOf<String?>(null) }

    var versionInfo by remember { mutableStateOf<JsonObject?>(null) }
    var versionError by remember { mutableStateOf<String?>(null) }
    var loadingVersion by remember { mutableStateOf(false) }

    LaunchedEffect(settings.serverUrl) { urlDraft = settings.serverUrl }
    LaunchedEffect(connection) {
      if (connection == ConnectionState.Connected) reconnectError = null
    }

    val versionUnavailableLabel = stringResource(R.string.settings_version_unavailable)
    val unreachableLabel = stringResource(R.string.connection_error_unreachable)

    suspend fun loadVersion() {
      loadingVersion = true
      versionError = null
      try {
        versionInfo = client.version()
      } catch (cancellation: CancellationException) {
        throw cancellation
      } catch (failure: Exception) {
        versionError = failure.message ?: versionUnavailableLabel
      } finally {
        loadingVersion = false
      }
    }

    LaunchedEffect(connection) {
      if (connection == ConnectionState.Connected && versionInfo == null) loadVersion()
    }

    fun reconnect() {
      val validation = validateServerUrl(urlDraft)
      if (validation != null) {
        reconnectError = validation
        return
      }
      scope.launch {
        reconnecting = true
        reconnectError = null
        try {
          actions.saveServerUrl(urlDraft)
          actions.reconnect(urlDraft)
          if (client.state.value != ConnectionState.Connected) {
            reconnectError = lastError() ?: unreachableLabel
          }
        } catch (cancellation: CancellationException) {
          throw cancellation
        } catch (failure: Exception) {
          reconnectError = failure.message ?: unreachableLabel
        } finally {
          reconnecting = false
        }
      }
    }

    fun syncWithPc() {
      scope.launch {
        syncingPc = true
        pcNote = null
        try {
          val info = client.theme()
          val accentKey = (info["accent"] as? JsonPrimitive)?.contentOrNull
          val source = (info["source"] as? JsonPrimitive)?.contentOrNull
          val resolution = resolvePcTheme(accentKey, source)
          actions.applyPcTheme(resolution.seedColor)
          pcNote = resolution.note
        } catch (cancellation: CancellationException) {
          throw cancellation
        } catch (_: Exception) {
          val fallback = resolvePcTheme(accentKey = null, source = "invalid")
          actions.applyPcTheme(fallback.seedColor)
          pcNote = fallback.note
        } finally {
          syncingPc = false
        }
      }
    }

    Column(
      modifier =
        Modifier.fillMaxWidth()
          .verticalScroll(rememberScrollState())
          .navigationBarsPadding()
          .padding(horizontal = KepikSpacing.Space300)
          .padding(bottom = KepikSpacing.Space300),
      verticalArrangement = Arrangement.spacedBy(KepikSpacing.Space200),
    ) {
      Row(verticalAlignment = Alignment.CenterVertically) {
        Text(
          text = stringResource(R.string.settings_title),
          style = MaterialTheme.typography.headlineSmall,
          color = colors.onSurface,
          modifier = Modifier.weight(1f),
        )
        IconButton(onClick = onDismiss) {
          Icon(
            imageVector = KepikGlyphs.Close,
            contentDescription = stringResource(R.string.action_close),
            modifier = Modifier.size(20.dp),
          )
        }
      }

      // Connection section card
      SettingsSectionCard(title = stringResource(R.string.settings_section_connection)) {
        Row(
          modifier = Modifier.fillMaxWidth(),
          verticalAlignment = Alignment.CenterVertically,
          horizontalArrangement = Arrangement.SpaceBetween,
        ) {
          Text(
            text = connectionSummary(connection),
            style = MaterialTheme.typography.bodySmall,
            color = colors.onSurfaceVariant,
            modifier = Modifier.weight(1f).padding(end = KepikSpacing.Space100),
          )
          ConnectionPill(
            state = connection.toPillState(),
            latencyMs = null,
            onClick = {},
          )
        }

        OutlinedTextField(
          value = urlDraft,
          onValueChange = {
            urlDraft = it
            reconnectError = null
          },
          modifier = Modifier.fillMaxWidth(),
          label = { Text(stringResource(R.string.settings_server_url)) },
          singleLine = true,
          enabled = !reconnecting,
          shape = KepikShapes.Field,
          keyboardOptions = KeyboardOptions(keyboardType = KeyboardType.Uri),
        )

        KepikButton(
          label =
            if (reconnecting) stringResource(R.string.settings_reconnecting)
            else stringResource(R.string.settings_reconnect),
          onClick = ::reconnect,
          loading = reconnecting,
          enabled = !reconnecting,
          modifier = Modifier.fillMaxWidth(),
        )

        if (reconnectError != null) {
          Text(
            text = reconnectError.orEmpty(),
            style = MaterialTheme.typography.bodySmall,
            color = colors.error,
          )
        }
      }

      // Appearance section card
      SettingsSectionCard(title = stringResource(R.string.settings_section_appearance)) {
        Text(
          text = stringResource(R.string.settings_theme_label),
          style = MaterialTheme.typography.labelLarge,
          color = colors.onSurfaceVariant,
        )

        SingleChoiceSegmentedButtonRow(modifier = Modifier.fillMaxWidth()) {
          val modes = ThemeMode.entries
          modes.forEachIndexed { index, mode ->
            SegmentedButton(
              selected = settings.themeMode == mode,
              onClick = {
                when (mode) {
                  ThemeMode.Pc -> syncWithPc()
                  else -> {
                    pcNote = null
                    scope.launch {
                      if (mode == ThemeMode.Seed && settings.seedColor == PC_SYSTEM_SEED) {
                        actions.setSeedColor(KepikAccent.Lagoon.seedArgb!!.toLong() and 0xFFFFFFFFL)
                      }
                      actions.setThemeMode(mode)
                    }
                  }
                }
              },
              shape = SegmentedButtonDefaults.itemShape(index = index, count = modes.size),
              label = {
                Text(
                  text =
                    when (mode) {
                      ThemeMode.Dynamic -> stringResource(R.string.settings_theme_system)
                      ThemeMode.Seed -> stringResource(R.string.settings_theme_kepik)
                      ThemeMode.Pc -> stringResource(R.string.settings_theme_pc)
                    },
                  maxLines = 1,
                )
              },
            )
          }
        }

        if (syncingPc) {
          Row(
            verticalAlignment = Alignment.CenterVertically,
            horizontalArrangement = Arrangement.spacedBy(KepikSpacing.Space100),
          ) {
            CircularProgressIndicator(
              modifier = Modifier.size(14.dp),
              strokeWidth = 2.dp,
              color = colors.primary,
            )
            Text(
              text = stringResource(R.string.settings_reading_pc_theme),
              style = MaterialTheme.typography.bodySmall,
              color = colors.onSurfaceVariant,
            )
          }
        }
        if (pcNote != null) {
          Text(
            text = pcNote.orEmpty(),
            style = MaterialTheme.typography.bodySmall,
            color = colors.tertiary,
          )
        }
        Text(
          text =
            when (settings.themeMode) {
              ThemeMode.Dynamic -> stringResource(R.string.settings_theme_system_desc)
              ThemeMode.Seed -> stringResource(R.string.settings_theme_kepik_desc)
              ThemeMode.Pc -> stringResource(R.string.settings_theme_pc_desc)
            },
          style = MaterialTheme.typography.bodySmall,
          color = colors.onSurfaceVariant,
        )

        Text(
          text = stringResource(R.string.settings_accent_label),
          style = MaterialTheme.typography.labelLarge,
          color = colors.onSurfaceVariant,
        )

        FlowRow(
          modifier = Modifier.fillMaxWidth(),
          horizontalArrangement = Arrangement.spacedBy(KepikSpacing.Space100),
          verticalArrangement = Arrangement.spacedBy(KepikSpacing.Space75),
        ) {
          KepikSeedPresets.forEach { preset ->
            val selected =
              settings.seedColor == preset.argb && settings.themeMode != ThemeMode.Dynamic
            val swatchColor = Color(preset.argb)
            FilterChip(
              selected = selected,
              onClick = {
                pcNote = null
                scope.launch {
                  actions.setSeedColor(preset.argb)
                  actions.setThemeMode(ThemeMode.Seed)
                }
              },
              shape = KepikShapes.Chip,
              colors =
                FilterChipDefaults.filterChipColors(
                  containerColor = colors.surfaceContainerHigh,
                  selectedContainerColor = colors.secondaryContainer,
                  selectedLabelColor = colors.onSecondaryContainer,
                ),
              leadingIcon = {
                Box(
                  modifier =
                    Modifier.size(20.dp)
                      .background(swatchColor, CircleShape)
                      .border(
                        width = 1.dp,
                        color = colors.outlineVariant,
                        shape = CircleShape,
                      ),
                  contentAlignment = Alignment.Center,
                ) {
                  if (selected) {
                    Icon(
                      imageVector = KepikGlyphs.Check,
                      contentDescription = null,
                      tint = contrastOnColor(swatchColor),
                      modifier = Modifier.size(12.dp),
                    )
                  }
                }
              },
              label = {
                Text(
                  text = preset.name,
                  style = MaterialTheme.typography.labelLarge,
                  maxLines = 1,
                )
              },
            )
          }
        }
      }

      // Notifications section card
      SettingsSectionCard(title = stringResource(R.string.settings_section_notifications)) {
        Row(
          modifier = Modifier.fillMaxWidth(),
          verticalAlignment = Alignment.CenterVertically,
          horizontalArrangement = Arrangement.spacedBy(KepikSpacing.Space150),
        ) {
          Column(
            modifier = Modifier.weight(1f),
            verticalArrangement = Arrangement.spacedBy(KepikSpacing.Space50),
          ) {
            Text(
              text = stringResource(R.string.settings_notifications_title),
              style = MaterialTheme.typography.titleSmall,
              color = colors.onSurface,
            )
            Text(
              text = stringResource(R.string.settings_notifications_desc),
              style = MaterialTheme.typography.bodySmall,
              color = colors.onSurfaceVariant,
            )
          }
          Switch(
            checked = settings.notifications,
            onCheckedChange = { enabled -> scope.launch { actions.setNotifications(enabled) } },
          )
        }
      }

      // Server section card
      SettingsSectionCard(title = stringResource(R.string.settings_section_server)) {
        Row(
          modifier = Modifier.fillMaxWidth(),
          verticalAlignment = Alignment.CenterVertically,
        ) {
          Column(
            modifier = Modifier.weight(1f),
            verticalArrangement = Arrangement.spacedBy(2.dp),
          ) {
            Text(
              text =
                when {
                  loadingVersion -> stringResource(R.string.settings_version_reading)
                  versionError != null -> versionError.orEmpty()
                  versionInfo != null -> daemonVersionLabel(versionInfo)
                  connection == ConnectionState.Connected ->
                    stringResource(R.string.settings_version_unavailable)
                  else -> stringResource(R.string.settings_version_connect_hint)
                },
              style =
                if (versionInfo != null && versionError == null) {
                  KepikTextStyles.Code
                } else {
                  MaterialTheme.typography.bodySmall
                },
              color =
                if (versionError != null) colors.error
                else colors.onSurfaceVariant,
            )
            if (connection == ConnectionState.Connected) {
              Text(
                text = stringResource(R.string.settings_server_label),
                style = MaterialTheme.typography.labelSmall,
                color = colors.onSurfaceVariant,
              )
            }
          }
          if (connection == ConnectionState.Connected) {
            KepikTextButton(
              label = stringResource(R.string.action_refresh),
              onClick = { scope.launch { loadVersion() } },
              enabled = !loadingVersion,
            )
          }
        }
      }

      // Single destructive disconnect action
      OutlinedButton(
        onClick = {
          actions.disconnect()
          onDismiss()
        },
        modifier = Modifier.fillMaxWidth().heightIn(min = 52.dp),
        shape = KepikShapes.Full,
        border = BorderStroke(1.dp, colors.error.copy(alpha = 0.45f)),
      ) {
        Text(
          text = stringResource(R.string.settings_disconnect),
          style = MaterialTheme.typography.labelLarge,
          color = colors.error,
        )
      }

      Text(
        text = stringResource(R.string.settings_footer),
        style = MaterialTheme.typography.labelSmall,
        color = colors.onSurfaceVariant,
      )
    }
  }
}

@Composable
private fun SettingsSectionCard(
  title: String,
  content: @Composable () -> Unit,
) {
  Surface(
    shape = KepikShapes.LargeIncreased,
    color = MaterialTheme.colorScheme.surfaceContainerLow,
    modifier = Modifier.fillMaxWidth(),
  ) {
    Column(
      modifier = Modifier.padding(KepikSpacing.Space200),
      verticalArrangement = Arrangement.spacedBy(KepikSpacing.Space150),
    ) {
      Text(
        text = title,
        style = MaterialTheme.typography.titleSmall,
        color = MaterialTheme.colorScheme.onSurfaceVariant,
      )
      content()
    }
  }
}
