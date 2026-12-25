package dev.kepik.mobile.ui.sessions

import android.content.ClipData
import androidx.compose.animation.AnimatedVisibility
import androidx.compose.animation.core.LinearEasing
import androidx.compose.animation.core.RepeatMode
import androidx.compose.animation.core.animateFloat
import androidx.compose.animation.core.infiniteRepeatable
import androidx.compose.animation.core.rememberInfiniteTransition
import androidx.compose.animation.core.tween
import androidx.compose.animation.expandVertically
import androidx.compose.animation.fadeIn
import androidx.compose.animation.fadeOut
import androidx.compose.animation.shrinkVertically
import androidx.compose.foundation.ExperimentalFoundationApi
import androidx.compose.foundation.background
import androidx.compose.foundation.combinedClickable
import androidx.compose.foundation.layout.Arrangement
import androidx.compose.foundation.layout.Box
import androidx.compose.foundation.layout.Column
import androidx.compose.foundation.layout.PaddingValues
import androidx.compose.foundation.layout.Row
import androidx.compose.foundation.layout.Spacer
import androidx.compose.foundation.layout.fillMaxSize
import androidx.compose.foundation.layout.fillMaxWidth
import androidx.compose.foundation.layout.height
import androidx.compose.foundation.layout.heightIn
import androidx.compose.foundation.layout.padding
import androidx.compose.foundation.layout.size
import androidx.compose.foundation.layout.width
import androidx.compose.foundation.lazy.LazyColumn
import androidx.compose.foundation.lazy.LazyRow
import androidx.compose.foundation.lazy.items
import androidx.compose.foundation.lazy.itemsIndexed
import androidx.compose.foundation.lazy.rememberLazyListState
import androidx.compose.foundation.shape.CircleShape
import androidx.compose.foundation.text.BasicTextField
import androidx.compose.foundation.text.KeyboardOptions
import androidx.compose.foundation.text.input.TextFieldLineLimits
import androidx.compose.foundation.text.input.rememberTextFieldState
import androidx.compose.foundation.text.input.setTextAndPlaceCursorAtEnd
import androidx.compose.material3.DropdownMenu
import androidx.compose.material3.DropdownMenuItem
import androidx.compose.material3.ExperimentalMaterial3Api
import androidx.compose.material3.ExperimentalMaterial3ExpressiveApi
import androidx.compose.material3.ExtendedFloatingActionButton
import androidx.compose.material3.FilterChip
import androidx.compose.material3.FilterChipDefaults
import androidx.compose.material3.Icon
import androidx.compose.material3.IconButton
import androidx.compose.material3.LoadingIndicator
import androidx.compose.material3.MaterialTheme
import androidx.compose.material3.SnackbarHost
import androidx.compose.material3.SnackbarHostState
import androidx.compose.material3.Surface
import androidx.compose.material3.Text
import androidx.compose.material3.TextButton
import androidx.compose.material3.pulltorefresh.PullToRefreshBox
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
import androidx.compose.ui.draw.alpha
import androidx.compose.ui.draw.clip
import androidx.compose.ui.focus.FocusRequester
import androidx.compose.ui.focus.focusRequester
import androidx.compose.ui.graphics.Shape
import androidx.compose.ui.graphics.SolidColor
import androidx.compose.ui.platform.ClipEntry
import androidx.compose.ui.platform.LocalClipboard
import androidx.compose.ui.platform.LocalConfiguration
import androidx.compose.ui.platform.LocalSoftwareKeyboardController
import androidx.compose.ui.res.stringResource
import androidx.compose.ui.semantics.contentDescription
import androidx.compose.ui.semantics.semantics
import androidx.compose.ui.text.input.ImeAction
import androidx.compose.ui.text.style.TextOverflow
import androidx.compose.ui.unit.IntSize
import androidx.compose.ui.unit.dp
import androidx.lifecycle.compose.collectAsStateWithLifecycle
import androidx.lifecycle.viewmodel.compose.viewModel
import dev.kepik.mobile.R
import dev.kepik.mobile.data.AppSettings
import dev.kepik.mobile.data.ConnectionState
import dev.kepik.mobile.data.KepikApi
import dev.kepik.mobile.data.SessionSummary
import dev.kepik.mobile.data.SettingsStore
import dev.kepik.mobile.ui.components.ConnectionPill
import dev.kepik.mobile.ui.components.EmptyState
import dev.kepik.mobile.ui.components.KepikGlyphs
import dev.kepik.mobile.ui.components.KepikScaffold
import dev.kepik.mobile.ui.components.KepikTopBar
import dev.kepik.mobile.ui.components.Monogram
import dev.kepik.mobile.ui.theme.KepikMotion
import dev.kepik.mobile.ui.theme.KepikShapes
import dev.kepik.mobile.ui.theme.KepikSpacing
import dev.kepik.mobile.ui.theme.KepikTextStyles
import dev.kepik.mobile.ui.theme.rememberReducedMotion
import kotlinx.coroutines.CancellationException
import kotlinx.coroutines.launch

@OptIn(
  ExperimentalMaterial3Api::class,
  ExperimentalFoundationApi::class,
  ExperimentalMaterial3ExpressiveApi::class,
)
@Composable
fun SessionsScreen(
  client: KepikApi,
  settings: AppSettings,
  settingsActions: SettingsActions,
  lastError: () -> String?,
  onOpenSession: (String) -> Unit,
  modifier: Modifier = Modifier,
  settingsStore: SettingsStore? = null,
  viewModel: SessionsViewModel = viewModel { SessionsViewModel(client, lastError, settingsStore) },
) {
  val state by viewModel.state.collectAsStateWithLifecycle()
  val connection by viewModel.connection.collectAsStateWithLifecycle()
  val duplicateIds = remember(state.sessions) { duplicateTitleSessionIds(state.sessions) }
  val animationsEnabled = !rememberReducedMotion()
  val keyboard = LocalSoftwareKeyboardController.current
  val clipboard = LocalClipboard.current
  val snackbarHostState = remember { SnackbarHostState() }
  val listState = rememberLazyListState()
  val isFrench = LocalConfiguration.current.locales[0]?.language == "fr"

  var showDiagnosticsSheet by rememberSaveable { mutableStateOf(false) }
  var showSettingsSheet by rememberSaveable { mutableStateOf(false) }
  var showNewSessionSheet by rememberSaveable { mutableStateOf(false) }
  var searchExpanded by rememberSaveable { mutableStateOf(false) }
  var reconnecting by remember { mutableStateOf(false) }
  var reconnectError by remember { mutableStateOf<String?>(null) }
  val focusRequester = remember { FocusRequester() }
  val scope = rememberCoroutineScope()

  val fabExpanded by remember {
    derivedStateOf { listState.firstVisibleItemIndex == 0 && listState.firstVisibleItemScrollOffset < 80 }
  }
  val runningCount = remember(state.sessions) { state.sessions.count { it.running } }

  val unreachableMessage = stringResource(R.string.connection_error_unreachable)
  val copiedIdMessage = stringResource(R.string.session_copied_id)

  fun closeSearchAndFilters() {
    searchExpanded = false
    viewModel.clearQuery()
    viewModel.selectProjectFilter(null)
    viewModel.setRunningOnlyFilter(false)
    keyboard?.hide()
  }

  fun closeSearch() {
    searchExpanded = false
    viewModel.clearQuery()
    keyboard?.hide()
  }

  fun reconnect() {
    if (reconnecting) return
    scope.launch {
      reconnecting = true
      reconnectError = null
      try {
        client.connect(settings.serverUrl)
        if (client.state.value != ConnectionState.Connected) {
          reconnectError = lastError() ?: unreachableMessage
        }
      } catch (cancellation: CancellationException) {
        throw cancellation
      } catch (failure: Exception) {
        reconnectError = failure.message ?: unreachableMessage
      } finally {
        reconnecting = false
      }
    }
  }

  LaunchedEffect(connection) {
    if (connection == ConnectionState.Connected) reconnectError = null
  }
  LaunchedEffect(searchExpanded) {
    if (searchExpanded) focusRequester.requestFocus()
  }

  KepikScaffold(
    modifier = modifier,
    snackbarHost = { SnackbarHost(hostState = snackbarHostState) },
    topBar = {
      KepikTopBar(
        title = {
          Row(verticalAlignment = Alignment.CenterVertically) {
            Text(
              text = stringResource(R.string.sessions_title),
              style = MaterialTheme.typography.titleLarge,
              color = MaterialTheme.colorScheme.onSurface,
            )
            if (state.sessions.isNotEmpty()) {
              Spacer(Modifier.width(KepikSpacing.Space100))
              Surface(
                shape = KepikShapes.Full,
                color = MaterialTheme.colorScheme.surfaceContainerHigh,
              ) {
                Text(
                  text = state.sessions.size.toString(),
                  style = KepikTextStyles.Mono,
                  color = MaterialTheme.colorScheme.onSurfaceVariant,
                  modifier = Modifier.padding(horizontal = 8.dp, vertical = 2.dp),
                )
              }
            }
          }
        },
        actions = {
          ConnectionPill(
            state = connection.toPillState(),
            latencyMs = state.latencyMs,
            onClick = { showDiagnosticsSheet = true },
          )
          IconButton(
            onClick = {
              if (searchExpanded || state.query.isNotEmpty()) closeSearch()
              else searchExpanded = true
            },
          ) {
            Icon(
              imageVector = KepikGlyphs.Search,
              contentDescription = stringResource(R.string.action_search),
              tint =
                if (searchExpanded || state.query.isNotEmpty()) MaterialTheme.colorScheme.primary
                else MaterialTheme.colorScheme.onSurfaceVariant,
            )
          }
          IconButton(onClick = { showSettingsSheet = true }) {
            Icon(
              imageVector = KepikGlyphs.Settings,
              contentDescription = stringResource(R.string.settings_title),
              tint = MaterialTheme.colorScheme.onSurfaceVariant,
            )
          }
        },
      )
    },
    floatingActionButton = {
      ExtendedFloatingActionButton(
        onClick = {
          viewModel.clearCreateSessionError()
          showNewSessionSheet = true
        },
        expanded = fabExpanded,
        shape = KepikShapes.LargeIncreased,
        containerColor = MaterialTheme.colorScheme.primaryContainer,
        contentColor = MaterialTheme.colorScheme.onPrimaryContainer,
        icon = {
          Icon(
            imageVector = KepikGlyphs.Add,
            contentDescription = null,
          )
        },
        text = {
          Text(
            text = stringResource(R.string.sessions_new_session),
            style = MaterialTheme.typography.labelLarge,
          )
        },
      )
    },
  ) { padding ->
    Column(modifier = Modifier.fillMaxSize().padding(padding)) {
      AnimatedVisibility(
        visible = searchExpanded,
        enter =
          fadeIn(animationSpec = KepikMotion.DefaultEffects) +
            expandVertically(animationSpec = KepikMotion.expand<IntSize>()),
        exit =
          fadeOut(animationSpec = KepikMotion.FastEffects) +
            shrinkVertically(animationSpec = KepikMotion.expand<IntSize>()),
      ) {
        SearchField(
          query = state.query,
          onQueryChange = viewModel::onQueryChange,
          onClose = ::closeSearch,
          focusRequester = focusRequester,
          onSearch = { keyboard?.hide() },
        )
      }

      if (state.sessions.isNotEmpty()) {
        SessionFilterRow(
          knownProjects = state.knownProjects,
          selectedProject = state.selectedProjectFilter,
          runningOnly = state.runningOnlyFilter,
          runningCount = runningCount,
          allLabel = if (isFrench) "Tous" else "All",
          onSelectAll = {
            viewModel.selectProjectFilter(null)
            viewModel.setRunningOnlyFilter(false)
          },
          onToggleRunning = viewModel::toggleRunningOnlyFilter,
          onSelectProject = viewModel::selectProjectFilter,
        )
      }

      PullToRefreshBox(
        isRefreshing = state.refreshing,
        onRefresh = { viewModel.refresh() },
        modifier = Modifier.fillMaxSize(),
      ) {
        LazyColumn(
          state = listState,
          modifier = Modifier.fillMaxSize(),
          contentPadding =
            PaddingValues(
              start = KepikSpacing.Space200,
              end = KepikSpacing.Space200,
              top = KepikSpacing.Space50,
              bottom = 96.dp,
            ),
          verticalArrangement = Arrangement.spacedBy(2.dp),
        ) {
          if (state.loading && state.sessions.isEmpty()) {
            item(key = "loading") {
              Box(
                modifier = Modifier.fillParentMaxSize(),
                contentAlignment = Alignment.Center,
              ) {
                Column(
                  horizontalAlignment = Alignment.CenterHorizontally,
                  verticalArrangement = Arrangement.spacedBy(KepikSpacing.Space150),
                ) {
                  LoadingIndicator(
                    color = MaterialTheme.colorScheme.primary,
                    modifier = Modifier.size(48.dp),
                  )
                  Text(
                    text = stringResource(R.string.state_loading),
                    style = MaterialTheme.typography.bodyMedium,
                    color = MaterialTheme.colorScheme.onSurfaceVariant,
                  )
                }
              }
            }
          } else if (state.error != null && state.sessions.isEmpty()) {
            item(key = "error") {
              ErrorCard(
                error = state.error.orEmpty(),
                onRetry = {
                  if (client.state.value == ConnectionState.Connected) {
                    viewModel.refresh()
                  } else {
                    reconnect()
                  }
                },
              )
            }
          } else if (state.showNoResults) {
            item(key = "no-results") {
              EmptyState(
                title = stringResource(R.string.sessions_search_empty_title),
                body = stringResource(R.string.sessions_search_empty_body),
                actionLabel = stringResource(R.string.action_clear),
                onAction = ::closeSearchAndFilters,
                modifier = Modifier.fillParentMaxHeight(0.7f),
              )
            }
          } else if (state.showEmptyState) {
            item(key = "empty") {
              EmptyState(
                title = stringResource(R.string.sessions_empty_title),
                body = stringResource(R.string.sessions_empty_body),
                actionLabel = stringResource(R.string.sessions_empty_action),
                onAction = {
                  viewModel.clearCreateSessionError()
                  showNewSessionSheet = true
                },
                modifier = Modifier.fillParentMaxHeight(0.7f),
              )
            }
          } else {
            if (state.error != null) {
              item(key = "refresh-error") {
                RefreshErrorBanner(
                  error = state.error.orEmpty(),
                  onRetry = { viewModel.refresh() },
                )
              }
            }
            state.groups.forEach { group ->
              item(key = "project:${group.cwd}") {
                ProjectHeader(
                  group = group,
                  modifier = Modifier.padding(top = KepikSpacing.Space150, bottom = KepikSpacing.Space75),
                )
              }
              itemsIndexed(
                items = group.sessions,
                key = { _, session -> session.sessionId },
              ) { index, session ->
                val isPinned = session.sessionId in state.pinnedSessionIds
                SessionGroupCard(
                  session = session,
                  project = group.project,
                  disambiguate = session.sessionId in duplicateIds,
                  isPinned = isPinned,
                  shape = KepikShapes.groupShape(index = index, count = group.sessions.size),
                  animationsEnabled = animationsEnabled,
                  onClick = { onOpenSession(session.sessionId) },
                  onTogglePin = { viewModel.togglePin(session.sessionId) },
                  onCopyId = {
                    scope.launch {
                      clipboard.setClipEntry(
                        ClipEntry(ClipData.newPlainText("Session ID", session.sessionId)),
                      )
                      snackbarHostState.showSnackbar(copiedIdMessage)
                    }
                  },
                )
              }
            }
          }
        }
      }
    }
  }

  if (showNewSessionSheet) {
    NewSessionSheet(
      knownProjects = state.knownProjects,
      creating = state.creatingSession,
      error = state.createSessionError,
      onClearError = viewModel::clearCreateSessionError,
      onCreate = { cwd, model ->
        viewModel.createSession(cwd = cwd, model = model) { created ->
          showNewSessionSheet = false
          onOpenSession(created.sessionId)
        }
      },
      onDismiss = { showNewSessionSheet = false },
    )
  }

  if (showDiagnosticsSheet) {
    ConnectionDiagnosticsSheet(
      serverUrl = settings.serverUrl,
      connection = connection,
      latencyMs = state.latencyMs,
      client = client,
      lastError = lastError,
      reconnecting = reconnecting,
      reconnectError = reconnectError,
      onReconnect = ::reconnect,
      onDisconnect = {
        client.disconnect()
        showDiagnosticsSheet = false
      },
      onEditUrl = {
        showDiagnosticsSheet = false
        showSettingsSheet = true
      },
      onDismiss = { showDiagnosticsSheet = false },
    )
  }

  if (showSettingsSheet) {
    SettingsSheet(
      settings = settings,
      connection = connection,
      client = client,
      lastError = lastError,
      actions = settingsActions,
      onDismiss = { showSettingsSheet = false },
    )
  }
}

@Composable
private fun SessionFilterRow(
  knownProjects: List<String>,
  selectedProject: String?,
  runningOnly: Boolean,
  runningCount: Int,
  allLabel: String,
  onSelectAll: () -> Unit,
  onToggleRunning: () -> Unit,
  onSelectProject: (String) -> Unit,
) {
  val colors = MaterialTheme.colorScheme
  LazyRow(
    modifier = Modifier.fillMaxWidth(),
    contentPadding = PaddingValues(horizontal = KepikSpacing.Space200, vertical = KepikSpacing.Space75),
    horizontalArrangement = Arrangement.spacedBy(KepikSpacing.Space100),
  ) {
    item(key = "filter-all") {
      val selected = selectedProject == null && !runningOnly
      FilterChip(
        selected = selected,
        onClick = onSelectAll,
        shape = KepikShapes.Chip,
        colors =
          FilterChipDefaults.filterChipColors(
            selectedContainerColor = colors.secondaryContainer,
            selectedLabelColor = colors.onSecondaryContainer,
          ),
        label = { Text(allLabel, maxLines = 1) },
      )
    }
    item(key = "filter-running") {
      FilterChip(
        selected = runningOnly,
        onClick = onToggleRunning,
        shape = KepikShapes.Chip,
        colors =
          FilterChipDefaults.filterChipColors(
            selectedContainerColor = colors.primaryContainer,
            selectedLabelColor = colors.onPrimaryContainer,
          ),
        leadingIcon =
          if (runningCount > 0) {
            {
              Box(
                modifier =
                  Modifier.size(8.dp)
                    .background(
                      if (runningOnly) colors.onPrimaryContainer else colors.primary,
                      CircleShape,
                    ),
              )
            }
          } else {
            null
          },
        label = {
          Row(
            verticalAlignment = Alignment.CenterVertically,
            horizontalArrangement = Arrangement.spacedBy(6.dp),
          ) {
            Text(stringResource(R.string.sessions_status_running), maxLines = 1)
            if (runningCount > 0) {
              Surface(
                shape = KepikShapes.Full,
                color =
                  if (runningOnly) colors.primary.copy(alpha = 0.16f)
                  else colors.surfaceContainerHighest,
              ) {
                Text(
                  text = runningCount.toString(),
                  style = KepikTextStyles.Mono,
                  modifier = Modifier.padding(horizontal = 6.dp, vertical = 1.dp),
                )
              }
            }
          }
        },
      )
    }
    items(items = knownProjects, key = { "project-chip:$it" }) { cwd ->
      val selected = selectedProject == cwd
      FilterChip(
        selected = selected,
        onClick = { onSelectProject(cwd) },
        shape = KepikShapes.Chip,
        colors =
          FilterChipDefaults.filterChipColors(
            selectedContainerColor = colors.secondaryContainer,
            selectedLabelColor = colors.onSecondaryContainer,
          ),
        label = {
          Text(
            text = projectName(cwd),
            maxLines = 1,
            overflow = TextOverflow.Ellipsis,
          )
        },
      )
    }
  }
}

@Composable
private fun SearchField(
  query: String,
  onQueryChange: (String) -> Unit,
  onClose: () -> Unit,
  focusRequester: FocusRequester,
  onSearch: () -> Unit,
) {
  val textFieldState = rememberTextFieldState(initialText = query)
  LaunchedEffect(query) {
    if (textFieldState.text.toString() != query) {
      textFieldState.setTextAndPlaceCursorAtEnd(query)
    }
  }
  LaunchedEffect(textFieldState) {
    snapshotFlow { textFieldState.text.toString() }
      .collect { current ->
        if (current != query) onQueryChange(current)
      }
  }

  Surface(
    shape = CircleShape,
    color = MaterialTheme.colorScheme.surfaceContainerHigh,
    modifier =
      Modifier.fillMaxWidth()
        .padding(horizontal = KepikSpacing.Space200, vertical = KepikSpacing.Space50)
        .height(48.dp),
  ) {
    Row(
      modifier = Modifier.fillMaxSize().padding(start = 16.dp, end = 4.dp),
      verticalAlignment = Alignment.CenterVertically,
    ) {
      Icon(
        imageVector = KepikGlyphs.Search,
        contentDescription = null,
        tint = MaterialTheme.colorScheme.onSurfaceVariant,
        modifier = Modifier.size(20.dp),
      )
      BasicTextField(
        state = textFieldState,
        modifier = Modifier.weight(1f).padding(horizontal = 12.dp).focusRequester(focusRequester),
        lineLimits = TextFieldLineLimits.SingleLine,
        textStyle =
          MaterialTheme.typography.bodyMedium.copy(color = MaterialTheme.colorScheme.onSurface),
        cursorBrush = SolidColor(MaterialTheme.colorScheme.primary),
        keyboardOptions = KeyboardOptions(imeAction = ImeAction.Search),
        onKeyboardAction = { onSearch() },
        decorator = { innerTextField ->
          Box(contentAlignment = Alignment.CenterStart) {
            if (textFieldState.text.isEmpty()) {
              Text(
                text = stringResource(R.string.sessions_search_hint),
                style = MaterialTheme.typography.bodyMedium,
                color = MaterialTheme.colorScheme.onSurfaceVariant,
              )
            }
            innerTextField()
          }
        },
      )
      IconButton(onClick = onClose, modifier = Modifier.size(44.dp)) {
        Icon(
          imageVector = KepikGlyphs.Close,
          contentDescription = stringResource(R.string.action_clear),
          modifier = Modifier.size(18.dp),
        )
      }
    }
  }
}

@Composable
private fun ProjectHeader(
  group: ProjectGroup,
  modifier: Modifier = Modifier,
) {
  Row(
    modifier = modifier.fillMaxWidth().padding(horizontal = 4.dp),
    verticalAlignment = Alignment.CenterVertically,
    horizontalArrangement = Arrangement.spacedBy(KepikSpacing.Space125),
  ) {
    Monogram(name = group.project, size = 28.dp)
    Column(modifier = Modifier.weight(1f)) {
      Text(
        text = group.project,
        style = MaterialTheme.typography.titleSmall,
        color = MaterialTheme.colorScheme.onSurface,
        maxLines = 1,
        overflow = TextOverflow.Ellipsis,
      )
      Text(
        text = compactPath(group.cwd),
        style = MaterialTheme.typography.bodySmall,
        color = MaterialTheme.colorScheme.onSurfaceVariant,
        maxLines = 1,
        overflow = TextOverflow.Ellipsis,
        modifier = Modifier.semantics { contentDescription = group.cwd },
      )
    }
    Text(
      text = group.sessions.size.toString(),
      style = KepikTextStyles.Mono,
      color = MaterialTheme.colorScheme.onSurfaceVariant,
    )
  }
}

@OptIn(ExperimentalFoundationApi::class)
@Composable
private fun SessionGroupCard(
  session: SessionSummary,
  project: String,
  disambiguate: Boolean,
  isPinned: Boolean,
  shape: Shape,
  animationsEnabled: Boolean,
  onClick: () -> Unit,
  onTogglePin: () -> Unit,
  onCopyId: () -> Unit,
) {
  val colors = MaterialTheme.colorScheme
  var menuExpanded by remember { mutableStateOf(false) }

  Surface(
    shape = shape,
    color = colors.surfaceContainerLow,
    contentColor = colors.onSurface,
    modifier =
      Modifier.fillMaxWidth()
        .clip(shape)
        .combinedClickable(
          onClick = onClick,
          onLongClick = { menuExpanded = true },
        ),
  ) {
    Row(
      modifier =
        Modifier.fillMaxWidth()
          .heightIn(min = 76.dp)
          .padding(start = KepikSpacing.Space200, end = KepikSpacing.Space75, top = 12.dp, bottom = 12.dp),
      verticalAlignment = Alignment.CenterVertically,
    ) {
      Column(
        modifier = Modifier.weight(1f),
        verticalArrangement = Arrangement.spacedBy(4.dp),
      ) {
        Row(
          verticalAlignment = Alignment.CenterVertically,
          horizontalArrangement = Arrangement.spacedBy(6.dp),
        ) {
          if (isPinned) {
            Icon(
              imageVector = KepikGlyphs.Pin,
              contentDescription = stringResource(R.string.sessions_section_pinned),
              tint = colors.primary,
              modifier = Modifier.size(15.dp),
            )
          }
          Text(
            text = sessionDisplayTitle(session),
            style = MaterialTheme.typography.titleMedium,
            color = colors.onSurface,
            maxLines = 2,
            overflow = TextOverflow.Ellipsis,
            modifier = Modifier.weight(1f, fill = false),
          )
        }

        Row(
          verticalAlignment = Alignment.CenterVertically,
          horizontalArrangement = Arrangement.spacedBy(KepikSpacing.Space100),
        ) {
          Text(
            text = sessionSecondaryLine(session, project, disambiguate),
            style = MaterialTheme.typography.bodySmall,
            color = colors.onSurfaceVariant,
            maxLines = 1,
            overflow = TextOverflow.Ellipsis,
            modifier = Modifier.weight(1f, fill = false),
          )
          if (session.running) {
            RunningBadge(animationsEnabled = animationsEnabled)
          }
        }
      }

      Box {
        IconButton(
          onClick = { menuExpanded = true },
          modifier = Modifier.size(40.dp),
        ) {
          Icon(
            imageVector = KepikGlyphs.MoreVert,
            contentDescription = stringResource(R.string.action_more),
            tint = colors.onSurfaceVariant,
            modifier = Modifier.size(18.dp),
          )
        }
        DropdownMenu(
          expanded = menuExpanded,
          onDismissRequest = { menuExpanded = false },
        ) {
          DropdownMenuItem(
            text = {
              Text(
                if (isPinned) stringResource(R.string.sessions_action_unpin)
                else stringResource(R.string.sessions_action_pin),
              )
            },
            leadingIcon = {
              Icon(
                imageVector = KepikGlyphs.Pin,
                contentDescription = null,
                modifier = Modifier.size(18.dp),
              )
            },
            onClick = {
              menuExpanded = false
              onTogglePin()
            },
          )
          DropdownMenuItem(
            text = { Text(stringResource(R.string.session_copy_id)) },
            leadingIcon = {
              Icon(
                imageVector = KepikGlyphs.Copy,
                contentDescription = null,
                modifier = Modifier.size(18.dp),
              )
            },
            onClick = {
              menuExpanded = false
              onCopyId()
            },
          )
        }
      }
    }
  }
}

@Composable
private fun RunningBadge(animationsEnabled: Boolean) {
  val colors = MaterialTheme.colorScheme
  val alpha =
    if (animationsEnabled) {
      val transition = rememberInfiniteTransition(label = "running-dot")
      val value by
        transition.animateFloat(
          initialValue = 0.35f,
          targetValue = 1f,
          animationSpec =
            infiniteRepeatable(
              animation = tween(durationMillis = KepikMotion.LivePulseMillis, easing = LinearEasing),
              repeatMode = RepeatMode.Reverse,
            ),
          label = "running-dot-alpha",
        )
      value
    } else {
      1f
    }

  Surface(
    shape = KepikShapes.Full,
    color = colors.primaryContainer,
    contentColor = colors.onPrimaryContainer,
  ) {
    Row(
      modifier = Modifier.padding(horizontal = 8.dp, vertical = 2.dp),
      verticalAlignment = Alignment.CenterVertically,
      horizontalArrangement = Arrangement.spacedBy(5.dp),
    ) {
      Box(
        modifier =
          Modifier.size(7.dp)
            .alpha(alpha)
            .background(colors.primary, CircleShape),
      )
      Text(
        text = stringResource(R.string.sessions_status_running),
        style = MaterialTheme.typography.labelSmall,
        maxLines = 1,
      )
    }
  }
}

@Composable
private fun ErrorCard(error: String, onRetry: () -> Unit) {
  Surface(
    shape = KepikShapes.Card,
    color = MaterialTheme.colorScheme.errorContainer,
    modifier = Modifier.fillMaxWidth().padding(top = 24.dp),
  ) {
    Column(
      modifier = Modifier.padding(20.dp),
      verticalArrangement = Arrangement.spacedBy(8.dp),
    ) {
      Text(
        text = stringResource(R.string.connection_error_unreachable),
        style = MaterialTheme.typography.titleMedium,
        color = MaterialTheme.colorScheme.onErrorContainer,
      )
      Text(
        text = error,
        style = MaterialTheme.typography.bodyMedium,
        color = MaterialTheme.colorScheme.onErrorContainer,
      )
      Row(modifier = Modifier.fillMaxWidth(), horizontalArrangement = Arrangement.End) {
        TextButton(onClick = onRetry) {
          Text(
            text = stringResource(R.string.action_retry),
            color = MaterialTheme.colorScheme.onErrorContainer,
          )
        }
      }
    }
  }
}

@Composable
private fun RefreshErrorBanner(error: String, onRetry: () -> Unit) {
  Surface(
    shape = KepikShapes.CardSmall,
    color = MaterialTheme.colorScheme.errorContainer,
    modifier = Modifier.fillMaxWidth().padding(bottom = KepikSpacing.Space100),
  ) {
    Row(
      modifier = Modifier.padding(start = 16.dp, end = 4.dp, top = 4.dp, bottom = 4.dp),
      verticalAlignment = Alignment.CenterVertically,
    ) {
      Text(
        text = error,
        style = MaterialTheme.typography.bodySmall,
        color = MaterialTheme.colorScheme.onErrorContainer,
        modifier = Modifier.weight(1f),
        maxLines = 2,
        overflow = TextOverflow.Ellipsis,
      )
      TextButton(onClick = onRetry) {
        Text(
          text = stringResource(R.string.action_retry),
          color = MaterialTheme.colorScheme.onErrorContainer,
        )
      }
    }
  }
}
