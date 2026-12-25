package dev.kepik.mobile.ui.workspace

import androidx.compose.animation.animateColorAsState
import androidx.compose.animation.core.animateDpAsState
import androidx.compose.animation.core.snap
import androidx.compose.foundation.BorderStroke
import androidx.compose.foundation.background
import androidx.compose.foundation.clickable
import androidx.compose.foundation.layout.Arrangement
import androidx.compose.foundation.layout.Box
import androidx.compose.foundation.layout.Column
import androidx.compose.foundation.layout.Row
import androidx.compose.foundation.layout.Spacer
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
import dev.kepik.mobile.ui.components.KepikIcons
import dev.kepik.mobile.ui.components.KepikSymbol
import dev.kepik.mobile.ui.components.ProviderMark
import dev.kepik.mobile.ui.components.RoundedPlayMark
import dev.kepik.mobile.ui.components.formatModelDisplayName
import dev.kepik.mobile.ui.sessions.projectName
import dev.kepik.mobile.ui.theme.KepikMotion

/**
 * Floating unified composer pill inspired by Kepik Desktop and flagship mobile AI chats:
 * borderless multiline editor above a compact action row with workspace/permissions pill,
 * model pill, and a morphing send/stop button.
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
) {
  val colors = MaterialTheme.colorScheme
  var focused by remember { mutableStateOf(false) }

  val borderColor by
    animateColorAsState(
      targetValue =
        if (focused) colors.primary
        else colors.outlineVariant.copy(alpha = 0.7f),
      animationSpec = if (reducedMotion) snap() else KepikMotion.fastEffects(),
      label = "composer-border-color",
    )
  val borderWidth = if (focused) 1.5.dp else 1.dp

  val hasFolder = !selectedFolder.isNullOrBlank()
  val showStop = running && draft.isBlank()
  val canSend = connected && !sending && !loading && draft.isNotBlank()

  Surface(
    shape = RoundedCornerShape(26.dp),
    color = colors.surfaceContainerLow,
    contentColor = colors.onSurface,
    border = BorderStroke(borderWidth, borderColor),
    modifier = modifier.fillMaxWidth(),
  ) {
    Column(modifier = Modifier.fillMaxWidth()) {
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
        FolderAndPermissionsPill(
          selectedFolder = selectedFolder,
          hasFolder = hasFolder,
          permissionMode = permissionMode,
          onClick = onOpenPlusSheet,
        )

        ModelSelectorPill(
          model = selectedModel,
          onClick = onOpenModelSheet,
        )

        Spacer(modifier = Modifier.weight(1f))

        ComposerActionButton(
          showStop = showStop,
          canSend = canSend,
          sending = sending,
          interrupting = interrupting,
          connected = connected,
          reducedMotion = reducedMotion,
          onSend = onSend,
          onStop = onStop,
        )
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
      modifier = Modifier.padding(horizontal = if (hasFolder) 11.dp else 10.dp),
      verticalAlignment = Alignment.CenterVertically,
      horizontalArrangement = Arrangement.spacedBy(6.dp),
    ) {
      KepikSymbol(
        glyph = KepikIcons.PLUS,
        contentDescription = null,
        size = 18.dp,
        tint = contentColor,
      )
      if (hasFolder) {
        Text(
          text = projectName(selectedFolder.orEmpty()),
          style = MaterialTheme.typography.labelLarge.copy(fontWeight = FontWeight.Medium),
          color = contentColor,
          maxLines = 1,
          overflow = TextOverflow.Ellipsis,
          modifier = Modifier.widthIn(max = 118.dp),
        )
      }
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
        modifier = Modifier.widthIn(max = 136.dp),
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
  canSend: Boolean,
  sending: Boolean,
  interrupting: Boolean,
  connected: Boolean,
  reducedMotion: Boolean,
  onSend: () -> Unit,
  onStop: () -> Unit,
) {
  val colors = MaterialTheme.colorScheme
  val cornerRadius by
    animateDpAsState(
      targetValue = if (showStop) 12.dp else 20.dp,
      animationSpec = if (reducedMotion) snap() else KepikMotion.fastSpatial(),
      label = "composer-action-corner",
    )

  val enabled =
    if (showStop) connected && !interrupting
    else canSend

  val containerColor =
    when {
      showStop -> colors.secondaryContainer
      canSend -> colors.primary
      else -> colors.surfaceContainerHighest
    }
  val contentColor =
    when {
      showStop -> colors.onSecondaryContainer
      canSend -> colors.onPrimary
      else -> colors.onSurfaceVariant.copy(alpha = 0.5f)
    }
  val description =
    if (showStop) stringResource(R.string.session_stop)
    else stringResource(R.string.session_send)

  Surface(
    onClick = { if (showStop) onStop() else onSend() },
    enabled = enabled,
    shape = RoundedCornerShape(cornerRadius),
    color = containerColor,
    contentColor = contentColor,
    modifier =
      Modifier.size(40.dp)
        .semantics { contentDescription = description },
  ) {
    Box(contentAlignment = Alignment.Center) {
      when {
        (showStop && interrupting) || (!showStop && sending) -> {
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
        else -> {
          RoundedPlayMark(
            color = contentColor,
            modifier = Modifier.size(18.dp),
          )
        }
      }
    }
  }
}
