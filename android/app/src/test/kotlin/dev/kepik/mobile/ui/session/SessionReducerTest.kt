package dev.kepik.mobile.ui.session

import dev.kepik.mobile.data.GateKind
import dev.kepik.mobile.data.PendingGate
import dev.kepik.mobile.data.SessionSnapshot
import dev.kepik.mobile.data.SessionSummary
import dev.kepik.mobile.data.WireEvent
import kotlinx.serialization.json.JsonArray
import kotlinx.serialization.json.JsonElement
import kotlinx.serialization.json.JsonObject
import kotlinx.serialization.json.JsonPrimitive
import kotlinx.serialization.json.buildJsonArray
import kotlinx.serialization.json.buildJsonObject
import kotlinx.serialization.json.put
import org.junit.Assert.assertEquals
import org.junit.Assert.assertFalse
import org.junit.Assert.assertNull
import org.junit.Assert.assertTrue
import org.junit.Test

class SessionReducerTest {

  private val reducer = SessionReducer()

  @Test
  fun `live user dedupes against its durable replay row`() {
    val live =
      event(
        "user",
        eventN = 10,
        fields = mapOf("text" to JsonPrimitive("hello"), "accepted_event_n" to JsonPrimitive(42)),
      )
    val replay =
      event(
        "user",
        journalN = 42,
        fields = mapOf("text" to JsonPrimitive("hello")),
      )

    var state = reducer.apply(SessionTranscript(), live)
    state = reducer.apply(state, replay)
    state = reducer.apply(state, live)

    val users = state.items.filterIsInstance<TranscriptItem.User>()
    assertEquals(1, users.size)
    assertEquals("hello", users.single().text)
  }

  @Test
  fun `distinct identical prompts are distinct users`() {
    val first = event("user", journalN = 1, fields = mapOf("text" to JsonPrimitive("same")))
    val second = event("user", journalN = 2, fields = mapOf("text" to JsonPrimitive("same")))

    val state = reducer.applyAll(SessionTranscript(), listOf(first, second))

    assertEquals(2, state.items.filterIsInstance<TranscriptItem.User>().size)
  }

  @Test
  fun `event id dedupes a frame that arrives twice with different sequences`() {
    val first =
      event(
        "user",
        eventN = 1,
        fields = mapOf("event_id" to JsonPrimitive("e_journal_s1_7"), "text" to JsonPrimitive("hi")),
      )
    val second =
      event(
        "user",
        journalN = 7,
        fields = mapOf("event_id" to JsonPrimitive("e_journal_s1_7"), "text" to JsonPrimitive("hi")),
      )

    val state = reducer.applyAll(SessionTranscript(), listOf(first, second))

    assertEquals(1, state.items.filterIsInstance<TranscriptItem.User>().size)
  }

  @Test
  fun `assistant deltas append to one streaming bubble and commit replaces it`() {
    var state = SessionTranscript()
    state = reducer.apply(state, event("assistant_delta", eventN = 1, fields = mapOf("text" to JsonPrimitive("Hel"))))
    state = reducer.apply(state, event("assistant_delta", eventN = 2, fields = mapOf("text" to JsonPrimitive("lo"))))

    val streaming = state.items.single() as TranscriptItem.Assistant
    assertEquals("Hello", streaming.text)
    assertTrue(streaming.streaming)

    state = reducer.apply(state, event("assistant_committed", eventN = 3, fields = mapOf("text" to JsonPrimitive("Hello world"))))

    val committed = state.items.single() as TranscriptItem.Assistant
    assertEquals("Hello world", committed.text)
    assertFalse(committed.streaming)
    assertEquals(1, state.items.size)
  }

  @Test
  fun `tool call and result pair by call id`() {
    var state = SessionTranscript()
    state =
      reducer.apply(
        state,
        event(
          "tool_call",
          eventN = 1,
          fields =
            mapOf(
              "call_id" to JsonPrimitive("c1"),
              "tool" to JsonPrimitive("read"),
              "arguments" to buildJsonObject { put("path", "a.rs") },
            ),
        ),
      )
    state =
      reducer.apply(
        state,
        event(
          "tool_result",
          eventN = 2,
          fields =
            mapOf(
              "call_id" to JsonPrimitive("c1"),
              "status" to JsonPrimitive("succeeded"),
              "executed" to JsonPrimitive(true),
              "text" to JsonPrimitive("contents"),
            ),
        ),
      )

    val tool = state.items.single() as TranscriptItem.Tool
    assertEquals("c1", tool.callId)
    assertEquals("read", tool.name)
    assertEquals("a.rs", tool.target)
    assertEquals("succeeded", tool.status)
    assertEquals("contents", tool.output)
    assertEquals(ToolOutcome.Ok, classifyToolStatus(tool.status))
  }

  @Test
  fun `tool result with executed false reports not executed`() {
    var state = callTool("c1")
    state =
      reducer.apply(
        state,
        event(
          "result",
          eventN = 2,
          fields =
            mapOf(
              "call_id" to JsonPrimitive("c1"),
              "status" to JsonPrimitive("succeeded"),
              "executed" to JsonPrimitive(false),
              "text" to JsonPrimitive("blocked by policy"),
            ),
        ),
      )

    val tool = state.items.filterIsInstance<TranscriptItem.Tool>().single()
    assertEquals("not executed", tool.status)
    assertEquals(ToolOutcome.Stopped, classifyToolStatus(tool.status))
  }

  @Test
  fun `refused status survives a later neutral frame for the same call`() {
    var state = callTool("c1")
    state =
      reducer.apply(
        state,
        event(
          "tool_result",
          eventN = 2,
          fields =
            mapOf(
              "call_id" to JsonPrimitive("c1"),
              "status" to JsonPrimitive("denied"),
              "executed" to JsonPrimitive(false),
              "text" to JsonPrimitive("denied by policy"),
            ),
        ),
      )
    state =
      reducer.apply(
        state,
        event(
          "tool_result",
          eventN = 3,
          fields =
            mapOf(
              "call_id" to JsonPrimitive("c1"),
              "status" to JsonPrimitive("succeeded"),
              "executed" to JsonPrimitive(true),
              "text" to JsonPrimitive("late frame"),
            ),
        ),
      )

    val tool = state.items.filterIsInstance<TranscriptItem.Tool>().single()
    assertEquals("denied", tool.status)
  }

  @Test
  fun `unpaired tool result becomes a notice instead of disappearing`() {
    val state =
      reducer.apply(
        SessionTranscript(),
        event(
          "tool_result",
          eventN = 1,
          fields =
            mapOf(
              "call_id" to JsonPrimitive("orphan"),
              "status" to JsonPrimitive("ok"),
              "text" to JsonPrimitive("late"),
            ),
        ),
      )

    val notice = state.items.filterIsInstance<TranscriptItem.Notice>().single()
    assertTrue(notice.text.contains("Unpaired"))
    assertFalse(notice.error)
  }

  @Test
  fun `approval response removes the matching gate`() {
    var state = approvalGate("g1")
    assertEquals(1, state.items.filterIsInstance<TranscriptItem.Gate>().size)

    state =
      reducer.apply(
        state,
        event(
          "approve_response",
          eventN = 2,
          fields =
            mapOf(
              "gate_id" to JsonPrimitive("g1"),
              "decision" to JsonPrimitive("allow"),
            ),
        ),
      )

    assertTrue(state.items.filterIsInstance<TranscriptItem.Gate>().isEmpty())
  }

  @Test
  fun `ask request carries options and multiple flag and its response removes it`() {
    var state =
      reducer.apply(
        SessionTranscript(),
        event(
          "ask_request",
          eventN = 1,
          fields =
            mapOf(
              "gate_id" to JsonPrimitive("ask-1"),
              "description" to JsonPrimitive("pick"),
              "options" to buildJsonArray { add(JsonPrimitive("one")); add(JsonPrimitive("two")) },
              "multiple" to JsonPrimitive(true),
            ),
        ),
      )

    val gate = state.items.filterIsInstance<TranscriptItem.Gate>().single().gate
    assertEquals(GateKind.Ask, gate.kind)
    assertEquals(listOf("one", "two"), gate.options)
    assertTrue(gate.multiple)

    state =
      reducer.apply(
        state,
        event(
          "ask_response",
          eventN = 2,
          fields =
            mapOf(
              "gate_id" to JsonPrimitive("ask-1"),
              "answer" to JsonPrimitive("one"),
            ),
        ),
      )

    assertTrue(state.items.filterIsInstance<TranscriptItem.Gate>().isEmpty())
  }

  @Test
  fun `unknown kinds stay out of the transcript and are retained as diagnostics`() {
    val first = event("future_thing", eventN = 1)
    val second = event("another_future", eventN = 2)

    val state = reducer.applyAll(SessionTranscript(), listOf(first, second))

    assertTrue(state.items.isEmpty())
    assertEquals(2, state.diagnostics.size)
    assertEquals("unrecognized daemon event: future_thing", state.diagnostics[0])
    assertEquals("unrecognized daemon event: another_future", state.diagnostics[1])
  }

  @Test
  fun `unsequenced unknown events are all retained`() {
    val state =
      reducer.applyAll(
        SessionTranscript(),
        listOf(event("mystery"), event("mystery")),
      )

    assertEquals(2, state.diagnostics.size)
  }

  @Test
  fun `thinking is projected only when summary is true`() {
    val without =
      event(
        "thinking",
        eventN = 1,
        fields = mapOf("text" to JsonPrimitive("raw reasoning")),
      )
    val with =
      event(
        "thinking",
        eventN = 2,
        fields = mapOf("summary" to JsonPrimitive(true), "text" to JsonPrimitive("summary")),
      )
    val delta =
      event(
        "thinking_delta",
        eventN = 3,
        fields = mapOf("summary" to JsonPrimitive(true), "text" to JsonPrimitive(" more")),
      )

    var state = reducer.apply(SessionTranscript(), without)
    assertTrue(state.items.isEmpty())

    state = reducer.apply(state, with)
    state = reducer.apply(state, delta)

    val thinking = state.items.filterIsInstance<TranscriptItem.Thinking>().single()
    assertEquals("summary more", thinking.text)
  }

  @Test
  fun `turn end seals streaming text and stops the running state`() {
    var state = reducer.apply(SessionTranscript(), event("turn_start", eventN = 1))
    state =
      reducer.apply(
        state,
        event("assistant_delta", eventN = 2, fields = mapOf("text" to JsonPrimitive("partial"))),
      )
    assertTrue(state.running)
    assertTrue(state.streaming)

    state = reducer.apply(state, event("turn_end", eventN = 3, fields = mapOf("stop_reason" to JsonPrimitive("done"))))

    assertFalse(state.running)
    assertFalse(state.streaming)
    assertTrue(state.turnTerminal)
    assertEquals("done", state.stopReason)

    val late =
      reducer.apply(
        state,
        event("assistant_delta", eventN = 4, fields = mapOf("text" to JsonPrimitive(" late"))),
      )
    assertEquals("partial", (late.items.single() as TranscriptItem.Assistant).text)
  }

  @Test
  fun `commit after a tool card replaces the sealed streaming bubble`() {
    var state =
      reducer.apply(
        SessionTranscript(),
        event("assistant_delta", eventN = 1, fields = mapOf("text" to JsonPrimitive("abc"))),
      )
    state = reducer.apply(state, callToolEvent("c1", eventN = 2))
    state =
      reducer.apply(
        state,
        event("assistant_committed", eventN = 3, fields = mapOf("text" to JsonPrimitive("abc"))),
      )

    val assistants = state.items.filterIsInstance<TranscriptItem.Assistant>()
    assertEquals(1, assistants.size)
    assertEquals("abc", assistants.single().text)
    assertEquals(1, state.items.filterIsInstance<TranscriptItem.Tool>().size)
  }

  @Test
  fun `snapshot replays then keeps only the authoritative pending gates`() {
    val replay =
      listOf(
        event("user", journalN = 1, fields = mapOf("text" to JsonPrimitive("hi"))),
        approvalGateEvent("old"),
        approvalGateEvent("keep"),
      )
    val keep =
      PendingGate(
        gateId = "keep",
        sessionId = "s1",
        kind = GateKind.Approval,
        description = "keep me",
        preview = null,
        options = emptyList(),
        multiple = false,
      )
    val snapshot =
      SessionSnapshot(
        session = SessionSummary("s1", "/work/kepik", "Release", "m", true, 9),
        recoveryRequired = true,
        replay = replay,
        liveTail = emptyList(),
        pendingGates = listOf(keep),
        attachedClients = 1,
      )

    val state = reducer.applySnapshot(SessionTranscript(), snapshot)

    val gates = state.items.filterIsInstance<TranscriptItem.Gate>()
    assertEquals(1, gates.size)
    assertEquals("keep", gates.single().gate.gateId)
    assertEquals("Release", state.title)
    assertEquals("m", state.model)
    assertTrue(state.running)
    assertTrue(state.items.any { it is TranscriptItem.Notice && it.error })
  }

  @Test
  fun `duplicate journal frames are applied once`() {
    val frame =
      event("user", journalN = 5, fields = mapOf("text" to JsonPrimitive("once")))

    val state = reducer.applyAll(SessionTranscript(), listOf(frame, frame))

    assertEquals(1, state.items.size)
  }

  @Test
  fun `phase starting and streaming keep the session running`() {
    var state = reducer.apply(SessionTranscript(), event("phase", eventN = 1, fields = mapOf("phase" to JsonPrimitive("starting"))))
    assertTrue(state.running)

    state = reducer.apply(state, event("phase", eventN = 2, fields = mapOf("phase" to JsonPrimitive("streaming"))))
    assertTrue(state.running)

    state = reducer.apply(state, event("phase", eventN = 3, fields = mapOf("phase" to JsonPrimitive("nonsense"))))
    assertEquals("streaming", state.phase)
    assertTrue(state.items.any { it is TranscriptItem.Notice && it.text.contains("nonsense") })
  }

  @Test
  fun `error notice keeps the exact daemon message`() {
    val state =
      reducer.apply(
        SessionTranscript(),
        event(
          "error",
          eventN = 1,
          fields =
            mapOf(
              "text" to JsonPrimitive("provider failed: quota exhausted"),
              "terminal" to JsonPrimitive(true),
            ),
        ),
      )

    val notice = state.items.filterIsInstance<TranscriptItem.Notice>().single()
    assertEquals("provider failed: quota exhausted", notice.text)
    assertTrue(notice.error)
    assertFalse(state.running)
  }

  @Test
  fun `meta updates model and cwd without a transcript row`() {
    val state =
      reducer.apply(
        SessionTranscript(),
        event(
          "meta",
          eventN = 1,
          fields =
            mapOf(
              "model" to JsonPrimitive("claude-sonnet-4.5"),
              "cwd" to JsonPrimitive("/work/kepik"),
            ),
        ),
      )

    assertEquals("claude-sonnet-4.5", state.model)
    assertEquals("/work/kepik", state.cwd)
    assertTrue(state.items.isEmpty())
  }

  @Test
  fun `tool output is bounded`() {
    val boundedReducer = SessionReducer(maxToolOutput = 8)
    var state = callTool("c1", reducer = boundedReducer)
    state =
      boundedReducer.apply(
        state,
        event(
          "tool_result",
          eventN = 2,
          fields =
            mapOf(
              "call_id" to JsonPrimitive("c1"),
              "status" to JsonPrimitive("ok"),
              "text" to JsonPrimitive("0123456789abcdef"),
            ),
        ),
      )

    val tool = state.items.filterIsInstance<TranscriptItem.Tool>().single()
    assertEquals("01234567", tool.output)
    assertTrue(state.items.any { it is TranscriptItem.Notice && it.text.contains("truncated") })
  }

  @Test
  fun `approval request preview and description are kept`() {
    val state = approvalGate("g1")
    val gate = state.items.filterIsInstance<TranscriptItem.Gate>().single().gate
    assertEquals("approve the edit", gate.description)
    assertEquals("+ line", gate.preview)
    assertEquals(GateKind.Approval, gate.kind)
  }

  @Test
  fun `assistant response after a new turn opens a new bubble`() {
    var state = reducer.apply(SessionTranscript(), event("turn_start", eventN = 1))
    state = reducer.apply(state, event("assistant_delta", eventN = 2, fields = mapOf("text" to JsonPrimitive("first"))))
    state = reducer.apply(state, event("turn_end", eventN = 3))
    state = reducer.apply(state, event("turn_start", eventN = 4))
    state = reducer.apply(state, event("assistant_delta", eventN = 5, fields = mapOf("text" to JsonPrimitive("second"))))

    val assistants = state.items.filterIsInstance<TranscriptItem.Assistant>()
    assertEquals(2, assistants.size)
    assertEquals("first", assistants[0].text)
    assertEquals("second", assistants[1].text)
  }

  @Test
  fun `stale live turn frame below the turn boundary is ignored`() {
    var state = reducer.apply(SessionTranscript(), event("turn_start", eventN = 10))
    val stale =
      reducer.apply(
        state,
        event("assistant_delta", eventN = 9, fields = mapOf("text" to JsonPrimitive("stale"))),
      )

    assertTrue(stale.items.isEmpty())
  }

  // -------------------------------------------------------------------------
  // Fixtures
  // -------------------------------------------------------------------------

  private fun event(
    kind: String,
    eventN: Long? = null,
    journalN: Long? = null,
    turnId: String? = null,
    fields: Map<String, JsonElement> = emptyMap(),
  ): WireEvent {
    val payload = buildJsonObject {
      put("session", "s1")
      put("event", kind)
      if (eventN != null) put("event_n", eventN)
      if (journalN != null) put("journal_n", journalN)
      if (turnId != null) put("turn_id", turnId)
      for ((key, value) in fields) put(key, value)
    }
    return WireEvent(
      session = "s1",
      event = kind,
      eventN = eventN,
      journalN = journalN,
      turnId = turnId,
      payload = payload,
    )
  }

  private fun callTool(callId: String, reducer: SessionReducer = this.reducer): SessionTranscript =
    reducer.apply(SessionTranscript(), callToolEvent(callId))

  private fun callToolEvent(callId: String, eventN: Long = 1): WireEvent =
    event(
      "tool_call",
      eventN = eventN,
      fields =
        mapOf(
          "call_id" to JsonPrimitive(callId),
          "tool" to JsonPrimitive("read"),
          "arguments" to buildJsonObject { put("path", "a.rs") },
        ),
    )

  private fun approvalGate(gateId: String): SessionTranscript =
    reducer.apply(SessionTranscript(), approvalGateEvent(gateId))

  private fun approvalGateEvent(gateId: String): WireEvent =
    event(
      "approve_request",
      fields =
        mapOf(
          "gate_id" to JsonPrimitive(gateId),
          "description" to JsonPrimitive("approve the edit"),
          "preview" to JsonPrimitive("+ line"),
        ),
    )
}
