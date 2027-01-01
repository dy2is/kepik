package dev.kepik.mobile.ui.session

import dev.kepik.mobile.data.AttachmentItem
import dev.kepik.mobile.data.ComposerInputs
import dev.kepik.mobile.data.ContextUsageState
import dev.kepik.mobile.data.GateKind
import dev.kepik.mobile.data.PendingGate
import dev.kepik.mobile.data.PermissionsState
import dev.kepik.mobile.data.PlanState
import dev.kepik.mobile.data.QueueItem
import dev.kepik.mobile.data.ReasoningState
import dev.kepik.mobile.data.SessionSnapshot
import dev.kepik.mobile.data.SubagentItem
import dev.kepik.mobile.data.WireEvent
import dev.kepik.mobile.data.WireJson
import dev.kepik.mobile.data.parseAttachmentList
import dev.kepik.mobile.data.parseComposerInputs
import dev.kepik.mobile.data.parseContextUsageState
import dev.kepik.mobile.data.parsePermissionsState
import dev.kepik.mobile.data.parsePlanSteps
import dev.kepik.mobile.data.parseQueueItem
import dev.kepik.mobile.data.parseQueueList
import dev.kepik.mobile.data.parseReasoningState
import dev.kepik.mobile.data.parseWorkingNotes
import dev.kepik.mobile.ui.sessions.isManagedConversationPath
import kotlinx.serialization.json.JsonArray
import kotlinx.serialization.json.JsonNull
import kotlinx.serialization.json.JsonObject
import kotlinx.serialization.json.JsonPrimitive
import kotlinx.serialization.json.contentOrNull

/**
 * The transcript projection defined by `ARCHITECTURE.md`.
 *
 * Items are appended in wire order. Gates carry their [PendingGate] verbatim so
 * the composer can answer with the exact daemon identity.
 */
sealed interface TranscriptItem {
  data class User(
    val id: String,
    val text: String,
    val turnId: String? = null,
    val attachments: List<AttachmentItem> = emptyList(),
  ) : TranscriptItem

  data class Assistant(
    val id: String,
    val text: String,
    val streaming: Boolean,
    val turnId: String? = null,
  ) : TranscriptItem

  data class Thinking(
    val id: String,
    val text: String,
    /** A provider-written summary, as opposed to the model's own reasoning. */
    val summary: Boolean = true,
    /** Time from the first to the latest reasoning delta, when the daemon reports it. */
    val elapsedMs: Long? = null,
    /** Reasoning is still arriving. */
    val live: Boolean = false,
    /** Provider request this belongs to. It makes [id] stable across reopenings. */
    val responseId: String? = null,
  ) : TranscriptItem

  data class Tool(
    val id: String,
    val callId: String,
    val name: String,
    val target: String?,
    val status: String,
    val output: String?,
    /** Handle of the agent a `spawn` started. The row then follows that agent. */
    val agent: String? = null,
  ) : TranscriptItem

  data class Gate(val gate: PendingGate) : TranscriptItem

  data class Notice(
    val id: String,
    val text: String,
    val error: Boolean,
    /** Raw text of an error, for the second line. */
    val detail: String? = null,
  ) : TranscriptItem
}

/**
 * UI-oriented projection of [TranscriptItem]s that collapses runs of `>= 2`
 * consecutive settled tool calls into an expandable [ToolBurst] while keeping
 * active/running tools visible as [Single] rows.
 */
sealed interface TranscriptEntry {
  data class Single(val item: TranscriptItem) : TranscriptEntry

  data class ToolBurst(val id: String, val tools: List<TranscriptItem.Tool>) : TranscriptEntry

  val stableId: String
    get() =
      when (this) {
        is Single -> item.stableId()
        is ToolBurst -> id
      }
}

fun groupTranscriptEntries(items: List<TranscriptItem>): List<TranscriptEntry> {
  if (items.isEmpty()) return emptyList()
  val entries = mutableListOf<TranscriptEntry>()
  val settledRun = mutableListOf<TranscriptItem.Tool>()

  fun flushRun() {
    if (settledRun.isEmpty()) return
    if (settledRun.size >= 2) {
      entries +=
        TranscriptEntry.ToolBurst(
          id = "burst:${settledRun.first().id}",
          tools = settledRun.toList(),
        )
    } else {
      entries += TranscriptEntry.Single(settledRun.first())
    }
    settledRun.clear()
  }

  for (item in items) {
    if (item is TranscriptItem.Tool && classifyToolStatus(item.status) != ToolOutcome.Running) {
      settledRun += item
    } else {
      flushRun()
      entries += TranscriptEntry.Single(item)
    }
  }
  flushRun()
  return entries
}

/** Stable key for LazyColumn and local UI state. */
fun TranscriptItem.stableId(): String =
  when (this) {
    is TranscriptItem.User -> id
    is TranscriptItem.Assistant -> id
    is TranscriptItem.Thinking -> id
    is TranscriptItem.Tool -> id
    is TranscriptItem.Gate -> "gate:${gate.kind}:${gate.gateId}"
    is TranscriptItem.Notice -> id
  }

/** Coarse outcome used by the tool status chip. */
enum class ToolOutcome {
  Running,
  Ok,
  Failed,
  Refused,
  Stopped,
  Timeout,
  Uncertain,
}

/**
 * Mirrors the reference client's classifier (`kepik-tui/src/tool_grouping.rs`)
 * so a status chip never disagrees with the daemon's own word.
 */
fun classifyToolStatus(status: String?): ToolOutcome {
  val normalized = status?.trim()?.lowercase().orEmpty()
  return when (normalized) {
    "" -> ToolOutcome.Uncertain
    "running",
    "pending",
    "queued",
    "started" -> ToolOutcome.Running
    "succeeded",
    "success",
    "complete",
    "completed",
    "ok",
    "done",
    "cached",
    "benign_no_match",
    "dry_run",
    "slate",
    "allow",
    "allowed",
    "approved",
    "answered" -> ToolOutcome.Ok
    "failed",
    "failure",
    "error" -> ToolOutcome.Failed
    "denied",
    "refused",
    "deny",
    "rejected" -> ToolOutcome.Refused
    "aborted",
    "cancelled",
    "canceled",
    "not executed",
    "not_executed",
    "not_started",
    "interrupted",
    "interrupted before receipt" -> ToolOutcome.Stopped
    "timeout",
    "timed_out",
    "timed out" -> ToolOutcome.Timeout
    else -> ToolOutcome.Uncertain
  }
}

/** The accepted image row eligible for a notice on its first provider request. */
data class PendingImageInput(
  val session: String,
  val turnId: String,
  val journalN: Long,
  val latestN: Long = journalN,
)

/** Source of a turn, including the time before its first provider request. */
data class TurnOrigin(val session: String, val turnId: String)

private fun WireEvent.turnOrigin(): TurnOrigin? =
  turnId?.takeIf { it.isNotBlank() && session.isNotBlank() }?.let { TurnOrigin(session, it) }

/** A request's journal position survives reconnects and socket counter resets. */
data class ProviderAttempt(
  val session: String,
  val turnId: String,
  val requestId: String,
  val contextN: Long,
  val draftId: String? = null,
  val completed: Boolean = false,
)

/** Prefix of one reasoning summary the journal confirmed, and its last socket frame. */
data class ThinkingSpool(val confirmed: Int = 0, val throughN: Long = -1L)

private val WireEvent.responseId: String?
  get() = payload.str("response_id")?.takeIf { it.isNotBlank() }

/** A journal copy that can group several reasoning fragments under the last one's ID. */
private val WireEvent.isThinkingSpool: Boolean
  get() = event == "thinking" && journalN != null && responseId != null

// WireEvent::new echoes a replay row's journal_n in event_n. That echo is not
// a socket sequence number and must never suppress an unrelated live frame.
private val WireEvent.liveN: Long?
  get() = eventN?.takeUnless { it == journalN }

/**
 * Everything the session screen renders, plus the reducer's dedupe bookkeeping.
 *
 * Bookkeeping fields are part of the value so [SessionReducer] stays pure and
 * unit-testable; the UI only reads [items] and the session facts.
 */
data class SessionTranscript(
  val items: List<TranscriptItem> = emptyList(),
  val running: Boolean = false,
  val model: String? = null,
  val provider: String? = null,
  val cwd: String? = null,
  val title: String? = null,
  val phase: String? = null,
  val stopReason: String? = null,
  val queuedCount: Int = 0,
  /** Protocol diagnostics kept out of the transcript (unknown event kinds). */
  val diagnostics: List<String> = emptyList(),
  /** Newest live transport counter, used only for diagnostics/scroll heuristics. */
  val lastEventN: Long? = null,
  /** Newest durable journal cursor; this is the safe `attach` resume cursor. */
  val lastJournalN: Long? = null,
  /** Oldest durable journal position currently projected (for paging earlier). */
  val firstJournalN: Long? = null,
  val seenIdentities: Set<String> = emptySet(),
  val seenEventNs: Set<Long> = emptySet(),
  val seenJournalNs: Set<Long> = emptySet(),
  val connectionEpoch: Long = 0L,
  val assistantId: String? = null,
  val thinkingId: String? = null,
  /** Journaled reasoning of the current turn, by response. */
  val thinkingSpools: Map<String, ThinkingSpool> = emptyMap(),
  /** Live notices of the current turn whose journal copy has not been seen yet. */
  val liveNotes: Set<String> = emptySet(),
  /** Assistant bubble sealed by a tool card, still eligible for a later commit. */
  val sealedAssistantId: String? = null,
  val refusedCalls: Set<String> = emptySet(),
  val syntheticSeq: Long = 0,
  val turnStartEventN: Long? = null,
  /** Position of a live turn start, even before its user row reaches the socket. */
  val turnStartJournalN: Long? = null,
  val turnTerminal: Boolean = false,
  val plan: PlanState = PlanState(),
  val reasoning: ReasoningState? = null,
  val permissions: PermissionsState? = null,
  val composerInputs: ComposerInputs? = null,
  val context: ContextUsageState? = null,
  val queuedItems: List<QueueItem> = emptyList(),
  val subagents: List<SubagentItem> = emptyList(),
  val latestTurnId: String? = null,
  val latestClosedTurnId: String? = null,
  val canResumeTurn: Boolean = false,
  val reportableError: Boolean = false,
  val pendingImageInput: PendingImageInput? = null,
  val turnOrigin: TurnOrigin? = null,
  val providerAttempt: ProviderAttempt? = null,
  /** Set while the current turn waits to call the service again. */
  val providerRetry: ProviderRetry? = null,
) {
  val streaming: Boolean
    get() = (items.lastOrNull() as? TranscriptItem.Assistant)?.streaming == true

  /** Newest durable position on screen, including an open turn without its user row. */
  val throughJournalN: Long
    get() = maxOf(lastJournalN ?: -1L, turnStartJournalN ?: -1L)

  val pendingGates: List<PendingGate>
    get() = items.filterIsInstance<TranscriptItem.Gate>().map { it.gate }
}

/**
 * Pure wire-event reducer. Every method returns a new [SessionTranscript].
 *
 * Ordering and identity rules follow `PROTOCOL.md` and the reference TUI:
 * - a frame is deduped by `event_id`, then `event_n`, then `journal_n`;
 * - live `user` frames dedupe against their durable replay row through
 *   `accepted_event_n` / `journal_n`;
 * - assistant deltas append to one streaming bubble, a committed assistant
 *   frame replaces its text;
 * - tool results pair by `call_id`;
 * - gate responses remove the matching gate;
 * - unknown kinds become a Notice row instead of disappearing.
 */
class SessionReducer(private val maxToolOutput: Int = DEFAULT_TOOL_OUTPUT_LIMIT) {

  private fun imageOmissionText(payload: JsonObject): String {
    val detail = payload["input_image_omission"] as? JsonObject
    val omitted = detail?.nonNegativeInteger("omitted")
    val total = detail?.nonNegativeInteger("total")
    return when {
      omitted == null || total == null || omitted !in 1L..total ->
        sessionLocalized(
          "Some images did not fit. Send fewer at once.",
          "Faute de place, certaines images n’ont pas été transmises. Envoyez-en moins à la fois.",
        )
      total == 1L ->
        sessionLocalized(
          "This image did not fit. Try a model with a larger context window.",
          "Cette image n’a pas tenu dans le contexte. Essayez un modèle avec un contexte plus large.",
        )
      omitted == total ->
        sessionLocalized(
          "None of the $total images were sent. Send them separately.",
          "Aucune des $total images n’a été envoyée. Envoyez-les séparément.",
        )
      omitted == 1L ->
        sessionLocalized(
          "The first of $total images was not sent. Send it separately.",
          "La première image sur $total n’a pas été envoyée. Envoyez-la séparément.",
        )
      else ->
        sessionLocalized(
          "The first $omitted of $total images were not sent. Send them separately.",
          "Les $omitted premières images sur $total n’ont pas été envoyées. Envoyez-les séparément.",
        )
    }
  }

  fun applyAll(state: SessionTranscript, events: List<WireEvent>): SessionTranscript =
    events.fold(state) { current, event -> apply(current, event) }

  /** Start a new socket sequence without resetting the conversation or its journal cursor. */
  fun onReconnect(state: SessionTranscript): SessionTranscript =
    state.copy(
      connectionEpoch = state.connectionEpoch + 1,
      seenEventNs = emptySet(),
      lastEventN = null,
      turnStartEventN = null,
    )

  /** Replay, then live tail, then reconcile the authoritative pending gates. */
  fun applySnapshot(state: SessionTranscript, snapshot: SessionSnapshot): SessionTranscript {
    // A full attach can overlap already rendered live turns. Their socket IDs
    // differ from the replay IDs, so replaying the prefix would reopen them.
    val through = state.throughJournalN
    if (snapshot.session.lastEventN < through) {
      // Older peers can omit last_event_n (parsed as zero) and position fields.
      val newest = listOfNotNull(
        snapshot.session.lastEventN.takeIf { it > 0L },
        snapshot.replay.mapNotNull { it.journalN }.maxOrNull(),
        snapshot.liveTail.mapNotNull { it.journalN }.maxOrNull(),
      ).maxOrNull()
      if (newest != null && newest < through) return state
    }
    val activeQueue = activeQueueItems(snapshot.queue)
    var next =
      state.copy(
        running = snapshot.session.running,
        model = snapshot.session.model.ifBlank { state.model },
        cwd = snapshot.session.cwd.ifBlank { state.cwd },
        title = snapshot.session.title.ifBlank { state.title },
        plan = snapshot.plan,
        reasoning = snapshot.reasoning ?: state.reasoning,
        permissions = snapshot.permissions ?: state.permissions,
        context = snapshot.context ?: state.context,
        queuedItems = activeQueue,
        queuedCount = activeQueue.size,
      )
    for (event in snapshot.replay) {
      if (event.journalN == null || event.journalN > through) next = apply(next, event)
    }
    if (snapshot.liveTail.isNotEmpty()) next = applyLiveTail(next, snapshot)
    val turn = next.turnOrigin?.turnId ?: next.providerAttempt?.turnId
    val retry = snapshot.activeRetry?.takeIf {
      snapshot.session.running && next.running && !next.turnTerminal &&
        !turn.isNullOrBlank() && it.str("turn_id") == turn
    }
    next = next.copy(
      providerRetry = retry?.let(ProviderRetry::parse),
      provider = snapshot.provider ?: next.provider,
      // Replayed model rows carry no facts, so the snapshot has the last word.
      reasoning = snapshot.reasoning ?: next.reasoning,
      composerInputs = snapshot.composerInputs ?: snapshot.reasoning?.composerInputs,
      cwd =
        if (snapshot.session.managedSpace || next.cwd?.let(::isManagedConversationPath) == true) {
          null
        } else {
          next.cwd
        },
    )
    if (next.providerRetry != null) {
      next = offerToStopRetries(clearStreamError(next), turn)
    }
    next = syncGates(next, snapshot.pendingGates)
    if (snapshot.recoveryRequired) {
      next = addNotice(
        next,
        id = "notice:recovery:${snapshot.session.sessionId}",
        text =
          sessionLocalized(
            "This conversation needs recovery. Some history may be missing.",
            "Cette conversation doit être récupérée. Une partie de l’historique peut manquer.",
          ),
        error = true,
      )
    }
    return if (next.running) next else endWork(next).copy(providerRetry = null)
  }

  private fun applyLiveTail(state: SessionTranscript, snapshot: SessionSnapshot): SessionTranscript {
    // The spool covers the whole open turn. Earlier iterations already have
    // durable assistant rows. A coalesced final delta may include bytes the
    // socket delivered separately, so compare only at the same stream offset.
    val committed = snapshot.replay.lastOrNull { it.event == "assistant" }?.journalN ?: -1L
    val attempt = state.providerAttempt
    val lastTool = snapshot.liveTail.indexOfLast { it.event == "tool" }
    val active =
      state.items.lastOrNull { it is TranscriptItem.Assistant && it.id == state.assistantId && it.streaming }
        as? TranscriptItem.Assistant
    var offset = 0
    var next = state
    for ((index, frame) in snapshot.liveTail.withIndex()) {
      var event = frame
      if (frame.event == "text" && frame.journalN != null) {
        if (frame.journalN <= committed) continue
        // Older daemons may also replay chunks from a failed attempt.
        if (
          attempt != null && frame.turnId == attempt.turnId && frame.session == attempt.session &&
            frame.journalN <= attempt.contextN
        ) continue
        if (index > lastTool && active?.turnId != null && frame.turnId == active.turnId) {
          val text = frame.text.orEmpty()
          val overlap = minOf(text.length, active.text.length - offset)
          // A separate equal delta can be deliberate repetition. Trim only a
          // strict extension of the current segment. IDs handle equal copies.
          if (overlap > 0 && text.length > overlap && active.text.regionMatches(offset, text, 0, overlap)) {
            val payload = frame.payload + ("text" to JsonPrimitive(text.drop(overlap)))
            event = frame.copy(payload = JsonObject(payload))
          }
          offset += text.length
        }
      }
      next = apply(next, event)
    }
    return next
  }

  fun apply(state: SessionTranscript, event: WireEvent): SessionTranscript {
    val kind = event.event.trim()
    if (kind.isEmpty()) return state
    if (
      kind == "assistant_committed" && !event.turnId.isNullOrBlank() &&
        state.latestTurnId != null && event.turnId != state.latestTurnId
    ) return state
    // Bind to the accepted turn before the first provider response. An old
    // request must not take the live sequence or change the turn that owns
    // the next image notice or streamed reply.
    if (kind == "provider_retry" && (!state.running || state.turnTerminal || event.turnId.isNullOrBlank())) return state
    if (kind == "provider_request" || kind == "provider_done" || kind == "provider_retry" || kind == "assistant_committed") {
      val origin = state.turnOrigin
      val session = origin?.session ?: state.providerAttempt?.session
      val turn = origin?.turnId ?: state.providerAttempt?.turnId
      if (session != null && event.session.isNotBlank() && session != event.session) return state
      if (turn != null && !event.turnId.isNullOrBlank() && turn != event.turnId) return state
    }

    val identity = identityOf(event, state.connectionEpoch)
    val liveN = event.liveN
    val boundary = state.turnStartEventN
    if (
      liveN != null &&
        boundary != null &&
        liveN < boundary &&
        kind in TURN_SCOPED_KINDS
    ) {
      // A delayed live frame from an older turn. Replay rows carry journal
      // positions only and are exempt, exactly like the reference client.
      return state
    }

    if (identity != null && identity in state.seenIdentities) return state
    // A grouped journal copy can still hold fragments the socket never delivered.
    if (liveN != null && !event.isThinkingSpool && liveN in state.seenEventNs) return state
    if (event.journalN != null && event.journalN in state.seenJournalNs) return state

    var next =
      state.copy(
        seenIdentities = if (identity == null) state.seenIdentities else state.seenIdentities + identity,
        seenEventNs = if (liveN == null) state.seenEventNs else state.seenEventNs + liveN,
        seenJournalNs =
          if (event.journalN == null) state.seenJournalNs else state.seenJournalNs + event.journalN,
        lastEventN = maxOf(state.lastEventN ?: 0L, liveN ?: 0L).takeIf { it > 0L },
        lastJournalN = maxOf(state.lastJournalN ?: 0L, event.journalN ?: 0L).takeIf { it > 0L },
        firstJournalN =
          event.journalN?.let { n -> minOf(state.firstJournalN ?: n, n) }
            ?: state.firstJournalN,
        latestTurnId = event.turnId?.takeIf { it.isNotBlank() } ?: state.latestTurnId,
      )

    next =
      when (kind) {
        "user", "user_accepted" -> applyUser(next, event, identity)
        "assistant_delta", "text" -> applyAssistantDelta(next, event, identity)
        "assistant", "assistant_committed" -> applyAssistant(next, event, identity)
        "thinking", "thinking_delta" -> applyThinking(next, event, identity)
        "tool_call", "action", "tool" -> applyToolCall(next, event, identity)
        "tool_result", "result" -> applyToolResult(next, event, identity)
        "approve_request" -> applyGate(next, event, GateKind.Approval)
        "ask_request" -> applyGate(next, event, GateKind.Ask)
        "approve_response", "ask_response" -> resolveGate(next, event, identity)
        "turn_start" -> applyTurnStart(next, event)
        "turn_end", "turn_suspend" -> applyTurnEnd(next, event)
        "phase" -> applyPhase(next, event, identity)
        "error" -> applyError(next, event, identity)
        "provider_retry" -> ProviderRetry.parse(event.payload)?.let {
          offerToStopRetries(clearStreamError(next), event.turnId).copy(providerRetry = it)
        } ?: state
        "meta" -> applyMeta(next, event)
        "todo" -> applyTodo(next, event)
        "note" -> applyNote(next, event, identity)
        "compact" -> applyCompact(next, event, identity)
        "reasoning" ->
          parseReasoningState(event.payload)?.let {
            next.copy(reasoning = it, composerInputs = it.composerInputs ?: next.composerInputs)
          } ?: next
        "permissions" ->
          parsePermissionsState(event.payload)?.let { next.copy(permissions = it) } ?: next
        "provider_done", "provider_request" -> {
          val updated =
            parseContextUsageState(event.payload)?.let { parsed ->
              next.copy(context = mergeContextUsage(next.context, parsed))
            } ?: next
          val tracked = applyProviderAttempt(updated, event)
          if (kind == "provider_request") applyImageOmission(tracked, event) else tracked
        }
        "subagent_spawn" -> applySubagentSpawn(next, event)
        "subagent_progress" -> applySubagentProgress(next, event)
        "subagent_finish", "subagent_terminal" -> applySubagentFinish(next, event)
        "subagent_message" -> applySubagentMessage(next, event, identity)
        "queue_state",
        "queue_added",
        "queue_updated",
        "queue_injected",
        "queue_cancelled" -> applyQueue(next, event)
        "resync_required" ->
          syntheticNotice(
            next,
            identity = identity,
            prefix = "resync",
            text =
              sessionLocalized(
                "Some live messages were lost. Reconnect to load them again.",
                "Des messages en direct ont été perdus. Reconnectez-vous pour les recharger.",
              ),
            error = true,
          )
        in SILENT_KINDS -> next
        else -> {
          // Unknown engine kinds are protocol diagnostics, not transcript
          // content. Keep the last few for settings/diagnostics and never
          // paint raw internals into the conversation.
          val entry = "unrecognized daemon event: $kind"
          next.copy(diagnostics = (next.diagnostics + entry).takeLast(50))
        }
      }
    if (next.providerRetry != null && endsRetry(kind, event)) next = next.copy(providerRetry = null)
    return if (endsThinking(kind, event)) endThinking(next, event) else next
  }

  // A sign that the wait is over. An error that Kepik retries comes before the wait ends.
  private fun endsRetry(kind: String, event: WireEvent): Boolean =
    when (kind) {
      "provider_retry" -> false
      "error" -> event.payload.bool("terminal") != false
      "provider_cancelled" -> true
      else -> kind in TURN_SCOPED_KINDS
    }

  // There is no end frame for reasoning. Tool calls, user rows and turn
  // boundaries end it through sealStreaming.
  private fun endsThinking(kind: String, event: WireEvent): Boolean =
    when (kind) {
      "text", "assistant", "assistant_delta", "assistant_committed" -> !event.text.isNullOrEmpty()
      "provider_request", "provider_done", "provider_retry", "provider_error", "provider_cancelled", "error" -> true
      else -> false
    }

  /** Nothing goes on after the turn. A later final report still replaces the status. */
  fun endWork(state: SessionTranscript): SessionTranscript {
    val ended = endThinking(state)
    fun atWork(status: String) = classifyToolStatus(status) == ToolOutcome.Running
    return ended.copy(
      subagents = ended.subagents.map { if (atWork(it.status)) it.copy(status = "interrupted") else it },
      items =
        ended.items.mapNotNull {
          when {
            it is TranscriptItem.Tool && atWork(it.status) -> it.copy(status = "interrupted before receipt")
            it is TranscriptItem.Notice && it.id == STREAM_ERROR -> null
            else -> settledRetry(it)
          }
        },
    )
  }

  /** The engine sends this note once per turn. Each later wait reuses it. */
  private fun offerToStopRetries(state: SessionTranscript, turn: String?): SessionTranscript {
    val index = state.items.indexOfLast { it is TranscriptItem.Notice && it.id == "notice:slow-service:$turn" }
    if (index < 0) return state
    val note = state.items[index] as TranscriptItem.Notice
    return state.copy(items = state.items.toMutableList().apply { set(index, note.copy(text = retryAction())) })
  }

  /** The advice to stop only makes sense while a wait is running. */
  private fun settledRetry(item: TranscriptItem): TranscriptItem =
    if (item is TranscriptItem.Notice && item.id.startsWith("notice:slow-service:") && item.text == retryAction()) {
      item.copy(text = retryHistory())
    } else item

  /** Marks reasoning as over, except what [cause] says belongs to another request. */
  fun endThinking(state: SessionTranscript, cause: WireEvent? = null): SessionTranscript {
    if (state.items.none { it is TranscriptItem.Thinking && it.live }) return state
    val causeId = cause?.payload?.str("request_id", "response_id")?.takeIf { it.isNotBlank() }
    val starts = cause?.event == "provider_request"
    return state.copy(
      items =
        state.items.map { item ->
          if (item !is TranscriptItem.Thinking || !item.live) return@map item
          val known = causeId != null && item.responseId != null
          val ends = !known || (causeId == item.responseId) != starts
          if (ends) item.copy(live = false) else item
        }
    )
  }

  fun addNotice(
    state: SessionTranscript,
    id: String,
    text: String,
    error: Boolean,
    detail: String? = null,
  ): SessionTranscript {
    if (state.items.any { it is TranscriptItem.Notice && it.id == id }) return state
    return state.copy(items = state.items + TranscriptItem.Notice(id, text, error, detail))
  }

  /** Remove a gate locally after the daemon accepted our decision. */
  fun removeGate(
    state: SessionTranscript,
    kind: GateKind,
    gateId: String,
  ): SessionTranscript =
    state.copy(
      items =
        state.items.filterNot {
          it is TranscriptItem.Gate && it.gate.kind == kind && it.gate.gateId == gateId
        }
    )

  // -------------------------------------------------------------------------
  // Event handlers
  // -------------------------------------------------------------------------

  private fun applyUser(
    state: SessionTranscript,
    event: WireEvent,
    identity: String?,
  ): SessionTranscript {
    val attachments = parseAttachmentList(event.payload["attachments"])
    val text =
      event.text ?: if (attachments.isNotEmpty()) "" else return state.copy(pendingImageInput = null)
    val (key, sequence) = if (identity == null) synthetic(state) else identity to state.syntheticSeq
    return state.copy(
      items = sealStreaming(state).items + TranscriptItem.User("user:$key", text, event.turnId, attachments),
      // Steering separates two answers of one turn. The next one needs its own bubble.
      assistantId = null,
      sealedAssistantId = null,
      turnOrigin = if (state.turnTerminal) null else state.turnOrigin ?: event.turnOrigin(),
      syntheticSeq = sequence,
      pendingImageInput =
        if (state.turnTerminal) null else pendingImageInput(event, state.pendingImageInput),
    )
  }

  private fun pendingImageInput(event: WireEvent, previous: PendingImageInput?): PendingImageInput? {
    if (event.session.isBlank() || event.turnId.isNullOrBlank()) return null
    val n = event.payload.nonNegativeInteger("journal_n") ?: event.payload.nonNegativeInteger("accepted_event_n")
      ?: return null
    val queued = event.payload["steer_qid"] as? JsonPrimitive
    if (
      event.payload["steer"] == JsonPrimitive(true) && queued?.isString == true &&
        queued.content.isNotBlank() && !event.text.isNullOrBlank() &&
        event.payload["has_media"] != JsonPrimitive(true) && "attachments" !in event.payload
    ) {
      return previous
        ?.takeIf { it.session == event.session && it.turnId == event.turnId && n > it.latestN }
        ?.copy(latestN = n)
    }
    val attachments = event.payload["attachments"] as? JsonArray ?: return null
    // Unlike a preview, this notice needs an explicit image flag from the daemon.
    val hasImage = attachments.any {
      it is JsonObject && it["is_image"] == JsonPrimitive(true) && !it.str("name").isNullOrBlank()
    }
    return if (hasImage) PendingImageInput(event.session, event.turnId, n) else null
  }

  private fun applyImageOmission(state: SessionTranscript, event: WireEvent): SessionTranscript {
    val input = state.pendingImageInput ?: return state
    if (event.session != input.session || event.turnId != input.turnId) return state
    val liveN = event.liveN
    if (liveN != null && liveN < (state.turnStartEventN ?: 0L)) return state
    val requestId = event.payload["request_id"] as? JsonPrimitive
    if (requestId?.isString != true || requestId.content.isBlank()) return state
    val requestN =
      event.payload.nonNegativeInteger("context_n") ?: event.payload.nonNegativeInteger("journal_n") ?: return state
    if (requestN <= input.latestN) return state

    // The marker names a durable user row, not an image count. A retry cannot
    // retroactively change what the first request received.
    val consumed = state.copy(pendingImageInput = null)
    if (event.payload.nonNegativeInteger("omitted_input_media_n") != input.journalN) return consumed
    val source = "${input.session}:${input.journalN}"
    val id = "notice:image-omission:$source"
    val at = consumed.items.indexOfLast { it is TranscriptItem.User && it.id == "user:journal:$source" }
    if (at < 0 || consumed.items.any { it is TranscriptItem.Notice && it.id == id }) return consumed
    // Keep the notice beside the photo, even if a correction arrived first.
    val items = consumed.items.toMutableList()
    items.add(at + 1, TranscriptItem.Notice(id, imageOmissionText(event.payload), error = false))
    return consumed.copy(items = items)
  }

  private fun JsonObject.nonNegativeInteger(key: String): Long? =
    (this[key] as? JsonPrimitive)?.takeUnless { it.isString }?.content?.toLongOrNull()?.takeIf { it >= 0 }

  private fun applyProviderAttempt(state: SessionTranscript, event: WireEvent): SessionTranscript {
    val turn = event.turnId?.takeIf { it.isNotBlank() } ?: return state
    if (state.turnTerminal || event.session.isBlank()) return state
    val id = (event.payload["request_id"] as? JsonPrimitive)
      ?.takeIf { it.isString && it.content.isNotBlank() }?.content ?: return state
    val previous = state.providerAttempt
    val contextN = event.payload.nonNegativeInteger("context_n")
    if (event.event == "provider_done") {
      if (previous == null || id != previous.requestId || contextN != previous.contextN) return state
      return state.copy(providerAttempt = previous.copy(completed = true))
    }

    val n = contextN ?: event.payload.nonNegativeInteger("journal_n") ?: return state
    if (n <= (state.turnStartJournalN ?: -1L)) return state
    if (event.liveN != null && event.liveN != state.lastEventN) return state
    if (previous != null && (n <= previous.contextN || id == previous.requestId)) return state
    // Transport failures can omit both retry and error frames. A new request
    // replaces only the unfinished draft started by its direct predecessor.
    val next = if (previous?.draftId != null && previous.draftId == state.assistantId) {
      closeDraft(state, turn, discard = !previous.completed)
    } else state
    // A finished reply belongs to an earlier request, even without a steer or tool between.
    val open = next.items.any { it is TranscriptItem.Assistant && it.id == next.assistantId && it.streaming }
    val settled = clearStreamError(next)
    return settled.copy(
      items = settled.items.map(::settledRetry),
      assistantId = next.assistantId.takeIf { open },
      providerAttempt = ProviderAttempt(event.session, turn, id, n),
      // Only a new, accepted request ends the wait. Late frames can name an older attempt.
      providerRetry = null,
    )
  }

  private fun closeDraft(state: SessionTranscript, turn: String, discard: Boolean): SessionTranscript {
    val index = state.items.indexOfLast {
      it is TranscriptItem.Assistant && it.id == state.assistantId && it.streaming && it.turnId == turn
    }
    if (index < 0) return state
    val items = state.items.toMutableList()
    if (discard) items.removeAt(index)
    else items[index] = (items[index] as TranscriptItem.Assistant).copy(streaming = false)
    return state.copy(items = items, assistantId = null)
  }

  private fun applyAssistantDelta(
    state: SessionTranscript,
    event: WireEvent,
    identity: String?,
  ): SessionTranscript {
    if (state.turnTerminal) return state
    val delta = event.text ?: return state
    if (delta.isEmpty()) return state
    // A replayed answer is already durable. A later speculative delta
    // must not reopen that row and make it eligible for removal on retry.
    val index = state.assistantId?.let { id ->
      state.items.indexOfLast { it is TranscriptItem.Assistant && it.id == id && it.streaming }
    } ?: -1
    if (index >= 0) {
      val existing = state.items[index] as TranscriptItem.Assistant
      val items = state.items.toMutableList()
      items[index] =
        existing.copy(
          text = existing.text + delta,
          streaming = true,
          turnId = event.turnId ?: existing.turnId,
        )
      return state.copy(items = items, running = true)
    }
    val (generated, sequence) = synthetic(state)
    val id = "assistant:${identity ?: generated}"
    val attempt = state.providerAttempt
    return state.copy(
      items = state.items + TranscriptItem.Assistant(id, delta, streaming = true, turnId = event.turnId),
      assistantId = id,
      providerAttempt =
        if (attempt != null && attempt.session == event.session && attempt.turnId == event.turnId) {
          attempt.copy(draftId = id)
        } else attempt,
      sealedAssistantId = null,
      running = true,
      syntheticSeq = sequence,
    )
  }

  private fun applyAssistant(
    state: SessionTranscript,
    event: WireEvent,
    identity: String?,
  ): SessionTranscript {
    val durable = event.event == "assistant" && event.journalN != null && !event.turnId.isNullOrBlank()
    if (state.turnTerminal && (!durable || event.turnId != state.latestClosedTurnId)) return state
    val text =
      if (event.event == "assistant_committed") {
        (event.payload["text"] as? JsonPrimitive)?.takeIf { it.isString }?.content
      } else event.text
    if (text == null) return state
    if (text.isBlank()) {
      // A retry can finish with no prose and no retry notification. Only
      // an explicit live empty commit may retract the matching draft.
      if (
        event.event != "assistant_committed" || text.isNotEmpty() || event.journalN != null ||
          event.liveN == null || event.liveN != state.lastEventN || event.turnId.isNullOrBlank()
      ) return state
      return closeDraft(state, event.turnId, discard = true)
    }
    if (event.event == "assistant_committed" && event.journalN == null && !event.turnId.isNullOrBlank()) {
      return commitTurn(state, event.turnId, text, identity)
    }
    if (durable) reconcileToolProse(state, event, text)?.let { return it }
    val currentId =
      if (state.turnTerminal) {
        // A later durable correction can replace the final live reply, but
        // cannot create an extra bubble or overwrite prose before a receipt.
        if (!(event.payload["tool_calls"] as? JsonArray).isNullOrEmpty()) return state
        val last = state.items.lastOrNull {
          it is TranscriptItem.Assistant || it is TranscriptItem.Tool || it is TranscriptItem.User
        }
        if (last !is TranscriptItem.Assistant || last.turnId != event.turnId) return state
        last.id
      } else {
        state.assistantId
      }
    var index = currentId?.let { id -> state.items.indexOfLast { it is TranscriptItem.Assistant && it.id == id } } ?: -1
    if (index < 0) {
      // A commit that arrives after a tool card still belongs to the bubble
      // that tool sealed when it is the same prose (or an extension of it).
      val sealedId = state.sealedAssistantId
      if (sealedId != null) {
        val sealedIndex = state.items.indexOfLast { it is TranscriptItem.Assistant && it.id == sealedId }
        if (sealedIndex >= 0) {
          val sealedItem = state.items[sealedIndex] as TranscriptItem.Assistant
          if (text == sealedItem.text || text.startsWith(sealedItem.text)) {
            index = sealedIndex
          }
        }
      }
    }
    if (index >= 0) {
      val existing = state.items[index] as TranscriptItem.Assistant
      val items = state.items.toMutableList()
      items[index] =
        existing.copy(
          text = text,
          streaming = false,
          turnId = event.turnId ?: existing.turnId,
        )
      return state.copy(
        items = items,
        sealedAssistantId = null,
      )
    }
    return appendAssistant(state, event.turnId, text, identity)
  }

  private fun appendAssistant(
    state: SessionTranscript,
    turnId: String?,
    text: String,
    identity: String?,
  ): SessionTranscript {
    val (generated, sequence) = synthetic(state)
    val id = "assistant:${identity ?: generated}"
    return state.copy(
      items = state.items + TranscriptItem.Assistant(id, text, streaming = false, turnId = turnId),
      assistantId = id,
      sealedAssistantId = null,
      syntheticSeq = sequence,
    )
  }

  // The live commit spans the whole turn. Consume each matching segment once,
  // then replace the streaming or corrected suffix without moving receipts.
  private fun commitTurn(
    state: SessionTranscript,
    turnId: String,
    text: String,
    identity: String?,
  ): SessionTranscript {
    var offset = 0
    for ((index, item) in state.items.withIndex()) {
      if (item !is TranscriptItem.Assistant || item.turnId != turnId) continue
      // Replay omits blank segments, but the commit still includes them.
      val at = if (item.id == state.assistantId) -1 else text.indexOf(item.text, offset)
      if (at >= 0 && text.substring(offset, at).isBlank()) {
        offset = at + item.text.length
        continue
      }
      val remaining = text.substring(offset)
      val items = state.items.mapIndexedNotNull { i, row ->
        when {
          i < index || row !is TranscriptItem.Assistant || row.turnId != turnId -> row
          i == index && remaining.isNotEmpty() -> row.copy(text = remaining, streaming = false)
          else -> null
        }
      }
      return state.copy(
        items = items,
        assistantId = item.id.takeIf { remaining.isNotEmpty() },
        sealedAssistantId = null,
      )
    }
    if (text.substring(offset).isBlank()) return state.copy(assistantId = null, sealedAssistantId = null)
    return appendAssistant(state, turnId, text.substring(offset), identity)
  }

  // Reattaching can deliver a batch assistant after a later reply started.
  // Its durable tool ID identifies the earlier bubble even if the texts match.
  private fun reconcileToolProse(
    state: SessionTranscript,
    event: WireEvent,
    text: String,
  ): SessionTranscript? {
    val calls = event.payload["tool_calls"] as? JsonArray ?: return null
    val callId = (calls.firstOrNull() as? JsonObject)?.str("id") ?: return null
    val tool = state.items.indexOfLast { it is TranscriptItem.Tool && it.callId == callId }
    // A summary of the same response can sit between its prose and its call.
    val at = state.items.take(maxOf(tool, 0)).indexOfLast { it !is TranscriptItem.Thinking }
    val previous = state.items.getOrNull(at) as? TranscriptItem.Assistant ?: return null
    if (previous.turnId != event.turnId) return null
    val items = state.items.toMutableList()
    items[at] = previous.copy(text = text, streaming = false)
    return state.copy(
      items = items,
      sealedAssistantId = state.sealedAssistantId?.takeUnless { it == previous.id },
    )
  }

  private fun applyThinking(
    state: SessionTranscript,
    event: WireEvent,
    identity: String?,
  ): SessionTranscript {
    if (state.turnTerminal) return state
    // Anything that is not marked as a summary or as raw reasoning stays hidden.
    val summary =
      when (event.payload["summary"]) {
        JsonPrimitive(true) -> true
        JsonPrimitive(false) -> if (event.payload["reasoning"] == JsonPrimitive("raw")) false else return state
        else -> return state
      }
    val field = event.payload["text"] as? JsonPrimitive ?: return state
    if (!field.isString || field.content.isEmpty()) return state
    val text = field.content
    val elapsed = event.payload.long("elapsed_ms")?.takeIf { it >= 0L }
    event.responseId?.let { return appendThinking(state, event, it, text, summary, elapsed) }
    val currentId = state.thinkingId
    val index =
      currentId?.let { id ->
        state.items.indexOfLast { it is TranscriptItem.Thinking && it.id == id && it.summary == summary }
      } ?: -1
    if (index >= 0) {
      val existing = state.items[index] as TranscriptItem.Thinking
      val merged = if (event.isDelta) existing.text + text else text
      val items = state.items.toMutableList()
      items[index] =
        existing.copy(
          text = merged,
          elapsedMs = longest(existing.elapsedMs, elapsed),
          live = existing.live || index == state.items.lastIndex,
        )
      return state.copy(items = items)
    }
    val (generated, sequence) = synthetic(state)
    val id = "thinking:${identity ?: generated}"
    val ended = endThinking(state)
    return ended.copy(
      items = ended.items + TranscriptItem.Thinking(id, text, summary, elapsed, live = true),
      thinkingId = id,
      syntheticSeq = sequence,
    )
  }

  private fun longest(a: Long?, b: Long?): Long? = if (a == null || b == null) a ?: b else maxOf(a, b)

  // The socket sends single fragments. The journal groups the same fragments, so
  // a disconnect can fall inside a group whose first part is already on screen.
  private fun appendThinking(
    state: SessionTranscript,
    event: WireEvent,
    responseId: String,
    text: String,
    summary: Boolean,
    elapsed: Long?,
  ): SessionTranscript {
    // One response can carry both kinds. They never share a row.
    val key = if (summary) "summary:$responseId" else "raw:$responseId"
    val id = "thinking:${event.session}:$key"
    val index = state.items.indexOfLast { it is TranscriptItem.Thinking && it.id == id }
    val existing = state.items.getOrNull(index) as? TranscriptItem.Thinking
    val current = existing?.text.orEmpty()
    val spool = state.thinkingSpools[key] ?: ThinkingSpool()
    var spools = state.thinkingSpools
    val merged =
      if (event.journalN == null) {
        if ((event.eventN ?: Long.MAX_VALUE) <= spool.throughN) return state
        current + text
      } else {
        spools = spools +
          (key to ThinkingSpool(spool.confirmed + text.length, maxOf(spool.throughN, event.eventN ?: -1L)))
        // Rows arrive in order and are complete, so they also repair a lost fragment.
        if (current.startsWith(text, spool.confirmed)) current else current.take(spool.confirmed) + text
      }
    // An old row must not light up again, nor reasoning above text that already started.
    val newest = event.journalN == null || event.journalN >= (state.lastJournalN ?: 0L)
    val item =
      TranscriptItem.Thinking(
        id = id,
        text = merged,
        summary = summary,
        elapsedMs = longest(existing?.elapsedMs, elapsed),
        live = existing?.live == true || (newest && (index < 0 || index == state.items.lastIndex)),
        responseId = responseId,
      )
    val items =
      state.items.mapTo(ArrayList(state.items.size + 1)) { row ->
        if (row is TranscriptItem.Thinking && row.live && row.responseId != responseId && item.live) {
          row.copy(live = false)
        } else {
          row
        }
      }
    if (index < 0) items += item else items[index] = item
    return state.copy(items = items, thinkingSpools = spools)
  }

  private fun applyToolCall(
    state: SessionTranscript,
    event: WireEvent,
    identity: String?,
  ): SessionTranscript {
    val callId = event.callId?.takeIf { it.isNotBlank() }
    if (callId == null) {
      return syntheticNotice(
        state,
        identity = identity,
        prefix = "tool-call",
        text = sessionLocalized("A tool call could not be read.", "Un appel d’outil n’a pas pu être lu."),
        error = false,
      )
    }
    val name = event.toolName?.takeIf { it.isNotBlank() } ?: "tool"
    val target = extractToolTarget(name, event.payload, state.subagents)
    val existingIndex = state.items.indexOfLast { it is TranscriptItem.Tool && it.callId == callId }
    if (existingIndex >= 0) {
      // Replaying the same call must not seal a later stream or reopen a receipt.
      val existing = state.items[existingIndex] as TranscriptItem.Tool
      val items = state.items.toMutableList()
      items[existingIndex] = existing.copy(name = name, target = target ?: existing.target)
      return state.copy(items = items)
    }
    // A tool call seals streaming prose so post-tool text opens a new bubble
    // below the card instead of appending above it. The sealed bubble stays
    // eligible for a matching authoritative commit.
    val sealed =
      sealStreaming(state).copy(
        assistantId = null,
        sealedAssistantId = state.assistantId?.takeIf { state.streaming } ?: state.sealedAssistantId,
      )
    return sealed.copy(
      items =
        sealed.items +
          TranscriptItem.Tool(
            id = "tool:$callId",
            callId = callId,
            name = name,
            target = target,
            status = "running",
            output = null,
          ),
    )
  }

  private fun applyToolResult(
    state: SessionTranscript,
    event: WireEvent,
    identity: String?,
  ): SessionTranscript {
    val callId = event.callId?.takeIf { it.isNotBlank() }
    if (callId == null) {
      return syntheticNotice(
        state,
        identity = identity,
        prefix = "tool-result",
        text = sessionLocalized("A tool result could not be read.", "Un résultat d’outil n’a pas pu être lu."),
        error = false,
      )
    }
    val index = state.items.indexOfLast { it is TranscriptItem.Tool && it.callId == callId }
    if (index < 0) {
      return addNotice(
        state,
        id = "notice:unpaired:$callId",
        text = sessionLocalized("Unpaired tool result.", "Résultat d’outil sans appel correspondant."),
        error = false,
      )
    }
    val existing = state.items[index] as TranscriptItem.Tool
    val meta = event.payload["meta"] as? JsonObject
    if (meta?.bool("launched") == true) {
      // The receipt only says that the agent started.
      val handle = meta.str("subagent_handle").orEmpty()
      val agent = state.subagents.firstOrNull { it.handle == handle }
      val items = state.items.toMutableList()
      items[index] =
        existing.copy(
          target = agent?.name ?: existing.target ?: handle,
          status = agent?.status ?: "running",
          output = listOfNotNull(handle, meta.str("child_session_id")).joinToString("\n"),
          agent = handle,
        )
      return state.copy(items = items)
    }
    val sourceStatus = event.status?.takeIf { it.isNotBlank() } ?: "unknown outcome"
    val executed = event.payload.bool("executed")
    val candidate =
      if (
        executed == false &&
          classifyToolStatus(sourceStatus) != ToolOutcome.Refused &&
          sourceStatus !in setOf("slate", "cached")
      ) {
        "not executed"
      } else {
        sourceStatus
      }
    // A confirmed refusal keeps the daemon's own word even if a later neutral
    // frame for the same call arrives in the same turn.
    val status =
      if (
        classifyToolStatus(existing.status) == ToolOutcome.Refused &&
          classifyToolStatus(candidate) != ToolOutcome.Refused
      ) {
        existing.status
      } else {
        candidate
      }
    val refusedCalls =
      if (classifyToolStatus(status) == ToolOutcome.Refused) state.refusedCalls + callId
      else state.refusedCalls
    val raw = event.text.orEmpty()
    val text = if (existing.name == "wait_agent") readableReports(raw, state.subagents) else raw
    val (bounded, truncated) = boundToolOutput(text)
    val output = bounded.ifEmpty { null }
    val items = state.items.toMutableList()
    items[index] = existing.copy(status = status, output = output)
    var next = state.copy(items = items, refusedCalls = refusedCalls)
    if (truncated) {
      next =
        addNotice(
          next,
          id = "notice:tool-truncated:$callId",
          text =
            sessionLocalized(
              "Tool output truncated to $maxToolOutput characters.",
              "Sortie d’outil réduite à $maxToolOutput caractères.",
            ),
          error = false,
        )
    }
    return next
  }

  private fun applyGate(
    state: SessionTranscript,
    event: WireEvent,
    kind: GateKind,
  ): SessionTranscript {
    var next = state
    val gateId =
      event.payload.str("gate_id", "approval_id", "ask_id", "id")
        ?: run {
          val (generated, sequence) = synthetic(next)
          next = next.copy(syntheticSeq = sequence)
          generated
        }
    val description =
      if (kind == GateKind.Ask) {
        event.payload.str("description", "question") ?: sessionLocalized("Answer required", "Réponse attendue")
      } else {
        event.payload.str("description", "desc") ?: sessionLocalized("Approval required", "Autorisation requise")
      }
    val options =
      if (kind == GateKind.Ask) {
        (event.payload["options"] as? JsonArray)?.mapNotNull { element ->
          when (element) {
            is JsonNull -> null
            is JsonPrimitive -> element.content
            is JsonObject -> element.str("label", "value", "text", "id")
            else -> null
          }
        }.orEmpty()
      } else {
        emptyList()
      }
    val gate =
      PendingGate(
        gateId = gateId,
        sessionId = event.session.ifBlank { event.payload.str("session_id") ?: "" },
        kind = kind,
        description = description,
        preview =
          event.payload.str("preview", "diff")?.takeIf { it.isNotBlank() },
        options = options,
        multiple = event.payload.bool("multiple") ?: false,
        scopeKey = event.payload.str("scope_key"),
        scopeLabel = event.payload.str("scope_label"),
      )
    return upsertGate(next, gate)
  }

  private fun resolveGate(
    state: SessionTranscript,
    event: WireEvent,
    identity: String?,
  ): SessionTranscript {
    val gateId = event.payload.str("gate_id", "approval_id", "ask_id", "id")
    if (gateId == null) {
      return syntheticNotice(
        state,
        identity = identity,
        prefix = "gate-response",
        text = sessionLocalized("An answer to a request could not be read.", "Une réponse à une demande n’a pas pu être lue."),
        error = false,
      )
    }
    val kind = if (event.event == "ask_response") GateKind.Ask else GateKind.Approval
    return removeGate(state, kind, gateId)
  }

  private fun applyTurnStart(state: SessionTranscript, event: WireEvent): SessionTranscript {
    val sealed = endWork(sealStreaming(state))
    return sealed.copy(
      running = true,
      phase = null,
      stopReason = null,
      assistantId = null,
      thinkingId = null,
      thinkingSpools = emptyMap(),
      liveNotes = emptySet(),
      sealedAssistantId = null,
      refusedCalls = emptySet(),
      turnTerminal = false,
      turnOrigin = event.turnOrigin(),
      providerAttempt = null,
      canResumeTurn = false,
      reportableError = false,
      pendingImageInput =
        state.pendingImageInput?.takeIf { it.session == event.session && it.turnId == event.turnId },
      turnStartEventN =
        maxOf(sealed.turnStartEventN ?: 0L, event.liveN ?: 0L).takeIf { it > 0L },
      turnStartJournalN = event.journalN ?: event.payload.nonNegativeInteger("context_boundary_n"),
    )
  }

  private fun applyTurnEnd(state: SessionTranscript, event: WireEvent): SessionTranscript {
    val ended = endWork(sealStreaming(state))
    val stopReason = event.stopReason ?: event.payload.str("stop_reason", "status", "reason")
    val normalizedStop = stopReason?.trim()?.lowercase()
    val closedTurnId = event.turnId?.takeIf { it.isNotBlank() } ?: state.latestTurnId
    val resumable = normalizedStop in RESUMABLE_STOP_REASONS
    val reportable = normalizedStop in REPORTABLE_STOP_REASONS
    return ended.copy(
      items = ended.items.filterNot { it is TranscriptItem.Gate },
      running = false,
      stopReason = stopReason,
      assistantId = null,
      thinkingId = null,
      sealedAssistantId = null,
      turnTerminal = true,
      turnOrigin = null,
      pendingImageInput = null,
      providerAttempt = null,
      latestClosedTurnId = closedTurnId ?: state.latestClosedTurnId,
      canResumeTurn = resumable,
      reportableError = state.reportableError || reportable,
    )
  }

  private fun applyPhase(
    state: SessionTranscript,
    event: WireEvent,
    identity: String?,
  ): SessionTranscript {
    val phase = event.phase ?: event.payload.str("phase") ?: return state
    return when (phase) {
      "starting", "finalizing" -> state.copy(running = true, phase = phase)
      "streaming" -> state.copy(running = true, phase = phase)
      else ->
        syntheticNotice(
          state,
          identity = identity,
          prefix = "phase",
          text = sessionLocalized("Unsupported daemon phase: $phase", "Étape du démon inconnue : $phase"),
          error = false,
        )
    }
  }

  private fun clearStreamError(state: SessionTranscript): SessionTranscript {
    val index = state.items.indexOfLast { it is TranscriptItem.Notice && it.id == STREAM_ERROR }
    if (index < 0) return state
    return state.copy(items = state.items.toMutableList().apply { removeAt(index) })
  }

  private fun applyError(
    state: SessionTranscript,
    event: WireEvent,
    identity: String?,
  ): SessionTranscript {
    val words = errorWords(event.payload, event.text)
    if (event.payload.bool("terminal") == false) {
      // One provisional notice per open turn, until a retry or the final error.
      if (state.providerRetry != null || state.turnTerminal) return state
      return addNotice(clearStreamError(state), STREAM_ERROR, words.text, error = false, detail = words.detail)
    }
    val next =
      syntheticNotice(
        state,
        identity = identity,
        prefix = "error",
        text = words.text,
        error = true,
        detail = words.detail,
      )
    val closedTurnId = event.turnId?.takeIf { it.isNotBlank() } ?: next.latestTurnId
    return endWork(sealStreaming(next)).copy(
      running = false,
      assistantId = null,
      thinkingId = null,
      sealedAssistantId = null,
      turnTerminal = true,
      latestClosedTurnId = closedTurnId ?: next.latestClosedTurnId,
      reportableError = true,
    )
  }

  private fun applyMeta(state: SessionTranscript, event: WireEvent): SessionTranscript {
    val model = event.payload.str("model")?.takeIf { it.isNotBlank() }
    val provider = event.payload.str("connection", "provider", "custom_provider_id")
    val switched =
      (model != null && model != state.model) ||
        (provider != null && provider != state.provider.orEmpty())
    val rawCwd = event.payload.str("cwd")?.takeIf { it.isNotBlank() }
    val isManaged =
      event.payload.bool("managed_space") == true ||
        (rawCwd != null && isManagedConversationPath(rawCwd))
    val nextCwd =
      when {
        isManaged -> null
        rawCwd != null -> rawCwd
        else -> state.cwd
      }
    return state.copy(
      model = model ?: state.model,
      provider = provider ?: state.provider,
      reasoning = parseReasoningState(event.payload["reasoning"]) ?: state.reasoning.takeUnless { switched },
      cwd = nextCwd,
      composerInputs =
        when {
          "composer" in event.payload -> parseComposerInputs(event.payload["composer"])
          switched -> null
          else -> state.composerInputs
        },
    )
  }

  private fun applyTodo(state: SessionTranscript, event: WireEvent): SessionTranscript {
    val stepsElement = event.payload["items"] ?: event.payload["steps"]
    val notesElement = event.payload["notes"] ?: event.payload["working_notes"]
    val updatedSteps =
      if (stepsElement is JsonArray) parsePlanSteps(stepsElement) else state.plan.steps
    val updatedNotes =
      if (notesElement is JsonArray) parseWorkingNotes(notesElement) else state.plan.notes
    return state.copy(plan = state.plan.copy(steps = updatedSteps, notes = updatedNotes))
  }

  private fun applyNote(
    state: SessionTranscript,
    event: WireEvent,
    identity: String?,
  ): SessionTranscript {
    val itemsElement = event.payload["items"]
    var next = state
    if (itemsElement is JsonArray) {
      next = next.copy(plan = next.plan.copy(notes = parseWorkingNotes(itemsElement)))
    }
    val text = event.text?.takeIf { it.isNotBlank() } ?: return next
    val shown = noteWords(text, replay = event.journalN != null).take(NOTE_TEXT_MAX)
    val turn = next.turnOrigin?.turnId ?: event.turnId
    if (!turn.isNullOrBlank() && isSlowServiceNote(text)) {
      // Reconnect can deliver the journal copy before the live one.
      return addNotice(next, "notice:slow-service:$turn", shown, error = false)
    }
    return journaledNotice(next, event, identity, prefix = "note", text = shown)
  }

  private fun applyCompact(
    state: SessionTranscript,
    event: WireEvent,
    identity: String?,
  ): SessionTranscript {
    return syntheticNotice(
      state,
      identity = identity,
      prefix = "compact",
      text = sessionLocalized("Context compacted.", "Contexte compacté."),
      error = false,
    )
  }

  private fun applyQueue(state: SessionTranscript, event: WireEvent): SessionTranscript {
    val queueArray = event.payload["queue"] as? JsonArray
    if (queueArray != null) {
      val items = activeQueueItems(parseQueueList(queueArray))
      return state.copy(queuedItems = items, queuedCount = items.size)
    }
    val qid = event.payload.str("qid") ?: return state
    val updated =
      when (event.event) {
        "queue_cancelled",
        "queue_injected" -> state.queuedItems.filterNot { it.qid == qid }
        "queue_added",
        "queue_updated" -> {
          val item = parseQueueItem(event.payload["item"]) ?: return state
          val list = state.queuedItems.toMutableList()
          val idx = list.indexOfFirst { it.qid == item.qid }
          if (idx >= 0) list[idx] = item else list += item
          activeQueueItems(list)
        }
        else -> state.queuedItems
      }
    return state.copy(queuedItems = updated, queuedCount = updated.size)
  }

  private fun applySubagentSpawn(state: SessionTranscript, event: WireEvent): SessionTranscript {
    val handle = event.payload.str("handle")?.takeIf { it.isNotBlank() } ?: return state
    val name = event.payload.str("name")?.takeIf { it.isNotBlank() }
    val role = event.payload.str("role")?.takeIf { it.isNotBlank() }
    val childSessionId = event.payload.str("child_session_id", "session_id")?.takeIf { it.isNotBlank() }
    val objective = event.payload.str("objective", "task")?.takeIf { it.isNotBlank() }
    val status = event.payload.str("status")?.takeIf { it.isNotBlank() } ?: "running"
    val summary = event.payload.str("summary", "task", "objective")?.takeIf { it.isNotBlank() }
    val callId = event.callId?.takeIf { it.isNotBlank() }
    val named =
      state.items.map {
        if (it is TranscriptItem.Tool && it.callId == callId) it.copy(target = name ?: handle) else it
      }
    return upsertSubagent(
      state.copy(items = named),
      SubagentItem(
        handle = handle,
        role = role,
        status = status,
        summary = summary,
        name = name,
        childSessionId = childSessionId,
        objective = objective,
      ),
    )
  }

  private fun applySubagentProgress(state: SessionTranscript, event: WireEvent): SessionTranscript {
    val handle = event.payload.str("handle")?.takeIf { it.isNotBlank() } ?: return state
    val existing = state.subagents.firstOrNull { it.handle == handle }
    val name = event.payload.str("name")?.takeIf { it.isNotBlank() } ?: existing?.name
    val role = event.payload.str("role")?.takeIf { it.isNotBlank() } ?: existing?.role
    val childSessionId =
      event.payload.str("child_session_id", "session_id")?.takeIf { it.isNotBlank() }
        ?: existing?.childSessionId
    val objective =
      event.payload.str("objective", "task")?.takeIf { it.isNotBlank() } ?: existing?.objective
    val reported = event.payload.str("status")?.takeIf { it.isNotBlank() } ?: existing?.status ?: "running"
    // A late frame cannot wake an agent whose turn ended.
    val late = state.turnTerminal && classifyToolStatus(reported) == ToolOutcome.Running
    val status = if (late) existing?.status ?: "interrupted" else reported
    val lastTool = event.payload.str("active_tool")?.takeIf { it.isNotBlank() } ?: existing?.lastTool
    val summary = event.payload.str("summary")?.takeIf { it.isNotBlank() } ?: existing?.summary
    return upsertSubagent(
      state,
      SubagentItem(
        handle = handle,
        role = role,
        status = status,
        summary = summary,
        name = name,
        childSessionId = childSessionId,
        objective = objective,
        lastTool = lastTool,
      ),
    )
  }

  private fun applySubagentFinish(state: SessionTranscript, event: WireEvent): SessionTranscript {
    val handle = event.payload.str("handle")?.takeIf { it.isNotBlank() } ?: return state
    val existing = state.subagents.firstOrNull { it.handle == handle }
    val name = event.payload.str("name")?.takeIf { it.isNotBlank() } ?: existing?.name
    val role = event.payload.str("role")?.takeIf { it.isNotBlank() } ?: existing?.role
    val childSessionId =
      event.payload.str("child_session_id", "session_id")?.takeIf { it.isNotBlank() }
        ?: existing?.childSessionId
    val objective =
      event.payload.str("objective", "task")?.takeIf { it.isNotBlank() } ?: existing?.objective
    val status = event.payload.str("status")?.takeIf { it.isNotBlank() } ?: "unknown"
    val summary =
      event.payload.str("error", "reason", "summary")?.takeIf { it.isNotBlank() }
        ?: existing?.summary
    return upsertSubagent(
      state,
      SubagentItem(
        handle = handle,
        role = role,
        status = status,
        summary = summary,
        name = name,
        childSessionId = childSessionId,
        objective = objective,
        lastTool = existing?.lastTool,
      ),
    )
  }

  private fun applySubagentMessage(
    state: SessionTranscript,
    event: WireEvent,
    identity: String?,
  ): SessionTranscript {
    if (event.payload.str("source") == "collected" || event.payload.str("from_name") == "wait_agent") {
      val collected = collectedAgents(event.payload, state.subagents).joinToString(", ")
      val line =
        if (collected.isEmpty()) sessionLocalized("Reports received", "Rapports reçus")
        else sessionLocalized("Reports received: $collected", "Rapports reçus : $collected")
      return journaledNotice(state, event, identity, prefix = "subagent-msg", text = line)
    }
    val text = event.text?.takeIf { it.isNotBlank() } ?: return state
    val from =
      event.payload.str("from_name", "from_handle", "from")?.takeIf { it.isNotBlank() }
        ?: sessionLocalized("subagent", "sous-agent")
    val to =
      event.payload.str("to_name", "to_handle", "to")?.takeIf { it.isNotBlank() }
        ?: sessionLocalized("parent", "agent principal")
    return journaledNotice(state, event, identity, prefix = "subagent-msg", text = "$from \u2192 $to: $text")
  }

  private fun mergeContextUsage(
    existing: ContextUsageState?,
    incoming: ContextUsageState,
  ): ContextUsageState {
    if (existing == null) return incoming
    val model = incoming.model ?: existing.model
    val contextWindow = incoming.contextWindow ?: existing.contextWindow
    val usedTokens = incoming.usedTokens ?: existing.usedTokens
    val percent =
      incoming.percent
        ?: if (incoming.usedTokens != null && contextWindow != null && contextWindow > 0L) {
          (incoming.usedTokens.toFloat() / contextWindow.toFloat()).coerceIn(0f, 1f)
        } else {
          existing.percent
        }
    return ContextUsageState(
      model = model,
      contextWindow = contextWindow,
      usedTokens = usedTokens,
      percent = percent,
    )
  }

  private fun upsertSubagent(state: SessionTranscript, item: SubagentItem): SessionTranscript {
    val list = state.subagents.toMutableList()
    val index = list.indexOfFirst { it.handle == item.handle }
    if (index >= 0) {
      list[index] = item
    } else {
      list += item
    }
    val items =
      state.items.map {
        if (it is TranscriptItem.Tool && it.agent == item.handle) it.copy(status = item.status) else it
      }
    return state.copy(subagents = list, items = items)
  }

  private fun activeQueueItems(items: List<QueueItem>): List<QueueItem> =
    items.filter { it.state !in TERMINAL_QUEUE_STATES }

  // -------------------------------------------------------------------------
  // Helpers
  // -------------------------------------------------------------------------

  private fun sealStreaming(state: SessionTranscript): SessionTranscript {
    val open =
      state.items.any {
        (it is TranscriptItem.Assistant && it.streaming) || (it is TranscriptItem.Thinking && it.live)
      }
    if (!open) return state
    return state.copy(
      items =
        state.items.map { item ->
          when {
            item is TranscriptItem.Assistant && item.streaming -> item.copy(streaming = false)
            item is TranscriptItem.Thinking && item.live -> item.copy(live = false)
            else -> item
          }
        }
    )
  }

  private fun upsertGate(
    state: SessionTranscript,
    gate: PendingGate,
  ): SessionTranscript {
    val index =
      state.items.indexOfLast {
        it is TranscriptItem.Gate && it.gate.gateId == gate.gateId && it.gate.kind == gate.kind
      }
    if (index >= 0) {
      val items = state.items.toMutableList()
      items[index] = TranscriptItem.Gate(gate)
      return state.copy(items = items)
    }
    return state.copy(items = state.items + TranscriptItem.Gate(gate))
  }

  private fun syncGates(
    state: SessionTranscript,
    pending: List<PendingGate>,
  ): SessionTranscript {
    val pendingKeys = pending.map { it.kind to it.gateId }.toSet()
    val filtered =
      state.items.filterNot {
        it is TranscriptItem.Gate && (it.gate.kind to it.gate.gateId) !in pendingKeys
      }
    var next = state.copy(items = filtered)
    for (gate in pending) {
      next = upsertGate(next, gate)
    }
    return next
  }

  /** Add a notice, giving unsequenced frames a unique synthetic identity. */
  private fun syntheticNotice(
    state: SessionTranscript,
    identity: String?,
    prefix: String,
    text: String,
    error: Boolean,
    detail: String? = null,
  ): SessionTranscript {
    if (identity != null) {
      return addNotice(state, "notice:$prefix:$identity", text, error, detail)
    }
    val (generated, sequence) = synthetic(state)
    return addNotice(
      state.copy(syntheticSeq = sequence),
      "notice:$prefix:$generated",
      text,
      error,
      detail,
    )
  }

  /**
   * The daemon journals these notices before sending a live copy that does not name
   * its row. Within a turn, let each journal row claim one identical live notice.
   */
  private fun journaledNotice(
    state: SessionTranscript,
    event: WireEvent,
    identity: String?,
    prefix: String,
    text: String,
  ): SessionTranscript {
    if (event.journalN != null) {
      val live = state.items.firstOrNull {
        it is TranscriptItem.Notice && it.text == text && it.id in state.liveNotes &&
          it.id.startsWith("notice:$prefix:")
      }
      if (live != null) return state.copy(liveNotes = state.liveNotes - live.stableId())
    }
    val next = syntheticNotice(state, identity, prefix, text, error = false)
    if (event.journalN != null || next.items.size == state.items.size) return next
    return next.copy(liveNotes = next.liveNotes + next.items.last().stableId())
  }

  private fun boundToolOutput(text: String): Pair<String, Boolean> {
    if (text.length <= maxToolOutput) return text to false
    return text.take(maxToolOutput) to true
  }

  private fun synthetic(state: SessionTranscript): Pair<String, Long> {
    val next = state.syntheticSeq + 1
    return "synthetic:$next" to next
  }

  private fun identityOf(event: WireEvent, connectionEpoch: Long): String? {
    val eventId = event.eventId?.takeIf { it.isNotBlank() }
    if (event.event == "user" || event.event == "user_accepted") {
      // The live frame names its durable journal row with `accepted_event_n`,
      // while the replay copy is keyed by `journal_n`. Key both deliveries by
      // the durable identity so one prompt never paints two bubbles.
      event.payload.long("accepted_event_n")?.let { return "journal:${event.session}:$it" }
      if (eventId != null && eventId.startsWith("e_journal_")) {
        val journal = eventId.substringAfterLast('_')
        if (journal.isNotEmpty()) return "journal:${event.session}:$journal"
      }
      event.journalN?.let { return "journal:${event.session}:$it" }
    }
    if (event.isThinkingSpool) return "journal:${event.session}:${event.journalN}"
    // A daemon restart can reuse e_<session>_<n>. Scope both dedupe and row
    // keys by turn so a repeated live_tail for the same turn still matches.
    // Frames outside a turn only have the socket lifetime in common.
    if (eventId != null && eventId != "e_${event.session}_${event.eventN}") return "event:$eventId"
    val n = event.eventN?.takeIf { eventId != null || it != event.journalN }
      ?: return event.journalN?.let { "journal:${event.session}:$it" }
    val scope = event.turnId?.takeIf { it.isNotBlank() }?.let { "turn:$it" } ?: "socket:$connectionEpoch"
    return "live:$scope:${event.session}:$n"
  }

  companion object {
    const val DEFAULT_TOOL_OUTPUT_LIMIT: Int = 24_000
    const val NOTE_TEXT_MAX: Int = 240
    private const val STREAM_ERROR = "notice:provider-stream"

    private val TURN_SCOPED_KINDS =
      setOf(
        "turn_start",
        "turn_end",
        "turn_suspend",
        "error",
        "assistant",
        "assistant_committed",
        "assistant_delta",
        "text",
        "thinking",
        "thinking_delta",
        "action",
        "tool",
        "tool_call",
        "tool_result",
        "result",
        "provider_retry",
      )

    private val TERMINAL_QUEUE_STATES = setOf("cancelled", "canceled", "injected", "expired")

    private val RESUMABLE_STOP_REASONS =
      setOf("cancelled", "canceled", "interrupted", "error", "budget")

    private val REPORTABLE_STOP_REASONS = setOf("error", "unverified")

    /**
     * Engine frames the session screen intentionally absorbs: they carry
     * bookkeeping (provider attempts, usage, sub-agent telemetry, deep-think
     * internals) but no transcript prose. They are known, so they are not
     * "unknown event" rows.
     */
    private val SILENT_KINDS =
      setOf(
        "provider_error",
        "provider_cancelled",
        "usage",
        "artifact",
        "finish_metadata",
        "retry",
        "effect_started",
        "budget",
        "review",
        "subagent_steer",
        "subagent_report",
        "subagent_lease_released",
        "dt_route",
        "dt_phase",
        "dt_candidate",
        "dt_probe",
        "dt_critique",
        "dt_score",
        "dt_scratch",
        "dt_nullspace",
        "dt_budget",
        "dt_verify",
        "dt_lemma",
        "dt_diversify",
        "dt_revise",
      )
  }
}

private fun agentName(handle: String, agents: List<SubagentItem>): String =
  agents.firstOrNull { it.handle == handle }?.name ?: handle

private fun JsonObject.strings(key: String): List<String> =
  (this[key] as? JsonArray)?.mapNotNull { (it as? JsonPrimitive)?.contentOrNull }.orEmpty()

private fun parseReports(text: String): JsonObject? =
  runCatching { WireJson.parseToJsonElement(text) as? JsonObject }.getOrNull()

/** Names of the agents in a "reports collected" frame. Older ones hold them as JSON in `text`. */
private fun collectedAgents(payload: JsonObject, agents: List<SubagentItem>): List<String> {
  val names = payload.strings("names")
  if (names.isNotEmpty()) return names
  val ids = payload.strings("ids")
  if (ids.isNotEmpty()) return ids.map { agentName(it, agents) }
  return (parseReports(payload.str("text").orEmpty())?.get("reports") as? JsonArray)
    ?.mapNotNull { row -> (row as? JsonObject)?.let { it.str("name") ?: it.str("id")?.let { id -> agentName(id, agents) } } }
    .orEmpty()
}

/** The result of `wait_agent` as Markdown. Its JSON is never shown. */
private fun readableReports(text: String, agents: List<SubagentItem>): String {
  val result = parseReports(text)
  if (result == null) {
    if (!text.trimStart().startsWith("{")) return text
    return sessionLocalized("The reports could not be read.", "Les rapports n’ont pas pu être lus.")
  }
  fun label(id: String, name: String? = null) = "**${name ?: agentName(id, agents)}** · `$id`"
  val parts = mutableListOf<String>()
  when (result.str("state")) {
    "timeout" -> parts += sessionLocalized("The wait reached its time limit.", "L’attente a atteint sa limite de temps.")
    "user_message" ->
      parts += sessionLocalized("The wait stopped because you sent a message.", "L’attente s’est arrêtée car vous avez envoyé un message.")
    "cancelled" -> parts += sessionLocalized("The wait was cancelled.", "L’attente a été annulée.")
  }
  (result["reports"] as? JsonArray)?.filterIsInstance<JsonObject>()?.forEach { row ->
    val status =
      when (classifyToolStatus(row.str("status"))) {
        ToolOutcome.Failed -> sessionLocalized(" · failed", " · échec")
        ToolOutcome.Stopped -> sessionLocalized(" · stopped", " · interrompu")
        else -> ""
      }
    parts += label(row.str("id").orEmpty(), row.str("name")) + status
    row.str("text")?.takeIf { it.isNotBlank() }?.let { parts += it }
  }
  val more = result.strings("more")
  if (more.isNotEmpty()) {
    parts += sessionLocalized("Also finished: ", "Aussi terminés : ") + more.joinToString(", ") { label(it) }
  }
  val pending = result.strings("pending")
  if (pending.isNotEmpty()) {
    parts += sessionLocalized("Still working: ", "Encore au travail : ") + pending.joinToString(", ") { label(it) }
  }
  if (parts.isEmpty()) return sessionLocalized("No new report.", "Aucun nouveau rapport.")
  return parts.joinToString("\n\n")
}

internal fun extractToolTarget(
  name: String,
  payload: JsonObject,
  agents: List<SubagentItem> = emptyList(),
): String? {
  val args = payload["arguments"] as? JsonObject
  val normalized = name.trim().lowercase()
  return when (normalized) {
    "exec",
    "bash",
    "shell",
    "run_command" -> args?.str("cmd", "command") ?: payload.str("cmd", "command")
    "grep",
    "glob",
    "search",
    "find" -> args?.str("pattern", "query", "path") ?: payload.str("pattern", "query", "path")
    "read",
    "write",
    "edit",
    "patch",
    "list_dir" -> args?.str("path") ?: payload.str("path")
    "mcp_call" -> {
      val server = args?.str("server")?.takeIf { it.isNotBlank() }
      val tool = args?.str("tool", "name")?.takeIf { it.isNotBlank() }
      when {
        server != null && tool != null -> "$server/$tool"
        tool != null -> tool
        server != null -> server
        else -> null
      }
    }
    "mcp_search" -> args?.str("query") ?: payload.str("query")
    // The agent's name arrives with its own event.
    "spawn" -> null
    "wait_agent" -> {
      val ids = args?.str("id")?.let(::listOf) ?: args?.strings("ids").orEmpty()
      ids.joinToString(", ") { agentName(it, agents) }.ifEmpty { sessionLocalized("all agents", "tous les agents") }
    }
    "send_message" -> args?.str("to")
    "load_skill" -> args?.str("name", "skill") ?: payload.str("name", "skill")
    "update_plan" -> {
      val steps =
        (args?.get("steps") ?: args?.get("items") ?: payload["steps"] ?: payload["items"])
          as? JsonArray
      steps?.let { "${it.size} " + if (it.size == 1) sessionLocalized("step", "étape") else sessionLocalized("steps", "étapes") }
    }
    else -> args?.str("path", "cmd", "command", "pattern", "query", "name", "url")
  }?.takeIf { it.isNotBlank() }
}

// ---------------------------------------------------------------------------
// Lenient JSON readers (payload fields are flat and may be strings)
// ---------------------------------------------------------------------------

internal fun JsonObject.str(vararg keys: String): String? {
  for (key in keys) {
    val value = this[key] ?: continue
    if (value is JsonNull) continue
    if (value is JsonPrimitive) return value.content
  }
  return null
}

internal fun JsonObject.long(vararg keys: String): Long? {
  for (key in keys) {
    val primitive = this[key] as? JsonPrimitive ?: continue
    if (primitive is JsonNull) continue
    val text = primitive.content.trim()
    text.toLongOrNull()?.let {
      return it
    }
    text.toDoubleOrNull()?.let {
      return it.toLong()
    }
  }
  return null
}

internal fun JsonObject.bool(vararg keys: String): Boolean? {
  for (key in keys) {
    val primitive = this[key] as? JsonPrimitive ?: continue
    if (primitive is JsonNull) continue
    when (primitive.content.trim().lowercase()) {
      "true",
      "1",
      "yes",
      "on" -> return true
      "false",
      "0",
      "no",
      "off" -> return false
    }
  }
  return null
}
