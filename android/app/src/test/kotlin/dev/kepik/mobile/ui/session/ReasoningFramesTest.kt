package dev.kepik.mobile.ui.session

import dev.kepik.mobile.data.ConnectionState
import dev.kepik.mobile.data.SessionSnapshot
import dev.kepik.mobile.data.SessionSummary
import dev.kepik.mobile.data.WireEvent
import dev.kepik.mobile.data.WireJson
import dev.kepik.mobile.data.parseWireEvent
import org.junit.Assert.assertEquals
import org.junit.Assert.assertFalse
import org.junit.Assert.assertTrue
import org.junit.Test

class ReasoningFramesTest {
  private val reducer = SessionReducer()

  private fun frame(n: Long, fields: String, turn: String = "t"): WireEvent =
    checkNotNull(
      parseWireEvent(
        WireJson.parseToJsonElement(
          """{"session":"s1","event_n":$n,"event_id":"e_$n","turn_id":"$turn",$fields}""",
        ),
      ),
    )

  private fun raw(n: Long, text: String, id: String = "r1", elapsed: Long? = null) =
    frame(
      n,
      """"event":"thinking","text":"$text","response_id":"$id","summary":false,"reasoning":"raw"""" +
        (elapsed?.let { ""","elapsed_ms":$it""" } ?: ""),
    )

  private fun rows(state: SessionTranscript) = state.items.filterIsInstance<TranscriptItem.Thinking>()

  private fun run(vararg events: WireEvent) = reducer.applyAll(SessionTranscript(running = true), events.toList())

  @Test
  fun rawReasoningIsShownAndGrowsOneRow() {
    val row = rows(run(raw(1, "One ", elapsed = 400), raw(2, "two", elapsed = 1200))).single()
    assertEquals("One two", row.text)
    assertFalse(row.summary)
    assertTrue(row.live)
    assertEquals(1200L, row.elapsedMs)
    assertEquals("r1", row.responseId)
  }

  @Test
  fun anythingNotMarkedRawOrSummaryStaysHidden() {
    val marks =
      listOf(
        """"summary":false""",
        """"summary":false,"reasoning":"encrypted"""",
        """"summary":false,"reasoning":true""",
        """"summary":"yes"""",
        """"summary":1""",
        """"summary":"false","reasoning":"raw"""",
        """"reasoning":"raw"""",
        """"text2":"x"""",
      )
    for (mark in marks) {
      val state = run(frame(1, """"event":"thinking","text":"hidden","response_id":"r1",$mark"""))
      assertTrue(mark, state.items.isEmpty())
    }
  }

  @Test
  fun aSummaryAndRawReasoningOfOneResponseKeepSeparateRows() {
    val summary = frame(2, """"event":"thinking","text":"Short","response_id":"r1","summary":true""")
    val rows = rows(run(raw(1, "Long"), summary))
    assertEquals(listOf("Long" to false, "Short" to true), rows.map { it.text to it.summary })
    assertEquals(2, rows.map { it.id }.distinct().size)
  }

  @Test
  fun aProviderIdCannotImpersonateAnotherRequestsRawChannel() {
    val summary = frame(2, """"event":"thinking","text":"Short","response_id":"r1:raw","summary":true""")
    val rows = rows(run(raw(1, "Long"), summary))
    assertEquals(listOf("Long" to false, "Short" to true), rows.map { it.text to it.summary })
    assertEquals(2, rows.map { it.id }.distinct().size)
  }

  @Test
  fun onlyTheExplicitTextFieldIsPublic() {
    val otherFields = listOf(""""message":"private"""", """"text":1""", """"text":true""")
    for (fields in otherFields) {
      val state = run(frame(1, """"event":"thinking","summary":false,"reasoning":"raw",$fields"""))
      assertTrue(fields, rows(state).isEmpty())
    }
  }

  @Test
  fun aLateSmallerTimeNeverMovesTheClockBack() {
    assertEquals(3000L, rows(run(raw(1, "a", elapsed = 3000), raw(2, "b", elapsed = 900), raw(3, "c"))).single().elapsedMs)
  }

  @Test
  fun reasoningEndsWithTextAToolAnErrorACancelOrTheTurn() {
    val ends =
      listOf(
        """"event":"text","text":"Hi"""",
        """"event":"tool_call","call_id":"c","name":"read","args":{}""",
        """"event":"provider_done","request_id":"r1"""",
        """"event":"provider_error","request_id":"r1","message":"no"""",
        """"event":"provider_cancelled"""",
        """"event":"error","message":"no"""",
        """"event":"turn_end","stop_reason":"done"""",
      )
    for (end in ends) {
      val state = run(raw(1, "Hm"), frame(2, end))
      assertFalse(end, rows(state).single().live)
      assertEquals(end, "Hm", rows(state).single().text)
    }
    assertTrue(rows(run(raw(1, "Hm"), frame(2, """"event":"text","text":"""""))).single().live)
    assertTrue(rows(run(raw(1, "Hm"), frame(2, """"event":"note","text":"n""""))).single().live)
  }

  @Test
  fun theEndOfAnotherRequestDoesNotEndThisReasoning() {
    val state = run(raw(1, "Hm", id = "r2"), frame(2, """"event":"provider_done","request_id":"r1""""))
    assertTrue(rows(state).single().live)
  }

  @Test
  fun aNewRequestEndsTheReasoningBeforeIt() {
    val rows = rows(run(raw(1, "a", id = "r1"), raw(2, "b", id = "r2")))
    assertEquals(listOf(false, true), rows.map { it.live })
  }

  @Test
  fun aConversationThatIsNotRunningHasNoLiveReasoning() {
    fun attach(running: Boolean): TranscriptItem.Thinking {
      val snapshot =
        SessionSnapshot(
          session = SessionSummary("s1", "/work", "Chat", "m", running, 1),
          recoveryRequired = false,
          replay = listOf(raw(1, "Hm")),
          liveTail = emptyList(),
          pendingGates = emptyList(),
          attachedClients = 1,
        )
      return rows(reducer.applySnapshot(SessionTranscript(), snapshot)).single()
    }
    assertFalse(attach(running = false).live)
    assertTrue(attach(running = true).live)
  }

  @Test
  fun composerFactsFollowTheModelAndAnOlderModelRowClearsThem() {
    fun meta(n: Long, model: String, composer: String = "") =
      frame(n, """"event":"meta","model":"$model"$composer""")
    val facts = ""","composer":{"inputs":{"vision":{"value":false,"source":"service","sendable":true}}}"""
    val known = run(meta(1, "a", facts))
    assertEquals(false, known.composerInputs?.vision?.value)
    assertEquals(known.composerInputs, reducer.apply(known, meta(2, "a")).composerInputs)
    assertEquals(null, reducer.apply(known, meta(2, "b")).composerInputs)
    val changed = reducer.apply(known, frame(2, """"event":"meta","provider":"custom-2","model":"a""""))
    assertEquals(null, changed.composerInputs)
  }
}
