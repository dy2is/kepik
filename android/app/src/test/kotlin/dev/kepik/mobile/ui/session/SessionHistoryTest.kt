package dev.kepik.mobile.ui.session

import androidx.lifecycle.viewModelScope
import dev.kepik.mobile.data.FakeKepikApi
import dev.kepik.mobile.data.KepikApi
import dev.kepik.mobile.data.SessionSnapshot
import dev.kepik.mobile.data.SessionSummary
import dev.kepik.mobile.data.WireEvent
import dev.kepik.mobile.data.parseWireEvent
import kotlinx.coroutines.CompletableDeferred
import kotlinx.coroutines.Dispatchers
import kotlinx.coroutines.ExperimentalCoroutinesApi
import kotlinx.coroutines.cancel
import kotlinx.coroutines.flow.MutableSharedFlow
import kotlinx.coroutines.test.StandardTestDispatcher
import kotlinx.coroutines.test.TestScope
import kotlinx.coroutines.test.advanceUntilIdle
import kotlinx.coroutines.test.resetMain
import kotlinx.coroutines.test.runTest
import kotlinx.coroutines.test.setMain
import kotlinx.serialization.json.Json
import kotlinx.serialization.json.JsonArray
import kotlinx.serialization.json.JsonObject
import kotlinx.serialization.json.JsonPrimitive
import kotlinx.serialization.json.buildJsonObject
import kotlinx.serialization.json.put
import org.junit.Assert.assertEquals
import org.junit.Assert.assertFalse
import org.junit.Assert.assertTrue
import org.junit.Test

@OptIn(ExperimentalCoroutinesApi::class)
class SessionHistoryTest {
  private fun row(n: Int, turn: String, fields: String): WireEvent =
    checkNotNull(parseWireEvent(Json.parseToJsonElement(
      """{"session":"s1","turn_id":"$turn","event_n":$n,"journal_n":$n,"event_id":"e_journal_s1_$n",$fields}"""
    )))

  // Two page boundaries split one image notice and one tool receipt.
  private val rows = listOf(
    row(0, "", """"event":"meta","model":"old""""),
    row(1, "a", """"event":"turn_start""""),
    row(4, "a", """"event":"user","text":"Photo","attachments":[{"name":"a.png","is_image":true}]"""),
    row(5, "a", """"event":"provider_request","request_id":"r","omitted_input_media_n":4"""),
    row(6, "a", """"event":"assistant","text":"First""""),
    row(7, "a", """"event":"turn_end","reason":"done""""),
    row(200, "b", """"event":"turn_start""""),
    row(201, "b", """"event":"user","text":"Read""""),
    row(204, "", """"event":"action","call_id":"c","name":"read""""),
    row(205, "", """"event":"tool_result","call_id":"c","status":"uncertain""""),
    row(206, "b", """"event":"assistant","text":"Same""""),
    row(207, "b", """"event":"turn_end","reason":"done""""),
    row(208, "c", """"event":"turn_start""""),
    row(209, "c", """"event":"user","text":"Repeat""""),
    row(403, "c", """"event":"assistant","text":"Same""""),
    row(404, "c", """"event":"turn_end","reason":"done""""),
  )

  private inner class Peer(val projected: Boolean) : KepikApi by FakeKepikApi(latencyMillis = 1) {
    override val events = MutableSharedFlow<WireEvent>()
    val summary = SessionSummary("s1", "/work", "History", "m", false, 404L)
    val attaches = mutableListOf<Long?>()
    val pages = mutableListOf<Long>()
    val resume = CompletableDeferred<Unit>()
    var pauseAt: Long? = null
    var historyRows = rows
    var journalEnd: Long? = null

    override suspend fun sessions() = listOf(summary)

    override suspend fun attach(sessionId: String, sinceEventN: Long?): SessionSnapshot {
      attaches += sinceEventN
      val oldPage = !projected && attaches.size > 1
      val extra = if (oldPage) listOf(row(700, "x", """"event":"text","text":"Stale"""")) else emptyList()
      return SessionSnapshot(
        session = summary,
        recoveryRequired = false,
        replay = rows.filter { it.journalN!! > (sinceEventN ?: -1L) },
        liveTail = extra,
        pendingGates = emptyList(),
        attachedClients = 1,
        historyReplay = projected,
        journalEnd = journalEnd,
      )
    }

    override suspend fun historyReplay(sessionId: String, beforeEventN: Long, limit: Int): JsonObject {
      check(projected && sessionId == "s1" && limit == 200)
      pages += beforeEventN
      if (beforeEventN == pauseAt) resume.await()
      val start = (beforeEventN - limit).coerceAtLeast(0L)
      return buildJsonObject {
        put("session_id", sessionId)
        put("before_event_n", beforeEventN)
        put("start_event_n", start)
        put("has_earlier", start > 0L)
        put("replay", JsonArray(historyRows.filter { it.journalN!! in start until beforeEventN }.map { it.payload }))
      }
    }

    suspend fun live(n: Int, fields: String, turn: String = "active") {
      events.emit(checkNotNull(parseWireEvent(Json.parseToJsonElement(
        """{"session":"s1","turn_id":"$turn","event_n":$n,"event_id":"e_s1_$n",$fields}"""
      ))))
    }
  }

  private fun pagingTest(projected: Boolean, block: suspend TestScope.(Peer, SessionViewModel) -> Unit) = runTest {
    val dispatcher = StandardTestDispatcher(testScheduler)
    Dispatchers.setMain(dispatcher)
    val peer = Peer(projected)
    val vm = SessionViewModel(peer, "s1", historyDispatcher = dispatcher)
    try {
      vm.setActive(true)
      advanceUntilIdle()
      assertEquals(208L, vm.state.value.transcript.firstJournalN)
      assertTrue(vm.state.value.hasEarlier)
      block(peer, vm)
    } finally {
      vm.viewModelScope.cancel()
      Dispatchers.resetMain()
    }
  }

  @Test
  fun projectedPagesJoinSplitTurnsWithoutReplacingLiveStateAtZero() = pagingTest(true) { peer, vm ->
    vm.loadEarlier()
    advanceUntilIdle()
    val middle = vm.state.value.transcript
    assertEquals("uncertain", middle.items.filterIsInstance<TranscriptItem.Tool>().single().status)
    assertTrue(middle.items.none { it is TranscriptItem.Notice })
    vm.setActive(false)
    vm.setActive(true)
    advanceUntilIdle()
    peer.pauseAt = 5L
    vm.loadEarlier()
    vm.loadEarlier()
    advanceUntilIdle()
    assertTrue(vm.state.value.loadingEarlier)
    vm.updateDraft("Unsent")
    // A legacy start has no turn ID. The first accepted user binds this turn.
    peer.live(600, """"event":"turn_start","context_boundary_n":405""", turn = "")
    peer.live(601, """"event":"user","journal_n":406,"accepted_event_n":406,"text":"Latest"""")
    peer.live(602, """"event":"provider_request","request_id":"stale","context_n":402""", turn = "c")
    peer.live(602, """"event":"provider_request","request_id":"current","context_n":407""")
    peer.live(603, """"event":"text","text":"Pending"""")
    peer.live(604, """"event":"ask_request","gate_id":"g","question":"Ready?"""")
    advanceUntilIdle()
    val live = vm.state.value.transcript
    assertEquals(TurnOrigin("s1", "active"), live.turnOrigin)
    peer.resume.complete(Unit)
    advanceUntilIdle()
    peer.events.emit(rows[2]) // a delayed copy of the oldest user row
    advanceUntilIdle()
    val state = vm.state.value
    val transcript = state.transcript
    assertEquals(listOf(204L, 404L), peer.attaches)
    assertEquals(listOf(205L, 5L), peer.pages)
    assertFalse(state.hasEarlier || state.loadingEarlier)
    assertEquals(0L, transcript.firstJournalN)
    assertEquals(406L, transcript.lastJournalN)
    assertEquals(604L, transcript.lastEventN)
    assertEquals("Unsent", state.draft)
    assertEquals(live.assistantId, transcript.assistantId)
    assertEquals(live.turnOrigin, transcript.turnOrigin)
    assertEquals("current", transcript.providerAttempt?.requestId)
    assertEquals(live.items, transcript.items.takeLast(live.items.size))
    assertEquals("g", transcript.pendingGates.single().gateId)
    assertEquals("notice:image-omission:s1:4", transcript.items[1].stableId())
    assertEquals(listOf("Photo", "Read", "Repeat", "Latest"), transcript.items.filterIsInstance<TranscriptItem.User>().map { it.text })
    assertEquals(listOf("First", "Same", "Same", "Pending"), transcript.items.filterIsInstance<TranscriptItem.Assistant>().map { it.text })
    assertEquals(transcript.items.size, transcript.items.distinctBy { it.stableId() }.size)
  }

  @Test
  fun oldPeerUsesOnlyTheMissingAttachRangeAndIncludesRowZero() = pagingTest(false) { peer, vm ->
    repeat(2) {
      vm.loadEarlier()
      advanceUntilIdle()
    }
    assertTrue(peer.pages.isEmpty())
    assertEquals(listOf(204L, 4L, null), peer.attaches)
    assertEquals(0L, vm.state.value.transcript.firstJournalN)
    assertFalse(vm.state.value.hasEarlier)
    val full = SessionReducer().applyAll(SessionTranscript(), rows)
    assertEquals(full.items, vm.state.value.transcript.items)
  }

  @Test
  fun switchingChatsCancelsThePageAndKeepsTheCursor() = pagingTest(true) { peer, vm ->
    peer.pauseAt = 205L
    vm.loadEarlier()
    advanceUntilIdle()
    vm.setActive(false)
    peer.resume.complete(Unit)
    advanceUntilIdle()
    assertFalse(vm.state.value.loadingEarlier)
    assertEquals(208L, vm.state.value.transcript.firstJournalN)
    vm.setActive(true)
    advanceUntilIdle()
    vm.loadEarlier()
    advanceUntilIdle()
    assertEquals(200L, vm.state.value.transcript.firstJournalN)
    assertEquals(listOf(205L, 205L), peer.pages)
  }

  @Test
  fun aTruncatedJournalReloadsInsteadOfKeepingRemovedTurns() = pagingTest(true) { peer, vm ->
    peer.live(600, """"event":"turn_start","context_boundary_n":405""")
    peer.live(601, """"event":"user","journal_n":406,"accepted_event_n":406,"text":"Removed"""")
    peer.live(602, """"event":"text","text":"Unfinished"""")
    advanceUntilIdle()
    assertTrue(vm.state.value.transcript.running)
    vm.updateDraft("Unsent")
    fun prompts() =
      vm.state.value.transcript.items.filterIsInstance<TranscriptItem.User>().map { it.text }

    // Reattaching to the complete journal keeps the open turn and its rows.
    peer.journalEnd = 406L
    vm.setActive(false)
    vm.setActive(true)
    advanceUntilIdle()
    assertEquals(listOf("Repeat", "Removed"), prompts())
    assertEquals(listOf<Long?>(204L, 406L), peer.attaches)

    // Another client stops and undoes that turn while this one is away.
    peer.journalEnd = 404L
    vm.setActive(false)
    vm.setActive(true)
    advanceUntilIdle()
    assertEquals(listOf<Long?>(204L, 406L, 406L, 204L), peer.attaches)
    assertEquals(listOf("Repeat"), prompts())
    val state = vm.state.value
    assertFalse(state.transcript.running || state.loading)
    assertTrue(state.hasEarlier)
    assertEquals("Unsent", state.draft)

    // The next turn takes the same positions and must still be shown.
    peer.live(610, """"event":"turn_start","context_boundary_n":405""", turn = "new")
    peer.live(611, """"event":"user","journal_n":406,"accepted_event_n":406,"text":"Kept"""", turn = "new")
    advanceUntilIdle()
    assertEquals(listOf("Repeat", "Kept"), prompts())
  }

  @Test
  fun emptyFilteredPagesAdvanceUntilTheStartOfALongTurn() = runTest {
    val peer = Peer(projected = true)
    peer.historyRows = rows.filter { it.journalN!! in 208L..209L }
    val tail = listOf(row(801, "c", """"event":"assistant","text":"End""""))
    val history = SessionHistory(peer, "s1")
    val page = history.readTurns(HistoryCursor(800, tail), projected = true)
    assertEquals(listOf(800L, 600L, 400L), peer.pages)
    assertEquals(200L, page.earlier?.before)
    assertEquals(peer.historyRows + tail, page.replay)
  }

  @Test
  fun sparseHistoryAcceptsWideIntervalsButRejectsUnboundOrOversizedPages() = runTest {
    val peer = Peer(projected = true)
    var page = peer.historyReplay("s1", 205L, 200)
    val api = object : KepikApi by peer {
      override suspend fun historyReplay(sessionId: String, beforeEventN: Long, limit: Int) = page
    }
    val history = SessionHistory(api, "s1")
    val cursor = HistoryCursor(1000L, emptyList())
    val sparse = JsonObject(page + ("before_event_n" to JsonPrimitive(1000)))
    page = sparse
    assertEquals(5L, history.readTurns(cursor, true).earlier?.before)
    val tooMany = (1..201).map { row(it + 5, "a", """"event":"turn_start"""").payload }
    for (invalid in listOf(
      JsonObject(sparse + ("session_id" to JsonPrimitive("another"))),
      JsonObject(sparse + ("before_event_n" to JsonPrimitive(999))),
      JsonObject(sparse + ("start_event_n" to JsonPrimitive(1000))),
      JsonObject(sparse + ("has_earlier" to JsonPrimitive(false))),
      JsonObject(sparse + ("replay" to JsonArray(tooMany))),
      JsonObject(sparse + ("replay" to JsonArray(listOf(rows[1].payload)))),
      JsonObject(sparse + ("replay" to JsonArray(tooMany.take(2).reversed()))),
      buildJsonObject { put("events", JsonArray(emptyList())) },
    )) {
      page = invalid
      val error = runCatching { history.readTurns(cursor, true) }.exceptionOrNull()
      assertTrue(error is IllegalArgumentException)
    }
  }
}
