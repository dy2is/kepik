package dev.kepik.mobile.ui.session

import androidx.compose.animation.AnimatedVisibility
import androidx.compose.animation.core.animateDpAsState
import androidx.compose.foundation.BorderStroke
import androidx.compose.foundation.background
import androidx.compose.foundation.clickable
import androidx.compose.foundation.horizontalScroll
import androidx.compose.foundation.interaction.MutableInteractionSource
import androidx.compose.foundation.interaction.collectIsPressedAsState
import androidx.compose.foundation.layout.Arrangement
import androidx.compose.foundation.layout.Box
import androidx.compose.foundation.layout.Column
import androidx.compose.foundation.layout.Row
import androidx.compose.foundation.layout.Spacer
import androidx.compose.foundation.layout.fillMaxWidth
import androidx.compose.foundation.layout.heightIn
import androidx.compose.foundation.layout.padding
import androidx.compose.foundation.layout.size
import androidx.compose.foundation.layout.widthIn
import androidx.compose.foundation.rememberScrollState
import androidx.compose.foundation.shape.CircleShape
import androidx.compose.foundation.shape.RoundedCornerShape
import androidx.compose.foundation.text.BasicTextField
import androidx.compose.foundation.text.KeyboardOptions
import androidx.compose.foundation.text.input.TextFieldLineLimits
import androidx.compose.foundation.text.input.rememberTextFieldState
import androidx.compose.foundation.text.input.setTextAndPlaceCursorAtEnd
import androidx.compose.material3.AlertDialog
import androidx.compose.material3.CircularProgressIndicator
import androidx.compose.material3.Icon
import androidx.compose.material3.IconButton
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
import androidx.compose.runtime.rememberUpdatedState
import androidx.compose.runtime.setValue
import androidx.compose.runtime.snapshotFlow
import androidx.compose.ui.Alignment
import androidx.compose.ui.Modifier
import androidx.compose.ui.draw.clip
import androidx.compose.ui.graphics.Color
import androidx.compose.ui.graphics.SolidColor
import androidx.compose.ui.res.stringResource
import androidx.compose.ui.semantics.contentDescription
import androidx.compose.ui.semantics.semantics
import androidx.compose.ui.text.input.KeyboardCapitalization
import androidx.compose.ui.text.style.TextOverflow
import androidx.compose.ui.unit.dp
import dev.kepik.mobile.R
import dev.kepik.mobile.data.QueueItem
import dev.kepik.mobile.ui.components.KepikGlyphs
import dev.kepik.mobile.ui.theme.KepikMotion
import dev.kepik.mobile.ui.theme.KepikShapes
import dev.kepik.mobile.ui.theme.KepikTextStyles
import dev.kepik.mobile.ui.theme.KepikTheme

/**
 * Single unified 28dp Material 3 Expressive composer surface with queued steering strip,
 * borderless BasicTextField, compact model/reasoning/permission chips, and morphing Stop/Send
 * action controls.
 */
@Composable
fun SessionComposer(
  state: SessionUiState,
  reducedMotion: Boolean,
  onDraftChange: (String) -> Unit,
  onSend: () -> Unit,
  onStop: () -> Unit,
  onOpenModelSheet: () -> Unit,
  onEditQueued: (String, String) -> Unit,
  onCancelQueued: (String) -> Unit,
  onDismissError: () -> Unit,
  modifier: Modifier = Modifier,
) {
  val colors = MaterialTheme.colorScheme
  val transcript = state.transcript
  val running = transcript.running
  var editingQueued by remember { mutableStateOf<QueueItem?>(null) }
  val draftState = rememberTextFieldState(initialText = state.draft)
  val currentDraft by rememberUpdatedState(state.draft)
  val currentOnDraftChange by rememberUpdatedState(onDraftChange)

  LaunchedEffect(state.draft) {
    if (draftState.text.toString() != state.draft) {
      draftState.setTextAndPlaceCursorAtEnd(state.draft)
    }
  }

  LaunchedEffect(draftState) {
    snapshotFlow { draftState.text.toString() }.collect { text ->
      if (text != currentDraft) {
        currentOnDraftChange(text)
      }
    }
  }

  editingQueued?.let { target ->
    EditQueuedDialog(
      item = target,
      onDismiss = { editingQueued = null },
      onConfirm = { updatedText ->
        editingQueued = null
        onEditQueued(target.qid, updatedText)
      },
    )
  }

  Column(
    modifier =
      modifier
        .fillMaxWidth()
        .padding(horizontal = 12.dp, vertical = 8.dp),
  ) {
    Surface(
      shape = KepikShapes.ExtraLarge,
      color = colors.surfaceContainerHigh,
      contentColor = colors.onSurface,
      tonalElevation = 3.dp,
      shadowElevation = 6.dp,
      border = BorderStroke(1.dp, KepikTheme.colors.hairline),
      modifier = Modifier.fillMaxWidth(),
    ) {
      Column(
        modifier = Modifier.fillMaxWidth().padding(start = 16.dp, end = 10.dp, top = 10.dp, bottom = 10.dp),
        verticalArrangement = Arrangement.spacedBy(8.dp),
      ) {
        AnimatedVisibility(visible = state.composerError != null) {
          state.composerError?.let { errorMessage ->
            ComposerErrorStrip(
              message = errorMessage,
              onDismiss = onDismissError,
            )
          }
        }

        AnimatedVisibility(visible = transcript.queuedItems.isNotEmpty()) {
          QueuedItemsStrip(
            items = transcript.queuedItems,
            onEdit = { editingQueued = it },
            onCancel = { onCancelQueued(it.qid) },
          )
        }

        BasicTextField(
          state = draftState,
          enabled = state.connected && !state.sending && !state.loading,
          textStyle = MaterialTheme.typography.bodyLarge.copy(color = colors.onSurface),
          cursorBrush = SolidColor(colors.primary),
          lineLimits = TextFieldLineLimits.MultiLine(maxHeightInLines = 6),
          keyboardOptions = KeyboardOptions(capitalization = KeyboardCapitalization.Sentences),
          modifier =
            Modifier.fillMaxWidth()
              .heightIn(min = 36.dp)
              .padding(top = 2.dp, end = 6.dp),
          decorator = { innerTextField ->
            Box(
              modifier = Modifier.fillMaxWidth(),
              contentAlignment = Alignment.CenterStart,
            ) {
              if (draftState.text.isEmpty()) {
                Text(
                  text = stringResource(R.string.session_composer_placeholder),
                  style = MaterialTheme.typography.bodyLarge,
                  color = colors.onSurfaceVariant.copy(alpha = 0.72f),
                )
              }
              innerTextField()
            }
          },
        )

        Row(
          modifier = Modifier.fillMaxWidth(),
          verticalAlignment = Alignment.CenterVertically,
          horizontalArrangement = Arrangement.spacedBy(8.dp),
        ) {
          Row(
            modifier = Modifier.weight(1f).horizontalScroll(rememberScrollState()),
            verticalAlignment = Alignment.CenterVertically,
            horizontalArrangement = Arrangement.spacedBy(6.dp),
          ) {
            if (!state.connected) {
              Surface(
                shape = CircleShape,
                color = colors.errorContainer,
                contentColor = colors.onErrorContainer,
              ) {
                Text(
                  text = stringResource(R.string.session_disconnected),
                  style = MaterialTheme.typography.labelSmall,
                  maxLines = 1,
                  modifier = Modifier.padding(horizontal = 8.dp, vertical = 4.dp),
                )
              }
            }

            ComposerControlChip(
              label = shortModelLabel(transcript.model),
              onClick = onOpenModelSheet,
            )

            transcript.reasoning?.takeIf { it.supported }?.let { reasoning ->
              val effortLabel =
                if (reasoning.override == "default" || reasoning.effort.isNullOrBlank()) {
                  localizedText("Default", "Défaut")
                } else {
                  reasoningEffortShortLabel(reasoning.effort)
                }
              ComposerControlChip(
                label = effortLabel,
                icon = KepikGlyphs.Sparkles,
                onClick = onOpenModelSheet,
              )
            }

            val permLabel = permissionShortLabel(transcript.permissions?.mode ?: "ask")
            ComposerControlChip(
              label = permLabel,
              icon = KepikGlyphs.Tune,
              onClick = onOpenModelSheet,
            )
          }

          ComposerTrailingActions(
            running = running,
            hasDraft = state.draft.isNotBlank(),
            canSend = state.canSend,
            sending = state.sending,
            interrupting = state.interrupting,
            connected = state.connected,
            reducedMotion = reducedMotion,
            onSend = onSend,
            onStop = onStop,
          )
        }
      }
    }
  }
}

@Composable
private fun ComposerErrorStrip(
  message: String,
  onDismiss: () -> Unit,
) {
  val colors = MaterialTheme.colorScheme
  Surface(
    shape = RoundedCornerShape(14.dp),
    color = colors.errorContainer,
    contentColor = colors.onErrorContainer,
    modifier = Modifier.fillMaxWidth(),
  ) {
    Row(
      modifier = Modifier.fillMaxWidth().padding(start = 12.dp, end = 4.dp, top = 4.dp, bottom = 4.dp),
      verticalAlignment = Alignment.CenterVertically,
      horizontalArrangement = Arrangement.spacedBy(8.dp),
    ) {
      Text(
        text = message,
        style = MaterialTheme.typography.bodySmall,
        modifier = Modifier.weight(1f),
      )
      IconButton(
        onClick = onDismiss,
        modifier = Modifier.size(32.dp),
      ) {
        Icon(
          imageVector = KepikGlyphs.Close,
          contentDescription = stringResource(R.string.action_close),
          modifier = Modifier.size(16.dp),
        )
      }
    }
  }
}

@Composable
private fun QueuedItemsStrip(
  items: List<QueueItem>,
  onEdit: (QueueItem) -> Unit,
  onCancel: (QueueItem) -> Unit,
) {
  val colors = MaterialTheme.colorScheme
  Column(
    modifier = Modifier.fillMaxWidth(),
    verticalArrangement = Arrangement.spacedBy(6.dp),
  ) {
    items.forEach { item ->
      Surface(
        shape = RoundedCornerShape(14.dp),
        color = colors.surfaceContainer,
        contentColor = colors.onSurface,
        border = BorderStroke(1.dp, KepikTheme.colors.hairline),
        modifier = Modifier.fillMaxWidth(),
      ) {
        Row(
          modifier = Modifier.fillMaxWidth().padding(start = 10.dp, end = 4.dp, top = 4.dp, bottom = 4.dp),
          verticalAlignment = Alignment.CenterVertically,
          horizontalArrangement = Arrangement.spacedBy(6.dp),
        ) {
          Box(
            modifier = Modifier.size(6.dp).background(colors.primary, CircleShape)
          )
          Text(
            text = item.text,
            style = MaterialTheme.typography.bodySmall,
            color = colors.onSurface,
            maxLines = 2,
            overflow = TextOverflow.Ellipsis,
            modifier = Modifier.weight(1f),
          )
          IconButton(
            onClick = { onEdit(item) },
            modifier = Modifier.size(32.dp),
          ) {
            Icon(
              imageVector = KepikGlyphs.Edit,
              contentDescription = localizedText("Edit queued message", "Modifier le message"),
              tint = colors.onSurfaceVariant,
              modifier = Modifier.size(15.dp),
            )
          }
          IconButton(
            onClick = { onCancel(item) },
            modifier = Modifier.size(32.dp),
          ) {
            Icon(
              imageVector = KepikGlyphs.Close,
              contentDescription = stringResource(R.string.action_cancel),
              tint = colors.onSurfaceVariant,
              modifier = Modifier.size(15.dp),
            )
          }
        }
      }
    }
  }
}

@Composable
private fun ComposerControlChip(
  label: String,
  onClick: () -> Unit,
  icon: androidx.compose.ui.graphics.vector.ImageVector? = null,
) {
  val colors = MaterialTheme.colorScheme
  Surface(
    shape = CircleShape,
    color = colors.surfaceContainerHighest,
    contentColor = colors.onSurfaceVariant,
    modifier = Modifier.clip(CircleShape).clickable(onClick = onClick).widthIn(max = 140.dp),
  ) {
    Row(
      modifier = Modifier.padding(horizontal = 10.dp, vertical = 6.dp),
      verticalAlignment = Alignment.CenterVertically,
      horizontalArrangement = Arrangement.spacedBy(4.dp),
    ) {
      if (icon != null) {
        Icon(
          imageVector = icon,
          contentDescription = null,
          modifier = Modifier.size(13.dp),
        )
      }
      Text(
        text = label,
        style = MaterialTheme.typography.labelSmall,
        maxLines = 1,
        overflow = TextOverflow.Ellipsis,
      )
    }
  }
}

@Composable
private fun ComposerTrailingActions(
  running: Boolean,
  hasDraft: Boolean,
  canSend: Boolean,
  sending: Boolean,
  interrupting: Boolean,
  connected: Boolean,
  reducedMotion: Boolean,
  onSend: () -> Unit,
  onStop: () -> Unit,
) {
  val colors = MaterialTheme.colorScheme
  val stopDescription = stringResource(R.string.session_stop)
  val sendDescription = stringResource(R.string.session_send)

  Row(
    verticalAlignment = Alignment.CenterVertically,
    horizontalArrangement = Arrangement.spacedBy(6.dp),
  ) {
    if (running) {
      val stopInteraction = remember { MutableInteractionSource() }
      val stopPressed by stopInteraction.collectIsPressedAsState()
      val stopCorner by
        animateDpAsState(
          targetValue = if (stopPressed && !reducedMotion) 12.dp else 22.dp,
          animationSpec = KepikMotion.fastSpatial(),
          label = "stop-corner",
        )
      Surface(
        onClick = onStop,
        enabled = connected && !interrupting,
        shape = RoundedCornerShape(stopCorner),
        color = colors.errorContainer,
        contentColor = colors.onErrorContainer,
        interactionSource = stopInteraction,
        modifier =
          Modifier.heightIn(min = 40.dp).semantics { contentDescription = stopDescription },
      ) {
        Row(
          modifier = Modifier.padding(horizontal = if (hasDraft) 10.dp else 14.dp, vertical = 9.dp),
          verticalAlignment = Alignment.CenterVertically,
          horizontalArrangement = Arrangement.spacedBy(5.dp),
        ) {
          if (interrupting) {
            CircularProgressIndicator(
              modifier = Modifier.size(16.dp),
              strokeWidth = 2.dp,
              color = colors.onErrorContainer,
            )
          } else {
            Icon(
              imageVector = KepikGlyphs.Stop,
              contentDescription = null,
              modifier = Modifier.size(16.dp),
            )
          }
          if (!hasDraft) {
            Text(
              text = stopDescription,
              style = MaterialTheme.typography.labelLarge,
              maxLines = 1,
            )
          }
        }
      }
    }

    if (!running || hasDraft) {
      val sendEnabled = canSend || (sending && connected)
      val sendInteraction = remember { MutableInteractionSource() }
      val sendPressed by sendInteraction.collectIsPressedAsState()
      val sendCorner by
        animateDpAsState(
          targetValue =
            when {
              sendPressed && sendEnabled && !reducedMotion -> 12.dp
              sendEnabled -> 22.dp
              else -> 18.dp
            },
          animationSpec = KepikMotion.fastSpatial(),
          label = "send-corner",
        )
      val containerColor =
        if (sendEnabled) colors.primary else colors.surfaceContainerHighest
      val contentColor =
        if (sendEnabled) colors.onPrimary else colors.onSurfaceVariant.copy(alpha = 0.55f)

      Surface(
        onClick = onSend,
        enabled = sendEnabled,
        shape = RoundedCornerShape(sendCorner),
        color = containerColor,
        contentColor = contentColor,
        interactionSource = sendInteraction,
        modifier =
          Modifier.size(width = 44.dp, height = 40.dp)
            .semantics { contentDescription = sendDescription },
      ) {
        Box(contentAlignment = Alignment.Center) {
          if (sending) {
            CircularProgressIndicator(
              modifier = Modifier.size(17.dp),
              strokeWidth = 2.dp,
              color = contentColor,
            )
          } else {
            Icon(
              imageVector = KepikGlyphs.ArrowUp,
              contentDescription = null,
              modifier = Modifier.size(20.dp),
            )
          }
        }
      }
    }
  }
}

@Composable
private fun EditQueuedDialog(
  item: QueueItem,
  onDismiss: () -> Unit,
  onConfirm: (String) -> Unit,
) {
  var draft by remember(item.qid) { mutableStateOf(item.text) }
  AlertDialog(
    onDismissRequest = onDismiss,
    title = { Text(localizedText("Edit queued message", "Modifier le message en file")) },
    text = {
      OutlinedTextField(
        value = draft,
        onValueChange = { draft = it },
        modifier = Modifier.fillMaxWidth(),
        maxLines = 5,
        shape = RoundedCornerShape(16.dp),
      )
    },
    confirmButton = {
      TextButton(
        onClick = { onConfirm(draft.trim()) },
        enabled = draft.isNotBlank(),
      ) {
        Text(stringResource(R.string.action_save))
      }
    },
    dismissButton = {
      TextButton(onClick = onDismiss) {
        Text(stringResource(R.string.action_cancel))
      }
    },
  )
}

@Composable
private fun reasoningEffortShortLabel(effort: String): String =
  when (effort.trim().lowercase()) {
    "low" -> stringResource(R.string.reasoning_low)
    "medium" -> stringResource(R.string.reasoning_medium)
    "high" -> stringResource(R.string.reasoning_high)
    "max" -> stringResource(R.string.reasoning_max)
    "off" -> localizedText("Off", "Désactivé")
    else -> effort.replaceFirstChar { it.uppercase() }
  }

@Composable
private fun permissionShortLabel(mode: String): String =
  when (mode.trim().lowercase()) {
    "auto",
    "auto_edit" -> localizedText("Auto", "Auto")
    "full_access",
    "full_auto" -> localizedText("Full", "Complet")
    "read_only" -> localizedText("Read-only", "Lecture")
    else -> localizedText("Ask", "Demander")
  }
