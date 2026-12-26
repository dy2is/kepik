package dev.kepik.mobile.ui.workspace

import android.content.ClipData
import androidx.compose.animation.AnimatedVisibility
import androidx.compose.animation.animateColorAsState
import androidx.compose.foundation.BorderStroke
import androidx.compose.foundation.background
import androidx.compose.foundation.clickable
import androidx.compose.foundation.layout.Arrangement
import androidx.compose.foundation.layout.Box
import androidx.compose.foundation.layout.Column
import androidx.compose.foundation.layout.ExperimentalLayoutApi
import androidx.compose.foundation.layout.FlowRow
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
import androidx.compose.material3.ButtonDefaults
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
import androidx.compose.material3.Switch
import androidx.compose.material3.Text
import androidx.compose.material3.TextButton
import androidx.compose.material3.rememberBottomSheetState
import androidx.compose.runtime.Composable
import androidx.compose.runtime.getValue
import androidx.compose.runtime.mutableStateOf
import androidx.compose.runtime.remember
import androidx.compose.runtime.rememberCoroutineScope
import androidx.compose.runtime.saveable.rememberSaveable
import androidx.compose.runtime.setValue
import androidx.compose.ui.Alignment
import androidx.compose.ui.Modifier
import androidx.compose.ui.draw.clip
import androidx.compose.ui.graphics.SolidColor
import androidx.compose.ui.platform.ClipEntry
import androidx.compose.ui.platform.LocalClipboard
import androidx.compose.ui.res.stringResource
import androidx.compose.ui.text.font.FontWeight
import androidx.compose.ui.text.style.TextOverflow
import androidx.compose.ui.unit.dp
import dev.kepik.mobile.R
import dev.kepik.mobile.data.CapabilitiesSnapshot
import dev.kepik.mobile.data.ContextUsageState
import dev.kepik.mobile.data.ModelOption
import dev.kepik.mobile.data.ModelsCatalog
import dev.kepik.mobile.data.ReasoningState
import dev.kepik.mobile.data.formatContextPercent
import dev.kepik.mobile.ui.components.KepikIcons
import dev.kepik.mobile.ui.components.KepikSymbol
import dev.kepik.mobile.ui.components.ProviderMark
import dev.kepik.mobile.ui.components.formatModelDisplayName
import dev.kepik.mobile.ui.session.TranscriptItem
import dev.kepik.mobile.ui.sessions.compactPath
import dev.kepik.mobile.ui.sessions.isManagedConversationPath
import dev.kepik.mobile.ui.sessions.projectName
import dev.kepik.mobile.ui.theme.KepikMotion
import dev.kepik.mobile.ui.theme.KepikShapes
import dev.kepik.mobile.ui.theme.KepikTextStyles
import dev.kepik.mobile.ui.theme.KepikTheme
import java.util.Locale
import kotlin.math.roundToInt
import kotlinx.coroutines.launch

// ---------------------------------------------------------------------------
// 1. Workspace, Attachments & Permissions Sheet (mirrors Desktop Panel::Folder)
// ---------------------------------------------------------------------------

@OptIn(ExperimentalMaterial3Api::class)
@Composable
fun WorkspacePlusSheet(
  selectedFolder: String?,
  knownProjects: List<String>,
  permissionMode: String,
  onSelectFolder: (String?) -> Unit,
  onSelectPermissionMode: (String) -> Unit,
  onDismiss: () -> Unit,
  modifier: Modifier = Modifier,
  canChangeFolder: Boolean = true,
  contextUsage: ContextUsageState? = null,
  sessionId: String? = null,
  connected: Boolean = true,
  busy: Boolean = false,
  onCopySessionId: (() -> Unit)? = null,
  onPickPhotos: (() -> Unit)? = null,
  onPickFiles: (() -> Unit)? = null,
  capabilities: CapabilitiesSnapshot? = null,
  allowNetworkInAuto: Boolean? = null,
  allowReadOutsideProject: Boolean? = null,
  onToggleAllowNetworkInAuto: ((Boolean) -> Unit)? = null,
  onToggleAllowReadOutsideProject: ((Boolean) -> Unit)? = null,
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
      onPickPhotos =
        onPickPhotos?.let { pick ->
          {
            onDismiss()
            pick()
          }
        },
      onPickFiles =
        onPickFiles?.let { pick ->
          {
            onDismiss()
            pick()
          }
        },
      capabilities = capabilities,
      allowNetworkInAuto = allowNetworkInAuto,
      allowReadOutsideProject = allowReadOutsideProject,
      onToggleAllowNetworkInAuto = onToggleAllowNetworkInAuto,
      onToggleAllowReadOutsideProject = onToggleAllowReadOutsideProject,
    )
  }
}

@OptIn(ExperimentalLayoutApi::class)
@Composable
fun WorkspacePlusSheetContent(
  selectedFolder: String?,
  knownProjects: List<String>,
  permissionMode: String,
  onSelectFolder: (String?) -> Unit,
  onSelectPermissionMode: (String) -> Unit,
  modifier: Modifier = Modifier,
  canChangeFolder: Boolean = true,
  contextUsage: ContextUsageState? = null,
  sessionId: String? = null,
  connected: Boolean = true,
  busy: Boolean = false,
  onCopySessionId: (() -> Unit)? = null,
  onPickPhotos: (() -> Unit)? = null,
  onPickFiles: (() -> Unit)? = null,
  capabilities: CapabilitiesSnapshot? = null,
  allowNetworkInAuto: Boolean? = null,
  allowReadOutsideProject: Boolean? = null,
  onToggleAllowNetworkInAuto: ((Boolean) -> Unit)? = null,
  onToggleAllowReadOutsideProject: ((Boolean) -> Unit)? = null,
) {
  val colors = MaterialTheme.colorScheme
  val clipboard = LocalClipboard.current
  val scope = rememberCoroutineScope()
  var customFolder by rememberSaveable(selectedFolder) { mutableStateOf("") }
  var folderDrawerExpanded by rememberSaveable { mutableStateOf(false) }

  val hasExplicitFolder =
    !selectedFolder.isNullOrBlank() && !isManagedConversationPath(selectedFolder)
  val recentSuggestions =
    remember(knownProjects, selectedFolder) {
      knownProjects
        .filter { it.isNotBlank() && !isManagedConversationPath(it) && it != selectedFolder }
        .take(3)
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
    Text(
      text = stringResource(R.string.plus_menu_title),
      style = MaterialTheme.typography.titleLarge,
      color = colors.onSurface,
    )

    // 1. Primary Actions Group (Attach photos / Attach files)
    Column(verticalArrangement = Arrangement.spacedBy(2.dp)) {
      val actionsEnabled = connected && !busy
      val primaryActions =
        listOf(
          Triple(
            KepikIcons.PALETTE,
            stringResource(R.string.plus_attach_photos),
            onPickPhotos,
          ),
          Triple(
            KepikIcons.PAPERCLIP,
            stringResource(R.string.plus_attach_files),
            onPickFiles,
          ),
        )
      primaryActions.forEachIndexed { index, (glyph, label, action) ->
        val shape = segmentedRowShape(index, primaryActions.size)
        val rowEnabled = actionsEnabled && action != null
        Surface(
          shape = shape,
          color = colors.surfaceContainerHigh,
          contentColor = if (rowEnabled) colors.onSurface else colors.onSurfaceVariant.copy(alpha = 0.6f),
          modifier =
            Modifier.fillMaxWidth()
              .clip(shape)
              .clickable(enabled = rowEnabled) { action?.invoke() },
        ) {
          Row(
            modifier = Modifier.fillMaxWidth().padding(horizontal = 16.dp, vertical = 13.dp),
            verticalAlignment = Alignment.CenterVertically,
            horizontalArrangement = Arrangement.spacedBy(12.dp),
          ) {
            KepikSymbol(
              glyph = glyph,
              contentDescription = null,
              size = 20.dp,
              tint = if (rowEnabled) colors.primary else colors.onSurfaceVariant.copy(alpha = 0.6f),
            )
            Text(
              text = label,
              style = MaterialTheme.typography.bodyLarge.copy(fontWeight = FontWeight.Medium),
              modifier = Modifier.weight(1f),
            )
          }
        }
      }
    }

    HorizontalDivider(color = KepikTheme.colors.hairline)

    // 2. Working Folder (compact, zero project history spam)
    Column(verticalArrangement = Arrangement.spacedBy(10.dp)) {
      Text(
        text = stringResource(R.string.sheet_workspace_title),
        style = MaterialTheme.typography.titleSmall.copy(fontWeight = FontWeight.SemiBold),
        color = colors.primary,
      )

      if (hasExplicitFolder) {
        Surface(
          shape = RoundedCornerShape(16.dp),
          color = colors.surfaceContainerHigh,
          contentColor = colors.onSurface,
          modifier = Modifier.fillMaxWidth(),
        ) {
          Column(
            modifier = Modifier.fillMaxWidth().padding(14.dp),
            verticalArrangement = Arrangement.spacedBy(10.dp),
          ) {
            Row(
              modifier = Modifier.fillMaxWidth(),
              verticalAlignment = Alignment.CenterVertically,
              horizontalArrangement = Arrangement.spacedBy(12.dp),
            ) {
              KepikSymbol(
                glyph = KepikIcons.FOLDER,
                contentDescription = null,
                size = 20.dp,
                tint = colors.primary,
              )
              Column(
                modifier = Modifier.weight(1f),
                verticalArrangement = Arrangement.spacedBy(2.dp),
              ) {
                Text(
                  text = projectName(selectedFolder),
                  style = MaterialTheme.typography.bodyLarge.copy(fontWeight = FontWeight.SemiBold),
                  maxLines = 1,
                  overflow = TextOverflow.Ellipsis,
                )
                Text(
                  text = compactPath(selectedFolder),
                  style = MaterialTheme.typography.bodySmall,
                  color = colors.onSurfaceVariant,
                  maxLines = 1,
                  overflow = TextOverflow.Ellipsis,
                )
              }
            }

            FlowRow(
              horizontalArrangement = Arrangement.spacedBy(8.dp),
              verticalArrangement = Arrangement.spacedBy(8.dp),
            ) {
              PlusCompactActionPill(
                glyph = KepikIcons.COPY,
                label = stringResource(R.string.plus_copy_path),
                onClick = {
                  scope.launch {
                    clipboard.setClipEntry(
                      ClipEntry(ClipData.newPlainText("Folder path", selectedFolder)),
                    )
                  }
                },
              )
              if (canChangeFolder) {
                PlusCompactActionPill(
                  glyph = KepikIcons.FOLDER_OPEN,
                  label = stringResource(R.string.plus_switch_folder),
                  onClick = { folderDrawerExpanded = !folderDrawerExpanded },
                )
                PlusCompactActionPill(
                  glyph = KepikIcons.X,
                  label = stringResource(R.string.plus_remove_folder),
                  onClick = { onSelectFolder(null) },
                )
              }
            }
          }
        }
      } else if (canChangeFolder) {
        Surface(
          shape = RoundedCornerShape(16.dp),
          color = colors.surfaceContainerHigh,
          contentColor = colors.onSurface,
          modifier =
            Modifier.fillMaxWidth()
              .clip(RoundedCornerShape(16.dp))
              .clickable { folderDrawerExpanded = !folderDrawerExpanded },
        ) {
          Row(
            modifier = Modifier.fillMaxWidth().padding(horizontal = 14.dp, vertical = 13.dp),
            verticalAlignment = Alignment.CenterVertically,
            horizontalArrangement = Arrangement.spacedBy(12.dp),
          ) {
            KepikSymbol(
              glyph = KepikIcons.FOLDER_OPEN,
              contentDescription = null,
              size = 20.dp,
              tint = colors.primary,
            )
            Text(
              text = stringResource(R.string.plus_open_folder),
              style = MaterialTheme.typography.bodyLarge.copy(fontWeight = FontWeight.Medium),
              modifier = Modifier.weight(1f),
            )
            KepikSymbol(
              glyph = if (folderDrawerExpanded) KepikIcons.CARET_DOWN else KepikIcons.CARET_RIGHT,
              contentDescription = null,
              size = 18.dp,
              tint = colors.onSurfaceVariant,
            )
          }
        }
      } else {
        Surface(
          shape = RoundedCornerShape(16.dp),
          color = colors.surfaceContainer,
          contentColor = colors.onSurfaceVariant,
          modifier = Modifier.fillMaxWidth(),
        ) {
          Row(
            modifier = Modifier.fillMaxWidth().padding(horizontal = 14.dp, vertical = 12.dp),
            verticalAlignment = Alignment.CenterVertically,
            horizontalArrangement = Arrangement.spacedBy(12.dp),
          ) {
            KepikSymbol(
              glyph = KepikIcons.FOLDER_OFF,
              contentDescription = null,
              size = 18.dp,
              tint = colors.onSurfaceVariant,
            )
            Text(
              text = stringResource(R.string.plus_folder_none),
              style = MaterialTheme.typography.bodyMedium,
              color = colors.onSurfaceVariant,
            )
          }
        }
      }

      AnimatedVisibility(visible = canChangeFolder && folderDrawerExpanded) {
        Column(
          modifier = Modifier.fillMaxWidth(),
          verticalArrangement = Arrangement.spacedBy(10.dp),
        ) {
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

          if (recentSuggestions.isNotEmpty()) {
            FlowRow(
              horizontalArrangement = Arrangement.spacedBy(8.dp),
              verticalArrangement = Arrangement.spacedBy(8.dp),
            ) {
              recentSuggestions.forEach { cwd ->
                PlusCompactActionPill(
                  glyph = KepikIcons.FOLDER,
                  label = projectName(cwd),
                  onClick = { onSelectFolder(cwd) },
                )
              }
            }
          }
        }
      }
    }

    HorizontalDivider(color = KepikTheme.colors.hairline)

    // 3. Permissions 3-way animated M3E segmented selector + optional global toggles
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

      if (onToggleAllowNetworkInAuto != null || onToggleAllowReadOutsideProject != null) {
        Surface(
          shape = RoundedCornerShape(16.dp),
          color = colors.surfaceContainerHigh,
          modifier = Modifier.fillMaxWidth(),
        ) {
          Column(
            modifier = Modifier.fillMaxWidth().padding(horizontal = 14.dp, vertical = 6.dp),
          ) {
            if (onToggleAllowNetworkInAuto != null) {
              Row(
                modifier = Modifier.fillMaxWidth().padding(vertical = 4.dp),
                verticalAlignment = Alignment.CenterVertically,
                horizontalArrangement = Arrangement.spacedBy(12.dp),
              ) {
                Text(
                  text = stringResource(R.string.perm_network_auto),
                  style = MaterialTheme.typography.bodyMedium,
                  color = colors.onSurface,
                  modifier = Modifier.weight(1f),
                )
                Switch(
                  checked = allowNetworkInAuto == true,
                  onCheckedChange = onToggleAllowNetworkInAuto,
                  enabled = connected && !busy,
                )
              }
            }
            if (onToggleAllowNetworkInAuto != null && onToggleAllowReadOutsideProject != null) {
              HorizontalDivider(color = KepikTheme.colors.hairline, thickness = 0.5.dp)
            }
            if (onToggleAllowReadOutsideProject != null) {
              Row(
                modifier = Modifier.fillMaxWidth().padding(vertical = 4.dp),
                verticalAlignment = Alignment.CenterVertically,
                horizontalArrangement = Arrangement.spacedBy(12.dp),
              ) {
                Text(
                  text = stringResource(R.string.perm_read_outside),
                  style = MaterialTheme.typography.bodyMedium,
                  color = colors.onSurface,
                  modifier = Modifier.weight(1f),
                )
                Switch(
                  checked = allowReadOutsideProject == true,
                  onCheckedChange = onToggleAllowReadOutsideProject,
                  enabled = connected && !busy,
                )
              }
            }
          }
        }
      }
    }

    // 4. Context & Tools (when in active session or capabilities loaded)
    if (contextUsage != null || capabilities != null || (sessionId != null && onCopySessionId != null)) {
      HorizontalDivider(color = KepikTheme.colors.hairline)

      Column(verticalArrangement = Arrangement.spacedBy(10.dp)) {
        contextUsage?.let { ctx ->
          val pctNormalized =
            ctx.percent?.let { p -> if (p <= 1f) p else p / 100f }?.coerceIn(0f, 1f)
          val pctText = ctx.percent?.let { formatContextPercent(it) }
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

        capabilities?.let { caps ->
          val mcpServers = remember(caps) { (caps.mcpHttpServers + caps.mcpStdioServers).distinct() }
          FlowRow(
            horizontalArrangement = Arrangement.spacedBy(8.dp),
            verticalArrangement = Arrangement.spacedBy(8.dp),
          ) {
            val mcpText =
              if (caps.mcpEnabled && mcpServers.isNotEmpty()) {
                "MCP · ${mcpServers.joinToString(", ")}"
              } else {
                stringResource(R.string.settings_mcp_none)
              }
            Surface(
              shape = CircleShape,
              color =
                if (caps.mcpEnabled && mcpServers.isNotEmpty()) colors.secondaryContainer
                else colors.surfaceContainerHigh,
              contentColor =
                if (caps.mcpEnabled && mcpServers.isNotEmpty()) colors.onSecondaryContainer
                else colors.onSurfaceVariant,
            ) {
              Row(
                modifier = Modifier.padding(horizontal = 12.dp, vertical = 6.dp),
                verticalAlignment = Alignment.CenterVertically,
                horizontalArrangement = Arrangement.spacedBy(6.dp),
              ) {
                KepikSymbol(
                  glyph = KepikIcons.PLUGS_CONNECTED,
                  contentDescription = null,
                  size = 15.dp,
                )
                Text(
                  text = mcpText,
                  style = MaterialTheme.typography.labelMedium,
                  maxLines = 1,
                  overflow = TextOverflow.Ellipsis,
                )
              }
            }

            if (caps.skills.isNotEmpty()) {
              Surface(
                shape = CircleShape,
                color = colors.surfaceContainerHigh,
                contentColor = colors.onSurfaceVariant,
              ) {
                Row(
                  modifier = Modifier.padding(horizontal = 12.dp, vertical = 6.dp),
                  verticalAlignment = Alignment.CenterVertically,
                  horizontalArrangement = Arrangement.spacedBy(6.dp),
                ) {
                  KepikSymbol(
                    glyph = KepikIcons.LIBRARY,
                    contentDescription = null,
                    size = 15.dp,
                  )
                  Text(
                    text = "${caps.skills.size} ${workspaceLocalizedText("skills", "compétences")}",
                    style = MaterialTheme.typography.labelMedium,
                    maxLines = 1,
                  )
                }
              }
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

@Composable
private fun PlusCompactActionPill(
  glyph: String,
  label: String,
  onClick: () -> Unit,
) {
  val colors = MaterialTheme.colorScheme
  Surface(
    onClick = onClick,
    shape = CircleShape,
    color = colors.surfaceContainerHighest,
    contentColor = colors.onSurface,
  ) {
    Row(
      modifier = Modifier.padding(horizontal = 11.dp, vertical = 6.dp),
      verticalAlignment = Alignment.CenterVertically,
      horizontalArrangement = Arrangement.spacedBy(6.dp),
    ) {
      KepikSymbol(
        glyph = glyph,
        contentDescription = null,
        size = 14.dp,
        tint = colors.onSurfaceVariant,
      )
      Text(
        text = label,
        style = MaterialTheme.typography.labelMedium,
        maxLines = 1,
        overflow = TextOverflow.Ellipsis,
      )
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
  providerNotice: String? = null,
  onRetryProviders: () -> Unit = {},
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

    if (!providerNotice.isNullOrBlank()) {
      val isOptInHint = providerNotice.contains("KEPIK_MOBILE_PROVIDERS", ignoreCase = true)
      val displayNotice =
        if (isOptInHint) stringResource(R.string.providers_mobile_opt_in_hint)
        else providerNotice
      val containerColor =
        if (isOptInHint) colors.secondaryContainer else colors.surfaceContainerHigh
      val contentColor =
        if (isOptInHint) colors.onSecondaryContainer else colors.onSurfaceVariant
      Surface(
        shape = RoundedCornerShape(16.dp),
        color = containerColor,
        contentColor = contentColor,
        modifier = Modifier.fillMaxWidth(),
      ) {
        Row(
          modifier =
            Modifier.fillMaxWidth()
              .padding(start = 14.dp, end = 6.dp, top = 10.dp, bottom = 10.dp),
          verticalAlignment = Alignment.CenterVertically,
          horizontalArrangement = Arrangement.spacedBy(10.dp),
        ) {
          KepikSymbol(
            glyph = if (isOptInHint) KepikIcons.INFO else KepikIcons.WARNING,
            contentDescription = null,
            size = 18.dp,
            tint = contentColor,
          )
          Text(
            text = displayNotice,
            style = MaterialTheme.typography.bodySmall,
            color = contentColor,
            modifier = Modifier.weight(1f),
          )
          TextButton(
            onClick = onRetryProviders,
            enabled = connected,
            colors =
              ButtonDefaults.textButtonColors(
                contentColor = if (isOptInHint) colors.onSecondaryContainer else colors.primary,
              ),
          ) {
            Text(stringResource(R.string.action_retry))
          }
        }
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
  isLatestClosedAssistantTurn: Boolean = false,
  onArmOperatorNote: (String?) -> Unit = {},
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
      isLatestClosedAssistantTurn = isLatestClosedAssistantTurn,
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
      onArmOperatorNote = { turnId ->
        onDismiss()
        onArmOperatorNote(turnId)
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
  isLatestClosedAssistantTurn: Boolean = false,
  onArmOperatorNote: (String?) -> Unit = {},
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
          if (isLatestClosedAssistantTurn && connected && !actionBusy) {
            add(
              Triple(
                KepikIcons.ARROW_CLOCKWISE,
                stringResource(R.string.message_action_override),
              ) { onOverrideRefusal(turnId) },
            )
            add(
              Triple(
                KepikIcons.NOTE_PENCIL,
                stringResource(R.string.message_action_override_note),
              ) { onArmOperatorNote(turnId) },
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
