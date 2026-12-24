package dev.kepik.mobile.ui.session

import android.animation.ValueAnimator
import android.provider.Settings
import androidx.activity.compose.BackHandler
import androidx.compose.animation.AnimatedVisibility
import androidx.compose.animation.EnterTransition
import androidx.compose.animation.ExitTransition
import androidx.compose.animation.animateContentSize
import androidx.compose.animation.core.MutableTransitionState
import androidx.compose.animation.core.snap
import androidx.compose.animation.core.tween
import androidx.compose.animation.fadeIn
import androidx.compose.animation.fadeOut
import androidx.compose.animation.scaleIn
import androidx.compose.animation.scaleOut
import androidx.compose.animation.slideInVertically
import androidx.compose.foundation.BorderStroke
import androidx.compose.foundation.Canvas
import androidx.compose.foundation.background
import androidx.compose.foundation.clickable
import androidx.compose.foundation.gestures.animateScrollBy
import androidx.compose.foundation.gestures.scrollBy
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
import androidx.compose.foundation.layout.WindowInsets
import androidx.compose.foundation.layout.asPaddingValues
import androidx.compose.foundation.layout.fillMaxHeight
import androidx.compose.foundation.layout.fillMaxSize
import androidx.compose.foundation.layout.fillMaxWidth
import androidx.compose.foundation.layout.height
import androidx.compose.foundation.layout.heightIn
import androidx.compose.foundation.layout.ime
import androidx.compose.foundation.layout.imePadding
import androidx.compose.foundation.layout.navigationBars
import androidx.compose.foundation.layout.navigationBarsPadding
import androidx.compose.foundation.layout.padding
import androidx.compose.foundation.layout.size
import androidx.compose.foundation.layout.statusBars
import androidx.compose.foundation.layout.statusBarsPadding
import androidx.compose.foundation.layout.width
import androidx.compose.foundation.layout.widthIn
import androidx.compose.foundation.lazy.LazyColumn
import androidx.compose.foundation.lazy.LazyListState
import androidx.compose.foundation.lazy.itemsIndexed
import androidx.compose.foundation.lazy.rememberLazyListState
import androidx.compose.foundation.rememberScrollState
import androidx.compose.foundation.shape.CircleShape
import androidx.compose.foundation.shape.RoundedCornerShape
import androidx.compose.foundation.text.KeyboardOptions
import androidx.compose.foundation.text.selection.SelectionContainer
import androidx.compose.foundation.verticalScroll
import androidx.compose.material3.Button
import androidx.compose.material3.ButtonDefaults
import androidx.compose.material3.CircularProgressIndicator
import androidx.compose.material3.DropdownMenu
import androidx.compose.material3.DropdownMenuItem
import androidx.compose.material3.FilledIconButton
import androidx.compose.material3.FilledTonalIconButton
import androidx.compose.material3.FilterChip
import androidx.compose.material3.HorizontalDivider
import androidx.compose.material3.IconButton
import androidx.compose.material3.LocalContentColor
import androidx.compose.material3.MaterialTheme
import androidx.compose.material3.OutlinedButton
import androidx.compose.material3.OutlinedTextField
import androidx.compose.material3.OutlinedTextFieldDefaults
import androidx.compose.material3.Surface
import androidx.compose.material3.Text
import androidx.compose.material3.TextButton
import androidx.compose.runtime.Composable
import androidx.compose.runtime.Immutable
import androidx.compose.runtime.LaunchedEffect
import androidx.compose.runtime.derivedStateOf
import androidx.compose.runtime.getValue
import androidx.compose.runtime.mutableLongStateOf
import androidx.compose.runtime.mutableStateListOf
import androidx.compose.runtime.mutableStateOf
import androidx.compose.runtime.remember
import androidx.compose.runtime.rememberCoroutineScope
import androidx.compose.runtime.saveable.rememberSaveable
import androidx.compose.runtime.setValue
import androidx.compose.runtime.snapshotFlow
import androidx.compose.ui.Alignment
import androidx.compose.ui.Modifier
import androidx.compose.ui.draw.alpha
import androidx.compose.ui.draw.clipToBounds
import androidx.compose.ui.geometry.CornerRadius
import androidx.compose.ui.geometry.Offset
import androidx.compose.ui.geometry.Size
import androidx.compose.ui.graphics.Brush
import androidx.compose.ui.graphics.Color
import androidx.compose.ui.graphics.StrokeCap
import androidx.compose.ui.graphics.drawscope.Stroke
import androidx.compose.ui.graphics.graphicsLayer
import androidx.compose.ui.layout.onSizeChanged
import androidx.compose.ui.platform.LocalClipboardManager
import androidx.compose.ui.platform.LocalContext
import androidx.compose.ui.platform.LocalDensity
import androidx.compose.ui.semantics.contentDescription
import androidx.compose.ui.semantics.heading
import androidx.compose.ui.semantics.semantics
import androidx.compose.ui.text.AnnotatedString
import androidx.compose.ui.text.input.KeyboardCapitalization
import androidx.compose.ui.text.style.TextOverflow
import androidx.compose.ui.tooling.preview.Preview
import androidx.compose.ui.unit.Dp
import androidx.compose.ui.unit.dp
import androidx.compose.ui.unit.sp
import androidx.lifecycle.compose.collectAsStateWithLifecycle
import androidx.lifecycle.viewmodel.compose.viewModel
import dev.kepik.mobile.data.ConnectionState as DataConnectionState
import dev.kepik.mobile.data.FakeKepikApi
import dev.kepik.mobile.data.GateKind
import dev.kepik.mobile.data.KepikApi
import dev.kepik.mobile.ui.components.CodeBlock
import dev.kepik.mobile.ui.components.ConnectionPill
import dev.kepik.mobile.ui.components.ConnectionState as PillConnectionState
import dev.kepik.mobile.ui.components.Monogram
import dev.kepik.mobile.ui.components.RunningDot
import dev.kepik.mobile.ui.components.StreamingCursor
import dev.kepik.mobile.ui.theme.KepikShapes
import dev.kepik.mobile.ui.theme.KepikTextStyles
import dev.kepik.mobile.ui.theme.KepikTheme
import kotlinx.coroutines.delay
import kotlinx.coroutines.launch
import kotlinx.serialization.json.buildJsonArray

/** Callbacks the stateless session screen needs. */
@Immutable
data class SessionActions(
  val onBack: () -> Unit,
  val onDraftChange: (String) -> Unit,
  val onSend: () -> Unit,
  val onStop: () -> Unit,
  val onApprove: (String) -> Unit,
  val onDeny: (String) -> Unit,
  val onAnswer: (String, String) -> Unit,
  val onRefresh: () -> Unit,
  val onLoadEarlier: () -> Unit,
  val onCopySessionId: () -> Unit,
)

@Composable
fun SessionScreen(
  sessionId: String,
  client: KepikApi,
  onBack: () -> Unit,
  modifier: Modifier = Modifier,
) {
  val viewModel: SessionViewModel =
    viewModel(key = "session:$sessionId") { SessionViewModel(client, sessionId) }
  val state by viewModel.state.collectAsStateWithLifecycle()
  val clipboard = LocalClipboardManager.current

  SessionScreenContent(
    state = state,
    actions =
      SessionActions(
        onBack = onBack,
        onDraftChange = viewModel::updateDraft,
        onSend = viewModel::send,
        onStop = viewModel::interrupt,
        onApprove = viewModel::approve,
        onDeny = viewModel::deny,
        onAnswer = viewModel::answer,
        onRefresh = viewModel::refresh,
        onLoadEarlier = viewModel::loadEarlier,
        onCopySessionId = { clipboard.setText(AnnotatedString(sessionId)) },
      ),
    modifier = modifier,
  )
}

@Composable
fun SessionScreenContent(
  state: SessionUiState,
  actions: SessionActions,
  modifier: Modifier = Modifier,
) {
  BackHandler(onBack = actions.onBack)

  val density = LocalDensity.current
  val statusTop = WindowInsets.statusBars.asPaddingValues().calculateTopPadding()
  val navBottom = WindowInsets.navigationBars.asPaddingValues().calculateBottomPadding()
  val imeBottom = WindowInsets.ime.asPaddingValues().calculateBottomPadding()
  val reducedMotion = rememberReducedMotion()

  var composerHeight by remember { mutableStateOf(0.dp) }
  var nowMillis by remember { mutableLongStateOf(System.currentTimeMillis()) }
  var runningSince by remember { mutableStateOf<Long?>(null) }
  val running = state.transcript.running

  LaunchedEffect(running) {
    runningSince = if (running) System.currentTimeMillis() else null
    while (running) {
      nowMillis = System.currentTimeMillis()
      delay(1_000)
    }
  }
  val elapsedMillis =
    runningSince?.let { since -> (nowMillis - since).coerceAtLeast(0L) }

  val listState = rememberLazyListState()
  val collapseDistancePx = with(density) { HEADER_EXPANDED_EXTRA.toPx() }
  val collapse by remember(collapseDistancePx) {
    derivedStateOf {
      if (listState.firstVisibleItemIndex > 0) {
        1f
      } else {
        (listState.firstVisibleItemScrollOffset / collapseDistancePx).coerceIn(0f, 1f)
      }
    }
  }

  val contentTop = statusTop + HEADER_COLLAPSED + 8.dp
  val contentBottom = composerHeight + navBottom + imeBottom + 16.dp

  Surface(
    modifier = modifier.fillMaxSize(),
    color = MaterialTheme.colorScheme.background,
    contentColor = MaterialTheme.colorScheme.onBackground,
  ) {
    Box(modifier = Modifier.fillMaxSize()) {
      SessionTranscriptList(
        state = state,
        actions = actions,
        listState = listState,
        contentTop = contentTop,
        contentBottom = contentBottom,
        reducedMotion = reducedMotion,
        modifier = Modifier.fillMaxSize(),
      )

      SessionHeader(
        state = state,
        actions = actions,
        collapse = collapse,
        statusTop = statusTop,
        elapsedMillis = elapsedMillis,
        modifier = Modifier.align(Alignment.TopCenter),
      )

      // Opaque app-background guard below the composer: the transcript may
      // scroll under the floating card, but nothing may read below its bottom
      // edge (navigation bar / IME area).
      Box(
        modifier =
          Modifier.align(Alignment.BottomCenter)
            .fillMaxWidth()
            .height(navBottom + imeBottom + 8.dp)
            .background(MaterialTheme.colorScheme.background)
      )

      SessionComposer(
        state = state,
        actions = actions,
        elapsedMillis = elapsedMillis,
        onHeightChange = { height -> composerHeight = height },
        modifier = Modifier.align(Alignment.BottomCenter),
      )
    }
  }
}

// ---------------------------------------------------------------------------
// Collapsing header
// ---------------------------------------------------------------------------

@Composable
private fun SessionHeader(
  state: SessionUiState,
  actions: SessionActions,
  collapse: Float,
  statusTop: Dp,
  elapsedMillis: Long?,
  modifier: Modifier = Modifier,
) {
  val transcript = state.transcript
  val running = transcript.running
  val project = projectName(transcript.cwd)
  val rawTitle = transcript.title?.takeIf { it.isNotBlank() && it != state.sessionId }
  val title = project ?: rawTitle ?: "Session"
  val compactAlpha = ((collapse - 0.52f) / 0.48f).coerceIn(0f, 1f)
  val expandedAlpha = (1f - collapse * 1.55f).coerceIn(0f, 1f)
  val headerHeight = statusTop + HEADER_COLLAPSED + HEADER_EXPANDED_EXTRA * (1f - collapse)
  val colors = MaterialTheme.colorScheme

  Box(
    modifier =
      modifier
        .fillMaxWidth()
        .height(headerHeight)
        .clipToBounds()
  ) {
    // At rest the title sits on a quiet fade of the app background. As the
    // transcript scrolls the header settles onto a tonal surface.
    Box(
      modifier =
        Modifier.matchParentSize()
          .background(
            Brush.verticalGradient(
              listOf(
                colors.background,
                colors.background.copy(alpha = 0.92f),
                colors.background.copy(alpha = 0f),
              )
            )
          )
          .alpha(1f - collapse)
    )
    Box(
      modifier =
        Modifier.matchParentSize()
          .background(colors.surfaceContainerLow.copy(alpha = collapse))
    )

    Column(modifier = Modifier.statusBarsPadding()) {
      Row(
        modifier =
          Modifier.fillMaxWidth()
            .height(HEADER_COLLAPSED)
            .padding(horizontal = 4.dp),
        verticalAlignment = Alignment.CenterVertically,
      ) {
        IconButton(
          onClick = actions.onBack,
          modifier = Modifier.semantics { contentDescription = "Back" },
        ) {
          BackGlyph()
        }
        Text(
          text = title,
          style = MaterialTheme.typography.titleMedium,
          color = colors.onSurface,
          maxLines = 1,
          overflow = TextOverflow.Ellipsis,
          modifier = Modifier.weight(1f).alpha(compactAlpha).padding(horizontal = 4.dp),
        )
        ConnectionPill(
          state = state.connection.toPillState(),
          latencyMs = null,
          onClick = actions.onRefresh,
        )
        OverflowMenu(state = state, actions = actions)
      }

      Row(
        modifier =
          Modifier.fillMaxWidth()
            .graphicsLayer {
              alpha = expandedAlpha
              translationY = -10.dp.toPx() * collapse
            }
            .padding(start = 20.dp, end = 20.dp, top = 2.dp),
        verticalAlignment = Alignment.CenterVertically,
        horizontalArrangement = Arrangement.spacedBy(12.dp),
      ) {
        Monogram(name = title, size = 38.dp)
        Column(verticalArrangement = Arrangement.spacedBy(5.dp)) {
          Text(
            text = title,
            style = MaterialTheme.typography.headlineSmall,
            color = colors.onSurface,
            maxLines = 1,
            overflow = TextOverflow.Ellipsis,
            modifier = Modifier.semantics { heading() },
          )
          Row(
            verticalAlignment = Alignment.CenterVertically,
            horizontalArrangement = Arrangement.spacedBy(8.dp),
          ) {
            transcript.model?.takeIf { it.isNotBlank() }?.let { model -> ModelChip(model) }
            if (running && elapsedMillis != null) {
              RunningChip(elapsedMillis)
            }
            if (!running && rawTitle != null && rawTitle != title) {
              Text(
                text = rawTitle,
                style = MaterialTheme.typography.labelSmall,
                color = colors.onSurfaceVariant,
                maxLines = 1,
                overflow = TextOverflow.Ellipsis,
              )
            }
          }
        }
      }
    }

    HorizontalDivider(
      modifier = Modifier.align(Alignment.BottomCenter).alpha(collapse),
      color = colors.outlineVariant.copy(alpha = 0.45f),
    )
  }
}

@Composable
private fun ModelChip(model: String) {
  Surface(
    shape = CircleShape,
    color = MaterialTheme.colorScheme.secondaryContainer,
    contentColor = MaterialTheme.colorScheme.onSecondaryContainer,
  ) {
    Text(
      text = model,
      style = KepikTextStyles.Mono,
      maxLines = 1,
      overflow = TextOverflow.Ellipsis,
      modifier = Modifier.widthIn(max = 168.dp).padding(horizontal = 9.dp, vertical = 3.dp),
    )
  }
}

@Composable
private fun RunningChip(elapsedMillis: Long) {
  Surface(
    shape = CircleShape,
    color = MaterialTheme.colorScheme.surfaceContainerHighest,
    contentColor = MaterialTheme.colorScheme.onSurfaceVariant,
  ) {
    RunningDot(
      elapsedMillis = elapsedMillis,
      modifier = Modifier.padding(horizontal = 10.dp, vertical = 4.dp),
    )
  }
}

@Composable
private fun OverflowMenu(state: SessionUiState, actions: SessionActions) {
  var expanded by remember { mutableStateOf(false) }
  Box {
    IconButton(
      onClick = { expanded = true },
      modifier = Modifier.semantics { contentDescription = "More actions" },
    ) {
      MoreGlyph()
    }
    DropdownMenu(expanded = expanded, onDismissRequest = { expanded = false }) {
      DropdownMenuItem(
        text = { Text("Interrupt") },
        enabled = state.transcript.running && state.connected && !state.interrupting,
        onClick = {
          expanded = false
          actions.onStop()
        },
      )
      DropdownMenuItem(
        text = { Text("Refresh") },
        enabled = state.connected,
        onClick = {
          expanded = false
          actions.onRefresh()
        },
      )
      DropdownMenuItem(
        text = { Text("Copy session id") },
        onClick = {
          expanded = false
          actions.onCopySessionId()
        },
      )
    }
  }
}

// ---------------------------------------------------------------------------
// Transcript
// ---------------------------------------------------------------------------

@Composable
private fun SessionTranscriptList(
  state: SessionUiState,
  actions: SessionActions,
  listState: LazyListState,
  contentTop: Dp,
  contentBottom: Dp,
  reducedMotion: Boolean,
  modifier: Modifier = Modifier,
) {
  val items = state.transcript.items
  val scope = rememberCoroutineScope()
  var autoFollow by remember { mutableStateOf(true) }
  var initialScrollDone by remember { mutableStateOf(false) }

  val atBottom by remember {
    derivedStateOf {
      val info = listState.layoutInfo
      val last = info.visibleItemsInfo.lastOrNull() ?: return@derivedStateOf true
      last.index >= info.totalItemsCount - 1 &&
        last.offset + last.size <= info.viewportEndOffset + 4
    }
  }
  val showFab = !atBottom && items.isNotEmpty()

  LaunchedEffect(listState) {
    snapshotFlow { listState.isScrollInProgress to atBottom }.collect { (scrolling, bottom) ->
      if (scrolling) {
        if (!bottom) autoFollow = false
      } else if (bottom) {
        autoFollow = true
      }
    }
  }

  val lastAssistant = items.lastOrNull() as? TranscriptItem.Assistant
  val streamingLength = lastAssistant?.takeIf { it.streaming }?.text?.length ?: 0

  LaunchedEffect(items.size, streamingLength) {
    if (items.isEmpty()) return@LaunchedEffect
    if (!initialScrollDone) {
      listState.scrollToBottom(items.lastIndex, animate = false)
      initialScrollDone = true
      return@LaunchedEffect
    }
    if (!autoFollow) return@LaunchedEffect
    if (streamingLength > 0) {
      listState.scrollToBottom(items.lastIndex, animate = false)
    } else {
      listState.scrollToBottom(items.lastIndex, animate = true)
    }
  }

  val messageCountBelow by remember {
    derivedStateOf {
      val info = listState.layoutInfo
      val lastVisible = info.visibleItemsInfo.lastOrNull()?.index ?: -1
      val offset = 1 + if (state.attachError != null) 1 else 0
      val lastItem = (lastVisible - offset).coerceAtMost(items.lastIndex)
      var count = 0
      for (index in lastItem + 1..items.lastIndex) {
        when (items[index]) {
          is TranscriptItem.User,
          is TranscriptItem.Assistant,
          is TranscriptItem.Gate -> count += 1
          else -> Unit
        }
      }
      count.coerceAtLeast(1)
    }
  }

  Box(modifier = modifier) {
    if (items.isEmpty() && state.attachError == null) {
      EmptyTranscript(
        state = state,
        actions = actions,
        modifier =
          Modifier.fillMaxSize()
            .padding(top = contentTop + HEADER_EXPANDED_EXTRA, bottom = contentBottom)
            .padding(horizontal = 32.dp),
      )
    } else {
      LazyColumn(
        state = listState,
        modifier = Modifier.fillMaxSize(),
        contentPadding =
          PaddingValues(
            top = contentTop,
            bottom = contentBottom + if (showFab) 56.dp else 0.dp,
          ),
      ) {
        item(key = "header-spacer") { Spacer(Modifier.height(HEADER_EXPANDED_EXTRA)) }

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
          items = items,
          key = { _, item -> item.stableId() },
        ) { index, item ->
          val contentOffset = 1 + if (state.attachError != null) 1 else 0
          val previous = items.getOrNull(index - contentOffset - 1)
          if (item is TranscriptItem.User && index > contentOffset && previous !is TranscriptItem.User) {
            HorizontalDivider(
              modifier = Modifier.padding(horizontal = 20.dp, vertical = 18.dp),
              color = MaterialTheme.colorScheme.outlineVariant.copy(alpha = 0.45f),
            )
          }
          TranscriptRow(
            item = item,
            state = state,
            actions = actions,
            reducedMotion = reducedMotion,
            showAuthor = item is TranscriptItem.Assistant &&
              (index == contentOffset || previous is TranscriptItem.User),
            modifier = if (reducedMotion) Modifier else Modifier.animateItem(),
          )
        }
        item(key = "bottom-spacer") { Spacer(Modifier.height(8.dp)) }
      }
    }

    // Fade the transcript into the app background behind the floating composer.
    Box(
      modifier =
        Modifier.align(Alignment.BottomCenter)
          .fillMaxWidth()
          .height(contentBottom)
          .background(
            Brush.verticalGradient(
              listOf(Color.Transparent, MaterialTheme.colorScheme.background)
            )
          )
    )

    AnimatedVisibility(
      visible = showFab,
      enter =
        if (reducedMotion) EnterTransition.None
        else fadeIn(tween(180)) + scaleIn(tween(180), initialScale = 0.9f),
      exit =
        if (reducedMotion) ExitTransition.None
        else fadeOut(tween(140)) + scaleOut(tween(140), targetScale = 0.9f),
      modifier =
        Modifier.align(Alignment.BottomEnd)
          .padding(end = 16.dp, bottom = contentBottom + 8.dp),
    ) {
      ScrollToBottomFab(
        count = messageCountBelow,
        onClick = {
          autoFollow = true
          scope.launch {
            if (items.isNotEmpty()) {
              listState.scrollToBottom(items.lastIndex, animate = true)
            }
          }
        },
      )
    }
  }
}

@Composable
private fun TranscriptRow(
  item: TranscriptItem,
  state: SessionUiState,
  actions: SessionActions,
  reducedMotion: Boolean,
  showAuthor: Boolean,
  modifier: Modifier = Modifier,
) {
  Box(modifier = modifier.fillMaxWidth()) {
    when (item) {
      is TranscriptItem.User -> UserBubble(item)
      is TranscriptItem.Assistant -> AssistantBlock(item, showAuthor)
      is TranscriptItem.Thinking -> ThinkingRow(item)
      is TranscriptItem.Tool -> ToolCard(item, reducedMotion)
      is TranscriptItem.Gate ->
        GateCard(
          gate = item.gate,
          busy = item.gate.gateId in state.gateBusy,
          connected = state.connected,
          reducedMotion = reducedMotion,
          onApprove = actions.onApprove,
          onDeny = actions.onDeny,
          onAnswer = actions.onAnswer,
        )
      is TranscriptItem.Notice -> NoticeRow(item)
    }
  }
}

@Composable
private fun UserBubble(item: TranscriptItem.User) {
  BoxWithConstraints(
    modifier = Modifier.fillMaxWidth().padding(horizontal = 16.dp, vertical = 8.dp)
  ) {
    val maxBubbleWidth = maxWidth * 0.85f
    Row(modifier = Modifier.fillMaxWidth(), horizontalArrangement = Arrangement.End) {
      Surface(
        shape =
          RoundedCornerShape(
            topStart = 24.dp,
            topEnd = 24.dp,
            bottomEnd = 6.dp,
            bottomStart = 24.dp,
          ),
        color = MaterialTheme.colorScheme.primaryContainer,
        contentColor = MaterialTheme.colorScheme.onPrimaryContainer,
        tonalElevation = 1.dp,
        modifier = Modifier.widthIn(max = maxBubbleWidth),
      ) {
        Text(
          text = item.text,
          style = MaterialTheme.typography.bodyLarge.copy(lineHeight = 25.sp),
          modifier = Modifier.padding(horizontal = 18.dp, vertical = 12.dp),
        )
      }
    }
  }
}

@Composable
private fun AssistantBlock(item: TranscriptItem.Assistant, showAuthor: Boolean) {
  val blocks = remember(item.text) { MarkdownParser.parse(item.text) }
  Column(
    modifier = Modifier.fillMaxWidth().padding(horizontal = 20.dp, vertical = 14.dp),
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
  }
}

@Composable
private fun ThinkingRow(item: TranscriptItem.Thinking) {
  var expanded by rememberSaveable(item.id) { mutableStateOf(false) }
  Column(
    modifier = Modifier.fillMaxWidth().padding(horizontal = 20.dp, vertical = 2.dp)
  ) {
    Row(
      modifier =
        Modifier.fillMaxWidth()
          .clickable { expanded = !expanded }
          .padding(vertical = 8.dp),
      verticalAlignment = Alignment.CenterVertically,
      horizontalArrangement = Arrangement.spacedBy(6.dp),
    ) {
      ChevronGlyph(expanded = expanded, size = 14.dp)
      Text(
        text = if (expanded) "Hide thinking" else "Thinking",
        style = MaterialTheme.typography.labelMedium,
        color = MaterialTheme.colorScheme.onSurfaceVariant,
      )
    }
    AnimatedVisibility(visible = expanded) {
      Text(
        text = item.text,
        style = MaterialTheme.typography.bodyMedium,
        color = MaterialTheme.colorScheme.onSurfaceVariant,
        modifier = Modifier.padding(start = 20.dp, bottom = 10.dp),
      )
    }
  }
}

@Composable
private fun ToolCard(item: TranscriptItem.Tool, reducedMotion: Boolean) {
  var expanded by rememberSaveable(item.id) { mutableStateOf(false) }
  val outcome = classifyToolStatus(item.status)
  val hasOutput = !item.output.isNullOrBlank()
  val statusColor = toolStatusColor(outcome)

  Column(
    modifier =
      Modifier.fillMaxWidth()
        .padding(horizontal = 20.dp, vertical = 2.dp)
        .animateContentSize(animationSpec = if (reducedMotion) snap() else tween(180))
  ) {
    Row(
      modifier =
        Modifier.fillMaxWidth()
          .heightIn(min = 40.dp)
          .clickable(enabled = hasOutput) { expanded = !expanded },
      verticalAlignment = Alignment.CenterVertically,
      horizontalArrangement = Arrangement.spacedBy(8.dp),
    ) {
      Box(
        modifier =
          Modifier.width(3.dp)
            .height(22.dp)
            .background(statusColor, RoundedCornerShape(2.dp))
      )
      Box(modifier = Modifier.alpha(0.72f)) { ToolGlyph(item.name) }
      Text(
        text = item.name,
        style = MaterialTheme.typography.labelLarge,
        color = MaterialTheme.colorScheme.onSurface,
        maxLines = 1,
      )
      if (item.target != null) {
        Text(
          text = item.target,
          style = KepikTextStyles.CodeSmall,
          color = MaterialTheme.colorScheme.onSurfaceVariant,
          maxLines = 1,
          overflow = TextOverflow.Ellipsis,
          modifier = Modifier.weight(1f),
        )
      } else {
        Spacer(Modifier.weight(1f))
      }
      Text(
        text =
          when (outcome) {
            ToolOutcome.Running -> "running"
            ToolOutcome.Ok -> "ok"
            ToolOutcome.Failed -> "error"
            ToolOutcome.Refused -> "refused"
            ToolOutcome.Stopped -> "stopped"
            ToolOutcome.Timeout -> "timeout"
            ToolOutcome.Uncertain -> "unknown"
          },
        style = MaterialTheme.typography.labelSmall,
        color = statusColor,
        maxLines = 1,
      )
      if (hasOutput) {
        ChevronGlyph(expanded = expanded, size = 16.dp)
      }
    }
    if (expanded && hasOutput) {
      Box(
        modifier =
          Modifier.padding(start = 27.dp, top = 4.dp, bottom = 6.dp)
            .fillMaxWidth()
            .heightIn(max = 320.dp)
            .verticalScroll(rememberScrollState())
      ) {
        CodeBlock(
          code = item.output.orEmpty(),
          language = "output",
          modifier = Modifier.fillMaxWidth(),
        )
      }
    }
  }
}

@Composable
private fun toolStatusColor(outcome: ToolOutcome): Color {
  val colors = MaterialTheme.colorScheme
  return when (outcome) {
    ToolOutcome.Running -> colors.primary
    ToolOutcome.Ok -> colors.tertiary
    ToolOutcome.Failed -> colors.error
    ToolOutcome.Refused -> colors.secondary
    ToolOutcome.Stopped,
    ToolOutcome.Timeout -> colors.onSurfaceVariant
    ToolOutcome.Uncertain -> colors.outline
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
            .background(content.copy(alpha = 0.55f), RoundedCornerShape(2.dp))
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
              text = if (expanded) "Hide details" else "Details",
              style = MaterialTheme.typography.labelLarge,
            )
          }
        }
      }
    }
  }
}

/**
 * Keep an error's first actionable sentence visible and put the exact raw
 * message one tap away. A provider failure can carry a multi-kilobyte JSON
 * body; a transcript is not the place for a wall of it.
 */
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
          OutlinedButton(onClick = actions.onRefresh) { Text("Retry") }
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
                "Reconnecting to the daemon…"
              } else {
                "Waiting for the daemon…"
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
          Text(text = "No messages yet", style = MaterialTheme.typography.titleMedium)
          Text(
            text = "Ask Kepik to read, edit, or run something in this project.",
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
      Text(if (loading) "Loading earlier messages…" else "Load earlier messages")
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
      TextButton(onClick = onRetry) { Text("Retry") }
    }
  }
}

@Composable
private fun ScrollToBottomFab(count: Int, onClick: () -> Unit) {
  Surface(
    onClick = onClick,
    shape = CircleShape,
    color = MaterialTheme.colorScheme.primaryContainer,
    contentColor = MaterialTheme.colorScheme.onPrimaryContainer,
    shadowElevation = 4.dp,
    modifier = Modifier.semantics { contentDescription = "Scroll to bottom, $count new" },
  ) {
    Row(
      modifier = Modifier.padding(horizontal = 14.dp, vertical = 10.dp),
      verticalAlignment = Alignment.CenterVertically,
      horizontalArrangement = Arrangement.spacedBy(6.dp),
    ) {
      DownGlyph()
      Text(text = count.toString(), style = KepikTextStyles.Mono)
    }
  }
}

// ---------------------------------------------------------------------------
// Gates
// ---------------------------------------------------------------------------

@OptIn(ExperimentalLayoutApi::class)
@Composable
private fun GateCard(
  gate: dev.kepik.mobile.data.PendingGate,
  busy: Boolean,
  connected: Boolean,
  reducedMotion: Boolean,
  onApprove: (String) -> Unit,
  onDeny: (String) -> Unit,
  onAnswer: (String, String) -> Unit,
) {
  val visibleState = remember { MutableTransitionState(false).apply { targetState = true } }
  AnimatedVisibility(
    visibleState = visibleState,
    enter =
      if (reducedMotion) EnterTransition.None
      else
        fadeIn(tween(180)) +
          slideInVertically(tween(220)) { height -> height / 8 } +
          scaleIn(tween(220), initialScale = 0.97f),
    exit = ExitTransition.None,
  ) {
    GateSurface(
      gate = gate,
      busy = busy,
      connected = connected,
      onApprove = onApprove,
      onDeny = onDeny,
      onAnswer = onAnswer,
    )
  }
}

@OptIn(ExperimentalLayoutApi::class)
@Composable
private fun GateSurface(
  gate: dev.kepik.mobile.data.PendingGate,
  busy: Boolean,
  connected: Boolean,
  onApprove: (String) -> Unit,
  onDeny: (String) -> Unit,
  onAnswer: (String, String) -> Unit,
) {
  val colors = MaterialTheme.colorScheme
  Surface(
    shape = KepikShapes.Card,
    color = colors.surfaceContainerHigh,
    contentColor = colors.onSurface,
    border = BorderStroke(1.5.dp, colors.primary),
    modifier = Modifier.fillMaxWidth().padding(horizontal = 12.dp, vertical = 8.dp),
  ) {
    Column(modifier = Modifier.padding(18.dp)) {
      Row(
        verticalAlignment = Alignment.CenterVertically,
        horizontalArrangement = Arrangement.spacedBy(10.dp),
      ) {
        Surface(
          shape = CircleShape,
          color = colors.primaryContainer,
          contentColor = colors.onPrimaryContainer,
          modifier = Modifier.size(38.dp),
        ) {
          Box(contentAlignment = Alignment.Center) { LockGlyph(color = colors.onPrimaryContainer) }
        }
        Column {
          Text(
            text =
              if (gate.kind == GateKind.Approval) "Approval required"
              else "Kepik needs your input",
            style = MaterialTheme.typography.titleMedium,
            color = colors.primary,
            modifier = Modifier.semantics { heading() },
          )
          Text(
            text = "Waiting for you",
            style = MaterialTheme.typography.labelSmall,
            color = colors.onSurfaceVariant,
          )
        }
      }

      Spacer(Modifier.height(12.dp))
      MarkdownText(
        blocks = remember(gate.description) { MarkdownParser.parse(gate.description) },
        color = colors.onSurface,
      )

      if (!gate.preview.isNullOrBlank()) {
        Spacer(Modifier.height(12.dp))
        Surface(
          shape = RoundedCornerShape(16.dp),
          color = colors.surfaceContainerLowest,
        ) {
          Box(
            modifier =
              Modifier.fillMaxWidth()
                .heightIn(max = 220.dp)
                .verticalScroll(rememberScrollState())
                .padding(2.dp)
          ) {
            CodeBlock(
              code = gate.preview,
              language = "preview",
              modifier = Modifier.fillMaxWidth(),
            )
          }
        }
      }

      Spacer(Modifier.height(16.dp))
      when {
        gate.kind == GateKind.Approval ->
          Row(
            modifier = Modifier.fillMaxWidth(),
            horizontalArrangement = Arrangement.spacedBy(10.dp, Alignment.End),
            verticalAlignment = Alignment.CenterVertically,
          ) {
            if (busy) {
              CircularProgressIndicator(modifier = Modifier.size(18.dp), strokeWidth = 2.dp)
            }
            OutlinedButton(
              onClick = { onDeny(gate.gateId) },
              enabled = connected && !busy,
              modifier = Modifier.heightIn(min = 48.dp),
            ) {
              Text("Deny")
            }
            Button(
              onClick = { onApprove(gate.gateId) },
              enabled = connected && !busy,
              modifier = Modifier.heightIn(min = 48.dp),
            ) {
              Text("Approve")
            }
          }

        gate.options.isNotEmpty() -> {
          val selected = remember(gate.gateId) { mutableStateListOf(gate.options.first()) }
          FlowRow(
            horizontalArrangement = Arrangement.spacedBy(8.dp),
            verticalArrangement = Arrangement.spacedBy(8.dp),
          ) {
            gate.options.forEach { option ->
              FilterChip(
                selected = option in selected,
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
          Spacer(Modifier.height(10.dp))
          Row(
            modifier = Modifier.fillMaxWidth(),
            horizontalArrangement = Arrangement.spacedBy(10.dp, Alignment.End),
            verticalAlignment = Alignment.CenterVertically,
          ) {
            if (busy) {
              CircularProgressIndicator(modifier = Modifier.size(18.dp), strokeWidth = 2.dp)
            }
            Button(
              onClick = {
                val answer =
                  if (gate.multiple) {
                    buildJsonArray {
                        selected.forEach { add(kotlinx.serialization.json.JsonPrimitive(it)) }
                      }
                      .toString()
                  } else {
                    selected.first()
                  }
                onAnswer(gate.gateId, answer)
              },
              enabled = connected && !busy && selected.isNotEmpty(),
              modifier = Modifier.heightIn(min = 48.dp),
            ) {
              Text("Send")
            }
          }
        }

        else -> {
          var answer by rememberSaveable(gate.gateId) { mutableStateOf("") }
          OutlinedTextField(
            value = answer,
            onValueChange = { answer = it },
            modifier = Modifier.fillMaxWidth(),
            placeholder = { Text("Type an answer…") },
            maxLines = 4,
            enabled = connected && !busy,
            shape = RoundedCornerShape(20.dp),
          )
          Spacer(Modifier.height(10.dp))
          Row(
            modifier = Modifier.fillMaxWidth(),
            horizontalArrangement = Arrangement.spacedBy(10.dp, Alignment.End),
            verticalAlignment = Alignment.CenterVertically,
          ) {
            if (busy) {
              CircularProgressIndicator(modifier = Modifier.size(18.dp), strokeWidth = 2.dp)
            }
            Button(
              onClick = { onAnswer(gate.gateId, answer.trim()) },
              enabled = connected && !busy && answer.isNotBlank(),
              modifier = Modifier.heightIn(min = 48.dp),
            ) {
              Text("Send")
            }
          }
        }
      }
    }
  }
}

// ---------------------------------------------------------------------------
// Composer
// ---------------------------------------------------------------------------

@Composable
private fun SessionComposer(
  state: SessionUiState,
  actions: SessionActions,
  elapsedMillis: Long?,
  onHeightChange: (Dp) -> Unit,
  modifier: Modifier = Modifier,
) {
  val density = LocalDensity.current
  val running = state.transcript.running
  val hint =
    when {
      !state.connected -> "Disconnected"
      state.draft.isNotEmpty() ->
        if (state.draft.length == 1) "1 character" else "${state.draft.length} characters"
      state.transcript.queuedCount > 0 ->
        if (state.transcript.queuedCount == 1) "1 message waiting"
        else "${state.transcript.queuedCount} messages waiting"
      else -> null
    }

  Column(modifier = modifier.fillMaxWidth().imePadding().navigationBarsPadding()) {
    Column(
      modifier =
        Modifier.fillMaxWidth()
          .onSizeChanged { onHeightChange(with(density) { it.height.toDp() }) }
          .padding(horizontal = 12.dp, vertical = 8.dp)
    ) {
      Surface(
        shape = KepikShapes.Card,
        color = MaterialTheme.colorScheme.surfaceContainerHigh,
        tonalElevation = 3.dp,
        shadowElevation = 8.dp,
      ) {
        Column {
          if (hint != null || running || state.composerError != null) {
            Column(
              modifier = Modifier.padding(start = 16.dp, end = 12.dp, top = 10.dp),
              verticalArrangement = Arrangement.spacedBy(4.dp),
            ) {
              if (running && elapsedMillis != null) {
                Row(
                  modifier = Modifier.fillMaxWidth(),
                  verticalAlignment = Alignment.CenterVertically,
                  horizontalArrangement = Arrangement.spacedBy(8.dp),
                ) {
                  RunningDot(elapsedMillis = elapsedMillis)
                  Text(
                    text = "writing",
                    style = MaterialTheme.typography.labelSmall,
                    color = MaterialTheme.colorScheme.onSurfaceVariant,
                  )
                  Spacer(Modifier.weight(1f))
                  if (state.transcript.queuedCount > 0) {
                    Text(
                      text =
                        if (state.transcript.queuedCount == 1) "1 message waiting"
                        else "${state.transcript.queuedCount} messages waiting",
                      style = MaterialTheme.typography.labelSmall,
                      color = MaterialTheme.colorScheme.onSurfaceVariant,
                    )
                  }
                }
              } else if (hint != null) {
                Text(
                  text = hint,
                  style = MaterialTheme.typography.labelSmall,
                  color =
                    if (!state.connected) MaterialTheme.colorScheme.error
                    else MaterialTheme.colorScheme.onSurfaceVariant,
                )
              }
              state.composerError?.let { message ->
                Text(
                  text = message,
                  style = MaterialTheme.typography.bodySmall,
                  color = MaterialTheme.colorScheme.error,
                )
              }
            }
          }

          Row(
            modifier = Modifier.padding(start = 14.dp, end = 8.dp, top = 8.dp, bottom = 8.dp),
            verticalAlignment = Alignment.Bottom,
            horizontalArrangement = Arrangement.spacedBy(8.dp),
          ) {
          OutlinedTextField(
            value = state.draft,
            onValueChange = actions.onDraftChange,
            modifier = Modifier.weight(1f),
            placeholder = { Text("Message Kepik…") },
            maxLines = 6,
            shape = RoundedCornerShape(20.dp),
            enabled = state.connected && !state.sending && !state.loading,
            keyboardOptions =
              KeyboardOptions(capitalization = KeyboardCapitalization.Sentences),
            textStyle = MaterialTheme.typography.bodyLarge,
            colors =
              OutlinedTextFieldDefaults.colors(
                focusedContainerColor = Color.Transparent,
                unfocusedContainerColor = Color.Transparent,
                disabledContainerColor = Color.Transparent,
                focusedBorderColor = MaterialTheme.colorScheme.primary.copy(alpha = 0.65f),
                unfocusedBorderColor = Color.Transparent,
                disabledBorderColor = Color.Transparent,
              ),
          )

          if (running) {
            FilledTonalIconButton(
              onClick = actions.onStop,
              enabled = state.connected && !state.interrupting,
              modifier =
                Modifier.size(48.dp).semantics { contentDescription = "Stop" },
            ) {
              if (state.interrupting) {
                CircularProgressIndicator(modifier = Modifier.size(18.dp), strokeWidth = 2.dp)
              } else {
                StopGlyph()
              }
            }
          }

          FilledIconButton(
            onClick = actions.onSend,
            enabled = state.canSend || (state.sending && state.connected),
            modifier =
              Modifier.size(48.dp).semantics { contentDescription = "Send" },
          ) {
            if (state.sending) {
              CircularProgressIndicator(
                modifier = Modifier.size(18.dp),
                strokeWidth = 2.dp,
                color = MaterialTheme.colorScheme.onPrimary,
              )
            } else {
              SendGlyph()
            }
          }
        }
      }
    }
  }
}
}

// ---------------------------------------------------------------------------
// Glyphs
// ---------------------------------------------------------------------------

@Composable
private fun BackGlyph() {
  val color = LocalContentColor.current
  Canvas(modifier = Modifier.size(22.dp)) {
    val stroke = 2.dp.toPx()
    drawLine(
      color = color,
      start = Offset(size.width * 0.62f, size.height * 0.18f),
      end = Offset(size.width * 0.30f, size.height * 0.50f),
      strokeWidth = stroke,
      cap = StrokeCap.Round,
    )
    drawLine(
      color = color,
      start = Offset(size.width * 0.30f, size.height * 0.50f),
      end = Offset(size.width * 0.62f, size.height * 0.82f),
      strokeWidth = stroke,
      cap = StrokeCap.Round,
    )
  }
}

@Composable
private fun SendGlyph() {
  val color = LocalContentColor.current
  Canvas(modifier = Modifier.size(22.dp)) {
    val stroke = 2.dp.toPx()
    drawLine(
      color = color,
      start = Offset(size.width * 0.5f, size.height * 0.78f),
      end = Offset(size.width * 0.5f, size.height * 0.24f),
      strokeWidth = stroke,
      cap = StrokeCap.Round,
    )
    drawLine(
      color = color,
      start = Offset(size.width * 0.5f, size.height * 0.24f),
      end = Offset(size.width * 0.28f, size.height * 0.46f),
      strokeWidth = stroke,
      cap = StrokeCap.Round,
    )
    drawLine(
      color = color,
      start = Offset(size.width * 0.5f, size.height * 0.24f),
      end = Offset(size.width * 0.72f, size.height * 0.46f),
      strokeWidth = stroke,
      cap = StrokeCap.Round,
    )
  }
}

@Composable
private fun StopGlyph() {
  val color = LocalContentColor.current
  Canvas(modifier = Modifier.size(20.dp)) {
    drawRoundRect(
      color = color,
      topLeft = Offset(size.width * 0.24f, size.height * 0.24f),
      size = Size(size.width * 0.52f, size.height * 0.52f),
      cornerRadius = CornerRadius(2.dp.toPx()),
    )
  }
}

@Composable
private fun MoreGlyph() {
  val color = LocalContentColor.current
  Canvas(modifier = Modifier.size(22.dp)) {
    val radius = 1.8.dp.toPx()
    for (x in listOf(0.25f, 0.5f, 0.75f)) {
      drawCircle(color = color, radius = radius, center = Offset(size.width * x, size.height * 0.5f))
    }
  }
}

@Composable
private fun ChevronGlyph(expanded: Boolean, size: Dp = 16.dp) {
  val color = LocalContentColor.current
  Canvas(modifier = Modifier.size(size)) {
    val stroke = 1.8.dp.toPx()
    val midY = this.size.height * 0.5f
    if (expanded) {
      drawLine(
        color = color,
        start = Offset(this.size.width * 0.25f, midY + this.size.height * 0.12f),
        end = Offset(this.size.width * 0.5f, midY - this.size.height * 0.12f),
        strokeWidth = stroke,
        cap = StrokeCap.Round,
      )
      drawLine(
        color = color,
        start = Offset(this.size.width * 0.5f, midY - this.size.height * 0.12f),
        end = Offset(this.size.width * 0.75f, midY + this.size.height * 0.12f),
        strokeWidth = stroke,
        cap = StrokeCap.Round,
      )
    } else {
      drawLine(
        color = color,
        start = Offset(this.size.width * 0.25f, midY - this.size.height * 0.12f),
        end = Offset(this.size.width * 0.5f, midY + this.size.height * 0.12f),
        strokeWidth = stroke,
        cap = StrokeCap.Round,
      )
      drawLine(
        color = color,
        start = Offset(this.size.width * 0.5f, midY + this.size.height * 0.12f),
        end = Offset(this.size.width * 0.75f, midY - this.size.height * 0.12f),
        strokeWidth = stroke,
        cap = StrokeCap.Round,
      )
    }
  }
}

@Composable
private fun DownGlyph() {
  val color = LocalContentColor.current
  Canvas(modifier = Modifier.size(18.dp)) {
    val stroke = 2.dp.toPx()
    drawLine(
      color = color,
      start = Offset(size.width * 0.5f, size.height * 0.20f),
      end = Offset(size.width * 0.5f, size.height * 0.78f),
      strokeWidth = stroke,
      cap = StrokeCap.Round,
    )
    drawLine(
      color = color,
      start = Offset(size.width * 0.5f, size.height * 0.78f),
      end = Offset(size.width * 0.30f, size.height * 0.58f),
      strokeWidth = stroke,
      cap = StrokeCap.Round,
    )
    drawLine(
      color = color,
      start = Offset(size.width * 0.5f, size.height * 0.78f),
      end = Offset(size.width * 0.70f, size.height * 0.58f),
      strokeWidth = stroke,
      cap = StrokeCap.Round,
    )
  }
}

@Composable
private fun LockGlyph(color: Color) {
  Canvas(modifier = Modifier.size(22.dp)) {
    val stroke = 1.8.dp.toPx()
    val bodyTop = size.height * 0.45f
    drawRoundRect(
      color = color,
      topLeft = Offset(size.width * 0.20f, bodyTop),
      size = Size(size.width * 0.60f, size.height * 0.42f),
      cornerRadius = CornerRadius(3.dp.toPx()),
      style = Stroke(stroke),
    )
    drawArc(
      color = color,
      startAngle = 180f,
      sweepAngle = 180f,
      useCenter = false,
      topLeft = Offset(size.width * 0.32f, size.height * 0.16f),
      size = Size(size.width * 0.36f, size.height * 0.40f),
      style = Stroke(stroke),
    )
    drawCircle(
      color = color,
      radius = 1.6.dp.toPx(),
      center = Offset(size.width * 0.5f, size.height * 0.64f),
    )
  }
}

@Composable
private fun ToolGlyph(name: String) {
  val color = LocalContentColor.current
  val key = name.lowercase()
  Canvas(modifier = Modifier.size(16.dp)) {
    val stroke = 1.5.dp.toPx()
    when {
      key.contains("read") || key.contains("file") -> {
        drawRoundRect(
          color = color,
          topLeft = Offset(size.width * 0.20f, size.height * 0.12f),
          size = Size(size.width * 0.58f, size.height * 0.76f),
          cornerRadius = CornerRadius(1.6.dp.toPx()),
          style = Stroke(stroke),
        )
        drawLine(
          color = color,
          start = Offset(size.width * 0.32f, size.height * 0.36f),
          end = Offset(size.width * 0.66f, size.height * 0.36f),
          strokeWidth = stroke,
          cap = StrokeCap.Round,
        )
        drawLine(
          color = color,
          start = Offset(size.width * 0.32f, size.height * 0.54f),
          end = Offset(size.width * 0.60f, size.height * 0.54f),
          strokeWidth = stroke,
          cap = StrokeCap.Round,
        )
      }
      key.contains("list") || key.contains("glob") || key.contains("dir") -> {
        drawRoundRect(
          color = color,
          topLeft = Offset(size.width * 0.14f, size.height * 0.24f),
          size = Size(size.width * 0.72f, size.height * 0.54f),
          cornerRadius = CornerRadius(2.dp.toPx()),
          style = Stroke(stroke),
        )
        drawLine(
          color = color,
          start = Offset(size.width * 0.18f, size.height * 0.38f),
          end = Offset(size.width * 0.82f, size.height * 0.38f),
          strokeWidth = stroke,
        )
      }
      key.contains("search") || key.contains("grep") || key.contains("find") -> {
        drawCircle(
          color = color,
          radius = size.width * 0.24f,
          center = Offset(size.width * 0.42f, size.height * 0.40f),
          style = Stroke(stroke),
        )
        drawLine(
          color = color,
          start = Offset(size.width * 0.60f, size.height * 0.58f),
          end = Offset(size.width * 0.82f, size.height * 0.80f),
          strokeWidth = stroke,
          cap = StrokeCap.Round,
        )
      }
      key.contains("edit") || key.contains("write") || key.contains("patch") -> {
        drawLine(
          color = color,
          start = Offset(size.width * 0.26f, size.height * 0.74f),
          end = Offset(size.width * 0.72f, size.height * 0.28f),
          strokeWidth = stroke,
          cap = StrokeCap.Round,
        )
        drawLine(
          color = color,
          start = Offset(size.width * 0.66f, size.height * 0.22f),
          end = Offset(size.width * 0.78f, size.height * 0.34f),
          strokeWidth = stroke,
          cap = StrokeCap.Round,
        )
      }
      key.contains("exec") ||
        key.contains("spawn") ||
        key.contains("proc") ||
        key.contains("shell") -> {
        drawLine(
          color = color,
          start = Offset(size.width * 0.24f, size.height * 0.32f),
          end = Offset(size.width * 0.44f, size.height * 0.50f),
          strokeWidth = stroke,
          cap = StrokeCap.Round,
        )
        drawLine(
          color = color,
          start = Offset(size.width * 0.44f, size.height * 0.50f),
          end = Offset(size.width * 0.24f, size.height * 0.68f),
          strokeWidth = stroke,
          cap = StrokeCap.Round,
        )
        drawLine(
          color = color,
          start = Offset(size.width * 0.54f, size.height * 0.70f),
          end = Offset(size.width * 0.78f, size.height * 0.70f),
          strokeWidth = stroke,
          cap = StrokeCap.Round,
        )
      }
      else -> {
        drawRoundRect(
          color = color,
          topLeft = Offset(size.width * 0.20f, size.height * 0.20f),
          size = Size(size.width * 0.60f, size.height * 0.60f),
          cornerRadius = CornerRadius(3.dp.toPx()),
          style = Stroke(stroke),
        )
        drawCircle(
          color = color,
          radius = 1.5.dp.toPx(),
          center = Offset(size.width * 0.5f, size.height * 0.5f),
        )
      }
    }
  }
}

// ---------------------------------------------------------------------------
// Small helpers
// ---------------------------------------------------------------------------

@Composable
private fun rememberReducedMotion(): Boolean {
  val context = LocalContext.current
  return remember(context) {
    val scale =
      runCatching {
          Settings.Global.getFloat(
            context.contentResolver,
            Settings.Global.ANIMATOR_DURATION_SCALE,
            1f,
          )
        }
        .getOrDefault(1f)
    scale == 0f || !ValueAnimator.areAnimatorsEnabled()
  }
}

private fun projectName(cwd: String?): String? {
  val trimmed = cwd?.trim()?.trimEnd('/', '\\') ?: return null
  if (trimmed.isEmpty()) return null
  return trimmed.substringAfterLast('/').substringAfterLast('\\').ifBlank { trimmed }
}

/**
 * Align the last item's end, not its start. A tall final assistant message
 * needs the extra scroll; `scrollToItem(last)` alone leaves its tail under the
 * composer.
 */
private suspend fun LazyListState.scrollToBottom(index: Int, animate: Boolean) {
  if (animate) {
    animateScrollToItem(index)
    animateScrollBy(SCROLL_END_OVERSHOOT)
  } else {
    scrollToItem(index)
    scrollBy(SCROLL_END_OVERSHOOT)
  }
}

private const val SCROLL_END_OVERSHOOT = 100_000f

private fun DataConnectionState.toPillState(): PillConnectionState =
  when (this) {
    DataConnectionState.Idle -> PillConnectionState.Idle
    DataConnectionState.Connecting -> PillConnectionState.Connecting
    DataConnectionState.Connected -> PillConnectionState.Connected
    DataConnectionState.Reconnecting -> PillConnectionState.Reconnecting
    DataConnectionState.Failed -> PillConnectionState.Failed
  }

private val HEADER_COLLAPSED = 60.dp
private val HEADER_EXPANDED_EXTRA = 86.dp

@Preview(name = "Session · light", showBackground = true, showSystemUi = true, heightDp = 900)
@Composable
private fun SessionScreenLightPreview() {
  KepikTheme(darkTheme = false) { SessionPreviewContent() }
}

@Preview(
  name = "Session · dark",
  showBackground = true,
  showSystemUi = true,
  heightDp = 900,
  uiMode = 0x20,
)
@Composable
private fun SessionScreenDarkPreview() {
  KepikTheme(darkTheme = true) { SessionPreviewContent() }
}

@Composable
private fun SessionPreviewContent() {
  val state = remember {
    val snapshot = FakeKepikApi().previewSnapshot
    SessionUiState(
      sessionId = snapshot.session.sessionId,
      transcript = SessionReducer().applySnapshot(SessionTranscript(), snapshot),
      connection = DataConnectionState.Connected,
      loading = false,
    )
  }
  SessionScreenContent(
    state = state,
    actions =
      SessionActions(
        onBack = {},
        onDraftChange = {},
        onSend = {},
        onStop = {},
        onApprove = {},
        onDeny = {},
        onAnswer = { _, _ -> },
        onRefresh = {},
        onLoadEarlier = {},
        onCopySessionId = {},
      ),
  )
}
