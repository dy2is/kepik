package dev.kepik.mobile.ui.workspace

import androidx.compose.animation.AnimatedVisibility
import androidx.compose.animation.animateColorAsState
import androidx.compose.animation.core.animateDpAsState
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
import androidx.compose.foundation.layout.fillMaxWidth
import androidx.compose.foundation.layout.height
import androidx.compose.foundation.layout.heightIn
import androidx.compose.foundation.layout.padding
import androidx.compose.foundation.layout.size
import androidx.compose.foundation.layout.widthIn
import androidx.compose.foundation.shape.CircleShape
import androidx.compose.foundation.shape.RoundedCornerShape
import androidx.compose.foundation.text.BasicTextField
import androidx.compose.foundation.text.KeyboardOptions
import androidx.compose.material3.CircularProgressIndicator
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
import androidx.compose.ui.focus.onFocusChanged
import androidx.compose.ui.graphics.SolidColor
import androidx.compose.ui.res.stringResource
import androidx.compose.ui.semantics.contentDescription
import androidx.compose.ui.semantics.semantics
import androidx.compose.ui.text.font.FontWeight
import androidx.compose.ui.text.input.KeyboardCapitalization
import androidx.compose.ui.text.style.TextOverflow
import androidx.compose.ui.unit.dp
import dev.kepik.mobile.R
import dev.kepik.mobile.data.AttachmentItem
import dev.kepik.mobile.data.ComposerInputs
import dev.kepik.mobile.data.attachmentNotices
import dev.kepik.mobile.ui.components.KepikIcons
import dev.kepik.mobile.ui.components.KepikSymbol
import dev.kepik.mobile.ui.components.ProviderMark
import dev.kepik.mobile.ui.components.RoundedPlayMark
import dev.kepik.mobile.ui.components.formatModelDisplayName
import dev.kepik.mobile.ui.sessions.isManagedConversationPath
import dev.kepik.mobile.ui.sessions.projectName
import dev.kepik.mobile.ui.theme.KepikMotion

/**
 * Floating unified composer pill inspired by Kepik Desktop and flagship mobile AI chats:
 * optional operator-note header, attachment strip, borderless multiline editor, and a compact
 * action row with workspace/attachments pill, model pill, and a 3-state send/play/stop button.
 */
@Composable
fun KepikComposer(
  draft: String,
  onDraftChange: (String) -> Unit,
  onSend: () -> Unit,
  onStop: () -> Unit,
  selectedFolder: String?,
  permissionMode: String,
  selectedModel: String?,
  running: Boolean,
  sending: Boolean,
  connected: Boolean,
  onOpenPlusSheet: () -> Unit,
  onOpenModelSheet: () -> Unit,
  modifier: Modifier = Modifier,
  interrupting: Boolean = false,
  loading: Boolean = false,
  reducedMotion: Boolean = false,
  attachments: List<AttachmentItem> = emptyList(),
  uploadingAttachments: Boolean = false,
  onRemoveAttachment: (String) -> Unit = {},
  onPreviewAttachment: (AttachmentItem) -> Unit = {},
  canResumeTurn: Boolean = false,
  onResumeTurn: () -> Unit = {},
  operatorNoteArmed: Boolean = false,
  onCancelOperatorNote: () -> Unit = {},
  inputs: ComposerInputs? = null,
) {
  val colors = MaterialTheme.colorScheme
  var focused by remember { mutableStateOf(false) }

  val borderColor by
    animateColorAsState(
      targetValue =
        if (focused || operatorNoteArmed) colors.primary
        else colors.outlineVariant.copy(alpha = 0.7f),
      animationSpec = if (reducedMotion) snap() else KepikMotion.fastEffects(),
      label = "composer-border-color",
    )
  val borderWidth = if (focused || operatorNoteArmed) 1.5.dp else 1.dp

  val hasFolder =
    !selectedFolder.isNullOrBlank() && !isManagedConversationPath(selectedFolder)
  val draftAndAttachmentsEmpty = draft.isBlank() && attachments.isEmpty()
  val showPlay = !running && canResumeTurn && draftAndAttachmentsEmpty
  val canSubmit = connected && !sending && !loading && !uploadingAttachments

  Surface(
    shape = RoundedCornerShape(26.dp),
    color = colors.surfaceContainerLow,
    contentColor = colors.onSurface,
    border = BorderStroke(borderWidth, borderColor),
    modifier = modifier.fillMaxWidth(),
  ) {
    Column(modifier = Modifier.fillMaxWidth()) {
      AnimatedVisibility(
        visible = operatorNoteArmed,
        enter = expandVertically(KepikMotion.fastSpatial()) + fadeIn(KepikMotion.fastEffects()),
        exit = shrinkVertically(KepikMotion.fastSpatial()) + fadeOut(KepikMotion.fastEffects()),
      ) {
        Surface(
          color = colors.primaryContainer,
          contentColor = colors.onPrimaryContainer,
          shape =
            RoundedCornerShape(
              topStart = 20.dp,
              topEnd = 20.dp,
              bottomStart = 8.dp,
              bottomEnd = 8.dp,
            ),
          modifier =
            Modifier.fillMaxWidth()
              .padding(start = 6.dp, end = 6.dp, top = 6.dp),
        ) {
          Row(
            modifier =
              Modifier.fillMaxWidth()
                .padding(start = 14.dp, end = 8.dp, top = 7.dp, bottom = 7.dp),
            verticalAlignment = Alignment.CenterVertically,
            horizontalArrangement = Arrangement.spacedBy(10.dp),
          ) {
            Text(
              text = stringResource(R.string.operator_note_banner),
              style = MaterialTheme.typography.labelLarge.copy(fontWeight = FontWeight.Medium),
              color = colors.onPrimaryContainer,
              modifier = Modifier.weight(1f),
            )
            Surface(
              onClick = onCancelOperatorNote,
              shape = CircleShape,
              color = colors.surface.copy(alpha = 0.78f),
              contentColor = colors.onSurface,
            ) {
              Text(
                text = stringResource(R.string.action_cancel),
                style = MaterialTheme.typography.labelMedium.copy(fontWeight = FontWeight.SemiBold),
                modifier = Modifier.padding(horizontal = 12.dp, vertical = 6.dp),
              )
            }
          }
        }
      }

      if (attachments.isNotEmpty() || uploadingAttachments) {
        ComposerAttachmentStrip(
          attachments = attachments,
          uploading = uploadingAttachments,
          onRemove = if (sending) null else onRemoveAttachment,
          onPreview = onPreviewAttachment,
          modifier =
            Modifier.fillMaxWidth()
              .padding(top = 10.dp),
        )
      }

      val notices = remember(attachments, inputs) { attachmentNotices(attachments, inputs) }
      if (notices.isNotEmpty()) {
        AttachmentNotices(
          notices = notices,
          modifier = Modifier.fillMaxWidth().padding(start = 18.dp, end = 18.dp, top = 8.dp),
        )
      }

      @Suppress("DEPRECATION")
      BasicTextField(
        value = draft,
        onValueChange = onDraftChange,
        enabled = !sending && !loading,
        textStyle = MaterialTheme.typography.bodyLarge.copy(color = colors.onSurface),
        cursorBrush = SolidColor(colors.primary),
        maxLines = 6,
        keyboardOptions = KeyboardOptions(capitalization = KeyboardCapitalization.Sentences),
        modifier =
          Modifier.fillMaxWidth()
            .heightIn(min = 44.dp)
            .onFocusChanged { focused = it.isFocused }
            .padding(start = 18.dp, end = 18.dp, top = 14.dp, bottom = 8.dp),
        decorationBox = { innerTextField ->
          Box(
            modifier = Modifier.fillMaxWidth(),
            contentAlignment = Alignment.CenterStart,
          ) {
            if (draft.isEmpty()) {
              Text(
                text = stringResource(R.string.composer_placeholder),
                style = MaterialTheme.typography.bodyLarge,
                color = colors.onSurfaceVariant,
              )
            }
            innerTextField()
          }
        },
      )

      Row(
        modifier =
          Modifier.fillMaxWidth()
            .padding(start = 10.dp, end = 10.dp, bottom = 10.dp),
        verticalAlignment = Alignment.CenterVertically,
        horizontalArrangement = Arrangement.spacedBy(8.dp),
      ) {
        // Reserve both action targets before measuring long project and model names.
        Row(
          modifier = Modifier.weight(1f),
          verticalAlignment = Alignment.CenterVertically,
          horizontalArrangement = Arrangement.spacedBy(8.dp),
        ) {
          Box(if (hasFolder) Modifier.weight(1f, fill = false) else Modifier) {
            FolderAndPermissionsPill(
              selectedFolder = selectedFolder,
              hasFolder = hasFolder,
              permissionMode = permissionMode,
              onClick = onOpenPlusSheet,
            )
          }
          Box(Modifier.weight(1.2f, fill = false)) {
            ModelSelectorPill(model = selectedModel, onClick = onOpenModelSheet)
          }
        }

        if (running) {
          ComposerActionButton(
            showStop = true,
            showPlay = false,
            enabled = connected && !interrupting,
            busy = interrupting,
            reducedMotion = reducedMotion,
            onClick = onStop,
          )
        }
        if (!running || !draftAndAttachmentsEmpty) {
          ComposerActionButton(
            showStop = false,
            showPlay = showPlay,
            enabled = canSubmit && (showPlay || !draftAndAttachmentsEmpty),
            busy = sending,
            reducedMotion = reducedMotion,
            onClick = if (showPlay) onResumeTurn else onSend,
          )
        }
      }
    }
  }
}

@Composable
private fun FolderAndPermissionsPill(
  selectedFolder: String?,
  hasFolder: Boolean,
  permissionMode: String,
  onClick: () -> Unit,
) {
  val colors = MaterialTheme.colorScheme
  val containerColor =
    if (hasFolder) colors.secondaryContainer else colors.surfaceContainerHigh
  val contentColor =
    if (hasFolder) colors.onSecondaryContainer else colors.onSurfaceVariant
  val description = stringResource(R.string.composer_attach_folder)

  if (!hasFolder) {
    Surface(
      shape = CircleShape,
      color = containerColor,
      contentColor = contentColor,
      modifier =
        Modifier.size(36.dp)
          .clip(CircleShape)
          .clickable(onClick = onClick)
          .semantics { contentDescription = description },
    ) {
      Box(contentAlignment = Alignment.Center) {
        KepikSymbol(
          glyph = KepikIcons.PLUS,
          contentDescription = null,
          size = 18.dp,
          tint = contentColor,
        )
      }
    }
    return
  }

  val normalizedPerm = permissionMode.trim().lowercase()
  val permDotColor =
    when (normalizedPerm) {
      "full_access",
      "full_auto" -> colors.error
      "ask" -> colors.tertiary
      else -> null
    }

  Surface(
    shape = CircleShape,
    color = containerColor,
    contentColor = contentColor,
    modifier =
      Modifier.height(36.dp)
        .clip(CircleShape)
        .clickable(onClick = onClick)
        .semantics { contentDescription = description },
  ) {
    Row(
      modifier = Modifier.padding(horizontal = 11.dp),
      verticalAlignment = Alignment.CenterVertically,
      horizontalArrangement = Arrangement.spacedBy(6.dp),
    ) {
      KepikSymbol(
        glyph = KepikIcons.PLUS,
        contentDescription = null,
        size = 18.dp,
        tint = contentColor,
      )
      Text(
        text = projectName(selectedFolder.orEmpty()),
        style = MaterialTheme.typography.labelLarge.copy(fontWeight = FontWeight.Medium),
        color = contentColor,
        maxLines = 1,
        overflow = TextOverflow.Ellipsis,
        modifier = Modifier.weight(1f, fill = false).widthIn(max = 118.dp),
      )
      if (permDotColor != null) {
        Box(
          modifier =
            Modifier.size(6.dp)
              .background(permDotColor, CircleShape)
        )
      }
    }
  }
}

@Composable
private fun ModelSelectorPill(
  model: String?,
  onClick: () -> Unit,
) {
  val colors = MaterialTheme.colorScheme
  val hasModel = !model.isNullOrBlank()
  val containerColor =
    if (hasModel) colors.surfaceContainerHigh else colors.primaryContainer
  val contentColor =
    if (hasModel) colors.onSurface else colors.onPrimaryContainer
  val label =
    if (hasModel) formatModelDisplayName(model)
    else stringResource(R.string.composer_choose_model)

  Surface(
    shape = CircleShape,
    color = containerColor,
    contentColor = contentColor,
    modifier =
      Modifier.height(36.dp)
        .clip(CircleShape)
        .clickable(onClick = onClick),
  ) {
    Row(
      modifier = Modifier.padding(horizontal = 10.dp),
      verticalAlignment = Alignment.CenterVertically,
      horizontalArrangement = Arrangement.spacedBy(6.dp),
    ) {
      ProviderMark(
        modelId = model,
        size = 16.dp,
      )
      Text(
        text = label,
        style = MaterialTheme.typography.labelLarge.copy(fontWeight = FontWeight.Medium),
        color = contentColor,
        maxLines = 1,
        overflow = TextOverflow.Ellipsis,
        modifier = Modifier.weight(1f, fill = false).widthIn(max = 136.dp),
      )
      KepikSymbol(
        glyph = KepikIcons.CARET_DOWN,
        contentDescription = null,
        size = 16.dp,
        tint = if (hasModel) colors.onSurfaceVariant else contentColor,
      )
    }
  }
}

@Composable
private fun ComposerActionButton(
  showStop: Boolean,
  showPlay: Boolean,
  enabled: Boolean,
  busy: Boolean,
  reducedMotion: Boolean,
  onClick: () -> Unit,
) {
  val colors = MaterialTheme.colorScheme
  val cornerRadius by
    animateDpAsState(
      targetValue = if (showStop) 12.dp else 20.dp,
      animationSpec = if (reducedMotion) snap() else KepikMotion.fastSpatial(),
      label = "composer-action-corner",
    )

  val containerColor =
    when {
      showStop -> colors.secondaryContainer
      enabled -> colors.primary
      else -> colors.surfaceContainerHighest
    }
  val contentColor =
    when {
      showStop -> colors.onSecondaryContainer
      enabled -> colors.onPrimary
      else -> colors.onSurfaceVariant.copy(alpha = 0.5f)
    }
  val description =
    when {
      showStop -> stringResource(R.string.session_stop)
      showPlay -> stringResource(R.string.session_resume_turn)
      else -> stringResource(R.string.session_send)
    }

  Surface(
    onClick = onClick,
    enabled = enabled,
    shape = RoundedCornerShape(cornerRadius),
    color = containerColor,
    contentColor = contentColor,
    modifier =
      Modifier.size(48.dp)
        .semantics { contentDescription = description },
  ) {
    Box(contentAlignment = Alignment.Center) {
      when {
        busy -> {
          CircularProgressIndicator(
            modifier = Modifier.size(18.dp),
            strokeWidth = 2.dp,
            color = contentColor,
          )
        }
        showStop -> {
          KepikSymbol(
            glyph = KepikIcons.STOP,
            contentDescription = null,
            size = 18.dp,
            tint = contentColor,
            filled = true,
          )
        }
        showPlay -> {
          RoundedPlayMark(
            color = contentColor,
            modifier = Modifier.size(18.dp),
          )
        }
        else -> {
          KepikSymbol(
            glyph = KepikIcons.ARROW_UP,
            contentDescription = null,
            size = 20.dp,
            tint = contentColor,
          )
        }
      }
    }
  }
}
