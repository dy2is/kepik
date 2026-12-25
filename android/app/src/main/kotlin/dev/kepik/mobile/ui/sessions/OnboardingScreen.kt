package dev.kepik.mobile.ui.sessions

import androidx.compose.foundation.background
import androidx.compose.foundation.layout.Arrangement
import androidx.compose.foundation.layout.Box
import androidx.compose.foundation.layout.Column
import androidx.compose.foundation.layout.ExperimentalLayoutApi
import androidx.compose.foundation.layout.FlowRow
import androidx.compose.foundation.layout.Row
import androidx.compose.foundation.layout.Spacer
import androidx.compose.foundation.layout.fillMaxSize
import androidx.compose.foundation.layout.fillMaxWidth
import androidx.compose.foundation.layout.height
import androidx.compose.foundation.layout.imePadding
import androidx.compose.foundation.layout.padding
import androidx.compose.foundation.layout.size
import androidx.compose.foundation.layout.systemBarsPadding
import androidx.compose.foundation.layout.width
import androidx.compose.foundation.layout.widthIn
import androidx.compose.foundation.rememberScrollState
import androidx.compose.foundation.shape.CircleShape
import androidx.compose.foundation.shape.RoundedCornerShape
import androidx.compose.foundation.text.KeyboardActions
import androidx.compose.foundation.text.KeyboardOptions
import androidx.compose.foundation.verticalScroll
import androidx.compose.material3.AssistChip
import androidx.compose.material3.AssistChipDefaults
import androidx.compose.material3.Button
import androidx.compose.material3.ButtonDefaults
import androidx.compose.material3.CircularProgressIndicator
import androidx.compose.material3.IconButton
import androidx.compose.material3.LocalContentColor
import androidx.compose.material3.MaterialTheme
import androidx.compose.material3.OutlinedTextField
import androidx.compose.material3.Text
import androidx.compose.material3.TextButton
import androidx.compose.runtime.Composable
import androidx.compose.runtime.LaunchedEffect
import androidx.compose.runtime.getValue
import androidx.compose.runtime.remember
import androidx.compose.ui.Alignment
import androidx.compose.ui.Modifier
import androidx.compose.ui.res.stringResource
import androidx.compose.ui.text.input.ImeAction
import androidx.compose.ui.text.input.KeyboardType
import androidx.compose.ui.text.style.TextAlign
import androidx.compose.ui.text.style.TextOverflow
import androidx.compose.ui.unit.dp
import androidx.lifecycle.compose.collectAsStateWithLifecycle
import androidx.lifecycle.viewmodel.compose.viewModel
import dev.kepik.mobile.R
import dev.kepik.mobile.data.KepikApi
import dev.kepik.mobile.data.SettingsStore
import dev.kepik.mobile.ui.components.KepikIcons
import dev.kepik.mobile.ui.components.KepikSymbol
import dev.kepik.mobile.ui.components.KepikWelcomeMascot
import dev.kepik.mobile.ui.theme.rememberReducedMotion
import kotlinx.coroutines.delay

@Composable
fun OnboardingRoute(
  client: KepikApi,
  lastError: () -> String?,
  saveServerUrl: suspend (String) -> Unit,
  recentUrls: List<String> = emptyList(),
  onPaired: () -> Unit,
  modifier: Modifier = Modifier,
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
  val animationsEnabled = !rememberReducedMotion()
  val mergedRecentUrls =
    remember(recentUrls, state.recentUrls) {
      (state.recentUrls + recentUrls).distinct()
    }

  LaunchedEffect(state.paired) {
    if (state.paired) {
      delay(if (animationsEnabled) 450 else 200)
      onPaired()
    }
  }

  OnboardingScreenContent(
    state = state.copy(recentUrls = mergedRecentUrls),
    onUrlChange = viewModel::onUrlChange,
    onSelectRecent = viewModel::selectRecentUrl,
    onUseLocal = viewModel::useLocalDaemon,
    onConnect = viewModel::connect,
    modifier = modifier,
  )
}

/**
 * Pure onboarding layout exported for direct Robolectric screenshot rendering.
 */
@OptIn(ExperimentalLayoutApi::class)
@Composable
fun OnboardingScreenContent(
  state: OnboardingUiState,
  onUrlChange: (String) -> Unit,
  onSelectRecent: (String) -> Unit,
  onUseLocal: () -> Unit,
  onConnect: () -> Unit,
  modifier: Modifier = Modifier,
) {
  val colors = MaterialTheme.colorScheme
  val interactive = !state.connecting && !state.paired

  Box(
    modifier =
      modifier
        .fillMaxSize()
        .background(colors.surface)
        .systemBarsPadding()
        .imePadding(),
    contentAlignment = Alignment.Center,
  ) {
    Column(
      modifier =
        Modifier.fillMaxSize()
          .verticalScroll(rememberScrollState()),
      horizontalAlignment = Alignment.CenterHorizontally,
      verticalArrangement = Arrangement.Center,
    ) {
      Column(
        modifier =
          Modifier.widthIn(max = 440.dp)
            .fillMaxWidth()
            .padding(horizontal = 24.dp, vertical = 24.dp),
        horizontalAlignment = Alignment.CenterHorizontally,
      ) {
        KepikWelcomeMascot(size = 120.dp)

        Spacer(Modifier.height(20.dp))

        Text(
          text = stringResource(R.string.onboarding_v2_title),
          style = MaterialTheme.typography.headlineMedium,
          color = colors.onSurface,
          textAlign = TextAlign.Center,
        )

        Spacer(Modifier.height(8.dp))

        Text(
          text = stringResource(R.string.onboarding_v2_subtitle),
          style = MaterialTheme.typography.bodyMedium,
          color = colors.onSurfaceVariant,
          textAlign = TextAlign.Center,
        )

        Spacer(Modifier.height(28.dp))

        OutlinedTextField(
          value = state.url,
          onValueChange = onUrlChange,
          modifier = Modifier.fillMaxWidth(),
          shape = RoundedCornerShape(18.dp),
          singleLine = true,
          enabled = interactive,
          label = { Text(stringResource(R.string.onboarding_server_url_label)) },
          placeholder = { Text(stringResource(R.string.onboarding_server_url_placeholder)) },
          trailingIcon =
            if (state.url.isNotEmpty() && interactive) {
              {
                IconButton(onClick = { onUrlChange("") }) {
                  KepikSymbol(
                    glyph = KepikIcons.X,
                    contentDescription = stringResource(R.string.action_clear),
                    size = 18.dp,
                    tint = colors.onSurfaceVariant,
                  )
                }
              }
            } else {
              null
            },
          keyboardOptions =
            KeyboardOptions(
              keyboardType = KeyboardType.Uri,
              imeAction = ImeAction.Go,
            ),
          keyboardActions =
            KeyboardActions(onGo = { if (interactive) onConnect() }),
        )

        if (state.error != null) {
          Spacer(Modifier.height(10.dp))
          Row(
            modifier = Modifier.fillMaxWidth().padding(horizontal = 4.dp),
            verticalAlignment = Alignment.CenterVertically,
            horizontalArrangement = Arrangement.spacedBy(8.dp),
          ) {
            KepikSymbol(
              glyph = KepikIcons.WARNING,
              contentDescription = null,
              size = 18.dp,
              tint = colors.error,
            )
            Text(
              text = localizeOnboardingError(state.error),
              style = MaterialTheme.typography.bodySmall,
              color = colors.error,
            )
          }
        }

        if (state.recentUrls.isNotEmpty()) {
          Spacer(Modifier.height(12.dp))
          FlowRow(
            modifier = Modifier.fillMaxWidth(),
            horizontalArrangement = Arrangement.spacedBy(8.dp),
            verticalArrangement = Arrangement.spacedBy(6.dp),
          ) {
            state.recentUrls.forEach { recent ->
              AssistChip(
                onClick = { if (interactive) onSelectRecent(recent) },
                enabled = interactive,
                shape = RoundedCornerShape(14.dp),
                border = null,
                colors =
                  AssistChipDefaults.assistChipColors(
                    containerColor = colors.surfaceContainerHigh,
                    labelColor = colors.onSurface,
                  ),
                label = {
                  Text(
                    text = recent.removePrefix("wss://").removePrefix("ws://").trimEnd('/'),
                    style = MaterialTheme.typography.labelMedium,
                    maxLines = 1,
                    overflow = TextOverflow.Ellipsis,
                  )
                },
              )
            }
          }
        }

        Spacer(Modifier.height(16.dp))

        Button(
          onClick = onConnect,
          enabled = !state.connecting,
          shape = CircleShape,
          modifier = Modifier.fillMaxWidth().height(52.dp),
        ) {
          when {
            state.connecting -> {
              CircularProgressIndicator(
                modifier = Modifier.size(18.dp),
                strokeWidth = 2.dp,
                color = LocalContentColor.current,
              )
              Spacer(Modifier.width(10.dp))
              Text(
                text = stringResource(R.string.onboarding_connecting),
                style = MaterialTheme.typography.titleSmall,
              )
            }
            state.paired -> {
              KepikSymbol(
                glyph = KepikIcons.CHECK,
                contentDescription = null,
                size = 18.dp,
              )
              Spacer(Modifier.width(8.dp))
              Text(
                text = stringResource(R.string.onboarding_connected_title),
                style = MaterialTheme.typography.titleSmall,
              )
            }
            else -> {
              Text(
                text = stringResource(R.string.onboarding_connect),
                style = MaterialTheme.typography.titleSmall,
              )
            }
          }
        }

        Spacer(Modifier.height(8.dp))

        TextButton(
          onClick = onUseLocal,
          enabled = interactive,
          colors =
            ButtonDefaults.textButtonColors(
              contentColor = colors.onSurfaceVariant,
            ),
        ) {
          Text(
            text = stringResource(R.string.onboarding_use_local_short),
            style = MaterialTheme.typography.labelLarge,
          )
        }

        Spacer(Modifier.height(16.dp))

        Text(
          text = stringResource(R.string.onboarding_privacy_note),
          style = MaterialTheme.typography.bodySmall,
          color = colors.onSurfaceVariant,
          textAlign = TextAlign.Center,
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
