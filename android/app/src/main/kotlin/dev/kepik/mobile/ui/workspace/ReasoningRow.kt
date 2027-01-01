package dev.kepik.mobile.ui.workspace

import androidx.compose.animation.AnimatedVisibility
import androidx.compose.animation.EnterTransition
import androidx.compose.animation.ExitTransition
import androidx.compose.animation.core.animateFloatAsState
import androidx.compose.animation.core.snap
import androidx.compose.animation.expandVertically
import androidx.compose.animation.fadeIn
import androidx.compose.animation.fadeOut
import androidx.compose.animation.shrinkVertically
import androidx.compose.foundation.clickable
import androidx.compose.foundation.layout.Arrangement
import androidx.compose.foundation.layout.Column
import androidx.compose.foundation.layout.Row
import androidx.compose.foundation.layout.fillMaxWidth
import androidx.compose.foundation.layout.heightIn
import androidx.compose.foundation.layout.padding
import androidx.compose.foundation.shape.RoundedCornerShape
import androidx.compose.material3.MaterialTheme
import androidx.compose.material3.Text
import androidx.compose.runtime.Composable
import androidx.compose.runtime.Immutable
import androidx.compose.runtime.compositionLocalOf
import androidx.compose.runtime.getValue
import androidx.compose.runtime.remember
import androidx.compose.ui.Alignment
import androidx.compose.ui.Modifier
import androidx.compose.ui.draw.clip
import androidx.compose.ui.draw.drawBehind
import androidx.compose.ui.draw.rotate
import androidx.compose.ui.geometry.CornerRadius
import androidx.compose.ui.geometry.Offset
import androidx.compose.ui.geometry.Size
import androidx.compose.ui.res.stringResource
import androidx.compose.ui.semantics.Role
import androidx.compose.ui.semantics.clearAndSetSemantics
import androidx.compose.ui.semantics.collapse
import androidx.compose.ui.semantics.expand
import androidx.compose.ui.semantics.semantics
import androidx.compose.ui.semantics.stateDescription
import androidx.compose.ui.unit.dp
import dev.kepik.mobile.R
import dev.kepik.mobile.data.ReasoningFolds
import dev.kepik.mobile.data.ReasoningView
import dev.kepik.mobile.ui.components.KepikIcons
import dev.kepik.mobile.ui.components.KepikSymbol
import dev.kepik.mobile.ui.session.MarkdownText
import dev.kepik.mobile.ui.session.SelectableMarkdown
import dev.kepik.mobile.ui.session.TranscriptItem
import dev.kepik.mobile.ui.theme.KepikMotion

/** The display preference and the choices made message by message. */
@Immutable
data class ReasoningDisplay(
  val view: ReasoningView = ReasoningView.Auto,
  val folds: ReasoningFolds = ReasoningFolds(),
)

val LocalReasoningDisplay = compositionLocalOf { ReasoningDisplay() }

/** The person's choice wins. [active] means the model is thinking, or the row must not move yet. */
internal fun isReasoningOpen(choice: Boolean?, view: ReasoningView, active: Boolean): Boolean =
  choice
    ?: when (view) {
      ReasoningView.Auto -> active
      ReasoningView.Open -> true
      ReasoningView.Folded -> false
    }

/** "12 s" or "1 min 12 s". Null under one second or when the time is unknown. */
internal fun formatReasoningTime(elapsedMs: Long?): String? {
  val seconds = (elapsedMs ?: return null) / 1_000L
  return when {
    seconds < 1L -> null
    seconds < 60L -> "$seconds s"
    seconds % 60L == 0L -> "${seconds / 60L} min"
    else -> "${seconds / 60L} min ${seconds % 60L} s"
  }
}

/** Keeps a row open after its reasoning ended, for as long as the reader is elsewhere in the list. */
private class AutoFold(private var active: Boolean) {
  fun update(live: Boolean, hold: Boolean): Boolean {
    active = live || (active && hold)
    return active
  }
}

/**
 * Reasoning of one response. A folded row composes no text, so it costs no parse and no layout.
 *
 * [holdOpen] is true while the reader is away from the end of the list: folding then would move
 * the text under their eyes.
 */
@Composable
fun ThinkingDisclosureRow(
  item: TranscriptItem.Thinking,
  reducedMotion: Boolean,
  modifier: Modifier = Modifier,
  holdOpen: Boolean = false,
  onToggled: (open: Boolean) -> Unit = {},
) {
  val display = LocalReasoningDisplay.current
  val autoFold = remember(item.id) { AutoFold(item.live) }
  val active = autoFold.update(item.live, holdOpen)
  val expanded = isReasoningOpen(display.folds.choice(item.id), display.view, active)
  val colors = MaterialTheme.colorScheme
  val chevronRotation by
    animateFloatAsState(
      targetValue = if (expanded) 90f else 0f,
      animationSpec = if (reducedMotion) snap() else KepikMotion.fastSpatial(),
      label = "thinking-disclosure-chevron",
    )
  val time = formatReasoningTime(item.elapsedMs)
  val title =
    when {
      item.summary && time != null && !item.live -> stringResource(R.string.reasoning_summary_timed, time)
      item.summary -> stringResource(R.string.reasoning_summary)
      time != null && !item.live -> stringResource(R.string.reasoning_done_timed, time)
      else -> stringResource(R.string.session_thinking_label)
    }
  val stateText = stringResource(if (expanded) R.string.state_expanded else R.string.state_collapsed)
  val actionText = stringResource(if (expanded) R.string.reasoning_fold else R.string.reasoning_unfold)
  val toggle = {
    val open = !expanded
    display.folds.choose(item.id, open, durable = item.responseId != null)
    onToggled(open)
  }

  Column(modifier = modifier.fillMaxWidth()) {
    Row(
      modifier =
        Modifier.clip(RoundedCornerShape(12.dp))
          .clickable(role = Role.Button, onClickLabel = actionText, onClick = toggle)
          .semantics {
            stateDescription = stateText
            if (expanded) collapse { toggle(); true } else expand { toggle(); true }
          }
          .heightIn(min = 48.dp)
          .padding(horizontal = 4.dp),
      verticalAlignment = Alignment.CenterVertically,
      horizontalArrangement = Arrangement.spacedBy(8.dp),
    ) {
      KepikSymbol(
        glyph = KepikIcons.BRAIN,
        contentDescription = null,
        size = 18.dp,
        tint = colors.tertiary,
      )
      Text(
        text = title,
        style = MaterialTheme.typography.labelLarge,
        color = colors.onSurfaceVariant,
      )
      if (item.live && time != null) {
        // Seen but not read out, so the accessible name does not change every second.
        Text(
          text = time,
          style = MaterialTheme.typography.labelMedium,
          color = colors.onSurfaceVariant.copy(alpha = 0.72f),
          modifier = Modifier.clearAndSetSemantics {},
        )
      }
      KepikSymbol(
        glyph = KepikIcons.CARET_RIGHT,
        contentDescription = null,
        size = 16.dp,
        tint = colors.onSurfaceVariant,
        modifier = Modifier.rotate(chevronRotation),
      )
    }

    AnimatedVisibility(
      visible = expanded,
      enter =
        if (reducedMotion) EnterTransition.None
        else expandVertically(KepikMotion.defaultSpatial()) + fadeIn(KepikMotion.fastEffects()),
      exit =
        if (reducedMotion) ExitTransition.None
        else shrinkVertically(KepikMotion.fastSpatial()) + fadeOut(KepikMotion.fastEffects()),
    ) {
      val rail = colors.outlineVariant
      val blocks = rememberMarkdown(item.id, item.text, item.live)
      SelectableMarkdown(blocks) {
        MarkdownText(
          blocks = blocks,
          color = colors.onSurface,
          streamingCursor = item.live,
          compact = true,
          modifier =
            Modifier.fillMaxWidth()
              .padding(start = 10.dp, top = 4.dp, bottom = 6.dp)
              .drawBehind {
                val width = 3.dp.toPx()
                drawRoundRect(rail, Offset.Zero, Size(width, size.height), CornerRadius(width / 2f))
              }
              .padding(start = 15.dp),
        )
      }
    }
  }
}
