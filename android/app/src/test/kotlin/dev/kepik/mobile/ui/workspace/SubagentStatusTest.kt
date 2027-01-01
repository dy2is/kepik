package dev.kepik.mobile.ui.workspace

import dev.kepik.mobile.data.parseWireEvent
import dev.kepik.mobile.ui.session.SessionReducer
import dev.kepik.mobile.ui.session.SessionTranscript
import dev.kepik.mobile.ui.session.ToolOutcome
import dev.kepik.mobile.ui.session.TranscriptItem
import kotlinx.serialization.json.Json
import kotlinx.serialization.json.JsonPrimitive
import org.junit.Assert.assertEquals
import org.junit.Test

class SubagentStatusTest {
  @Test
  fun childRetryReplacesTheAbandonedDraftBetweenPolls() {
    val reducer = SessionReducer()
    fun row(n: Int, fields: String) = checkNotNull(parseWireEvent(Json.parseToJsonElement(
      """{"session":"child","turn_id":"t","event_n":$n,"journal_n":$n,"event_id":"e_journal_child_$n",$fields}"""
    )))
    fun text(state: SessionTranscript) =
      state.items.filterIsInstance<TranscriptItem.Assistant>().map { it.text }
    val first = reducer.applyAll(SessionTranscript(), listOf(
      row(1, """"event":"turn_start""""),
      row(2, """"event":"provider_request","request_id":"r1""""),
      row(3, """"event":"text","text":"Wrong""""),
    ))
    assertEquals(listOf("Wrong"), text(first))
    val retry = row(5, """"event":"provider_request","request_id":"r2"""")
    assertEquals(
      listOf("Hello"),
      text(reducer.applyAll(first, listOf(retry, row(6, """"event":"text","text":"Hello"""")))),
    )
    // A retry can also answer with a call and no prose.
    val call = reducer.applyAll(first, listOf(
      retry,
      row(7, """"event":"provider_done","request_id":"r2","context_n":5"""),
      row(8, """"event":"assistant","text":"""""),
      row(9, """"event":"action","call_id":"c","name":"read""""),
    ))
    assertEquals(emptyList<String>(), text(call))
  }

  @Test
  fun onlyExplicitChildSuccessIsShownAsSuccess() {
    val reducer = SessionReducer()
    val outcomes = mapOf(
      "aborted" to ToolOutcome.Stopped,
      "completed" to ToolOutcome.Ok,
      "failed" to ToolOutcome.Failed,
      "future" to ToolOutcome.Uncertain,
      null to ToolOutcome.Uncertain,
    )
    for ((status, expected) in outcomes) {
      val raw =
        """{"session":"parent","event":"subagent_finish","event_n":10,"handle":"worker-1",
          "child_session_id":"child","status":${JsonPrimitive(status)},"source":"engine"}"""
      val event = checkNotNull(parseWireEvent(Json.parseToJsonElement(raw)))
      val child = reducer.apply(SessionTranscript(), event).subagents.single()
      assertEquals(expected, classifySubagentStatus(child.status))
      assertEquals(expected, classifySubagentStatus(child.status, finished = true))
    }
    assertEquals(ToolOutcome.Running, classifySubagentStatus("running"))
    assertEquals(ToolOutcome.Uncertain, classifySubagentStatus("running", finished = true))
  }
}
