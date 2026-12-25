package dev.kepik.mobile.ui.session

import androidx.compose.animation.AnimatedVisibility
import androidx.compose.animation.EnterTransition
import androidx.compose.animation.ExitTransition
import androidx.compose.animation.core.LinearEasing
import androidx.compose.animation.core.RepeatMode
import androidx.compose.animation.core.animateFloat
import androidx.compose.animation.core.animateFloatAsState
import androidx.compose.animation.core.infiniteRepeatable
import androidx.compose.animation.core.rememberInfiniteTransition
import androidx.compose.animation.core.tween
import androidx.compose.animation.expandVertically
import androidx.compose.animation.fadeIn
import androidx.compose.animation.fadeOut
import androidx.compose.animation.shrinkVertically
import androidx.compose.foundation.BorderStroke
import androidx.compose.foundation.Canvas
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
import androidx.compose.material3.HorizontalDivider
import androidx.compose.material3.Icon
import androidx.compose.material3.MaterialTheme
import androidx.compose.material3.Surface
import androidx.compose.material3.Text
import androidx.compose.runtime.Composable
import androidx.compose.runtime.getValue
import androidx.compose.ui.Alignment
import androidx.compose.ui.Modifier
import androidx.compose.ui.draw.alpha
import androidx.compose.ui.draw.clip
import androidx.compose.ui.draw.rotate
import androidx.compose.ui.draw.scale
import androidx.compose.ui.graphics.Color
import androidx.compose.ui.graphics.drawscope.Stroke
import androidx.compose.ui.res.stringResource
import androidx.compose.ui.semantics.contentDescription
import androidx.compose.ui.semantics.semantics
import androidx.compose.ui.text.font.FontWeight
import androidx.compose.ui.text.style.TextDecoration
import androidx.compose.ui.text.style.TextOverflow
import androidx.compose.ui.unit.dp
import dev.kepik.mobile.R
import dev.kepik.mobile.data.PlanState
import dev.kepik.mobile.data.PlanStep
import dev.kepik.mobile.data.PlanStepStatus
import dev.kepik.mobile.data.WorkingNote
import dev.kepik.mobile.ui.components.KepikGlyphs
import dev.kepik.mobile.ui.theme.KepikMotion
import dev.kepik.mobile.ui.theme.KepikTextStyles
import dev.kepik.mobile.ui.theme.KepikTheme

/**
 * Collapsible Material 3 Expressive Work Plan card pinned above the composer whenever the
 * session has plan steps or working notes.
 */
@Composable
fun PlanCard(
  plan: PlanState,
  expanded: Boolean,
  reducedMotion: Boolean,
  onToggleExpanded: () -> Unit,
  modifier: Modifier = Modifier,
) {
  AnimatedVisibility(
    visible = !plan.isEmpty,
    enter =
      if (reducedMotion) EnterTransition.None
      else expandVertically(KepikMotion.defaultSpatial()) + fadeIn(KepikMotion.fastEffects()),
    exit =
      if (reducedMotion) ExitTransition.None
      else shrinkVertically(KepikMotion.fastSpatial()) + fadeOut(KepikMotion.fastEffects()),
    modifier = modifier.fillMaxWidth(),
  ) {
    val colors = MaterialTheme.colorScheme
    val chevronRotation by
      animateFloatAsState(
        targetValue = if (expanded) 180f else 0f,
        animationSpec = KepikMotion.fastSpatial(),
        label = "plan-chevron-rotation",
      )
    val collapsedPreview =
      plan.activeStep?.text
        ?: plan.steps.firstOrNull { it.status == PlanStepStatus.Blocked || it.status == PlanStepStatus.Pending }?.text
        ?: plan.notes.firstOrNull()?.text
    val toggleDescription =
      if (expanded) stringResource(R.string.plan_collapse) else stringResource(R.string.plan_expand)

    Surface(
      shape = RoundedCornerShape(18.dp),
      color = colors.surfaceContainerHigh,
      contentColor = colors.onSurface,
      border = BorderStroke(1.dp, KepikTheme.colors.hairline),
      modifier = Modifier.fillMaxWidth().padding(horizontal = 12.dp, vertical = 4.dp),
    ) {
      Column(modifier = Modifier.fillMaxWidth()) {
        Row(
          modifier =
            Modifier.fillMaxWidth()
              .clip(RoundedCornerShape(18.dp))
              .clickable(onClick = onToggleExpanded)
              .semantics { contentDescription = toggleDescription }
              .padding(horizontal = 14.dp, vertical = 10.dp),
          verticalAlignment = Alignment.CenterVertically,
          horizontalArrangement = Arrangement.spacedBy(8.dp),
        ) {
          Icon(
            imageVector = KepikGlyphs.Checklist,
            contentDescription = null,
            tint = colors.primary,
            modifier = Modifier.size(18.dp),
          )
          Text(
            text = localizedText("Work plan", "Plan de travail"),
            style = MaterialTheme.typography.labelLarge.copy(fontWeight = FontWeight.SemiBold),
            color = colors.onSurface,
            maxLines = 1,
          )
          if (plan.steps.isNotEmpty()) {
            Surface(
              shape = CircleShape,
              color = colors.primaryContainer,
              contentColor = colors.onPrimaryContainer,
            ) {
              Text(
                text = "${plan.completedCount}/${plan.steps.size}",
                style = KepikTextStyles.Mono,
                maxLines = 1,
                modifier = Modifier.padding(horizontal = 8.dp, vertical = 2.dp),
              )
            }
          }
          if (!expanded && collapsedPreview != null) {
            Text(
              text = collapsedPreview,
              style = MaterialTheme.typography.bodySmall,
              color = colors.onSurfaceVariant,
              maxLines = 1,
              overflow = TextOverflow.Ellipsis,
              modifier = Modifier.weight(1f),
            )
          } else {
            Spacer(modifier = Modifier.weight(1f))
          }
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
              modifier =
                Modifier.fillMaxWidth()
                  .heightIn(max = 200.dp)
                  .verticalScroll(rememberScrollState())
                  .padding(horizontal = 14.dp, vertical = 10.dp),
              verticalArrangement = Arrangement.spacedBy(8.dp),
            ) {
              plan.steps.forEach { step ->
                PlanStepRow(step = step, reducedMotion = reducedMotion)
              }
              if (plan.notes.isNotEmpty()) {
                WorkingNotesStrip(notes = plan.notes)
              }
            }
          }
        }
      }
    }
  }
}

@Composable
private fun PlanStepRow(step: PlanStep, reducedMotion: Boolean) {
  val colors = MaterialTheme.colorScheme
  val extended = KepikTheme.colors
  val isDone = step.status == PlanStepStatus.Done
  val isActive = step.status == PlanStepStatus.Active

  Row(
    modifier = Modifier.fillMaxWidth(),
    verticalAlignment = Alignment.Top,
    horizontalArrangement = Arrangement.spacedBy(10.dp),
  ) {
    Box(
      modifier = Modifier.padding(top = 2.dp).size(16.dp),
      contentAlignment = Alignment.Center,
    ) {
      when (step.status) {
        PlanStepStatus.Done ->
          Icon(
            imageVector = KepikGlyphs.Check,
            contentDescription = stringResource(R.string.plan_step_completed),
            tint = extended.success,
            modifier = Modifier.size(15.dp),
          )
        PlanStepStatus.Active ->
          ActiveStepDot(color = colors.primary, reducedMotion = reducedMotion)
        PlanStepStatus.Blocked ->
          Icon(
            imageVector = KepikGlyphs.Warning,
            contentDescription = localizedText("Blocked", "Bloqué"),
            tint = extended.warning,
            modifier = Modifier.size(15.dp),
          )
        PlanStepStatus.Pending -> {
          val outlineColor = colors.outline
          Canvas(modifier = Modifier.size(12.dp)) {
            drawCircle(
              color = outlineColor,
              style = Stroke(width = 1.5.dp.toPx()),
            )
          }
        }
      }
    }

    Column(
      modifier = Modifier.weight(1f),
      verticalArrangement = Arrangement.spacedBy(2.dp),
    ) {
      Text(
        text = step.text,
        style =
          MaterialTheme.typography.bodyMedium.copy(
            fontWeight = if (isActive) FontWeight.Medium else FontWeight.Normal,
            textDecoration = if (isDone) TextDecoration.LineThrough else TextDecoration.None,
          ),
        color =
          when {
            isDone -> colors.onSurfaceVariant.copy(alpha = 0.72f)
            isActive -> colors.onSurface
            step.status == PlanStepStatus.Blocked -> extended.warning
            else -> colors.onSurfaceVariant
          },
      )
      step.doneWhen?.takeIf { it.isNotBlank() && !isDone }?.let { condition ->
        Text(
          text = condition,
          style = MaterialTheme.typography.bodySmall,
          color = colors.onSurfaceVariant.copy(alpha = 0.8f),
        )
      }
    }
  }
}

@Composable
private fun ActiveStepDot(color: Color, reducedMotion: Boolean) {
  val transition = rememberInfiniteTransition(label = "plan-active-dot")
  val scale by
    transition.animateFloat(
      initialValue = 1f,
      targetValue = 1.8f,
      animationSpec =
        infiniteRepeatable(
          animation = tween(durationMillis = KepikMotion.LivePulseMillis, easing = LinearEasing),
          repeatMode = RepeatMode.Restart,
        ),
      label = "plan-active-dot-scale",
    )
  val alpha by
    transition.animateFloat(
      initialValue = 0.45f,
      targetValue = 0f,
      animationSpec =
        infiniteRepeatable(
          animation = tween(durationMillis = KepikMotion.LivePulseMillis, easing = LinearEasing),
          repeatMode = RepeatMode.Restart,
        ),
      label = "plan-active-dot-alpha",
    )

  Box(contentAlignment = Alignment.Center, modifier = Modifier.size(14.dp)) {
    if (!reducedMotion) {
      Box(
        modifier =
          Modifier.size(8.dp)
            .scale(scale)
            .alpha(alpha)
            .background(color, CircleShape)
      )
    }
    Box(modifier = Modifier.size(8.dp).background(color, CircleShape))
  }
}

@Composable
private fun WorkingNotesStrip(notes: List<WorkingNote>) {
  val colors = MaterialTheme.colorScheme
  Surface(
    shape = RoundedCornerShape(12.dp),
    color = colors.surfaceContainer,
    contentColor = colors.onSurfaceVariant,
    modifier = Modifier.fillMaxWidth().padding(top = 2.dp),
  ) {
    Column(
      modifier = Modifier.fillMaxWidth().padding(horizontal = 10.dp, vertical = 8.dp),
      verticalArrangement = Arrangement.spacedBy(4.dp),
    ) {
      Text(
        text = localizedText("Working notes", "Notes de travail"),
        style = KepikTextStyles.Overline,
        color = colors.onSurfaceVariant,
      )
      notes.forEach { note ->
        Row(
          modifier = Modifier.fillMaxWidth(),
          horizontalArrangement = Arrangement.spacedBy(6.dp),
          verticalAlignment = Alignment.Top,
        ) {
          note.kind?.takeIf { it.isNotBlank() }?.let { kind ->
            Surface(
              shape = RoundedCornerShape(6.dp),
              color = colors.surfaceContainerHighest,
              contentColor = colors.onSurfaceVariant,
            ) {
              Text(
                text = kind,
                style = KepikTextStyles.Mono,
                maxLines = 1,
                modifier = Modifier.padding(horizontal = 5.dp, vertical = 1.dp),
              )
            }
          }
          Text(
            text = note.text,
            style = MaterialTheme.typography.bodySmall,
            color = colors.onSurface,
            modifier = Modifier.weight(1f),
          )
        }
      }
    }
  }
}
