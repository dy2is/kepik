package dev.kepik.mobile.ui.session

import dev.kepik.mobile.data.SessionSnapshot
import dev.kepik.mobile.data.SessionSummary
import dev.kepik.mobile.data.WireEvent
import dev.kepik.mobile.data.parseWireEvent
import kotlinx.serialization.json.Json
import org.junit.Assert.assertEquals
import org.junit.Assert.assertFalse
import org.junit.Assert.assertNotNull
import org.junit.Test

class AttachOverlapTest {
  private val reducer = SessionReducer()

  private fun frame(turn: String, n: Int, fields: String, row: Int? = null): WireEvent {
    val identity =
      if (row == null) """"event_id":"e_s1_$n""""
      else """"event_id":"e_journal_s1_$row","journal_n":$row"""
    val raw = """{"session":"s1","turn_id":"$turn","event_n":$n,$identity,$fields}"""
    return checkNotNull(parseWireEvent(Json.parseToJsonElement(raw)))
  }

  private fun snapshot(vararg rows: WireEvent) =
    SessionSnapshot(
      session = SessionSummary("s1", "/work", "Chat", "m", false, checkNotNull(rows.last().journalN)),
      recoveryRequired = false,
      replay = rows.toList(),
      liveTail = emptyList(),
      pendingGates = emptyList(),
      attachedClients = 1,
    )

  private fun live(turn: String, start: Int) = listOf(
    frame(turn, 1, """"event":"turn_start","context_boundary_n":$start"""),
    frame(turn, 3, """"event":"user","text":"Again","accepted_event_n":${start + 1}""", start + 1),
    frame(turn, 6, """"event":"text","text":"Same""""),
    frame(turn, 10, """"event":"assistant_committed","text":"Same""""),
    frame(turn, 11, """"event":"turn_end","reason":"done""""),
  )

  private fun replay(turn: String, start: Int) = listOf(
    frame(turn, start, """"event":"turn_start"""", start),
    frame(turn, start + 1, """"event":"user","text":"Again"""", start + 1),
    frame(turn, start + 5, """"event":"assistant","text":"Same"""", start + 5),
    frame(turn, start + 6, """"event":"turn_end","reason":"done"""", start + 6),
  )

  @Test
  fun fullReplayAfterIncrementalReconnectDoesNotReopenCompletedTurns() {
    val first = reducer.applyAll(SessionTranscript(), live("a", 1))
    val suffix = snapshot(*replay("a", 1).drop(2).toTypedArray())
    val resumed = reducer.applySnapshot(reducer.onReconnect(first), suffix)
    val second = reducer.applyAll(resumed, live("b", 8))
    val full = snapshot(*(replay("a", 1) + replay("b", 8)).toTypedArray())
    val attached = reducer.applySnapshot(second, full)
    assertEquals(second.items, attached.items)
    assertEquals(4, attached.items.distinctBy { it.stableId() }.size)
    assertEquals(listOf("a", "b"), attached.items.filterIsInstance<TranscriptItem.Assistant>().map { it.turnId })
    assertFalse(attached.running)
    assertEquals(14L, attached.lastJournalN)
    assertEquals(attached.items, reducer.applySnapshot(attached, full).items)
  }

  @Test
  fun anOlderSnapshotCannotRetireAnOpenTurnOrItsPendingImage() {
    val first = reducer.applyAll(SessionTranscript(), live("a", 1))
    val started = reducer.apply(
      reducer.onReconnect(first),
      frame("b", 1, """"event":"turn_start","context_boundary_n":8"""),
    )
    val old = snapshot(*replay("a", 1).toTypedArray())
    assertEquals(started, reducer.applySnapshot(started, old))
    val accepted = reducer.apply(
      started,
      frame("b", 3, """"event":"user","text":"","attachments":[{"name":"x.png","is_image":true}]""", 9),
    )
    assertNotNull(accepted.pendingImageInput)
    val stale = snapshot(frame("b", 8, """"event":"turn_start"""", 8))
    assertEquals(accepted, reducer.applySnapshot(accepted, stale))
  }

  @Test
  fun twoCommittedRepliesAroundAToolMayHaveTheSameText() {
    val snapshot = snapshot(
      frame("a", 1, """"event":"turn_start"""", 1),
      frame("a", 2, """"event":"assistant","text":"Same"""", 2),
      frame("a", 3, """"event":"action","call_id":"c","name":"read"""", 3),
      frame("a", 4, """"event":"tool_result","call_id":"c","status":"succeeded"""", 4),
      frame("a", 5, """"event":"assistant","text":"Same"""", 5),
      frame("a", 6, """"event":"turn_end","reason":"done"""", 6),
    )
    val loaded = reducer.applySnapshot(SessionTranscript(), snapshot)
    val answers = loaded.items.filterIsInstance<TranscriptItem.Assistant>()
    assertEquals(listOf("Same", "Same"), answers.map { it.text })
    assertEquals(2, answers.distinctBy { it.stableId() }.size)
    assertEquals(loaded.items, reducer.applySnapshot(loaded, snapshot).items)
  }

  @Test
  fun cumulativeCommitKeepsRepeatedProseAroundReceiptsAndCorrectsTheLastDelta() {
    val rows = listOf(
      frame("a", 1, """"event":"turn_start""""),
      frame("a", 2, """"event":"text","text":"Été 🦔 """"),
      frame("a", 3, """"event":"tool","call_id":"c","name":"read""""),
      frame("a", 4, """"event":"result","call_id":"c","status":"succeeded""""),
      frame("a", 5, """"event":"text","text":"Été 🦔 """"),
      frame("a", 6, """"event":"tool","call_id":"d","name":"read""""),
      frame("a", 7, """"event":"result","call_id":"d","status":"failed""""),
      frame("a", 8, """"event":"text","text":"draft""""),
    )
    val streaming = reducer.applyAll(SessionTranscript(), rows)
    val stale = frame("other", 9, """"event":"assistant_committed","text":"stale"""")
    assertEquals(streaming, reducer.apply(streaming, stale))
    val commit = frame("a", 10, """"event":"assistant_committed","text":"Été 🦔 Été 🦔 Fin."""")
    val result = reducer.apply(streaming, commit)
    assertEquals(listOf("Été 🦔 ", "succeeded", "Été 🦔 ", "failed", "Fin."), proseAndReceipts(result))
    assertFalse(result.streaming)
    val noDelta = reducer.applyAll(SessionTranscript(), rows.dropLast(1) + commit)
    assertEquals(proseAndReceipts(result), proseAndReceipts(noDelta))
    val correction = frame("a", 11, """"event":"assistant_committed","text":"Correction"""")
    val revised = reducer.apply(streaming, correction)
    assertEquals(listOf("Correction", "succeeded", "failed"), proseAndReceipts(revised))
  }

  @Test
  fun emptyLiveCommitRetractsOnlyTheDraftAndTheNextRequestClearsItsRetryNotice() {
    val before = reducer.applyAll(SessionTranscript(), replay("earlier", 1) + listOf(
      frame("a", 11, """"event":"turn_start""""),
      frame("a", 12, """"event":"user","text":"Continue","accepted_event_n":9"""),
    ))
    val partial = reducer.apply(before, frame("a", 13, """"event":"text","text":"Unconfirmed draft""""))
    val failed = reducer.apply(partial, frame("a", 14, """"event":"error","terminal":false,"text":"Retrying""""))
    val empty = frame("a", 16, """"event":"assistant_committed","text":""""")
    val retracted = reducer.apply(failed, empty)
    assertEquals(before.items + failed.items.last(), retracted.items)
    assertEquals("Retrying", (retracted.items.last() as TranscriptItem.Notice).detail)
    val retry = reducer.apply(failed, frame("a", 15, """"event":"provider_request","request_id":"next","context_n":12"""))
    assertEquals(partial.items, retry.items)
    val cleared = reducer.apply(retry, empty)
    assertEquals(before.items, cleared.items)
    assertEquals(null, cleared.assistantId)
    assertFalse(cleared.streaming)
    assertEquals(cleared, reducer.apply(cleared, empty))
    // Transport retries can have no live error or retry event.
    assertEquals(before.items, reducer.apply(partial, empty).items)
    val replacement = reducer.apply(retry, frame("a", 16, """"event":"assistant_committed","text":"Final""""))
    assertEquals(listOf("Same", "Final"), proseAndReceipts(replacement))
    assertFalse(replacement.items.filterIsInstance<TranscriptItem.Assistant>().last().streaming)
  }

  @Test
  fun emptyCommitRequiresExplicitCurrentLiveTextAndAStreamingRow() {
    val partial = reducer.applyAll(SessionTranscript(), listOf(
      frame("a", 11, """"event":"turn_start""""),
      frame("a", 14, """"event":"text","text":"Draft""""),
    ))
    val empty = """"event":"assistant_committed","text":"""""
    val invalid = listOf(
      frame("a", 15, """"event":"assistant_committed""""),
      frame("a", 15, """"event":"assistant_committed","message":"""""),
      frame("a", 15, """"event":"assistant_committed","text":null"""),
      frame("a", 15, """"event":"assistant_committed","text":false"""),
      frame("a", 15, """"event":"assistant_committed","text":"  """"),
      frame("a", 15, """"event":"assistant","text":""""", 15),
      frame("a", 15, empty, 15),
      frame("a", 15, empty).copy(eventN = null),
      frame("a", 15, empty).copy(turnId = null),
      frame(" ", 15, empty),
      frame("other", 15, empty),
      frame("a", 13, empty),
    )
    for (ignored in invalid) {
      assertEquals(ignored.toString(), partial.items, reducer.apply(partial, ignored).items)
    }
    val durable = reducer.apply(partial, frame("a", 5, """"event":"assistant","text":"Saved"""", 5))
    assertEquals(durable.items, reducer.apply(durable, frame("a", 16, empty)).items)
    val next = reducer.apply(durable, frame("a", 17, """"event":"text","text":"New draft""""))
    assertEquals(durable.items, reducer.apply(next, frame("a", 18, empty)).items)
  }

  @Test
  fun emptyRetrySuffixKeepsTheDurableToolSegmentAndReceipt() {
    val before = reducer.applyAll(SessionTranscript(), listOf(
      frame("a", 1, """"event":"turn_start"""", 1),
      frame("a", 2, """"event":"assistant","text":"Checking.","tool_calls":[{"id":"c"}]""", 2),
      frame("a", 3, """"event":"action","call_id":"c","name":"read"""", 3),
      frame("a", 4, """"event":"tool_result","call_id":"c","status":"succeeded"""", 4),
    ))
    val partial = reducer.apply(before, frame("a", 12, """"event":"text","text":"Draft""""))
    // A real cumulative commit includes all prose accepted before the tool.
    val commit = frame("a", 13, """"event":"assistant_committed","text":"Checking."""")
    assertEquals(before.items, reducer.apply(partial, commit).items)
    val replacement = frame("a", 13, """"event":"assistant_committed","text":"Checking.Final"""")
    assertEquals(listOf("Checking.", "succeeded", "Final"), proseAndReceipts(reducer.apply(partial, replacement)))
    val empty = frame("a", 13, """"event":"assistant_committed","text":""""")
    assertEquals(before.items, reducer.apply(partial, empty).items)
  }

  @Test
  fun retryBeforeToolPreservesBothSidesThroughEveryReconnectCut() {
    for (intro in listOf("Same", "")) {
      val live = listOf(
        frame("a", 11, """"event":"turn_start","context_boundary_n":1"""),
        frame("a", 12, """"event":"user","text":"Test"""", 2),
        frame("a", 13, """"event":"provider_request","request_id":"r1","context_n":3"""),
        frame("a", 14, """"event":"text","text":"Discarded""""),
        frame("a", 15, """"event":"provider_request","request_id":"r2","context_n":7"""),
        frame("a", 16, """"event":"text","text":"$intro""""),
        frame("a", 17, """"event":"provider_done","request_id":"r2","context_n":7"""),
        frame("a", 18, """"event":"tool","call_id":"c","name":"read""""),
        frame("a", 19, """"event":"result","call_id":"c","status":"succeeded""""),
        frame("a", 20, """"event":"provider_request","request_id":"r3","context_n":13"""),
        frame("a", 21, """"event":"text","text":"Same""""),
        frame("a", 22, """"event":"provider_done","request_id":"r3","context_n":13"""),
        frame("a", 23, """"event":"assistant_committed","text":"${intro}Same""""),
        frame("a", 24, """"event":"turn_end","reason":"done""""),
      )
      val durable = snapshot(
        frame("a", 3, """"event":"provider_request","request_id":"r1"""", 3),
        frame("a", 5, """"event":"provider_error","request_id":"r1"""", 5),
        frame("a", 7, """"event":"provider_request","request_id":"r2"""", 7),
        frame("a", 9, """"event":"provider_done","request_id":"r2","context_n":7""", 9),
        frame("a", 10, """"event":"assistant","text":"$intro","tool_calls":[{"id":"c"}]""", 10),
        frame("a", 11, """"event":"action","call_id":"c","name":"read"""", 11),
        frame("a", 12, """"event":"tool_result","call_id":"c","status":"succeeded"""", 12),
        frame("a", 13, """"event":"provider_request","request_id":"r3"""", 13),
        frame("a", 15, """"event":"provider_done","request_id":"r3","context_n":13""", 15),
        frame("a", 16, """"event":"assistant","text":"Same"""", 16),
        frame("a", 17, """"event":"turn_end","reason":"done"""", 17),
      )
      val expected = listOf(intro, "succeeded", "Same").filter { it.isNotEmpty() }
      assertEquals(expected, proseAndReceipts(reducer.applyAll(SessionTranscript(), live)))
      for (cut in 2..live.size) {
        val state = reducer.applyAll(SessionTranscript(), live.take(cut))
        val restored = reducer.applySnapshot(reducer.onReconnect(state), durable)
        assertEquals("Cut $cut", expected, proseAndReceipts(restored))
        assertFalse(restored.running)
      }
    }
  }

  @Test
  fun reconnectRetiresOnlyFailedProseBeforeAnEmptyOrCoalescedRetry() {
    val live = listOf(
      frame("a", 11, """"event":"turn_start","context_boundary_n":1"""),
      frame("a", 12, """"event":"provider_request","request_id":"old","context_n":3"""),
      frame("a", 13, """"event":"text","text":"Wrong""""),
      frame("a", 14, """"event":"provider_request","request_id":"new","context_n":7"""),
      frame("a", 15, """"event":"text","text":"Hello""""),
      frame("a", 16, """"event":"text","text":" there""""),
    )
    val empty = snapshot(
      frame("a", 3, """"event":"provider_request","request_id":"old"""", 3),
      frame("a", 7, """"event":"provider_request","request_id":"new"""", 7),
      frame("a", 8, """"event":"provider_done","request_id":"new","context_n":7""", 8),
      frame("a", 9, """"event":"assistant","text":""""", 9),
      frame("a", 10, """"event":"turn_end","reason":"done"""", 10),
    )
    val open = empty.copy(
      session = empty.session.copy(running = true, lastEventN = 8),
      replay = empty.replay.take(2),
      liveTail = listOf(
        frame("a", 13, """"event":"text","text":"Wrong","journal_n":4"""),
        frame("a", 16, """"event":"text","text":"Hello there","journal_n":8"""),
      ),
    )
    for (cut in 2..live.size) {
      val partial = reducer.onReconnect(reducer.applyAll(SessionTranscript(), live.take(cut)))
      if (cut <= 4) assertEquals(emptyList<String>(), proseAndReceipts(reducer.applySnapshot(partial, empty)))
      val restored = reducer.applySnapshot(partial, open)
      assertEquals("Cut $cut", listOf("Hello there"), proseAndReceipts(restored))
      assertEquals(restored.items, reducer.applySnapshot(restored, open).items)
    }
  }

  @Test
  fun unrelatedRequestCannotClaimTheFirstAttemptOrItsSocketSequence() {
    val start = frame("a", 11, """"event":"turn_start","context_boundary_n":1""")
    val user = frame("a", 12, """"event":"user","text":"Hello"""", 2)
    val request = """"event":"provider_request","request_id":"current","context_n":3"""
    val valid = frame("a", 13, request)
    val text = frame("a", 14, """"event":"text","text":"Checking"""")
    val commit = frame("a", 15, """"event":"assistant_committed","text":"Done"""")
    for (before in listOf(listOf(start, user), listOf(user), listOf(start))) {
      val open = reducer.applyAll(SessionTranscript(), before)
      for (other in listOf(valid.copy(session = "other"), frame("other", 13, request))) {
        assertEquals(open, reducer.apply(open, other))
        val partial = reducer.applyAll(open, listOf(other, valid, text))
        assertEquals("current", partial.providerAttempt?.requestId)
        assertEquals(partial, reducer.apply(partial, commit.copy(session = "other")))
        assertEquals(listOf("Done"), proseAndReceipts(reducer.apply(partial, commit)))
      }
    }
  }

  @Test
  fun staleOrUnboundAttemptsCannotRemoveAReplyAndCompletedProseIsKept() {
    val partial = reducer.applyAll(SessionTranscript(), listOf(
      frame("a", 11, """"event":"turn_start","context_boundary_n":1"""),
      frame("a", 12, """"event":"provider_request","request_id":"current","context_n":6"""),
      frame("a", 14, """"event":"text","text":"Accepted""""),
    ))
    val request = """"event":"provider_request","request_id":"next","context_n":9"""
    for (stale in listOf(
      frame("other", 15, request),
      frame("a", 15, request).copy(session = "other"),
      frame("a", 13, request),
      frame("a", 15, """"event":"provider_request","context_n":9"""),
      frame("a", 15, """"event":"provider_request","request_id":"current","context_n":9"""),
      frame("a", 15, """"event":"provider_request","request_id":"older","context_n":5"""),
    )) {
      val unchanged = reducer.apply(partial, stale)
      assertEquals(partial.items, unchanged.items)
      val commit = frame("a", 16, """"event":"assistant_committed","text":"Final"""")
      assertEquals(listOf("Final"), proseAndReceipts(reducer.apply(unchanged, commit)))
    }
    val next = frame("a", 16, request)
    val done = frame("a", 15, """"event":"provider_done","request_id":"current","context_n":6""")
    val staleDone = frame("a", 15, """"event":"provider_done","request_id":"older","context_n":6""")
    assertEquals(emptyList<String>(), proseAndReceipts(reducer.applyAll(partial, listOf(staleDone, next))))
    val continued = reducer.applyAll(partial, listOf(done, next, frame("a", 17, """"event":"text","text":"New"""")))
    assertEquals(listOf("Accepted", "New"), proseAndReceipts(continued))
  }

  @Test
  fun coalescedExtensionAndTwoEqualDeltasBothPreserveRepetition() {
    val start = frame("a", 1, """"event":"turn_start"""", 1)
    val live = frame("a", 12, """"event":"text","text":"Été """")
    val partial = reducer.applyAll(SessionTranscript(), listOf(start, live))
    val prefix = frame("a", 12, """"event":"text","text":"Été ","journal_n":2""")
    val equal = frame("a", 13, """"event":"text","text":"Été ","journal_n":3""")
    val combined = frame("a", 13, """"event":"text","text":"Été Été ","journal_n":3""")
    for (tail in listOf(listOf(prefix, equal), listOf(equal), listOf(combined))) {
      val open = snapshot(start).copy(
        session = SessionSummary("s1", "/work", "Chat", "m", true, 3),
        liveTail = tail,
      )
      val restored = reducer.applySnapshot(reducer.onReconnect(partial), open)
      assertEquals(listOf("Été Été "), proseAndReceipts(restored))
    }
  }

  @Test
  fun replayAfterAnyLiveFrameKeepsTheTwoSidesOfTheToolInOrder() {
    val live = listOf(
      frame("a", 11, """"event":"turn_start","context_boundary_n":1"""),
      frame("a", 12, """"event":"user","text":"Test"""", 2),
      frame("a", 13, """"event":"text","text":"Same""""),
      frame("a", 14, """"event":"tool","call_id":"c","name":"read""""),
      frame("a", 15, """"event":"result","call_id":"c","status":"succeeded""""),
      frame("a", 16, """"event":"text","text":"Sa""""),
      frame("a", 17, """"event":"assistant_committed","text":"SameSame""""),
      frame("a", 18, """"event":"turn_end","reason":"done""""),
    )
    val durable = snapshot(
      frame("a", 1, """"event":"turn_start"""", 1),
      frame("a", 2, """"event":"user","text":"Test"""", 2),
      frame("a", 4, """"event":"assistant","text":"Same","tool_calls":[{"id":"c"}]""", 4),
      frame("a", 5, """"event":"action","call_id":"c","name":"read"""", 5),
      frame("a", 6, """"event":"tool_result","call_id":"c","status":"succeeded"""", 6),
      frame("a", 8, """"event":"assistant","text":"Same"""", 8),
      frame("a", 9, """"event":"turn_end","reason":"done"""", 9),
    )
    for (count in 0..live.size) {
      val partial = reducer.applyAll(SessionTranscript(), live.take(count))
      val restored = reducer.applySnapshot(reducer.onReconnect(partial), durable)
      assertEquals("Cut $count", listOf("Same", "succeeded", "Same"), proseAndReceipts(restored))
      assertFalse(restored.running)
      assertEquals(restored.items.size, restored.items.distinctBy { it.stableId() }.size)
    }
    val ended = reducer.applyAll(SessionTranscript(), live)
    val corrected = durable.copy(
      replay = durable.replay.dropLast(2) + listOf(
        frame("a", 8, """"event":"assistant","text":"Correction"""", 8),
        durable.replay.last(),
      )
    )
    val updated = reducer.applySnapshot(ended, corrected)
    assertEquals(listOf("Same", "succeeded", "Correction"), proseAndReceipts(updated))
    assertEquals(ended.items.map { it.stableId() }, updated.items.map { it.stableId() })
    val open = durable.copy(
      session = durable.session.copy(running = true, lastEventN = 7),
      replay = durable.replay.dropLast(2),
      liveTail = listOf(
        frame("a", 13, """"event":"text","text":"Same","journal_n":3"""),
        frame("a", 14, """"event":"tool","call_id":"c","name":"read","journal_n":5"""),
        frame("a", 17, """"event":"text","text":"Same","journal_n":7"""),
      ),
    )
    for (before in listOf(SessionTranscript(), reducer.applyAll(SessionTranscript(), live.take(6)))) {
      val restored = reducer.applySnapshot(reducer.onReconnect(before), open)
      assertEquals(listOf("Same", "succeeded", "Same"), proseAndReceipts(restored))
      assertEquals(restored.items, reducer.applySnapshot(restored, open).items)
    }
  }

  @Test
  fun steeredAnswersStaySeparateOnReplayAndAfterEveryReconnectCut() {
    // The daemon ends an answer without a tool, then injects the queued message.
    for ((first, second) in listOf("Answer" to "Next", "Same" to "Same", "Yes" to "Yes, and more")) {
      val steer = """"event":"user","text":"More","steer":true,"steer_qid":"q""""
      val live = listOf(
        frame("a", 11, """"event":"turn_start","context_boundary_n":1"""),
        frame("a", 12, """"event":"user","text":"Question","accepted_event_n":2""", 2),
        frame("a", 13, """"event":"provider_request","request_id":"r1","context_n":3"""),
        frame("a", 14, """"event":"text","text":"$first""""),
        frame("a", 15, """"event":"provider_done","request_id":"r1","context_n":3"""),
        frame("a", 16, """$steer,"accepted_event_n":7""", 7),
        frame("a", 17, """"event":"provider_request","request_id":"r2","context_n":9"""),
        frame("a", 18, """"event":"text","text":"$second""""),
        frame("a", 19, """"event":"provider_done","request_id":"r2","context_n":9"""),
        frame("a", 20, """"event":"assistant_committed","text":"$first$second""""),
        frame("a", 21, """"event":"turn_end","reason":"done""""),
      )
      val rows = listOf(
        frame("a", 1, """"event":"turn_start"""", 1),
        frame("a", 2, """"event":"user","text":"Question"""", 2),
        frame("a", 3, """"event":"provider_request","request_id":"r1"""", 3),
        frame("a", 5, """"event":"provider_done","request_id":"r1","context_n":3""", 5),
        frame("a", 6, """"event":"assistant","text":"$first","steer_boundary":true""", 6),
        frame("a", 7, steer, 7),
        frame("a", 9, """"event":"provider_request","request_id":"r2"""", 9),
        frame("a", 11, """"event":"provider_done","request_id":"r2","context_n":9""", 11),
        frame("a", 12, """"event":"assistant","text":"$second"""", 12),
        frame("a", 13, """"event":"turn_end","reason":"done"""", 13),
      )
      fun messages(state: SessionTranscript) = state.items.map {
        when (it) {
          is TranscriptItem.User -> it.text
          is TranscriptItem.Assistant -> it.text
          else -> it.toString()
        }
      }
      val expected = listOf("Question", first, "More", second)
      for (cut in 0..live.size) {
        val before = reducer.onReconnect(reducer.applyAll(SessionTranscript(), live.take(cut)))
        val since = before.lastJournalN ?: 0L
        val restored = reducer.applySnapshot(before, snapshot(*rows.filter { it.journalN!! > since }.toTypedArray()))
        assertEquals("Cut $cut", expected, messages(restored))
        assertFalse(restored.running || restored.streaming)
      }
      // Older journals can lack the request rows that also separate replies.
      val old = snapshot(*rows.filter { !it.event.startsWith("provider_") }.toTypedArray())
      assertEquals(expected, messages(reducer.applySnapshot(SessionTranscript(), old)))
    }
  }

  @Test
  fun aSteeredReplyCannotExtendTheProseThatAToolSealed() {
    val live = reducer.applyAll(SessionTranscript(), listOf(
      frame("a", 11, """"event":"turn_start","context_boundary_n":1"""),
      frame("a", 12, """"event":"provider_request","request_id":"r1","context_n":2"""),
      frame("a", 13, """"event":"text","text":"Yes""""),
      frame("a", 14, """"event":"provider_done","request_id":"r1","context_n":2"""),
      frame("a", 15, """"event":"tool","call_id":"c","name":"read""""),
      frame("a", 16, """"event":"result","call_id":"c","status":"succeeded""""),
      frame("a", 17, """"event":"user","text":"More","steer":true,"accepted_event_n":7""", 7),
    ))
    val restored = reducer.applySnapshot(reducer.onReconnect(live), snapshot(
      frame("a", 8, """"event":"provider_request","request_id":"r2"""", 8),
      frame("a", 9, """"event":"assistant","text":"Yes, and more"""", 9),
    ))
    assertEquals(listOf("Yes", "succeeded", "Yes, and more"), proseAndReceipts(restored))
  }

  @Test
  fun aNewRequestStartsItsOwnReplyWithoutAnInterveningMessage() {
    val replayed = reducer.applySnapshot(SessionTranscript(), snapshot(
      frame("a", 1, """"event":"turn_start"""", 1),
      frame("a", 2, """"event":"provider_request","request_id":"r1"""", 2),
      frame("a", 3, """"event":"assistant","text":"First"""", 3),
      frame("a", 4, """"event":"provider_request","request_id":"r2"""", 4),
      frame("a", 5, """"event":"assistant","text":"Second"""", 5),
      // The completion check can qualify the reply of that same request.
      frame("a", 6, """"event":"assistant","text":"Second, unverified","honesty_qualified":true""", 6),
    ))
    assertEquals(listOf("First", "Second, unverified"), proseAndReceipts(replayed))
  }

  @Test
  fun commitAfterReplayIgnoresBlankProseThatReplayDoesNotShow() {
    val rows = listOf(
      frame("a", 1, """"event":"turn_start"""", 1),
      frame("a", 2, """"event":"provider_request","request_id":"r1"""", 2),
      frame("a", 3, """"event":"assistant","text":"\n\n","tool_calls":[{"id":"c"}]""", 3),
      frame("a", 4, """"event":"action","call_id":"c","name":"read"""", 4),
      frame("a", 5, """"event":"tool_result","call_id":"c","status":"succeeded"""", 5),
      frame("a", 6, """"event":"provider_request","request_id":"r2"""", 6),
      frame("a", 7, """"event":"assistant","text":"\nReading.","tool_calls":[{"id":"d"}]""", 7),
      frame("a", 8, """"event":"action","call_id":"d","name":"read"""", 8),
      frame("a", 9, """"event":"tool_result","call_id":"d","status":"failed"""", 9),
      frame("a", 10, """"event":"provider_request","request_id":"r3"""", 10),
    )
    val open = reducer.applySnapshot(SessionTranscript(), snapshot(*rows.toTypedArray()))
    val answer = reducer.apply(open, frame("a", 30, """"event":"text","text":"Done.""""))
    val expected = listOf("succeeded", "\nReading.", "failed", "Done.")
    assertEquals(expected, proseAndReceipts(answer))
    val commit = frame("a", 31, """"event":"assistant_committed","text":"\n\n\nReading.Done."""")
    assertEquals(expected, proseAndReceipts(reducer.apply(answer, commit)))
    // Other prose before a segment is still a correction of the whole suffix.
    val revised = frame("a", 31, """"event":"assistant_committed","text":"No.\nReading.Done."""")
    assertEquals(
      listOf("succeeded", "No.\nReading.Done.", "failed"),
      proseAndReceipts(reducer.apply(answer, revised)),
    )
  }

  private fun proseAndReceipts(state: SessionTranscript) = state.items.mapNotNull {
    when (it) {
      is TranscriptItem.Assistant -> it.text
      is TranscriptItem.Tool -> it.status
      else -> null
    }
  }
}
