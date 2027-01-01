package dev.kepik.mobile.ui.workspace

import android.content.ClipData
import androidx.compose.animation.AnimatedVisibility
import androidx.compose.animation.EnterTransition
import androidx.compose.animation.ExitTransition
import androidx.compose.animation.core.animateFloatAsState
import androidx.compose.animation.core.snap
import androidx.compose.animation.expandVertically
import androidx.compose.animation.fadeIn
import androidx.compose.animation.fadeOut
import androidx.compose.animation.shrinkVertically
import androidx.compose.foundation.BorderStroke
import androidx.compose.foundation.ExperimentalFoundationApi
import androidx.compose.foundation.background
import androidx.compose.foundation.clickable
import androidx.compose.foundation.combinedClickable
import androidx.compose.foundation.layout.Arrangement
import androidx.compose.foundation.layout.Box
import androidx.compose.foundation.layout.BoxWithConstraints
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
import androidx.compose.foundation.layout.width
import androidx.compose.foundation.layout.widthIn
import androidx.compose.foundation.rememberScrollState
import androidx.compose.foundation.shape.CircleShape
import androidx.compose.foundation.shape.RoundedCornerShape
import androidx.compose.foundation.text.selection.SelectionContainer
import androidx.compose.foundation.verticalScroll
import androidx.compose.material3.AlertDialog
import androidx.compose.material3.Button
import androidx.compose.material3.CircularProgressIndicator
import androidx.compose.material3.FilledTonalButton
import androidx.compose.material3.FilterChip
import androidx.compose.material3.HorizontalDivider
import androidx.compose.material3.IconButton
import androidx.compose.material3.MaterialTheme
import androidx.compose.material3.OutlinedButton
import androidx.compose.material3.OutlinedTextField
import androidx.compose.material3.Surface
import androidx.compose.material3.Text
import androidx.compose.material3.TextButton
import androidx.compose.runtime.Composable
import androidx.compose.runtime.LaunchedEffect
import androidx.compose.runtime.getValue
import androidx.compose.runtime.mutableStateListOf
import androidx.compose.runtime.mutableStateOf
import androidx.compose.runtime.remember
import androidx.compose.runtime.rememberCoroutineScope
import androidx.compose.runtime.saveable.rememberSaveable
import androidx.compose.runtime.setValue
import androidx.compose.ui.Alignment
import androidx.compose.ui.Modifier
import androidx.compose.ui.draw.clip
import androidx.compose.ui.draw.rotate
import androidx.compose.ui.graphics.Color
import androidx.compose.ui.graphics.luminance
import androidx.compose.ui.platform.ClipEntry
import androidx.compose.ui.platform.LocalClipboard
import androidx.compose.ui.res.stringResource
import androidx.compose.ui.semantics.LiveRegionMode
import androidx.compose.ui.semantics.contentDescription
import androidx.compose.ui.semantics.heading
import androidx.compose.ui.semantics.liveRegion
import androidx.compose.ui.semantics.semantics
import androidx.compose.ui.text.font.FontWeight
import androidx.compose.ui.text.style.TextDecoration
import androidx.compose.ui.text.style.TextOverflow
import androidx.compose.ui.unit.dp
import dev.kepik.mobile.R
import dev.kepik.mobile.data.ApprovalDecision
import dev.kepik.mobile.data.AttachmentItem
import dev.kepik.mobile.data.AttachmentPreviewResult
import dev.kepik.mobile.data.GateKind
import dev.kepik.mobile.data.PendingGate
import dev.kepik.mobile.data.PlanState
import dev.kepik.mobile.data.PlanStep
import dev.kepik.mobile.data.PlanStepStatus
import dev.kepik.mobile.data.QueueItem
import dev.kepik.mobile.data.SubagentItem
import dev.kepik.mobile.data.WorkingNote
import dev.kepik.mobile.ui.components.CodeBlock
import dev.kepik.mobile.ui.components.DiffBlock
import dev.kepik.mobile.ui.components.KepikIcons
import dev.kepik.mobile.ui.components.KepikSymbol
import dev.kepik.mobile.ui.components.StreamingCursor
import dev.kepik.mobile.ui.components.SubagentAvatar
import dev.kepik.mobile.ui.components.isUnifiedDiff
import dev.kepik.mobile.ui.session.MarkdownBlock
import dev.kepik.mobile.ui.session.MarkdownParser
import dev.kepik.mobile.ui.session.MarkdownText
import dev.kepik.mobile.ui.session.ProviderRetry
import dev.kepik.mobile.ui.session.SelectableMarkdown
import dev.kepik.mobile.ui.session.ToolOutcome
import dev.kepik.mobile.ui.session.TranscriptEntry
import dev.kepik.mobile.ui.session.TranscriptItem
import dev.kepik.mobile.ui.session.classifyToolStatus
import dev.kepik.mobile.ui.theme.KepikMotion
import dev.kepik.mobile.ui.theme.KepikTextStyles
import dev.kepik.mobile.ui.theme.KepikTheme
import java.util.Locale
import kotlinx.coroutines.delay
import kotlinx.coroutines.launch
import kotlinx.serialization.json.JsonPrimitive
import kotlinx.serialization.json.buildJsonArray

internal fun workspaceLocalizedText(en: String, fr: String): String =
  if (Locale.getDefault().language.equals("fr", ignoreCase = true)) fr else en

internal fun segmentedRowShape(index: Int, count: Int): RoundedCornerShape =
  when {
    count <= 1 -> RoundedCornerShape(16.dp)
    index == 0 ->
      RoundedCornerShape(topStart = 16.dp, topEnd = 16.dp, bottomStart = 4.dp, bottomEnd = 4.dp)
    index == count - 1 ->
      RoundedCornerShape(topStart = 4.dp, topEnd = 4.dp, bottomStart = 16.dp, bottomEnd = 16.dp)
    else -> RoundedCornerShape(4.dp)
  }

// ---------------------------------------------------------------------------
// User & Assistant rows
// ---------------------------------------------------------------------------

@OptIn(ExperimentalFoundationApi::class)
@Composable
fun UserMessageRow(
  item: TranscriptItem.User,
  onLongPress: (TranscriptItem.User) -> Unit,
  modifier: Modifier = Modifier,
  onPreviewAttachment: (AttachmentItem) -> Unit = {},
  loadPreview: (suspend (String) -> AttachmentPreviewResult?)? = null,
) {
  val colors = MaterialTheme.colorScheme
  val bubbleShape = RoundedCornerShape(topStart = 20.dp, topEnd = 20.dp, bottomStart = 20.dp, bottomEnd = 4.dp)

  BoxWithConstraints(modifier = modifier.fillMaxWidth()) {
    val maxBubbleWidth = maxWidth * 0.84f
    Box(
      modifier = Modifier.fillMaxWidth(),
      contentAlignment = Alignment.CenterEnd,
    ) {
      Surface(
        shape = bubbleShape,
        color = colors.secondaryContainer,
        contentColor = colors.onSecondaryContainer,
        modifier =
          Modifier.widthIn(max = maxBubbleWidth)
            .clip(bubbleShape)
            .combinedClickable(
              onClick = {},
              onLongClick = { onLongPress(item) },
            ),
      ) {
        if (item.attachments.isNotEmpty()) {
          Column(
            modifier = Modifier.padding(horizontal = 12.dp, vertical = 10.dp),
            verticalArrangement = Arrangement.spacedBy(8.dp),
          ) {
            UserBubbleAttachments(
              attachments = item.attachments,
              onPreview = onPreviewAttachment,
              loadPreview = loadPreview,
            )
            if (item.text.isNotBlank()) {
              Text(
                text = item.text,
                style = MaterialTheme.typography.bodyLarge,
                color = colors.onSecondaryContainer,
                modifier = Modifier.padding(horizontal = 4.dp),
              )
            }
          }
        } else if (item.text.isNotBlank()) {
          Text(
            text = item.text,
            style = MaterialTheme.typography.bodyLarge,
            color = colors.onSecondaryContainer,
            modifier = Modifier.padding(horizontal = 16.dp, vertical = 11.dp),
          )
        }
      }
    }
  }
}

/** A text still being written is read piece by piece. The finished one is read once, in one go. */
@Composable
internal fun rememberMarkdown(itemId: String, text: String, live: Boolean): List<MarkdownBlock> {
  val parser = remember(itemId) { MarkdownParser.Streaming() }
  return remember(parser, text, live) { if (live) parser.update(text) else MarkdownParser.parse(text) }
}

@OptIn(ExperimentalFoundationApi::class)
@Composable
fun AssistantMessageRow(
  item: TranscriptItem.Assistant,
  isLatestAssistant: Boolean,
  connected: Boolean,
  actionBusy: Boolean,
  onForkTurn: (String) -> Unit,
  onOpenActions: (TranscriptItem.Assistant) -> Unit,
  modifier: Modifier = Modifier,
) {
  val colors = MaterialTheme.colorScheme
  val blocks = rememberMarkdown(item.id, item.text, item.streaming)
  val clipboard = LocalClipboard.current
  val scope = rememberCoroutineScope()
  var copied by remember { mutableStateOf(false) }

  LaunchedEffect(copied) {
    if (copied) {
      delay(1_600)
      copied = false
    }
  }

  Column(
    modifier =
      modifier
        .fillMaxWidth()
        .combinedClickable(
          onClick = {},
          onLongClick = { onOpenActions(item) },
        )
        .padding(vertical = 4.dp),
  ) {
    if (item.text.isBlank()) {
      if (item.streaming) {
        StreamingCursor(modifier = Modifier.padding(start = 2.dp, top = 4.dp))
      }
    } else {
      SelectableMarkdown(blocks) {
        MarkdownText(
          blocks = blocks,
          color = colors.onSurface,
          streamingCursor = item.streaming,
        )
      }
    }

    if (isLatestAssistant && !item.streaming && item.text.isNotBlank()) {
      Row(
        modifier = Modifier.padding(top = 4.dp),
        horizontalArrangement = Arrangement.spacedBy(4.dp),
        verticalAlignment = Alignment.CenterVertically,
      ) {
        QuietIconTap(
          glyph = if (copied) KepikIcons.CHECK else KepikIcons.COPY,
          contentDescription =
            if (copied) stringResource(R.string.action_copied)
            else stringResource(R.string.action_copy),
          tint = if (copied) KepikTheme.colors.success else colors.onSurfaceVariant,
          onClick = {
            scope.launch {
              clipboard.setClipEntry(
                ClipEntry(ClipData.newPlainText("Kepik", item.text)),
              )
              copied = true
            }
          },
        )
        if (item.turnId != null && connected && !actionBusy) {
          QuietIconTap(
            glyph = KepikIcons.GIT_BRANCH,
            contentDescription = stringResource(R.string.message_action_branch),
            tint = colors.onSurfaceVariant,
            onClick = { onForkTurn(item.turnId) },
          )
        }
        QuietIconTap(
          glyph = KepikIcons.DOTS_THREE,
          contentDescription = stringResource(R.string.action_more),
          tint = colors.onSurfaceVariant,
          onClick = { onOpenActions(item) },
        )
      }
    }
  }
}

@Composable
private fun QuietIconTap(
  glyph: String,
  contentDescription: String,
  tint: Color,
  onClick: () -> Unit,
) {
  Box(
    modifier =
      Modifier.size(28.dp)
        .clip(CircleShape)
        .clickable(onClick = onClick)
        .semantics { this.contentDescription = contentDescription },
    contentAlignment = Alignment.Center,
  ) {
    KepikSymbol(
      glyph = glyph,
      contentDescription = null,
      size = 16.dp,
      tint = tint,
    )
  }
}

// ---------------------------------------------------------------------------
// Segmented Tool rows & collapsible Tool Bursts
// ---------------------------------------------------------------------------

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
      targetValue = if (expanded) 90f else 0f,
      animationSpec = if (reducedMotion) snap() else KepikMotion.fastSpatial(),
      label = "burst-disclosure-chevron",
    )

  val outcomes = remember(burst.tools) { burst.tools.map { classifyToolStatus(it.status) } }
  val allOk = outcomes.all { it == ToolOutcome.Ok }
  val anyFailed = outcomes.any { it == ToolOutcome.Failed }
  val iconGlyph =
    when {
      anyFailed -> KepikIcons.WARNING
      allOk -> KepikIcons.CHECK
      else -> KepikIcons.WRENCH
    }
  val iconTint =
    when {
      anyFailed -> colors.error
      allOk -> KepikTheme.colors.success
      else -> colors.onSurfaceVariant
    }
  val summaryText = summarizeBurst(burst.tools)

  Column(
    modifier = modifier.fillMaxWidth(),
    verticalArrangement = Arrangement.spacedBy(4.dp),
  ) {
    Surface(
      shape = RoundedCornerShape(16.dp),
      color = colors.surfaceContainer,
      contentColor = colors.onSurface,
      modifier =
        Modifier.fillMaxWidth()
          .heightIn(min = 46.dp)
          .clip(RoundedCornerShape(16.dp))
          .clickable { expanded = !expanded },
    ) {
      Row(
        modifier = Modifier.fillMaxWidth().padding(horizontal = 14.dp, vertical = 10.dp),
        verticalAlignment = Alignment.CenterVertically,
        horizontalArrangement = Arrangement.spacedBy(10.dp),
      ) {
        KepikSymbol(
          glyph = iconGlyph,
          contentDescription = null,
          size = 16.dp,
          tint = iconTint,
        )
        Text(
          text = summaryText,
          style = MaterialTheme.typography.titleSmall,
          color = colors.onSurface,
          maxLines = 1,
          overflow = TextOverflow.Ellipsis,
          modifier = Modifier.weight(1f),
        )
        KepikSymbol(
          glyph = KepikIcons.CARET_RIGHT,
          contentDescription = null,
          size = 16.dp,
          tint = colors.onSurfaceVariant,
          modifier =
            Modifier.rotate(if (reducedMotion) (if (expanded) 90f else 0f) else chevronRotation),
        )
      }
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
      Column(
        modifier = Modifier.fillMaxWidth(),
        verticalArrangement = Arrangement.spacedBy(2.dp),
      ) {
        burst.tools.forEachIndexed { index, tool ->
          ToolActivityRow(
            item = tool,
            shape = segmentedRowShape(index, burst.tools.size),
            reducedMotion = reducedMotion,
          )
        }
      }
    }
  }
}

@Composable
fun ToolActivityRow(
  item: TranscriptItem.Tool,
  reducedMotion: Boolean,
  modifier: Modifier = Modifier,
  shape: RoundedCornerShape = RoundedCornerShape(16.dp),
) {
  var expanded by rememberSaveable(item.id) { mutableStateOf(false) }
  val colors = MaterialTheme.colorScheme
  val outcome = classifyToolStatus(item.status)
  val hasOutput = !item.output.isNullOrBlank()
  val chevronRotation by
    animateFloatAsState(
      targetValue = if (expanded) 90f else 0f,
      animationSpec = if (reducedMotion) snap() else KepikMotion.fastSpatial(),
      label = "tool-chevron-rotation",
    )

  val headerBg = if (expanded) colors.surfaceContainerHigh else colors.surfaceContainer

  Surface(
    shape = shape,
    color = headerBg,
    contentColor = colors.onSurface,
    modifier = modifier.fillMaxWidth(),
  ) {
    Column(modifier = Modifier.fillMaxWidth()) {
      Row(
        modifier =
          Modifier.fillMaxWidth()
            .heightIn(min = 46.dp)
            .clickable(enabled = hasOutput) { expanded = !expanded }
            .padding(horizontal = 14.dp, vertical = 10.dp),
        verticalAlignment = Alignment.CenterVertically,
        horizontalArrangement = Arrangement.spacedBy(8.dp),
      ) {
        ToolOutcomeIcon(outcome = outcome)

        Text(
          text = localizedToolVerb(item.name),
          style = MaterialTheme.typography.titleSmall,
          color = colors.onSurface,
          maxLines = 1,
        )

        if (!item.target.isNullOrBlank()) {
          Text(
            text = item.target,
            style = MaterialTheme.typography.bodyMedium,
            color = colors.onSurfaceVariant,
            maxLines = 1,
            overflow = TextOverflow.Ellipsis,
            modifier = Modifier.weight(1f),
          )
        } else {
          Spacer(modifier = Modifier.weight(1f))
        }

        if (outcome != ToolOutcome.Ok && outcome != ToolOutcome.Uncertain) {
          Text(
            text = toolStatusLabel(outcome),
            style = MaterialTheme.typography.labelSmall,
            color = toolStatusTint(outcome),
            maxLines = 1,
          )
        }

        if (hasOutput) {
          KepikSymbol(
            glyph = KepikIcons.CARET_RIGHT,
            contentDescription = null,
            size = 16.dp,
            tint = colors.onSurfaceVariant,
            modifier =
              Modifier.rotate(if (reducedMotion) (if (expanded) 90f else 0f) else chevronRotation),
          )
        }
      }

      AnimatedVisibility(
        visible = expanded && hasOutput,
        enter =
          if (reducedMotion) EnterTransition.None
          else expandVertically(KepikMotion.defaultSpatial()) + fadeIn(KepikMotion.fastEffects()),
        exit =
          if (reducedMotion) ExitTransition.None
          else shrinkVertically(KepikMotion.fastSpatial()) + fadeOut(KepikMotion.fastEffects()),
      ) {
        val outputText = item.output.orEmpty()
        val showDiff = isDiffToolOutput(item.name, outputText)
        Column(
          modifier =
            Modifier.fillMaxWidth()
              .background(colors.surfaceContainerLow)
              .padding(10.dp),
        ) {
          Box(
            modifier =
              Modifier.fillMaxWidth()
                .heightIn(max = 300.dp)
                .verticalScroll(rememberScrollState()),
          ) {
            if (showDiff) {
              DiffBlock(
                diff = outputText,
                title = item.target,
                modifier = Modifier.fillMaxWidth(),
              )
            } else if (item.name == "wait_agent") {
              val blocks = rememberMarkdown(item.id, outputText, live = false)
              SelectableMarkdown(blocks) { MarkdownText(blocks = blocks, compact = true) }
            } else {
              CodeBlock(
                code = outputText,
                language = localizedToolVerb(item.name),
                modifier = Modifier.fillMaxWidth(),
              )
            }
          }
        }
      }
    }
  }
}

@Composable
private fun ToolOutcomeIcon(outcome: ToolOutcome) {
  val colors = MaterialTheme.colorScheme
  val extended = KepikTheme.colors
  val (glyph, tint) =
    when (outcome) {
      ToolOutcome.Ok -> KepikIcons.CHECK to extended.success
      ToolOutcome.Running -> KepikIcons.HOURGLASS_SIMPLE to colors.primary
      ToolOutcome.Failed -> KepikIcons.WARNING to colors.error
      ToolOutcome.Refused -> KepikIcons.MINUS_CIRCLE to extended.warning
      ToolOutcome.Stopped,
      ToolOutcome.Timeout,
      ToolOutcome.Uncertain -> KepikIcons.MINUS_CIRCLE to colors.onSurfaceVariant
    }
  KepikSymbol(
    glyph = glyph,
    contentDescription = null,
    size = 16.dp,
    tint = tint,
  )
}

@Composable
private fun toolStatusTint(outcome: ToolOutcome): Color =
  when (outcome) {
    ToolOutcome.Running -> MaterialTheme.colorScheme.primary
    ToolOutcome.Ok -> KepikTheme.colors.success
    ToolOutcome.Failed -> MaterialTheme.colorScheme.error
    ToolOutcome.Refused,
    ToolOutcome.Timeout -> KepikTheme.colors.warning
    ToolOutcome.Stopped,
    ToolOutcome.Uncertain -> MaterialTheme.colorScheme.onSurfaceVariant
  }

@Composable
private fun toolStatusLabel(outcome: ToolOutcome): String =
  when (outcome) {
    ToolOutcome.Running -> stringResource(R.string.tool_status_running)
    ToolOutcome.Ok -> stringResource(R.string.tool_status_ok)
    ToolOutcome.Failed -> stringResource(R.string.tool_status_failed)
    ToolOutcome.Refused -> stringResource(R.string.tool_status_refused)
    ToolOutcome.Stopped -> stringResource(R.string.tool_status_stopped)
    ToolOutcome.Timeout -> stringResource(R.string.tool_status_timeout)
    ToolOutcome.Uncertain -> ""
  }

@Composable
internal fun localizedToolVerb(name: String): String {
  val key = name.trim().lowercase()
  return when {
    key == "spawn" -> stringResource(R.string.tool_verb_spawn)
    key == "wait_agent" -> stringResource(R.string.tool_verb_wait)
    key == "mcp_call" -> stringResource(R.string.tool_verb_mcp)
    key == "mcp_search" -> stringResource(R.string.tool_verb_mcp_search)
    key == "send_message" -> stringResource(R.string.tool_verb_message)
    key == "ask" -> stringResource(R.string.tool_verb_ask)
    key == "fetch" -> stringResource(R.string.tool_verb_fetch)
    key == "computer" -> stringResource(R.string.tool_verb_computer)
    key == "mcp_install" -> stringResource(R.string.tool_verb_mcp_install)
    key in setOf("read", "read_file", "view_file", "cat") -> stringResource(R.string.tool_verb_read)
    key in setOf("write", "write_file", "create_file") -> stringResource(R.string.tool_verb_write)
    key in setOf("edit", "edit_file", "patch", "replace_file_content", "multi_replace_file_content") ->
      stringResource(R.string.tool_verb_edit)
    key in setOf("list", "list_dir", "ls") -> stringResource(R.string.tool_verb_list)
    key in setOf("glob", "find_files", "find_by_name") -> stringResource(R.string.tool_verb_glob)
    key.contains("search") || key.contains("grep") || key == "find" ->
      stringResource(R.string.tool_verb_search)
    key in setOf("exec", "bash", "shell", "run_command", "proc") ->
      stringResource(R.string.tool_verb_exec)
    key in setOf("plan", "todo", "update_plan") -> stringResource(R.string.tool_verb_plan)
    key in setOf("skill", "load_skill") -> stringResource(R.string.tool_verb_skill)
    else -> name
  }
}

private fun isDiffToolOutput(toolName: String, output: String): Boolean {
  if (isUnifiedDiff(output)) return true
  val normalized = toolName.trim().lowercase()
  if (normalized !in setOf("edit", "write", "patch", "edit_file", "write_file")) return false
  return output.contains("@@") && (output.contains("\n+") || output.contains("\n-"))
}

@Composable
private fun summarizeBurst(tools: List<TranscriptItem.Tool>): String {
  val stepsWord = workspaceLocalizedText("steps", "étapes")
  val reads = tools.count { it.name.lowercase() in setOf("read", "read_file", "view_file", "cat") }
  val edits =
    tools.count {
      it.name.lowercase() in setOf("edit", "edit_file", "write", "write_file", "patch")
    }
  val execs =
    tools.count { it.name.lowercase() in setOf("exec", "bash", "shell", "run_command", "proc") }
  val searches =
    tools.count {
      val k = it.name.lowercase()
      k.contains("search") || k.contains("grep") || k in setOf("list", "list_dir", "glob", "find_files")
    }

  val parts = buildList {
    if (reads > 0) {
      add(
        if (reads == 1) workspaceLocalizedText("1 read", "1 lecture")
        else workspaceLocalizedText("$reads reads", "$reads lectures"),
      )
    }
    if (edits > 0) {
      add(
        if (edits == 1) workspaceLocalizedText("1 edit", "1 modification")
        else workspaceLocalizedText("$edits edits", "$edits modifications"),
      )
    }
    if (searches > 0) {
      add(
        if (searches == 1) workspaceLocalizedText("1 search", "1 recherche")
        else workspaceLocalizedText("$searches searches", "$searches recherches"),
      )
    }
    if (execs > 0) {
      add(
        if (execs == 1) workspaceLocalizedText("1 command", "1 commande")
        else workspaceLocalizedText("$execs commands", "$execs commandes"),
      )
    }
  }
  return if (parts.isNotEmpty()) {
    "${tools.size} $stepsWord · ${parts.joinToString(", ")}"
  } else {
    val distinct = tools.map { localizedToolVerb(it.name) }.distinct().take(3).joinToString(", ")
    "${tools.size} $stepsWord · $distinct"
  }
}

// ---------------------------------------------------------------------------
// Subagent Segmented Stack
// ---------------------------------------------------------------------------

internal fun classifySubagentStatus(status: String, finished: Boolean = false): ToolOutcome =
  when (status.trim().lowercase()) {
    // The thread may close before the parent receives its final report.
    "running", "active", "pending", "started" ->
      if (finished) ToolOutcome.Uncertain else ToolOutcome.Running
    "completed", "done", "succeeded", "success", "ok" -> ToolOutcome.Ok
    "failed", "error" -> ToolOutcome.Failed
    "aborted", "stopped", "cancelled", "canceled", "interrupted" -> ToolOutcome.Stopped
    "timed_out", "timeout" -> ToolOutcome.Timeout
    else -> ToolOutcome.Uncertain
  }

@Composable
internal fun subagentStatusLabel(outcome: ToolOutcome): String =
  if (outcome == ToolOutcome.Uncertain) stringResource(R.string.subagent_status_unknown)
  else toolStatusLabel(outcome)

/** Agents at work keep their cards. Several finished ones share one row that opens their list. */
@Composable
fun SubagentSegmentedStack(
  sessionId: String,
  subagents: List<SubagentItem>,
  modifier: Modifier = Modifier,
  onSelectSubagent: (SubagentItem) -> Unit = {},
  reducedMotion: Boolean = false,
) {
  if (subagents.isEmpty()) return
  // An agent's place in the whole list picks its avatar.
  val (working, finished) =
    subagents.withIndex().partition { classifySubagentStatus(it.value.status) == ToolOutcome.Running }
  val folds = finished.size > 1
  val cards = if (folds) working else subagents.withIndex().toList()
  var open by rememberSaveable(sessionId) { mutableStateOf(false) }

  Column(
    modifier = modifier.fillMaxWidth(),
    verticalArrangement = Arrangement.spacedBy(2.dp),
  ) {
    val rows = cards.size + if (folds) 1 else 0
    cards.forEachIndexed { row, (ordinal, agent) ->
      SubagentCard(sessionId, ordinal, agent, segmentedRowShape(row, rows)) { onSelectSubagent(agent) }
    }
    if (folds) {
      FinishedSubagentsRow(
        sessionId = sessionId,
        finished = finished,
        open = open,
        shape = segmentedRowShape(rows - 1, rows),
        reducedMotion = reducedMotion,
        onToggle = { open = !open },
      )
      AnimatedVisibility(
        visible = open,
        enter =
          if (reducedMotion) EnterTransition.None
          else expandVertically(KepikMotion.defaultSpatial()) + fadeIn(KepikMotion.fastEffects()),
        exit =
          if (reducedMotion) ExitTransition.None
          else shrinkVertically(KepikMotion.fastSpatial()) + fadeOut(KepikMotion.fastEffects()),
      ) {
        Column(verticalArrangement = Arrangement.spacedBy(2.dp)) {
          finished.forEachIndexed { row, (ordinal, agent) ->
            SubagentCard(sessionId, ordinal, agent, segmentedRowShape(row, finished.size)) { onSelectSubagent(agent) }
          }
        }
      }
    }
  }
}

@Composable
private fun FinishedSubagentsRow(
  sessionId: String,
  finished: List<IndexedValue<SubagentItem>>,
  open: Boolean,
  shape: RoundedCornerShape,
  reducedMotion: Boolean,
  onToggle: () -> Unit,
) {
  val colors = MaterialTheme.colorScheme
  val rotation by
    animateFloatAsState(
      targetValue = if (open) 90f else 0f,
      animationSpec = if (reducedMotion) snap() else KepikMotion.fastSpatial(),
      label = "finished-subagents-chevron",
    )
  // Folding must not hide that an agent did not succeed.
  val problems =
    finished
      .map { classifySubagentStatus(it.value.status) }
      .filter { it != ToolOutcome.Ok }
      .groupingBy { it }
      .eachCount()
      .toSortedMap()

  Surface(
    shape = shape,
    color = colors.surfaceContainer,
    contentColor = colors.onSurface,
    modifier =
      Modifier.fillMaxWidth()
        .clip(shape)
        .clickable(
          onClickLabel =
            if (open) workspaceLocalizedText("Hide the list", "Masquer la liste")
            else workspaceLocalizedText("Show the list", "Afficher la liste"),
          onClick = onToggle,
        ),
  ) {
    Row(
      modifier = Modifier.fillMaxWidth().heightIn(min = 48.dp).padding(horizontal = 12.dp, vertical = 10.dp),
      verticalAlignment = Alignment.CenterVertically,
      horizontalArrangement = Arrangement.spacedBy(10.dp),
    ) {
      Row(horizontalArrangement = Arrangement.spacedBy((-8).dp)) {
        finished.take(3).forEach { (ordinal, _) ->
          SubagentAvatar(
            seed = sessionId,
            ordinal = ordinal,
            dark = colors.surface.luminance() < 0.5f,
            size = 26.dp,
          )
        }
      }
      Column(modifier = Modifier.weight(1f), verticalArrangement = Arrangement.spacedBy(2.dp)) {
        Text(
          text =
            workspaceLocalizedText("${finished.size} sub-agents finished", "${finished.size} sous-agents terminés"),
          style = MaterialTheme.typography.titleSmall.copy(fontWeight = FontWeight.SemiBold),
          color = colors.onSurface,
        )
        if (problems.isNotEmpty()) {
          FlowRow(horizontalArrangement = Arrangement.spacedBy(12.dp)) {
            problems.forEach { (outcome, count) ->
              Row(
                verticalAlignment = Alignment.CenterVertically,
                horizontalArrangement = Arrangement.spacedBy(5.dp),
              ) {
                ToolOutcomeIcon(outcome = outcome)
                Text(
                  text = "$count · ${subagentStatusLabel(outcome)}",
                  style = MaterialTheme.typography.labelSmall,
                  color = toolStatusTint(outcome),
                )
              }
            }
          }
        }
      }
      KepikSymbol(
        glyph = KepikIcons.CARET_RIGHT,
        contentDescription = null,
        size = 16.dp,
        tint = colors.onSurfaceVariant,
        modifier = Modifier.rotate(rotation),
      )
    }
  }
}

@Composable
private fun SubagentCard(
  sessionId: String,
  ordinal: Int,
  agent: SubagentItem,
  shape: RoundedCornerShape,
  onClick: () -> Unit,
) {
  val colors = MaterialTheme.colorScheme
  val outcome = classifySubagentStatus(agent.status)
  val displayName = agent.name?.takeIf { it.isNotBlank() } ?: agent.handle
  val secondary =
    agent.lastTool?.takeIf { outcome == ToolOutcome.Running }?.let { stringResource(R.string.subagent_last_tool, localizedToolVerb(it)) }
      ?: agent.summary?.takeIf { it.isNotBlank() }
      ?: agent.objective?.takeIf { it.isNotBlank() }

  Surface(
    shape = shape,
    color = colors.surfaceContainer,
    contentColor = colors.onSurface,
    modifier =
      Modifier.fillMaxWidth()
        .clip(shape)
        .clickable(onClick = onClick),
  ) {
    Row(
      modifier = Modifier.fillMaxWidth().padding(horizontal = 12.dp, vertical = 10.dp),
      verticalAlignment = Alignment.CenterVertically,
      horizontalArrangement = Arrangement.spacedBy(10.dp),
    ) {
      SubagentAvatar(
        seed = sessionId,
        ordinal = ordinal,
        dark = colors.surface.luminance() < 0.5f,
        size = 34.dp,
      )

      Column(
        modifier = Modifier.weight(1f),
        verticalArrangement = Arrangement.spacedBy(2.dp),
      ) {
        Row(
          verticalAlignment = Alignment.CenterVertically,
          horizontalArrangement = Arrangement.spacedBy(6.dp),
        ) {
          Text(
            text = displayName,
            style = MaterialTheme.typography.titleSmall.copy(fontWeight = FontWeight.SemiBold),
            color = colors.onSurface,
            maxLines = 1,
            overflow = TextOverflow.Ellipsis,
          )
          Text(
            text =
              agent.role?.takeIf { it.isNotBlank() }
                ?: stringResource(R.string.subagent_badge),
            style = MaterialTheme.typography.labelSmall,
            color = colors.onSurfaceVariant,
            maxLines = 1,
            overflow = TextOverflow.Ellipsis,
          )
        }
        secondary?.let { line ->
          Text(
            text = line,
            style = MaterialTheme.typography.bodySmall,
            color = colors.onSurfaceVariant,
            maxLines = 1,
            overflow = TextOverflow.Ellipsis,
          )
        }
      }

      Row(
        verticalAlignment = Alignment.CenterVertically,
        horizontalArrangement = Arrangement.spacedBy(5.dp),
      ) {
        ToolOutcomeIcon(outcome = outcome)
        Text(
          text = subagentStatusLabel(outcome),
          style = MaterialTheme.typography.labelSmall,
          color = toolStatusTint(outcome),
          maxLines = 1,
        )
        KepikSymbol(
          glyph = KepikIcons.CARET_RIGHT,
          contentDescription = null,
          size = 16.dp,
          tint = colors.onSurfaceVariant,
        )
      }
    }
  }
}

// ---------------------------------------------------------------------------
// Inline Notice Row
// ---------------------------------------------------------------------------

@Composable
fun NoticeRow(
  item: TranscriptItem.Notice,
  modifier: Modifier = Modifier,
) {
  val colors = MaterialTheme.colorScheme
  val tint = if (item.error) colors.error else colors.onSurfaceVariant
  val isLong =
    item.detail != null || item.text.length > 220 || item.text.lines().size > 4
  var expanded by rememberSaveable(item.id) { mutableStateOf(false) }

  Row(
    modifier =
      modifier
        .fillMaxWidth()
        .clip(RoundedCornerShape(10.dp))
        .clickable(enabled = isLong) { expanded = !expanded }
        .padding(horizontal = 4.dp, vertical = 4.dp),
    verticalAlignment = Alignment.Top,
    horizontalArrangement = Arrangement.spacedBy(10.dp),
  ) {
    KepikSymbol(
      glyph = if (item.error) KepikIcons.WARNING else KepikIcons.INFO,
      contentDescription = null,
      size = 18.dp,
      tint = tint,
      modifier = Modifier.padding(top = 2.dp),
    )
    Column(modifier = Modifier.weight(1f), verticalArrangement = Arrangement.spacedBy(2.dp)) {
      Text(
        text = item.text,
        style = MaterialTheme.typography.bodyMedium,
        color = tint,
        maxLines = if (expanded || !isLong) Int.MAX_VALUE else 4,
        overflow = TextOverflow.Ellipsis,
      )
      item.detail?.let { detail ->
        Text(
          text =
            if (expanded) workspaceLocalizedText("Hide details", "Masquer les détails")
            else workspaceLocalizedText("Show details", "Afficher les détails"),
          style = MaterialTheme.typography.labelMedium,
          color = colors.primary,
        )
        if (expanded) {
          SelectionContainer {
            Text(
              text = detail,
              style = MaterialTheme.typography.bodySmall,
              color = colors.onSurfaceVariant,
            )
          }
        }
      }
    }
  }
}

/** Why the reply does not go on yet. It goes away when Kepik calls the service again. */
@Composable
fun ProviderRetryRow(retry: ProviderRetry, modifier: Modifier = Modifier) {
  val color = MaterialTheme.colorScheme.onSurfaceVariant
  Row(
    modifier =
      modifier
        .fillMaxWidth()
        .padding(horizontal = 4.dp, vertical = 4.dp)
        .semantics { liveRegion = LiveRegionMode.Polite },
    verticalAlignment = Alignment.Top,
    horizontalArrangement = Arrangement.spacedBy(10.dp),
  ) {
    KepikSymbol(
      glyph = KepikIcons.CLOCK,
      contentDescription = null,
      size = 18.dp,
      tint = color,
      modifier = Modifier.padding(top = 2.dp),
    )
    Text(
      text = retry.label(),
      style = MaterialTheme.typography.bodyMedium,
      color = color,
      modifier = Modifier.weight(1f),
    )
  }
}

@Composable
fun ReportProblemRow(
  onClick: () -> Unit,
  modifier: Modifier = Modifier,
) {
  val colors = MaterialTheme.colorScheme
  Row(
    modifier = modifier.fillMaxWidth().padding(start = 28.dp, top = 2.dp, bottom = 4.dp),
  ) {
    Surface(
      onClick = onClick,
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
          glyph = KepikIcons.ARROW_SQUARE_OUT,
          contentDescription = null,
          size = 14.dp,
          tint = colors.onSurfaceVariant,
        )
        Text(
          text = stringResource(R.string.report_problem),
          style = MaterialTheme.typography.labelMedium,
          maxLines = 1,
        )
      }
    }
  }
}

// ---------------------------------------------------------------------------
// Plan Bar
// ---------------------------------------------------------------------------

@Composable
fun PlanBar(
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
        targetValue = if (expanded) 90f else 0f,
        animationSpec = if (reducedMotion) snap() else KepikMotion.fastSpatial(),
        label = "plan-bar-chevron",
      )
    val activePreview =
      plan.activeStep?.text
        ?: plan.steps.firstOrNull { it.status == PlanStepStatus.Blocked || it.status == PlanStepStatus.Pending }?.text
        ?: plan.notes.firstOrNull()?.text
        ?: stringResource(R.string.plan_title)
    val toggleDesc =
      if (expanded) stringResource(R.string.plan_collapse) else stringResource(R.string.plan_expand)

    Surface(
      shape = RoundedCornerShape(16.dp),
      color = colors.surfaceContainerHigh,
      contentColor = colors.onSurface,
      modifier = Modifier.fillMaxWidth().padding(bottom = 2.dp),
    ) {
      Column(modifier = Modifier.fillMaxWidth()) {
        Row(
          modifier =
            Modifier.fillMaxWidth()
              .clip(RoundedCornerShape(18.dp))
              .clickable(onClick = onToggleExpanded)
              .semantics { contentDescription = toggleDesc }
              .padding(horizontal = 14.dp, vertical = 10.dp),
          verticalAlignment = Alignment.CenterVertically,
          horizontalArrangement = Arrangement.spacedBy(8.dp),
        ) {
          Text(
            text = activePreview,
            style = MaterialTheme.typography.titleSmall,
            color = colors.onSurface,
            maxLines = 1,
            overflow = TextOverflow.Ellipsis,
            modifier = Modifier.weight(1f),
          )
          if (plan.steps.isNotEmpty()) {
            Surface(
              shape = CircleShape,
              color = colors.secondaryContainer,
              contentColor = colors.onSecondaryContainer,
            ) {
              Text(
                text = "${plan.completedCount}/${plan.steps.size}",
                style = KepikTextStyles.Mono,
                maxLines = 1,
                modifier = Modifier.padding(horizontal = 8.dp, vertical = 2.dp),
              )
            }
          }
          KepikSymbol(
            glyph = KepikIcons.CARET_RIGHT,
            contentDescription = null,
            size = 16.dp,
            tint = colors.onSurfaceVariant,
            modifier =
              Modifier.rotate(if (reducedMotion) (if (expanded) 90f else 0f) else chevronRotation),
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
                PlanBarStepRow(step = step)
              }
              if (plan.notes.isNotEmpty()) {
                PlanWorkingNotes(notes = plan.notes)
              }
            }
          }
        }
      }
    }
  }
}

@Composable
private fun PlanBarStepRow(step: PlanStep) {
  val colors = MaterialTheme.colorScheme
  val extended = KepikTheme.colors
  val isDone = step.status == PlanStepStatus.Done
  val isActive = step.status == PlanStepStatus.Active

  val (glyph, tint, filled) =
    when (step.status) {
      PlanStepStatus.Done -> Triple(KepikIcons.CHECK_CIRCLE, extended.success, true)
      PlanStepStatus.Active -> Triple(KepikIcons.HOURGLASS_SIMPLE, colors.primary, false)
      PlanStepStatus.Blocked -> Triple(KepikIcons.WARNING, extended.warning, false)
      PlanStepStatus.Pending -> Triple(KepikIcons.CLOCK, colors.onSurfaceVariant, false)
    }

  Row(
    modifier = Modifier.fillMaxWidth(),
    verticalAlignment = Alignment.Top,
    horizontalArrangement = Arrangement.spacedBy(10.dp),
  ) {
    KepikSymbol(
      glyph = glyph,
      contentDescription = null,
      size = 16.dp,
      tint = tint,
      filled = filled,
      modifier = Modifier.padding(top = 2.dp),
    )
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
private fun PlanWorkingNotes(notes: List<WorkingNote>) {
  val colors = MaterialTheme.colorScheme
  Surface(
    shape = RoundedCornerShape(12.dp),
    color = colors.surfaceContainerLow,
    contentColor = colors.onSurfaceVariant,
    modifier = Modifier.fillMaxWidth().padding(top = 2.dp),
  ) {
    Column(
      modifier = Modifier.fillMaxWidth().padding(horizontal = 10.dp, vertical = 8.dp),
      verticalArrangement = Arrangement.spacedBy(4.dp),
    ) {
      notes.forEach { note ->
        Text(
          text = note.text,
          style = MaterialTheme.typography.bodySmall,
          color = colors.onSurfaceVariant,
        )
      }
    }
  }
}

// ---------------------------------------------------------------------------
// Queued Items Strip
// ---------------------------------------------------------------------------

@Composable
fun QueuedItemsStrip(
  items: List<QueueItem>,
  onEdit: (String, String) -> Unit,
  onCancel: (String) -> Unit,
  modifier: Modifier = Modifier,
) {
  if (items.isEmpty()) return
  val colors = MaterialTheme.colorScheme
  var editingTarget by remember { mutableStateOf<QueueItem?>(null) }

  editingTarget?.let { target ->
    EditQueuedItemDialog(
      item = target,
      onDismiss = { editingTarget = null },
      onConfirm = { updated ->
        editingTarget = null
        onEdit(target.qid, updated)
      },
    )
  }

  Column(
    modifier = modifier.fillMaxWidth(),
    verticalArrangement = Arrangement.spacedBy(4.dp),
  ) {
    items.forEachIndexed { index, item ->
      Surface(
        shape = segmentedRowShape(index, items.size),
        color = colors.surfaceContainer,
        contentColor = colors.onSurface,
        border = BorderStroke(1.dp, KepikTheme.colors.hairline),
        modifier = Modifier.fillMaxWidth(),
      ) {
        Row(
          modifier = Modifier.fillMaxWidth().padding(start = 12.dp, end = 4.dp, top = 4.dp, bottom = 4.dp),
          verticalAlignment = Alignment.CenterVertically,
          horizontalArrangement = Arrangement.spacedBy(8.dp),
        ) {
          Box(modifier = Modifier.size(6.dp).background(colors.primary, CircleShape))
          when {
            item.text.isBlank() && item.attachments.isNotEmpty() -> {
              val firstName = item.attachments.first().name
              val extraCount = item.attachments.size - 1
              val label = if (extraCount > 0) "$firstName (+$extraCount)" else firstName
              Row(
                modifier = Modifier.weight(1f),
                verticalAlignment = Alignment.CenterVertically,
                horizontalArrangement = Arrangement.spacedBy(5.dp),
              ) {
                KepikSymbol(
                  glyph = KepikIcons.PAPERCLIP,
                  contentDescription = null,
                  size = 14.dp,
                  tint = colors.onSurfaceVariant,
                )
                Text(
                  text = label,
                  style = MaterialTheme.typography.bodySmall,
                  color = colors.onSurface,
                  maxLines = 1,
                  overflow = TextOverflow.Ellipsis,
                  modifier = Modifier.weight(1f, fill = false),
                )
              }
            }

            item.text.isNotBlank() && item.attachments.isNotEmpty() -> {
              val count = item.attachments.size
              val attachDesc =
                if (count == 1) stringResource(R.string.queue_attachment_one)
                else stringResource(R.string.queue_attachment_many, count)
              Row(
                modifier = Modifier.weight(1f),
                verticalAlignment = Alignment.CenterVertically,
                horizontalArrangement = Arrangement.spacedBy(6.dp),
              ) {
                Text(
                  text = item.text,
                  style = MaterialTheme.typography.bodySmall,
                  color = colors.onSurface,
                  maxLines = 2,
                  overflow = TextOverflow.Ellipsis,
                  modifier = Modifier.weight(1f, fill = false),
                )
                Surface(
                  shape = CircleShape,
                  color = colors.secondaryContainer,
                  contentColor = colors.onSecondaryContainer,
                ) {
                  Row(
                    modifier = Modifier.padding(horizontal = 7.dp, vertical = 2.dp),
                    verticalAlignment = Alignment.CenterVertically,
                    horizontalArrangement = Arrangement.spacedBy(3.dp),
                  ) {
                    KepikSymbol(
                      glyph = KepikIcons.PAPERCLIP,
                      contentDescription = attachDesc,
                      size = 12.dp,
                      tint = colors.onSecondaryContainer,
                    )
                    Text(
                      text = count.toString(),
                      style = MaterialTheme.typography.labelSmall,
                      color = colors.onSecondaryContainer,
                      maxLines = 1,
                    )
                  }
                }
              }
            }

            else -> {
              Text(
                text = item.text,
                style = MaterialTheme.typography.bodySmall,
                color = colors.onSurface,
                maxLines = 2,
                overflow = TextOverflow.Ellipsis,
                modifier = Modifier.weight(1f),
              )
            }
          }
          IconButton(
            onClick = { editingTarget = item },
            modifier = Modifier.size(32.dp),
          ) {
            KepikSymbol(
              glyph = KepikIcons.PENCIL_SIMPLE,
              contentDescription = workspaceLocalizedText("Edit", "Modifier"),
              size = 15.dp,
              tint = colors.onSurfaceVariant,
            )
          }
          IconButton(
            onClick = { onCancel(item.qid) },
            modifier = Modifier.size(32.dp),
          ) {
            KepikSymbol(
              glyph = KepikIcons.X,
              contentDescription = stringResource(R.string.action_cancel),
              size = 15.dp,
              tint = colors.onSurfaceVariant,
            )
          }
        }
      }
    }
  }
}

@Composable
private fun EditQueuedItemDialog(
  item: QueueItem,
  onDismiss: () -> Unit,
  onConfirm: (String) -> Unit,
) {
  var draft by remember(item.qid) { mutableStateOf(item.text) }
  AlertDialog(
    onDismissRequest = onDismiss,
    title = { Text(workspaceLocalizedText("Edit queued message", "Modifier le message en file")) },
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

// ---------------------------------------------------------------------------
// Gate Dock (Approval & Ask)
// ---------------------------------------------------------------------------

@Composable
fun GateDock(
  gates: List<PendingGate>,
  gateBusy: Set<String>,
  connected: Boolean,
  onApproveDecision: (String, String) -> Unit,
  onDeny: (String) -> Unit,
  onAnswer: (String, String) -> Unit,
  onDismissAsk: (String) -> Unit,
  modifier: Modifier = Modifier,
  onSwitchToFullAccess: (() -> Unit)? = null,
) {
  val gate = gates.firstOrNull() ?: return
  val colors = MaterialTheme.colorScheme
  val busy = gate.gateId in gateBusy
  val isApproval = gate.kind == GateKind.Approval

  Surface(
    shape = RoundedCornerShape(22.dp),
    color = colors.surfaceContainerLow,
    contentColor = colors.onSurface,
    border = BorderStroke(1.dp, colors.outlineVariant.copy(alpha = 0.7f)),
    modifier = modifier.fillMaxWidth(),
  ) {
    Column(
      modifier =
        Modifier.fillMaxWidth()
          .heightIn(max = 472.dp)
          .verticalScroll(rememberScrollState())
          .padding(horizontal = 16.dp, vertical = 14.dp),
      verticalArrangement = Arrangement.spacedBy(10.dp),
    ) {
      Row(
        verticalAlignment = Alignment.CenterVertically,
        horizontalArrangement = Arrangement.spacedBy(8.dp),
      ) {
        KepikSymbol(
          glyph = if (isApproval) KepikIcons.LOCK else KepikIcons.INFO,
          contentDescription = null,
          size = 18.dp,
          tint = colors.primary,
        )
        Text(
          text =
            if (isApproval) stringResource(R.string.gate_approval_title)
            else stringResource(R.string.gate_ask_title),
          style = MaterialTheme.typography.titleSmall.copy(fontWeight = FontWeight.SemiBold),
          color = colors.primary,
          modifier = Modifier.weight(1f).semantics { heading() },
        )
        if (gates.size > 1) {
          Surface(
            shape = CircleShape,
            color = colors.primaryContainer,
            contentColor = colors.onPrimaryContainer,
          ) {
            Text(
              text = "1/${gates.size}",
              style = KepikTextStyles.Mono,
              modifier = Modifier.padding(horizontal = 7.dp, vertical = 2.dp),
            )
          }
        }
      }

      if (gate.description.isNotBlank()) {
        MarkdownText(
          blocks = remember(gate.description) { MarkdownParser.parse(gate.description) },
          color = colors.onSurface,
        )
      }

      if (!gate.preview.isNullOrBlank()) {
        Box(
          modifier =
            Modifier.fillMaxWidth()
              .heightIn(max = 152.dp)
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

      if (isApproval) {
        GateApprovalActions(
          gate = gate,
          busy = busy,
          connected = connected,
          onApproveDecision = onApproveDecision,
          onDeny = onDeny,
          onSwitchToFullAccess = onSwitchToFullAccess,
        )
      } else {
        GateAskActions(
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

@Composable
private fun GateApprovalActions(
  gate: PendingGate,
  busy: Boolean,
  connected: Boolean,
  onApproveDecision: (String, String) -> Unit,
  onDeny: (String) -> Unit,
  onSwitchToFullAccess: (() -> Unit)? = null,
) {
  val colors = MaterialTheme.colorScheme
  Column(
    modifier = Modifier.fillMaxWidth(),
    verticalArrangement = Arrangement.spacedBy(8.dp),
  ) {
    Row(
      modifier = Modifier.fillMaxWidth(),
      horizontalArrangement = Arrangement.spacedBy(8.dp),
      verticalAlignment = Alignment.CenterVertically,
    ) {
      OutlinedButton(
        onClick = { onDeny(gate.gateId) },
        enabled = connected && !busy,
        shape = CircleShape,
        modifier = Modifier.weight(1f).height(44.dp),
      ) {
        Text(
          text = stringResource(R.string.gate_deny),
          maxLines = 1,
          overflow = TextOverflow.Ellipsis,
        )
      }
      Button(
        onClick = { onApproveDecision(gate.gateId, ApprovalDecision.ALLOW) },
        enabled = connected && !busy,
        shape = CircleShape,
        modifier = Modifier.weight(1f).height(44.dp),
      ) {
        if (busy) {
          CircularProgressIndicator(
            modifier = Modifier.size(16.dp),
            strokeWidth = 2.dp,
            color = colors.onPrimary,
          )
          Spacer(modifier = Modifier.width(6.dp))
        }
        Text(
          text = stringResource(R.string.gate_allow_once),
          maxLines = 1,
          overflow = TextOverflow.Ellipsis,
        )
      }
    }
    gate.scopeLabel?.takeIf { it.isNotBlank() }?.let { scope ->
      FilledTonalButton(
        onClick = { onApproveDecision(gate.gateId, ApprovalDecision.ALLOW_SIMILAR) },
        enabled = connected && !busy,
        shape = CircleShape,
        modifier = Modifier.fillMaxWidth().height(42.dp),
      ) {
        Text(
          text = stringResource(R.string.gate_always_allow_scope, scope),
          maxLines = 1,
          overflow = TextOverflow.Ellipsis,
        )
      }
    }
    if (onSwitchToFullAccess != null) {
      TextButton(
        onClick = onSwitchToFullAccess,
        enabled = connected && !busy,
        shape = CircleShape,
        modifier = Modifier.fillMaxWidth().height(38.dp),
      ) {
        Text(
          text = stringResource(R.string.gate_switch_full_access),
          style = MaterialTheme.typography.labelLarge,
          color = colors.onSurfaceVariant,
          maxLines = 1,
          overflow = TextOverflow.Ellipsis,
        )
      }
    }
  }
}

@OptIn(ExperimentalLayoutApi::class)
@Composable
private fun GateAskActions(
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
            workspaceLocalizedText("Other answer…", "Autre réponse…")
          } else {
            stringResource(R.string.gate_answer_placeholder)
          },
        )
      },
      maxLines = 4,
      enabled = connected && !busy,
      shape = RoundedCornerShape(16.dp),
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
      ) {
        Text(stringResource(R.string.gate_send_answer))
      }
    }
  }
}
