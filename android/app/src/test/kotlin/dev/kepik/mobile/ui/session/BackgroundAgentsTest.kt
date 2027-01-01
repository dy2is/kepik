package dev.kepik.mobile.ui.session

import dev.kepik.mobile.data.SessionSnapshot
import dev.kepik.mobile.data.SessionSummary
import dev.kepik.mobile.data.WireEvent
import dev.kepik.mobile.data.WireJson
import dev.kepik.mobile.data.parseWireEvent
import java.util.Locale
import kotlinx.serialization.json.JsonPrimitive
import org.junit.After
import org.junit.Assert.assertEquals
import org.junit.Assert.assertFalse
import org.junit.Assert.assertTrue
import org.junit.Before
import org.junit.Test

/** Agents that work beside the main chat: `spawn` returns at once and `wait_agent` collects. */
class BackgroundAgentsTest {
  private val reducer = SessionReducer()
  private val locale = Locale.getDefault()
  private var n = 0L

  @Before fun french() = Locale.setDefault(Locale.FRANCE)

  @After fun restore() = Locale.setDefault(locale)

  private fun live(fields: String): WireEvent {
    n++
    return checkNotNull(parseWireEvent(WireJson.parseToJsonElement("""{"session":"s","turn_id":"t","event_n":$n,$fields}""")))
  }

  private fun journal(fields: String): WireEvent {
    n++
    return checkNotNull(
      parseWireEvent(WireJson.parseToJsonElement("""{"session":"s","turn_id":"t","event_n":$n,"journal_n":$n,$fields}""")),
    )
  }

  private fun SessionTranscript.with(vararg events: WireEvent) = reducer.applyAll(this, events.toList())

  private fun launch(name: String, handle: String) =
    arrayOf(
      live(""""event":"tool","call_id":"c_$handle","tool":"spawn","arguments":{"task":"Look","name":"x"}"""),
      live(""""event":"subagent_spawn","call_id":"c_$handle","handle":"$handle","name":"$name","child_session_id":"s_$handle","task":"Look""""),
      live(
        """"event":"result","call_id":"c_$handle","tool":"spawn","status":"succeeded","executed":true,
          "text":"{\"id\":\"$handle\",\"status\":\"started\"}",
          "meta":{"launched":true,"subagent_handle":"$handle","child_session_id":"s_$handle"}""",
      ),
    )

  private fun finish(handle: String, status: String) =
    live(""""event":"subagent_finish","handle":"$handle","status":"$status"""")

  private fun started() =
    SessionTranscript().with(live(""""event":"turn_start""""), *launch("Joy", "sub_1"), *launch("Clara", "sub_2"))

  private fun tool(state: SessionTranscript, call: String) =
    state.items.filterIsInstance<TranscriptItem.Tool>().single { it.callId == call }

  private fun outcome(state: SessionTranscript, call: String) = classifyToolStatus(tool(state, call).status)

  @Test
  fun aLaunchReceiptMeansStartedAndTheRowFollowsItsAgent() {
    val state = started()
    assertEquals(ToolOutcome.Running, outcome(state, "c_sub_1"))
    assertEquals("Joy", tool(state, "c_sub_1").target)
    assertEquals("sub_1\ns_sub_1", tool(state, "c_sub_1").output)
    val done = state.with(finish("sub_1", "completed"), finish("sub_2", "failed"))
    assertEquals(ToolOutcome.Ok, outcome(done, "c_sub_1"))
    assertEquals(ToolOutcome.Failed, outcome(done, "c_sub_2"))
  }

  @Test
  fun noAgentKeepsRunningAfterItsTurn() {
    fun idle(state: SessionTranscript) {
      assertTrue(state.subagents.all { classifyToolStatus(it.status) == ToolOutcome.Stopped })
      assertEquals(ToolOutcome.Stopped, outcome(state, "c_sub_1"))
    }
    val running = started()
    val ended = running.with(live(""""event":"turn_end","stop_reason":"completed""""))
    idle(ended)
    idle(running.with(live(""""event":"error","text":"boom","terminal":true""")))
    idle(running.with(live(""""event":"turn_start","text":"next"""")))
    idle(ended.with(live(""""event":"subagent_progress","handle":"sub_1","status":"running","active_tool":"read"""")))
    // The agent's own word still wins when it comes late.
    val late = ended.with(finish("sub_1", "completed"))
    assertEquals("completed", late.subagents.first().status)
    assertEquals(ToolOutcome.Ok, outcome(late, "c_sub_1"))
  }

  @Test
  fun aSessionThatIsNotRunningHasNoRunningAgent() {
    fun attach(running: Boolean) =
      reducer.applySnapshot(
        reducer.onReconnect(started().with(live(""""event":"tool","call_id":"w","tool":"wait_agent","arguments":{}"""))),
        SessionSnapshot(
          session = SessionSummary("s", "/work", "Chat", "m", running, 100),
          recoveryRequired = false,
          replay = emptyList(),
          liveTail = emptyList(),
          pendingGates = emptyList(),
          attachedClients = 1,
        ),
      )
    assertEquals(listOf("running", "running"), attach(running = true).subagents.map { it.status })
    val state = attach(running = false)
    assertEquals(listOf("interrupted", "interrupted"), state.subagents.map { it.status })
    assertEquals(ToolOutcome.Stopped, outcome(state, "c_sub_2"))
    assertEquals(ToolOutcome.Stopped, outcome(state, "w"))
    // After a crash, the recovery says how each lost agent ended.
    val settled = state.with(journal(""""event":"subagent_finish","handle":"sub_1","status":"aborted","error":"Kepik stopped""""))
    assertEquals(listOf("aborted", "interrupted"), settled.subagents.map { it.status })
    assertEquals("Kepik stopped", settled.subagents.first().summary)
  }

  @Test
  fun aWaitNamesItsAgentsAndItsJsonIsNeverShown() {
    fun wait(call: String, arguments: String) =
      live(""""event":"tool","call_id":"$call","tool":"wait_agent","arguments":$arguments""")
    var state =
      started().with(
        wait("one", """{"id":"sub_1"}"""),
        wait("two", """{"ids":["sub_2","sub_9"],"timeout_ms":5}"""),
        wait("all", "{}"),
      )
    assertEquals(listOf("Joy", "Clara, sub_9", "tous les agents"), listOf("one", "two", "all").map { tool(state, it).target })

    fun result(call: String, text: String) =
      live(""""event":"result","call_id":"$call","tool":"wait_agent","status":"succeeded","text":${JsonPrimitive(text)}""")
    state =
      state.with(
        result(
          "all",
          """{"state":"timeout","reports":[{"id":"sub_1","status":"succeeded","text":"Found **two** bugs."}],"pending":["sub_2"],"more":["sub_9"]}""",
        ),
        result("one", """{"state":"ready","reports":[{"id":"sub_1","""),
        result("two", "Use one known id."),
      )
    assertEquals(
      "L’attente a atteint sa limite de temps.\n\n**Joy** · `sub_1`\n\nFound **two** bugs.\n\n" +
        "Aussi terminés : **sub_9** · `sub_9`\n\nEncore au travail : **Clara** · `sub_2`",
      tool(state, "all").output,
    )
    assertFalse(tool(state, "one").output!!.contains("{"))
    assertEquals("Use one known id.", tool(state, "two").output)
    val none = state.with(wait("none", "{}"), result("none", """{"state":"ready","reports":[],"pending":[]}"""))
    assertEquals("Aucun nouveau rapport.", tool(none, "none").output)
  }

  @Test
  fun collectedReportsAreOneShortLine() {
    fun notices(state: SessionTranscript) = state.items.filterIsInstance<TranscriptItem.Notice>().map { it.text }
    val fields =
      """"event":"subagent_message","source":"collected","direction":"received","ids":["sub_1","sub_2"],"names":["Joy","Clara"]"""
    // The journal copy of a line already shown live adds nothing.
    assertEquals(listOf("Rapports reçus : Joy, Clara"), notices(started().with(live(fields), journal(fields))))

    val old = """{"reports":[{"id":"sub_1","status":"succeeded","text":"secret-free"},{"id":"sub_7","text":"x"}],"pending":[]}"""
    val legacy =
      journal(""""event":"subagent_message","direction":"received","from_name":"wait_agent","text":${JsonPrimitive(old)}""")
    assertEquals(listOf("Rapports reçus : Joy, sub_7"), notices(started().with(legacy)))
  }
}
