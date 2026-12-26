package dev.kepik.mobile.ui.session

import dev.kepik.mobile.data.AttachmentItem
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
import dev.kepik.mobile.data.parseAttachmentList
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

  data class Thinking(val id: String, val text: String) : TranscriptItem

  data class Tool(
    val id: String,
    val callId: String,
    val name: String,
    val target: String?,
    val status: String,
    val output: String?,
  ) : TranscriptItem

  data class Gate(val gate: PendingGate) : TranscriptItem

  data class Notice(val id: String, val text: String, val error: Boolean) : TranscriptItem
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
  val assistantId: String? = null,
  val thinkingId: String? = null,
  /** Assistant bubble sealed by a tool card, still eligible for a later commit. */
  val sealedAssistantId: String? = null,
  val refusedCalls: Set<String> = emptySet(),
  val syntheticSeq: Long = 0,
  val turnStartEventN: Long? = null,
  val turnTerminal: Boolean = false,
  val plan: PlanState = PlanState(),
  val reasoning: ReasoningState? = null,
  val permissions: PermissionsState? = null,
  val context: ContextUsageState? = null,
  val queuedItems: List<QueueItem> = emptyList(),
  val subagents: List<SubagentItem> = emptyList(),
  val latestTurnId: String? = null,
  val latestClosedTurnId: String? = null,
  val canResumeTurn: Boolean = false,
  val reportableError: Boolean = false,
) {
  val streaming: Boolean
    get() = (items.lastOrNull() as? TranscriptItem.Assistant)?.streaming == true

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

  fun applyAll(state: SessionTranscript, events: List<WireEvent>): SessionTranscript =
    events.fold(state) { current, event -> apply(current, event) }

  /** Replay, then live tail, then reconcile the authoritative pending gates. */
  fun applySnapshot(state: SessionTranscript, snapshot: SessionSnapshot): SessionTranscript {
    val activeQueue = activeQueueItems(snapshot.queue)
    var next =
      state.copy(
        running = snapshot.session.running,
        model = snapshot.session.model.ifBlank { state.model },
        cwd = snapshot.session.cwd.ifBlank { state.cwd },
        title = snapshot.session.title.ifBlank { state.title },
        lastEventN =
          maxOf(state.lastEventN ?: 0L, snapshot.session.lastEventN).takeIf { it > 0L },
        plan = snapshot.plan,
        reasoning = snapshot.reasoning ?: state.reasoning,
        permissions = snapshot.permissions ?: state.permissions,
        context = snapshot.context ?: state.context,
        queuedItems = activeQueue,
        queuedCount = activeQueue.size,
      )
    next = applyAll(next, snapshot.replay)
    next = applyAll(next, snapshot.liveTail)
    next = next.copy(
      provider = snapshot.provider ?: next.provider,
      cwd =
        if (snapshot.session.managedSpace || next.cwd?.let(::isManagedConversationPath) == true) {
          null
        } else {
          next.cwd
        },
    )
    next = syncGates(next, snapshot.pendingGates)
    if (snapshot.recoveryRequired) {
      next = addNotice(
        next,
        id = "notice:recovery:${snapshot.session.sessionId}",
        text = "This session needs recovery. Some history may be missing.",
        error = true,
      )
    }
    return next
  }

  fun apply(state: SessionTranscript, event: WireEvent): SessionTranscript {
    val kind = event.event.trim()
    if (kind.isEmpty()) return state

    val identity = identityOf(event)
    val boundary = state.turnStartEventN
    if (
      event.eventN != null &&
        boundary != null &&
        event.eventN < boundary &&
        kind in TURN_SCOPED_KINDS
    ) {
      // A delayed live frame from an older turn. Replay rows carry journal
      // positions only and are exempt, exactly like the reference client.
      return state
    }

    if (identity != null && identity in state.seenIdentities) return state
    if (event.eventN != null && event.eventN in state.seenEventNs) return state
    if (event.journalN != null && event.journalN in state.seenJournalNs) return state

    var next =
      state.copy(
        seenIdentities = if (identity == null) state.seenIdentities else state.seenIdentities + identity,
        seenEventNs =
          if (event.eventN == null) state.seenEventNs else state.seenEventNs + event.eventN,
        seenJournalNs =
          if (event.journalN == null) state.seenJournalNs else state.seenJournalNs + event.journalN,
        lastEventN = maxOf(state.lastEventN ?: 0L, event.eventN ?: 0L).takeIf { it > 0L },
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
        "tool_call", "action", "tool" -> applyToolCall(next, event)
        "tool_result", "result" -> applyToolResult(next, event, identity)
        "approve_request" -> applyGate(next, event, GateKind.Approval)
        "ask_request" -> applyGate(next, event, GateKind.Ask)
        "approve_response", "ask_response" -> resolveGate(next, event, identity)
        "turn_start" -> applyTurnStart(next, event)
        "turn_end", "turn_suspend" -> applyTurnEnd(next, event)
        "phase" -> applyPhase(next, event, identity)
        "error" -> applyError(next, event, identity)
        "meta" -> applyMeta(next, event)
        "todo" -> applyTodo(next, event)
        "note" -> applyNote(next, event, identity)
        "compact" -> applyCompact(next, event, identity)
        "reasoning" ->
          parseReasoningState(event.payload)?.let { next.copy(reasoning = it) } ?: next
        "permissions" ->
          parsePermissionsState(event.payload)?.let { next.copy(permissions = it) } ?: next
        "provider_done", "provider_request" ->
          parseContextUsageState(event.payload)?.let { parsed ->
            next.copy(context = mergeContextUsage(next.context, parsed))
          } ?: next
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
            text = "Live events were dropped. Reconnecting replays the session journal.",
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
    return next
  }

  fun addNotice(
    state: SessionTranscript,
    id: String,
    text: String,
    error: Boolean,
  ): SessionTranscript {
    if (state.items.any { it is TranscriptItem.Notice && it.id == id }) return state
    return state.copy(items = state.items + TranscriptItem.Notice(id, text, error))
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
    val text = event.text ?: if (attachments.isNotEmpty()) "" else return state
    if (identity != null) {
      return state.copy(
        items =
          state.items +
            TranscriptItem.User(
              id = "user:$identity",
              text = text,
              turnId = event.turnId,
              attachments = attachments,
            )
      )
    }
    val (generated, sequence) = synthetic(state)
    return state.copy(
      items =
        state.items +
          TranscriptItem.User(
            id = "user:$generated",
            text = text,
            turnId = event.turnId,
            attachments = attachments,
          ),
      syntheticSeq = sequence,
    )
  }

  private fun applyAssistantDelta(
    state: SessionTranscript,
    event: WireEvent,
    identity: String?,
  ): SessionTranscript {
    if (state.turnTerminal) return state
    val delta = event.text ?: return state
    if (delta.isEmpty()) return state
    val currentId = state.assistantId
    val index = currentId?.let { id -> state.items.indexOfLast { it is TranscriptItem.Assistant && it.id == id } } ?: -1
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
    val id = currentId ?: "assistant:${identity ?: generated}"
    return state.copy(
      items = state.items + TranscriptItem.Assistant(id, delta, streaming = true, turnId = event.turnId),
      assistantId = id,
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
    if (state.turnTerminal) return state
    val text = event.text ?: return state
    val currentId = state.assistantId
    var index = currentId?.let { id -> state.items.indexOfLast { it is TranscriptItem.Assistant && it.id == id } } ?: -1
    var targetId = currentId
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
            targetId = sealedId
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
        assistantId = targetId ?: existing.id,
        sealedAssistantId = null,
      )
    }
    val (generated, sequence) = synthetic(state)
    val id = currentId ?: "assistant:${identity ?: generated}"
    return state.copy(
      items = state.items + TranscriptItem.Assistant(id, text, streaming = false, turnId = event.turnId),
      assistantId = id,
      sealedAssistantId = null,
      syntheticSeq = sequence,
    )
  }

  private fun applyThinking(
    state: SessionTranscript,
    event: WireEvent,
    identity: String?,
  ): SessionTranscript {
    if (state.turnTerminal) return state
    // Only a qualified summary is displayable. Raw provider reasoning without
    // `summary: true` is deliberately not projected (same as the TUI).
    if (!event.payload.bool("summary").orFalse()) return state
    val text = event.text ?: return state
    if (text.isEmpty()) return state
    val currentId = state.thinkingId
    val index = currentId?.let { id -> state.items.indexOfLast { it is TranscriptItem.Thinking && it.id == id } } ?: -1
    if (index >= 0) {
      val existing = state.items[index] as TranscriptItem.Thinking
      val merged = if (event.isDelta) existing.text + text else text
      val items = state.items.toMutableList()
      items[index] = existing.copy(text = merged)
      return state.copy(items = items)
    }
    val (generated, sequence) = synthetic(state)
    val id = currentId ?: "thinking:${identity ?: generated}"
    return state.copy(
      items = state.items + TranscriptItem.Thinking(id, text),
      thinkingId = id,
      syntheticSeq = sequence,
    )
  }

  private fun applyToolCall(state: SessionTranscript, event: WireEvent): SessionTranscript {
    val callId = event.callId?.takeIf { it.isNotBlank() }
    if (callId == null) {
      return syntheticNotice(
        state,
        identity = event.eventId,
        prefix = "tool-call",
        text = "Tool call without a call_id was skipped.",
        error = false,
      )
    }
    val name = event.toolName?.takeIf { it.isNotBlank() } ?: "tool"
    val target = extractToolTarget(name, event.payload)
    val existingIndex = state.items.indexOfLast { it is TranscriptItem.Tool && it.callId == callId }
    // A tool call seals streaming prose so post-tool text opens a new bubble
    // below the card instead of appending above it. The sealed bubble stays
    // eligible for a matching authoritative commit.
    val sealed =
      sealStreaming(state).copy(
        assistantId = null,
        sealedAssistantId = state.assistantId ?: state.sealedAssistantId,
      )
    if (existingIndex >= 0) {
      val existing = sealed.items[existingIndex] as TranscriptItem.Tool
      val items = sealed.items.toMutableList()
      items[existingIndex] =
        existing.copy(name = name, target = target ?: existing.target, status = "running")
      return sealed.copy(items = items)
    }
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
        text = "Tool result without a call_id was skipped.",
        error = false,
      )
    }
    val index = state.items.indexOfLast { it is TranscriptItem.Tool && it.callId == callId }
    if (index < 0) {
      return addNotice(
        state,
        id = "notice:unpaired:$callId",
        text = "Unpaired tool result for $callId",
        error = false,
      )
    }
    val existing = state.items[index] as TranscriptItem.Tool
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
    val text = event.text.orEmpty()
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
          text = "Tool output for $callId was truncated to $maxToolOutput characters.",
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
        event.payload.str("description", "question") ?: "Answer required"
      } else {
        event.payload.str("description", "desc") ?: "Approval required"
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
        text = "Gate response without a gate id was skipped.",
        error = false,
      )
    }
    val kind = if (event.event == "ask_response") GateKind.Ask else GateKind.Approval
    return removeGate(state, kind, gateId)
  }

  private fun applyTurnStart(state: SessionTranscript, event: WireEvent): SessionTranscript {
    val sealed = sealStreaming(state)
    return sealed.copy(
      running = true,
      phase = null,
      stopReason = null,
      assistantId = null,
      thinkingId = null,
      sealedAssistantId = null,
      refusedCalls = emptySet(),
      turnTerminal = false,
      canResumeTurn = false,
      reportableError = false,
      turnStartEventN =
        maxOf(sealed.turnStartEventN ?: 0L, event.eventN ?: 0L).takeIf { it > 0L },
    )
  }

  private fun applyTurnEnd(state: SessionTranscript, event: WireEvent): SessionTranscript {
    val interrupted =
      sealStreaming(state).items
        .filterNot { it is TranscriptItem.Gate }
        .map { item ->
          if (item is TranscriptItem.Tool && classifyToolStatus(item.status) == ToolOutcome.Running) {
            item.copy(status = "interrupted before receipt")
          } else {
            item
          }
        }
    val stopReason = event.stopReason ?: event.payload.str("stop_reason", "status", "reason")
    val normalizedStop = stopReason?.trim()?.lowercase()
    val closedTurnId = event.turnId?.takeIf { it.isNotBlank() } ?: state.latestTurnId
    val resumable = normalizedStop in RESUMABLE_STOP_REASONS
    val reportable = normalizedStop in REPORTABLE_STOP_REASONS
    return state.copy(
      items = interrupted,
      running = false,
      stopReason = stopReason,
      assistantId = null,
      thinkingId = null,
      sealedAssistantId = null,
      turnTerminal = true,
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
          text = "Unsupported daemon phase: $phase",
          error = false,
        )
    }
  }

  private fun applyError(
    state: SessionTranscript,
    event: WireEvent,
    identity: String?,
  ): SessionTranscript {
    val message = event.text?.takeIf { it.isNotBlank() } ?: "The daemon reported an error."
    val terminal = event.payload.bool("terminal") != false
    val next =
      syntheticNotice(
        state,
        identity = identity,
        prefix = "error",
        text = message,
        error = true,
      )
    return if (terminal) {
      val closedTurnId = event.turnId?.takeIf { it.isNotBlank() } ?: next.latestTurnId
      sealStreaming(next).copy(
        running = false,
        assistantId = null,
        thinkingId = null,
        sealedAssistantId = null,
        turnTerminal = true,
        latestClosedTurnId = closedTurnId ?: next.latestClosedTurnId,
        reportableError = true,
      )
    } else {
      next
    }
  }

  private fun applyMeta(state: SessionTranscript, event: WireEvent): SessionTranscript {
    val model = event.payload.str("model")?.takeIf { it.isNotBlank() }
    val provider =
      event.payload.str("connection", "provider", "custom_provider_id")?.takeIf { it.isNotBlank() }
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
      cwd = nextCwd,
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
    return syntheticNotice(
      next,
      identity = identity,
      prefix = "note",
      text = text.take(NOTE_TEXT_MAX),
      error = false,
    )
  }

  private fun applyCompact(
    state: SessionTranscript,
    event: WireEvent,
    identity: String?,
  ): SessionTranscript {
    val upto = event.payload.long("upto_n", "covers")
    val text = if (upto != null) "Context compacted through #$upto." else "Context compacted."
    return syntheticNotice(
      state,
      identity = identity,
      prefix = "compact",
      text = text,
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
    val status = event.payload.str("status")?.takeIf { it.isNotBlank() } ?: existing?.status ?: "running"
    val activeTool = event.payload.str("active_tool")?.takeIf { it.isNotBlank() }
    val summary =
      event.payload.str("summary")?.takeIf { it.isNotBlank() }
        ?: activeTool?.let { "Running $it" }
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
    val status = event.payload.str("status")?.takeIf { it.isNotBlank() } ?: "done"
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
      ),
    )
  }

  private fun applySubagentMessage(
    state: SessionTranscript,
    event: WireEvent,
    identity: String?,
  ): SessionTranscript {
    val text = event.text?.takeIf { it.isNotBlank() } ?: return state
    val from =
      event.payload.str("from_name", "from_handle", "from")?.takeIf { it.isNotBlank() }
        ?: "subagent"
    val to =
      event.payload.str("to_name", "to_handle", "to")?.takeIf { it.isNotBlank() }
        ?: "parent"
    return syntheticNotice(
      state,
      identity = identity,
      prefix = "subagent-msg",
      text = "$from \u2192 $to: $text",
      error = false,
    )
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
    return state.copy(subagents = list)
  }

  private fun activeQueueItems(items: List<QueueItem>): List<QueueItem> =
    items.filter { it.state !in TERMINAL_QUEUE_STATES }

  // -------------------------------------------------------------------------
  // Helpers
  // -------------------------------------------------------------------------

  private fun sealStreaming(state: SessionTranscript): SessionTranscript {
    if (state.items.none { it is TranscriptItem.Assistant && it.streaming }) return state
    return state.copy(
      items =
        state.items.map { item ->
          if (item is TranscriptItem.Assistant && item.streaming) {
            item.copy(streaming = false)
          } else {
            item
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
  ): SessionTranscript {
    if (identity != null) {
      return addNotice(state, "notice:$prefix:$identity", text, error)
    }
    val (generated, sequence) = synthetic(state)
    return addNotice(
      state.copy(syntheticSeq = sequence),
      "notice:$prefix:$generated",
      text,
      error,
    )
  }

  private fun boundToolOutput(text: String): Pair<String, Boolean> {
    if (text.length <= maxToolOutput) return text to false
    return text.take(maxToolOutput) to true
  }

  private fun synthetic(state: SessionTranscript): Pair<String, Long> {
    val next = state.syntheticSeq + 1
    return "synthetic:$next" to next
  }

  private fun identityOf(event: WireEvent): String? {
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
    if (eventId != null) return "event:$eventId"
    event.eventN?.let { return "live:${event.session}:$it" }
    event.journalN?.let { return "journal:${event.session}:$it" }
    return null
  }

  companion object {
    const val DEFAULT_TOOL_OUTPUT_LIMIT: Int = 24_000
    const val NOTE_TEXT_MAX: Int = 240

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
        "provider_retry",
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

internal fun extractToolTarget(name: String, payload: JsonObject): String? {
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
    "load_skill" -> args?.str("name", "skill") ?: payload.str("name", "skill")
    "update_plan" -> {
      val steps =
        (args?.get("steps") ?: args?.get("items") ?: payload["steps"] ?: payload["items"])
          as? JsonArray
      steps?.let { "${it.size} ${if (it.size == 1) "step" else "steps"}" }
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

private fun Boolean?.orFalse(): Boolean = this == true
