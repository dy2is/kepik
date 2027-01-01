package dev.kepik.mobile.ui.session

import dev.kepik.mobile.data.GateKind
import dev.kepik.mobile.data.PendingGate
import dev.kepik.mobile.data.PlanStepStatus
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
  fun `same socket reattach preserves cutoff and repeated tail matches across reconnect`() {
    val text = mapOf("event_id" to JsonPrimitive("e_s1_21"), "text" to JsonPrimitive("Hi"))
    val start = event("turn_start", eventN = 20, turnId = "t")
    val live = event("text", eventN = 21, turnId = "t", fields = text)
    val tail = event("text", eventN = 21, journalN = 4, turnId = "t", fields = text)
    val snapshot =
      SessionSnapshot(
        session = SessionSummary("s1", "/work", "Chat", "m", true, 4),
        recoveryRequired = false,
        replay = emptyList(),
        liveTail = listOf(tail),
        pendingGates = emptyList(),
        attachedClients = 1,
      )
    val before = reducer.applyAll(SessionTranscript(), listOf(start, live))
    val repeated = reducer.applySnapshot(before, snapshot)
    val delayed = event("text", eventN = 19, turnId = "old", fields = mapOf("text" to JsonPrimitive("stale")))
    assertEquals(20L, repeated.turnStartEventN)
    assertEquals(before.items, reducer.apply(repeated, delayed).items)
    val resumed = reducer.applySnapshot(reducer.onReconnect(repeated), snapshot)
    val next = event("text", eventN = 22, turnId = "t", fields = mapOf("text" to JsonPrimitive("!")))
    val state = reducer.applyAll(resumed, listOf(live, next, next))
    assertEquals("Hi!", (state.items.single() as TranscriptItem.Assistant).text)
  }

  @Test
  fun `turnless live notes get fresh keys after reconnect while journal notes dedupe`() {
    val fields = mapOf("text" to JsonPrimitive("note"))
    val durable = event("note", eventN = 3, journalN = 3, fields = fields)
    val live = event("note", eventN = 5, fields = fields + ("event_id" to JsonPrimitive("e_s1_5")))
    val first = reducer.applyAll(SessionTranscript(), listOf(durable, live, live))
    val second = reducer.applyAll(reducer.onReconnect(first), listOf(durable, live, live))
    assertEquals(3, second.items.size)
    assertEquals(3, second.items.map { it.stableId() }.distinct().size)
    assertEquals(3L, second.lastJournalN)
  }

  @Test
  fun `replay echoes cannot discard a live delta or a distinct durable commit at the same number`() {
    val start = event("turn_start", eventN = 9, journalN = 9, turnId = "t")
    val delta = event("text", eventN = 8, turnId = "t", fields = mapOf("text" to JsonPrimitive("Hi")))
    val next = event("text", eventN = 9, turnId = "t", fields = mapOf("text" to JsonPrimitive("!")))
    val partial = reducer.applyAll(SessionTranscript(), listOf(start, delta, next, next))
    assertEquals("Hi!", (partial.items.single() as TranscriptItem.Assistant).text)
    assertEquals(setOf(8L, 9L), partial.seenEventNs)
    assertEquals(setOf(9L), partial.seenJournalNs)

    val live = event("phase", eventN = 10, turnId = "t")
    val committed =
      event("assistant", eventN = 10, journalN = 10, turnId = "t", fields = mapOf("text" to JsonPrimitive("Hi there!")))
    val end = event("turn_end", eventN = 11, journalN = 11, turnId = "t")
    val closed = reducer.applyAll(partial, listOf(live, committed, committed, end))
    assertEquals("Hi there!", (closed.items.single() as TranscriptItem.Assistant).text)
    assertTrue(closed.turnTerminal)
    assertFalse(closed.streaming)
    assertEquals(10L, closed.lastEventN)
    assertEquals(11L, closed.lastJournalN)
  }

  private fun reasoning(n: Long, response: String, text: String, row: Long? = null) =
    event(
      "thinking",
      eventN = n,
      journalN = row,
      turnId = "t",
      fields =
        mapOf(
          "event_id" to JsonPrimitive("e_s1_$n"),
          "summary" to JsonPrimitive(true),
          "response_id" to JsonPrimitive(response),
          "text" to JsonPrimitive(text),
        ),
    )

  @Test
  fun `daemon thinking fragments append per response and survive every disconnect once`() {
    val start = event("turn_start", eventN = 4, turnId = "t")
    val live =
      listOf(
        reasoning(5, "r1", "One "),
        reasoning(6, "r1", "two "),
        reasoning(7, "r1", "two "),
        reasoning(8, "r1", "three"),
        reasoning(10, "r2", "Four"),
      )
    // The journal names each group after its last fragment. Attach sends both copies.
    val spool =
      listOf(
        reasoning(7, "r1", "One two two ", row = 20),
        reasoning(8, "r1", "three", row = 21),
        reasoning(10, "r2", "Four", row = 23),
      )
    val snapshot =
      SessionSnapshot(
        session = SessionSummary("s1", "/work", "Chat", "m", true, 23),
        recoveryRequired = false,
        replay = spool,
        liveTail = spool,
        pendingGates = emptyList(),
        attachedClients = 1,
      )
    fun texts(state: SessionTranscript) = state.items.map { (it as TranscriptItem.Thinking).text }
    assertEquals(
      listOf("One two two three", "Four"),
      texts(reducer.applyAll(SessionTranscript(), listOf(start) + live)),
    )
    for (cut in 0..live.size) {
      // A fragment lost before the disconnect is repaired by its group.
      for (lost in listOf(null, live[1])) {
        val seen = reducer.applyAll(SessionTranscript(), listOf(start) + live.take(cut).filter { it != lost })
        var state = reducer.applySnapshot(reducer.onReconnect(seen), snapshot)
        state = reducer.applySnapshot(state, snapshot)
        // A delayed broadcast is already covered by its group.
        state = reducer.applyAll(state, listOf(live[3], reasoning(11, "r2", " five")))
        assertEquals("Cut $cut", listOf("One two two three", "Four five"), texts(state))
      }
    }
  }

  @Test
  fun `a journaled note claims its live copy once within the turn`() {
    fun note(text: String) = mapOf("text" to JsonPrimitive(text))
    val peer =
      mapOf(
        "from_name" to JsonPrimitive("Ada"),
        "to_name" to JsonPrimitive("Bo"),
        "text" to JsonPrimitive("Use v2"),
      )
    // Live frames name the turn, their journal rows do not.
    val live =
      listOf(
        event("turn_start", eventN = 4, turnId = "t"),
        event("note", eventN = 5, turnId = "t", fields = note("Retrying")),
        event("subagent_message", eventN = 6, turnId = "t", fields = peer),
      )
    // The second "Retrying" row was written while the client was away.
    val rows =
      listOf(
        event("note", eventN = 12, journalN = 12, fields = note("Retrying")),
        event("subagent_message", eventN = 13, journalN = 13, fields = peer),
        event("note", eventN = 14, journalN = 14, fields = note("Retrying")),
      )
    fun texts(state: SessionTranscript) = state.items.map { (it as TranscriptItem.Notice).text }
    val seen = reducer.onReconnect(reducer.applyAll(SessionTranscript(), live))
    val restored = reducer.applyAll(seen, rows + rows)
    assertEquals(listOf("Retrying", "Ada \u2192 Bo: Use v2", "Retrying"), texts(restored))
    // An unclaimed live note cannot hide the same note of a later turn.
    val later =
      reducer.applyAll(
        restored,
        listOf(
          event("note", eventN = 7, turnId = "t", fields = note("Again")),
          event("turn_start", eventN = 30, journalN = 30, turnId = "next"),
          event("note", eventN = 31, journalN = 31, fields = note("Again")),
        ),
      )
    assertEquals(listOf("Again", "Again"), texts(later).drop(3))
  }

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
  fun `error notice explains the failure and keeps the exact daemon message as detail`() {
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
    assertEquals("The service returned an error. Continue here to try again.", notice.text)
    assertEquals("provider failed: quota exhausted", notice.detail)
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
  fun `meta preserves null cwd for managed spaces and updates provider from connection`() {
    val managedByFlag =
      reducer.apply(
        SessionTranscript(),
        event(
          "meta",
          eventN = 1,
          fields =
            mapOf(
              "model" to JsonPrimitive("gpt-5.4"),
              "connection" to JsonPrimitive("openai"),
              "cwd" to JsonPrimitive("/private/opaque"),
              "managed_space" to JsonPrimitive(true),
            ),
        ),
      )
    assertEquals("gpt-5.4", managedByFlag.model)
    assertEquals("openai", managedByFlag.provider)
    assertNull(managedByFlag.cwd)

    val managedByPath =
      reducer.apply(
        managedByFlag,
        event(
          "meta",
          eventN = 2,
          fields =
            mapOf(
              "connection" to JsonPrimitive("openrouter"),
              "cwd" to JsonPrimitive("/home/alex/.kepik/conversations/0123456789abcdef0123456789abcdef"),
            ),
        ),
      )
    assertEquals("openrouter", managedByPath.provider)
    assertNull(managedByPath.cwd)

    val explicitWorkspace =
      reducer.apply(
        managedByPath,
        event(
          "meta",
          eventN = 3,
          fields =
            mapOf(
              "connection" to JsonPrimitive("anthropic"),
              "cwd" to JsonPrimitive("/work/kepik"),
            ),
        ),
      )
    assertEquals("anthropic", explicitWorkspace.provider)
    assertEquals("/work/kepik", explicitWorkspace.cwd)

    val partialMeta =
      reducer.apply(
        explicitWorkspace,
        event(
          "meta",
          eventN = 4,
          fields = mapOf("model" to JsonPrimitive("claude-opus-4.1")),
        ),
      )
    assertEquals("claude-opus-4.1", partialMeta.model)
    assertEquals("anthropic", partialMeta.provider)
    assertEquals("/work/kepik", partialMeta.cwd)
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

  @Test
  fun `todo and structured note events update plan state live`() {
    var state =
      reducer.apply(
        SessionTranscript(),
        event(
          "todo",
          eventN = 1,
          fields =
            mapOf(
              "items" to
                buildJsonArray {
                  add(buildJsonObject { put("id", "s1"); put("text", "Step 1"); put("status", "done") })
                  add(buildJsonObject { put("id", "s2"); put("text", "Step 2"); put("status", "active") })
                },
              "notes" to
                buildJsonArray {
                  add(buildJsonObject { put("id", 1); put("text", "Keep compat"); put("kind", "constraint") })
                },
            ),
        ),
      )

    assertEquals(2, state.plan.steps.size)
    assertEquals(1, state.plan.completedCount)
    assertEquals("Step 2", state.plan.activeStep?.text)
    assertEquals(1, state.plan.notes.size)

    // Structured note array updates plan.notes without emitting a transcript notice.
    state =
      reducer.apply(
        state,
        event(
          "note",
          eventN = 2,
          fields =
            mapOf(
              "items" to
                buildJsonArray {
                  add(buildJsonObject { put("id", 1); put("text", "Keep compat") })
                  add(buildJsonObject { put("id", 2); put("text", "Tests pass") })
                },
            ),
        ),
      )

    assertEquals(2, state.plan.notes.size)
    assertEquals(2, state.plan.steps.size)
    assertTrue(state.items.isEmpty())
  }

  @Test
  fun `turn end and turn suspend clear pending gates`() {
    var state = approvalGate("g1")
    assertEquals(1, state.pendingGates.size)

    state = reducer.apply(state, event("turn_end", eventN = 2))
    assertTrue(state.pendingGates.isEmpty())

    state = approvalGate("g2")
    assertEquals(1, state.pendingGates.size)
    state = reducer.apply(state, event("turn_suspend", eventN = 3))
    assertTrue(state.pendingGates.isEmpty())
  }

  @Test
  fun `rich tool target extraction covers exec grep mcp and plan tools`() {
    val events =
      listOf(
        toolEvent("c1", "exec", buildJsonObject { put("cmd", "cargo test -p kepik-daemon") }, 1),
        toolEvent("c2", "grep", buildJsonObject { put("pattern", "fn main") }, 2),
        toolEvent(
          "c3",
          "mcp_call",
          buildJsonObject { put("server", "github"); put("tool", "list_issues") },
          3,
        ),
        toolEvent("c4", "mcp_search", buildJsonObject { put("query", "pull request") }, 4),
        toolEvent("c5", "load_skill", buildJsonObject { put("name", "pdf") }, 5),
        toolEvent(
          "c6",
          "update_plan",
          buildJsonObject {
            put("steps", buildJsonArray { add(buildJsonObject { put("text", "A") }); add(buildJsonObject { put("text", "B") }) })
          },
          6,
        ),
      )

    val state = reducer.applyAll(SessionTranscript(), events)
    val tools = state.items.filterIsInstance<TranscriptItem.Tool>()

    assertEquals("cargo test -p kepik-daemon", tools[0].target)
    assertEquals("fn main", tools[1].target)
    assertEquals("github/list_issues", tools[2].target)
    assertEquals("pull request", tools[3].target)
    assertEquals("pdf", tools[4].target)
    assertEquals("2 steps", tools[5].target)
  }

  @Test
  fun `subagent and context and queue live events update transcript state`() {
    var state =
      reducer.applyAll(
        SessionTranscript(),
        listOf(
          event(
            "subagent_spawn",
            eventN = 1,
            fields = mapOf("handle" to JsonPrimitive("worker-1"), "role" to JsonPrimitive("Explorer"), "task" to JsonPrimitive("Scan repo")),
          ),
          event(
            "subagent_progress",
            eventN = 2,
            fields = mapOf("handle" to JsonPrimitive("worker-1"), "status" to JsonPrimitive("running"), "active_tool" to JsonPrimitive("grep")),
          ),
          event(
            "provider_done",
            eventN = 3,
            fields = mapOf("model" to JsonPrimitive("gpt-5.4"), "context_window" to JsonPrimitive(100_000), "context_usage" to buildJsonObject { put("input_tokens", 25_000) }),
          ),
          event(
            "queue_added",
            eventN = 4,
            fields =
              mapOf(
                "queue" to
                  buildJsonArray {
                    add(buildJsonObject { put("qid", "q1"); put("text", "Follow up"); put("mode", "seam"); put("state", "queued") })
                  },
              ),
          ),
        ),
      )

    assertEquals(1, state.subagents.size)
    assertEquals("Explorer", state.subagents[0].role)
    assertEquals("grep", state.subagents[0].lastTool)
    assertEquals("Scan repo", state.subagents[0].summary)
    assertEquals(25_000L, state.context?.usedTokens)
    assertEquals(0.25f, state.context?.percent!!, 0.0001f)
    assertEquals(1, state.queuedItems.size)
    assertEquals(1, state.queuedCount)

    state =
      reducer.apply(
        state,
        event(
          "subagent_finish",
          eventN = 5,
          fields = mapOf("handle" to JsonPrimitive("worker-1"), "status" to JsonPrimitive("completed")),
        ),
      )
    assertEquals("completed", state.subagents[0].status)
  }

  @Test
  fun `groupTranscriptEntries collapses consecutive settled tools and preserves running tools`() {
    val settled1 = TranscriptItem.Tool("tool:1", "1", "read", "a.kt", "ok", "a")
    val settled2 = TranscriptItem.Tool("tool:2", "2", "grep", "foo", "ok", "b")
    val running = TranscriptItem.Tool("tool:3", "3", "exec", "gradle", "running", null)
    val settled3 = TranscriptItem.Tool("tool:4", "4", "write", "b.kt", "ok", "c")
    val user = TranscriptItem.User("u1", "go")

    val entries = groupTranscriptEntries(listOf(user, settled1, settled2, running, settled3))

    assertEquals(4, entries.size)
    assertTrue(entries[0] is TranscriptEntry.Single)
    val burst = entries[1] as TranscriptEntry.ToolBurst
    assertEquals(2, burst.tools.size)
    assertEquals("tool:3", (entries[2] as TranscriptEntry.Single).item.stableId())
    assertEquals("tool:4", (entries[3] as TranscriptEntry.Single).item.stableId())
  }

  @Test
  fun `user attachments and provider_request preserve context and subagent identity`() {
    var state =
      reducer.applyAll(
        SessionTranscript(),
        listOf(
          event(
            "user",
            eventN = 1,
            turnId = "t1",
            fields =
              mapOf(
                "text" to JsonPrimitive("Inspect screenshot"),
                "attachments" to
                  buildJsonArray {
                    add(
                      buildJsonObject {
                        put("name", "shot.png")
                        put("relative_path", "attachments-abc1234567/shot.png")
                        put("media_type", "image/png")
                        put("size_bytes", 1024)
                        put("is_image", true)
                      }
                    )
                  },
              ),
          ),
          event(
            "provider_done",
            eventN = 2,
            turnId = "t1",
            fields =
              mapOf(
                "model" to JsonPrimitive("gpt-5.4"),
                "context_window" to JsonPrimitive(200_000),
                "context_usage" to buildJsonObject { put("input_tokens", 28_840) },
              ),
          ),
          event(
            "provider_request",
            eventN = 3,
            turnId = "t1",
            fields = mapOf("model" to JsonPrimitive("gpt-5.4")),
          ),
          event(
            "subagent_spawn",
            eventN = 4,
            turnId = "t1",
            fields =
              mapOf(
                "handle" to JsonPrimitive("w_1"),
                "name" to JsonPrimitive("Jasper"),
                "role" to JsonPrimitive("Auditor"),
                "child_session_id" to JsonPrimitive("s_child_1"),
                "objective" to JsonPrimitive("Audit relay scripts"),
              ),
          ),
          event(
            "error",
            eventN = 5,
            turnId = "t1",
            fields = mapOf("text" to JsonPrimitive("provider HTTP 400"), "terminal" to JsonPrimitive(true)),
          ),
          event(
            "turn_end",
            eventN = 6,
            turnId = "t1",
            fields = mapOf("stop_reason" to JsonPrimitive("error")),
          ),
        ),
      )

    val user = state.items.filterIsInstance<TranscriptItem.User>().single()
    assertEquals(1, user.attachments.size)
    assertEquals("shot.png", user.attachments.single().name)
    assertTrue(user.attachments.single().isImage)

    // provider_request without context_usage must NOT wipe previous context percentage.
    assertEquals(28_840L, state.context?.usedTokens)
    assertEquals(200_000L, state.context?.contextWindow)
    assertEquals("14.42%", dev.kepik.mobile.data.formatContextPercent(state.context?.percent!!))

    val sub = state.subagents.single()
    assertEquals("Jasper", sub.name)
    assertEquals("s_child_1", sub.childSessionId)
    assertEquals("Audit relay scripts", sub.objective)

    assertTrue(state.canResumeTurn)
    assertTrue(state.reportableError)
    assertEquals("t1", state.latestClosedTurnId)

    // Subsequent subagent_message emits a readable notice without duplicating subagent entries.
    state =
      reducer.apply(
        state,
        event(
          "subagent_message",
          eventN = 7,
          fields =
            mapOf(
              "from_name" to JsonPrimitive("Jasper"),
              "to_name" to JsonPrimitive("Kepik"),
              "text" to JsonPrimitive("Found 2 issues"),
            ),
        ),
      )
    assertEquals(1, state.subagents.size)
    assertTrue(
      state.items.any { it is TranscriptItem.Notice && it.text.contains("Jasper") && it.text.contains("Found 2 issues") },
    )
  }

  private fun toolEvent(
    callId: String,
    toolName: String,
    arguments: JsonObject,
    eventN: Long,
  ): WireEvent =
    event(
      "tool",
      eventN = eventN,
      fields =
        mapOf(
          "call_id" to JsonPrimitive(callId),
          "tool" to JsonPrimitive(toolName),
          "arguments" to arguments,
        ),
    )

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
