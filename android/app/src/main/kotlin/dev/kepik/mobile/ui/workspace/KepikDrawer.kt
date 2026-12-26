package dev.kepik.mobile.ui.workspace

import androidx.compose.animation.core.LinearEasing
import androidx.compose.animation.core.RepeatMode
import androidx.compose.animation.core.animateFloat
import androidx.compose.animation.core.infiniteRepeatable
import androidx.compose.animation.core.rememberInfiniteTransition
import androidx.compose.animation.core.tween
import androidx.compose.foundation.background
import androidx.compose.foundation.clickable
import androidx.compose.foundation.layout.Arrangement
import androidx.compose.foundation.layout.Box
import androidx.compose.foundation.layout.Column
import androidx.compose.foundation.layout.PaddingValues
import androidx.compose.foundation.layout.Row
import androidx.compose.foundation.layout.Spacer
import androidx.compose.foundation.layout.WindowInsets
import androidx.compose.foundation.layout.defaultMinSize
import androidx.compose.foundation.layout.fillMaxSize
import androidx.compose.foundation.layout.fillMaxWidth
import androidx.compose.foundation.layout.height
import androidx.compose.foundation.layout.navigationBarsPadding
import androidx.compose.foundation.layout.padding
import androidx.compose.foundation.layout.size
import androidx.compose.foundation.layout.statusBarsPadding
import androidx.compose.foundation.layout.width
import androidx.compose.foundation.layout.widthIn
import androidx.compose.foundation.lazy.LazyColumn
import androidx.compose.foundation.lazy.LazyListScope
import androidx.compose.foundation.lazy.items
import androidx.compose.foundation.shape.CircleShape
import androidx.compose.foundation.shape.RoundedCornerShape
import androidx.compose.foundation.text.BasicTextField
import androidx.compose.material3.CircularProgressIndicator
import androidx.compose.material3.DrawerState
import androidx.compose.material3.DropdownMenu
import androidx.compose.material3.DropdownMenuItem
import androidx.compose.material3.HorizontalDivider
import androidx.compose.material3.IconButton
import androidx.compose.material3.MaterialTheme
import androidx.compose.material3.ModalDrawerSheet
import androidx.compose.material3.Surface
import androidx.compose.material3.Text
import androidx.compose.runtime.Composable
import androidx.compose.runtime.getValue
import androidx.compose.runtime.mutableStateOf
import androidx.compose.runtime.remember
import androidx.compose.runtime.setValue
import androidx.compose.ui.Alignment
import androidx.compose.ui.Modifier
import androidx.compose.ui.draw.alpha
import androidx.compose.ui.draw.clip
import androidx.compose.ui.draw.scale
import androidx.compose.ui.graphics.Color
import androidx.compose.ui.graphics.SolidColor
import androidx.compose.ui.res.stringResource
import androidx.compose.ui.text.font.FontWeight
import androidx.compose.ui.text.style.TextOverflow
import androidx.compose.ui.unit.dp
import dev.kepik.mobile.R
import dev.kepik.mobile.data.ConnectionState
import dev.kepik.mobile.data.SessionSummary
import dev.kepik.mobile.ui.components.KepikIcons
import dev.kepik.mobile.ui.components.KepikSymbol
import dev.kepik.mobile.ui.components.formatModelDisplayName
import dev.kepik.mobile.ui.sessions.SessionsUiState
import dev.kepik.mobile.ui.sessions.projectName
import dev.kepik.mobile.ui.sessions.sessionDisplayTitle
import dev.kepik.mobile.ui.theme.KepikMotion
import dev.kepik.mobile.ui.theme.KepikTextStyles
import dev.kepik.mobile.ui.theme.KepikTheme
import dev.kepik.mobile.ui.theme.rememberReducedMotion

/**
 * Left modal navigation drawer mirroring Kepik Desktop's library sidebar:
 * compose CTA, inline tonal search pill, Pinned / Active / Recent conversation buckets,
 * and a pinned settings + live connection footer.
 */
@Composable
fun KepikDrawerSheet(
  sessionsState: SessionsUiState,
  activeSessionId: String?,
  connection: ConnectionState,
  onNewConversation: () -> Unit,
  onSelectSession: (String) -> Unit,
  onQueryChange: (String) -> Unit,
  onClearQuery: () -> Unit,
  onTogglePin: (String) -> Unit,
  onCopySessionId: (String) -> Unit,
  onOpenSettings: () -> Unit,
  onRefresh: () -> Unit,
  modifier: Modifier = Modifier,
  drawerState: DrawerState? = null,
) {
  val sheetShape = RoundedCornerShape(topEnd = 28.dp, bottomEnd = 28.dp)
  val containerColor = MaterialTheme.colorScheme.surfaceContainerLow
  val sheetModifier = modifier.widthIn(max = 312.dp)

  if (drawerState != null) {
    ModalDrawerSheet(
      drawerState = drawerState,
      drawerContainerColor = containerColor,
      drawerShape = sheetShape,
      windowInsets = WindowInsets(0),
      modifier = sheetModifier,
    ) {
      KepikDrawerSheetContent(
        sessionsState = sessionsState,
        activeSessionId = activeSessionId,
        connection = connection,
        onNewConversation = onNewConversation,
        onSelectSession = onSelectSession,
        onQueryChange = onQueryChange,
        onClearQuery = onClearQuery,
        onTogglePin = onTogglePin,
        onCopySessionId = onCopySessionId,
        onOpenSettings = onOpenSettings,
        onRefresh = onRefresh,
      )
    }
  } else {
    ModalDrawerSheet(
      drawerContainerColor = containerColor,
      drawerShape = sheetShape,
      windowInsets = WindowInsets(0),
      modifier = sheetModifier,
    ) {
      KepikDrawerSheetContent(
        sessionsState = sessionsState,
        activeSessionId = activeSessionId,
        connection = connection,
        onNewConversation = onNewConversation,
        onSelectSession = onSelectSession,
        onQueryChange = onQueryChange,
        onClearQuery = onClearQuery,
        onTogglePin = onTogglePin,
        onCopySessionId = onCopySessionId,
        onOpenSettings = onOpenSettings,
        onRefresh = onRefresh,
      )
    }
  }
}

/**
 * Pure stateless drawer body exported for direct Robolectric screenshot rendering.
 */
@Composable
fun KepikDrawerSheetContent(
  sessionsState: SessionsUiState,
  activeSessionId: String?,
  connection: ConnectionState,
  onNewConversation: () -> Unit,
  onSelectSession: (String) -> Unit,
  onQueryChange: (String) -> Unit,
  onClearQuery: () -> Unit,
  onTogglePin: (String) -> Unit,
  onCopySessionId: (String) -> Unit,
  onOpenSettings: () -> Unit,
  onRefresh: () -> Unit,
  modifier: Modifier = Modifier,
) {
  val colors = MaterialTheme.colorScheme
  val filtered = sessionsState.filteredSessions
  val pinned = remember(filtered, sessionsState.pinnedSessionIds) {
    filtered.filter { it.sessionId in sessionsState.pinnedSessionIds }
  }
  val active = remember(filtered, sessionsState.pinnedSessionIds) {
    filtered.filter { it.sessionId !in sessionsState.pinnedSessionIds && it.running }
  }
  val recent = remember(filtered, sessionsState.pinnedSessionIds) {
    filtered.filter { it.sessionId !in sessionsState.pinnedSessionIds && !it.running }
  }

  Column(
    modifier =
      modifier
        .fillMaxSize()
        .background(colors.surfaceContainerLow)
        .statusBarsPadding(),
  ) {
    // Brand header
    Row(
      modifier = Modifier.fillMaxWidth().padding(start = 16.dp, end = 8.dp, top = 12.dp, bottom = 10.dp),
      verticalAlignment = Alignment.CenterVertically,
    ) {
      Text(
        text = stringResource(R.string.app_name),
        style = MaterialTheme.typography.titleLarge.copy(fontWeight = FontWeight.SemiBold),
        color = colors.onSurface,
        modifier = Modifier.weight(1f).padding(start = 4.dp),
      )
      if (connection == ConnectionState.Connected) {
        IconButton(
          onClick = onRefresh,
          enabled = !sessionsState.refreshing,
          modifier = Modifier.size(36.dp),
        ) {
          if (sessionsState.refreshing) {
            CircularProgressIndicator(
              modifier = Modifier.size(16.dp),
              strokeWidth = 1.8.dp,
              color = colors.onSurfaceVariant,
            )
          } else {
            KepikSymbol(
              glyph = KepikIcons.ARROW_CLOCKWISE,
              contentDescription = stringResource(R.string.action_refresh),
              size = 18.dp,
              tint = colors.onSurfaceVariant,
            )
          }
        }
      }
    }

    // Primary-container squircle New Conversation CTA
    Surface(
      shape = RoundedCornerShape(16.dp),
      color = colors.primaryContainer,
      contentColor = colors.onPrimaryContainer,
      modifier =
        Modifier.fillMaxWidth()
          .padding(horizontal = 16.dp)
          .height(52.dp)
          .clip(RoundedCornerShape(16.dp))
          .clickable(onClick = onNewConversation),
    ) {
      Row(
        modifier = Modifier.fillMaxSize().padding(horizontal = 16.dp),
        verticalAlignment = Alignment.CenterVertically,
        horizontalArrangement = Arrangement.spacedBy(12.dp),
      ) {
        KepikSymbol(
          glyph = KepikIcons.NOTE_PENCIL,
          contentDescription = null,
          size = 20.dp,
          tint = colors.onPrimaryContainer,
        )
        Text(
          text = stringResource(R.string.drawer_new_chat),
          style = MaterialTheme.typography.titleMedium,
          color = colors.onPrimaryContainer,
          maxLines = 1,
          overflow = TextOverflow.Ellipsis,
        )
      }
    }

    Spacer(Modifier.height(10.dp))

    // Inline tonal search pill
    DrawerSearchPill(
      query = sessionsState.query,
      onQueryChange = onQueryChange,
      onClearQuery = onClearQuery,
      modifier = Modifier.padding(horizontal = 16.dp),
    )

    // Scrollable conversation list
    LazyColumn(
      modifier = Modifier.weight(1f).fillMaxWidth(),
      contentPadding = PaddingValues(horizontal = 12.dp, vertical = 8.dp),
    ) {
      when {
        sessionsState.loading && sessionsState.sessions.isEmpty() -> {
          item(key = "drawer-loading") {
            Box(
              modifier = Modifier.fillMaxWidth().padding(vertical = 32.dp),
              contentAlignment = Alignment.Center,
            ) {
              CircularProgressIndicator(
                modifier = Modifier.size(22.dp),
                strokeWidth = 2.dp,
                color = colors.primary,
              )
            }
          }
        }
        sessionsState.sessions.isEmpty() -> {
          item(key = "drawer-empty") {
            DrawerQuietEmpty(text = stringResource(R.string.drawer_empty))
          }
        }
        filtered.isEmpty() -> {
          item(key = "drawer-no-results") {
            DrawerQuietEmpty(text = stringResource(R.string.sessions_search_empty_title))
          }
        }
        else -> {
          drawerSection(
            header = R.string.sessions_section_pinned,
            sessions = pinned,
            activeSessionId = activeSessionId,
            pinnedIds = sessionsState.pinnedSessionIds,
            onSelectSession = onSelectSession,
            onTogglePin = onTogglePin,
            onCopySessionId = onCopySessionId,
          )
          drawerSection(
            header = R.string.sessions_section_active,
            sessions = active,
            activeSessionId = activeSessionId,
            pinnedIds = sessionsState.pinnedSessionIds,
            onSelectSession = onSelectSession,
            onTogglePin = onTogglePin,
            onCopySessionId = onCopySessionId,
          )
          drawerSection(
            header = R.string.sessions_section_recent,
            sessions = recent,
            activeSessionId = activeSessionId,
            pinnedIds = sessionsState.pinnedSessionIds,
            onSelectSession = onSelectSession,
            onTogglePin = onTogglePin,
            onCopySessionId = onCopySessionId,
          )
        }
      }
    }

    // Pinned settings + live connection footer
    Column(modifier = Modifier.fillMaxWidth().navigationBarsPadding()) {
      HorizontalDivider(color = KepikTheme.colors.hairline, thickness = 0.5.dp)
      Row(
        modifier =
          Modifier.fillMaxWidth()
            .height(52.dp)
            .clickable(onClick = onOpenSettings)
            .padding(horizontal = 20.dp),
        verticalAlignment = Alignment.CenterVertically,
      ) {
        KepikSymbol(
          glyph = KepikIcons.GEAR,
          contentDescription = null,
          size = 20.dp,
          tint = colors.onSurfaceVariant,
        )
        Spacer(Modifier.width(12.dp))
        Text(
          text = stringResource(R.string.settings_title),
          style = MaterialTheme.typography.titleSmall,
          color = colors.onSurface,
        )
        Spacer(Modifier.weight(1f))
        val dotColor =
          when (connection) {
            ConnectionState.Connected -> KepikTheme.colors.success
            ConnectionState.Connecting,
            ConnectionState.Reconnecting -> colors.primary
            ConnectionState.Failed -> colors.error
            ConnectionState.Idle -> colors.outline
          }
        Box(
          modifier = Modifier.size(8.dp).background(dotColor, CircleShape),
        )
        val latency = sessionsState.latencyMs
        if (connection == ConnectionState.Connected && latency != null) {
          Spacer(Modifier.width(8.dp))
          Text(
            text = "$latency ms",
            style = KepikTextStyles.Mono,
            color = colors.onSurfaceVariant,
          )
        }
      }
    }
  }
}

@Composable
private fun DrawerSearchPill(
  query: String,
  onQueryChange: (String) -> Unit,
  onClearQuery: () -> Unit,
  modifier: Modifier = Modifier,
) {
  val colors = MaterialTheme.colorScheme
  Surface(
    shape = CircleShape,
    color = colors.surfaceContainerHigh,
    modifier = modifier.fillMaxWidth().height(44.dp),
  ) {
    Row(
      modifier = Modifier.fillMaxSize().padding(start = 14.dp, end = 6.dp),
      verticalAlignment = Alignment.CenterVertically,
      horizontalArrangement = Arrangement.spacedBy(10.dp),
    ) {
      KepikSymbol(
        glyph = KepikIcons.SEARCH,
        contentDescription = null,
        size = 18.dp,
        tint = colors.onSurfaceVariant,
      )
      @Suppress("DEPRECATION")
      BasicTextField(
        value = query,
        onValueChange = onQueryChange,
        singleLine = true,
        textStyle = MaterialTheme.typography.bodyMedium.copy(color = colors.onSurface),
        cursorBrush = SolidColor(colors.primary),
        modifier = Modifier.weight(1f),
        decorationBox = { innerTextField ->
          Box(contentAlignment = Alignment.CenterStart) {
            if (query.isEmpty()) {
              Text(
                text = stringResource(R.string.drawer_search_hint),
                style = MaterialTheme.typography.bodyMedium,
                color = colors.onSurfaceVariant,
                maxLines = 1,
                overflow = TextOverflow.Ellipsis,
              )
            }
            innerTextField()
          }
        },
      )
      if (query.isNotEmpty()) {
        IconButton(onClick = onClearQuery, modifier = Modifier.size(32.dp)) {
          KepikSymbol(
            glyph = KepikIcons.X,
            contentDescription = stringResource(R.string.action_clear),
            size = 16.dp,
            tint = colors.onSurfaceVariant,
          )
        }
      }
    }
  }
}

private fun LazyListScope.drawerSection(
  header: Int,
  sessions: List<SessionSummary>,
  activeSessionId: String?,
  pinnedIds: Set<String>,
  onSelectSession: (String) -> Unit,
  onTogglePin: (String) -> Unit,
  onCopySessionId: (String) -> Unit,
) {
  if (sessions.isEmpty()) return
  item(key = "section:$header") {
    Text(
      text = stringResource(header),
      style = MaterialTheme.typography.labelMedium,
      color = MaterialTheme.colorScheme.onSurfaceVariant,
      modifier = Modifier.padding(start = 12.dp, top = 12.dp, bottom = 4.dp),
    )
  }
  items(
    items = sessions,
    key = { it.sessionId },
  ) { session ->
    DrawerSessionRow(
      session = session,
      isActive = session.sessionId == activeSessionId,
      isPinned = session.sessionId in pinnedIds,
      onClick = { onSelectSession(session.sessionId) },
      onTogglePin = { onTogglePin(session.sessionId) },
      onCopySessionId = { onCopySessionId(session.sessionId) },
    )
  }
}

@Composable
private fun DrawerSessionRow(
  session: SessionSummary,
  isActive: Boolean,
  isPinned: Boolean,
  onClick: () -> Unit,
  onTogglePin: () -> Unit,
  onCopySessionId: () -> Unit,
) {
  val colors = MaterialTheme.colorScheme
  val rowShape = RoundedCornerShape(16.dp)
  var menuExpanded by remember { mutableStateOf(false) }

  val titleColor = if (isActive) colors.onSecondaryContainer else colors.onSurface
  val subtitleColor =
    if (isActive) colors.onSecondaryContainer.copy(alpha = 0.78f) else colors.onSurfaceVariant

  val subtitle =
    remember(session.cwd, session.model, session.managedSpace) {
      val project =
        if (session.managedSpace) null
        else projectName(session.cwd).takeIf { it.isNotBlank() }
      val shortModel = formatShortModel(session.model).takeIf { it.isNotBlank() }
      listOfNotNull(project, shortModel).joinToString(" · ")
    }

  Box(
    modifier =
      Modifier.fillMaxWidth()
        .padding(vertical = 1.dp)
        .clip(rowShape)
        .background(if (isActive) colors.secondaryContainer else Color.Transparent, rowShape)
        .clickable(onClick = onClick),
  ) {
    Row(
      modifier =
        Modifier.fillMaxWidth()
          .defaultMinSize(minHeight = 54.dp)
          .padding(start = 6.dp, end = 4.dp, top = 8.dp, bottom = 8.dp),
      verticalAlignment = Alignment.CenterVertically,
    ) {
      if (isActive) {
        Box(
          modifier =
            Modifier.width(4.dp)
              .height(22.dp)
              .background(colors.onSecondaryContainer, CircleShape),
        )
        Spacer(Modifier.width(6.dp))
        KepikSymbol(
          glyph = KepikIcons.CARET_RIGHT,
          contentDescription = null,
          size = 16.dp,
          tint = colors.onSecondaryContainer,
        )
        Spacer(Modifier.width(8.dp))
      } else {
        Spacer(Modifier.width(6.dp))
        Box(
          modifier = Modifier.size(20.dp),
          contentAlignment = Alignment.Center,
        ) {
          if (session.running) {
            DrawerRunningDot(color = colors.primary)
          } else {
            KepikSymbol(
              glyph = KepikIcons.CHAT_CIRCLE_TEXT,
              contentDescription = null,
              size = 18.dp,
              tint = colors.onSurfaceVariant,
            )
          }
        }
        Spacer(Modifier.width(10.dp))
      }

      Column(
        modifier = Modifier.weight(1f),
        verticalArrangement = Arrangement.spacedBy(2.dp),
      ) {
        Text(
          text = sessionDisplayTitle(session),
          style = MaterialTheme.typography.bodyMedium.copy(fontWeight = FontWeight.Medium),
          color = titleColor,
          maxLines = 1,
          overflow = TextOverflow.Ellipsis,
        )
        if (subtitle.isNotBlank()) {
          Text(
            text = subtitle,
            style = MaterialTheme.typography.bodySmall,
            color = subtitleColor,
            maxLines = 1,
            overflow = TextOverflow.Ellipsis,
          )
        }
      }

      Box {
        IconButton(
          onClick = { menuExpanded = true },
          modifier = Modifier.size(36.dp),
        ) {
          KepikSymbol(
            glyph = KepikIcons.DOTS_THREE,
            contentDescription = stringResource(R.string.action_more),
            size = 18.dp,
            tint = if (isActive) colors.onSecondaryContainer else colors.onSurfaceVariant,
          )
        }
        DropdownMenu(
          expanded = menuExpanded,
          onDismissRequest = { menuExpanded = false },
        ) {
          DropdownMenuItem(
            text = {
              Text(
                text =
                  if (isPinned) stringResource(R.string.sessions_action_unpin)
                  else stringResource(R.string.sessions_action_pin),
              )
            },
            leadingIcon = {
              KepikSymbol(
                glyph = if (isPinned) KepikIcons.UNPIN else KepikIcons.PIN,
                contentDescription = null,
                size = 18.dp,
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
              KepikSymbol(
                glyph = KepikIcons.COPY,
                contentDescription = null,
                size = 18.dp,
              )
            },
            onClick = {
              menuExpanded = false
              onCopySessionId()
            },
          )
        }
      }
    }
  }
}

@Composable
private fun DrawerRunningDot(color: Color) {
  val reducedMotion = rememberReducedMotion()
  val transition = rememberInfiniteTransition(label = "drawer-running-dot")
  val animatedScale by
    transition.animateFloat(
      initialValue = 1f,
      targetValue = 1.9f,
      animationSpec =
        infiniteRepeatable(
          animation = tween(durationMillis = KepikMotion.LivePulseMillis, easing = LinearEasing),
          repeatMode = RepeatMode.Restart,
        ),
      label = "drawer-dot-scale",
    )
  val animatedAlpha by
    transition.animateFloat(
      initialValue = 0.4f,
      targetValue = 0f,
      animationSpec =
        infiniteRepeatable(
          animation = tween(durationMillis = KepikMotion.LivePulseMillis, easing = LinearEasing),
          repeatMode = RepeatMode.Restart,
        ),
      label = "drawer-dot-alpha",
    )
  val ringScale = if (reducedMotion) 1f else animatedScale
  val ringAlpha = if (reducedMotion) 0f else animatedAlpha

  Box(modifier = Modifier.size(12.dp), contentAlignment = Alignment.Center) {
    Box(
      modifier =
        Modifier.size(8.dp)
          .scale(ringScale)
          .alpha(ringAlpha)
          .background(color, CircleShape),
    )
    Box(modifier = Modifier.size(8.dp).background(color, CircleShape))
  }
}

@Composable
private fun DrawerQuietEmpty(text: String) {
  Box(
    modifier = Modifier.fillMaxWidth().padding(horizontal = 16.dp, vertical = 28.dp),
    contentAlignment = Alignment.CenterStart,
  ) {
    Text(
      text = text,
      style = MaterialTheme.typography.bodyMedium,
      color = MaterialTheme.colorScheme.onSurfaceVariant,
    )
  }
}

internal fun formatShortModel(model: String): String {
  val formatted = formatModelDisplayName(model)
  return if (formatted.length > 26) formatted.take(24) + "…" else formatted
}
