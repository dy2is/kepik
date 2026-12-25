package dev.kepik.mobile.ui.session

import android.content.ClipData
import androidx.compose.animation.AnimatedVisibility
import androidx.compose.animation.EnterTransition
import androidx.compose.animation.ExitTransition
import androidx.compose.animation.core.animateFloatAsState
import androidx.compose.animation.expandVertically
import androidx.compose.animation.fadeIn
import androidx.compose.animation.fadeOut
import androidx.compose.animation.scaleIn
import androidx.compose.animation.scaleOut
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
import androidx.compose.foundation.layout.IntrinsicSize
import androidx.compose.foundation.layout.PaddingValues
import androidx.compose.foundation.layout.Row
import androidx.compose.foundation.layout.Spacer
import androidx.compose.foundation.layout.fillMaxHeight
import androidx.compose.foundation.layout.fillMaxSize
import androidx.compose.foundation.layout.fillMaxWidth
import androidx.compose.foundation.layout.height
import androidx.compose.foundation.layout.heightIn
import androidx.compose.foundation.layout.padding
import androidx.compose.foundation.layout.size
import androidx.compose.foundation.layout.width
import androidx.compose.foundation.layout.widthIn
import androidx.compose.foundation.lazy.LazyColumn
import androidx.compose.foundation.lazy.LazyListState
import androidx.compose.foundation.lazy.itemsIndexed
import androidx.compose.foundation.rememberScrollState
import androidx.compose.foundation.shape.CircleShape
import androidx.compose.foundation.shape.RoundedCornerShape
import androidx.compose.foundation.text.selection.SelectionContainer
import androidx.compose.foundation.verticalScroll
import androidx.compose.material3.AlertDialog
import androidx.compose.material3.ButtonDefaults
import androidx.compose.material3.CircularProgressIndicator
import androidx.compose.material3.ExperimentalMaterial3ExpressiveApi
import androidx.compose.material3.HorizontalDivider
import androidx.compose.material3.Icon
import androidx.compose.material3.LoadingIndicator
import androidx.compose.material3.MaterialTheme
import androidx.compose.material3.OutlinedButton
import androidx.compose.material3.OutlinedTextField
import androidx.compose.material3.Surface
import androidx.compose.material3.Text
import androidx.compose.material3.TextButton
import androidx.compose.runtime.Composable
import androidx.compose.runtime.LaunchedEffect
import androidx.compose.runtime.derivedStateOf
import androidx.compose.runtime.getValue
import androidx.compose.runtime.mutableStateOf
import androidx.compose.runtime.remember
import androidx.compose.runtime.rememberCoroutineScope
import androidx.compose.runtime.saveable.rememberSaveable
import androidx.compose.runtime.setValue
import androidx.compose.runtime.snapshotFlow
import androidx.compose.ui.Alignment
import androidx.compose.ui.Modifier
import androidx.compose.ui.draw.clip
import androidx.compose.ui.draw.rotate
import androidx.compose.ui.graphics.Brush
import androidx.compose.ui.graphics.Color
import androidx.compose.ui.graphics.vector.ImageVector
import androidx.compose.ui.platform.ClipEntry
import androidx.compose.ui.platform.LocalClipboard
import androidx.compose.ui.res.stringResource
import androidx.compose.ui.semantics.contentDescription
import androidx.compose.ui.semantics.semantics
import androidx.compose.ui.text.font.FontWeight
import androidx.compose.ui.text.style.TextOverflow
import androidx.compose.ui.unit.Dp
import androidx.compose.ui.unit.dp
import androidx.compose.ui.unit.sp
import dev.kepik.mobile.R
import dev.kepik.mobile.data.ConnectionState as DataConnectionState
import dev.kepik.mobile.data.SubagentItem
import dev.kepik.mobile.ui.components.KepikGlyphs
import dev.kepik.mobile.ui.components.Monogram
import dev.kepik.mobile.ui.components.StreamingCursor
import dev.kepik.mobile.ui.theme.KepikMotion
import dev.kepik.mobile.ui.theme.KepikShapes
import dev.kepik.mobile.ui.theme.KepikTextStyles
import dev.kepik.mobile.ui.theme.KepikTheme
import kotlinx.coroutines.delay
import kotlinx.coroutines.launch

/**
 * Virtualized transcript list with grouped tool bursts, incremental streaming Markdown,
 * message action bars, subagent chips, sticky-bottom smooth scrolling, and a floating
 * jump-to-latest badge FAB.
 */
@Composable
fun SessionTranscriptList(
  state: SessionUiState,
  actions: SessionActions,
  listState: LazyListState,
  contentTop: Dp,
  contentBottom: Dp,
  reducedMotion: Boolean,
  modifier: Modifier = Modifier,
) {
  val items = state.transcript.items
  val entries = remember(items) { groupTranscriptEntries(items) }
  val scope = rememberCoroutineScope()
  var stickyFollow by remember { mutableStateOf(true) }
  var initialScrollDone by remember { mutableStateOf(false) }

  val isAtBottom by remember {
    derivedStateOf {
      val info = listState.layoutInfo
      if (info.totalItemsCount == 0) return@derivedStateOf true
      val lastVisibleIndex = info.visibleItemsInfo.lastOrNull()?.index ?: 0
      !listState.canScrollForward || lastVisibleIndex >= info.totalItemsCount - 2
    }
  }
  val showFab = !isAtBottom && entries.isNotEmpty()

  LaunchedEffect(listState) {
    snapshotFlow { listState.isScrollInProgress to isAtBottom }.collect { (scrolling, atBottom) ->
      if (scrolling && !atBottom) {
        stickyFollow = false
      } else if (!scrolling && atBottom) {
        stickyFollow = true
      }
    }
  }

  val lastAssistant = items.lastOrNull() as? TranscriptItem.Assistant
  val streamingLength = lastAssistant?.takeIf { it.streaming }?.text?.length ?: 0
  val hasSubagents = state.transcript.subagents.isNotEmpty()

  LaunchedEffect(entries.size, streamingLength, hasSubagents) {
    if (entries.isEmpty()) return@LaunchedEffect
    val targetIndex = (listState.layoutInfo.totalItemsCount - 1).coerceAtLeast(0)
    if (!initialScrollDone) {
      listState.scrollToItem(targetIndex)
      initialScrollDone = true
    } else if (stickyFollow) {
      listState.animateScrollToItem(targetIndex)
    }
  }

  val headerItemCount =
    (if (state.hasEarlier) 1 else 0) + (if (state.attachError != null) 1 else 0)

  val unreadCountBelow by remember(entries, headerItemCount) {
    derivedStateOf {
      val info = listState.layoutInfo
      val lastVisible = info.visibleItemsInfo.lastOrNull()?.index ?: -1
      val lastEntryIndex = (lastVisible - headerItemCount).coerceAtMost(entries.lastIndex)
      var count = 0
      for (idx in (lastEntryIndex + 1)..entries.lastIndex) {
        when (val entry = entries[idx]) {
          is TranscriptEntry.ToolBurst -> count += 1
          is TranscriptEntry.Single ->
            when (entry.item) {
              is TranscriptItem.User,
              is TranscriptItem.Assistant,
              is TranscriptItem.Gate -> count += 1
              else -> Unit
            }
        }
      }
      count.coerceAtLeast(1)
    }
  }

  Box(modifier = modifier) {
    if (entries.isEmpty() && state.attachError == null) {
      EmptyTranscript(
        state = state,
        actions = actions,
        modifier =
          Modifier.fillMaxSize()
            .padding(top = contentTop, bottom = contentBottom)
            .padding(horizontal = 32.dp),
      )
    } else {
      LazyColumn(
        state = listState,
        modifier = Modifier.fillMaxSize(),
        contentPadding =
          PaddingValues(
            top = contentTop + 8.dp,
            bottom = contentBottom + if (showFab) 64.dp else 12.dp,
          ),
      ) {
        if (state.hasEarlier) {
          item(key = "load-earlier") {
            LoadEarlierRow(
              loading = state.loadingEarlier,
              onClick = actions.onLoadEarlier,
              modifier = Modifier.fillMaxWidth().padding(horizontal = 16.dp, vertical = 6.dp),
            )
          }
        }

        state.attachError?.let { message ->
          item(key = "attach-error") {
            AttachErrorCard(
              message = message,
              onRetry = actions.onRefresh,
              modifier =
                Modifier.padding(horizontal = 16.dp, vertical = 8.dp)
                  .then(if (reducedMotion) Modifier else Modifier.animateItem()),
            )
          }
        }

        itemsIndexed(
          items = entries,
          key = { _, entry -> entry.stableId },
        ) { index, entry ->
          val previousItem = (entries.getOrNull(index - 1) as? TranscriptEntry.Single)?.item
          val currentItem = (entry as? TranscriptEntry.Single)?.item
          if (currentItem is TranscriptItem.User && index > 0 && previousItem !is TranscriptItem.User) {
            Spacer(modifier = Modifier.height(10.dp))
            HorizontalDivider(
              modifier = Modifier.padding(horizontal = 20.dp, vertical = 8.dp),
              color = MaterialTheme.colorScheme.outlineVariant.copy(alpha = 0.4f),
            )
          }

          val showAuthor =
            currentItem is TranscriptItem.Assistant &&
              (index == 0 || previousItem is TranscriptItem.User)

          val rowModifier = if (reducedMotion) Modifier else Modifier.animateItem()
          when (entry) {
            is TranscriptEntry.ToolBurst ->
              ToolBurstCard(
                burst = entry,
                reducedMotion = reducedMotion,
                modifier = rowModifier,
              )
            is TranscriptEntry.Single ->
              SingleTranscriptRow(
                item = entry.item,
                state = state,
                actions = actions,
                reducedMotion = reducedMotion,
                showAuthor = showAuthor,
                modifier = rowModifier,
              )
          }
        }

        if (hasSubagents) {
          item(key = "subagents-row") {
            SubagentChipsRow(
              subagents = state.transcript.subagents,
              modifier = Modifier.padding(horizontal = 16.dp, vertical = 8.dp),
            )
          }
        }

        item(key = "bottom-anchor") { Spacer(Modifier.height(4.dp)) }
      }
    }

    // Subtle bottom fade into background behind the floating dock
    Box(
      modifier =
        Modifier.align(Alignment.BottomCenter)
          .fillMaxWidth()
          .height(contentBottom.coerceAtLeast(16.dp))
          .background(
            Brush.verticalGradient(
              listOf(Color.Transparent, MaterialTheme.colorScheme.background.copy(alpha = 0.9f)),
            ),
          ),
    )

    AnimatedVisibility(
      visible = showFab,
      enter =
        if (reducedMotion) EnterTransition.None
        else fadeIn(KepikMotion.fastEffects()) + scaleIn(KepikMotion.fastSpatial(), initialScale = 0.88f),
      exit =
        if (reducedMotion) ExitTransition.None
        else fadeOut(KepikMotion.fastEffects()) + scaleOut(KepikMotion.fastSpatial(), targetScale = 0.88f),
      modifier =
        Modifier.align(Alignment.BottomEnd)
          .padding(end = 16.dp, bottom = contentBottom + 10.dp),
    ) {
      ScrollToBottomFab(
        count = unreadCountBelow,
        onClick = {
          stickyFollow = true
          scope.launch {
            val targetIndex = (listState.layoutInfo.totalItemsCount - 1).coerceAtLeast(0)
            listState.animateScrollToItem(targetIndex)
          }
        },
      )
    }
  }
}

@Composable
private fun SingleTranscriptRow(
  item: TranscriptItem,
  state: SessionUiState,
  actions: SessionActions,
  reducedMotion: Boolean,
  showAuthor: Boolean,
  modifier: Modifier = Modifier,
) {
  Box(modifier = modifier.fillMaxWidth()) {
    when (item) {
      is TranscriptItem.User ->
        UserBubble(
          item = item,
          connected = state.connected,
          onEditTurn = actions.onEditTurn,
        )
      is TranscriptItem.Assistant ->
        AssistantBlock(
          item = item,
          showAuthor = showAuthor,
          connected = state.connected,
          actionBusy = state.actionBusy,
          onForkTurn = actions.onForkTurn,
          onOverrideRefusal = actions.onOverrideRefusal,
        )
      is TranscriptItem.Thinking ->
        ThinkingRow(
          item = item,
          reducedMotion = reducedMotion,
        )
      is TranscriptItem.Tool ->
        ToolRow(
          item = item,
          reducedMotion = reducedMotion,
        )
      is TranscriptItem.Gate ->
        GateCard(
          gate = item.gate,
          busy = item.gate.gateId in state.gateBusy,
          connected = state.connected,
          reducedMotion = reducedMotion,
          onApproveDecision = actions.onApproveDecision,
          onDeny = actions.onDeny,
          onAnswer = actions.onAnswer,
          onDismissAsk = actions.onDismissAsk,
        )
      is TranscriptItem.Notice -> NoticeRow(item)
    }
  }
}

@OptIn(ExperimentalFoundationApi::class)
@Composable
private fun UserBubble(
  item: TranscriptItem.User,
  connected: Boolean,
  onEditTurn: (String, String) -> Unit,
) {
  var showActions by rememberSaveable(item.id) { mutableStateOf(false) }
  var editing by remember { mutableStateOf(false) }
  var copied by remember { mutableStateOf(false) }
  val clipboard = LocalClipboard.current
  val scope = rememberCoroutineScope()

  LaunchedEffect(copied) {
    if (copied) {
      delay(1_600)
      copied = false
    }
  }

  if (editing && item.turnId != null) {
    EditTurnDialog(
      initialText = item.text,
      onDismiss = { editing = false },
      onConfirm = { updated ->
        editing = false
        showActions = false
        onEditTurn(item.turnId, updated)
      },
    )
  }

  BoxWithConstraints(
    modifier = Modifier.fillMaxWidth().padding(horizontal = 16.dp, vertical = 8.dp),
  ) {
    val maxBubbleWidth = maxWidth * 0.85f
    Column(
      modifier = Modifier.fillMaxWidth(),
      horizontalAlignment = Alignment.End,
      verticalArrangement = Arrangement.spacedBy(6.dp),
    ) {
      Surface(
        shape = KepikShapes.Bubble,
        color = MaterialTheme.colorScheme.primaryContainer,
        contentColor = MaterialTheme.colorScheme.onPrimaryContainer,
        tonalElevation = 1.dp,
        modifier =
          Modifier.widthIn(max = maxBubbleWidth)
            .clip(KepikShapes.Bubble)
            .combinedClickable(
              onClick = { showActions = !showActions },
              onLongClick = { showActions = true },
            ),
      ) {
        Text(
          text = item.text,
          style = MaterialTheme.typography.bodyLarge.copy(lineHeight = 25.sp),
          modifier = Modifier.padding(horizontal = 18.dp, vertical = 12.dp),
        )
      }

      AnimatedVisibility(visible = showActions) {
        Row(
          horizontalArrangement = Arrangement.spacedBy(6.dp),
          verticalAlignment = Alignment.CenterVertically,
        ) {
          ActionChipButton(
            icon = if (copied) KepikGlyphs.Check else KepikGlyphs.Copy,
            label =
              if (copied) stringResource(R.string.action_copied)
              else stringResource(R.string.action_copy),
            onClick = {
              scope.launch {
                clipboard.setClipEntry(
                  ClipEntry(ClipData.newPlainText("Message", item.text)),
                )
                copied = true
              }
            },
          )
          if (item.turnId != null && connected) {
            ActionChipButton(
              icon = KepikGlyphs.Edit,
              label = localizedText("Edit", "Modifier"),
              onClick = { editing = true },
            )
          }
        }
      }
    }
  }
}

@Composable
private fun EditTurnDialog(
  initialText: String,
  onDismiss: () -> Unit,
  onConfirm: (String) -> Unit,
) {
  var draft by remember(initialText) { mutableStateOf(initialText) }
  AlertDialog(
    onDismissRequest = onDismiss,
    title = { Text(localizedText("Edit prompt", "Modifier le message")) },
    text = {
      OutlinedTextField(
        value = draft,
        onValueChange = { draft = it },
        modifier = Modifier.fillMaxWidth(),
        maxLines = 6,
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
private fun AssistantBlock(
  item: TranscriptItem.Assistant,
  showAuthor: Boolean,
  connected: Boolean,
  actionBusy: Boolean,
  onForkTurn: (String) -> Unit,
  onOverrideRefusal: (String?) -> Unit,
) {
  val blocks = rememberIncrementalMarkdown(item.id, item.text)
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
      Modifier.fillMaxWidth()
        .padding(
          start = 20.dp,
          end = 20.dp,
          top = if (showAuthor) 20.dp else 10.dp,
          bottom = 12.dp,
        ),
    verticalArrangement = Arrangement.spacedBy(8.dp),
  ) {
    if (showAuthor) {
      Row(
        verticalAlignment = Alignment.CenterVertically,
        horizontalArrangement = Arrangement.spacedBy(9.dp),
      ) {
        Monogram(name = "Kepik", size = 22.dp)
        Text(
          text = "Kepik",
          style = MaterialTheme.typography.labelMedium,
          color = MaterialTheme.colorScheme.onSurfaceVariant,
        )
        if (item.streaming) {
          StreamingCursor(modifier = Modifier.padding(start = 2.dp))
        }
      }
    }

    if (item.text.isBlank()) {
      if (item.streaming) {
        StreamingCursor(modifier = Modifier.padding(start = 2.dp))
      }
    } else {
      SelectionContainer {
        MarkdownText(
          blocks = blocks,
          color = MaterialTheme.colorScheme.onSurface,
          streamingCursor = item.streaming,
        )
      }
    }

    if (!item.streaming && item.text.isNotBlank()) {
      Row(
        modifier = Modifier.padding(top = 2.dp),
        horizontalArrangement = Arrangement.spacedBy(6.dp),
        verticalAlignment = Alignment.CenterVertically,
      ) {
        ActionChipButton(
          icon = if (copied) KepikGlyphs.Check else KepikGlyphs.Copy,
          label =
            if (copied) stringResource(R.string.action_copied)
            else stringResource(R.string.action_copy),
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
          ActionChipButton(
            icon = KepikGlyphs.Branch,
            label = localizedText("Branch", "Branche"),
            onClick = { onForkTurn(item.turnId) },
          )
        }
        if (connected && !actionBusy) {
          ActionChipButton(
            icon = KepikGlyphs.Refresh,
            label = stringResource(R.string.action_retry),
            onClick = { onOverrideRefusal(item.turnId) },
          )
        }
      }
    }
  }
}

@Composable
private fun ActionChipButton(
  icon: ImageVector,
  label: String,
  onClick: () -> Unit,
) {
  val colors = MaterialTheme.colorScheme
  Surface(
    shape = CircleShape,
    color = colors.surfaceContainerLow,
    contentColor = colors.onSurfaceVariant,
    border = BorderStroke(1.dp, KepikTheme.colors.hairline),
    modifier = Modifier.clip(CircleShape).clickable(onClick = onClick),
  ) {
    Row(
      modifier = Modifier.padding(horizontal = 10.dp, vertical = 5.dp),
      verticalAlignment = Alignment.CenterVertically,
      horizontalArrangement = Arrangement.spacedBy(4.dp),
    ) {
      Icon(
        imageVector = icon,
        contentDescription = null,
        modifier = Modifier.size(13.dp),
      )
      Text(
        text = label,
        style = MaterialTheme.typography.labelSmall,
        maxLines = 1,
      )
    }
  }
}

private class IncrementalMarkdownCache(
  var lastText: String = "",
  var lastBlocks: List<MarkdownBlock> = emptyList(),
)

@Composable
private fun rememberIncrementalMarkdown(itemId: String, text: String): List<MarkdownBlock> {
  val cache = remember(itemId) { IncrementalMarkdownCache() }
  return remember(itemId, text) {
    val updated = MarkdownParser.parseIncremental(text, cache.lastText, cache.lastBlocks)
    cache.lastText = text
    cache.lastBlocks = updated
    updated
  }
}

@Composable
private fun ThinkingRow(
  item: TranscriptItem.Thinking,
  reducedMotion: Boolean,
) {
  var expanded by rememberSaveable(item.id) { mutableStateOf(false) }
  val colors = MaterialTheme.colorScheme
  val chevronRotation by
    animateFloatAsState(
      targetValue = if (expanded) 180f else 0f,
      animationSpec = KepikMotion.fastSpatial(),
      label = "thinking-chevron",
    )

  Surface(
    shape = RoundedCornerShape(16.dp),
    color = colors.surfaceContainerLow,
    contentColor = colors.onSurfaceVariant,
    modifier = Modifier.fillMaxWidth().padding(horizontal = 16.dp, vertical = 4.dp),
  ) {
    Column(modifier = Modifier.fillMaxWidth()) {
      Row(
        modifier =
          Modifier.fillMaxWidth()
            .clip(RoundedCornerShape(16.dp))
            .clickable { expanded = !expanded }
            .padding(horizontal = 14.dp, vertical = 10.dp),
        verticalAlignment = Alignment.CenterVertically,
        horizontalArrangement = Arrangement.spacedBy(8.dp),
      ) {
        Icon(
          imageVector = KepikGlyphs.Sparkles,
          contentDescription = null,
          tint = colors.primary,
          modifier = Modifier.size(15.dp),
        )
        Text(
          text = stringResource(R.string.session_thinking_label),
          style = MaterialTheme.typography.labelLarge,
          color = colors.onSurfaceVariant,
          modifier = Modifier.weight(1f),
        )
        Icon(
          imageVector = KepikGlyphs.ChevronDown,
          contentDescription = null,
          tint = colors.onSurfaceVariant,
          modifier =
            Modifier.size(15.dp)
              .rotate(if (reducedMotion) (if (expanded) 180f else 0f) else chevronRotation),
        )
      }

      AnimatedVisibility(
        visible = expanded,
        enter =
          if (reducedMotion) EnterTransition.None
          else expandVertically(KepikMotion.expand()) + fadeIn(KepikMotion.fastEffects()),
        exit =
          if (reducedMotion) ExitTransition.None
          else shrinkVertically(KepikMotion.fastSpatial()) + fadeOut(KepikMotion.fastEffects()),
      ) {
        Text(
          text = item.text,
          style = MaterialTheme.typography.bodyMedium,
          color = colors.onSurfaceVariant,
          modifier = Modifier.padding(start = 14.dp, end = 14.dp, bottom = 12.dp),
        )
      }
    }
  }
}

@OptIn(ExperimentalLayoutApi::class, ExperimentalMaterial3ExpressiveApi::class)
@Composable
private fun SubagentChipsRow(
  subagents: List<SubagentItem>,
  modifier: Modifier = Modifier,
) {
  val colors = MaterialTheme.colorScheme
  val extended = KepikTheme.colors

  FlowRow(
    modifier = modifier.fillMaxWidth(),
    horizontalArrangement = Arrangement.spacedBy(8.dp),
    verticalArrangement = Arrangement.spacedBy(8.dp),
  ) {
    subagents.forEach { agent ->
      val normalizedStatus = agent.status.trim().lowercase()
      val isRunning = normalizedStatus in setOf("running", "active", "pending", "started")
      val isFailed = normalizedStatus in setOf("failed", "error")
      val (container, content) =
        when {
          isFailed -> colors.errorContainer to colors.onErrorContainer
          isRunning -> colors.primaryContainer to colors.onPrimaryContainer
          else -> colors.surfaceContainerHigh to colors.onSurfaceVariant
        }

      Surface(
        shape = RoundedCornerShape(14.dp),
        color = container,
        contentColor = content,
        border = BorderStroke(1.dp, KepikTheme.colors.hairline),
      ) {
        Row(
          modifier = Modifier.padding(horizontal = 10.dp, vertical = 6.dp),
          verticalAlignment = Alignment.CenterVertically,
          horizontalArrangement = Arrangement.spacedBy(6.dp),
        ) {
          if (isRunning) {
            LoadingIndicator(modifier = Modifier.size(14.dp), color = content)
          } else {
            val dotColor = if (isFailed) colors.error else extended.success
            Box(modifier = Modifier.size(7.dp).background(dotColor, CircleShape))
          }
          val label =
            listOfNotNull(
              agent.handle,
              agent.role?.takeIf { it.isNotBlank() },
              agent.status,
            ).joinToString(" · ")
          Text(
            text = label,
            style = MaterialTheme.typography.labelSmall.copy(fontWeight = FontWeight.Medium),
            maxLines = 1,
            overflow = TextOverflow.Ellipsis,
          )
        }
      }
    }
  }
}

@Composable
private fun NoticeRow(item: TranscriptItem.Notice) {
  val colors = MaterialTheme.colorScheme
  val container = if (item.error) colors.errorContainer else colors.surfaceContainerHigh
  val content = if (item.error) colors.onErrorContainer else colors.onSurfaceVariant
  val summary = remember(item.text) { noticeSummary(item.text) }
  val hasDetails = summary != item.text
  var expanded by rememberSaveable(item.id) { mutableStateOf(false) }

  Surface(
    shape = RoundedCornerShape(16.dp),
    color = container,
    contentColor = content,
    modifier = Modifier.fillMaxWidth().padding(horizontal = 16.dp, vertical = 4.dp),
  ) {
    Row(
      modifier = Modifier.height(IntrinsicSize.Min).padding(vertical = 10.dp),
      verticalAlignment = Alignment.Top,
    ) {
      Box(
        modifier =
          Modifier.width(3.dp)
            .fillMaxHeight()
            .padding(vertical = 2.dp)
            .background(content.copy(alpha = 0.55f), RoundedCornerShape(2.dp)),
      )
      Column(
        modifier = Modifier.weight(1f).padding(start = 12.dp, end = 8.dp),
        verticalArrangement = Arrangement.spacedBy(4.dp),
      ) {
        Text(
          text = summary,
          style = MaterialTheme.typography.bodyMedium,
        )
        if (expanded) {
          SelectionContainer {
            Text(
              text = item.text,
              style = KepikTextStyles.CodeSmall,
              color = content.copy(alpha = 0.92f),
              modifier =
                Modifier.fillMaxWidth()
                  .heightIn(max = 280.dp)
                  .verticalScroll(rememberScrollState()),
            )
          }
        }
        if (hasDetails) {
          TextButton(
            onClick = { expanded = !expanded },
            colors = ButtonDefaults.textButtonColors(contentColor = content),
            contentPadding = PaddingValues(horizontal = 0.dp, vertical = 4.dp),
          ) {
            Text(
              text =
                if (expanded) localizedText("Hide details", "Masquer les détails")
                else localizedText("Details", "Détails"),
              style = MaterialTheme.typography.labelLarge,
            )
          }
        }
      }
    }
  }
}

private fun noticeSummary(text: String): String {
  val firstLine = text.lineSequence().firstOrNull { it.isNotBlank() }?.trim() ?: return text
  val jsonAt = firstLine.indexOf("{\"")
  val withoutJson =
    if (jsonAt > 0) firstLine.substring(0, jsonAt).trimEnd(':', ' ', ',') else firstLine
  val summary =
    if (withoutJson.length > 220) withoutJson.take(217).trimEnd() + "…" else withoutJson
  val shortAndWhole = text.length <= 260 && text.lines().size <= 4
  return if (summary == firstLine && shortAndWhole) text else summary
}

@Composable
private fun EmptyTranscript(
  state: SessionUiState,
  actions: SessionActions,
  modifier: Modifier = Modifier,
) {
  Box(modifier = modifier, contentAlignment = Alignment.Center) {
    when {
      state.attachError != null ->
        Column(
          horizontalAlignment = Alignment.CenterHorizontally,
          verticalArrangement = Arrangement.spacedBy(14.dp),
        ) {
          Text(
            text = state.attachError,
            style = MaterialTheme.typography.bodyLarge,
            color = MaterialTheme.colorScheme.error,
          )
          OutlinedButton(onClick = actions.onRefresh) {
            Text(stringResource(R.string.action_retry))
          }
        }
      !state.connected ->
        Column(
          horizontalAlignment = Alignment.CenterHorizontally,
          verticalArrangement = Arrangement.spacedBy(14.dp),
        ) {
          CircularProgressIndicator()
          Text(
            text =
              if (state.connection == DataConnectionState.Reconnecting) {
                localizedText("Reconnecting to the daemon…", "Reconnexion au démon…")
              } else {
                localizedText("Waiting for the daemon…", "En attente du démon…")
              },
            style = MaterialTheme.typography.bodyMedium,
            color = MaterialTheme.colorScheme.onSurfaceVariant,
          )
        }
      state.loading -> TranscriptSkeleton()
      else ->
        Column(
          horizontalAlignment = Alignment.CenterHorizontally,
          verticalArrangement = Arrangement.spacedBy(10.dp),
        ) {
          Monogram(name = "Kepik", size = 46.dp)
          Text(
            text = stringResource(R.string.session_empty_title),
            style = MaterialTheme.typography.titleMedium,
          )
          Text(
            text = stringResource(R.string.session_empty_body),
            style = MaterialTheme.typography.bodyMedium,
            color = MaterialTheme.colorScheme.onSurfaceVariant,
          )
        }
    }
  }
}

@Composable
private fun TranscriptSkeleton(modifier: Modifier = Modifier) {
  val bar = MaterialTheme.colorScheme.surfaceContainerHigh
  Column(
    modifier = modifier.fillMaxWidth().padding(horizontal = 20.dp, vertical = 8.dp),
    verticalArrangement = Arrangement.spacedBy(22.dp),
  ) {
    repeat(3) {
      Column(verticalArrangement = Arrangement.spacedBy(8.dp)) {
        Row(
          verticalAlignment = Alignment.CenterVertically,
          horizontalArrangement = Arrangement.spacedBy(9.dp),
        ) {
          Box(Modifier.size(22.dp).background(bar, CircleShape))
          Box(Modifier.width(68.dp).height(11.dp).background(bar, RoundedCornerShape(6.dp)))
        }
        Box(Modifier.fillMaxWidth(0.94f).height(14.dp).background(bar, RoundedCornerShape(7.dp)))
        Box(Modifier.fillMaxWidth(0.82f).height(14.dp).background(bar, RoundedCornerShape(7.dp)))
        Box(Modifier.fillMaxWidth(0.66f).height(14.dp).background(bar, RoundedCornerShape(7.dp)))
      }
    }
  }
}

@Composable
private fun LoadEarlierRow(
  loading: Boolean,
  onClick: () -> Unit,
  modifier: Modifier = Modifier,
) {
  Row(
    modifier = modifier,
    verticalAlignment = Alignment.CenterVertically,
    horizontalArrangement = Arrangement.Center,
  ) {
    if (loading) {
      CircularProgressIndicator(modifier = Modifier.size(16.dp), strokeWidth = 2.dp)
      Spacer(Modifier.width(8.dp))
    }
    TextButton(onClick = onClick, enabled = !loading) {
      Text(
        if (loading) localizedText("Loading earlier messages…", "Chargement des messages précédents…")
        else stringResource(R.string.session_load_earlier),
      )
    }
  }
}

@Composable
private fun AttachErrorCard(
  message: String,
  onRetry: () -> Unit,
  modifier: Modifier = Modifier,
) {
  Surface(
    shape = KepikShapes.CardSmall,
    color = MaterialTheme.colorScheme.errorContainer,
    contentColor = MaterialTheme.colorScheme.onErrorContainer,
    modifier = modifier.fillMaxWidth(),
  ) {
    Row(
      modifier = Modifier.padding(14.dp),
      verticalAlignment = Alignment.CenterVertically,
      horizontalArrangement = Arrangement.spacedBy(12.dp),
    ) {
      Text(
        text = message,
        style = MaterialTheme.typography.bodyMedium,
        modifier = Modifier.weight(1f),
      )
      TextButton(onClick = onRetry) { Text(stringResource(R.string.action_retry)) }
    }
  }
}

@Composable
private fun ScrollToBottomFab(count: Int, onClick: () -> Unit) {
  val jumpDescription = stringResource(R.string.session_jump_to_bottom)
  Surface(
    onClick = onClick,
    shape = CircleShape,
    color = MaterialTheme.colorScheme.primaryContainer,
    contentColor = MaterialTheme.colorScheme.onPrimaryContainer,
    shadowElevation = 4.dp,
    tonalElevation = 3.dp,
    modifier = Modifier.semantics { contentDescription = "$jumpDescription, $count" },
  ) {
    Row(
      modifier = Modifier.padding(horizontal = 14.dp, vertical = 10.dp),
      verticalAlignment = Alignment.CenterVertically,
      horizontalArrangement = Arrangement.spacedBy(6.dp),
    ) {
      Icon(
        imageVector = KepikGlyphs.ChevronDown,
        contentDescription = null,
        modifier = Modifier.size(18.dp),
      )
      Text(text = count.toString(), style = KepikTextStyles.Mono)
    }
  }
}
