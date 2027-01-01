package dev.kepik.mobile.ui.sessions

import androidx.lifecycle.ViewModel
import androidx.lifecycle.viewModelScope
import dev.kepik.mobile.data.ConnectionState
import dev.kepik.mobile.data.DEFAULT_SERVER_URL
import dev.kepik.mobile.data.KepikApi
import dev.kepik.mobile.data.SettingsStore
import dev.kepik.mobile.ui.session.sessionLocalized
import kotlinx.coroutines.CancellationException
import kotlinx.coroutines.flow.MutableStateFlow
import kotlinx.coroutines.flow.StateFlow
import kotlinx.coroutines.flow.asStateFlow
import kotlinx.coroutines.flow.update
import kotlinx.coroutines.launch
import kotlinx.coroutines.sync.Mutex
import kotlinx.coroutines.sync.withLock

data class OnboardingUiState(
  val url: String = DEFAULT_SERVER_URL,
  val connecting: Boolean = false,
  val error: String? = null,
  val paired: Boolean = false,
  val recentUrls: List<String> = emptyList(),
)

/**
 * Pairing state for the onboarding screen.
 *
 * [KepikApi.connect] resolves after the first attempt, leaving [KepikApi.state] either
 * `Connected` or `Reconnecting`/`Failed`. The client does not throw on a transport failure,
 * so [lastError] reads the message the client logged for the most recent attempt and the
 * state collector still finishes pairing if a background retry succeeds.
 */
class OnboardingViewModel(
  private val client: KepikApi,
  private val lastError: () -> String?,
  private val saveServerUrl: suspend (String) -> Unit,
  private val settingsStore: SettingsStore? = null,
) : ViewModel() {

  private val _state = MutableStateFlow(OnboardingUiState())
  val state: StateFlow<OnboardingUiState> = _state.asStateFlow()

  val connection = client.state

  private val pairMutex = Mutex()

  init {
    settingsStore?.let { store ->
      viewModelScope.launch {
        store.settings.collect { settings ->
          _state.update { it.copy(recentUrls = settings.recentUrls) }
        }
      }
    }
    viewModelScope.launch {
      client.state.collect { connectionState ->
        when (connectionState) {
          ConnectionState.Connected -> pair(_state.value.url)
          ConnectionState.Failed ->
            if (!_state.value.paired) {
              _state.update {
                it.copy(
                  connecting = false,
                  error = lastError() ?: sessionLocalized("The daemon URL is not usable.", "L’adresse du démon n’est pas utilisable."),
                )
              }
            }
          else -> Unit
        }
      }
    }
  }

  fun onUrlChange(value: String) {
    if (_state.value.paired) return
    _state.update { it.copy(url = value, error = null) }
    if (client.state.value == ConnectionState.Reconnecting ||
      client.state.value == ConnectionState.Failed
    ) {
      // Editing the address cancels a background retry loop aimed at the old one.
      client.disconnect()
    }
  }

  fun selectRecentUrl(url: String) {
    onUrlChange(url)
  }

  fun useLocalDaemon() {
    onUrlChange(LOCAL_DAEMON_URL)
  }

  fun connect() {
    if (_state.value.connecting || _state.value.paired) return
    val raw = _state.value.url.trim()
    val validation = validateServerUrl(raw)
    if (validation != null) {
      _state.update { it.copy(error = validation) }
      return
    }
    viewModelScope.launch {
      _state.update { it.copy(connecting = true, error = null) }
      try {
        client.connect(raw)
      } catch (cancellation: CancellationException) {
        throw cancellation
      } catch (failure: Exception) {
        _state.update {
          it.copy(
            connecting = false,
            error = unreachableDaemon(failure.message),
          )
        }
        return@launch
      }
      when (client.state.value) {
        ConnectionState.Connected -> pair(raw)
        ConnectionState.Failed ->
          _state.update {
            it.copy(
              connecting = false,
              error = lastError() ?: sessionLocalized("The daemon URL is not usable.", "L’adresse du démon n’est pas utilisable."),
            )
          }
        else ->
          _state.update {
            it.copy(
              connecting = false,
              error = lastError() ?: sessionLocalized("Could not reach the daemon at $raw.", "Impossible de joindre le démon à l’adresse $raw."),
            )
          }
      }
    }
  }

  private suspend fun pair(url: String) {
    if (_state.value.paired) return
    val trimmed = url.trim()
    pairMutex.withLock {
      if (_state.value.paired) return
      try {
        saveServerUrl(trimmed)
        settingsStore?.recordRecentUrl(trimmed)
      } catch (cancellation: CancellationException) {
        throw cancellation
      } catch (failure: Exception) {
        _state.update {
          it.copy(
            connecting = false,
            error =
              sessionLocalized(
                "Connected, but the server URL could not be saved: ${failure.message ?: "unknown error"}",
                "Connecté, mais l’adresse n’a pas pu être enregistrée : ${failure.message ?: "erreur inconnue"}",
              ),
          )
        }
        return
      }
      _state.update {
        it.copy(
          url = trimmed,
          connecting = false,
          error = null,
          paired = true,
        )
      }
    }
  }
}
