package dev.kepik.mobile.ui.session

import android.content.Context
import android.os.SystemClock
import android.util.Log
import androidx.lifecycle.ViewModel
import androidx.lifecycle.viewModelScope
import dev.kepik.mobile.R
import dev.kepik.mobile.data.ApprovalDecision
import dev.kepik.mobile.data.AttachmentItem
import dev.kepik.mobile.data.AttachmentPreviewResult
import dev.kepik.mobile.data.AttachmentUploadMessages
import dev.kepik.mobile.data.CapabilitiesSnapshot
import dev.kepik.mobile.data.ConnectionState
import dev.kepik.mobile.data.GateKind
import dev.kepik.mobile.data.KepikApi
import dev.kepik.mobile.data.KepikClient
import dev.kepik.mobile.data.KepikException
import dev.kepik.mobile.data.ModelsCatalog
import dev.kepik.mobile.data.PendingUpload
import dev.kepik.mobile.data.PermissionsState
import dev.kepik.mobile.data.ProviderStatusSnapshot
import dev.kepik.mobile.data.SessionSummary
import dev.kepik.mobile.data.WireEvent
import dev.kepik.mobile.data.uploadSelection
import java.util.Locale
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
  val pendingAttachments: List<AttachmentItem> = emptyList(),
  val uploadingAttachments: Boolean = false,
  val operatorNoteArmed: Boolean = false,
  val providerStatus: ProviderStatusSnapshot? = null,
  val capabilities: CapabilitiesSnapshot? = null,
  val globalPermissions: PermissionsState? = null,
  val reportUrl: String? = null,
) {
  val connected: Boolean
    get() = connection == ConnectionState.Connected

  val canSend: Boolean
    get() =
      connected &&
        !sending &&
        !loading &&
        !uploadingAttachments &&
        (draft.isNotBlank() || pendingAttachments.isNotEmpty())
}

/** Localized session UI messages; defaults remain Android-free for JVM unit tests. */
data class SessionMessages(
  val connectionFailed: () -> String = {
    sessionLocalized(
      "Connection failed. Check the daemon URL in settings.",
      "Échec de la connexion. Vérifiez l’URL du démon dans les paramètres.",
    )
  },
  val notConnected: () -> String = {
    sessionLocalized(
      "Not connected to the Kepik daemon.",
      "Non connecté au démon Kepik.",
    )
  },
  val operatorNoteEmpty: () -> String = {
    sessionLocalized(
      "Enter an operator note before sending.",
      "Saisissez une note opérateur avant d’envoyer.",
    )
  },
  val queueExpired: () -> String = {
    sessionLocalized(
      KepikClient.DEFAULT_EXPIRED_MESSAGE_EN,
      KepikClient.DEFAULT_EXPIRED_MESSAGE_FR,
    )
  },
) {
  companion object {
    val Default: SessionMessages = SessionMessages()

    fun fromContext(context: Context): SessionMessages {
      val connFailed = context.getString(R.string.error_connection_failed)
      val notConn = context.getString(R.string.connection_error_not_connected)
      val noteEmpty = context.getString(R.string.error_operator_note_empty)
      val expired = context.getString(R.string.error_queue_expired)
      return SessionMessages(
        connectionFailed = { connFailed },
        notConnected = { notConn },
        operatorNoteEmpty = { noteEmpty },
        queueExpired = { expired },
      )
    }
  }
}

private fun sessionLocalized(en: String, fr: String): String =
  if (Locale.getDefault().language.equals("fr", ignoreCase = true)) fr else en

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
  private val messages: SessionMessages = SessionMessages.Default,
) : ViewModel() {

  private val _state = MutableStateFlow(SessionUiState(sessionId = sessionId))
  val state: StateFlow<SessionUiState> = _state.asStateFlow()

  private var attachJob: Job? = null
  private var sendJob: Job? = null
  private var interruptJob: Job? = null

  private var attached = false
  private var active = false
  private var attaching = false
  private var needsAttach = true
  private var initialLoadDone = false
  private var firstContentLogged = false
  private val openedAt = SystemClock.elapsedRealtime()
  private val buffered = ArrayDeque<WireEvent>()
  private var localNoticeSeq = 0L
  private var armedTurnId: String? = null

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

  /** One socket has one attached session, even when several drafts are cached. */
  fun setActive(selected: Boolean) {
    if (active == selected) return
    active = selected
    if (selected) {
      if (_state.value.connected) attach()
    } else {
      attachJob?.cancel()
      attached = false
      needsAttach = true
      buffered.clear()
    }
  }

  private fun onConnectionChanged(connection: ConnectionState) {
    _state.value = _state.value.copy(connection = connection)
    when (connection) {
      ConnectionState.Connected -> if (active && needsAttach) attach()
      ConnectionState.Connecting,
      ConnectionState.Reconnecting -> {
        if (attached) needsAttach = true
        if (!attached) _state.value = _state.value.copy(loading = true)
      }
      ConnectionState.Failed ->
        _state.value =
          _state.value.copy(
            loading = false,
            attachError = messages.connectionFailed(),
          )
      ConnectionState.Idle -> needsAttach = true
    }
  }

  private fun attach(sinceOverride: Long? = null, tailOnly: Boolean = false) {
    if (!active || attachJob?.isActive == true) return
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
          if (!active) return@launch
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
    if (!active || event.session != sessionId) return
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
    val snapshot = _state.value
    val text = snapshot.draft.trim()
    val attachments = snapshot.pendingAttachments
    if ((text.isEmpty() && attachments.isEmpty()) ||
      snapshot.uploadingAttachments ||
      sendJob?.isActive == true
    ) {
      return
    }
    if (!snapshot.connected) {
      _state.value =
        snapshot.copy(composerError = messages.notConnected())
      return
    }
    sendJob =
      viewModelScope.launch {
        _state.value = _state.value.copy(sending = true, composerError = null)
        try {
          if (_state.value.operatorNoteArmed) {
            if (text.isEmpty()) {
              _state.value =
                _state.value.copy(
                  sending = false,
                  composerError = messages.operatorNoteEmpty(),
                )
              return@launch
            }
            val targetTurn =
              armedTurnId
                ?: _state.value.transcript.latestClosedTurnId
                ?: _state.value.transcript.latestTurnId
            client.overrideRefusal(sessionId, targetTurn, note = text)
            armedTurnId = null
            _state.value =
              _state.value.copy(
                sending = false,
                draft = "",
                operatorNoteArmed = false,
              )
          } else {
            client.queue(sessionId, text, attachments = attachments)
            _state.value =
              _state.value.copy(
                sending = false,
                draft = "",
                pendingAttachments = emptyList(),
              )
          }
        } catch (cancellation: CancellationException) {
          throw cancellation
        } catch (failure: Throwable) {
          val errorText =
            when {
              failure is KepikException &&
                failure.code == KepikClient.CODE_EXPIRED &&
                KepikClient.isDefaultExpiredMessage(failure.message) ->
                messages.queueExpired()
              failure is KepikException && failure.code == KepikClient.CODE_NOT_CONNECTED ->
                messages.notConnected()
              else -> failure.message ?: failure.toString()
            }
          _state.value =
            _state.value.copy(
              sending = false,
              composerError = errorText,
            )
        }
      }
  }

  fun uploadAndStageAttachments(
    files: List<PendingUpload>,
    uploadMessages: AttachmentUploadMessages = AttachmentUploadMessages.Default,
  ) {
    if (_state.value.uploadingAttachments || _state.value.sending) return
    viewModelScope.launch {
      _state.value = _state.value.copy(uploadingAttachments = true, composerError = null)
      try {
        client.uploadSelection(
          sessionId = sessionId,
          pending = _state.value.pendingAttachments,
          files = files,
          messages = uploadMessages,
        ) { item ->
          _state.value = _state.value.copy(pendingAttachments = _state.value.pendingAttachments + item)
        }
      } catch (cancellation: CancellationException) {
        throw cancellation
      } catch (failure: Exception) {
        _state.value =
          _state.value.copy(
            composerError = failure.message?.takeIf { it.isNotBlank() } ?: uploadMessages.uploadFailed,
          )
      } finally {
        _state.value = _state.value.copy(uploadingAttachments = false)
      }
    }
  }

  fun removePendingAttachment(id: String) {
    _state.value =
      _state.value.copy(
        pendingAttachments =
          _state.value.pendingAttachments.filterNot { it.id == id || it.relativePath == id },
      )
  }

  suspend fun loadAttachmentPreview(relativePath: String): AttachmentPreviewResult? =
    try {
      client.attachmentPreview(sessionId, relativePath)
    } catch (cancellation: CancellationException) {
      throw cancellation
    } catch (_: Throwable) {
      null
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
          val detail = failure.message ?: failure.toString()
          addLocalNotice(
            sessionLocalized("Interrupt failed: $detail", "Échec de l’interruption : $detail"),
            error = true,
          )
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
        val detail = failure.message ?: failure.toString()
        addLocalNotice(
          sessionLocalized("Approval failed: $detail", "Échec de l’approbation : $detail"),
          error = true,
        )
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
        val detail = failure.message ?: failure.toString()
        addLocalNotice(
          sessionLocalized("Answer failed: $detail", "Échec de l’envoi de la réponse : $detail"),
          error = true,
        )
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
        val detail = failure.message ?: failure.toString()
        addLocalNotice(
          sessionLocalized("Dismiss failed: $detail", "Échec du refus : $detail"),
          error = true,
        )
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
        val detail = failure.message ?: failure.toString()
        addLocalNotice(
          sessionLocalized("Settings load failed: $detail", "Échec du chargement des réglages : $detail"),
          error = true,
        )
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
        val detail = failure.message ?: failure.toString()
        addLocalNotice(
          sessionLocalized("Model switch failed: $detail", "Échec du changement de modèle : $detail"),
          error = true,
        )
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
        val detail = failure.message ?: failure.toString()
        addLocalNotice(
          sessionLocalized("Reasoning update failed: $detail", "Échec de la mise à jour de la réflexion : $detail"),
          error = true,
        )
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
        val detail = failure.message ?: failure.toString()
        addLocalNotice(
          sessionLocalized("Permissions update failed: $detail", "Échec de la mise à jour des autorisations : $detail"),
          error = true,
        )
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
        val detail = failure.message ?: failure.toString()
        addLocalNotice(
          sessionLocalized("Queue edit failed: $detail", "Échec de la modification du message en file : $detail"),
          error = true,
        )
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
        val detail = failure.message ?: failure.toString()
        addLocalNotice(
          sessionLocalized("Queue cancel failed: $detail", "Échec de l’annulation du message en file : $detail"),
          error = true,
        )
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
        val detail = failure.message ?: failure.toString()
        addLocalNotice(
          sessionLocalized("Edit turn failed: $detail", "Échec de la modification du message : $detail"),
          error = true,
        )
      } finally {
        _state.value = _state.value.copy(actionBusy = false)
      }
    }
  }

  fun overrideRefusal(turnId: String? = null) = overrideRefusal(turnId, note = null)

  fun overrideRefusal(turnId: String?, note: String?) {
    viewModelScope.launch {
      _state.value = _state.value.copy(actionBusy = true)
      try {
        val target =
          turnId
            ?: _state.value.transcript.latestClosedTurnId
            ?: _state.value.transcript.latestTurnId
        client.overrideRefusal(sessionId, target, note = note)
      } catch (cancellation: CancellationException) {
        throw cancellation
      } catch (failure: Throwable) {
        val detail = failure.message ?: failure.toString()
        addLocalNotice(
          sessionLocalized("Override failed: $detail", "Échec du forçage de réponse : $detail"),
          error = true,
        )
      } finally {
        _state.value = _state.value.copy(actionBusy = false)
      }
    }
  }

  fun armOperatorNote(turnId: String? = null) {
    armedTurnId =
      turnId
        ?: _state.value.transcript.latestClosedTurnId
        ?: _state.value.transcript.latestTurnId
    _state.value = _state.value.copy(operatorNoteArmed = true, composerError = null)
  }

  fun cancelOperatorNote() {
    armedTurnId = null
    _state.value = _state.value.copy(operatorNoteArmed = false)
  }

  fun resumeTurn() {
    val turnId =
      _state.value.transcript.latestClosedTurnId
        ?: _state.value.transcript.latestTurnId
        ?: return
    viewModelScope.launch {
      _state.value = _state.value.copy(actionBusy = true)
      try {
        client.continueTurn(sessionId, turnId)
      } catch (cancellation: CancellationException) {
        throw cancellation
      } catch (failure: Throwable) {
        val detail = failure.message ?: failure.toString()
        addLocalNotice(
          sessionLocalized("Resume failed: $detail", "Échec de la reprise du tour : $detail"),
          error = true,
        )
      } finally {
        _state.value = _state.value.copy(actionBusy = false)
      }
    }
  }

  fun loadProvidersAndCapabilities() {
    viewModelScope.launch {
      try {
        coroutineScope {
          val providersDeferred = async { runCatching { client.providersStatus() }.getOrNull() }
          val capsDeferred = async { runCatching { client.capabilities() }.getOrNull() }
          val globalPermsDeferred =
            async { runCatching { client.permissionsGlobal() }.getOrNull() }
          val status = providersDeferred.await()
          val caps = capsDeferred.await()
          val globalPerms = globalPermsDeferred.await()
          _state.value =
            _state.value.copy(
              providerStatus = status ?: _state.value.providerStatus,
              capabilities = caps ?: _state.value.capabilities,
              globalPermissions = globalPerms ?: _state.value.globalPermissions,
            )
        }
      } catch (cancellation: CancellationException) {
        throw cancellation
      } catch (failure: Throwable) {
        val detail = failure.message ?: failure.toString()
        addLocalNotice(
          sessionLocalized("Capabilities load failed: $detail", "Échec du chargement des capacités : $detail"),
          error = true,
        )
      }
    }
  }

  fun switchProviderModel(provider: String, model: String) {
    viewModelScope.launch {
      _state.value = _state.value.copy(actionBusy = true)
      try {
        client.providersSwitchModel(sessionId, provider, model)
        val updatedReasoning = runCatching { client.reasoning(sessionId) }.getOrNull()
        _state.value =
          _state.value.copy(
            actionBusy = false,
            modelsCatalog = _state.value.modelsCatalog?.copy(current = model),
            transcript =
              _state.value.transcript.copy(
                model = model,
                provider = provider,
                reasoning = updatedReasoning ?: _state.value.transcript.reasoning,
              ),
          )
      } catch (cancellation: CancellationException) {
        throw cancellation
      } catch (failure: Throwable) {
        _state.value = _state.value.copy(actionBusy = false)
        val detail = failure.message ?: failure.toString()
        addLocalNotice(
          sessionLocalized("Provider model switch failed: $detail", "Échec du changement de modèle : $detail"),
          error = true,
        )
      }
    }
  }

  fun setGlobalPermissions(
    mode: String? = null,
    allowNetworkInAuto: Boolean? = null,
    allowReadOutsideProject: Boolean? = null,
  ) {
    viewModelScope.launch {
      _state.value = _state.value.copy(actionBusy = true)
      try {
        val updatedGlobal =
          client.permissionsGlobal(
            mode = mode,
            allowNetworkInAuto = allowNetworkInAuto,
            allowReadOutsideProject = allowReadOutsideProject,
          )
        val sessionPerms = runCatching { client.permissions(sessionId) }.getOrNull()
        _state.value =
          _state.value.copy(
            actionBusy = false,
            globalPermissions = updatedGlobal,
            transcript =
              _state.value.transcript.copy(
                permissions = sessionPerms ?: _state.value.transcript.permissions,
              ),
          )
      } catch (cancellation: CancellationException) {
        throw cancellation
      } catch (failure: Throwable) {
        _state.value = _state.value.copy(actionBusy = false)
        val detail = failure.message ?: failure.toString()
        addLocalNotice(
          sessionLocalized(
            "Global permissions update failed: $detail",
            "Échec de la mise à jour des autorisations globales : $detail",
          ),
          error = true,
        )
      }
    }
  }

  fun reportProblem(onIssueUrl: (String) -> Unit = {}) {
    viewModelScope.launch {
      _state.value = _state.value.copy(actionBusy = true)
      try {
        val result = client.report(sessionId)
        _state.value = _state.value.copy(actionBusy = false, reportUrl = result.issueUrl)
        val url = result.issueUrl
        if (!url.isNullOrBlank()) {
          onIssueUrl(url)
        } else {
          addLocalNotice(
            sessionLocalized("Diagnostic report generated.", "Rapport de diagnostic généré."),
            error = false,
          )
        }
      } catch (cancellation: CancellationException) {
        throw cancellation
      } catch (failure: Throwable) {
        _state.value = _state.value.copy(actionBusy = false)
        val detail = failure.message ?: failure.toString()
        addLocalNotice(
          sessionLocalized("Report failed: $detail", "Échec du rapport : $detail"),
          error = true,
        )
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
        val detail = failure.message ?: failure.toString()
        addLocalNotice(
          sessionLocalized(
            "Earlier messages failed: $detail",
            "Échec du chargement des messages précédents : $detail",
          ),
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
