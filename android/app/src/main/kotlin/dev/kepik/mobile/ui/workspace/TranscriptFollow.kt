package dev.kepik.mobile.ui.workspace

import androidx.compose.foundation.lazy.LazyListState
import androidx.compose.runtime.Composable
import androidx.compose.runtime.LaunchedEffect
import androidx.compose.runtime.Stable
import androidx.compose.runtime.derivedStateOf
import androidx.compose.runtime.getValue
import androidx.compose.runtime.mutableStateOf
import androidx.compose.runtime.remember
import androidx.compose.runtime.setValue
import androidx.compose.runtime.snapshotFlow
import dev.kepik.mobile.data.ReasoningView
import dev.kepik.mobile.ui.session.TranscriptItem
import kotlinx.coroutines.delay

/** Keeps a growing list at its end until the reader scrolls up. The last list item is an anchor. */
@Stable
internal class TranscriptFollow(private val listState: LazyListState) {
  var following by mutableStateOf(true)
    private set

  // The anchor itself must be visible: the item above it can be taller than the screen.
  val atEnd by derivedStateOf {
    val info = listState.layoutInfo
    info.totalItemsCount == 0 ||
      !listState.canScrollForward ||
      info.visibleItemsInfo.lastOrNull()?.index == info.totalItemsCount - 1
  }

  private var started = false

  fun resume() {
    following = true
  }

  /** The reader opened something above the end. Do not pull them away from it. */
  suspend fun pauseForReading() {
    following = false
    delay(UNFOLD_SETTLE_MILLIS)
    if (atEnd) following = true
  }

  suspend fun watchReader() {
    snapshotFlow { Triple(listState.isScrollInProgress, listState.lastScrolledBackward, atEnd) }
      .collect { (scrolling, backward, end) ->
        if (scrolling && backward && !end) following = false
        else if (!scrolling && end) following = true
      }
  }

  suspend fun onGrowth(lastIndex: Int, animate: Boolean) {
    if (!started) {
      started = true
      listState.scrollToItem(lastIndex)
    } else if (following) {
      if (animate) listState.animateScrollToItem(lastIndex) else listState.scrollToItem(lastIndex)
    }
  }

  private companion object {
    const val UNFOLD_SETTLE_MILLIS = 500L
  }
}

/**
 * [rows] is the number of list items without the anchor and [streamedLength] the visible text of
 * the item still growing. New rows glide into view. Growing text is pinned at once, because
 * restarting an animation on every delta would fall behind the text.
 */
@Composable
internal fun rememberTranscriptFollow(
  listState: LazyListState,
  rows: Int,
  streamedLength: Int,
  reducedMotion: Boolean,
): TranscriptFollow {
  val follow = remember(listState) { TranscriptFollow(listState) }
  LaunchedEffect(follow) { follow.watchReader() }
  val shown = remember(listState) { intArrayOf(0) }
  LaunchedEffect(follow, rows, streamedLength) {
    if (rows == 0) return@LaunchedEffect
    val newRow = shown[0] != rows
    shown[0] = rows
    follow.onGrowth(lastIndex = rows, animate = newRow && !reducedMotion)
  }
  return follow
}

/** Length of the last item's visible text while it grows. Folded reasoning never scrolls the list. */
internal fun streamedLength(last: TranscriptItem?, choice: Boolean?, view: ReasoningView): Int =
  when {
    last is TranscriptItem.Assistant && last.streaming -> last.text.length
    last is TranscriptItem.Thinking && last.live && isReasoningOpen(choice, view, active = true) ->
      last.text.length
    else -> 0
  }
