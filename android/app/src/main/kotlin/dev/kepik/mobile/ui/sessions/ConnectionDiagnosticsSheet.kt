package dev.kepik.mobile.ui.sessions

import android.content.ClipData
import androidx.compose.animation.AnimatedVisibility
import androidx.compose.animation.expandVertically
import androidx.compose.animation.fadeIn
import androidx.compose.animation.fadeOut
import androidx.compose.animation.shrinkVertically
import androidx.compose.foundation.BorderStroke
import androidx.compose.foundation.layout.Arrangement
import androidx.compose.foundation.layout.Column
import androidx.compose.foundation.layout.PaddingValues
import androidx.compose.foundation.layout.Row
import androidx.compose.foundation.layout.fillMaxWidth
import androidx.compose.foundation.layout.heightIn
import androidx.compose.foundation.layout.navigationBarsPadding
import androidx.compose.foundation.layout.padding
import androidx.compose.foundation.layout.size
import androidx.compose.foundation.rememberScrollState
import androidx.compose.foundation.text.selection.SelectionContainer
import androidx.compose.foundation.verticalScroll
import androidx.compose.material3.BottomSheetDefaults
import androidx.compose.material3.CircularProgressIndicator
import androidx.compose.material3.ExperimentalMaterial3Api
import androidx.compose.material3.FilledTonalButton
import androidx.compose.material3.Icon
import androidx.compose.material3.IconButton
import androidx.compose.material3.MaterialTheme
import androidx.compose.material3.ModalBottomSheet
import androidx.compose.material3.OutlinedButton
import androidx.compose.material3.SheetValue
import androidx.compose.material3.Surface
import androidx.compose.material3.Text
import androidx.compose.material3.rememberBottomSheetState
import androidx.compose.runtime.Composable
import androidx.compose.runtime.LaunchedEffect
import androidx.compose.runtime.getValue
import androidx.compose.runtime.mutableStateListOf
import androidx.compose.runtime.mutableStateOf
import androidx.compose.runtime.remember
import androidx.compose.runtime.rememberCoroutineScope
import androidx.compose.runtime.setValue
import androidx.compose.ui.Alignment
import androidx.compose.ui.Modifier
import androidx.compose.ui.platform.ClipEntry
import androidx.compose.ui.platform.LocalClipboard
import androidx.compose.ui.platform.LocalConfiguration
import androidx.compose.ui.res.stringResource
import androidx.compose.ui.text.style.TextOverflow
import androidx.compose.ui.unit.IntSize
import androidx.compose.ui.unit.dp
import dev.kepik.mobile.R
import dev.kepik.mobile.data.ConnectionState
import dev.kepik.mobile.data.KepikApi
import dev.kepik.mobile.data.normalizeServerUrl
import dev.kepik.mobile.ui.components.ConnectionPill
import dev.kepik.mobile.ui.components.KepikButton
import dev.kepik.mobile.ui.components.KepikGlyphs
import dev.kepik.mobile.ui.components.KepikTextButton
import dev.kepik.mobile.ui.components.formatLatency
import dev.kepik.mobile.ui.theme.KepikMotion
import dev.kepik.mobile.ui.theme.KepikShapes
import dev.kepik.mobile.ui.theme.KepikSpacing
import dev.kepik.mobile.ui.theme.KepikTextStyles
import dev.kepik.mobile.ui.theme.KepikTheme
import kotlinx.coroutines.CancellationException
import kotlinx.coroutines.delay
import kotlinx.coroutines.launch
import kotlinx.serialization.json.JsonObject

@OptIn(ExperimentalMaterial3Api::class)
@Composable
fun ConnectionDiagnosticsSheet(
  serverUrl: String,
  connection: ConnectionState,
  latencyMs: Long?,
  client: KepikApi,
  lastError: () -> String?,
  reconnecting: Boolean,
  reconnectError: String?,
  onReconnect: () -> Unit,
  onDisconnect: () -> Unit,
  onEditUrl: () -> Unit,
  onDismiss: () -> Unit,
  modifier: Modifier = Modifier,
) {
  val sheetState =
    rememberBottomSheetState(
      initialValue = SheetValue.Hidden,
      enabledValues = setOf(SheetValue.Hidden, SheetValue.Expanded),
    )
  val colors = MaterialTheme.colorScheme
  val extended = KepikTheme.colors
  val scope = rememberCoroutineScope()
  val clipboard = LocalClipboard.current
  val isFrench = LocalConfiguration.current.locales[0]?.language == "fr"

  var pinging by remember { mutableStateOf(false) }
  var pingError by remember { mutableStateOf<String?>(null) }
  var lastMeasuredRtt by remember { mutableStateOf(latencyMs) }
  val recentSamples = remember { mutableStateListOf<String>() }
  var diagnosticsExpanded by remember { mutableStateOf(false) }
  var copiedEndpoint by remember { mutableStateOf(false) }

  var versionInfo by remember { mutableStateOf<JsonObject?>(null) }
  var versionError by remember { mutableStateOf<String?>(null) }
  var loadingVersion by remember { mutableStateOf(false) }

  LaunchedEffect(latencyMs) {
    if (latencyMs != null) lastMeasuredRtt = latencyMs
  }
  LaunchedEffect(copiedEndpoint) {
    if (copiedEndpoint) {
      delay(1_600)
      copiedEndpoint = false
    }
  }
  LaunchedEffect(connection) {
    if (connection == ConnectionState.Connected && versionInfo == null && !loadingVersion) {
      loadingVersion = true
      versionError = null
      try {
        versionInfo = client.version()
      } catch (cancellation: CancellationException) {
        throw cancellation
      } catch (failure: Exception) {
        versionError = failure.message
      } finally {
        loadingVersion = false
      }
    }
  }

  val notConnectedMsg = stringResource(R.string.connection_error_not_connected)
  val unreachableMsg = stringResource(R.string.connection_error_unreachable)

  fun runPingCheck() {
    if (pinging) return
    if (connection != ConnectionState.Connected) {
      pingError = notConnectedMsg
      return
    }
    scope.launch {
      pinging = true
      pingError = null
      val startNanos = System.nanoTime()
      try {
        client.ping()
        val measured =
          client.latencyMs.value ?: ((System.nanoTime() - startNanos) / 1_000_000L).coerceAtLeast(0L)
        lastMeasuredRtt = measured
        recentSamples.add(0, "ping -> ${formatLatency(measured)}")
        if (recentSamples.size > 5) recentSamples.removeAt(recentSamples.lastIndex)
      } catch (cancellation: CancellationException) {
        throw cancellation
      } catch (failure: Exception) {
        val message = failure.message ?: unreachableMsg
        pingError = message
        recentSamples.add(0, "ping failed: $message")
        if (recentSamples.size > 5) recentSamples.removeAt(recentSamples.lastIndex)
      } finally {
        pinging = false
      }
    }
  }

  val normalizedEndpoint = remember(serverUrl) { normalizeServerUrl(serverUrl) }
  val transportLabel = statusChipLabel(serverUrl, connection)
  val activeError = reconnectError ?: pingError ?: lastError()

  ModalBottomSheet(
    onDismissRequest = onDismiss,
    sheetState = sheetState,
    modifier = modifier,
    shape = KepikShapes.Sheet,
    containerColor = colors.surfaceContainer,
    dragHandle = { BottomSheetDefaults.DragHandle() },
  ) {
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
          text = stringResource(R.string.connection_sheet_title),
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

      // Status overview card
      Surface(
        shape = KepikShapes.LargeIncreased,
        color = colors.surfaceContainerLow,
        modifier = Modifier.fillMaxWidth(),
      ) {
        Column(
          modifier = Modifier.padding(KepikSpacing.Space200),
          verticalArrangement = Arrangement.spacedBy(KepikSpacing.Space125),
        ) {
          Row(
            modifier = Modifier.fillMaxWidth(),
            verticalAlignment = Alignment.CenterVertically,
            horizontalArrangement = Arrangement.SpaceBetween,
          ) {
            Text(
              text = stringResource(R.string.connection_diagnostics_status),
              style = MaterialTheme.typography.titleSmall,
              color = colors.onSurfaceVariant,
            )
            ConnectionPill(
              state = connection.toPillState(),
              latencyMs = lastMeasuredRtt,
              onClick = { runPingCheck() },
            )
          }
          Text(
            text = "${connectionLabel(connection)} · $transportLabel",
            style = MaterialTheme.typography.titleMedium,
            color = colors.onSurface,
          )
          Text(
            text = connectionSummary(connection),
            style = MaterialTheme.typography.bodySmall,
            color = colors.onSurfaceVariant,
          )
        }
      }

      // Live Ping RTT & Daemon Version card
      Surface(
        shape = KepikShapes.LargeIncreased,
        color = colors.surfaceContainerLow,
        modifier = Modifier.fillMaxWidth(),
      ) {
        Column(
          modifier = Modifier.padding(KepikSpacing.Space200),
          verticalArrangement = Arrangement.spacedBy(KepikSpacing.Space150),
        ) {
          Row(
            modifier = Modifier.fillMaxWidth(),
            verticalAlignment = Alignment.CenterVertically,
          ) {
            Column(modifier = Modifier.weight(1f), verticalArrangement = Arrangement.spacedBy(2.dp)) {
              Text(
                text = stringResource(R.string.connection_diagnostics_latency),
                style = MaterialTheme.typography.titleSmall,
                color = colors.onSurfaceVariant,
              )
              Text(
                text = lastMeasuredRtt?.let(::formatLatency) ?: "—",
                style = KepikTextStyles.Mono,
                color =
                  if (lastMeasuredRtt != null && connection == ConnectionState.Connected) {
                    extended.success
                  } else {
                    colors.onSurface
                  },
              )
            }
            FilledTonalButton(
              onClick = ::runPingCheck,
              enabled = !pinging && connection == ConnectionState.Connected,
              shape = KepikShapes.Chip,
              contentPadding = PaddingValues(horizontal = 16.dp, vertical = 10.dp),
            ) {
              if (pinging) {
                CircularProgressIndicator(
                  modifier = Modifier.size(16.dp),
                  strokeWidth = 2.dp,
                )
              } else {
                Text(
                  text = stringResource(R.string.connection_diagnostics_check),
                  style = MaterialTheme.typography.labelLarge,
                )
              }
            }
          }

          Row(
            modifier = Modifier.fillMaxWidth(),
            verticalAlignment = Alignment.CenterVertically,
            horizontalArrangement = Arrangement.SpaceBetween,
          ) {
            Text(
              text = stringResource(R.string.settings_server_label),
              style = MaterialTheme.typography.titleSmall,
              color = colors.onSurfaceVariant,
            )
            Text(
              text =
                when {
                  loadingVersion -> stringResource(R.string.settings_version_reading)
                  versionError != null -> stringResource(R.string.settings_version_unavailable)
                  versionInfo != null -> daemonVersionLabel(versionInfo)
                  else -> stringResource(R.string.settings_version_unavailable)
                },
              style = KepikTextStyles.Mono,
              color = colors.onSurface,
              maxLines = 1,
              overflow = TextOverflow.Ellipsis,
            )
          }
        }
      }

      // Endpoint card
      Surface(
        shape = KepikShapes.LargeIncreased,
        color = colors.surfaceContainerLow,
        modifier = Modifier.fillMaxWidth(),
      ) {
        Column(
          modifier = Modifier.padding(KepikSpacing.Space200),
          verticalArrangement = Arrangement.spacedBy(KepikSpacing.Space100),
        ) {
          Row(
            modifier = Modifier.fillMaxWidth(),
            verticalAlignment = Alignment.CenterVertically,
          ) {
            Text(
              text = stringResource(R.string.connection_diagnostics_endpoint),
              style = MaterialTheme.typography.titleSmall,
              color = colors.onSurfaceVariant,
              modifier = Modifier.weight(1f),
            )
            IconButton(
              onClick = {
                scope.launch {
                  clipboard.setClipEntry(
                    ClipEntry(ClipData.newPlainText("Daemon endpoint", normalizedEndpoint)),
                  )
                  copiedEndpoint = true
                }
              },
              modifier = Modifier.size(36.dp),
            ) {
              Icon(
                imageVector = if (copiedEndpoint) KepikGlyphs.Check else KepikGlyphs.Copy,
                contentDescription =
                  if (copiedEndpoint) stringResource(R.string.action_copied)
                  else stringResource(R.string.action_copy),
                tint = if (copiedEndpoint) extended.success else colors.onSurfaceVariant,
                modifier = Modifier.size(18.dp),
              )
            }
          }
          SelectionContainer {
            Text(
              text = normalizedEndpoint,
              style = KepikTextStyles.Code,
              color = colors.onSurface,
            )
          }
          if (serverUrl.trim() != normalizedEndpoint) {
            Text(
              text = serverUrl.trim(),
              style = MaterialTheme.typography.bodySmall,
              color = colors.onSurfaceVariant,
              maxLines = 1,
              overflow = TextOverflow.Ellipsis,
            )
          }
          KepikTextButton(
            label = if (isFrench) "Modifier l'URL dans Paramètres" else "Edit server URL in Settings",
            onClick = onEditUrl,
          )
        }
      }

      // Expandable recent diagnostics
      Surface(
        onClick = { diagnosticsExpanded = !diagnosticsExpanded },
        shape = KepikShapes.LargeIncreased,
        color = colors.surfaceContainerLow,
        modifier = Modifier.fillMaxWidth(),
      ) {
        Column(
          modifier = Modifier.padding(KepikSpacing.Space200),
          verticalArrangement = Arrangement.spacedBy(KepikSpacing.Space125),
        ) {
          Row(
            modifier = Modifier.fillMaxWidth(),
            verticalAlignment = Alignment.CenterVertically,
          ) {
            Text(
              text = if (isFrench) "Diagnostics récents" else "Recent diagnostics",
              style = MaterialTheme.typography.titleSmall,
              color = colors.onSurfaceVariant,
              modifier = Modifier.weight(1f),
            )
            Icon(
              imageVector =
                if (diagnosticsExpanded) KepikGlyphs.ChevronDown else KepikGlyphs.ChevronRight,
              contentDescription = null,
              tint = colors.onSurfaceVariant,
              modifier = Modifier.size(18.dp),
            )
          }

          AnimatedVisibility(
            visible = diagnosticsExpanded,
            enter =
              fadeIn(animationSpec = KepikMotion.DefaultEffects) +
                expandVertically(animationSpec = KepikMotion.expand<IntSize>()),
            exit =
              fadeOut(animationSpec = KepikMotion.FastEffects) +
                shrinkVertically(animationSpec = KepikMotion.expand<IntSize>()),
          ) {
            Column(verticalArrangement = Arrangement.spacedBy(KepikSpacing.Space100)) {
              Text(
                text = stringResource(R.string.connection_diagnostics_last_error),
                style = MaterialTheme.typography.labelMedium,
                color = colors.onSurfaceVariant,
              )
              Text(
                text =
                  activeError
                    ?: if (isFrench) "Aucune erreur récente." else "No recent transport errors.",
                style = KepikTextStyles.CodeSmall,
                color = if (activeError != null) colors.error else colors.onSurfaceVariant,
              )
              if (recentSamples.isNotEmpty()) {
                Text(
                  text = if (isFrench) "Derniers tests" else "Recent checks",
                  style = MaterialTheme.typography.labelMedium,
                  color = colors.onSurfaceVariant,
                )
                recentSamples.forEach { sample ->
                  Text(
                    text = sample,
                    style = KepikTextStyles.CodeSmall,
                    color = colors.onSurface,
                  )
                }
              }
            }
          }
        }
      }

      if (activeError != null && !diagnosticsExpanded) {
        Surface(
          shape = KepikShapes.CardSmall,
          color = colors.errorContainer,
          contentColor = colors.onErrorContainer,
          modifier = Modifier.fillMaxWidth(),
        ) {
          Row(
            modifier = Modifier.padding(KepikSpacing.Space150),
            horizontalArrangement = Arrangement.spacedBy(KepikSpacing.Space100),
            verticalAlignment = Alignment.CenterVertically,
          ) {
            Icon(
              imageVector = KepikGlyphs.Warning,
              contentDescription = null,
              modifier = Modifier.size(18.dp),
            )
            Text(
              text = activeError,
              style = MaterialTheme.typography.bodySmall,
              modifier = Modifier.weight(1f),
            )
          }
        }
      }

      Row(
        modifier = Modifier.fillMaxWidth(),
        verticalAlignment = Alignment.CenterVertically,
        horizontalArrangement = Arrangement.spacedBy(KepikSpacing.Space125),
      ) {
        KepikButton(
          label =
            if (reconnecting) stringResource(R.string.settings_reconnecting)
            else stringResource(R.string.settings_reconnect),
          onClick = onReconnect,
          loading = reconnecting,
          enabled = !reconnecting,
          modifier = Modifier.weight(1f),
        )
        OutlinedButton(
          onClick = onDisconnect,
          modifier = Modifier.heightIn(min = 56.dp),
          shape = KepikShapes.Full,
          border = BorderStroke(1.dp, colors.error.copy(alpha = 0.45f)),
        ) {
          Text(
            text = stringResource(R.string.settings_disconnect),
            style = MaterialTheme.typography.labelLarge,
            color = colors.error,
          )
        }
      }
    }
  }
}
