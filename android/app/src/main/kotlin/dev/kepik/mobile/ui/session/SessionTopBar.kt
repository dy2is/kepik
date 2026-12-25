package dev.kepik.mobile.ui.session

import androidx.compose.animation.AnimatedVisibility
import androidx.compose.animation.EnterTransition
import androidx.compose.animation.ExitTransition
import androidx.compose.animation.fadeIn
import androidx.compose.animation.fadeOut
import androidx.compose.animation.scaleIn
import androidx.compose.animation.scaleOut
import androidx.compose.foundation.clickable
import androidx.compose.foundation.layout.Arrangement
import androidx.compose.foundation.layout.Box
import androidx.compose.foundation.layout.Column
import androidx.compose.foundation.layout.Row
import androidx.compose.foundation.layout.fillMaxWidth
import androidx.compose.foundation.layout.padding
import androidx.compose.foundation.layout.size
import androidx.compose.foundation.layout.statusBarsPadding
import androidx.compose.foundation.layout.widthIn
import androidx.compose.foundation.shape.CircleShape
import androidx.compose.material3.DropdownMenu
import androidx.compose.material3.DropdownMenuItem
import androidx.compose.material3.ExperimentalMaterial3ExpressiveApi
import androidx.compose.material3.HorizontalDivider
import androidx.compose.material3.Icon
import androidx.compose.material3.IconButton
import androidx.compose.material3.LoadingIndicator
import androidx.compose.material3.MaterialTheme
import androidx.compose.material3.Surface
import androidx.compose.material3.Text
import androidx.compose.runtime.Composable
import androidx.compose.runtime.getValue
import androidx.compose.runtime.mutableStateOf
import androidx.compose.runtime.remember
import androidx.compose.runtime.setValue
import androidx.compose.ui.Alignment
import androidx.compose.ui.Modifier
import androidx.compose.ui.draw.clip
import androidx.compose.ui.res.stringResource
import androidx.compose.ui.semantics.contentDescription
import androidx.compose.ui.semantics.heading
import androidx.compose.ui.semantics.semantics
import androidx.compose.ui.text.font.FontWeight
import androidx.compose.ui.text.style.TextOverflow
import androidx.compose.ui.unit.dp
import dev.kepik.mobile.R
import dev.kepik.mobile.data.ConnectionState as DataConnectionState
import dev.kepik.mobile.ui.components.ConnectionPill
import dev.kepik.mobile.ui.components.ConnectionState as PillConnectionState
import dev.kepik.mobile.ui.components.KepikGlyphs
import dev.kepik.mobile.ui.theme.KepikMotion
import dev.kepik.mobile.ui.theme.KepikTextStyles
import dev.kepik.mobile.ui.theme.KepikTheme
import kotlin.math.roundToInt

private val SessionIdTitlePattern = Regex("^s(ess)?_[0-9a-f]{16,}$", RegexOption.IGNORE_CASE)

/**
 * Derive the session display title: prefer the daemon's derived title when meaningful,
 * falling back to the project folder basename only if untitled.
 */
internal fun deriveSessionTitle(
  rawTitle: String?,
  sessionId: String,
  cwd: String?,
  fallbackTitle: String = "Session",
): String {
  val cleanTitle =
    rawTitle
      ?.trim()
      ?.takeIf { it.isNotEmpty() && it != sessionId && !SessionIdTitlePattern.matches(it) }
  if (cleanTitle != null) return cleanTitle
  return projectBasename(cwd) ?: fallbackTitle
}

internal fun projectBasename(cwd: String?): String? {
  val trimmed = cwd?.trim()?.trimEnd('/', '\\') ?: return null
  if (trimmed.isEmpty()) return null
  return trimmed.substringAfterLast('/').substringAfterLast('\\').ifBlank { trimmed }
}

internal fun shortModelLabel(model: String?): String {
  val trimmed = model?.trim().orEmpty()
  if (trimmed.isEmpty()) return "Model"
  val tail = trimmed.substringAfterLast('/')
  return if (tail.length > 22) tail.take(20) + "…" else tail
}

internal fun formatContextPercent(percent: Float): String {
  val scaled = if (percent <= 1f) (percent * 100f).roundToInt() else percent.roundToInt()
  return "${scaled.coerceIn(0, 100)}%"
}

/**
 * Material 3 Expressive session header showing the derived session title, compact project +
 * clickable model chip + context % pill, quiet connection status, M3E LoadingIndicator while
 * active, and overflow actions.
 */
@OptIn(ExperimentalMaterial3ExpressiveApi::class)
@Composable
fun SessionTopBar(
  state: SessionUiState,
  reducedMotion: Boolean,
  onBack: () -> Unit,
  onOpenModelSheet: () -> Unit,
  onRefresh: () -> Unit,
  onCopySessionId: () -> Unit,
  onInterrupt: () -> Unit,
  modifier: Modifier = Modifier,
) {
  val colors = MaterialTheme.colorScheme
  val transcript = state.transcript
  val defaultTitle = stringResource(R.string.session_default_title)
  val title =
    remember(transcript.title, state.sessionId, transcript.cwd, defaultTitle) {
      deriveSessionTitle(transcript.title, state.sessionId, transcript.cwd, defaultTitle)
    }
  val project = remember(transcript.cwd) { projectBasename(transcript.cwd) }
  val backDescription = stringResource(R.string.action_back)

  Surface(
    modifier = modifier.fillMaxWidth(),
    color = colors.surfaceContainerLow,
    contentColor = colors.onSurface,
  ) {
    Column(modifier = Modifier.statusBarsPadding()) {
      Row(
        modifier =
          Modifier.fillMaxWidth()
            .padding(start = 4.dp, end = 6.dp, top = 6.dp, bottom = 8.dp),
        verticalAlignment = Alignment.CenterVertically,
      ) {
        IconButton(
          onClick = onBack,
          modifier = Modifier.semantics { contentDescription = backDescription },
        ) {
          Icon(
            imageVector = KepikGlyphs.Back,
            contentDescription = null,
            modifier = Modifier.size(22.dp),
          )
        }

        Column(
          modifier = Modifier.weight(1f).padding(end = 6.dp),
          verticalArrangement = Arrangement.spacedBy(3.dp),
        ) {
          Text(
            text = title,
            style = MaterialTheme.typography.titleMedium.copy(fontWeight = FontWeight.Bold),
            color = colors.onSurface,
            maxLines = 1,
            overflow = TextOverflow.Ellipsis,
            modifier = Modifier.semantics { heading() },
          )

          Row(
            verticalAlignment = Alignment.CenterVertically,
            horizontalArrangement = Arrangement.spacedBy(6.dp),
          ) {
            if (project != null && project != title) {
              Text(
                text = project,
                style = MaterialTheme.typography.labelSmall,
                color = colors.onSurfaceVariant,
                maxLines = 1,
                overflow = TextOverflow.Ellipsis,
                modifier = Modifier.weight(1f, fill = false),
              )
            }

            TopBarModelChip(
              model = transcript.model,
              onClick = onOpenModelSheet,
            )

            transcript.context?.percent?.let { pct ->
              ContextPercentPill(percent = pct)
            }
          }
        }

        AnimatedVisibility(
          visible = transcript.running,
          enter =
            if (reducedMotion) EnterTransition.None
            else fadeIn(KepikMotion.fastEffects()) + scaleIn(KepikMotion.fastSpatial(), initialScale = 0.7f),
          exit =
            if (reducedMotion) ExitTransition.None
            else fadeOut(KepikMotion.fastEffects()) + scaleOut(KepikMotion.fastSpatial(), targetScale = 0.7f),
        ) {
          LoadingIndicator(
            modifier = Modifier.padding(end = 4.dp).size(22.dp),
            color = colors.primary,
          )
        }

        ConnectionPill(
          state = state.connection.toPillState(),
          latencyMs = null,
          onClick = onRefresh,
        )

        TopBarOverflowMenu(
          state = state,
          onRefresh = onRefresh,
          onCopySessionId = onCopySessionId,
          onInterrupt = onInterrupt,
        )
      }

      HorizontalDivider(color = KepikTheme.colors.hairline)
    }
  }
}

@Composable
private fun TopBarModelChip(
  model: String?,
  onClick: () -> Unit,
) {
  val colors = MaterialTheme.colorScheme
  Surface(
    shape = CircleShape,
    color = colors.secondaryContainer,
    contentColor = colors.onSecondaryContainer,
    modifier =
      Modifier.clip(CircleShape)
        .clickable(onClick = onClick)
        .widthIn(max = 148.dp),
  ) {
    Row(
      modifier = Modifier.padding(horizontal = 8.dp, vertical = 2.dp),
      verticalAlignment = Alignment.CenterVertically,
      horizontalArrangement = Arrangement.spacedBy(3.dp),
    ) {
      Text(
        text = shortModelLabel(model),
        style = KepikTextStyles.Mono,
        maxLines = 1,
        overflow = TextOverflow.Ellipsis,
        modifier = Modifier.weight(1f, fill = false),
      )
      Icon(
        imageVector = KepikGlyphs.ChevronDown,
        contentDescription = null,
        modifier = Modifier.size(12.dp),
      )
    }
  }
}

@Composable
private fun ContextPercentPill(percent: Float) {
  val colors = MaterialTheme.colorScheme
  val extended = KepikTheme.colors
  val normalized = if (percent <= 1f) percent else percent / 100f
  val (container, content) =
    when {
      normalized >= 0.92f -> colors.errorContainer to colors.onErrorContainer
      normalized >= 0.80f -> extended.warningContainer to extended.onWarningContainer
      else -> colors.surfaceContainerHighest to colors.onSurfaceVariant
    }

  Surface(
    shape = CircleShape,
    color = container,
    contentColor = content,
  ) {
    Text(
      text = formatContextPercent(percent),
      style = KepikTextStyles.Mono,
      maxLines = 1,
      modifier = Modifier.padding(horizontal = 7.dp, vertical = 2.dp),
    )
  }
}

@Composable
private fun TopBarOverflowMenu(
  state: SessionUiState,
  onRefresh: () -> Unit,
  onCopySessionId: () -> Unit,
  onInterrupt: () -> Unit,
) {
  var expanded by remember { mutableStateOf(false) }
  val moreDescription = stringResource(R.string.action_more)

  Box {
    IconButton(
      onClick = { expanded = true },
      modifier = Modifier.semantics { contentDescription = moreDescription },
    ) {
      Icon(
        imageVector = KepikGlyphs.MoreVert,
        contentDescription = null,
        modifier = Modifier.size(20.dp),
      )
    }

    DropdownMenu(
      expanded = expanded,
      onDismissRequest = { expanded = false },
    ) {
      DropdownMenuItem(
        text = { Text(stringResource(R.string.action_refresh)) },
        leadingIcon = {
          Icon(
            imageVector = KepikGlyphs.Refresh,
            contentDescription = null,
            modifier = Modifier.size(18.dp),
          )
        },
        enabled = state.connected,
        onClick = {
          expanded = false
          onRefresh()
        },
      )
      DropdownMenuItem(
        text = { Text(stringResource(R.string.session_copy_id)) },
        leadingIcon = {
          Icon(
            imageVector = KepikGlyphs.Copy,
            contentDescription = null,
            modifier = Modifier.size(18.dp),
          )
        },
        onClick = {
          expanded = false
          onCopySessionId()
        },
      )
      if (state.transcript.running) {
        DropdownMenuItem(
          text = {
            Text(
              text = stringResource(R.string.session_interrupt),
              color = MaterialTheme.colorScheme.error,
            )
          },
          leadingIcon = {
            Icon(
              imageVector = KepikGlyphs.Stop,
              contentDescription = null,
              tint = MaterialTheme.colorScheme.error,
              modifier = Modifier.size(18.dp),
            )
          },
          enabled = state.connected && !state.interrupting,
          onClick = {
            expanded = false
            onInterrupt()
          },
        )
      }
    }
  }
}

private fun DataConnectionState.toPillState(): PillConnectionState =
  when (this) {
    DataConnectionState.Idle -> PillConnectionState.Idle
    DataConnectionState.Connecting -> PillConnectionState.Connecting
    DataConnectionState.Connected -> PillConnectionState.Connected
    DataConnectionState.Reconnecting -> PillConnectionState.Reconnecting
    DataConnectionState.Failed -> PillConnectionState.Failed
  }
