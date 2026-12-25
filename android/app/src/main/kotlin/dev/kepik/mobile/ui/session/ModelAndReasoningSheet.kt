package dev.kepik.mobile.ui.session

import androidx.compose.foundation.BorderStroke
import androidx.compose.foundation.clickable
import androidx.compose.foundation.layout.Arrangement
import androidx.compose.foundation.layout.Box
import androidx.compose.foundation.layout.Column
import androidx.compose.foundation.layout.ExperimentalLayoutApi
import androidx.compose.foundation.layout.FlowRow
import androidx.compose.foundation.layout.Row
import androidx.compose.foundation.layout.fillMaxWidth
import androidx.compose.foundation.layout.padding
import androidx.compose.foundation.layout.size
import androidx.compose.foundation.rememberScrollState
import androidx.compose.foundation.shape.RoundedCornerShape
import androidx.compose.foundation.text.BasicTextField
import androidx.compose.foundation.text.input.TextFieldLineLimits
import androidx.compose.foundation.text.input.rememberTextFieldState
import androidx.compose.foundation.text.input.setTextAndPlaceCursorAtEnd
import androidx.compose.foundation.verticalScroll
import androidx.compose.material3.BottomSheetDefaults
import androidx.compose.material3.CircularProgressIndicator
import androidx.compose.material3.ExperimentalMaterial3Api
import androidx.compose.material3.FilterChip
import androidx.compose.material3.HorizontalDivider
import androidx.compose.material3.Icon
import androidx.compose.material3.IconButton
import androidx.compose.material3.MaterialTheme
import androidx.compose.material3.ModalBottomSheet
import androidx.compose.material3.SegmentedButton
import androidx.compose.material3.SegmentedButtonDefaults
import androidx.compose.material3.SheetValue
import androidx.compose.material3.SingleChoiceSegmentedButtonRow
import androidx.compose.material3.Surface
import androidx.compose.material3.Text
import androidx.compose.material3.rememberBottomSheetState
import androidx.compose.runtime.Composable
import androidx.compose.runtime.LaunchedEffect
import androidx.compose.runtime.remember
import androidx.compose.ui.Alignment
import androidx.compose.ui.Modifier
import androidx.compose.ui.draw.clip
import androidx.compose.ui.graphics.SolidColor
import androidx.compose.ui.res.stringResource
import androidx.compose.ui.text.font.FontWeight
import androidx.compose.ui.text.style.TextOverflow
import androidx.compose.ui.unit.dp
import dev.kepik.mobile.R
import dev.kepik.mobile.data.ModelOption
import dev.kepik.mobile.ui.components.KepikGlyphs
import dev.kepik.mobile.ui.theme.KepikShapes
import dev.kepik.mobile.ui.theme.KepikTextStyles
import dev.kepik.mobile.ui.theme.KepikTheme

/**
 * Material 3 Expressive modal bottom sheet for switching the session's model (searchable),
 * reasoning effort, and permission mode.
 */
@OptIn(ExperimentalMaterial3Api::class, ExperimentalLayoutApi::class)
@Composable
fun ModelAndReasoningSheet(
  state: SessionUiState,
  onLoadModelsAndSettings: () -> Unit,
  onSelectModel: (String) -> Unit,
  onSelectReasoning: (String) -> Unit,
  onSelectPermissionMode: (String) -> Unit,
  onDismiss: () -> Unit,
  modifier: Modifier = Modifier,
) {
  val sheetState =
    rememberBottomSheetState(
      initialValue = SheetValue.Hidden,
      enabledValues = setOf(SheetValue.Hidden, SheetValue.Expanded),
    )
  val searchState = rememberTextFieldState()
  val query = searchState.text.toString()

  LaunchedEffect(Unit) { onLoadModelsAndSettings() }

  val colors = MaterialTheme.colorScheme
  val catalog = state.modelsCatalog
  val allModels = catalog?.models.orEmpty()
  val currentModel = catalog?.current?.takeIf { it.isNotBlank() } ?: state.transcript.model.orEmpty()
  val filteredModels =
    remember(allModels, query) {
      val needle = query.trim()
      if (needle.isEmpty()) allModels
      else {
        allModels.filter { option ->
          option.label.contains(needle, ignoreCase = true) ||
            option.id.contains(needle, ignoreCase = true) ||
            option.provider?.contains(needle, ignoreCase = true) == true
        }
      }
    }

  ModalBottomSheet(
    onDismissRequest = onDismiss,
    sheetState = sheetState,
    shape = KepikShapes.Sheet,
    containerColor = colors.surfaceContainerLow,
    dragHandle = { BottomSheetDefaults.DragHandle() },
    modifier = modifier,
  ) {
    Column(
      modifier =
        Modifier.fillMaxWidth()
          .verticalScroll(rememberScrollState())
          .padding(horizontal = 24.dp)
          .padding(bottom = 32.dp),
      verticalArrangement = Arrangement.spacedBy(18.dp),
    ) {
      Row(
        modifier = Modifier.fillMaxWidth(),
        verticalAlignment = Alignment.CenterVertically,
        horizontalArrangement = Arrangement.spacedBy(10.dp),
      ) {
        Text(
          text = stringResource(R.string.session_options_title),
          style = MaterialTheme.typography.headlineSmall,
          modifier = Modifier.weight(1f),
        )
        if (state.loadingModels || state.actionBusy) {
          CircularProgressIndicator(modifier = Modifier.size(18.dp), strokeWidth = 2.dp)
        }
        IconButton(onClick = onDismiss) {
          Icon(
            imageVector = KepikGlyphs.Close,
            contentDescription = stringResource(R.string.action_close),
            modifier = Modifier.size(20.dp),
          )
        }
      }

      // Section 1: Model picker
      SheetSectionHeader(stringResource(R.string.session_options_model))

      ModelSearchField(
        state = searchState,
      )

      when {
        state.loadingModels && allModels.isEmpty() -> {
          Text(
            text = localizedText("Loading models…", "Chargement des modèles…"),
            style = MaterialTheme.typography.bodyMedium,
            color = colors.onSurfaceVariant,
          )
        }
        filteredModels.isEmpty() -> {
          val fallbackLabel =
            currentModel.ifBlank { localizedText("No models available", "Aucun modèle disponible") }
          Text(
            text = fallbackLabel,
            style = MaterialTheme.typography.bodyMedium,
            color = colors.onSurfaceVariant,
          )
        }
        else -> {
          Column(verticalArrangement = Arrangement.spacedBy(3.dp)) {
            filteredModels.forEachIndexed { index, option ->
              ModelOptionRow(
                option = option,
                selected = option.id == currentModel,
                shape = KepikShapes.groupShape(index, filteredModels.size),
                enabled = state.connected && !state.actionBusy,
                onClick = { onSelectModel(option.id) },
              )
            }
          }
        }
      }

      // Section 2: Reasoning effort
      val reasoning = state.transcript.reasoning
      if (reasoning != null && (reasoning.supported || reasoning.levels.isNotEmpty())) {
        HorizontalDivider(color = KepikTheme.colors.hairline)
        SheetSectionHeader(stringResource(R.string.session_options_reasoning))

        val reasoningOptions =
          remember(reasoning.levels) {
            buildList {
              add("default")
              if ("off" !in reasoning.levels) add("off")
              addAll(reasoning.levels)
            }
          }
        val activeEffort =
          if (reasoning.override == "default" || reasoning.effort.isNullOrBlank()) "default"
          else reasoning.effort

        FlowRow(
          horizontalArrangement = Arrangement.spacedBy(8.dp),
          verticalArrangement = Arrangement.spacedBy(8.dp),
        ) {
          reasoningOptions.forEach { level ->
            val selected = activeEffort.equals(level, ignoreCase = true)
            FilterChip(
              selected = selected,
              onClick = { onSelectReasoning(level) },
              enabled = state.connected && !state.actionBusy,
              leadingIcon =
                if (selected) {
                  {
                    Icon(
                      imageVector = KepikGlyphs.Check,
                      contentDescription = null,
                      modifier = Modifier.size(16.dp),
                    )
                  }
                } else {
                  null
                },
              label = { Text(reasoningLevelLabel(level)) },
            )
          }
        }
      }

      // Section 3: Permissions mode
      HorizontalDivider(color = KepikTheme.colors.hairline)
      SheetSectionHeader(stringResource(R.string.session_options_permissions))

      val currentMode = state.transcript.permissions?.mode ?: "ask"
      val permissionModes =
        listOf(
          "ask" to localizedText("Ask", "Demander"),
          "auto" to localizedText("Auto", "Auto"),
          "full_access" to localizedText("Full access", "Accès total"),
        )
      SingleChoiceSegmentedButtonRow(modifier = Modifier.fillMaxWidth()) {
        permissionModes.forEachIndexed { index, (mode, label) ->
          SegmentedButton(
            selected = currentMode == mode,
            onClick = { onSelectPermissionMode(mode) },
            enabled = state.connected && !state.actionBusy,
            shape = SegmentedButtonDefaults.itemShape(index = index, count = permissionModes.size),
            label = {
              Text(
                text = label,
                maxLines = 1,
                overflow = TextOverflow.Ellipsis,
              )
            },
          )
        }
      }
    }
  }
}

@Composable
private fun SheetSectionHeader(title: String) {
  Text(
    text = title,
    style = MaterialTheme.typography.labelLarge.copy(fontWeight = FontWeight.SemiBold),
    color = MaterialTheme.colorScheme.primary,
  )
}

@Composable
private fun ModelSearchField(
  state: androidx.compose.foundation.text.input.TextFieldState,
) {
  val colors = MaterialTheme.colorScheme
  Surface(
    shape = RoundedCornerShape(18.dp),
    color = colors.surfaceContainerHigh,
    border = BorderStroke(1.dp, KepikTheme.colors.hairline),
    modifier = Modifier.fillMaxWidth(),
  ) {
    Row(
      modifier = Modifier.fillMaxWidth().padding(horizontal = 12.dp, vertical = 10.dp),
      verticalAlignment = Alignment.CenterVertically,
      horizontalArrangement = Arrangement.spacedBy(8.dp),
    ) {
      Icon(
        imageVector = KepikGlyphs.Search,
        contentDescription = stringResource(R.string.action_search),
        tint = colors.onSurfaceVariant,
        modifier = Modifier.size(18.dp),
      )
      BasicTextField(
        state = state,
        lineLimits = TextFieldLineLimits.SingleLine,
        textStyle = MaterialTheme.typography.bodyMedium.copy(color = colors.onSurface),
        cursorBrush = SolidColor(colors.primary),
        modifier = Modifier.weight(1f),
        decorator = { innerTextField ->
          Box(contentAlignment = Alignment.CenterStart) {
            if (state.text.isEmpty()) {
              Text(
                text = localizedText("Search models…", "Rechercher un modèle…"),
                style = MaterialTheme.typography.bodyMedium,
                color = colors.onSurfaceVariant.copy(alpha = 0.72f),
              )
            }
            innerTextField()
          }
        },
      )
      if (state.text.isNotEmpty()) {
        Icon(
          imageVector = KepikGlyphs.Close,
          contentDescription = stringResource(R.string.action_clear),
          tint = colors.onSurfaceVariant,
          modifier = Modifier.size(18.dp).clickable { state.setTextAndPlaceCursorAtEnd("") },
        )
      }
    }
  }
}

@Composable
private fun ModelOptionRow(
  option: ModelOption,
  selected: Boolean,
  shape: androidx.compose.ui.graphics.Shape,
  enabled: Boolean,
  onClick: () -> Unit,
) {
  val colors = MaterialTheme.colorScheme
  Surface(
    shape = shape,
    color = if (selected) colors.secondaryContainer else colors.surfaceContainerHigh,
    contentColor = if (selected) colors.onSecondaryContainer else colors.onSurface,
    modifier =
      Modifier.fillMaxWidth()
        .clip(shape)
        .clickable(enabled = enabled, onClick = onClick),
  ) {
    Row(
      modifier = Modifier.fillMaxWidth().padding(horizontal = 14.dp, vertical = 12.dp),
      verticalAlignment = Alignment.CenterVertically,
      horizontalArrangement = Arrangement.spacedBy(10.dp),
    ) {
      Column(
        modifier = Modifier.weight(1f),
        verticalArrangement = Arrangement.spacedBy(2.dp),
      ) {
        Text(
          text = option.label,
          style = MaterialTheme.typography.bodyLarge.copy(
            fontWeight = if (selected) FontWeight.SemiBold else FontWeight.Normal,
          ),
          maxLines = 1,
          overflow = TextOverflow.Ellipsis,
        )
        val meta =
          listOfNotNull(
            option.provider?.takeIf { it.isNotBlank() },
            option.contextLength?.let(::formatContextLength),
          ).joinToString(" · ")
        if (meta.isNotEmpty()) {
          Text(
            text = meta,
            style = KepikTextStyles.Mono,
            color =
              if (selected) colors.onSecondaryContainer.copy(alpha = 0.8f)
              else colors.onSurfaceVariant,
            maxLines = 1,
          )
        }
      }

      if (selected) {
        Icon(
          imageVector = KepikGlyphs.Check,
          contentDescription = null,
          tint = colors.primary,
          modifier = Modifier.size(20.dp),
        )
      }
    }
  }
}

private fun formatContextLength(tokens: Long): String =
  when {
    tokens >= 1_000_000L -> "${tokens / 1_000_000L}M ctx"
    tokens >= 1_000L -> "${tokens / 1_000L}k ctx"
    else -> "$tokens ctx"
  }

@Composable
private fun reasoningLevelLabel(level: String): String =
  when (level.trim().lowercase()) {
    "default" -> localizedText("Default", "Par défaut")
    "off" -> localizedText("Off", "Désactivé")
    "low" -> stringResource(R.string.reasoning_low)
    "medium" -> stringResource(R.string.reasoning_medium)
    "high" -> stringResource(R.string.reasoning_high)
    "max" -> stringResource(R.string.reasoning_max)
    else -> level.replaceFirstChar { it.uppercase() }
  }
