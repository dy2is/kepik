package dev.kepik.mobile.ui.sessions

import androidx.compose.animation.AnimatedVisibility
import androidx.compose.foundation.background
import androidx.compose.foundation.border
import androidx.compose.foundation.clickable
import androidx.compose.foundation.layout.Arrangement
import androidx.compose.foundation.layout.Box
import androidx.compose.foundation.layout.Column
import androidx.compose.foundation.layout.ExperimentalLayoutApi
import androidx.compose.foundation.layout.FlowRow
import androidx.compose.foundation.layout.PaddingValues
import androidx.compose.foundation.layout.Row
import androidx.compose.foundation.layout.Spacer
import androidx.compose.foundation.layout.fillMaxWidth
import androidx.compose.foundation.layout.height
import androidx.compose.foundation.layout.navigationBarsPadding
import androidx.compose.foundation.layout.padding
import androidx.compose.foundation.layout.size
import androidx.compose.foundation.layout.width
import androidx.compose.foundation.rememberScrollState
import androidx.compose.foundation.selection.selectableGroup
import androidx.compose.foundation.shape.CircleShape
import androidx.compose.foundation.shape.RoundedCornerShape
import androidx.compose.foundation.text.KeyboardOptions
import androidx.compose.foundation.verticalScroll
import androidx.compose.material3.BottomSheetDefaults
import androidx.compose.material3.Button
import androidx.compose.material3.ButtonDefaults
import androidx.compose.material3.CircularProgressIndicator
import androidx.compose.material3.ExperimentalMaterial3Api
import androidx.compose.material3.FilledTonalButton
import androidx.compose.material3.HorizontalDivider
import androidx.compose.material3.IconButton
import androidx.compose.material3.MaterialTheme
import androidx.compose.material3.ModalBottomSheet
import androidx.compose.material3.OutlinedButton
import androidx.compose.material3.OutlinedTextField
import androidx.compose.material3.SheetValue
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
import androidx.compose.runtime.saveable.rememberSaveable
import androidx.compose.runtime.setValue
import androidx.compose.ui.Alignment
import androidx.compose.ui.Modifier
import androidx.compose.ui.draw.clip
import androidx.compose.ui.graphics.Color
import androidx.compose.ui.platform.LocalConfiguration
import androidx.compose.ui.res.stringResource
import androidx.compose.ui.text.font.FontWeight
import androidx.compose.ui.text.input.KeyboardType
import androidx.compose.ui.text.style.TextAlign
import androidx.compose.ui.text.style.TextOverflow
import androidx.compose.ui.unit.dp
import androidx.lifecycle.compose.collectAsStateWithLifecycle
import dev.kepik.mobile.R
import dev.kepik.mobile.data.AppSettings
import dev.kepik.mobile.data.CapabilitiesSnapshot
import dev.kepik.mobile.data.ConnectionState
import dev.kepik.mobile.data.DisplayThemeMode
import dev.kepik.mobile.data.KepikApi
import dev.kepik.mobile.data.ReasoningView
import dev.kepik.mobile.data.ThemeMode
import dev.kepik.mobile.ui.components.ChoicePill
import dev.kepik.mobile.ui.components.KepikIcons
import dev.kepik.mobile.ui.components.KepikSymbol
import dev.kepik.mobile.ui.theme.KepikAccent
import dev.kepik.mobile.ui.theme.KepikColorStyle
import dev.kepik.mobile.ui.theme.KepikTextStyles
import dev.kepik.mobile.ui.theme.KepikTheme
import dev.kepik.mobile.ui.theme.contrastOnColor
import kotlinx.coroutines.CancellationException
import kotlinx.coroutines.launch
import kotlinx.serialization.json.JsonPrimitive
import kotlinx.serialization.json.booleanOrNull
import kotlinx.serialization.json.contentOrNull

typealias SettingsThemeMode = ThemeMode

/** Persistence and connection actions the sheet performs; supplied by the app shell. */
data class SettingsActions(
  val saveServerUrl: suspend (String) -> Unit,
  val setThemeMode: suspend (ThemeMode) -> Unit,
  val setSeedColor: suspend (Long) -> Unit,
  val applyPcTheme: suspend (Long, DisplayThemeMode?, String?) -> Unit,
  val setDisplayMode: suspend (DisplayThemeMode) -> Unit = {},
  val setColorStyle: suspend (String) -> Unit = {},
  val setReduceMotion: suspend (Boolean) -> Unit = {},
  val setReasoningView: suspend (ReasoningView) -> Unit = {},
  val setNotifications: suspend (Boolean) -> Unit,
  val reconnect: suspend (String) -> Unit,
  val disconnect: () -> Unit,
) {
  constructor(
    saveServerUrl: suspend (String) -> Unit,
    setThemeMode: suspend (ThemeMode) -> Unit,
    setSeedColor: suspend (Long) -> Unit,
    applyPcTheme: suspend (Long) -> Unit,
    setNotifications: suspend (Boolean) -> Unit,
    reconnect: suspend (String) -> Unit,
    disconnect: () -> Unit,
  ) : this(
    saveServerUrl = saveServerUrl,
    setThemeMode = setThemeMode,
    setSeedColor = setSeedColor,
    applyPcTheme = { seed, _, _ -> applyPcTheme(seed) },
    setDisplayMode = {},
    setColorStyle = {},
    setReduceMotion = {},
    setNotifications = setNotifications,
    reconnect = reconnect,
    disconnect = disconnect,
  )
}

private val DesktopAccentSwatches: List<KepikAccent> =
  listOf(
    KepikAccent.Iris,
    KepikAccent.Lagoon,
    KepikAccent.Moss,
    KepikAccent.Ember,
    KepikAccent.Rose,
  )

@OptIn(ExperimentalMaterial3Api::class)
@Composable
fun SettingsSheet(
  settings: AppSettings,
  client: KepikApi,
  actions: SettingsActions,
  lastError: () -> String?,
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
  val connection by client.state.collectAsStateWithLifecycle()
  val latencyMs by client.latencyMs.collectAsStateWithLifecycle()

  var urlDraft by rememberSaveable(settings.serverUrl) { mutableStateOf(settings.serverUrl) }
  var reconnectError by remember { mutableStateOf<String?>(null) }
  var reconnecting by remember { mutableStateOf(false) }
  var checkingPing by remember { mutableStateOf(false) }
  var pingResult by remember { mutableStateOf<String?>(null) }
  var pcThemeNote by remember { mutableStateOf<String?>(null) }
  var serverVersion by remember { mutableStateOf<String?>(null) }
  var capabilities by remember { mutableStateOf<CapabilitiesSnapshot?>(null) }

  val unreachableLabel = stringResource(R.string.connection_error_unreachable)

  LaunchedEffect(connection) {
    if (connection == ConnectionState.Connected) {
      reconnectError = null
      if (serverVersion == null) {
        serverVersion =
          runCatching { daemonVersionLabel(client.version()) }.getOrNull()
      }
      if (capabilities == null) {
        capabilities = runCatching { client.capabilities() }.getOrNull()
      }
    }
  }

  fun saveAndReconnect() {
    if (reconnecting) return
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

  fun runPing() {
    if (checkingPing) return
    scope.launch {
      checkingPing = true
      pingResult = null
      try {
        val start = System.nanoTime()
        client.ping()
        val rtt = ((System.nanoTime() - start) / 1_000_000L).coerceAtLeast(0L)
        pingResult = "$rtt ms"
      } catch (cancellation: CancellationException) {
        throw cancellation
      } catch (failure: Exception) {
        pingResult = failure.message ?: unreachableLabel
      } finally {
        checkingPing = false
      }
    }
  }

  fun selectThemeMode(mode: SettingsThemeMode) {
    when (mode) {
      SettingsThemeMode.Pc -> {
        scope.launch {
          pcThemeNote = null
          try {
            val info = client.theme()
            val accentKey = (info["accent"] as? JsonPrimitive)?.contentOrNull
            val source = (info["source"] as? JsonPrimitive)?.contentOrNull
            val dark = (info["dark"] as? JsonPrimitive)?.booleanOrNull
            val colorStyle = (info["color_style"] as? JsonPrimitive)?.contentOrNull
            val resolution = resolvePcTheme(accentKey, source, dark, colorStyle)
            actions.applyPcTheme(
              resolution.seedColor,
              resolution.displayMode,
              resolution.colorStyle,
            )
            pcThemeNote = resolution.note
          } catch (cancellation: CancellationException) {
            throw cancellation
          } catch (_: Exception) {
            val fallback = resolvePcTheme(accentKey = null, source = "invalid")
            actions.applyPcTheme(
              fallback.seedColor,
              fallback.displayMode,
              fallback.colorStyle,
            )
            pcThemeNote = fallback.note
          }
        }
      }
      SettingsThemeMode.Seed -> {
        pcThemeNote = null
        scope.launch {
          if (settings.seedColor == PC_SYSTEM_SEED) {
            actions.setSeedColor(KepikAccent.Lagoon.seedArgb!!.toLong() and 0xFFFFFFFFL)
          }
          actions.setThemeMode(SettingsThemeMode.Seed)
        }
      }
      SettingsThemeMode.Dynamic -> {
        pcThemeNote = null
        scope.launch { actions.setThemeMode(SettingsThemeMode.Dynamic) }
      }
    }
  }

  ModalBottomSheet(
    onDismissRequest = onDismiss,
    sheetState = sheetState,
    containerColor = colors.surfaceContainerLow,
    shape = RoundedCornerShape(topStart = 28.dp, topEnd = 28.dp),
    dragHandle = { BottomSheetDefaults.DragHandle() },
    modifier = modifier,
  ) {
    SettingsSheetContent(
      settings = settings,
      connection = connection,
      latencyMs = latencyMs,
      serverVersion = serverVersion,
      lastError = reconnectError ?: lastError()?.takeIf { connection != ConnectionState.Connected },
      urlDraft = urlDraft,
      onUrlDraftChange = {
        urlDraft = it
        reconnectError = null
      },
      checkingPing = checkingPing,
      pingResult = pingResult,
      pcThemeNote = pcThemeNote,
      onSaveAndReconnect = ::saveAndReconnect,
      onDisconnect = {
        actions.disconnect()
        onDismiss()
      },
      onRunPing = ::runPing,
      onSelectThemeMode = ::selectThemeMode,
      onSelectSeed = { argb ->
        pcThemeNote = null
        scope.launch {
          actions.setSeedColor(argb)
          actions.setThemeMode(SettingsThemeMode.Seed)
        }
      },
      onToggleNotifications = { enabled ->
        scope.launch { actions.setNotifications(enabled) }
      },
      onSelectDisplayMode = { mode ->
        scope.launch { actions.setDisplayMode(mode) }
      },
      onSelectColorStyle = { style ->
        scope.launch { actions.setColorStyle(style) }
      },
      onToggleReduceMotion = { reduced ->
        scope.launch { actions.setReduceMotion(reduced) }
      },
      onSelectReasoningView = { view ->
        scope.launch { actions.setReasoningView(view) }
      },
      capabilities = capabilities,
      modifier =
        Modifier.verticalScroll(rememberScrollState())
          .navigationBarsPadding(),
    )
  }
}

/** Compatibility overload for legacy callers passing `connection`. */
@Composable
fun SettingsSheet(
  settings: AppSettings,
  @Suppress("UNUSED_PARAMETER") connection: ConnectionState,
  client: KepikApi,
  lastError: () -> String?,
  actions: SettingsActions,
  onDismiss: () -> Unit,
  modifier: Modifier = Modifier,
) {
  SettingsSheet(
    settings = settings,
    client = client,
    actions = actions,
    lastError = lastError,
    onDismiss = onDismiss,
    modifier = modifier,
  )
}

/**
 * Pure stateless settings sheet body exported for direct Robolectric screenshot rendering.
 */
@OptIn(ExperimentalLayoutApi::class)
@Composable
fun SettingsSheetContent(
  settings: AppSettings,
  connection: ConnectionState,
  latencyMs: Long?,
  serverVersion: String?,
  lastError: String?,
  urlDraft: String,
  onUrlDraftChange: (String) -> Unit,
  checkingPing: Boolean,
  pingResult: String?,
  pcThemeNote: String?,
  onSaveAndReconnect: () -> Unit,
  onDisconnect: () -> Unit,
  onRunPing: () -> Unit,
  onSelectThemeMode: (SettingsThemeMode) -> Unit,
  onSelectSeed: (Long) -> Unit,
  onToggleNotifications: (Boolean) -> Unit,
  modifier: Modifier = Modifier,
  onSelectDisplayMode: (DisplayThemeMode) -> Unit = {},
  onSelectColorStyle: (String) -> Unit = {},
  onToggleReduceMotion: (Boolean) -> Unit = {},
  onSelectReasoningView: (ReasoningView) -> Unit = {},
  capabilities: CapabilitiesSnapshot? = null,
) {
  val colors = MaterialTheme.colorScheme
  val isFrench = LocalConfiguration.current.locales[0]?.language == "fr"
  var editingUrl by rememberSaveable { mutableStateOf(false) }

  Column(
    modifier = modifier.fillMaxWidth().padding(top = 8.dp, bottom = 28.dp),
    verticalArrangement = Arrangement.spacedBy(18.dp),
  ) {
    Text(
      text = stringResource(R.string.settings_title),
      style = MaterialTheme.typography.titleLarge,
      color = colors.onSurface,
      modifier = Modifier.padding(horizontal = 24.dp),
    )

    // 1. Connexion
    Column(
      modifier = Modifier.fillMaxWidth().padding(horizontal = 16.dp),
      verticalArrangement = Arrangement.spacedBy(6.dp),
    ) {
      SettingsGroupHeader(stringResource(R.string.settings_section_connection))
      Surface(
        shape = RoundedCornerShape(20.dp),
        color = colors.surfaceContainer,
        modifier = Modifier.fillMaxWidth(),
      ) {
        Column(
          modifier = Modifier.fillMaxWidth().padding(16.dp),
          verticalArrangement = Arrangement.spacedBy(12.dp),
        ) {
          Row(
            modifier =
              Modifier.fillMaxWidth()
                .clip(RoundedCornerShape(12.dp))
                .clickable { editingUrl = !editingUrl },
            verticalAlignment = Alignment.CenterVertically,
          ) {
            val dotColor =
              when (connection) {
                ConnectionState.Connected -> KepikTheme.colors.success
                ConnectionState.Connecting,
                ConnectionState.Reconnecting -> colors.primary
                ConnectionState.Failed -> colors.error
                ConnectionState.Idle -> colors.outline
              }
            Box(modifier = Modifier.size(8.dp).background(dotColor, CircleShape))
            Spacer(Modifier.width(10.dp))
            Column(modifier = Modifier.weight(1f)) {
              Text(
                text =
                  when (connection) {
                    ConnectionState.Idle -> stringResource(R.string.connection_idle)
                    ConnectionState.Connecting -> stringResource(R.string.connection_connecting)
                    ConnectionState.Connected -> stringResource(R.string.connection_connected)
                    ConnectionState.Reconnecting -> stringResource(R.string.connection_reconnecting)
                    ConnectionState.Failed -> stringResource(R.string.connection_failed)
                  },
                style = MaterialTheme.typography.titleSmall,
                color = colors.onSurface,
              )
              Text(
                text = settings.serverUrl,
                style = MaterialTheme.typography.bodySmall,
                color = colors.onSurfaceVariant,
                maxLines = 1,
                overflow = TextOverflow.Ellipsis,
              )
            }
            if (latencyMs != null && connection == ConnectionState.Connected) {
              Text(
                text = "$latencyMs ms",
                style = KepikTextStyles.Mono,
                color = colors.onSurfaceVariant,
                modifier = Modifier.padding(end = 4.dp),
              )
            }
            IconButton(
              onClick = { editingUrl = !editingUrl },
              modifier = Modifier.size(36.dp),
            ) {
              KepikSymbol(
                glyph = KepikIcons.PENCIL_SIMPLE,
                contentDescription = stringResource(R.string.settings_server_url),
                size = 18.dp,
                tint = colors.onSurfaceVariant,
              )
            }
          }

          AnimatedVisibility(visible = editingUrl) {
            OutlinedTextField(
              value = urlDraft,
              onValueChange = onUrlDraftChange,
              modifier = Modifier.fillMaxWidth(),
              label = { Text(stringResource(R.string.settings_server_url)) },
              singleLine = true,
              shape = RoundedCornerShape(16.dp),
              keyboardOptions = KeyboardOptions(keyboardType = KeyboardType.Uri),
            )
          }

          FlowRow(
            modifier = Modifier.fillMaxWidth(),
            horizontalArrangement = Arrangement.spacedBy(8.dp),
            verticalArrangement = Arrangement.spacedBy(4.dp),
          ) {
            Button(
              onClick = onSaveAndReconnect,
              shape = CircleShape,
              contentPadding = PaddingValues(horizontal = 14.dp, vertical = 8.dp),
            ) {
              Text(
                text = stringResource(R.string.settings_reconnect),
                style = MaterialTheme.typography.labelLarge,
                maxLines = 1,
              )
            }
            FilledTonalButton(
              onClick = onRunPing,
              enabled = !checkingPing,
              shape = CircleShape,
              contentPadding = PaddingValues(horizontal = 14.dp, vertical = 8.dp),
            ) {
              if (checkingPing) {
                CircularProgressIndicator(
                  modifier = Modifier.size(14.dp),
                  strokeWidth = 2.dp,
                )
                Spacer(Modifier.width(6.dp))
              }
              Text(
                text = if (isFrench) "Tester" else "Test",
                style = MaterialTheme.typography.labelLarge,
                maxLines = 1,
              )
            }
            if (connection != ConnectionState.Idle) {
              OutlinedButton(
                onClick = onDisconnect,
                shape = CircleShape,
                contentPadding = PaddingValues(horizontal = 14.dp, vertical = 8.dp),
                colors = ButtonDefaults.outlinedButtonColors(contentColor = colors.error),
              ) {
                Text(
                  text = stringResource(R.string.settings_disconnect),
                  style = MaterialTheme.typography.labelLarge,
                  maxLines = 1,
                )
              }
            }
          }

          if (pingResult != null) {
            Text(
              text = "${stringResource(R.string.connection_diagnostics_latency)} · $pingResult",
              style = MaterialTheme.typography.bodySmall,
              color = colors.onSurfaceVariant,
            )
          }

          if (!serverVersion.isNullOrBlank()) {
            HorizontalDivider(color = KepikTheme.colors.hairline, thickness = 0.5.dp)
            Text(
              text = "${stringResource(R.string.settings_server_label)} · $serverVersion",
              style = MaterialTheme.typography.bodySmall,
              color = colors.onSurfaceVariant,
            )
          }

          if (!lastError.isNullOrBlank()) {
            Row(
              verticalAlignment = Alignment.CenterVertically,
              horizontalArrangement = Arrangement.spacedBy(8.dp),
            ) {
              KepikSymbol(
                glyph = KepikIcons.WARNING,
                contentDescription = null,
                size = 16.dp,
                tint = colors.error,
              )
              Text(
                text = lastError,
                style = MaterialTheme.typography.bodySmall,
                color = colors.error,
              )
            }
          }
        }
      }
    }

    // 2. Apparence
    Column(
      modifier = Modifier.fillMaxWidth().padding(horizontal = 16.dp),
      verticalArrangement = Arrangement.spacedBy(6.dp),
    ) {
      SettingsGroupHeader(stringResource(R.string.settings_section_appearance))
      Surface(
        shape = RoundedCornerShape(20.dp),
        color = colors.surfaceContainer,
        modifier = Modifier.fillMaxWidth(),
      ) {
        Column(
          modifier = Modifier.fillMaxWidth().padding(16.dp),
          verticalArrangement = Arrangement.spacedBy(12.dp),
        ) {
          // Affichage: Système | Clair | Sombre
          Column(verticalArrangement = Arrangement.spacedBy(6.dp)) {
            Text(
              text = stringResource(R.string.settings_appearance_mode),
              style = MaterialTheme.typography.labelMedium,
              color = colors.onSurfaceVariant,
            )
            val displayModes =
              listOf(
                DisplayThemeMode.System to stringResource(R.string.settings_mode_system),
                DisplayThemeMode.Light to stringResource(R.string.settings_mode_light),
                DisplayThemeMode.Dark to stringResource(R.string.settings_mode_dark),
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
                displayModes.forEach { (mode, label) ->
                  val selected = settings.displayMode == mode
                  Box(
                    modifier =
                      Modifier.weight(1f)
                        .height(38.dp)
                        .clip(RoundedCornerShape(14.dp))
                        .background(
                          if (selected) colors.secondaryContainer else colors.surfaceContainerHigh,
                        )
                        .clickable { onSelectDisplayMode(mode) },
                    contentAlignment = Alignment.Center,
                  ) {
                    Text(
                      text = label,
                      style = MaterialTheme.typography.labelLarge,
                      color = if (selected) colors.onSecondaryContainer else colors.onSurfaceVariant,
                      maxLines = 1,
                      overflow = TextOverflow.Ellipsis,
                    )
                  }
                }
              }
            }
          }

          // Couleurs: Système | Kepik | PC
          Column(verticalArrangement = Arrangement.spacedBy(6.dp)) {
            Text(
              text = stringResource(R.string.settings_theme_label),
              style = MaterialTheme.typography.labelMedium,
              color = colors.onSurfaceVariant,
            )
            val modes = SettingsThemeMode.entries
            Surface(
              shape = RoundedCornerShape(18.dp),
              color = colors.surfaceContainerHigh,
              modifier = Modifier.fillMaxWidth(),
            ) {
              Row(
                modifier = Modifier.fillMaxWidth().padding(4.dp),
                horizontalArrangement = Arrangement.spacedBy(4.dp),
              ) {
                modes.forEach { mode ->
                  val selected = settings.themeMode == mode
                  val label =
                    when (mode) {
                      SettingsThemeMode.Dynamic -> if (isFrench) "Système" else "System"
                      SettingsThemeMode.Seed -> "Kepik"
                      SettingsThemeMode.Pc -> "PC"
                    }
                  Box(
                    modifier =
                      Modifier.weight(1f)
                        .height(40.dp)
                        .clip(RoundedCornerShape(14.dp))
                        .background(
                          if (selected) colors.secondaryContainer else colors.surfaceContainerHigh,
                        )
                        .clickable { onSelectThemeMode(mode) },
                    contentAlignment = Alignment.Center,
                  ) {
                    Text(
                      text = label,
                      style = MaterialTheme.typography.labelLarge,
                      color = if (selected) colors.onSecondaryContainer else colors.onSurfaceVariant,
                      maxLines = 1,
                      overflow = TextOverflow.Ellipsis,
                    )
                  }
                }
              }
            }
          }

          Text(
            text =
              when (settings.themeMode) {
                SettingsThemeMode.Dynamic -> stringResource(R.string.settings_theme_system_desc)
                SettingsThemeMode.Seed -> stringResource(R.string.settings_theme_kepik_desc)
                SettingsThemeMode.Pc -> stringResource(R.string.settings_theme_pc_desc)
              },
            style = MaterialTheme.typography.bodySmall,
            color = colors.onSurfaceVariant,
          )

          if (!pcThemeNote.isNullOrBlank()) {
            Text(
              text = pcThemeNote,
              style = MaterialTheme.typography.bodySmall,
              color = colors.tertiary,
            )
          }

          AnimatedVisibility(visible = settings.themeMode == SettingsThemeMode.Seed) {
            Row(
              modifier = Modifier.fillMaxWidth().padding(top = 4.dp),
              horizontalArrangement = Arrangement.SpaceBetween,
            ) {
              DesktopAccentSwatches.forEach { accent ->
                val argb = (accent.seedArgb ?: 0).toLong() and 0xFFFFFFFFL
                val selected = settings.seedColor == argb
                val swatchColor = Color(argb)
                Column(
                  horizontalAlignment = Alignment.CenterHorizontally,
                  modifier =
                    Modifier.clip(RoundedCornerShape(12.dp))
                      .clickable { onSelectSeed(argb) }
                      .padding(horizontal = 4.dp, vertical = 4.dp),
                ) {
                  Box(
                    modifier =
                      Modifier.size(38.dp)
                        .background(swatchColor, CircleShape)
                        .then(
                          if (selected) {
                            Modifier.border(2.dp, colors.onSurface, CircleShape)
                          } else {
                            Modifier
                          },
                        ),
                    contentAlignment = Alignment.Center,
                  ) {
                    if (selected) {
                      KepikSymbol(
                        glyph = KepikIcons.CHECK,
                        contentDescription = accent.label,
                        size = 18.dp,
                        tint = contrastOnColor(swatchColor),
                      )
                    }
                  }
                  Spacer(Modifier.height(4.dp))
                  Text(
                    text = accent.label,
                    style = MaterialTheme.typography.labelSmall,
                    color = if (selected) colors.onSurface else colors.onSurfaceVariant,
                    maxLines = 1,
                  )
                }
              }
            }
          }

          // Style de couleurs: Tonal | Expressif | Vibrant | Mono (when not Dynamic)
          AnimatedVisibility(visible = settings.themeMode != SettingsThemeMode.Dynamic) {
            Column(verticalArrangement = Arrangement.spacedBy(6.dp)) {
              Text(
                text = stringResource(R.string.settings_color_style),
                style = MaterialTheme.typography.labelMedium,
                color = colors.onSurfaceVariant,
              )
              val currentStyle = KepikColorStyle.fromWire(settings.colorStyle)
              val styles =
                listOf(
                  KepikColorStyle.Tonal to stringResource(R.string.settings_style_tonal),
                  KepikColorStyle.Expressive to stringResource(R.string.settings_style_expressive),
                  KepikColorStyle.Vibrant to stringResource(R.string.settings_style_vibrant),
                  KepikColorStyle.Monochrome to stringResource(R.string.settings_style_mono),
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
                  styles.forEach { (style, label) ->
                    val selected = currentStyle == style
                    Box(
                      modifier =
                        Modifier.weight(1f)
                          .height(38.dp)
                          .clip(RoundedCornerShape(14.dp))
                          .background(
                            if (selected) colors.secondaryContainer else colors.surfaceContainerHigh,
                          )
                          .clickable { onSelectColorStyle(style.wire) },
                      contentAlignment = Alignment.Center,
                    ) {
                      Text(
                        text = label,
                        style = MaterialTheme.typography.labelMedium,
                        color = if (selected) colors.onSecondaryContainer else colors.onSurfaceVariant,
                        maxLines = 1,
                        overflow = TextOverflow.Ellipsis,
                      )
                    }
                  }
                }
              }
            }
          }

          HorizontalDivider(color = KepikTheme.colors.hairline, thickness = 0.5.dp)

          ReasoningViewSetting(settings.reasoningView, onSelectReasoningView)

          HorizontalDivider(color = KepikTheme.colors.hairline, thickness = 0.5.dp)

          // Réduire les animations
          Row(
            modifier = Modifier.fillMaxWidth(),
            verticalAlignment = Alignment.CenterVertically,
            horizontalArrangement = Arrangement.spacedBy(12.dp),
          ) {
            Column(
              modifier = Modifier.weight(1f),
              verticalArrangement = Arrangement.spacedBy(2.dp),
            ) {
              Text(
                text = stringResource(R.string.settings_reduce_motion),
                style = MaterialTheme.typography.titleSmall,
                color = colors.onSurface,
              )
              Text(
                text = stringResource(R.string.settings_reduce_motion_desc),
                style = MaterialTheme.typography.bodySmall,
                color = colors.onSurfaceVariant,
              )
            }
            Switch(
              checked = settings.reduceMotion,
              onCheckedChange = onToggleReduceMotion,
            )
          }
        }
      }
    }

    // 3. Notifications
    Column(
      modifier = Modifier.fillMaxWidth().padding(horizontal = 16.dp),
      verticalArrangement = Arrangement.spacedBy(6.dp),
    ) {
      SettingsGroupHeader(stringResource(R.string.settings_section_notifications))
      Surface(
        shape = RoundedCornerShape(20.dp),
        color = colors.surfaceContainer,
        modifier = Modifier.fillMaxWidth(),
      ) {
        Row(
          modifier = Modifier.fillMaxWidth().padding(horizontal = 16.dp, vertical = 14.dp),
          verticalAlignment = Alignment.CenterVertically,
          horizontalArrangement = Arrangement.spacedBy(12.dp),
        ) {
          Column(
            modifier = Modifier.weight(1f),
            verticalArrangement = Arrangement.spacedBy(2.dp),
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
            onCheckedChange = onToggleNotifications,
          )
        }
      }
    }

    // 4. Outils et MCP
    if (capabilities != null) {
      Column(
        modifier = Modifier.fillMaxWidth().padding(horizontal = 16.dp),
        verticalArrangement = Arrangement.spacedBy(6.dp),
      ) {
        SettingsGroupHeader(stringResource(R.string.settings_tools_section))
        Surface(
          shape = RoundedCornerShape(20.dp),
          color = colors.surfaceContainer,
          modifier = Modifier.fillMaxWidth(),
        ) {
          Column(
            modifier = Modifier.fillMaxWidth().padding(16.dp),
            verticalArrangement = Arrangement.spacedBy(10.dp),
          ) {
            val allServers = capabilities.mcpHttpServers + capabilities.mcpStdioServers
            if (allServers.isEmpty()) {
              Text(
                text = stringResource(R.string.settings_mcp_none),
                style = MaterialTheme.typography.bodySmall,
                color = colors.onSurfaceVariant,
              )
            } else {
              Column(verticalArrangement = Arrangement.spacedBy(6.dp)) {
                capabilities.mcpHttpServers.forEach { server ->
                  McpServerBadgeRow(name = server, transport = "HTTP")
                }
                capabilities.mcpStdioServers.forEach { server ->
                  McpServerBadgeRow(name = server, transport = "stdio")
                }
              }
            }

            if (capabilities.skills.isNotEmpty() || capabilities.enabledTools.isNotEmpty()) {
              HorizontalDivider(color = KepikTheme.colors.hairline, thickness = 0.5.dp)
              FlowRow(
                horizontalArrangement = Arrangement.spacedBy(8.dp),
                verticalArrangement = Arrangement.spacedBy(6.dp),
              ) {
                if (capabilities.skills.isNotEmpty()) {
                  Surface(
                    shape = CircleShape,
                    color = colors.secondaryContainer,
                    contentColor = colors.onSecondaryContainer,
                  ) {
                    Text(
                      text =
                        if (isFrench) "${capabilities.skills.size} compétences"
                        else "${capabilities.skills.size} skills",
                      style = MaterialTheme.typography.labelMedium,
                      modifier = Modifier.padding(horizontal = 10.dp, vertical = 4.dp),
                    )
                  }
                }
                if (capabilities.enabledTools.isNotEmpty()) {
                  Surface(
                    shape = CircleShape,
                    color = colors.surfaceContainerHigh,
                    contentColor = colors.onSurfaceVariant,
                  ) {
                    Text(
                      text =
                        if (isFrench) "${capabilities.enabledTools.size} outils actifs"
                        else "${capabilities.enabledTools.size} active tools",
                      style = MaterialTheme.typography.labelMedium,
                      modifier = Modifier.padding(horizontal = 10.dp, vertical = 4.dp),
                    )
                  }
                }
              }
            }
          }
        }
      }
    }

    // Subtle centered footer
    val footerText =
      if (!serverVersion.isNullOrBlank()) {
        "${stringResource(R.string.settings_footer)} · $serverVersion"
      } else {
        stringResource(R.string.settings_footer)
      }
    Text(
      text = footerText,
      style = MaterialTheme.typography.labelSmall,
      color = colors.onSurfaceVariant,
      textAlign = TextAlign.Center,
      modifier = Modifier.fillMaxWidth().padding(horizontal = 24.dp, vertical = 4.dp),
    )
  }
}

@Composable
private fun McpServerBadgeRow(
  name: String,
  transport: String,
) {
  val colors = MaterialTheme.colorScheme
  Row(
    modifier = Modifier.fillMaxWidth(),
    verticalAlignment = Alignment.CenterVertically,
    horizontalArrangement = Arrangement.spacedBy(8.dp),
  ) {
    KepikSymbol(
      glyph = KepikIcons.PLUGS_CONNECTED,
      contentDescription = null,
      size = 16.dp,
      tint = colors.primary,
    )
    Text(
      text = name,
      style = MaterialTheme.typography.bodyMedium.copy(fontWeight = FontWeight.Medium),
      color = colors.onSurface,
      maxLines = 1,
      overflow = TextOverflow.Ellipsis,
      modifier = Modifier.weight(1f),
    )
    Surface(
      shape = CircleShape,
      color = colors.surfaceContainerHigh,
      contentColor = colors.onSurfaceVariant,
    ) {
      Text(
        text = transport,
        style = KepikTextStyles.Mono,
        modifier = Modifier.padding(horizontal = 8.dp, vertical = 2.dp),
      )
    }
  }
}

@Composable
private fun SettingsGroupHeader(title: String) {
  Text(
    text = title,
    style = MaterialTheme.typography.labelMedium,
    color = MaterialTheme.colorScheme.onSurfaceVariant,
    modifier = Modifier.padding(start = 8.dp),
  )
}

@OptIn(ExperimentalLayoutApi::class)
@Composable
private fun ReasoningViewSetting(current: ReasoningView, onSelect: (ReasoningView) -> Unit) {
  val colors = MaterialTheme.colorScheme
  Column {
    Text(
      text = stringResource(R.string.settings_reasoning_view),
      style = MaterialTheme.typography.titleSmall,
      color = colors.onSurface,
    )
    FlowRow(
      modifier = Modifier.fillMaxWidth().selectableGroup(),
      horizontalArrangement = Arrangement.spacedBy(6.dp),
    ) {
      ReasoningView.entries.forEach { view ->
        ChoicePill(
          label =
            stringResource(
              when (view) {
                ReasoningView.Auto -> R.string.settings_reasoning_auto
                ReasoningView.Open -> R.string.settings_reasoning_open
                ReasoningView.Folded -> R.string.settings_reasoning_folded
              },
            ),
          selected = view == current,
          onClick = { onSelect(view) },
        )
      }
    }
    Text(
      text =
        stringResource(
          when (current) {
            ReasoningView.Auto -> R.string.settings_reasoning_auto_desc
            ReasoningView.Open -> R.string.settings_reasoning_open_desc
            ReasoningView.Folded -> R.string.settings_reasoning_folded_desc
          },
        ),
      style = MaterialTheme.typography.bodySmall,
      color = colors.onSurfaceVariant,
    )
  }
}
