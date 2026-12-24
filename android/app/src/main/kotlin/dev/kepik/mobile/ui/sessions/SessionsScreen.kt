package dev.kepik.mobile.ui.sessions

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
import androidx.compose.foundation.clickable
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
import androidx.compose.foundation.lazy.items
import androidx.compose.foundation.lazy.itemsIndexed
import androidx.compose.foundation.shape.CircleShape
import androidx.compose.foundation.shape.RoundedCornerShape
import androidx.compose.foundation.text.BasicTextField
import androidx.compose.foundation.text.KeyboardActions
import androidx.compose.foundation.text.KeyboardOptions
import androidx.compose.foundation.text.selection.SelectionContainer
import androidx.compose.material3.Button
import androidx.compose.material3.CircularProgressIndicator
import androidx.compose.material3.ExperimentalMaterial3Api
import androidx.compose.material3.HorizontalDivider
import androidx.compose.material3.IconButton
import androidx.compose.material3.MaterialTheme
import androidx.compose.material3.ModalBottomSheet
import androidx.compose.material3.OutlinedButton
import androidx.compose.material3.Surface
import androidx.compose.material3.Text
import androidx.compose.material3.TextButton
import androidx.compose.material3.minimumInteractiveComponentSize
import androidx.compose.material3.pulltorefresh.PullToRefreshBox
import androidx.compose.runtime.Composable
import androidx.compose.runtime.LaunchedEffect
import androidx.compose.runtime.getValue
import androidx.compose.runtime.mutableStateOf
import androidx.compose.runtime.remember
import androidx.compose.runtime.rememberCoroutineScope
import androidx.compose.runtime.saveable.rememberSaveable
import androidx.compose.runtime.setValue
import androidx.compose.ui.Alignment
import androidx.compose.ui.Modifier
import androidx.compose.ui.draw.alpha
import androidx.compose.ui.draw.clip
import androidx.compose.ui.focus.FocusRequester
import androidx.compose.ui.focus.focusRequester
import androidx.compose.ui.graphics.SolidColor
import androidx.compose.ui.platform.LocalSoftwareKeyboardController
import androidx.compose.ui.semantics.Role
import androidx.compose.ui.semantics.contentDescription
import androidx.compose.ui.semantics.semantics
import androidx.compose.ui.text.input.ImeAction
import androidx.compose.ui.text.style.TextOverflow
import androidx.compose.ui.unit.IntSize
import androidx.compose.ui.unit.dp
import androidx.lifecycle.compose.collectAsStateWithLifecycle
import androidx.lifecycle.viewmodel.compose.viewModel
import dev.kepik.mobile.data.AppSettings
import dev.kepik.mobile.data.ConnectionState
import dev.kepik.mobile.data.KepikApi
import dev.kepik.mobile.data.SessionSummary
import dev.kepik.mobile.ui.components.EmptyState
import dev.kepik.mobile.ui.components.KepikScaffold
import dev.kepik.mobile.ui.components.KepikTopBar
import dev.kepik.mobile.ui.components.Monogram
import dev.kepik.mobile.ui.theme.KepikMotion
import dev.kepik.mobile.ui.theme.KepikShapes
import dev.kepik.mobile.ui.theme.KepikTextStyles
import dev.kepik.mobile.ui.theme.rememberReducedMotion
import kotlinx.coroutines.CancellationException
import kotlinx.coroutines.launch
import java.util.Locale

@OptIn(ExperimentalMaterial3Api::class, ExperimentalFoundationApi::class)
@Composable
fun SessionsScreen(
  client: KepikApi,
  settings: AppSettings,
  settingsActions: SettingsActions,
  lastError: () -> String?,
  onOpenSession: (String) -> Unit,
  modifier: Modifier = Modifier,
  viewModel: SessionsViewModel = viewModel { SessionsViewModel(client, lastError) },
) {
  val state by viewModel.state.collectAsStateWithLifecycle()
  val connection by viewModel.connection.collectAsStateWithLifecycle()
  val duplicateIds = remember(state.sessions) { duplicateTitleSessionIds(state.sessions) }
  val animationsEnabled = !rememberReducedMotion()
  val keyboard = LocalSoftwareKeyboardController.current

  var showConnectionSheet by rememberSaveable { mutableStateOf(false) }
  var showSettingsSheet by rememberSaveable { mutableStateOf(false) }
  var searchExpanded by rememberSaveable { mutableStateOf(false) }
  var reconnecting by remember { mutableStateOf(false) }
  var reconnectError by remember { mutableStateOf<String?>(null) }
  val focusRequester = remember { FocusRequester() }
  val scope = rememberCoroutineScope()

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
          reconnectError = lastError() ?: "Could not reach the daemon."
        }
      } catch (cancellation: CancellationException) {
        throw cancellation
      } catch (failure: Exception) {
        reconnectError = failure.message ?: "Could not reach the daemon."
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
    topBar = {
      KepikTopBar(
        title = {
          Row(verticalAlignment = Alignment.CenterVertically) {
            Text(
              text = "Sessions",
              style = MaterialTheme.typography.titleLarge,
              color = MaterialTheme.colorScheme.onSurface,
            )
            if (state.sessions.isNotEmpty()) {
              Spacer(Modifier.width(8.dp))
              Text(
                text = state.sessions.size.toString(),
                style = MaterialTheme.typography.labelLarge,
                color = MaterialTheme.colorScheme.onSurfaceVariant,
              )
            }
          }
        },
        actions = {
          SessionsConnectionPill(
            state = connection,
            animationsEnabled = animationsEnabled,
            onClick = { showConnectionSheet = true },
          )
          IconButton(
            onClick = {
              if (searchExpanded || state.query.isNotEmpty()) closeSearch()
              else searchExpanded = true
            }
          ) {
            SearchIcon(
              tint =
                if (searchExpanded || state.query.isNotEmpty()) MaterialTheme.colorScheme.primary
                else MaterialTheme.colorScheme.onSurfaceVariant
            )
          }
          IconButton(onClick = { viewModel.refresh() }) { RefreshIcon() }
          IconButton(onClick = { showSettingsSheet = true }) { SettingsIcon() }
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

      PullToRefreshBox(
        isRefreshing = state.refreshing,
        onRefresh = { viewModel.refresh() },
        modifier = Modifier.fillMaxSize(),
      ) {
        LazyColumn(
          modifier = Modifier.fillMaxSize(),
          contentPadding = PaddingValues(start = 20.dp, end = 20.dp, top = 4.dp, bottom = 24.dp),
          verticalArrangement = Arrangement.spacedBy(0.dp),
        ) {
          if (state.loading && state.sessions.isEmpty()) {
            item(key = "skeleton") { SessionListSkeleton(animationsEnabled = animationsEnabled) }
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
                title = "No matches",
                body = "No session matches “${state.query}”.",
                actionLabel = "Clear search",
                onAction = ::closeSearch,
                modifier = Modifier.fillParentMaxHeight(0.7f),
              )
            }
          } else if (state.showEmptyState) {
            item(key = "empty") {
              EmptyState(
                title = "No sessions yet",
                body = "No sessions on this machine yet. Start one from Kepik on your PC.",
                actionLabel = "Refresh",
                onAction = { viewModel.refresh() },
                modifier = Modifier.fillParentMaxHeight(0.7f),
              )
            }
          } else {
            if (state.error != null) {
              item(key = "refresh-error") {
                RefreshErrorBanner(error = state.error.orEmpty(), onRetry = { viewModel.refresh() })
              }
            }
            state.groups.forEach { group ->
              stickyHeader(key = "project:${group.cwd}") {
                Box(
                  modifier =
                    Modifier.fillMaxWidth().background(MaterialTheme.colorScheme.surface)
                ) {
                  ProjectHeader(group)
                }
              }
              itemsIndexed(
                items = group.sessions,
                key = { _, session -> session.sessionId },
              ) { index, session ->
                SessionRow(
                  session = session,
                  project = group.project,
                  disambiguate = session.sessionId in duplicateIds,
                  animationsEnabled = animationsEnabled,
                  showDivider = index < group.sessions.lastIndex,
                  onClick = { onOpenSession(session.sessionId) },
                )
              }
            }
          }
        }
      }
    }
  }

  if (showConnectionSheet) {
    ConnectionSheet(
      serverUrl = settings.serverUrl,
      connection = connection,
      reconnecting = reconnecting,
      reconnectError = reconnectError,
      onReconnect = ::reconnect,
      onDisconnect = {
        client.disconnect()
        showConnectionSheet = false
      },
      onEditUrl = {
        showConnectionSheet = false
        showSettingsSheet = true
      },
      onDismiss = { showConnectionSheet = false },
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
private fun SearchField(
  query: String,
  onQueryChange: (String) -> Unit,
  onClose: () -> Unit,
  focusRequester: FocusRequester,
  onSearch: () -> Unit,
) {
  Surface(
    shape = CircleShape,
    color = MaterialTheme.colorScheme.surfaceContainerHigh,
    modifier =
      Modifier.fillMaxWidth()
        .padding(horizontal = 20.dp, vertical = 4.dp)
        .height(48.dp),
  ) {
    Row(
      modifier = Modifier.fillMaxSize().padding(start = 16.dp, end = 2.dp),
      verticalAlignment = Alignment.CenterVertically,
    ) {
      SearchIcon(tint = MaterialTheme.colorScheme.onSurfaceVariant)
      BasicTextField(
        value = query,
        onValueChange = onQueryChange,
        modifier = Modifier.weight(1f).padding(horizontal = 12.dp).focusRequester(focusRequester),
        singleLine = true,
        textStyle =
          MaterialTheme.typography.bodyMedium.copy(color = MaterialTheme.colorScheme.onSurface),
        cursorBrush = SolidColor(MaterialTheme.colorScheme.primary),
        keyboardOptions = KeyboardOptions(imeAction = ImeAction.Search),
        keyboardActions = KeyboardActions(onSearch = { onSearch() }),
        decorationBox = { innerTextField ->
          Box(contentAlignment = Alignment.CenterStart) {
            if (query.isEmpty()) {
              Text(
                text = "Search sessions",
                style = MaterialTheme.typography.bodyMedium,
                color = MaterialTheme.colorScheme.onSurfaceVariant,
              )
            }
            innerTextField()
          }
        },
      )
      IconButton(onClick = onClose, modifier = Modifier.size(44.dp)) { CloseIcon() }
    }
  }
}

@Composable
private fun SessionsConnectionPill(
  state: ConnectionState,
  animationsEnabled: Boolean,
  onClick: () -> Unit,
) {
  val colors = MaterialTheme.colorScheme
  val inFlight = isConnectionInFlight(state)
  val label =
    when (state) {
      ConnectionState.Connected -> "Live"
      ConnectionState.Connecting -> "Connecting"
      ConnectionState.Reconnecting -> "Reconnecting"
      ConnectionState.Failed,
      ConnectionState.Idle -> "Offline"
    }
  val container =
    when {
      state == ConnectionState.Connected -> colors.surfaceContainerHigh
      inFlight -> colors.tertiaryContainer
      else -> colors.surfaceContainerHighest
    }
  val content =
    when {
      state == ConnectionState.Connected -> colors.onSurfaceVariant
      inFlight -> colors.onTertiaryContainer
      else -> colors.onSurfaceVariant
    }
  val dot =
    when {
      state == ConnectionState.Connected -> colors.primary
      inFlight -> colors.tertiary
      else -> colors.outline
    }

  Box(
    modifier =
      Modifier.minimumInteractiveComponentSize()
        .clip(CircleShape)
        .clickable(
          onClickLabel = "Open connection details",
          role = Role.Button,
          onClick = onClick,
        ),
    contentAlignment = Alignment.Center,
  ) {
    if (state == ConnectionState.Connected) {
      Row(
        modifier = Modifier.padding(horizontal = 12.dp),
        verticalAlignment = Alignment.CenterVertically,
      ) {
        Box(modifier = Modifier.size(7.dp).background(colors.primary, CircleShape))
        Spacer(Modifier.width(6.dp))
        Text(
          text = "Live",
          style = MaterialTheme.typography.labelLarge,
          color = colors.onSurfaceVariant,
        )
      }
    } else {
      KepikStatusChip(
        label = label,
        containerColor = container,
        contentColor = content,
        dotColor = dot,
        pulsing = inFlight,
        animationsEnabled = animationsEnabled,
      )
    }
  }
}

@Composable
private fun ProjectHeader(group: ProjectGroup) {
  Column(
    modifier =
      Modifier.fillMaxWidth()
        .padding(top = 10.dp, bottom = 4.dp)
  ) {
    Row(verticalAlignment = Alignment.CenterVertically) {
      Monogram(name = group.project, size = 24.dp)
      Spacer(Modifier.width(8.dp))
      Column(modifier = Modifier.weight(1f)) {
        Row(verticalAlignment = Alignment.CenterVertically) {
          Text(
            text = group.project.uppercase(Locale.ROOT),
            style = KepikTextStyles.Overline,
            color = MaterialTheme.colorScheme.onSurfaceVariant,
            maxLines = 1,
            overflow = TextOverflow.Ellipsis,
            modifier = Modifier.weight(1f),
          )
          Text(
            text = group.sessions.size.toString(),
            style = KepikTextStyles.Mono,
            color = MaterialTheme.colorScheme.onSurfaceVariant,
          )
        }
        Text(
          text = compactPath(group.cwd),
          style = MaterialTheme.typography.bodySmall,
          color = MaterialTheme.colorScheme.onSurfaceVariant,
          maxLines = 1,
          overflow = TextOverflow.Ellipsis,
          modifier = Modifier.semantics { contentDescription = "Project path: ${group.cwd}" },
        )
      }
    }
  }
}

@Composable
private fun SessionRow(
  session: SessionSummary,
  project: String,
  disambiguate: Boolean,
  animationsEnabled: Boolean,
  showDivider: Boolean,
  onClick: () -> Unit,
) {
  Column(modifier = Modifier.fillMaxWidth()) {
    Row(
      modifier =
        Modifier.fillMaxWidth()
          .clickable(onClick = onClick)
          .heightIn(min = 79.dp)
          .padding(horizontal = 4.dp, vertical = 10.dp),
      verticalAlignment = Alignment.CenterVertically,
    ) {
      Column(
        modifier = Modifier.weight(1f),
        verticalArrangement = Arrangement.spacedBy(2.dp),
      ) {
        Row(
          verticalAlignment = Alignment.CenterVertically,
          horizontalArrangement = Arrangement.spacedBy(8.dp),
        ) {
          Text(
            text = sessionDisplayTitle(session),
            style = MaterialTheme.typography.titleSmall,
            maxLines = 2,
            overflow = TextOverflow.Ellipsis,
            modifier = Modifier.weight(1f, fill = false),
          )
          if (session.running) RunningDot(animationsEnabled = animationsEnabled)
        }
        Text(
          text = sessionSecondaryLine(session, project, disambiguate),
          style = MaterialTheme.typography.bodySmall,
          color = MaterialTheme.colorScheme.onSurfaceVariant,
          maxLines = 1,
          overflow = TextOverflow.Ellipsis,
        )
      }
    }
    if (showDivider) {
      HorizontalDivider(
        modifier = Modifier.padding(start = 16.dp),
        thickness = 1.dp,
        color = MaterialTheme.colorScheme.outlineVariant.copy(alpha = 0.4f),
      )
    }
  }
}

@Composable
private fun RunningDot(animationsEnabled: Boolean) {
  if (animationsEnabled) {
    val transition = rememberInfiniteTransition(label = "running-dot")
    val alpha by
      transition.animateFloat(
        initialValue = 0.35f,
        targetValue = 1f,
        animationSpec =
          infiniteRepeatable(
            animation = tween(durationMillis = 900, easing = LinearEasing),
            repeatMode = RepeatMode.Reverse,
          ),
        label = "running-dot-alpha",
      )
    Box(
      modifier =
        Modifier.size(7.dp)
          .alpha(alpha)
          .background(MaterialTheme.colorScheme.primary, CircleShape)
          .semantics { contentDescription = "Running" }
    )
  } else {
    Box(
      modifier =
        Modifier.size(7.dp)
          .background(MaterialTheme.colorScheme.primary, CircleShape)
          .semantics { contentDescription = "Running" }
    )
  }
}

@Composable
private fun SessionListSkeleton(animationsEnabled: Boolean) {
  val alpha =
    if (animationsEnabled) {
      val transition = rememberInfiniteTransition(label = "skeleton")
      val value by
        transition.animateFloat(
          initialValue = 0.35f,
          targetValue = 0.72f,
          animationSpec =
            infiniteRepeatable(
              animation = tween(durationMillis = 900, easing = LinearEasing),
              repeatMode = RepeatMode.Reverse,
            ),
          label = "skeleton-alpha",
        )
      value
    } else {
      0.5f
    }

  Column(
    modifier = Modifier.fillMaxWidth().padding(top = 4.dp),
    verticalArrangement = Arrangement.spacedBy(0.dp),
  ) {
    repeat(3) {
      Spacer(Modifier.height(10.dp))
      Row(
        modifier = Modifier.fillMaxWidth().padding(horizontal = 4.dp),
        verticalAlignment = Alignment.CenterVertically,
      ) {
        Box(
          modifier =
            Modifier.size(24.dp)
              .clip(CircleShape)
              .background(MaterialTheme.colorScheme.surfaceContainerHighest.copy(alpha = alpha))
        )
        Spacer(Modifier.width(8.dp))
        Column(
          modifier = Modifier.weight(1f),
          verticalArrangement = Arrangement.spacedBy(6.dp),
        ) {
          SkeletonBar(widthFraction = 0.34f, height = 10.dp, alpha = alpha)
          SkeletonBar(widthFraction = 0.52f, height = 8.dp, alpha = alpha)
        }
      }
      Spacer(Modifier.height(6.dp))
      repeat(3) {
        Row(
          modifier =
            Modifier.fillMaxWidth().height(79.dp).padding(horizontal = 4.dp, vertical = 10.dp),
          verticalAlignment = Alignment.CenterVertically,
        ) {
          Column(
            modifier = Modifier.weight(1f),
            verticalArrangement = Arrangement.spacedBy(4.dp),
          ) {
            SkeletonBar(widthFraction = 0.7f, height = 12.dp, alpha = alpha)
            SkeletonBar(widthFraction = 0.5f, height = 12.dp, alpha = alpha)
            SkeletonBar(widthFraction = 0.32f, height = 8.dp, alpha = alpha)
          }
        }
        HorizontalDivider(
          modifier = Modifier.padding(start = 16.dp),
          thickness = 1.dp,
          color = MaterialTheme.colorScheme.outlineVariant.copy(alpha = 0.25f),
        )
      }
    }
  }
}

@Composable
private fun SkeletonBar(
  widthFraction: Float,
  height: androidx.compose.ui.unit.Dp,
  alpha: Float,
  modifier: Modifier = Modifier,
) {
  Box(
    modifier =
      modifier
        .fillMaxWidth(widthFraction)
        .height(height)
        .clip(RoundedCornerShape(4.dp))
        .background(MaterialTheme.colorScheme.surfaceContainerHighest.copy(alpha = alpha))
  )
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
        text = "Couldn't load sessions",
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
          Text("Retry", color = MaterialTheme.colorScheme.onErrorContainer)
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
    modifier = Modifier.fillMaxWidth(),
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
        Text("Retry", color = MaterialTheme.colorScheme.onErrorContainer)
      }
    }
  }
}

@OptIn(ExperimentalMaterial3Api::class)
@Composable
private fun ConnectionSheet(
  serverUrl: String,
  connection: ConnectionState,
  reconnecting: Boolean,
  reconnectError: String?,
  onReconnect: () -> Unit,
  onDisconnect: () -> Unit,
  onEditUrl: () -> Unit,
  onDismiss: () -> Unit,
) {
  ModalBottomSheet(
    onDismissRequest = onDismiss,
    containerColor = MaterialTheme.colorScheme.surfaceContainerLow,
  ) {
    Column(
      modifier = Modifier.fillMaxWidth().padding(horizontal = 24.dp).padding(bottom = 32.dp),
      verticalArrangement = Arrangement.spacedBy(14.dp),
    ) {
      Row(verticalAlignment = Alignment.CenterVertically) {
        Text(
          text = "Connection",
          style = MaterialTheme.typography.headlineSmall,
          modifier = Modifier.weight(1f),
        )
        IconButton(onClick = onDismiss) { CloseIcon() }
      }
      Row(
        verticalAlignment = Alignment.CenterVertically,
        horizontalArrangement = Arrangement.spacedBy(8.dp),
      ) {
        Box(
          modifier =
            Modifier.size(8.dp)
              .background(connectionColor(connection), CircleShape)
        )
        Text(connectionLabel(connection), style = MaterialTheme.typography.labelLarge)
      }
      Text(
        text = connectionSummary(connection),
        style = MaterialTheme.typography.bodySmall,
        color = MaterialTheme.colorScheme.onSurfaceVariant,
      )
      SelectionContainer {
        Text(
          text = serverUrl,
          style = KepikTextStyles.Code,
          color = MaterialTheme.colorScheme.onSurface,
        )
      }
      if (reconnectError != null) {
        Text(
          text = reconnectError,
          style = MaterialTheme.typography.bodySmall,
          color = MaterialTheme.colorScheme.error,
        )
      }
      Row(
        verticalAlignment = Alignment.CenterVertically,
        horizontalArrangement = Arrangement.spacedBy(8.dp),
      ) {
        Button(
          onClick = onReconnect,
          enabled = !reconnecting,
          shape = RoundedCornerShape(16.dp),
          modifier = Modifier.weight(1f),
        ) {
          if (reconnecting) {
            CircularProgressIndicator(
              modifier = Modifier.size(16.dp),
              strokeWidth = 2.dp,
              color = MaterialTheme.colorScheme.onPrimary,
            )
            Spacer(Modifier.width(8.dp))
            Text("Reconnecting…")
          } else {
            Text("Reconnect")
          }
        }
        OutlinedButton(
          onClick = onDisconnect,
          shape = RoundedCornerShape(16.dp),
        ) {
          Text("Disconnect")
        }
      }
      TextButton(onClick = onEditUrl) { Text("Edit server URL") }
    }
  }
}

@Composable
private fun connectionColor(state: ConnectionState) =
  when (state) {
    ConnectionState.Connected -> MaterialTheme.colorScheme.primary
    ConnectionState.Connecting,
    ConnectionState.Reconnecting -> MaterialTheme.colorScheme.tertiary
    ConnectionState.Failed -> MaterialTheme.colorScheme.error
    ConnectionState.Idle -> MaterialTheme.colorScheme.outline
  }
