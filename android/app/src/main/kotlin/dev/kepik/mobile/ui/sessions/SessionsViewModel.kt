package dev.kepik.mobile.ui.sessions

import androidx.lifecycle.ViewModel
import androidx.lifecycle.viewModelScope
import dev.kepik.mobile.data.ConnectionState
import dev.kepik.mobile.data.KepikApi
import dev.kepik.mobile.data.SessionSummary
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
) {
  val groups: List<ProjectGroup>
    get() = groupSessionsByProject(filterSessions(sessions, query))

  val isSearching: Boolean
    get() = query.isNotBlank()

  val showEmptyState: Boolean
    get() = !loading && error == null && sessions.isEmpty()

  val showNoResults: Boolean
    get() = !loading && error == null && sessions.isNotEmpty() && groups.isEmpty()
}

class SessionsViewModel(
  private val client: KepikApi,
  private val lastError: () -> String? = { null },
) : ViewModel() {

  private val _state = MutableStateFlow(SessionsUiState())
  val state: StateFlow<SessionsUiState> = _state.asStateFlow()

  val connection = client.state

  init {
    if (client.state.value == ConnectionState.Connected) {
      refresh(initial = true)
    } else {
      _state.update { it.copy(loading = true) }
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
                  error = lastError() ?: "Could not connect to the daemon.",
                )
              }
            }
          }
          ConnectionState.Idle -> {
            if (_state.value.sessions.isEmpty() && !_state.value.loading) {
              _state.update { it.copy(error = "Not connected to the daemon.") }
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
              error = failure.message ?: failure::class.simpleName ?: "Could not load sessions",
            )
          }
        }
      }
    }
  }
}
