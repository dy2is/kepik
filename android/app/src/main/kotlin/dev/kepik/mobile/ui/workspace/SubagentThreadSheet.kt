package dev.kepik.mobile.ui.workspace

import androidx.compose.foundation.layout.Arrangement
import androidx.compose.foundation.layout.Box
import androidx.compose.foundation.layout.Column
import androidx.compose.foundation.layout.PaddingValues
import androidx.compose.foundation.layout.Row
import androidx.compose.foundation.layout.Spacer
import androidx.compose.foundation.layout.fillMaxWidth
import androidx.compose.foundation.layout.height
import androidx.compose.foundation.layout.heightIn
import androidx.compose.foundation.layout.navigationBarsPadding
import androidx.compose.foundation.layout.padding
import androidx.compose.foundation.layout.size
import androidx.compose.foundation.layout.width
import androidx.compose.foundation.lazy.LazyColumn
import androidx.compose.foundation.lazy.items
import androidx.compose.foundation.lazy.rememberLazyListState
import androidx.compose.foundation.shape.CircleShape
import androidx.compose.foundation.shape.RoundedCornerShape
import androidx.compose.material3.BottomSheetDefaults
import androidx.compose.material3.CircularProgressIndicator
import androidx.compose.material3.ExperimentalMaterial3Api
import androidx.compose.material3.HorizontalDivider
import androidx.compose.material3.IconButton
import androidx.compose.material3.MaterialTheme
import androidx.compose.material3.ModalBottomSheet
import androidx.compose.material3.SheetValue
import androidx.compose.material3.Surface
import androidx.compose.material3.Text
import androidx.compose.material3.TextButton
import androidx.compose.material3.rememberBottomSheetState
import androidx.compose.runtime.Composable
import androidx.compose.runtime.LaunchedEffect
import androidx.compose.runtime.getValue
import androidx.compose.runtime.mutableIntStateOf
import androidx.compose.runtime.mutableStateOf
import androidx.compose.runtime.remember
import androidx.compose.runtime.rememberCoroutineScope
import androidx.compose.runtime.setValue
import androidx.compose.ui.Alignment
import androidx.compose.ui.Modifier
import androidx.compose.ui.graphics.luminance
import androidx.compose.ui.res.stringResource
import androidx.compose.ui.text.font.FontWeight
import androidx.compose.ui.text.style.TextOverflow
import androidx.compose.ui.unit.dp
import dev.kepik.mobile.R
import dev.kepik.mobile.data.KepikApi
import dev.kepik.mobile.data.SubagentItem
import dev.kepik.mobile.data.SubagentThreadSnapshot
import dev.kepik.mobile.ui.components.KepikIcons
import dev.kepik.mobile.ui.components.KepikSymbol
import dev.kepik.mobile.ui.components.SubagentAvatar
import dev.kepik.mobile.ui.session.MarkdownText
import dev.kepik.mobile.ui.session.SelectableMarkdown
import dev.kepik.mobile.ui.session.SessionReducer
import dev.kepik.mobile.ui.session.SessionTranscript
import dev.kepik.mobile.ui.session.ToolOutcome
import dev.kepik.mobile.ui.session.TranscriptEntry
import dev.kepik.mobile.ui.session.TranscriptItem
import dev.kepik.mobile.ui.session.groupTranscriptEntries
import dev.kepik.mobile.ui.session.stableId
import dev.kepik.mobile.ui.theme.KepikShapes
import dev.kepik.mobile.ui.theme.KepikTheme
import dev.kepik.mobile.ui.theme.rememberReducedMotion
import kotlinx.coroutines.CancellationException
import kotlinx.coroutines.delay
import kotlinx.coroutines.launch

/**
 * Live subagent inspection modal bottom sheet polling `subagent_thread` incrementally.
 */
@OptIn(ExperimentalMaterial3Api::class)
@Composable
fun SubagentThreadSheet(
  client: KepikApi,
  parentSessionId: String,
  subagent: SubagentItem,
  onDismiss: () -> Unit,
  modifier: Modifier = Modifier,
) {
  val sheetState =
    rememberBottomSheetState(
      initialValue = SheetValue.Hidden,
      enabledValues = setOf(SheetValue.Hidden, SheetValue.Expanded),
    )
  val reducer = remember { SessionReducer() }

  var transcript by remember(parentSessionId, subagent.handle) {
    mutableStateOf(SessionTranscript())
  }
  var lastSnapshot by remember(parentSessionId, subagent.handle) {
    mutableStateOf<SubagentThreadSnapshot?>(null)
  }
  var loading by remember(parentSessionId, subagent.handle) { mutableStateOf(true) }
  var error by remember(parentSessionId, subagent.handle) { mutableStateOf<String?>(null) }
  var refreshTrigger by remember { mutableIntStateOf(0) }

  LaunchedEffect(parentSessionId, subagent.handle, refreshTrigger) {
    var currentChildId = lastSnapshot?.childSessionId ?: subagent.childSessionId
    var sinceN = lastSnapshot?.lastEventN
    var currentTranscript = transcript
    loading = currentTranscript.items.isEmpty()
    error = null

    while (true) {
      val snapshot =
        try {
          client.subagentThread(parentSessionId, subagent.handle, currentChildId, sinceN)
        } catch (cancellation: CancellationException) {
          throw cancellation
        } catch (failure: Exception) {
          error = failure.message
          loading = false
          break
        }

      lastSnapshot = snapshot
      currentChildId = snapshot.childSessionId
      sinceN = snapshot.lastEventN

      currentTranscript = reducer.applyAll(currentTranscript, snapshot.replay)
      currentTranscript = reducer.applyAll(currentTranscript, snapshot.liveTail)
      currentTranscript = currentTranscript.copy(running = snapshot.running && !snapshot.finished)
      if (!currentTranscript.running) currentTranscript = reducer.endWork(currentTranscript)
      transcript = currentTranscript
      loading = false
      error = null

      if (!snapshot.running || snapshot.finished) {
        break
      }
      delay(1_500L)
    }
  }

  ModalBottomSheet(
    onDismissRequest = onDismiss,
    sheetState = sheetState,
    shape = KepikShapes.Sheet,
    containerColor = MaterialTheme.colorScheme.surfaceContainerLow,
    dragHandle = { BottomSheetDefaults.DragHandle() },
    modifier = modifier,
  ) {
    SubagentThreadSheetContent(
      subagent = subagent,
      parentSessionId = parentSessionId,
      transcript = transcript,
      loading = loading,
      error = error,
      onRefresh = { refreshTrigger += 1 },
      finished = lastSnapshot?.finished == true,
      modifier = Modifier.navigationBarsPadding(),
    )
  }
}

/**
 * Pure stateless subagent thread view exported for Robolectric screenshot tests.
 */
@Composable
fun SubagentThreadSheetContent(
  subagent: SubagentItem,
  parentSessionId: String,
  transcript: SessionTranscript,
  loading: Boolean,
  error: String?,
  onRefresh: () -> Unit,
  modifier: Modifier = Modifier,
  finished: Boolean = false,
) {
  val colors = MaterialTheme.colorScheme
  val isDark = colors.surface.luminance() < 0.5f
  val reducedMotion = rememberReducedMotion()
  val entries = remember(transcript.items) { groupTranscriptEntries(transcript.items) }

  val outcome = classifySubagentStatus(subagent.status, finished)
  val statusLabel = subagentStatusLabel(outcome)
  val (statusBg, statusFg) =
    when (outcome) {
      ToolOutcome.Running -> colors.primaryContainer to colors.onPrimaryContainer
      ToolOutcome.Failed -> colors.errorContainer to colors.onErrorContainer
      ToolOutcome.Ok -> colors.secondaryContainer to colors.onSecondaryContainer
      else -> colors.surfaceContainerHighest to colors.onSurfaceVariant
    }

  Column(
    modifier = modifier.fillMaxWidth().padding(bottom = 24.dp),
    verticalArrangement = Arrangement.spacedBy(12.dp),
  ) {
    // Header
    Row(
      modifier = Modifier.fillMaxWidth().padding(horizontal = 24.dp, vertical = 4.dp),
      verticalAlignment = Alignment.CenterVertically,
      horizontalArrangement = Arrangement.spacedBy(12.dp),
    ) {
      SubagentAvatar(
        seed = parentSessionId,
        ordinal = 0,
        dark = isDark,
        size = 38.dp,
      )
      Column(
        modifier = Modifier.weight(1f),
        verticalArrangement = Arrangement.spacedBy(2.dp),
      ) {
        Row(
          verticalAlignment = Alignment.CenterVertically,
          horizontalArrangement = Arrangement.spacedBy(8.dp),
        ) {
          Text(
            text = subagent.name?.takeIf { it.isNotBlank() } ?: subagent.handle,
            style = MaterialTheme.typography.titleMedium.copy(fontWeight = FontWeight.SemiBold),
            color = colors.onSurface,
            maxLines = 1,
            overflow = TextOverflow.Ellipsis,
            modifier = Modifier.weight(1f, fill = false),
          )
          Surface(
            shape = CircleShape,
            color = statusBg,
            contentColor = statusFg,
          ) {
            Text(
              text = statusLabel,
              style = MaterialTheme.typography.labelSmall,
              modifier = Modifier.padding(horizontal = 8.dp, vertical = 2.dp),
            )
          }
        }
        val subtitle =
          listOfNotNull(
            subagent.role?.takeIf { it.isNotBlank() },
            subagent.objective?.takeIf { it.isNotBlank() }
              ?: subagent.summary?.takeIf { it.isNotBlank() },
          ).joinToString(" · ")
        if (subtitle.isNotBlank()) {
          Text(
            text = subtitle,
            style = MaterialTheme.typography.bodySmall,
            color = colors.onSurfaceVariant,
            maxLines = 2,
            overflow = TextOverflow.Ellipsis,
          )
        }
      }
      IconButton(onClick = onRefresh, modifier = Modifier.size(36.dp)) {
        if (loading) {
          CircularProgressIndicator(modifier = Modifier.size(16.dp), strokeWidth = 2.dp)
        } else {
          KepikSymbol(
            glyph = KepikIcons.ARROWS_CLOCKWISE,
            contentDescription = stringResource(R.string.action_refresh),
            size = 18.dp,
            tint = colors.onSurfaceVariant,
          )
        }
      }
    }

    HorizontalDivider(color = KepikTheme.colors.hairline)

    when {
      loading && entries.isEmpty() -> {
        Box(
          modifier = Modifier.fillMaxWidth().padding(vertical = 36.dp),
          contentAlignment = Alignment.Center,
        ) {
          CircularProgressIndicator(modifier = Modifier.size(26.dp), strokeWidth = 2.5.dp)
        }
      }

      error != null && entries.isEmpty() -> {
        Surface(
          shape = RoundedCornerShape(16.dp),
          color = colors.errorContainer,
          contentColor = colors.onErrorContainer,
          modifier = Modifier.fillMaxWidth().padding(horizontal = 24.dp),
        ) {
          Row(
            modifier = Modifier.fillMaxWidth().padding(14.dp),
            verticalAlignment = Alignment.CenterVertically,
            horizontalArrangement = Arrangement.spacedBy(10.dp),
          ) {
            KepikSymbol(glyph = KepikIcons.WARNING, contentDescription = null, size = 18.dp)
            Text(
              text = error,
              style = MaterialTheme.typography.bodySmall,
              modifier = Modifier.weight(1f),
            )
            TextButton(onClick = onRefresh) {
              Text(stringResource(R.string.action_retry))
            }
          }
        }
      }

      entries.isEmpty() -> {
        Box(
          modifier = Modifier.fillMaxWidth().padding(horizontal = 24.dp, vertical = 28.dp),
          contentAlignment = Alignment.Center,
        ) {
          Text(
            text = stringResource(R.string.subagent_empty),
            style = MaterialTheme.typography.bodyMedium,
            color = colors.onSurfaceVariant,
          )
        }
      }

      else -> {
        val listState = rememberLazyListState()
        val scope = rememberCoroutineScope()
        val display = LocalReasoningDisplay.current
        val last = transcript.items.lastOrNull()
        val follow =
          rememberTranscriptFollow(
            listState = listState,
            rows = entries.size,
            streamedLength =
              streamedLength(last, last?.let { display.folds.choice(it.stableId()) }, display.view),
            reducedMotion = reducedMotion,
          )
        LazyColumn(
          state = listState,
          modifier = Modifier.fillMaxWidth().heightIn(max = 480.dp),
          contentPadding = PaddingValues(horizontal = 20.dp, vertical = 6.dp),
          verticalArrangement = Arrangement.spacedBy(10.dp),
        ) {
          items(entries, key = { it.stableId }) { entry ->
            when (entry) {
              is TranscriptEntry.ToolBurst -> {
                ToolBurstCard(burst = entry, reducedMotion = reducedMotion)
              }

              is TranscriptEntry.Single -> {
                when (val item = entry.item) {
                  is TranscriptItem.User -> {
                    UserMessageRow(item = item, onLongPress = {})
                  }

                  is TranscriptItem.Assistant -> {
                    if (item.text.isNotBlank()) {
                      val blocks = rememberMarkdown(item.id, item.text, item.streaming)
                      SelectableMarkdown(blocks) {
                        MarkdownText(
                          blocks = blocks,
                          color = colors.onSurface,
                          streamingCursor = item.streaming,
                        )
                      }
                    }
                  }

                  is TranscriptItem.Thinking -> {
                    ThinkingDisclosureRow(
                      item = item,
                      reducedMotion = reducedMotion,
                      holdOpen = !follow.following,
                      onToggled = { open ->
                        if (open && !item.live) scope.launch { follow.pauseForReading() }
                      },
                    )
                  }

                  is TranscriptItem.Tool -> {
                    ToolActivityRow(item = item, reducedMotion = reducedMotion)
                  }

                  is TranscriptItem.Notice -> NoticeRow(item)

                  is TranscriptItem.Gate -> {
                    // Gates are resolved on the parent session dock.
                    Spacer(Modifier.width(0.dp))
                  }
                }
              }
            }
          }
          item(key = "bottom-anchor") { Spacer(Modifier.height(2.dp)) }
        }
      }
    }
  }
}
