package dev.kepik.mobile.ui.sessions

import androidx.compose.foundation.background
import androidx.compose.foundation.border
import androidx.compose.foundation.layout.Arrangement
import androidx.compose.foundation.layout.Box
import androidx.compose.foundation.layout.Column
import androidx.compose.foundation.layout.Row
import androidx.compose.foundation.layout.Spacer
import androidx.compose.foundation.layout.fillMaxWidth
import androidx.compose.foundation.layout.height
import androidx.compose.foundation.layout.padding
import androidx.compose.foundation.layout.size
import androidx.compose.foundation.layout.width
import androidx.compose.foundation.rememberScrollState
import androidx.compose.foundation.selection.selectable
import androidx.compose.foundation.shape.CircleShape
import androidx.compose.foundation.shape.RoundedCornerShape
import androidx.compose.foundation.text.KeyboardOptions
import androidx.compose.foundation.verticalScroll
import androidx.compose.material3.Button
import androidx.compose.material3.ButtonDefaults
import androidx.compose.material3.CircularProgressIndicator
import androidx.compose.material3.ExperimentalMaterial3Api
import androidx.compose.material3.HorizontalDivider
import androidx.compose.material3.IconButton
import androidx.compose.material3.MaterialTheme
import androidx.compose.material3.ModalBottomSheet
import androidx.compose.material3.OutlinedButton
import androidx.compose.material3.OutlinedTextField
import androidx.compose.material3.SegmentedButton
import androidx.compose.material3.SegmentedButtonDefaults
import androidx.compose.material3.SingleChoiceSegmentedButtonRow
import androidx.compose.material3.Switch
import androidx.compose.material3.Text
import androidx.compose.material3.TextButton
import androidx.compose.material3.rememberModalBottomSheetState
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
import androidx.compose.ui.semantics.Role
import androidx.compose.ui.text.font.FontFamily
import androidx.compose.ui.text.input.KeyboardType
import androidx.compose.ui.unit.dp
import dev.kepik.mobile.data.AppSettings
import dev.kepik.mobile.data.ConnectionState
import dev.kepik.mobile.data.KepikApi
import dev.kepik.mobile.data.ThemeMode
import dev.kepik.mobile.ui.theme.KepikAccent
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

@OptIn(ExperimentalMaterial3Api::class)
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
  val sheetState = rememberModalBottomSheetState(skipPartiallyExpanded = true)
  val scope = rememberCoroutineScope()

  ModalBottomSheet(
    onDismissRequest = onDismiss,
    sheetState = sheetState,
    modifier = modifier,
    containerColor = MaterialTheme.colorScheme.surfaceContainerLow,
    dragHandle = { androidx.compose.material3.BottomSheetDefaults.DragHandle() },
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

    suspend fun loadVersion() {
      loadingVersion = true
      versionError = null
      try {
        versionInfo = client.version()
      } catch (cancellation: CancellationException) {
        throw cancellation
      } catch (failure: Exception) {
        versionError = failure.message ?: "Could not read the daemon version."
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
            reconnectError = lastError() ?: "Could not reach the daemon."
          }
        } catch (cancellation: CancellationException) {
          throw cancellation
        } catch (failure: Exception) {
          reconnectError = failure.message ?: "Could not reach the daemon."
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
          .padding(horizontal = 24.dp)
          .padding(bottom = 32.dp),
      verticalArrangement = Arrangement.spacedBy(18.dp),
    ) {
      Row(verticalAlignment = Alignment.CenterVertically) {
        Text(
          text = "Settings",
          style = MaterialTheme.typography.headlineSmall,
          modifier = Modifier.weight(1f),
        )
        IconButton(onClick = onDismiss) { CloseIcon() }
      }

      HorizontalDivider()

      SectionLabel("Connection")
      Row(
        verticalAlignment = Alignment.CenterVertically,
        horizontalArrangement = Arrangement.spacedBy(8.dp),
      ) {
        Box(
          modifier =
            Modifier.size(8.dp)
              .background(connectionColor(connection), CircleShape)
        )
        Text(
          text = connectionLabel(connection),
          style = MaterialTheme.typography.labelLarge,
        )
        Text(
          text = connectionSummary(connection),
          style = MaterialTheme.typography.bodySmall,
          color = MaterialTheme.colorScheme.onSurfaceVariant,
        )
      }

      OutlinedTextField(
        value = urlDraft,
        onValueChange = {
          urlDraft = it
          reconnectError = null
        },
        modifier = Modifier.fillMaxWidth(),
        label = { Text("Server URL") },
        singleLine = true,
        enabled = !reconnecting,
        shape = RoundedCornerShape(18.dp),
        keyboardOptions = KeyboardOptions(keyboardType = KeyboardType.Uri),
      )
      Row(
        verticalAlignment = Alignment.CenterVertically,
        horizontalArrangement = Arrangement.spacedBy(8.dp),
      ) {
        Button(
          onClick = ::reconnect,
          enabled = !reconnecting,
          modifier = Modifier.weight(1f),
          shape = RoundedCornerShape(16.dp),
        ) {
          if (reconnecting) {
            CircularProgressIndicator(
              modifier = Modifier.size(16.dp),
              strokeWidth = 2.dp,
              color = MaterialTheme.colorScheme.onPrimary,
            )
            Spacer(Modifier.width(8.dp))
            Text("Reconnecting…")
          } else {
            Text("Reconnect")
          }
        }
        TextButton(onClick = actions.disconnect) { Text("Disconnect") }
      }
      if (reconnectError != null) {
        Text(
          text = reconnectError.orEmpty(),
          style = MaterialTheme.typography.bodySmall,
          color = MaterialTheme.colorScheme.error,
        )
      }

      HorizontalDivider()

      SectionLabel("Appearance")
      Text(
        text = "Theme",
        style = MaterialTheme.typography.titleSmall,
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
                when (mode) {
                  ThemeMode.Dynamic -> "System colors"
                  ThemeMode.Seed -> "Kepik colors"
                  ThemeMode.Pc -> "Match my PC"
                }
              )
            },
          )
        }
      }
      if (syncingPc) {
        Row(
          verticalAlignment = Alignment.CenterVertically,
          horizontalArrangement = Arrangement.spacedBy(8.dp),
        ) {
          CircularProgressIndicator(
            modifier = Modifier.size(14.dp),
            strokeWidth = 2.dp,
            color = MaterialTheme.colorScheme.primary,
          )
          Text(
            text = "Reading your PC theme…",
            style = MaterialTheme.typography.bodySmall,
            color = MaterialTheme.colorScheme.onSurfaceVariant,
          )
        }
      }
      if (pcNote != null) {
        Text(
          text = pcNote.orEmpty(),
          style = MaterialTheme.typography.bodySmall,
          color = MaterialTheme.colorScheme.tertiary,
        )
      }
      Text(
        text =
          when (settings.themeMode) {
            ThemeMode.Dynamic -> "System follows your wallpaper."
            ThemeMode.Seed -> "Kepik uses the accent below."
            ThemeMode.Pc -> "Mirrors the accent chosen in Kepik on your PC."
          },
        style = MaterialTheme.typography.bodySmall,
        color = MaterialTheme.colorScheme.onSurfaceVariant,
      )

      Text(
        text = "Accent",
        style = MaterialTheme.typography.titleSmall,
      )
      Column(verticalArrangement = Arrangement.spacedBy(10.dp)) {
        KepikSeedPresets.chunked(3).forEach { row ->
          Row(horizontalArrangement = Arrangement.spacedBy(12.dp)) {
            row.forEach { preset ->
              SeedSwatch(
                preset = preset,
                selected =
                  settings.seedColor == preset.argb &&
                    settings.themeMode != ThemeMode.Dynamic,
                onClick = {
                  pcNote = null
                  scope.launch {
                    actions.setSeedColor(preset.argb)
                    actions.setThemeMode(ThemeMode.Seed)
                  }
                },
              )
            }
          }
        }
      }

      HorizontalDivider()

      SectionLabel("Notifications")
      Row(verticalAlignment = Alignment.CenterVertically) {
        Column(modifier = Modifier.weight(1f)) {
          Text("Completion notifications", style = MaterialTheme.typography.titleSmall)
          Text(
            text = "Tell me when a turn finishes while the app is in the background.",
            style = MaterialTheme.typography.bodySmall,
            color = MaterialTheme.colorScheme.onSurfaceVariant,
          )
        }
        Switch(
          checked = settings.notifications,
          onCheckedChange = { enabled -> scope.launch { actions.setNotifications(enabled) } },
        )
      }

      HorizontalDivider()

      SectionLabel("Server")
      Row(verticalAlignment = Alignment.CenterVertically) {
        Column(modifier = Modifier.weight(1f)) {
          Text(
            text =
              when {
                loadingVersion -> "Reading…"
                versionError != null -> versionError.orEmpty()
                versionInfo != null -> daemonVersionLabel(versionInfo)
                connection == ConnectionState.Connected -> "Version unavailable"
                else -> "Connect to read the server version."
              },
            style =
              if (versionInfo != null && versionError == null) {
                MaterialTheme.typography.bodyLarge.copy(fontFamily = FontFamily.Monospace)
              } else {
                MaterialTheme.typography.bodySmall
              },
            color =
              if (versionError != null) MaterialTheme.colorScheme.error
              else MaterialTheme.colorScheme.onSurfaceVariant,
          )
          if (connection == ConnectionState.Connected) {
            Text(
              text = "Kepik server",
              style = MaterialTheme.typography.labelSmall,
              color = MaterialTheme.colorScheme.onSurfaceVariant,
            )
          }
        }
        if (connection == ConnectionState.Connected) {
          TextButton(onClick = { scope.launch { loadVersion() } }, enabled = !loadingVersion) {
            Text("Refresh")
          }
        }
      }

      HorizontalDivider()

      OutlinedButton(
        onClick = actions.disconnect,
        modifier = Modifier.fillMaxWidth().height(52.dp),
        shape = RoundedCornerShape(16.dp),
        colors = ButtonDefaults.outlinedButtonColors(contentColor = MaterialTheme.colorScheme.error),
      ) {
        Text("Disconnect")
      }

      Text(
        text = "Kepik for Android",
        style = MaterialTheme.typography.labelSmall,
        color = MaterialTheme.colorScheme.onSurfaceVariant,
      )
    }
  }
}

@Composable
private fun SectionLabel(text: String) {
  Text(
    text = text,
    style = MaterialTheme.typography.labelLarge,
    color = MaterialTheme.colorScheme.primary,
  )
}

@Composable
private fun SeedSwatch(
  preset: SeedPreset,
  selected: Boolean,
  onClick: () -> Unit,
) {
  val swatchColor = Color(preset.argb)
  Box(
    modifier =
      Modifier.size(44.dp)
        .background(swatchColor, CircleShape)
        .border(
          width = if (selected) 3.dp else 1.dp,
          color =
            if (selected) MaterialTheme.colorScheme.onSurface
            else MaterialTheme.colorScheme.outlineVariant,
          shape = CircleShape,
        )
        .selectable(
          selected = selected,
          onClick = onClick,
          role = Role.RadioButton,
        ),
    contentAlignment = Alignment.Center,
  ) {
    if (selected) {
      CheckIcon(tint = Color.White)
    }
  }
}

@Composable
private fun connectionColor(state: ConnectionState): Color =
  when (state) {
    ConnectionState.Connected -> MaterialTheme.colorScheme.primary
    ConnectionState.Connecting,
    ConnectionState.Reconnecting -> MaterialTheme.colorScheme.tertiary
    ConnectionState.Failed -> MaterialTheme.colorScheme.error
    ConnectionState.Idle -> MaterialTheme.colorScheme.outline
  }
