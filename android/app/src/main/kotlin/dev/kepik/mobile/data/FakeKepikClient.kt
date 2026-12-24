package dev.kepik.mobile.data

import kotlinx.coroutines.channels.BufferOverflow
import kotlinx.coroutines.delay
import kotlinx.coroutines.flow.MutableSharedFlow
import kotlinx.coroutines.flow.MutableStateFlow
import kotlinx.coroutines.flow.SharedFlow
import kotlinx.coroutines.flow.StateFlow
import kotlinx.coroutines.flow.asSharedFlow
import kotlinx.coroutines.flow.asStateFlow
import kotlinx.serialization.json.JsonElement
import kotlinx.serialization.json.JsonObject
import kotlinx.serialization.json.JsonPrimitive
import kotlinx.serialization.json.buildJsonArray
import kotlinx.serialization.json.buildJsonObject
import kotlinx.serialization.json.put

/**
 * Deterministic [KepikApi] for Compose previews and UI tests.
 *
 * Three sessions, one running, with a transcript that covers user, assistant,
 * thinking, tool and both gate kinds. Every call waits [latencyMillis] so
 * loading states are visible, and every response is fixed, so screenshots and
 * assertions stay stable.
 */
class FakeKepikApi(
  sessions: List<SessionSummary> = SampleData.sessions,
  private val latencyMillis: Long = 120L,
) : KepikApi {

  private val mutableState = MutableStateFlow(ConnectionState.Connected)
  override val state: StateFlow<ConnectionState> = mutableState.asStateFlow()

  private val mutableEvents =
    MutableSharedFlow<WireEvent>(
      replay = 0,
      extraBufferCapacity = 64,
      onBufferOverflow = BufferOverflow.DROP_OLDEST,
    )
  override val events: SharedFlow<WireEvent> = mutableEvents.asSharedFlow()

  private val sessionsById = sessions.associateByTo(LinkedHashMap()) { it.sessionId }
  private var liveEventN = SampleData.transcript.maxOfOrNull { it.eventN ?: 0L } ?: 0L

  /** Sessions as returned by [sessions], without suspending. Handy in previews. */
  val previewSessions: List<SessionSummary> get() = sessionsById.values.toList()

  /** The running session's snapshot, without suspending. Handy in previews. */
  val previewSnapshot: SessionSnapshot
    get() {
      val summary =
        sessionsById.values.firstOrNull { it.running }
          ?: sessionsById.values.firstOrNull()
          ?: SessionSummary("s_preview", "/home/marty/kepik", "Preview session", "unknown", false, 0L)
      return SampleData.snapshotFor(summary)
    }

  override suspend fun connect(url: String) {
    mutableState.value = ConnectionState.Connecting
    delay(latencyMillis)
    mutableState.value = ConnectionState.Connected
  }

  override fun disconnect() {
    mutableState.value = ConnectionState.Idle
  }

  override suspend fun version(): JsonObject {
    delay(latencyMillis)
    return buildJsonObject {
      put("protocol", "1")
      put("schema_version", 1)
      put("running_version", "kepik 0.9.3")
      put("repo_version", "0.9.3")
      put("features", buildJsonArray { add(JsonPrimitive("attach")); add(JsonPrimitive("queue")) })
      put("stale", false)
      put("running", true)
    }
  }

  override suspend fun sessions(): List<SessionSummary> {
    delay(latencyMillis)
    return previewSessions
  }

  override suspend fun attach(sessionId: String, sinceEventN: Long?): SessionSnapshot {
    delay(latencyMillis)
    val summary =
      sessionsById[sessionId]
        ?: SessionSummary(sessionId, "/home/marty/kepik", "Unknown session", "unknown", false, 0L)
    return SampleData.snapshotFor(summary)
  }

  override suspend fun history(sessionId: String, start: Long?, limit: Int?): JsonObject {
    delay(latencyMillis)
    val events = SampleData.transcript.filter { start == null || (it.eventN ?: 0L) >= start }
    val page = if (limit == null) events else events.take(limit)
    return buildJsonObject {
      put("session_id", sessionId)
      put("events", buildJsonArray { page.forEach { add(it.payload) } })
      put("total", events.size)
      put("turns", 1)
      put("total_turns", 1)
    }
  }

  override suspend fun queue(sessionId: String, text: String) {
    delay(latencyMillis)
    emit(sessionId, "user", mapOf("text" to JsonPrimitive(text)))
  }

  override suspend fun interrupt(sessionId: String) {
    delay(latencyMillis)
    emit(
      sessionId,
      "turn_end",
      mapOf(
        "status" to JsonPrimitive("cancelled"),
        "reason" to JsonPrimitive("interrupted"),
        "stop_reason" to JsonPrimitive("cancelled"),
      ),
    )
  }

  override suspend fun approve(sessionId: String, gateId: String, decision: String) {
    delay(latencyMillis)
    emit(
      sessionId,
      "approve_response",
      mapOf(
        "gate_id" to JsonPrimitive(gateId),
        "approval_id" to JsonPrimitive(gateId),
        "decision" to JsonPrimitive(decision),
      ),
    )
  }

  override suspend fun answer(sessionId: String, gateId: String, answer: String) {
    delay(latencyMillis)
    emit(
      sessionId,
      "ask_response",
      mapOf(
        "gate_id" to JsonPrimitive(gateId),
        "ask_id" to JsonPrimitive(gateId),
        "answer" to JsonPrimitive(answer),
      ),
    )
  }

  override suspend fun setModel(sessionId: String, model: String) {
    delay(latencyMillis)
    sessionsById[sessionId]?.let { summary -> sessionsById[sessionId] = summary.copy(model = model) }
  }

  override suspend fun ping(): JsonObject {
    delay(latencyMillis)
    return buildJsonObject { put("ok", true) }
  }

  override suspend fun models(sessionId: String): JsonObject {
    delay(latencyMillis)
    return buildJsonObject {
      put(
        "models",
        buildJsonArray {
          add(buildJsonObject { put("id", "claude-sonnet-4.5"); put("label", "Claude Sonnet 4.5") })
          add(buildJsonObject { put("id", "gpt-5.1-codex"); put("label", "GPT-5.1 Codex") })
          add(buildJsonObject { put("id", "gemini-3-pro"); put("label", "Gemini 3 Pro") })
        },
      )
      put("source", "fake")
    }
  }

  override suspend fun theme(): JsonObject {
    delay(latencyMillis)
    return buildJsonObject {
      put("accent", "system")
      put("dark", false)
      put("color_style", "expressive")
      put("source", "fake")
    }
  }

  private suspend fun emit(sessionId: String, kind: String, fields: Map<String, JsonElement>) {
    liveEventN += 1
    mutableEvents.emit(
      wireEvent(
        session = sessionId,
        kind = kind,
        eventN = liveEventN,
        turnId = "t_9c1",
        fields = fields,
      ),
    )
  }
}

/** Fixed sample content shared by [FakeKepikApi] and Compose previews. */
object SampleData {

  const val RUNNING_SESSION_ID: String = "s_7f3c1a"
  private const val SECOND_SESSION_ID = "s_2b9d04"
  private const val THIRD_SESSION_ID = "s_51e8c7"
  private const val TURN_ID = "t_9c1"
  private const val CWD = "/home/marty/kepik"

  val sessions: List<SessionSummary> =
    listOf(
      SessionSummary(
        sessionId = RUNNING_SESSION_ID,
        cwd = CWD,
        title = "Wire protocol review",
        model = "claude-sonnet-4.5",
        running = true,
        lastEventN = 42L,
      ),
      SessionSummary(
        sessionId = SECOND_SESSION_ID,
        cwd = "/home/marty/kepik-android",
        title = "Android transcript",
        model = "gpt-5.1-codex",
        running = false,
        lastEventN = 118L,
      ),
      SessionSummary(
        sessionId = THIRD_SESSION_ID,
        cwd = "/home/marty/notes",
        title = "Weekly plan",
        model = "gemini-3-pro",
        running = false,
        lastEventN = 9L,
      ),
    )

  val pendingGates: List<PendingGate> =
    listOf(
      PendingGate(
        gateId = "g_approve_1",
        sessionId = RUNNING_SESSION_ID,
        kind = GateKind.Approval,
        description = "Run `cargo test -p kepik-daemon` in $CWD",
        preview = "cargo test -p kepik-daemon --locked",
        options = emptyList(),
        multiple = false,
      ),
      PendingGate(
        gateId = "g_ask_1",
        sessionId = RUNNING_SESSION_ID,
        kind = GateKind.Ask,
        description = "Which transport should the reconnect use?",
        preview = null,
        options = listOf("Exponential backoff (1s to 30s)", "Fixed 5s retry", "Manual reconnect only"),
        multiple = false,
      ),
    )

  val transcript: List<WireEvent> =
    listOf(
      wireEvent(
        RUNNING_SESSION_ID,
        "meta",
        31,
        fields = mapOf("model" to JsonPrimitive("claude-sonnet-4.5"), "cwd" to JsonPrimitive(CWD)),
      ),
      wireEvent(
        RUNNING_SESSION_ID,
        "turn_start",
        32,
        turnId = TURN_ID,
        fields = mapOf("context_boundary_n" to JsonPrimitive(60)),
      ),
      wireEvent(
        RUNNING_SESSION_ID,
        "user",
        33,
        journalN = 61,
        turnId = TURN_ID,
        fields =
          mapOf(
            "text" to
              JsonPrimitive(
                "Attach keeps dropping when the daemon restarts. Walk me through the reconnect path.",
              )
          ),
      ),
      wireEvent(RUNNING_SESSION_ID, "phase", 34, turnId = TURN_ID, fields = mapOf("phase" to JsonPrimitive("starting"))),
      wireEvent(
        RUNNING_SESSION_ID,
        "thinking",
        35,
        turnId = TURN_ID,
        fields =
          mapOf(
            "summary" to JsonPrimitive(true),
            "text" to JsonPrimitive("Replay and the live tail overlap, so the client dedupes by event id."),
          ),
      ),
      wireEvent(
        RUNNING_SESSION_ID,
        "text",
        36,
        turnId = TURN_ID,
        fields = mapOf("text" to JsonPrimitive("The client reconnects with backoff and re-attaches using ")),
      ),
      wireEvent(
        RUNNING_SESSION_ID,
        "text",
        37,
        turnId = TURN_ID,
        fields = mapOf("text" to JsonPrimitive("`since_event_n`, so the replay starts at the last live event.")),
      ),
      wireEvent(
        RUNNING_SESSION_ID,
        "tool",
        38,
        journalN = 62,
        turnId = TURN_ID,
        fields =
          mapOf(
            "call_id" to JsonPrimitive("c1"),
            "tool" to JsonPrimitive("read"),
            "arguments" to buildJsonObject { put("path", "crates/kepik-daemon/src/wire.rs") },
          ),
      ),
      wireEvent(
        RUNNING_SESSION_ID,
        "result",
        39,
        journalN = 63,
        turnId = TURN_ID,
        fields =
          mapOf(
            "call_id" to JsonPrimitive("c1"),
            "tool" to JsonPrimitive("read"),
            "status" to JsonPrimitive("ok"),
            "executed" to JsonPrimitive(true),
            "text" to JsonPrimitive("pub(crate) fn attach_result(snapshot: &SessionSnapshot) -> Value"),
          ),
      ),
      wireEvent(
        RUNNING_SESSION_ID,
        "approve_request",
        40,
        journalN = 64,
        turnId = TURN_ID,
        fields =
          mapOf(
            "gate_id" to JsonPrimitive("g_approve_1"),
            "gate_kind" to JsonPrimitive("approval"),
            "call_id" to JsonPrimitive("c2"),
            "description" to JsonPrimitive("Run `cargo test -p kepik-daemon` in $CWD"),
            "preview" to JsonPrimitive("cargo test -p kepik-daemon --locked"),
          ),
      ),
      wireEvent(
        RUNNING_SESSION_ID,
        "ask_request",
        41,
        journalN = 65,
        turnId = TURN_ID,
        fields =
          mapOf(
            "gate_id" to JsonPrimitive("g_ask_1"),
            "gate_kind" to JsonPrimitive("ask"),
            "description" to JsonPrimitive("Which transport should the reconnect use?"),
            "options" to
              buildJsonArray {
                add(JsonPrimitive("Exponential backoff (1s to 30s)"))
                add(JsonPrimitive("Fixed 5s retry"))
                add(JsonPrimitive("Manual reconnect only"))
              },
            "multiple" to JsonPrimitive(false),
          ),
      ),
      wireEvent(
        RUNNING_SESSION_ID,
        "assistant_committed",
        42,
        journalN = 66,
        turnId = TURN_ID,
        fields =
          mapOf(
            "text" to
              JsonPrimitive(
                "The client reconnects with backoff and re-attaches using `since_event_n`, so the replay starts at the last live event."
              )
          ),
      ),
    )

  /** A snapshot for [summary], with the sample transcript for the running session. */
  fun snapshotFor(summary: SessionSummary): SessionSnapshot {
    val running = summary.sessionId == RUNNING_SESSION_ID
    return SessionSnapshot(
      session = summary,
      recoveryRequired = false,
      replay = if (running) transcript else emptyList(),
      liveTail = emptyList(),
      pendingGates = if (running) pendingGates else emptyList(),
      attachedClients = if (running) 1 else 0,
    )
  }
}

/** Builds a flat event exactly like the daemon: payload fields are siblings of `event`. */
private fun wireEvent(
  session: String,
  kind: String,
  eventN: Long,
  journalN: Long? = null,
  turnId: String? = null,
  fields: Map<String, JsonElement> = emptyMap(),
): WireEvent {
  val payload = buildJsonObject {
    put("session", session)
    put("event", kind)
    put("event_n", eventN)
    if (journalN != null) put("journal_n", journalN)
    if (turnId != null) put("turn_id", turnId)
    for ((key, value) in fields) put(key, value)
  }
  return WireEvent(
    session = session,
    event = kind,
    eventN = eventN,
    journalN = journalN,
    turnId = turnId,
    payload = payload,
  )
}
