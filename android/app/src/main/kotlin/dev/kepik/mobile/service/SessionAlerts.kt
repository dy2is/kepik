package dev.kepik.mobile.service

import dev.kepik.mobile.data.GateKind
import dev.kepik.mobile.data.PendingGate
import dev.kepik.mobile.data.SessionSnapshot
import dev.kepik.mobile.data.WireEvent
import dev.kepik.mobile.data.stringOrNull
import kotlinx.coroutines.CancellationException
import kotlinx.coroutines.CoroutineScope
import kotlinx.coroutines.Job
import kotlinx.coroutines.launch
import kotlinx.coroutines.withTimeoutOrNull

/**
 * Follows the conversations of the open connection and decides what the user must hear about. The daemon only sends the
 * events of the conversation that the app opened last, so the others stay silent.
 *
 * Every call must come from the thread of [scope].
 */
internal class SessionAlerts(
  private val scope: CoroutineScope,
  /** False while the app is on screen or when the user turned notifications off. */
  private val allowed: suspend (event: String) -> Boolean,
  private val title: suspend (sessionId: String) -> String?,
  private val show: (sessionId: String, title: String?, alert: Alert) -> Boolean,
  private val clearWaiting: (sessionId: String) -> Unit,
) {
  private val answers = mutableMapOf<String, String>()
  private val titles = mutableMapOf<String, String>()
  private val gates = mutableMapOf<String, List<PendingGate>>()

  /** The request on the notification of each conversation. */
  private val shown = mutableMapOf<String, String>()
  private val jobs = mutableMapOf<String, Pair<Alert, Job>>()

  fun onEvent(event: WireEvent) {
    val session = event.session
    when (event.event) {
      "turn_start" -> answers.remove(session)
      "assistant", "assistant_committed" -> event.text?.let { answers[session] = it }
      "approve_request" -> request(event, GateKind.Approval)
      "ask_request" -> request(event, GateKind.Ask)
      "approve_response", "ask_response" -> {
        val gate = event.gateId ?: return
        gates[session] = gates[session].orEmpty().filterNot { it.gateId == gate }
        updateWaiting(session)
      }
      "turn_end" -> {
        gates.remove(session)
        updateWaiting(session)
        val answer = answers.remove(session)
        tell(session, "turn_end", Alert.Finished(answer))
      }
    }
  }

  /** The state after opening a conversation or after the connection came back: requests may have come or gone. */
  fun onSnapshot(snapshot: SessionSnapshot) {
    val session = snapshot.session.sessionId
    snapshot.session.title.takeIf { it.isNotBlank() }?.let { titles[session] = it }
    gates[session] = snapshot.pendingGates
    updateWaiting(session)
  }

  private fun request(event: WireEvent, kind: GateKind) {
    val id = event.gateId ?: return
    val gate =
      PendingGate(
        gateId = id,
        sessionId = event.session,
        kind = kind,
        description = event.payload.stringOrNull("description", "question", "desc").orEmpty(),
        preview = event.payload.stringOrNull("preview"),
        options = emptyList(),
        multiple = false,
      )
    gates[event.session] = gates[event.session].orEmpty().filterNot { it.gateId == id } + gate
    updateWaiting(event.session)
  }

  private fun updateWaiting(session: String) {
    val gate = gates[session]?.firstOrNull()
    if (gate == null) {
      gates.remove(session)
      shown.remove(session)
      // The news of a finished turn must still get out.
      if (jobs[session]?.first is Alert.Waiting) jobs.remove(session)?.second?.cancel()
      clearWaiting(session)
    } else if (shown[session] != gate.gateId) {
      if (shown.remove(session) != null) clearWaiting(session)
      val event = if (gate.kind == GateKind.Ask) "ask_request" else "approve_request"
      tell(session, event, Alert.Waiting(gate)) { shown[session] = gate.gateId }
    }
  }

  /** A later state of the conversation cancels this one, so an answered request never appears. */
  private fun tell(session: String, event: String, alert: Alert, onShown: () -> Unit = {}) {
    jobs.remove(session)?.second?.cancel()
    val job =
      scope.launch {
        try {
          if (!allowed(event)) return@launch
          // Both the title and the app's visibility may change during the lookup.
          val current =
            try {
              withTimeoutOrNull(TITLE_WAIT_MS) { title(session) }
            } catch (cancellation: CancellationException) {
              throw cancellation
            } catch (_: Exception) {
              null
            }
          current?.takeIf { it.isNotBlank() }?.let { titles[session] = it }
          if (!allowed(event)) return@launch
          if (show(session, titles[session], alert)) onShown()
        } finally {
          if (jobs[session]?.second === coroutineContext[Job]) jobs.remove(session)
        }
      }
    // The main dispatcher can run the entire job inline.
    if (job.isActive) jobs[session] = alert to job
  }

  private companion object {
    const val TITLE_WAIT_MS = 3_000L
  }
}
