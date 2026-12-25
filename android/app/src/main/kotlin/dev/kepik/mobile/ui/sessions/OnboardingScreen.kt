package dev.kepik.mobile.ui.sessions

import androidx.compose.animation.AnimatedVisibility
import androidx.compose.animation.core.MutableTransitionState
import androidx.compose.animation.core.animateDpAsState
import androidx.compose.animation.expandVertically
import androidx.compose.animation.fadeIn
import androidx.compose.animation.slideInVertically
import androidx.compose.foundation.background
import androidx.compose.foundation.layout.Arrangement
import androidx.compose.foundation.layout.BoxWithConstraints
import androidx.compose.foundation.layout.Column
import androidx.compose.foundation.layout.ExperimentalLayoutApi
import androidx.compose.foundation.layout.FlowRow
import androidx.compose.foundation.layout.PaddingValues
import androidx.compose.foundation.layout.Row
import androidx.compose.foundation.layout.Spacer
import androidx.compose.foundation.layout.WindowInsets
import androidx.compose.foundation.layout.WindowInsetsSides
import androidx.compose.foundation.layout.fillMaxSize
import androidx.compose.foundation.layout.fillMaxWidth
import androidx.compose.foundation.layout.height
import androidx.compose.foundation.layout.imePadding
import androidx.compose.foundation.layout.navigationBarsPadding
import androidx.compose.foundation.layout.offset
import androidx.compose.foundation.layout.only
import androidx.compose.foundation.layout.padding
import androidx.compose.foundation.layout.safeDrawing
import androidx.compose.foundation.layout.size
import androidx.compose.foundation.layout.width
import androidx.compose.foundation.layout.windowInsetsPadding
import androidx.compose.foundation.rememberScrollState
import androidx.compose.foundation.text.KeyboardActions
import androidx.compose.foundation.text.KeyboardOptions
import androidx.compose.foundation.verticalScroll
import androidx.compose.material3.AssistChip
import androidx.compose.material3.AssistChipDefaults
import androidx.compose.material3.ButtonDefaults
import androidx.compose.material3.Icon
import androidx.compose.material3.MaterialTheme
import androidx.compose.material3.OutlinedTextField
import androidx.compose.material3.Surface
import androidx.compose.material3.Text
import androidx.compose.material3.TextButton
import androidx.compose.runtime.Composable
import androidx.compose.runtime.LaunchedEffect
import androidx.compose.runtime.getValue
import androidx.compose.runtime.mutableStateOf
import androidx.compose.runtime.remember
import androidx.compose.runtime.setValue
import androidx.compose.ui.Alignment
import androidx.compose.ui.Modifier
import androidx.compose.ui.platform.LocalConfiguration
import androidx.compose.ui.res.stringResource
import androidx.compose.ui.text.font.FontWeight
import androidx.compose.ui.text.input.ImeAction
import androidx.compose.ui.text.input.KeyboardType
import androidx.compose.ui.text.style.TextOverflow
import androidx.compose.ui.unit.Dp
import androidx.compose.ui.unit.IntOffset
import androidx.compose.ui.unit.IntSize
import androidx.compose.ui.unit.dp
import androidx.lifecycle.compose.collectAsStateWithLifecycle
import androidx.lifecycle.viewmodel.compose.viewModel
import dev.kepik.mobile.R
import dev.kepik.mobile.data.ConnectionState
import dev.kepik.mobile.data.KepikApi
import dev.kepik.mobile.data.SettingsStore
import dev.kepik.mobile.ui.components.ConnectionPill
import dev.kepik.mobile.ui.components.ConnectionState as PillConnectionState
import dev.kepik.mobile.ui.components.KepikButton
import dev.kepik.mobile.ui.components.KepikGlyphs
import dev.kepik.mobile.ui.components.KepikTextButton
import dev.kepik.mobile.ui.theme.KepikMotion
import dev.kepik.mobile.ui.theme.KepikShapes
import dev.kepik.mobile.ui.theme.KepikSpacing
import dev.kepik.mobile.ui.theme.KepikTextStyles
import dev.kepik.mobile.ui.theme.rememberReducedMotion
import kotlinx.coroutines.delay

@Composable
fun OnboardingRoute(
  client: KepikApi,
  lastError: () -> String?,
  saveServerUrl: suspend (String) -> Unit,
  onPaired: () -> Unit,
  modifier: Modifier = Modifier,
  recentUrls: List<String> = emptyList(),
  settingsStore: SettingsStore? = null,
) {
  val viewModel: OnboardingViewModel =
    viewModel {
      OnboardingViewModel(
        client = client,
        lastError = lastError,
        saveServerUrl = saveServerUrl,
        settingsStore = settingsStore,
      )
    }
  val state by viewModel.state.collectAsStateWithLifecycle()
  val connection by viewModel.connection.collectAsStateWithLifecycle()
  val animationsEnabled = !rememberReducedMotion()
  val mergedRecentUrls = remember(recentUrls, state.recentUrls) {
    (state.recentUrls + recentUrls).distinct()
  }

  LaunchedEffect(state.paired) {
    if (state.paired) {
      delay(if (animationsEnabled) 700 else 300)
      onPaired()
    }
  }

  OnboardingScreen(
    state = state.copy(recentUrls = mergedRecentUrls),
    connection = connection,
    onUrlChange = viewModel::onUrlChange,
    onSelectRecentUrl = viewModel::selectRecentUrl,
    onConnect = viewModel::connect,
    onUseLocalDaemon = viewModel::useLocalDaemon,
    animationsEnabled = animationsEnabled,
    modifier = modifier,
  )
}

/**
 * Pairing as a product first screen: the flat tonal slab and scalloped mascot carry identity,
 * while the tonal card carries the daemon URL, recent addresses, and 56dp pill Connect CTA.
 */
@Composable
fun OnboardingScreen(
  state: OnboardingUiState,
  connection: ConnectionState,
  onUrlChange: (String) -> Unit,
  onConnect: () -> Unit,
  onUseLocalDaemon: () -> Unit,
  modifier: Modifier = Modifier,
  onSelectRecentUrl: (String) -> Unit = onUrlChange,
  animationsEnabled: Boolean = true,
) {
  val colors = MaterialTheme.colorScheme
  val cardVisible =
    remember(animationsEnabled) {
      MutableTransitionState(!animationsEnabled).apply { targetState = true }
    }
  var slabSettled by remember { mutableStateOf(!animationsEnabled) }
  LaunchedEffect(Unit) { slabSettled = true }
  val slabOffset by
    animateDpAsState(
      targetValue = if (slabSettled) 0.dp else 8.dp,
      animationSpec = KepikMotion.expand<Dp>(),
      label = "slab-settle",
    )

  BoxWithConstraints(modifier = modifier.fillMaxSize().background(colors.surface)) {
    val slabHeight = minOf(372.dp, maxHeight * 0.43f)
    Column(
      modifier =
        Modifier.fillMaxSize()
          .verticalScroll(rememberScrollState())
          .windowInsetsPadding(WindowInsets.safeDrawing.only(WindowInsetsSides.Horizontal))
          .imePadding()
          .navigationBarsPadding(),
    ) {
      KepikHeroSlab(
        height = slabHeight,
        animationsEnabled = animationsEnabled,
        modifier = Modifier.offset(y = slabOffset),
      )

      AnimatedVisibility(
        visibleState = cardVisible,
        enter =
          fadeIn(animationSpec = KepikMotion.DefaultEffects) +
            slideInVertically(animationSpec = KepikMotion.expand<IntOffset>()) { height -> height / 10 },
        modifier = Modifier.fillMaxWidth(),
      ) {
        ConnectionCard(
          state = state,
          connection = connection,
          onUrlChange = onUrlChange,
          onSelectRecentUrl = onSelectRecentUrl,
          onConnect = onConnect,
          onUseLocalDaemon = onUseLocalDaemon,
          modifier =
            Modifier.fillMaxWidth()
              .padding(horizontal = KepikSpacing.Space200)
              .offset(y = (-24).dp),
        )
      }

      Text(
        text = stringResource(R.string.onboarding_privacy_note),
        style = MaterialTheme.typography.labelMedium,
        color = colors.onSurfaceVariant,
        modifier = Modifier.padding(start = 24.dp, end = 24.dp, top = 4.dp),
      )
      Spacer(Modifier.height(28.dp))
    }
  }
}

@OptIn(ExperimentalLayoutApi::class)
@Composable
private fun ConnectionCard(
  state: OnboardingUiState,
  connection: ConnectionState,
  onUrlChange: (String) -> Unit,
  onSelectRecentUrl: (String) -> Unit,
  onConnect: () -> Unit,
  onUseLocalDaemon: () -> Unit,
  modifier: Modifier = Modifier,
) {
  val colors = MaterialTheme.colorScheme
  val isFrench = LocalConfiguration.current.locales[0]?.language == "fr"

  Surface(
    modifier = modifier,
    shape = KepikShapes.Card,
    color = colors.surfaceContainerLow,
    tonalElevation = 0.dp,
    shadowElevation = 0.dp,
  ) {
    Column(
      modifier = Modifier.fillMaxWidth().padding(20.dp),
      verticalArrangement = Arrangement.spacedBy(14.dp),
    ) {
      Row(verticalAlignment = Alignment.CenterVertically) {
        Text(
          text = stringResource(R.string.connection_sheet_title).uppercase(),
          style = KepikTextStyles.Overline,
          color = colors.onSurfaceVariant,
          modifier = Modifier.weight(1f),
        )
        ConnectionPill(
          state = connection.toPillState(),
          latencyMs = null,
          onClick = {},
        )
      }

      Text(
        text = stringResource(R.string.onboarding_subtitle),
        style = MaterialTheme.typography.bodyMedium,
        color = colors.onSurfaceVariant,
      )

      OutlinedTextField(
        value = state.url,
        onValueChange = onUrlChange,
        modifier = Modifier.fillMaxWidth(),
        label = { Text(stringResource(R.string.onboarding_server_url_label)) },
        placeholder = { Text(stringResource(R.string.onboarding_server_url_placeholder)) },
        leadingIcon = { LinkGlyph(tint = colors.onSurfaceVariant) },
        singleLine = true,
        enabled = !state.connecting && !state.paired,
        shape = KepikShapes.Field,
        keyboardOptions =
          KeyboardOptions(keyboardType = KeyboardType.Uri, imeAction = ImeAction.Go),
        keyboardActions =
          KeyboardActions(onGo = { if (!state.connecting && !state.paired) onConnect() }),
      )

      if (state.recentUrls.isNotEmpty()) {
        Column(verticalArrangement = Arrangement.spacedBy(6.dp)) {
          Text(
            text = if (isFrench) "Adresses récentes" else "Recent addresses",
            style = MaterialTheme.typography.labelMedium,
            color = colors.onSurfaceVariant,
          )
          FlowRow(
            horizontalArrangement = Arrangement.spacedBy(8.dp),
            verticalArrangement = Arrangement.spacedBy(4.dp),
          ) {
            state.recentUrls.forEach { recent ->
              AssistChip(
                onClick = { if (!state.connecting && !state.paired) onSelectRecentUrl(recent) },
                enabled = !state.connecting && !state.paired,
                shape = KepikShapes.Chip,
                colors =
                  AssistChipDefaults.assistChipColors(
                    containerColor = colors.surfaceContainerHigh,
                    labelColor = colors.onSurface,
                  ),
                label = {
                  Text(
                    text = recent.removePrefix("wss://").removePrefix("ws://").trimEnd('/'),
                    maxLines = 1,
                    overflow = TextOverflow.Ellipsis,
                  )
                },
              )
            }
          }
        }
      }

      val buttonLabel =
        when {
          state.paired -> stringResource(R.string.onboarding_connected_title)
          state.connecting -> stringResource(R.string.onboarding_connecting)
          else -> stringResource(R.string.onboarding_connect)
        }
      KepikButton(
        label = buttonLabel,
        onClick = onConnect,
        modifier = Modifier.fillMaxWidth(),
        loading = state.connecting,
        enabled = !state.connecting,
        icon =
          if (state.paired) {
            {
              Icon(
                imageVector = KepikGlyphs.Check,
                contentDescription = null,
                modifier = Modifier.size(18.dp),
              )
            }
          } else {
            null
          },
      )

      AnimatedVisibility(
        visible = state.error != null,
        enter =
          fadeIn(animationSpec = KepikMotion.DefaultEffects) +
            expandVertically(animationSpec = KepikMotion.expand<IntSize>()),
      ) {
        InlineConnectionError(
          error = localizeOnboardingError(state.error.orEmpty()),
          onRetry = onConnect,
        )
      }

      TextButton(
        onClick = onUseLocalDaemon,
        enabled = !state.connecting && !state.paired,
        colors =
          ButtonDefaults.textButtonColors(
            contentColor = colors.onSurfaceVariant,
            disabledContentColor = colors.onSurfaceVariant.copy(alpha = 0.38f),
          ),
        contentPadding = PaddingValues(horizontal = 4.dp, vertical = 12.dp),
        modifier = Modifier.height(48.dp),
      ) {
        UsbGlyph()
        Spacer(Modifier.width(8.dp))
        Text(
          text = stringResource(R.string.onboarding_use_local),
          style = MaterialTheme.typography.bodyMedium.copy(fontWeight = FontWeight.Medium),
        )
      }
    }
  }
}

@Composable
private fun localizeOnboardingError(raw: String): String {
  val trimmed = raw.trim()
  return when {
    trimmed.isEmpty() -> stringResource(R.string.onboarding_error_unreachable)
    trimmed == "Enter the daemon URL." ||
      trimmed == "Use a ws:// or wss:// URL." ||
      trimmed == "Add the daemon host after the scheme." ->
      stringResource(R.string.onboarding_error_invalid_url)
    else -> trimmed
  }
}

@Composable
private fun InlineConnectionError(error: String, onRetry: () -> Unit) {
  val colors = MaterialTheme.colorScheme
  Surface(
    modifier = Modifier.fillMaxWidth(),
    shape = KepikShapes.CardSmall,
    color = colors.errorContainer,
    contentColor = colors.onErrorContainer,
  ) {
    Row(
      modifier = Modifier.padding(14.dp),
      verticalAlignment = Alignment.Top,
      horizontalArrangement = Arrangement.spacedBy(10.dp),
    ) {
      Icon(
        imageVector = KepikGlyphs.Warning,
        contentDescription = null,
        tint = colors.onErrorContainer,
        modifier = Modifier.padding(top = 2.dp).size(18.dp),
      )
      Column(modifier = Modifier.weight(1f), verticalArrangement = Arrangement.spacedBy(4.dp)) {
        Text(
          text = stringResource(R.string.onboarding_error_unreachable),
          style = MaterialTheme.typography.titleSmall,
          color = colors.onErrorContainer,
        )
        Text(
          text = error,
          style = MaterialTheme.typography.bodySmall,
          color = colors.onErrorContainer.copy(alpha = 0.86f),
        )
        KepikTextButton(
          label = stringResource(R.string.action_retry),
          onClick = onRetry,
        )
      }
    }
  }
}

internal fun ConnectionState.toPillState(): PillConnectionState =
  when (this) {
    ConnectionState.Idle -> PillConnectionState.Idle
    ConnectionState.Connecting -> PillConnectionState.Connecting
    ConnectionState.Connected -> PillConnectionState.Connected
    ConnectionState.Reconnecting -> PillConnectionState.Reconnecting
    ConnectionState.Failed -> PillConnectionState.Failed
  }
