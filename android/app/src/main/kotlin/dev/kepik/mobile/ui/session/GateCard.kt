package dev.kepik.mobile.ui.session

import androidx.compose.animation.AnimatedVisibility
import androidx.compose.animation.EnterTransition
import androidx.compose.animation.ExitTransition
import androidx.compose.animation.core.MutableTransitionState
import androidx.compose.animation.fadeIn
import androidx.compose.animation.scaleIn
import androidx.compose.animation.slideInVertically
import androidx.compose.foundation.BorderStroke
import androidx.compose.foundation.background
import androidx.compose.foundation.layout.Arrangement
import androidx.compose.foundation.layout.Box
import androidx.compose.foundation.layout.Column
import androidx.compose.foundation.layout.ExperimentalLayoutApi
import androidx.compose.foundation.layout.FlowRow
import androidx.compose.foundation.layout.IntrinsicSize
import androidx.compose.foundation.layout.Row
import androidx.compose.foundation.layout.Spacer
import androidx.compose.foundation.layout.fillMaxHeight
import androidx.compose.foundation.layout.fillMaxWidth
import androidx.compose.foundation.layout.height
import androidx.compose.foundation.layout.heightIn
import androidx.compose.foundation.layout.padding
import androidx.compose.foundation.layout.size
import androidx.compose.foundation.layout.width
import androidx.compose.foundation.rememberScrollState
import androidx.compose.foundation.shape.CircleShape
import androidx.compose.foundation.shape.RoundedCornerShape
import androidx.compose.foundation.verticalScroll
import androidx.compose.material3.Button
import androidx.compose.material3.CircularProgressIndicator
import androidx.compose.material3.FilledTonalButton
import androidx.compose.material3.FilterChip
import androidx.compose.material3.Icon
import androidx.compose.material3.MaterialTheme
import androidx.compose.material3.OutlinedTextField
import androidx.compose.material3.Surface
import androidx.compose.material3.Text
import androidx.compose.material3.TextButton
import androidx.compose.runtime.Composable
import androidx.compose.runtime.getValue
import androidx.compose.runtime.mutableStateListOf
import androidx.compose.runtime.mutableStateOf
import androidx.compose.runtime.remember
import androidx.compose.runtime.saveable.rememberSaveable
import androidx.compose.runtime.setValue
import androidx.compose.ui.Alignment
import androidx.compose.ui.Modifier
import androidx.compose.ui.res.stringResource
import androidx.compose.ui.semantics.heading
import androidx.compose.ui.semantics.semantics
import androidx.compose.ui.unit.dp
import dev.kepik.mobile.R
import dev.kepik.mobile.data.ApprovalDecision
import dev.kepik.mobile.data.GateKind
import dev.kepik.mobile.data.PendingGate
import dev.kepik.mobile.ui.components.CodeBlock
import dev.kepik.mobile.ui.components.DiffBlock
import dev.kepik.mobile.ui.components.KepikGlyphs
import dev.kepik.mobile.ui.components.isUnifiedDiff
import dev.kepik.mobile.ui.theme.KepikMotion
import dev.kepik.mobile.ui.theme.KepikShapes
import kotlinx.serialization.json.JsonPrimitive
import kotlinx.serialization.json.buildJsonArray

/**
 * Interactive approval and ask gate card with M3 Expressive entrance, semantic icon
 * differentiation (Lock for approvals, Help for ask questions), DiffBlock/CodeBlock preview,
 * scoped "Always allow" action, selectable options, and free-text override + dismiss for asks.
 */
@Composable
fun GateCard(
  gate: PendingGate,
  busy: Boolean,
  connected: Boolean,
  reducedMotion: Boolean,
  onApproveDecision: (String, String) -> Unit,
  onDeny: (String) -> Unit,
  onAnswer: (String, String) -> Unit,
  onDismissAsk: (String) -> Unit,
  modifier: Modifier = Modifier,
) {
  val visibleState = remember { MutableTransitionState(false).apply { targetState = true } }
  AnimatedVisibility(
    visibleState = visibleState,
    enter =
      if (reducedMotion) EnterTransition.None
      else
        fadeIn(KepikMotion.fastEffects()) +
          slideInVertically(KepikMotion.defaultSpatial()) { height -> height / 8 } +
          scaleIn(KepikMotion.defaultSpatial(), initialScale = 0.96f),
    exit = ExitTransition.None,
    modifier = modifier,
  ) {
    GateSurface(
      gate = gate,
      busy = busy,
      connected = connected,
      onApproveDecision = onApproveDecision,
      onDeny = onDeny,
      onAnswer = onAnswer,
      onDismissAsk = onDismissAsk,
    )
  }
}

@OptIn(ExperimentalLayoutApi::class)
@Composable
private fun GateSurface(
  gate: PendingGate,
  busy: Boolean,
  connected: Boolean,
  onApproveDecision: (String, String) -> Unit,
  onDeny: (String) -> Unit,
  onAnswer: (String, String) -> Unit,
  onDismissAsk: (String) -> Unit,
) {
  val colors = MaterialTheme.colorScheme
  val isApproval = gate.kind == GateKind.Approval
  val accentColor = if (isApproval) colors.primary else colors.secondary
  val badgeContainer = if (isApproval) colors.primaryContainer else colors.secondaryContainer
  val badgeContent = if (isApproval) colors.onPrimaryContainer else colors.onSecondaryContainer

  Surface(
    shape = KepikShapes.Card,
    color = colors.surfaceContainerHigh,
    contentColor = colors.onSurface,
    tonalElevation = 3.dp,
    border = BorderStroke(1.dp, accentColor.copy(alpha = 0.45f)),
    modifier = Modifier.fillMaxWidth().padding(horizontal = 12.dp, vertical = 8.dp),
  ) {
    Row(modifier = Modifier.fillMaxWidth().height(IntrinsicSize.Min)) {
      Box(
        modifier =
          Modifier.width(4.dp)
            .fillMaxHeight()
            .background(accentColor)
      )

      Column(modifier = Modifier.weight(1f).padding(18.dp)) {
        Row(
          verticalAlignment = Alignment.CenterVertically,
          horizontalArrangement = Arrangement.spacedBy(10.dp),
        ) {
          Surface(
            shape = CircleShape,
            color = badgeContainer,
            contentColor = badgeContent,
            modifier = Modifier.size(38.dp),
          ) {
            Box(contentAlignment = Alignment.Center) {
              Icon(
                imageVector = if (isApproval) KepikGlyphs.Lock else KepikGlyphs.Help,
                contentDescription = null,
                modifier = Modifier.size(20.dp),
              )
            }
          }
          Column {
            Text(
              text =
                if (isApproval) stringResource(R.string.gate_approval_title)
                else stringResource(R.string.gate_ask_title),
              style = MaterialTheme.typography.titleMedium,
              color = accentColor,
              modifier = Modifier.semantics { heading() },
            )
            Text(
              text = stringResource(R.string.gate_waiting_subtitle),
              style = MaterialTheme.typography.labelSmall,
              color = colors.onSurfaceVariant,
            )
          }
        }

        Spacer(Modifier.height(12.dp))
        MarkdownText(
          blocks = remember(gate.description) { MarkdownParser.parse(gate.description) },
          color = colors.onSurface,
        )

        if (!gate.preview.isNullOrBlank()) {
          Spacer(Modifier.height(12.dp))
          Box(
            modifier =
              Modifier.fillMaxWidth()
                .heightIn(max = 220.dp)
                .verticalScroll(rememberScrollState()),
          ) {
            if (isUnifiedDiff(gate.preview)) {
              DiffBlock(
                diff = gate.preview,
                modifier = Modifier.fillMaxWidth(),
              )
            } else {
              CodeBlock(
                code = gate.preview,
                language = stringResource(R.string.gate_preview_label),
                modifier = Modifier.fillMaxWidth(),
              )
            }
          }
        }

        Spacer(Modifier.height(16.dp))
        if (isApproval) {
          ApprovalActions(
            gate = gate,
            busy = busy,
            connected = connected,
            onApproveDecision = onApproveDecision,
            onDeny = onDeny,
          )
        } else {
          AskActions(
            gate = gate,
            busy = busy,
            connected = connected,
            onAnswer = onAnswer,
            onDismissAsk = onDismissAsk,
          )
        }
      }
    }
  }
}

@OptIn(ExperimentalLayoutApi::class)
@Composable
private fun ApprovalActions(
  gate: PendingGate,
  busy: Boolean,
  connected: Boolean,
  onApproveDecision: (String, String) -> Unit,
  onDeny: (String) -> Unit,
) {
  FlowRow(
    modifier = Modifier.fillMaxWidth(),
    horizontalArrangement = Arrangement.spacedBy(8.dp, Alignment.End),
    verticalArrangement = Arrangement.spacedBy(8.dp),
    itemVerticalAlignment = Alignment.CenterVertically,
  ) {
    if (busy) {
      CircularProgressIndicator(modifier = Modifier.size(18.dp), strokeWidth = 2.dp)
    }
    TextButton(
      onClick = { onDeny(gate.gateId) },
      enabled = connected && !busy,
      modifier = Modifier.heightIn(min = 48.dp),
    ) {
      Text(stringResource(R.string.gate_deny))
    }
    gate.scopeLabel?.takeIf { it.isNotBlank() }?.let { scope ->
      FilledTonalButton(
        onClick = { onApproveDecision(gate.gateId, ApprovalDecision.ALLOW_SIMILAR) },
        enabled = connected && !busy,
        modifier = Modifier.heightIn(min = 48.dp),
      ) {
        Text(
          localizedText(
            "Always allow ($scope)",
            "Toujours autoriser ($scope)",
          ),
        )
      }
    }
    Button(
      onClick = { onApproveDecision(gate.gateId, ApprovalDecision.ALLOW) },
      enabled = connected && !busy,
      modifier = Modifier.heightIn(min = 48.dp),
    ) {
      Text(localizedText("Allow once", "Autoriser une fois"))
    }
  }
}

@OptIn(ExperimentalLayoutApi::class)
@Composable
private fun AskActions(
  gate: PendingGate,
  busy: Boolean,
  connected: Boolean,
  onAnswer: (String, String) -> Unit,
  onDismissAsk: (String) -> Unit,
) {
  val selected =
    remember(gate.gateId) {
      mutableStateListOf<String>().apply {
        gate.options.firstOrNull()?.let { add(it) }
      }
    }
  var customAnswer by rememberSaveable(gate.gateId) { mutableStateOf("") }

  Column(verticalArrangement = Arrangement.spacedBy(10.dp)) {
    if (gate.options.isNotEmpty()) {
      if (gate.multiple) {
        Text(
          text = stringResource(R.string.gate_multiple_hint),
          style = MaterialTheme.typography.labelSmall,
          color = MaterialTheme.colorScheme.onSurfaceVariant,
        )
      }
      FlowRow(
        horizontalArrangement = Arrangement.spacedBy(8.dp),
        verticalArrangement = Arrangement.spacedBy(8.dp),
      ) {
        gate.options.forEach { option ->
          val isSelected = customAnswer.isBlank() && option in selected
          FilterChip(
            selected = isSelected,
            onClick = {
              if (gate.multiple) {
                if (option in selected) selected.remove(option) else selected.add(option)
              } else {
                selected.clear()
                selected.add(option)
              }
            },
            label = { Text(option) },
            enabled = connected && !busy,
          )
        }
      }
    }

    OutlinedTextField(
      value = customAnswer,
      onValueChange = { customAnswer = it },
      modifier = Modifier.fillMaxWidth(),
      placeholder = {
        Text(
          if (gate.options.isNotEmpty()) {
            localizedText("Other answer…", "Autre réponse…")
          } else {
            stringResource(R.string.gate_answer_placeholder)
          },
        )
      },
      maxLines = 4,
      enabled = connected && !busy,
      shape = RoundedCornerShape(18.dp),
    )

    val canSend = connected && !busy && (customAnswer.isNotBlank() || selected.isNotEmpty())
    Row(
      modifier = Modifier.fillMaxWidth(),
      horizontalArrangement = Arrangement.spacedBy(8.dp, Alignment.End),
      verticalAlignment = Alignment.CenterVertically,
    ) {
      if (busy) {
        CircularProgressIndicator(modifier = Modifier.size(18.dp), strokeWidth = 2.dp)
      }
      TextButton(
        onClick = { onDismissAsk(gate.gateId) },
        enabled = connected && !busy,
        modifier = Modifier.heightIn(min = 48.dp),
      ) {
        Text(stringResource(R.string.gate_dismiss))
      }
      Button(
        onClick = {
          val resolved =
            if (customAnswer.isNotBlank()) {
              customAnswer.trim()
            } else if (gate.multiple) {
              buildJsonArray {
                  selected.forEach { add(JsonPrimitive(it)) }
                }
                .toString()
            } else {
              selected.first()
            }
          onAnswer(gate.gateId, resolved)
        },
        enabled = canSend,
        modifier = Modifier.heightIn(min = 48.dp),
      ) {
        Text(stringResource(R.string.gate_send_answer))
      }
    }
  }
}
