package dev.kepik.mobile.ui.session

import androidx.compose.animation.AnimatedVisibility
import androidx.compose.animation.EnterTransition
import androidx.compose.animation.ExitTransition
import androidx.compose.animation.animateContentSize
import androidx.compose.animation.core.animateFloatAsState
import androidx.compose.animation.core.snap
import androidx.compose.animation.expandVertically
import androidx.compose.animation.fadeIn
import androidx.compose.animation.fadeOut
import androidx.compose.animation.shrinkVertically
import androidx.compose.foundation.BorderStroke
import androidx.compose.foundation.background
import androidx.compose.foundation.clickable
import androidx.compose.foundation.layout.Arrangement
import androidx.compose.foundation.layout.Box
import androidx.compose.foundation.layout.Column
import androidx.compose.foundation.layout.Row
import androidx.compose.foundation.layout.Spacer
import androidx.compose.foundation.layout.fillMaxWidth
import androidx.compose.foundation.layout.heightIn
import androidx.compose.foundation.layout.padding
import androidx.compose.foundation.layout.size
import androidx.compose.foundation.rememberScrollState
import androidx.compose.foundation.shape.CircleShape
import androidx.compose.foundation.shape.RoundedCornerShape
import androidx.compose.foundation.verticalScroll
import androidx.compose.material3.ExperimentalMaterial3ExpressiveApi
import androidx.compose.material3.HorizontalDivider
import androidx.compose.material3.Icon
import androidx.compose.material3.LoadingIndicator
import androidx.compose.material3.MaterialTheme
import androidx.compose.material3.Surface
import androidx.compose.material3.Text
import androidx.compose.runtime.Composable
import androidx.compose.runtime.getValue
import androidx.compose.runtime.mutableStateOf
import androidx.compose.runtime.saveable.rememberSaveable
import androidx.compose.runtime.setValue
import androidx.compose.ui.Alignment
import androidx.compose.ui.Modifier
import androidx.compose.ui.draw.alpha
import androidx.compose.ui.draw.clip
import androidx.compose.ui.draw.rotate
import androidx.compose.ui.graphics.Color
import androidx.compose.ui.graphics.vector.ImageVector
import androidx.compose.ui.res.stringResource
import androidx.compose.ui.text.style.TextOverflow
import androidx.compose.ui.unit.dp
import dev.kepik.mobile.R
import dev.kepik.mobile.ui.components.CodeBlock
import dev.kepik.mobile.ui.components.DiffBlock
import dev.kepik.mobile.ui.components.KepikGlyphs
import dev.kepik.mobile.ui.components.isUnifiedDiff
import dev.kepik.mobile.ui.theme.KepikMotion
import dev.kepik.mobile.ui.theme.KepikShapes
import dev.kepik.mobile.ui.theme.KepikTextStyles
import dev.kepik.mobile.ui.theme.KepikTheme

/**
 * Collapsible 44dp summary pill for runs of >= 2 consecutive settled tool calls.
 * Tapping expands smoothly to reveal the individual [ToolRow] items.
 */
@Composable
fun ToolBurstCard(
  burst: TranscriptEntry.ToolBurst,
  reducedMotion: Boolean,
  modifier: Modifier = Modifier,
) {
  var expanded by rememberSaveable(burst.id) { mutableStateOf(false) }
  val colors = MaterialTheme.colorScheme
  val chevronRotation by
    animateFloatAsState(
      targetValue = if (expanded) 180f else 0f,
      animationSpec = KepikMotion.fastSpatial(),
      label = "burst-chevron",
    )
  val summaryDotColor = burstSummaryColor(burst.tools)
  val stepNames = summarizeBurstTools(burst.tools)
  val stepsWord = localizedText("steps", "étapes")

  Column(
    modifier = modifier.fillMaxWidth().padding(horizontal = 16.dp, vertical = 4.dp),
  ) {
    Surface(
      shape = RoundedCornerShape(16.dp),
      color = colors.surfaceContainerLow,
      contentColor = colors.onSurface,
      border = BorderStroke(1.dp, KepikTheme.colors.hairline),
    ) {
      Column(modifier = Modifier.fillMaxWidth()) {
        Row(
          modifier =
            Modifier.fillMaxWidth()
              .heightIn(min = 44.dp)
              .clip(RoundedCornerShape(16.dp))
              .clickable { expanded = !expanded }
              .padding(horizontal = 14.dp, vertical = 10.dp),
          verticalAlignment = Alignment.CenterVertically,
          horizontalArrangement = Arrangement.spacedBy(10.dp),
        ) {
          Box(
            modifier =
              Modifier.size(8.dp)
                .background(summaryDotColor, CircleShape)
          )
          Text(
            text = "${burst.tools.size} $stepsWord · $stepNames",
            style = MaterialTheme.typography.labelLarge,
            color = colors.onSurface,
            maxLines = 1,
            overflow = TextOverflow.Ellipsis,
            modifier = Modifier.weight(1f),
          )
          Icon(
            imageVector = KepikGlyphs.ChevronDown,
            contentDescription = null,
            tint = colors.onSurfaceVariant,
            modifier =
              Modifier.size(16.dp)
                .rotate(if (reducedMotion) (if (expanded) 180f else 0f) else chevronRotation),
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
          Column(modifier = Modifier.fillMaxWidth()) {
            HorizontalDivider(color = KepikTheme.colors.hairline)
            Column(
              modifier = Modifier.fillMaxWidth().padding(vertical = 4.dp),
              verticalArrangement = Arrangement.spacedBy(2.dp),
            ) {
              burst.tools.forEach { tool ->
                ToolRow(
                  item = tool,
                  reducedMotion = reducedMotion,
                  horizontalPadding = 12.dp,
                )
              }
            }
          }
        }
      }
    }
  }
}

/**
 * Single tool call row showing tool icon, name, monospace target preview at rest, semantic status
 * (M3E LoadingIndicator when running), and expandable DiffBlock/CodeBlock output.
 */
@OptIn(ExperimentalMaterial3ExpressiveApi::class)
@Composable
fun ToolRow(
  item: TranscriptItem.Tool,
  reducedMotion: Boolean,
  modifier: Modifier = Modifier,
  horizontalPadding: androidx.compose.ui.unit.Dp = 20.dp,
) {
  var expanded by rememberSaveable(item.id) { mutableStateOf(false) }
  val outcome = classifyToolStatus(item.status)
  val hasOutput = !item.output.isNullOrBlank()
  val statusColor = toolOutcomeColor(outcome)
  val colors = MaterialTheme.colorScheme
  val chevronRotation by
    animateFloatAsState(
      targetValue = if (expanded) 180f else 0f,
      animationSpec = KepikMotion.fastSpatial(),
      label = "tool-chevron",
    )

  Column(
    modifier =
      modifier
        .fillMaxWidth()
        .padding(horizontal = horizontalPadding, vertical = 2.dp)
        .animateContentSize(
          animationSpec = if (reducedMotion) snap() else KepikMotion.fastSpatial(),
        ),
  ) {
    Row(
      modifier =
        Modifier.fillMaxWidth()
          .heightIn(min = 42.dp)
          .clip(KepikShapes.Small)
          .clickable(enabled = hasOutput) { expanded = !expanded }
          .padding(horizontal = 6.dp, vertical = 6.dp),
      verticalAlignment = Alignment.CenterVertically,
      horizontalArrangement = Arrangement.spacedBy(8.dp),
    ) {
      Icon(
        imageVector = toolIconFor(item.name),
        contentDescription = null,
        tint = colors.onSurfaceVariant,
        modifier = Modifier.size(16.dp).alpha(0.85f),
      )

      Text(
        text = item.name,
        style = MaterialTheme.typography.labelLarge,
        color = colors.onSurface,
        maxLines = 1,
      )

      if (!item.target.isNullOrBlank()) {
        Text(
          text = item.target,
          style = KepikTextStyles.CodeSmall,
          color = colors.onSurfaceVariant,
          maxLines = 1,
          overflow = TextOverflow.Ellipsis,
          modifier = Modifier.weight(1f),
        )
      } else {
        Spacer(modifier = Modifier.weight(1f))
      }

      if (outcome == ToolOutcome.Running) {
        LoadingIndicator(
          modifier = Modifier.size(16.dp),
          color = colors.primary,
        )
      } else {
        Box(
          modifier = Modifier.size(7.dp).background(statusColor, CircleShape)
        )
      }

      Text(
        text = toolOutcomeLabel(outcome),
        style = MaterialTheme.typography.labelSmall,
        color = statusColor,
        maxLines = 1,
      )

      if (hasOutput) {
        Icon(
          imageVector = KepikGlyphs.ChevronDown,
          contentDescription = null,
          tint = colors.onSurfaceVariant,
          modifier =
            Modifier.size(15.dp)
              .rotate(if (reducedMotion) (if (expanded) 180f else 0f) else chevronRotation),
        )
      }
    }

    if (expanded && hasOutput) {
      val outputText = item.output.orEmpty()
      val showDiff = isToolDiffOutput(item.name, outputText)
      Box(
        modifier =
          Modifier.padding(start = 24.dp, top = 4.dp, bottom = 6.dp)
            .fillMaxWidth()
            .heightIn(max = 300.dp)
            .verticalScroll(rememberScrollState()),
      ) {
        if (showDiff) {
          DiffBlock(
            diff = outputText,
            title = item.target,
            modifier = Modifier.fillMaxWidth(),
          )
        } else {
          CodeBlock(
            code = outputText,
            language = "output",
            modifier = Modifier.fillMaxWidth(),
          )
        }
      }
    }
  }
}

internal fun isToolDiffOutput(toolName: String, output: String): Boolean {
  if (isUnifiedDiff(output)) return true
  val normalized = toolName.trim().lowercase()
  val isEditTool = normalized in setOf("edit", "write", "patch")
  if (!isEditTool) return false
  return output.contains("@@") && (output.contains("\n+") || output.contains("\n-"))
}

private fun summarizeBurstTools(tools: List<TranscriptItem.Tool>): String {
  val distinct = tools.map { it.name }.distinct()
  return if (distinct.size <= 3) {
    distinct.joinToString(", ")
  } else {
    distinct.take(3).joinToString(", ") + " +${distinct.size - 3}"
  }
}

@Composable
private fun burstSummaryColor(tools: List<TranscriptItem.Tool>): Color {
  val outcomes = tools.map { classifyToolStatus(it.status) }
  return when {
    outcomes.any { it == ToolOutcome.Failed } -> MaterialTheme.colorScheme.error
    outcomes.any { it == ToolOutcome.Refused || it == ToolOutcome.Timeout } ->
      KepikTheme.colors.warning
    outcomes.all { it == ToolOutcome.Ok } -> KepikTheme.colors.success
    else -> MaterialTheme.colorScheme.onSurfaceVariant
  }
}

@Composable
private fun toolOutcomeColor(outcome: ToolOutcome): Color {
  val colors = MaterialTheme.colorScheme
  val extended = KepikTheme.colors
  return when (outcome) {
    ToolOutcome.Running -> colors.primary
    ToolOutcome.Ok -> extended.success
    ToolOutcome.Failed -> colors.error
    ToolOutcome.Refused,
    ToolOutcome.Timeout -> extended.warning
    ToolOutcome.Stopped -> colors.onSurfaceVariant
    ToolOutcome.Uncertain -> colors.outline
  }
}

@Composable
private fun toolOutcomeLabel(outcome: ToolOutcome): String =
  when (outcome) {
    ToolOutcome.Running -> stringResource(R.string.session_tool_running)
    ToolOutcome.Ok -> "ok"
    ToolOutcome.Failed -> stringResource(R.string.session_tool_error)
    ToolOutcome.Refused -> localizedText("refused", "refusé")
    ToolOutcome.Stopped -> localizedText("stopped", "arrêté")
    ToolOutcome.Timeout -> localizedText("timeout", "expiré")
    ToolOutcome.Uncertain -> localizedText("unknown", "inconnu")
  }

private fun toolIconFor(name: String): ImageVector {
  val key = name.lowercase()
  return when {
    key.contains("exec") ||
      key.contains("bash") ||
      key.contains("shell") ||
      key.contains("run_command") ||
      key.contains("proc") -> KepikGlyphs.Terminal
    key.contains("list") || key.contains("glob") || key.contains("dir") -> KepikGlyphs.Folder
    key.contains("search") || key.contains("grep") || key.contains("find") -> KepikGlyphs.Search
    key.contains("edit") || key.contains("write") || key.contains("patch") -> KepikGlyphs.Edit
    key.contains("plan") || key.contains("todo") -> KepikGlyphs.Checklist
    else -> KepikGlyphs.Code
  }
}
