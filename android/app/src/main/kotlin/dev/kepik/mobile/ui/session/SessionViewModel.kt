package dev.kepik.mobile.ui.session

import androidx.lifecycle.ViewModel
import androidx.lifecycle.viewModelScope
import dev.kepik.mobile.data.ApprovalDecision
import dev.kepik.mobile.data.ConnectionState
import dev.kepik.mobile.data.GateKind
import dev.kepik.mobile.data.KepikApi
import dev.kepik.mobile.data.WireEvent
import kotlinx.coroutines.CancellationException
import kotlinx.coroutines.Job
import kotlinx.coroutines.flow.MutableStateFlow
import kotlinx.coroutines.flow.StateFlow
import kotlinx.coroutines.flow.asStateFlow
import kotlinx.coroutines.launch

/** Everything the session screen renders. */
data class SessionUiState(
  val sessionId: String,
  val transcript: SessionTranscript = SessionTranscript(),
  val connection: ConnectionState = ConnectionState.Idle,
  val loading: Boolean = true,
  val attachError: String? = null,
  val draft: String = "",
  val sending: Boolean = false,
  val composerError: String? = null,
  val gateBusy: Set<String> = emptySet(),
  val interrupting: Boolean = false,
) {
  val connected: Boolean
    get() = connection == ConnectionState.Connected

  val canSend: Boolean
    get() = connected && !sending && !loading && draft.isNotBlank()
}

/**
 * Owns the session lifecycle: attach, replay, live tail, live frames, composer
 * and gate actions.
 *
 * The reducer is pure; this class only sequences I/O and buffers live frames
 * while an attach is in flight so replay can never be painted after newer live
 * content.
 */
class SessionViewModel(
  private val client: KepikApi,
  val sessionId: String,
  private val reducer: SessionReducer = SessionReducer(),
) : ViewModel() {

  private val _state = MutableStateFlow(SessionUiState(sessionId = sessionId))
  val state: StateFlow<SessionUiState> = _state.asStateFlow()

  private var attachJob: Job? = null
  private var sendJob: Job? = null
  private var interruptJob: Job? = null

  private var attached = false
  private var attaching = false
  private var needsAttach = true
  private val buffered = ArrayDeque<WireEvent>()
  private var localNoticeSeq = 0L

  init {
    viewModelScope.launch {
      client.state.collect { connection -> onConnectionChanged(connection) }
    }
    viewModelScope.launch {
      client.events.collect { event -> onWireEvent(event) }
    }
  }

  // -------------------------------------------------------------------------
  // Attach lifecycle
  // -------------------------------------------------------------------------

  private fun onConnectionChanged(connection: ConnectionState) {
    _state.value = _state.value.copy(connection = connection)
    when (connection) {
      ConnectionState.Connected -> if (needsAttach) attach()
      ConnectionState.Connecting,
      ConnectionState.Reconnecting -> {
        if (attached) needsAttach = true
        if (!attached) _state.value = _state.value.copy(loading = true)
      }
      ConnectionState.Failed ->
        _state.value =
          _state.value.copy(
            loading = false,
            attachError = "Connection failed. Check the daemon URL in settings.",
          )
      ConnectionState.Idle -> Unit
    }
  }

  private fun attach(forceFull: Boolean = false) {
    if (attachJob?.isActive == true) return
    val since =
      if (forceFull) {
        null
      } else {
        // The daemon compares `since_event_n` against durable journal positions.
        // Prefer the journal cursor; fall back to the live counter when no
        // replay row has been seen yet.
        _state.value.transcript.lastJournalN ?: _state.value.transcript.lastEventN
      }
    attachJob =
      viewModelScope.launch {
        attaching = true
        _state.value = _state.value.copy(loading = !attached, attachError = null)
        try {
          val snapshot = client.attach(sessionId, since)
          _state.value =
            _state.value.copy(
              transcript = reducer.applySnapshot(_state.value.transcript, snapshot),
              loading = false,
              attachError = null,
            )
          attached = true
          needsAttach = false
        } catch (cancellation: CancellationException) {
          throw cancellation
        } catch (failure: Throwable) {
          _state.value =
            _state.value.copy(
              loading = false,
              attachError = failure.message ?: failure.toString(),
            )
        } finally {
          attaching = false
          flushBuffered()
        }
      }
  }

  private fun onWireEvent(event: WireEvent) {
    if (attaching || !attached) {
      // Cap the buffer so a session that never attaches cannot grow forever.
      if (buffered.size >= MAX_BUFFERED_EVENTS) buffered.removeFirst()
      buffered.addLast(event)
      return
    }
    applyEvent(event)
  }

  private fun flushBuffered() {
    if (!attached) return
    while (buffered.isNotEmpty()) {
      applyEvent(buffered.removeFirst())
    }
  }

  private fun applyEvent(event: WireEvent) {
    _state.value =
      _state.value.copy(transcript = reducer.apply(_state.value.transcript, event))
  }

  // -------------------------------------------------------------------------
  // Composer and actions
  // -------------------------------------------------------------------------

  fun updateDraft(text: String) {
    _state.value = _state.value.copy(draft = text, composerError = null)
  }

  fun send() {
    val text = _state.value.draft.trim()
    if (text.isEmpty() || sendJob?.isActive == true) return
    if (!_state.value.connected) {
      _state.value =
        _state.value.copy(composerError = "Not connected to the Kepik daemon.")
      return
    }
    sendJob =
      viewModelScope.launch {
        _state.value = _state.value.copy(sending = true, composerError = null)
        try {
          client.queue(sessionId, text)
          _state.value = _state.value.copy(sending = false, draft = "")
        } catch (cancellation: CancellationException) {
          throw cancellation
        } catch (failure: Throwable) {
          _state.value =
            _state.value.copy(
              sending = false,
              composerError = failure.message ?: failure.toString(),
            )
        }
      }
  }

  fun interrupt() {
    if (interruptJob?.isActive == true) return
    interruptJob =
      viewModelScope.launch {
        _state.value = _state.value.copy(interrupting = true)
        try {
          client.interrupt(sessionId)
        } catch (cancellation: CancellationException) {
          throw cancellation
        } catch (failure: Throwable) {
          addLocalNotice("Interrupt failed: ${failure.message ?: failure}", error = true)
        } finally {
          _state.value = _state.value.copy(interrupting = false)
        }
      }
  }

  fun approve(gateId: String, decision: String = ApprovalDecision.ALLOW) {
    if (gateId in _state.value.gateBusy) return
    _state.value = _state.value.copy(gateBusy = _state.value.gateBusy + gateId)
    viewModelScope.launch {
      try {
        client.approve(sessionId, gateId, decision)
        _state.value =
          _state.value.copy(
            transcript =
              reducer.removeGate(_state.value.transcript, GateKind.Approval, gateId),
            gateBusy = _state.value.gateBusy - gateId,
          )
      } catch (cancellation: CancellationException) {
        throw cancellation
      } catch (failure: Throwable) {
        _state.value = _state.value.copy(gateBusy = _state.value.gateBusy - gateId)
        addLocalNotice("Approval failed: ${failure.message ?: failure}", error = true)
      }
    }
  }

  fun deny(gateId: String) = approve(gateId, ApprovalDecision.DENY)

  fun answer(gateId: String, answer: String) {
    if (gateId in _state.value.gateBusy) return
    _state.value = _state.value.copy(gateBusy = _state.value.gateBusy + gateId)
    viewModelScope.launch {
      try {
        client.answer(sessionId, gateId, answer)
        _state.value =
          _state.value.copy(
            transcript = reducer.removeGate(_state.value.transcript, GateKind.Ask, gateId),
            gateBusy = _state.value.gateBusy - gateId,
          )
      } catch (cancellation: CancellationException) {
        throw cancellation
      } catch (failure: Throwable) {
        _state.value = _state.value.copy(gateBusy = _state.value.gateBusy - gateId)
        addLocalNotice("Answer failed: ${failure.message ?: failure}", error = true)
      }
    }
  }

  fun refresh() {
    _state.value = _state.value.copy(loading = true, attachError = null)
    attach(forceFull = true)
  }

  fun dismissComposerError() {
    _state.value = _state.value.copy(composerError = null)
  }

  private fun addLocalNotice(text: String, error: Boolean) {
    localNoticeSeq += 1
    _state.value =
      _state.value.copy(
        transcript =
          reducer.addNotice(
            _state.value.transcript,
            id = "notice:local:$localNoticeSeq",
            text = text,
            error = error,
          )
      )
  }

  private companion object {
    const val MAX_BUFFERED_EVENTS = 1_024
  }
}
