package dev.kepik.mobile.ui.sessions

import androidx.compose.animation.AnimatedContent
import androidx.compose.animation.AnimatedVisibility
import androidx.compose.animation.core.MutableTransitionState
import androidx.compose.animation.core.animateDpAsState
import androidx.compose.animation.expandVertically
import androidx.compose.animation.fadeIn
import androidx.compose.animation.fadeOut
import androidx.compose.animation.scaleIn
import androidx.compose.animation.slideInVertically
import androidx.compose.animation.togetherWith
import androidx.compose.foundation.background
import androidx.compose.foundation.interaction.MutableInteractionSource
import androidx.compose.foundation.interaction.collectIsPressedAsState
import androidx.compose.foundation.layout.Arrangement
import androidx.compose.foundation.layout.Box
import androidx.compose.foundation.layout.BoxWithConstraints
import androidx.compose.foundation.layout.Column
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
import androidx.compose.foundation.shape.CircleShape
import androidx.compose.foundation.shape.RoundedCornerShape
import androidx.compose.foundation.text.KeyboardActions
import androidx.compose.foundation.text.KeyboardOptions
import androidx.compose.foundation.verticalScroll
import androidx.compose.material3.Button
import androidx.compose.material3.ButtonDefaults
import androidx.compose.material3.CircularProgressIndicator
import androidx.compose.material3.LocalContentColor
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
import androidx.compose.ui.graphics.graphicsLayer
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
import dev.kepik.mobile.data.ConnectionState
import dev.kepik.mobile.data.KepikApi
import dev.kepik.mobile.ui.theme.KepikMotion
import dev.kepik.mobile.ui.theme.KepikShapes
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
) {
  val viewModel: OnboardingViewModel =
    viewModel { OnboardingViewModel(client = client, lastError = lastError, saveServerUrl = saveServerUrl) }
  val state by viewModel.state.collectAsStateWithLifecycle()
  val connection by viewModel.connection.collectAsStateWithLifecycle()
  val animationsEnabled = !rememberReducedMotion()

  LaunchedEffect(state.paired) {
    if (state.paired) {
      delay(if (animationsEnabled) 700 else 300)
      onPaired()
    }
  }

  OnboardingScreen(
    state = state,
    connection = connection,
    onUrlChange = viewModel::onUrlChange,
    onConnect = viewModel::connect,
    onUseLocalDaemon = viewModel::useLocalDaemon,
    animationsEnabled = animationsEnabled,
    modifier = modifier,
  )
}

/**
 * Pairing as a product first screen: the flat tonal slab and the mascot carry identity, the
 * card carries the decision. No gradients and no ambient loops; the mascot fans once.
 */
@Composable
fun OnboardingScreen(
  state: OnboardingUiState,
  connection: ConnectionState,
  onUrlChange: (String) -> Unit,
  onConnect: () -> Unit,
  onUseLocalDaemon: () -> Unit,
  modifier: Modifier = Modifier,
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
    val slabHeight = minOf(380.dp, maxHeight * 0.44f)
    Column(
      modifier =
        Modifier.fillMaxSize()
          .verticalScroll(rememberScrollState())
          .windowInsetsPadding(WindowInsets.safeDrawing.only(WindowInsetsSides.Horizontal))
          .imePadding()
          .navigationBarsPadding()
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
          animationsEnabled = animationsEnabled,
          onUrlChange = onUrlChange,
          onConnect = onConnect,
          onUseLocalDaemon = onUseLocalDaemon,
          modifier =
            Modifier.fillMaxWidth()
              .padding(horizontal = 16.dp)
              .offset(y = (-24).dp),
        )
      }

      Text(
        text = "Sessions stay on your machine.",
        style = MaterialTheme.typography.labelMedium,
        color = colors.onSurfaceVariant,
        modifier = Modifier.padding(start = 24.dp, end = 24.dp, top = 4.dp),
      )
      Spacer(Modifier.height(28.dp))
    }
  }
}

@Composable
private fun ConnectionCard(
  state: OnboardingUiState,
  connection: ConnectionState,
  animationsEnabled: Boolean,
  onUrlChange: (String) -> Unit,
  onConnect: () -> Unit,
  onUseLocalDaemon: () -> Unit,
  modifier: Modifier = Modifier,
) {
  val colors = MaterialTheme.colorScheme
  val interactionSource = remember { MutableInteractionSource() }
  val pressed by interactionSource.collectIsPressedAsState()
  val scale by
    androidx.compose.animation.core.animateFloatAsState(
      targetValue = if (pressed && animationsEnabled) 0.97f else 1f,
      animationSpec = KepikMotion.Press,
      label = "connect-press",
    )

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
      Text(
        text = "CONNECTION",
        style = KepikTextStyles.Overline,
        color = colors.onSurfaceVariant,
      )
      Row(verticalAlignment = Alignment.CenterVertically) {
        Text(
          text = "Connect to your PC",
          style = MaterialTheme.typography.titleLarge,
          color = colors.onSurface,
          maxLines = 1,
          overflow = TextOverflow.Ellipsis,
          modifier = Modifier.weight(1f),
        )
        Spacer(Modifier.width(8.dp))
        OnboardingStatus(connection = connection, animationsEnabled = animationsEnabled)
      }

      OutlinedTextField(
        value = state.url,
        onValueChange = onUrlChange,
        modifier = Modifier.fillMaxWidth(),
        label = { Text("Server URL") },
        placeholder = { Text("wss://your-daemon.ts.net") },
        leadingIcon = { LinkGlyph(tint = colors.onSurfaceVariant) },
        singleLine = true,
        enabled = !state.connecting && !state.paired,
        shape = RoundedCornerShape(20.dp),
        keyboardOptions =
          KeyboardOptions(keyboardType = KeyboardType.Uri, imeAction = ImeAction.Go),
        keyboardActions = KeyboardActions(onGo = { if (!state.connecting && !state.paired) onConnect() }),
      )

      Button(
        onClick = onConnect,
        enabled = !state.connecting,
        modifier =
          Modifier.fillMaxWidth()
            .height(56.dp)
            .graphicsLayer {
              scaleX = scale
              scaleY = scale
            },
        shape = RoundedCornerShape(20.dp),
        interactionSource = interactionSource,
      ) {
        val phase =
          when {
            state.paired -> ConnectPhase.Connected
            state.connecting -> ConnectPhase.Connecting
            else -> ConnectPhase.Idle
          }
        AnimatedContent(
          targetState = phase,
          transitionSpec = {
            (
              fadeIn(animationSpec = KepikMotion.DefaultEffects) +
                scaleIn(
                  initialScale = 0.82f,
                  animationSpec = KepikMotion.expand<Float>(),
                )
            ) togetherWith fadeOut(animationSpec = KepikMotion.FastEffects)
          },
          label = "connect-phase",
        ) { current ->
          Row(verticalAlignment = Alignment.CenterVertically) {
            when (current) {
              ConnectPhase.Connected -> {
                CheckGlyph()
                Spacer(Modifier.width(8.dp))
                Text("Connected")
              }
              ConnectPhase.Connecting -> {
                CircularProgressIndicator(
                  modifier = Modifier.size(18.dp),
                  strokeWidth = 2.dp,
                  color = colors.onPrimary,
                )
                Spacer(Modifier.width(10.dp))
                Text("Connecting…")
              }
              ConnectPhase.Idle -> {
                Text("Connect")
                Spacer(Modifier.width(8.dp))
                ArrowRightGlyph(tint = LocalContentColor.current)
              }
            }
          }
        }
      }

      AnimatedVisibility(
        visible = state.error != null,
        enter =
          fadeIn(animationSpec = KepikMotion.DefaultEffects) +
            expandVertically(animationSpec = KepikMotion.expand<IntSize>()),
      ) {
        InlineConnectionError(error = state.error.orEmpty(), onRetry = onConnect)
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
          text = "Use a local daemon (USB)",
          style = MaterialTheme.typography.bodyMedium.copy(fontWeight = FontWeight.Medium),
        )
      }
    }
  }
}

@Composable
private fun OnboardingStatus(connection: ConnectionState, animationsEnabled: Boolean) {
  val colors = MaterialTheme.colorScheme
  val inFlight = isConnectionInFlight(connection)
  when {
    connection == ConnectionState.Connected ->
      Row(verticalAlignment = Alignment.CenterVertically) {
        Box(modifier = Modifier.size(7.dp).background(colors.primary, CircleShape))
        Spacer(Modifier.width(6.dp))
        Text(
          text = "Live",
          style = MaterialTheme.typography.labelLarge,
          color = colors.onSurfaceVariant,
        )
      }
    inFlight ->
      KepikStatusChip(
        label = if (connection == ConnectionState.Reconnecting) "Reconnecting" else "Connecting…",
        containerColor = colors.tertiaryContainer,
        contentColor = colors.onTertiaryContainer,
        dotColor = colors.tertiary,
        pulsing = true,
        animationsEnabled = animationsEnabled,
      )
    else ->
      KepikStatusChip(
        label = "Offline",
        containerColor = colors.surfaceContainerHighest,
        contentColor = colors.onSurfaceVariant,
        dotColor = colors.outline,
        pulsing = false,
        animationsEnabled = animationsEnabled,
      )
  }
}

private enum class ConnectPhase { Idle, Connecting, Connected }

@Composable
private fun InlineConnectionError(error: String, onRetry: () -> Unit) {
  val colors = MaterialTheme.colorScheme
  Surface(
    modifier = Modifier.fillMaxWidth(),
    shape = RoundedCornerShape(20.dp),
    color = colors.surfaceContainerHighest,
  ) {
    Row(modifier = Modifier.padding(14.dp), verticalAlignment = Alignment.Top) {
      Box(
        modifier =
          Modifier.padding(top = 5.dp)
            .size(7.dp)
            .background(colors.error, CircleShape)
      )
      Spacer(Modifier.width(10.dp))
      Column(modifier = Modifier.weight(1f)) {
        Text(
          text = "Couldn't connect",
          style = MaterialTheme.typography.titleSmall,
          color = colors.error,
        )
        Text(
          text = error,
          style = MaterialTheme.typography.bodySmall,
          color = colors.onSurfaceVariant,
        )
        TextButton(
          onClick = onRetry,
          contentPadding = PaddingValues(horizontal = 0.dp, vertical = 2.dp),
        ) {
          Text("Retry", color = colors.primary)
        }
      }
    }
  }
}
