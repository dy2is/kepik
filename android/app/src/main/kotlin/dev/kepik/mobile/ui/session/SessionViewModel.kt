package dev.kepik.mobile.ui.session

import androidx.lifecycle.ViewModel
import androidx.lifecycle.viewModelScope
import android.os.SystemClock
import android.util.Log
import dev.kepik.mobile.data.ApprovalDecision
import dev.kepik.mobile.data.ConnectionState
import dev.kepik.mobile.data.GateKind
import dev.kepik.mobile.data.KepikApi
import dev.kepik.mobile.data.ModelsCatalog
import dev.kepik.mobile.data.SessionSummary
import dev.kepik.mobile.data.WireEvent
import kotlinx.coroutines.CancellationException
import kotlinx.coroutines.Job
import kotlinx.coroutines.async
import kotlinx.coroutines.coroutineScope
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
  /** The transcript starts at a durable tail; older events can be paged in. */
  val hasEarlier: Boolean = false,
  val loadingEarlier: Boolean = false,
  val modelsCatalog: ModelsCatalog? = null,
  val loadingModels: Boolean = false,
  val planExpanded: Boolean = false,
  val latencyMs: Long? = null,
  val actionBusy: Boolean = false,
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
  private var initialLoadDone = false
  private var firstContentLogged = false
  private val openedAt = SystemClock.elapsedRealtime()
  private val buffered = ArrayDeque<WireEvent>()
  private var localNoticeSeq = 0L

  init {
    viewModelScope.launch {
      client.state.collect { connection -> onConnectionChanged(connection) }
    }
    viewModelScope.launch {
      client.events.collect { event -> onWireEvent(event) }
    }
    viewModelScope.launch {
      client.latencyMs.collect { ms -> _state.value = _state.value.copy(latencyMs = ms) }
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

  private fun attach(sinceOverride: Long? = null, tailOnly: Boolean = false) {
    if (attachJob?.isActive == true) return
    attachJob =
      viewModelScope.launch {
        attaching = true
        _state.value = _state.value.copy(loading = !attached, attachError = null)
        try {
          val since =
            when {
              sinceOverride != null -> sinceOverride
              !initialLoadDone -> tailCursor()
              else ->
                // The daemon compares `since_event_n` against durable journal
                // positions. Prefer the journal cursor; fall back to the live
                // counter when no replay row has been seen yet.
                _state.value.transcript.lastJournalN ?: _state.value.transcript.lastEventN
            }
          val snapshot = client.attach(sessionId, since)
          val fromTail = tailOnly || (!initialLoadDone && since != null && since > 0L)
          applySnapshot(snapshot, fromTail)
          initialLoadDone = true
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

  private suspend fun tailCursor(): Long? {
    val summary =
      runCatching { client.sessions().firstOrNull { it.sessionId == sessionId } }.getOrNull()
        ?: return null
    return (summary.lastEventN - TAIL_EVENTS).coerceAtLeast(0L).takeIf { it > 0L }
  }

  private fun applySnapshot(
    snapshot: dev.kepik.mobile.data.SessionSnapshot,
    tailOnly: Boolean,
  ) {
    val transcript = reducer.applySnapshot(_state.value.transcript, snapshot)
    val hasEarlier =
      if (tailOnly) (transcript.firstJournalN ?: 0L) > 0L else _state.value.hasEarlier
    _state.value =
      _state.value.copy(
        transcript = transcript,
        loading = false,
        attachError = null,
        hasEarlier = hasEarlier,
      )
    Log.i(
      TAG,
      "snapshot replay=${snapshot.replay.size} tail=${snapshot.liveTail.size} " +
        "first=${transcript.firstJournalN} last=${transcript.lastJournalN} " +
        "hasEarlier=$hasEarlier items=${transcript.items.size}",
    )
    if (!firstContentLogged && transcript.items.isNotEmpty()) {
      firstContentLogged = true
      Log.i(
        TAG,
        "first-content-ms=${SystemClock.elapsedRealtime() - openedAt} items=${transcript.items.size}",
      )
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

  fun approveGate(gateId: String, decision: String = ApprovalDecision.ALLOW) =
    approve(gateId, decision)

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

  fun dismissAsk(gateId: String) {
    if (gateId in _state.value.gateBusy) return
    _state.value = _state.value.copy(gateBusy = _state.value.gateBusy + gateId)
    viewModelScope.launch {
      try {
        client.dismissAsk(sessionId, gateId)
        _state.value =
          _state.value.copy(
            transcript = reducer.removeGate(_state.value.transcript, GateKind.Ask, gateId),
            gateBusy = _state.value.gateBusy - gateId,
          )
      } catch (cancellation: CancellationException) {
        throw cancellation
      } catch (failure: Throwable) {
        _state.value = _state.value.copy(gateBusy = _state.value.gateBusy - gateId)
        addLocalNotice("Dismiss failed: ${failure.message ?: failure}", error = true)
      }
    }
  }

  fun loadModelsAndSettings() {
    if (_state.value.loadingModels) return
    viewModelScope.launch {
      _state.value = _state.value.copy(loadingModels = true)
      try {
        coroutineScope {
          val catalogDeferred = async { runCatching { client.modelsCatalog(sessionId) }.getOrNull() }
          val reasoningDeferred = async { runCatching { client.reasoning(sessionId) }.getOrNull() }
          val permissionsDeferred =
            async { runCatching { client.permissions(sessionId) }.getOrNull() }
          val catalog = catalogDeferred.await()
          val reasoning = reasoningDeferred.await()
          val permissions = permissionsDeferred.await()
          val currentModel =
            catalog?.current?.takeIf { it.isNotBlank() }
              ?: _state.value.transcript.model.orEmpty()
          _state.value =
            _state.value.copy(
              modelsCatalog = catalog?.copy(current = currentModel),
              loadingModels = false,
              transcript =
                _state.value.transcript.copy(
                  reasoning = reasoning ?: _state.value.transcript.reasoning,
                  permissions = permissions ?: _state.value.transcript.permissions,
                ),
            )
        }
      } catch (cancellation: CancellationException) {
        throw cancellation
      } catch (failure: Throwable) {
        _state.value = _state.value.copy(loadingModels = false)
        addLocalNotice("Settings load failed: ${failure.message ?: failure}", error = true)
      }
    }
  }

  fun selectModel(model: String) {
    viewModelScope.launch {
      _state.value = _state.value.copy(actionBusy = true)
      try {
        client.setModel(sessionId, model)
        val updatedReasoning = runCatching { client.reasoning(sessionId) }.getOrNull()
        _state.value =
          _state.value.copy(
            actionBusy = false,
            modelsCatalog = _state.value.modelsCatalog?.copy(current = model),
            transcript =
              _state.value.transcript.copy(
                model = model,
                reasoning = updatedReasoning ?: _state.value.transcript.reasoning,
              ),
          )
      } catch (cancellation: CancellationException) {
        throw cancellation
      } catch (failure: Throwable) {
        _state.value = _state.value.copy(actionBusy = false)
        addLocalNotice("Model switch failed: ${failure.message ?: failure}", error = true)
      }
    }
  }

  fun selectReasoning(effort: String) {
    viewModelScope.launch {
      _state.value = _state.value.copy(actionBusy = true)
      try {
        val reasoning = client.reasoning(sessionId, effort)
        _state.value =
          _state.value.copy(
            actionBusy = false,
            transcript = _state.value.transcript.copy(reasoning = reasoning),
          )
      } catch (cancellation: CancellationException) {
        throw cancellation
      } catch (failure: Throwable) {
        _state.value = _state.value.copy(actionBusy = false)
        addLocalNotice("Reasoning update failed: ${failure.message ?: failure}", error = true)
      }
    }
  }

  fun selectPermissionMode(mode: String) {
    viewModelScope.launch {
      _state.value = _state.value.copy(actionBusy = true)
      try {
        val permissions = client.permissions(sessionId, mode)
        _state.value =
          _state.value.copy(
            actionBusy = false,
            transcript = _state.value.transcript.copy(permissions = permissions),
          )
      } catch (cancellation: CancellationException) {
        throw cancellation
      } catch (failure: Throwable) {
        _state.value = _state.value.copy(actionBusy = false)
        addLocalNotice("Permissions update failed: ${failure.message ?: failure}", error = true)
      }
    }
  }

  fun editQueued(qid: String, text: String) {
    val trimmed = text.trim()
    if (trimmed.isEmpty()) return
    viewModelScope.launch {
      try {
        client.queueEdit(sessionId, qid, trimmed)
        val updated =
          _state.value.transcript.queuedItems.map { item ->
            if (item.qid == qid) item.copy(text = trimmed) else item
          }
        _state.value =
          _state.value.copy(transcript = _state.value.transcript.copy(queuedItems = updated))
      } catch (cancellation: CancellationException) {
        throw cancellation
      } catch (failure: Throwable) {
        addLocalNotice("Queue edit failed: ${failure.message ?: failure}", error = true)
      }
    }
  }

  fun cancelQueued(qid: String) {
    viewModelScope.launch {
      try {
        client.queueCancel(sessionId, qid)
        val updated = _state.value.transcript.queuedItems.filterNot { it.qid == qid }
        _state.value =
          _state.value.copy(
            transcript =
              _state.value.transcript.copy(
                queuedItems = updated,
                queuedCount = updated.size,
              )
          )
      } catch (cancellation: CancellationException) {
        throw cancellation
      } catch (failure: Throwable) {
        addLocalNotice("Queue cancel failed: ${failure.message ?: failure}", error = true)
      }
    }
  }

  suspend fun forkAtTurn(turnId: String): SessionSummary {
    _state.value = _state.value.copy(actionBusy = true)
    return try {
      client.forkAtTurn(sessionId, turnId)
    } finally {
      _state.value = _state.value.copy(actionBusy = false)
    }
  }

  fun editTurn(turnId: String, text: String) {
    viewModelScope.launch {
      _state.value = _state.value.copy(actionBusy = true)
      try {
        val latest = _state.value.transcript.latestTurnId
        client.editTurn(sessionId, turnId, text, latestTurnId = latest)
        refresh()
        if (text.isNotBlank()) {
          client.queue(sessionId, text.trim())
        }
      } catch (cancellation: CancellationException) {
        throw cancellation
      } catch (failure: Throwable) {
        addLocalNotice("Edit turn failed: ${failure.message ?: failure}", error = true)
      } finally {
        _state.value = _state.value.copy(actionBusy = false)
      }
    }
  }

  fun overrideRefusal(turnId: String? = null) {
    viewModelScope.launch {
      _state.value = _state.value.copy(actionBusy = true)
      try {
        val target = turnId ?: _state.value.transcript.latestTurnId
        client.overrideRefusal(sessionId, target)
      } catch (cancellation: CancellationException) {
        throw cancellation
      } catch (failure: Throwable) {
        addLocalNotice("Override failed: ${failure.message ?: failure}", error = true)
      } finally {
        _state.value = _state.value.copy(actionBusy = false)
      }
    }
  }

  fun togglePlanExpanded() {
    _state.value = _state.value.copy(planExpanded = !_state.value.planExpanded)
  }

  fun refresh() {
    if (attachJob?.isActive == true) return
    _state.value =
      _state.value.copy(
        transcript = SessionTranscript(),
        loading = true,
        attachError = null,
        hasEarlier = false,
        loadingEarlier = false,
      )
    initialLoadDone = false
    attached = false
    needsAttach = true
    attach()
  }

  /**
   * Page the durable transcript backwards. The tail is already on screen; this
   * fetches the previous page and prepends it without blanking the view.
   */
  fun loadEarlier() {
    val current = _state.value
    if (current.loadingEarlier || !current.hasEarlier || attachJob?.isActive == true) return
    val first = current.transcript.firstJournalN ?: return
    _state.value = current.copy(loadingEarlier = true)
    viewModelScope.launch {
      try {
        val since = (first - TAIL_EVENTS).coerceAtLeast(0L)
        val snapshot = client.attach(sessionId, since)
        val latest = _state.value.transcript
        if (since == 0L) {
          val full = reducer.applySnapshot(SessionTranscript(), snapshot)
          _state.value =
            _state.value.copy(
              transcript = full,
              loadingEarlier = false,
              hasEarlier = false,
              loading = false,
            )
          return@launch
        }
        val earlier = reducer.applyAll(SessionTranscript(), snapshot.replay + snapshot.liveTail)
        val allowedGates = latest.pendingGates.map { it.kind to it.gateId }.toSet()
        val seen = mutableSetOf<String>()
        val mergedItems =
          (earlier.items + latest.items).filter { item ->
            val allowed =
              item !is TranscriptItem.Gate ||
                (item.gate.kind to item.gate.gateId) in allowedGates
            allowed && seen.add(item.stableId())
          }
        val merged =
          latest.copy(
            items = mergedItems,
            seenIdentities = earlier.seenIdentities + latest.seenIdentities,
            seenEventNs = earlier.seenEventNs + latest.seenEventNs,
            seenJournalNs = earlier.seenJournalNs + latest.seenJournalNs,
            firstJournalN =
              listOfNotNull(earlier.firstJournalN, latest.firstJournalN).minOrNull(),
            lastJournalN = listOfNotNull(earlier.lastJournalN, latest.lastJournalN).maxOrNull(),
            lastEventN = listOfNotNull(earlier.lastEventN, latest.lastEventN).maxOrNull(),
            diagnostics = (earlier.diagnostics + latest.diagnostics).takeLast(50),
          )
        _state.value =
          _state.value.copy(
            transcript = merged,
            loadingEarlier = false,
            hasEarlier = (merged.firstJournalN ?: 0L) > 0L,
          )
      } catch (cancellation: CancellationException) {
        throw cancellation
      } catch (failure: Throwable) {
        _state.value = _state.value.copy(loadingEarlier = false)
        addLocalNotice(
          "Earlier messages failed: ${failure.message ?: failure}",
          error = true,
        )
      }
    }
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
    const val TAIL_EVENTS = 200L
    const val TAG = "KepikSession"
  }
}
