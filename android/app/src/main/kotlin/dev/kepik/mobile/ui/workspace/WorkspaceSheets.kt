package dev.kepik.mobile.ui.workspace

import androidx.compose.animation.animateColorAsState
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
import androidx.compose.foundation.rememberScrollState
import androidx.compose.foundation.shape.CircleShape
import androidx.compose.foundation.shape.RoundedCornerShape
import androidx.compose.foundation.text.BasicTextField
import androidx.compose.foundation.verticalScroll
import androidx.compose.material3.BottomSheetDefaults
import androidx.compose.material3.CircularProgressIndicator
import androidx.compose.material3.ExperimentalMaterial3Api
import androidx.compose.material3.FilledTonalIconButton
import androidx.compose.material3.HorizontalDivider
import androidx.compose.material3.LinearProgressIndicator
import androidx.compose.material3.MaterialTheme
import androidx.compose.material3.ModalBottomSheet
import androidx.compose.material3.OutlinedTextField
import androidx.compose.material3.SheetValue
import androidx.compose.material3.Surface
import androidx.compose.material3.Text
import androidx.compose.material3.rememberBottomSheetState
import androidx.compose.runtime.Composable
import androidx.compose.runtime.getValue
import androidx.compose.runtime.mutableStateOf
import androidx.compose.runtime.remember
import androidx.compose.runtime.saveable.rememberSaveable
import androidx.compose.runtime.setValue
import androidx.compose.ui.Alignment
import androidx.compose.ui.Modifier
import androidx.compose.ui.draw.clip
import androidx.compose.ui.graphics.SolidColor
import androidx.compose.ui.res.stringResource
import androidx.compose.ui.text.font.FontWeight
import androidx.compose.ui.text.style.TextOverflow
import androidx.compose.ui.unit.dp
import dev.kepik.mobile.R
import dev.kepik.mobile.data.ContextUsageState
import dev.kepik.mobile.data.ModelOption
import dev.kepik.mobile.data.ModelsCatalog
import dev.kepik.mobile.data.ReasoningState
import dev.kepik.mobile.ui.components.KepikIcons
import dev.kepik.mobile.ui.components.KepikSymbol
import dev.kepik.mobile.ui.components.ProviderMark
import dev.kepik.mobile.ui.components.formatModelDisplayName
import dev.kepik.mobile.ui.session.TranscriptItem
import dev.kepik.mobile.ui.sessions.compactPath
import dev.kepik.mobile.ui.sessions.projectName
import dev.kepik.mobile.ui.theme.KepikMotion
import dev.kepik.mobile.ui.theme.KepikShapes
import dev.kepik.mobile.ui.theme.KepikTextStyles
import dev.kepik.mobile.ui.theme.KepikTheme
import java.util.Locale
import kotlin.math.roundToInt

// ---------------------------------------------------------------------------
// 1. Workspace & Permissions Sheet
// ---------------------------------------------------------------------------

@OptIn(ExperimentalMaterial3Api::class)
@Composable
fun WorkspacePlusSheet(
  selectedFolder: String?,
  knownProjects: List<String>,
  permissionMode: String,
  onSelectFolder: (String) -> Unit,
  onSelectPermissionMode: (String) -> Unit,
  onDismiss: () -> Unit,
  modifier: Modifier = Modifier,
  canChangeFolder: Boolean = true,
  contextUsage: ContextUsageState? = null,
  sessionId: String? = null,
  connected: Boolean = true,
  busy: Boolean = false,
  onCopySessionId: (() -> Unit)? = null,
) {
  val sheetState =
    rememberBottomSheetState(
      initialValue = SheetValue.Hidden,
      enabledValues = setOf(SheetValue.Hidden, SheetValue.Expanded),
    )

  ModalBottomSheet(
    onDismissRequest = onDismiss,
    sheetState = sheetState,
    shape = KepikShapes.Sheet,
    containerColor = MaterialTheme.colorScheme.surfaceContainerLow,
    dragHandle = { BottomSheetDefaults.DragHandle() },
    modifier = modifier,
  ) {
    WorkspacePlusSheetContent(
      selectedFolder = selectedFolder,
      knownProjects = knownProjects,
      permissionMode = permissionMode,
      canChangeFolder = canChangeFolder,
      contextUsage = contextUsage,
      sessionId = sessionId,
      connected = connected,
      busy = busy,
      onSelectFolder = { path ->
        onSelectFolder(path)
        onDismiss()
      },
      onSelectPermissionMode = onSelectPermissionMode,
      onCopySessionId =
        onCopySessionId?.let { copy ->
          {
            copy()
            onDismiss()
          }
        },
    )
  }
}

@Composable
fun WorkspacePlusSheetContent(
  selectedFolder: String?,
  knownProjects: List<String>,
  permissionMode: String,
  onSelectFolder: (String) -> Unit,
  onSelectPermissionMode: (String) -> Unit,
  modifier: Modifier = Modifier,
  canChangeFolder: Boolean = true,
  contextUsage: ContextUsageState? = null,
  sessionId: String? = null,
  connected: Boolean = true,
  busy: Boolean = false,
  onCopySessionId: (() -> Unit)? = null,
) {
  val colors = MaterialTheme.colorScheme
  var customFolder by rememberSaveable(selectedFolder) { mutableStateOf("") }

  Column(
    modifier =
      modifier
        .fillMaxWidth()
        .verticalScroll(rememberScrollState())
        .padding(horizontal = 24.dp)
        .padding(top = 8.dp, bottom = 32.dp),
    verticalArrangement = Arrangement.spacedBy(20.dp),
  ) {
    // Workspace Folder section
    Column(verticalArrangement = Arrangement.spacedBy(10.dp)) {
      Text(
        text = stringResource(R.string.sheet_workspace_title),
        style = MaterialTheme.typography.titleSmall.copy(fontWeight = FontWeight.SemiBold),
        color = colors.primary,
      )

      val projects =
        remember(selectedFolder, knownProjects) {
          buildList {
            selectedFolder?.takeIf { it.isNotBlank() }?.let { add(it) }
            knownProjects.forEach { if (it.isNotBlank() && it !in this) add(it) }
          }
        }

      if (projects.isNotEmpty()) {
        Column(verticalArrangement = Arrangement.spacedBy(2.dp)) {
          projects.forEachIndexed { index, cwd ->
            val selected = cwd == selectedFolder
            val shape = segmentedRowShape(index, projects.size)
            Surface(
              shape = shape,
              color = if (selected) colors.secondaryContainer else colors.surfaceContainerHigh,
              contentColor = if (selected) colors.onSecondaryContainer else colors.onSurface,
              modifier =
                Modifier.fillMaxWidth()
                  .clip(shape)
                  .clickable(enabled = canChangeFolder) { onSelectFolder(cwd) },
            ) {
              Row(
                modifier = Modifier.fillMaxWidth().padding(horizontal = 14.dp, vertical = 12.dp),
                verticalAlignment = Alignment.CenterVertically,
                horizontalArrangement = Arrangement.spacedBy(12.dp),
              ) {
                KepikSymbol(
                  glyph = if (selected) KepikIcons.FOLDER_OPEN else KepikIcons.FOLDER,
                  contentDescription = null,
                  size = 20.dp,
                  tint = if (selected) colors.primary else colors.onSurfaceVariant,
                )
                Column(
                  modifier = Modifier.weight(1f),
                  verticalArrangement = Arrangement.spacedBy(2.dp),
                ) {
                  Text(
                    text = projectName(cwd),
                    style = MaterialTheme.typography.bodyLarge.copy(
                      fontWeight = if (selected) FontWeight.SemiBold else FontWeight.Medium,
                    ),
                    maxLines = 1,
                    overflow = TextOverflow.Ellipsis,
                  )
                  Text(
                    text = compactPath(cwd),
                    style = MaterialTheme.typography.bodySmall,
                    color =
                      if (selected) colors.onSecondaryContainer.copy(alpha = 0.78f)
                      else colors.onSurfaceVariant,
                    maxLines = 1,
                    overflow = TextOverflow.Ellipsis,
                  )
                }
                if (selected) {
                  KepikSymbol(
                    glyph = KepikIcons.CHECK,
                    contentDescription = null,
                    size = 18.dp,
                    tint = colors.primary,
                  )
                }
              }
            }
          }
        }
      }

      if (canChangeFolder) {
        Row(
          modifier = Modifier.fillMaxWidth(),
          verticalAlignment = Alignment.CenterVertically,
          horizontalArrangement = Arrangement.spacedBy(8.dp),
        ) {
          OutlinedTextField(
            value = customFolder,
            onValueChange = { customFolder = it },
            placeholder = {
              Text(
                text = stringResource(R.string.sheet_workspace_custom_placeholder),
                maxLines = 1,
                overflow = TextOverflow.Ellipsis,
              )
            },
            singleLine = true,
            shape = RoundedCornerShape(16.dp),
            modifier = Modifier.weight(1f),
          )
          FilledTonalIconButton(
            onClick = { onSelectFolder(customFolder.trim()) },
            enabled = customFolder.isNotBlank(),
            modifier = Modifier.size(48.dp),
          ) {
            KepikSymbol(
              glyph = KepikIcons.ARROW_FORWARD,
              contentDescription = stringResource(R.string.sheet_workspace_apply),
              size = 20.dp,
            )
          }
        }
      }
    }

    HorizontalDivider(color = KepikTheme.colors.hairline)

    // Permissions 3-way animated M3E segmented selector
    Column(verticalArrangement = Arrangement.spacedBy(10.dp)) {
      Text(
        text = stringResource(R.string.sheet_permissions_title),
        style = MaterialTheme.typography.titleSmall.copy(fontWeight = FontWeight.SemiBold),
        color = colors.primary,
      )

      val normalizedMode = normalizePermissionMode(permissionMode)
      val modes =
        listOf(
          "ask" to stringResource(R.string.permission_mode_ask),
          "auto" to stringResource(R.string.permission_mode_auto),
          "full_access" to stringResource(R.string.permission_mode_full),
        )

      Surface(
        shape = RoundedCornerShape(18.dp),
        color = colors.surfaceContainerHigh,
        modifier = Modifier.fillMaxWidth(),
      ) {
        Row(
          modifier = Modifier.fillMaxWidth().padding(4.dp),
          horizontalArrangement = Arrangement.spacedBy(4.dp),
        ) {
          modes.forEach { (mode, label) ->
            val selected = normalizedMode == mode
            val pillColor by
              animateColorAsState(
                targetValue =
                  when {
                    !selected -> colors.surfaceContainerHigh
                    mode == "full_access" -> colors.errorContainer
                    else -> colors.secondaryContainer
                  },
                animationSpec = KepikMotion.fastEffects(),
                label = "perm-pill-bg-$mode",
              )
            val textColor by
              animateColorAsState(
                targetValue =
                  when {
                    !selected -> colors.onSurfaceVariant
                    mode == "full_access" -> colors.onErrorContainer
                    else -> colors.onSecondaryContainer
                  },
                animationSpec = KepikMotion.fastEffects(),
                label = "perm-pill-fg-$mode",
              )

            Box(
              modifier =
                Modifier.weight(1f)
                  .height(40.dp)
                  .clip(RoundedCornerShape(14.dp))
                  .background(pillColor)
                  .clickable(enabled = connected && !busy) { onSelectPermissionMode(mode) },
              contentAlignment = Alignment.Center,
            ) {
              Text(
                text = label,
                style = MaterialTheme.typography.labelLarge.copy(
                  fontWeight = if (selected) FontWeight.SemiBold else FontWeight.Medium,
                ),
                color = textColor,
                maxLines = 1,
                overflow = TextOverflow.Ellipsis,
              )
            }
          }
        }
      }

      val modeDesc =
        when (normalizedMode) {
          "auto" -> stringResource(R.string.permission_mode_auto_desc)
          "full_access" -> stringResource(R.string.permission_mode_full_desc)
          else -> stringResource(R.string.permission_mode_ask_desc)
        }
      Text(
        text = modeDesc,
        style = MaterialTheme.typography.bodySmall,
        color = colors.onSurfaceVariant,
      )
    }

    // Optional active session info (context bar + copy ID)
    if (contextUsage != null || (sessionId != null && onCopySessionId != null)) {
      HorizontalDivider(color = KepikTheme.colors.hairline)

      Column(verticalArrangement = Arrangement.spacedBy(10.dp)) {
        contextUsage?.let { ctx ->
          val pctNormalized =
            ctx.percent?.let { p -> if (p <= 1f) p else p / 100f }?.coerceIn(0f, 1f)
          val pctText = pctNormalized?.let { String.format(Locale.ROOT, "%.1f%%", it * 100f) }
          val tokensText =
            if (ctx.usedTokens != null && ctx.contextWindow != null) {
              "${formatTokenCount(ctx.usedTokens)} / ${formatTokenCount(ctx.contextWindow)}"
            } else {
              null
            }
          val summary =
            listOfNotNull(
              stringResource(R.string.context_usage_label),
              pctText,
              tokensText,
            ).joinToString(" · ")

          Column(verticalArrangement = Arrangement.spacedBy(6.dp)) {
            Text(
              text = summary,
              style = MaterialTheme.typography.bodySmall,
              color = colors.onSurfaceVariant,
            )
            if (pctNormalized != null) {
              LinearProgressIndicator(
                progress = { pctNormalized },
                modifier = Modifier.fillMaxWidth().height(6.dp).clip(CircleShape),
                color =
                  when {
                    pctNormalized >= 0.92f -> colors.error
                    pctNormalized >= 0.80f -> KepikTheme.colors.warning
                    else -> colors.primary
                  },
                trackColor = colors.surfaceContainerHighest,
              )
            }
          }
        }

        if (sessionId != null && onCopySessionId != null) {
          Surface(
            shape = RoundedCornerShape(14.dp),
            color = colors.surfaceContainerHigh,
            modifier =
              Modifier.fillMaxWidth()
                .clip(RoundedCornerShape(14.dp))
                .clickable(onClick = onCopySessionId),
          ) {
            Row(
              modifier = Modifier.fillMaxWidth().padding(horizontal = 14.dp, vertical = 12.dp),
              verticalAlignment = Alignment.CenterVertically,
              horizontalArrangement = Arrangement.spacedBy(10.dp),
            ) {
              KepikSymbol(
                glyph = KepikIcons.COPY,
                contentDescription = null,
                size = 18.dp,
                tint = colors.onSurfaceVariant,
              )
              Text(
                text = stringResource(R.string.session_copy_id),
                style = MaterialTheme.typography.bodyMedium,
                modifier = Modifier.weight(1f),
              )
              Text(
                text = sessionId.take(12),
                style = KepikTextStyles.Mono,
                color = colors.onSurfaceVariant,
                maxLines = 1,
              )
            }
          }
        }
      }
    }
  }
}

// ---------------------------------------------------------------------------
// 2. Model & Reasoning Sheet
// ---------------------------------------------------------------------------

@OptIn(ExperimentalMaterial3Api::class)
@Composable
fun ModelReasoningSheet(
  currentModel: String?,
  modelsCatalog: ModelsCatalog?,
  loadingModels: Boolean,
  reasoning: ReasoningState?,
  connected: Boolean,
  busy: Boolean,
  onSelectModel: (String) -> Unit,
  onSelectReasoning: (String) -> Unit,
  onDismiss: () -> Unit,
  modifier: Modifier = Modifier,
) {
  val sheetState =
    rememberBottomSheetState(
      initialValue = SheetValue.Hidden,
      enabledValues = setOf(SheetValue.Hidden, SheetValue.Expanded),
    )

  ModalBottomSheet(
    onDismissRequest = onDismiss,
    sheetState = sheetState,
    shape = KepikShapes.Sheet,
    containerColor = MaterialTheme.colorScheme.surfaceContainerLow,
    dragHandle = { BottomSheetDefaults.DragHandle() },
    modifier = modifier,
  ) {
    ModelReasoningSheetContent(
      currentModel = currentModel,
      modelsCatalog = modelsCatalog,
      loadingModels = loadingModels,
      reasoning = reasoning,
      connected = connected,
      busy = busy,
      onSelectModel = { modelId ->
        onSelectModel(modelId)
        onDismiss()
      },
      onSelectReasoning = onSelectReasoning,
    )
  }
}

@Composable
fun ModelReasoningSheetContent(
  currentModel: String?,
  modelsCatalog: ModelsCatalog?,
  loadingModels: Boolean,
  reasoning: ReasoningState?,
  connected: Boolean,
  busy: Boolean,
  onSelectModel: (String) -> Unit,
  onSelectReasoning: (String) -> Unit,
  modifier: Modifier = Modifier,
) {
  val colors = MaterialTheme.colorScheme
  val allModels = modelsCatalog?.models.orEmpty()
  val activeModel =
    modelsCatalog?.current?.takeIf { it.isNotBlank() } ?: currentModel.orEmpty()
  var query by rememberSaveable { mutableStateOf("") }

  val filteredModels =
    remember(allModels, query) {
      val needle = query.trim()
      if (needle.isEmpty()) allModels
      else {
        allModels.filter { option ->
          option.label.contains(needle, ignoreCase = true) ||
            option.id.contains(needle, ignoreCase = true) ||
            option.provider?.contains(needle, ignoreCase = true) == true ||
            formatModelDisplayName(option.id, option.label).contains(needle, ignoreCase = true)
        }
      }
    }

  Column(
    modifier =
      modifier
        .fillMaxWidth()
        .verticalScroll(rememberScrollState())
        .padding(horizontal = 24.dp)
        .padding(top = 8.dp, bottom = 32.dp),
    verticalArrangement = Arrangement.spacedBy(18.dp),
  ) {
    Row(
      modifier = Modifier.fillMaxWidth(),
      verticalAlignment = Alignment.CenterVertically,
      horizontalArrangement = Arrangement.spacedBy(10.dp),
    ) {
      Text(
        text = stringResource(R.string.session_options_model),
        style = MaterialTheme.typography.titleLarge,
        modifier = Modifier.weight(1f),
      )
      if (loadingModels || busy) {
        CircularProgressIndicator(modifier = Modifier.size(18.dp), strokeWidth = 2.dp)
      }
    }

    if (allModels.size > 6) {
      Surface(
        shape = CircleShape,
        color = colors.surfaceContainerHigh,
        modifier = Modifier.fillMaxWidth(),
      ) {
        Row(
          modifier = Modifier.fillMaxWidth().padding(horizontal = 14.dp, vertical = 10.dp),
          verticalAlignment = Alignment.CenterVertically,
          horizontalArrangement = Arrangement.spacedBy(8.dp),
        ) {
          KepikSymbol(
            glyph = KepikIcons.SEARCH,
            contentDescription = stringResource(R.string.action_search),
            size = 18.dp,
            tint = colors.onSurfaceVariant,
          )
          @Suppress("DEPRECATION")
          BasicTextField(
            value = query,
            onValueChange = { query = it },
            singleLine = true,
            textStyle = MaterialTheme.typography.bodyMedium.copy(color = colors.onSurface),
            cursorBrush = SolidColor(colors.primary),
            modifier = Modifier.weight(1f),
            decorationBox = { innerTextField ->
              Box(contentAlignment = Alignment.CenterStart) {
                if (query.isEmpty()) {
                  Text(
                    text = workspaceLocalizedText("Search models…", "Rechercher un modèle…"),
                    style = MaterialTheme.typography.bodyMedium,
                    color = colors.onSurfaceVariant.copy(alpha = 0.72f),
                  )
                }
                innerTextField()
              }
            },
          )
          if (query.isNotEmpty()) {
            KepikSymbol(
              glyph = KepikIcons.X,
              contentDescription = stringResource(R.string.action_clear),
              size = 18.dp,
              tint = colors.onSurfaceVariant,
              modifier = Modifier.clickable { query = "" },
            )
          }
        }
      }
    }

    when {
      loadingModels && allModels.isEmpty() -> {
        Text(
          text = workspaceLocalizedText("Loading models…", "Chargement des modèles…"),
          style = MaterialTheme.typography.bodyMedium,
          color = colors.onSurfaceVariant,
        )
      }
      filteredModels.isEmpty() -> {
        Text(
          text =
            activeModel.ifBlank {
              workspaceLocalizedText("No models available", "Aucun modèle disponible")
            },
          style = MaterialTheme.typography.bodyMedium,
          color = colors.onSurfaceVariant,
        )
      }
      else -> {
        Column(verticalArrangement = Arrangement.spacedBy(2.dp)) {
          filteredModels.forEachIndexed { index, option ->
            ModelSheetRow(
              option = option,
              selected = option.id == activeModel,
              shape = segmentedRowShape(index, filteredModels.size),
              enabled = connected && !busy,
              onClick = { onSelectModel(option.id) },
            )
          }
        }
      }
    }

    if (reasoning != null && (reasoning.supported || reasoning.levels.isNotEmpty())) {
      HorizontalDivider(color = KepikTheme.colors.hairline)

      Column(verticalArrangement = Arrangement.spacedBy(10.dp)) {
        Text(
          text = stringResource(R.string.session_options_reasoning),
          style = MaterialTheme.typography.titleSmall.copy(fontWeight = FontWeight.SemiBold),
          color = colors.primary,
        )

        val levels =
          remember(reasoning.levels) {
            buildList {
              add("default")
              reasoning.levels.forEach { level ->
                if (!level.equals("default", ignoreCase = true) && !level.equals("off", ignoreCase = true)) {
                  add(level)
                }
              }
            }
          }
        val activeEffort =
          reasoning.effort?.takeIf {
            it.isNotBlank() && !it.equals("default", ignoreCase = true)
          } ?: "default"

        Surface(
          shape = RoundedCornerShape(18.dp),
          color = colors.surfaceContainerHigh,
          modifier = Modifier.fillMaxWidth(),
        ) {
          Row(
            modifier = Modifier.fillMaxWidth().padding(4.dp),
            horizontalArrangement = Arrangement.spacedBy(4.dp),
          ) {
            levels.forEach { level ->
              val selected = activeEffort.equals(level, ignoreCase = true)
              val pillColor by
                animateColorAsState(
                  targetValue = if (selected) colors.secondaryContainer else colors.surfaceContainerHigh,
                  animationSpec = KepikMotion.fastEffects(),
                  label = "reasoning-bg-$level",
                )
              val textColor by
                animateColorAsState(
                  targetValue = if (selected) colors.onSecondaryContainer else colors.onSurfaceVariant,
                  animationSpec = KepikMotion.fastEffects(),
                  label = "reasoning-fg-$level",
                )
              Box(
                modifier =
                  Modifier.weight(1f)
                    .height(38.dp)
                    .clip(RoundedCornerShape(14.dp))
                    .background(pillColor)
                    .clickable(enabled = connected && !busy) { onSelectReasoning(level) },
                contentAlignment = Alignment.Center,
              ) {
                Text(
                  text = reasoningOptionLabel(level),
                  style = MaterialTheme.typography.labelMedium.copy(
                    fontWeight = if (selected) FontWeight.SemiBold else FontWeight.Medium,
                  ),
                  color = textColor,
                  maxLines = 1,
                  overflow = TextOverflow.Ellipsis,
                )
              }
            }
          }
        }
      }
    }
  }
}

@Composable
private fun ModelSheetRow(
  option: ModelOption,
  selected: Boolean,
  shape: RoundedCornerShape,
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
      horizontalArrangement = Arrangement.spacedBy(12.dp),
    ) {
      ProviderMark(
        modelId = option.id,
        provider = option.provider,
        size = 22.dp,
      )
      Text(
        text = formatModelDisplayName(option.id, option.label),
        style = MaterialTheme.typography.bodyLarge.copy(
          fontWeight = if (selected) FontWeight.SemiBold else FontWeight.Normal,
        ),
        maxLines = 1,
        overflow = TextOverflow.Ellipsis,
        modifier = Modifier.weight(1f),
      )
      option.contextLength?.let { ctx ->
        Text(
          text = formatTokenCount(ctx),
          style = KepikTextStyles.Mono,
          color =
            if (selected) colors.onSecondaryContainer.copy(alpha = 0.78f)
            else colors.onSurfaceVariant,
          maxLines = 1,
        )
      }
      if (selected) {
        KepikSymbol(
          glyph = KepikIcons.CHECK,
          contentDescription = null,
          size = 20.dp,
          tint = colors.primary,
        )
      }
    }
  }
}

// ---------------------------------------------------------------------------
// 3. Message Actions Sheet
// ---------------------------------------------------------------------------

sealed interface MessageActionTarget {
  data class UserMessage(val item: TranscriptItem.User) : MessageActionTarget
  data class AssistantMessage(val item: TranscriptItem.Assistant) : MessageActionTarget
}

@OptIn(ExperimentalMaterial3Api::class)
@Composable
fun MessageActionsSheet(
  target: MessageActionTarget,
  connected: Boolean,
  actionBusy: Boolean,
  onCopy: (String) -> Unit,
  onEditTurn: (String, String) -> Unit,
  onForkTurn: (String) -> Unit,
  onOverrideRefusal: (String?) -> Unit,
  onDismiss: () -> Unit,
  modifier: Modifier = Modifier,
) {
  val sheetState =
    rememberBottomSheetState(
      initialValue = SheetValue.Hidden,
      enabledValues = setOf(SheetValue.Hidden, SheetValue.Expanded),
    )

  ModalBottomSheet(
    onDismissRequest = onDismiss,
    sheetState = sheetState,
    shape = KepikShapes.Sheet,
    containerColor = MaterialTheme.colorScheme.surfaceContainerLow,
    dragHandle = { BottomSheetDefaults.DragHandle() },
    modifier = modifier,
  ) {
    MessageActionsSheetContent(
      target = target,
      connected = connected,
      actionBusy = actionBusy,
      onCopy = { text ->
        onCopy(text)
        onDismiss()
      },
      onEditTurn = { turnId, currentText ->
        onDismiss()
        onEditTurn(turnId, currentText)
      },
      onForkTurn = { turnId ->
        onDismiss()
        onForkTurn(turnId)
      },
      onOverrideRefusal = { turnId ->
        onDismiss()
        onOverrideRefusal(turnId)
      },
    )
  }
}

@Composable
fun MessageActionsSheetContent(
  target: MessageActionTarget,
  connected: Boolean,
  actionBusy: Boolean,
  onCopy: (String) -> Unit,
  onEditTurn: (String, String) -> Unit,
  onForkTurn: (String) -> Unit,
  onOverrideRefusal: (String?) -> Unit,
  modifier: Modifier = Modifier,
) {
  val actions =
    buildList<Triple<String, String, () -> Unit>> {
      val textToCopy =
        when (target) {
          is MessageActionTarget.UserMessage -> target.item.text
          is MessageActionTarget.AssistantMessage -> target.item.text
        }
      add(
        Triple(
          KepikIcons.COPY,
          stringResource(R.string.message_action_copy),
        ) { onCopy(textToCopy) },
      )
      when (target) {
        is MessageActionTarget.UserMessage -> {
          val turnId = target.item.turnId
          if (turnId != null && connected && !actionBusy) {
            add(
              Triple(
                KepikIcons.PENCIL_SIMPLE,
                stringResource(R.string.message_action_edit),
              ) { onEditTurn(turnId, target.item.text) },
            )
          }
        }
        is MessageActionTarget.AssistantMessage -> {
          val turnId = target.item.turnId
          if (turnId != null && connected && !actionBusy) {
            add(
              Triple(
                KepikIcons.GIT_BRANCH,
                stringResource(R.string.message_action_branch),
              ) { onForkTurn(turnId) },
            )
          }
          if (connected && !actionBusy) {
            add(
              Triple(
                KepikIcons.ARROW_CLOCKWISE,
                stringResource(R.string.message_action_override),
              ) { onOverrideRefusal(turnId) },
            )
          }
        }
      }
    }

  Column(
    modifier =
      modifier
        .fillMaxWidth()
        .padding(horizontal = 24.dp)
        .padding(bottom = 32.dp),
    verticalArrangement = Arrangement.spacedBy(2.dp),
  ) {
    actions.forEachIndexed { index, (glyph, label, onClick) ->
      val shape = segmentedRowShape(index, actions.size)
      Surface(
        shape = shape,
        color = MaterialTheme.colorScheme.surfaceContainerHigh,
        contentColor = MaterialTheme.colorScheme.onSurface,
        modifier =
          Modifier.fillMaxWidth()
            .clip(shape)
            .clickable(onClick = onClick),
      ) {
        Row(
          modifier = Modifier.fillMaxWidth().padding(horizontal = 16.dp, vertical = 14.dp),
          verticalAlignment = Alignment.CenterVertically,
          horizontalArrangement = Arrangement.spacedBy(12.dp),
        ) {
          KepikSymbol(
            glyph = glyph,
            contentDescription = null,
            size = 20.dp,
            tint = MaterialTheme.colorScheme.onSurfaceVariant,
          )
          Text(
            text = label,
            style = MaterialTheme.typography.bodyLarge,
          )
        }
      }
    }
  }
}

// ---------------------------------------------------------------------------
// Formatting helpers
// ---------------------------------------------------------------------------

private fun normalizePermissionMode(mode: String): String =
  when (mode.trim().lowercase()) {
    "auto",
    "auto_edit" -> "auto"
    "full_access",
    "full_auto" -> "full_access"
    else -> "ask"
  }

private fun formatTokenCount(tokens: Long): String =
  when {
    tokens >= 1_000_000L -> {
      val m = tokens / 1_000_000f
      if (m == m.roundToInt().toFloat()) "${m.roundToInt()}M"
      else String.format(Locale.ROOT, "%.1fM", m)
    }
    tokens >= 1_000L -> {
      val k = tokens / 1_000f
      if (k >= 100f || k == k.roundToInt().toFloat()) "${k.roundToInt()}k"
      else String.format(Locale.ROOT, "%.1fk", k)
    }
    else -> tokens.toString()
  }

@Composable
private fun reasoningOptionLabel(level: String): String =
  when (level.trim().lowercase()) {
    "default",
    "auto" -> stringResource(R.string.reasoning_auto)
    "low" -> stringResource(R.string.reasoning_low)
    "medium" -> stringResource(R.string.reasoning_medium)
    "high" -> stringResource(R.string.reasoning_high)
    "max" -> stringResource(R.string.reasoning_max)
    else -> level.replaceFirstChar { it.uppercase() }
  }
