package dev.kepik.mobile.ui.sessions

import androidx.lifecycle.ViewModel
import androidx.lifecycle.viewModelScope
import dev.kepik.mobile.data.ConnectionState
import dev.kepik.mobile.data.KepikApi
import dev.kepik.mobile.data.SessionSummary
import dev.kepik.mobile.data.SettingsStore
import dev.kepik.mobile.ui.session.sessionLocalized
import kotlinx.coroutines.CancellationException
import kotlinx.coroutines.flow.MutableStateFlow
import kotlinx.coroutines.flow.StateFlow
import kotlinx.coroutines.flow.asStateFlow
import kotlinx.coroutines.flow.update
import kotlinx.coroutines.launch

data class SessionsUiState(
  val loading: Boolean = true,
  val refreshing: Boolean = false,
  val sessions: List<SessionSummary> = emptyList(),
  val error: String? = null,
  val query: String = "",
  val selectedProjectFilter: String? = null,
  val runningOnlyFilter: Boolean = false,
  val pinnedSessionIds: Set<String> = emptySet(),
  val creatingSession: Boolean = false,
  val createSessionError: String? = null,
  val latencyMs: Long? = null,
) {
  val knownProjects: List<String>
    get() = knownProjects(sessions)

  val filteredSessions: List<SessionSummary>
    get() =
      sortWithPinnedFirst(
        applySessionFilters(sessions, query, selectedProjectFilter, runningOnlyFilter),
        pinnedSessionIds,
      )

  val groups: List<ProjectGroup>
    get() =
      groupSessionsByProject(
        applySessionFilters(sessions, query, selectedProjectFilter, runningOnlyFilter),
        pinnedIds = pinnedSessionIds,
      )

  val isSearching: Boolean
    get() = query.isNotBlank() || selectedProjectFilter != null || runningOnlyFilter

  val showEmptyState: Boolean
    get() = !loading && error == null && sessions.isEmpty()

  val showNoResults: Boolean
    get() = !loading && error == null && sessions.isNotEmpty() && groups.isEmpty()
}

class SessionsViewModel(
  private val client: KepikApi,
  private val lastError: () -> String? = { null },
  private val settingsStore: SettingsStore? = null,
) : ViewModel() {

  private val _state = MutableStateFlow(SessionsUiState())
  val state: StateFlow<SessionsUiState> = _state.asStateFlow()

  val connection = client.state
  val latencyMs: StateFlow<Long?> = client.latencyMs

  val selectedProjectFilter: String?
    get() = _state.value.selectedProjectFilter

  val runningOnlyFilter: Boolean
    get() = _state.value.runningOnlyFilter

  val knownProjects: List<String>
    get() = _state.value.knownProjects

  init {
    if (client.state.value == ConnectionState.Connected) {
      refresh(initial = true)
    } else {
      _state.update { it.copy(loading = true) }
    }
    viewModelScope.launch {
      client.latencyMs.collect { ms -> _state.update { it.copy(latencyMs = ms) } }
    }
    settingsStore?.let { store ->
      viewModelScope.launch {
        store.settings.collect { settings ->
          _state.update { it.copy(pinnedSessionIds = settings.pinnedSessions) }
        }
      }
    }
    viewModelScope.launch {
      var wasConnected = client.state.value == ConnectionState.Connected
      client.state.collect { connectionState ->
        when (connectionState) {
          ConnectionState.Connected -> {
            if (!wasConnected || _state.value.error != null) {
              refresh(initial = _state.value.sessions.isEmpty())
            }
          }
          ConnectionState.Failed -> {
            if (_state.value.sessions.isEmpty()) {
              _state.update {
                it.copy(
                  loading = false,
                  refreshing = false,
                  error = lastError() ?: unreachableDaemon(null),
                )
              }
            }
          }
          ConnectionState.Idle -> {
            if (_state.value.sessions.isEmpty() && !_state.value.loading) {
              _state.update { it.copy(error = sessionLocalized("Not connected to the daemon.", "Non connecté au démon.")) }
            }
          }
          ConnectionState.Connecting,
          ConnectionState.Reconnecting -> {
            if (_state.value.sessions.isEmpty()) {
              _state.update { it.copy(loading = true, error = null) }
            }
          }
        }
        wasConnected = connectionState == ConnectionState.Connected
      }
    }
  }

  fun onQueryChange(query: String) {
    _state.update { it.copy(query = query) }
  }

  fun clearQuery() {
    _state.update { it.copy(query = "") }
  }

  fun selectProjectFilter(cwd: String?) {
    _state.update {
      it.copy(selectedProjectFilter = if (it.selectedProjectFilter == cwd) null else cwd)
    }
  }

  fun setRunningOnlyFilter(runningOnly: Boolean) {
    _state.update { it.copy(runningOnlyFilter = runningOnly) }
  }

  fun toggleRunningOnlyFilter() {
    _state.update { it.copy(runningOnlyFilter = !it.runningOnlyFilter) }
  }

  fun togglePin(sessionId: String) {
    _state.update { current ->
      val nextPins =
        if (sessionId in current.pinnedSessionIds) current.pinnedSessionIds - sessionId
        else current.pinnedSessionIds + sessionId
      current.copy(pinnedSessionIds = nextPins)
    }
    settingsStore?.let { store ->
      viewModelScope.launch { store.togglePinnedSession(sessionId) }
    }
  }

  fun clearCreateSessionError() {
    _state.update { it.copy(createSessionError = null) }
  }

  fun createSession(
    cwd: String? = null,
    model: String? = null,
    onCreated: (SessionSummary) -> Unit = {},
  ) {
    if (_state.value.creatingSession) return
    viewModelScope.launch {
      _state.update { it.copy(creatingSession = true, createSessionError = null) }
      try {
        val created = client.createSession(cwd = cwd, model = model)
        _state.update { current ->
          val nextSessions =
            listOf(created) + current.sessions.filterNot { it.sessionId == created.sessionId }
          current.copy(
            creatingSession = false,
            createSessionError = null,
            sessions = nextSessions,
          )
        }
        onCreated(created)
      } catch (cancellation: CancellationException) {
        throw cancellation
      } catch (failure: Exception) {
        _state.update {
          it.copy(
            creatingSession = false,
            createSessionError =
              failure.message ?: failure::class.simpleName ?: sessionLocalized("Could not create session", "Impossible de créer la conversation"),
          )
        }
      }
    }
  }

  fun refresh(initial: Boolean = false) {
    if (_state.value.refreshing) return
    if (!initial && _state.value.loading) return
    viewModelScope.launch {
      _state.update {
        it.copy(
          loading = initial && it.sessions.isEmpty(),
          refreshing = !initial,
          error = null,
        )
      }
      try {
        val sessions = client.sessions()
        _state.update {
          it.copy(
            loading = false,
            refreshing = false,
            sessions = sessions,
            error = null,
          )
        }
      } catch (failure: Exception) {
        val connectionState = client.state.value
        if (connectionState == ConnectionState.Connecting ||
          connectionState == ConnectionState.Reconnecting
        ) {
          // The socket is still coming up; do not flash a transport error.
          _state.update {
            it.copy(
              loading = initial && it.sessions.isEmpty(),
              refreshing = false,
              error = null,
            )
          }
        } else {
          _state.update {
            it.copy(
              loading = false,
              refreshing = false,
              error = failure.message ?: failure::class.simpleName ?: sessionLocalized("Could not load sessions", "Impossible de charger les conversations"),
            )
          }
        }
      }
    }
  }
}
