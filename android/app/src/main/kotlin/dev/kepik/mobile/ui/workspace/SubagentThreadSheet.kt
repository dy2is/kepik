package dev.kepik.mobile.ui.workspace

import androidx.compose.foundation.layout.Arrangement
import androidx.compose.foundation.layout.Box
import androidx.compose.foundation.layout.Column
import androidx.compose.foundation.layout.PaddingValues
import androidx.compose.foundation.layout.Row
import androidx.compose.foundation.layout.Spacer
import androidx.compose.foundation.layout.fillMaxWidth
import androidx.compose.foundation.layout.heightIn
import androidx.compose.foundation.layout.navigationBarsPadding
import androidx.compose.foundation.layout.padding
import androidx.compose.foundation.layout.size
import androidx.compose.foundation.layout.width
import androidx.compose.foundation.lazy.LazyColumn
import androidx.compose.foundation.lazy.items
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
import dev.kepik.mobile.ui.session.MarkdownParser
import dev.kepik.mobile.ui.session.MarkdownText
import dev.kepik.mobile.ui.session.SessionReducer
import dev.kepik.mobile.ui.session.SessionTranscript
import dev.kepik.mobile.ui.session.ToolOutcome
import dev.kepik.mobile.ui.session.TranscriptEntry
import dev.kepik.mobile.ui.session.TranscriptItem
import dev.kepik.mobile.ui.session.groupTranscriptEntries
import dev.kepik.mobile.ui.theme.KepikShapes
import dev.kepik.mobile.ui.theme.KepikTheme
import dev.kepik.mobile.ui.theme.rememberReducedMotion
import kotlinx.coroutines.CancellationException
import kotlinx.coroutines.delay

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
) {
  val colors = MaterialTheme.colorScheme
  val isDark = colors.surface.luminance() < 0.5f
  val reducedMotion = rememberReducedMotion()
  val entries = remember(transcript.items) { groupTranscriptEntries(transcript.items) }

  val effectiveStatus =
    if (transcript.running) "running" else subagent.status
  val outcome = classifySubagentStatus(effectiveStatus)
  val (statusBg, statusFg, statusLabel) =
    when (outcome) {
      ToolOutcome.Running ->
        Triple(
          colors.primaryContainer,
          colors.onPrimaryContainer,
          stringResource(R.string.tool_status_running),
        )
      ToolOutcome.Failed ->
        Triple(
          colors.errorContainer,
          colors.onErrorContainer,
          stringResource(R.string.tool_status_failed),
        )
      ToolOutcome.Stopped ->
        Triple(
          colors.surfaceContainerHighest,
          colors.onSurfaceVariant,
          stringResource(R.string.tool_status_stopped),
        )
      else ->
        Triple(
          colors.secondaryContainer,
          colors.onSecondaryContainer,
          stringResource(R.string.tool_status_ok),
        )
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
        LazyColumn(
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
                      MarkdownText(
                        blocks = remember(item.id, item.text) { MarkdownParser.parse(item.text) },
                        color = colors.onSurface,
                        streamingCursor = item.streaming,
                      )
                    }
                  }

                  is TranscriptItem.Thinking -> {
                    ThinkingDisclosureRow(item = item, reducedMotion = reducedMotion)
                  }

                  is TranscriptItem.Tool -> {
                    ToolActivityRow(item = item, reducedMotion = reducedMotion)
                  }

                  is TranscriptItem.Notice -> {
                    Surface(
                      shape = RoundedCornerShape(14.dp),
                      color =
                        if (item.error) colors.errorContainer else colors.surfaceContainerHigh,
                      contentColor =
                        if (item.error) colors.onErrorContainer else colors.onSurfaceVariant,
                      modifier = Modifier.fillMaxWidth(),
                    ) {
                      Row(
                        modifier = Modifier.fillMaxWidth().padding(12.dp),
                        verticalAlignment = Alignment.CenterVertically,
                        horizontalArrangement = Arrangement.spacedBy(8.dp),
                      ) {
                        KepikSymbol(
                          glyph = if (item.error) KepikIcons.WARNING else KepikIcons.INFO,
                          contentDescription = null,
                          size = 16.dp,
                        )
                        Text(
                          text = item.text,
                          style = MaterialTheme.typography.bodySmall,
                        )
                      }
                    }
                  }

                  is TranscriptItem.Gate -> {
                    // Gates are resolved on the parent session dock.
                    Spacer(Modifier.width(0.dp))
                  }
                }
              }
            }
          }
        }
      }
    }
  }
}

private fun classifySubagentStatus(status: String): ToolOutcome =
  when (status.trim().lowercase()) {
    "running",
    "active",
    "pending",
    "started" -> ToolOutcome.Running
    "failed",
    "error" -> ToolOutcome.Failed
    "stopped",
    "cancelled",
    "canceled",
    "interrupted" -> ToolOutcome.Stopped
    else -> ToolOutcome.Ok
  }
