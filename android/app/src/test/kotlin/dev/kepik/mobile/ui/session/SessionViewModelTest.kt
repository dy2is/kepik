package dev.kepik.mobile.ui.session

import androidx.lifecycle.viewModelScope
import dev.kepik.mobile.data.AttachmentItem
import dev.kepik.mobile.data.ComposerInputs
import dev.kepik.mobile.data.ConnectionState
import dev.kepik.mobile.data.DecodedUploadPayload
import dev.kepik.mobile.data.FactSource
import dev.kepik.mobile.data.FakeKepikApi
import dev.kepik.mobile.data.InputFact
import dev.kepik.mobile.data.KepikApi
import dev.kepik.mobile.data.KepikClient
import dev.kepik.mobile.data.KepikException
import dev.kepik.mobile.data.ModelFact
import dev.kepik.mobile.data.ModelOverride
import dev.kepik.mobile.data.ModelOverrideResult
import dev.kepik.mobile.data.ProviderStatusSnapshot
import dev.kepik.mobile.data.PendingUpload
import dev.kepik.mobile.data.ProviderModelItem
import dev.kepik.mobile.data.ReasoningState
import dev.kepik.mobile.data.SessionSnapshot
import dev.kepik.mobile.data.SessionSummary
import dev.kepik.mobile.data.WireEvent
import dev.kepik.mobile.data.parseWireEvent
import kotlinx.coroutines.CancellationException
import kotlinx.coroutines.CompletableDeferred
import kotlinx.coroutines.Dispatchers
import kotlinx.coroutines.ExperimentalCoroutinesApi
import kotlinx.coroutines.cancel
import kotlinx.coroutines.flow.MutableSharedFlow
import kotlinx.coroutines.flow.MutableStateFlow
import kotlinx.coroutines.test.StandardTestDispatcher
import kotlinx.coroutines.test.advanceUntilIdle
import kotlinx.coroutines.test.resetMain
import kotlinx.coroutines.test.runTest
import kotlinx.coroutines.test.setMain
import kotlinx.serialization.json.Json
import org.junit.Assert.assertEquals
import org.junit.Assert.assertFalse
import org.junit.Assert.assertNull
import org.junit.Assert.assertTrue
import org.junit.Test

@OptIn(ExperimentalCoroutinesApi::class)
class SessionViewModelTest {
  @Test
  fun aRefusedBranchSaysSoAndCancellationPasses() = runTest {
    Dispatchers.setMain(StandardTestDispatcher(testScheduler))
    val fake = FakeKepikApi(latencyMillis = 1)
    var answer: () -> SessionSummary = { error("busy") }
    val client = object : KepikApi by fake {
      override suspend fun forkAtTurn(sessionId: String, turnId: String, boundary: String) = answer()
    }
    val vm = SessionViewModel(client, fake.createSession().sessionId)
    fun notices() = vm.state.value.transcript.items.filterIsInstance<TranscriptItem.Notice>()
    try {
      assertNull(vm.forkAtTurn("t1"))
      assertEquals(listOf("Creating the branch failed: busy"), notices().map { it.text })
      assertTrue(notices().single().error)
      assertFalse(vm.state.value.actionBusy)

      answer = { throw CancellationException("left") }
      assertTrue(runCatching { vm.forkAtTurn("t1") }.exceptionOrNull() is CancellationException)
      assertEquals(1, notices().size)

      val branch = fake.createSession()
      answer = { branch }
      assertEquals(branch, vm.forkAtTurn("t1"))
    } finally {
      vm.viewModelScope.cancel()
      Dispatchers.resetMain()
    }
  }

  @Test
  fun pendingSendKeepsItsAttachmentsAndOnlyClearsAcknowledgedInput() = runTest {
    Dispatchers.setMain(StandardTestDispatcher(testScheduler))
    val fake = FakeKepikApi(latencyMillis = 1)
    var reply = CompletableDeferred<Unit>()
    val calls = mutableListOf<Pair<String, List<AttachmentItem>>>()
    val client = object : KepikApi by fake {
      override suspend fun queue(sessionId: String, text: String, attachments: List<AttachmentItem>, cqid: String?) {
        calls += text to attachments
        reply.await()
      }
    }
    val vm = SessionViewModel(client, fake.createSession().sessionId)
    fun upload(name: String) {
      vm.uploadAndStageAttachments(
        listOf(PendingUpload { DecodedUploadPayload(name, "image/png", "YQ==", true) })
      )
      advanceUntilIdle()
    }
    try {
      vm.setActive(true)
      vm.updateDraft("  first  ")
      upload("one.png")
      val first = vm.state.value.pendingAttachments.single()
      vm.send()
      vm.removePendingAttachment(first.id)
      advanceUntilIdle()
      assertTrue(vm.state.value.sending)
      vm.removePendingAttachment(checkNotNull(first.relativePath))
      assertEquals(listOf(first), vm.state.value.pendingAttachments)
      reply.completeExceptionally(IllegalStateException("rejected"))
      advanceUntilIdle()
      assertEquals("rejected", vm.state.value.composerError)
      assertEquals("  first  ", vm.state.value.draft)
      assertEquals(listOf(first), vm.state.value.pendingAttachments)
      vm.removePendingAttachment(first.id)
      assertTrue(vm.state.value.pendingAttachments.isEmpty())

      reply = CompletableDeferred()
      upload("two.png")
      val second = vm.state.value.pendingAttachments.single()
      vm.send()
      advanceUntilIdle()
      vm.updateDraft("Next message")
      upload("three.png")
      vm.send()
      advanceUntilIdle()
      assertEquals(listOf("first" to listOf(first), "first" to listOf(second)), calls)
      reply.complete(Unit)
      advanceUntilIdle()
      assertEquals("Next message", vm.state.value.draft)
      val third = vm.state.value.pendingAttachments.single()
      assertEquals("three.png", third.name)
      assertTrue(vm.state.value.canSend)
      vm.send()
      advanceUntilIdle()
      assertEquals("Next message" to listOf(third), calls.last())
      assertEquals("", vm.state.value.draft)
      assertTrue(vm.state.value.pendingAttachments.isEmpty())
    } finally {
      vm.viewModelScope.cancel()
      Dispatchers.resetMain()
    }
  }

  @Test
  fun aMessageSentAgainAfterALostAnswerKeepsItsIdUntilTheDraftChanges() = runTest {
    Dispatchers.setMain(StandardTestDispatcher(testScheduler))
    val fake = FakeKepikApi(latencyMillis = 1)
    val lost = KepikException(KepikClient.CODE_DISCONNECTED, "dropped")
    val expired = KepikException(KepikClient.CODE_EXPIRED, "expired")
    val answers = ArrayDeque<Throwable?>(listOf(lost, null, null, lost, lost, expired, null))
    val ids = mutableListOf<String?>()
    val client = object : KepikApi by fake {
      override suspend fun queue(sessionId: String, text: String, attachments: List<AttachmentItem>, cqid: String?) {
        ids += cqid
        answers.removeFirst()?.let { throw it }
      }
    }
    val vm = SessionViewModel(client, fake.createSession().sessionId)
    fun send(draft: String? = null) {
      draft?.let(vm::updateDraft)
      vm.send()
      advanceUntilIdle()
    }
    try {
      vm.setActive(true)
      advanceUntilIdle()
      send("Continue")
      assertEquals("Continue", vm.state.value.draft)
      send()
      assertEquals("", vm.state.value.draft)
      send("Continue")
      send("Other")
      vm.updateDraft("")
      send("Other")
      send()
      send()
      assertTrue(ids.none { it.isNullOrEmpty() })
      assertEquals(ids[0], ids[1])
      assertEquals(ids[4], ids[5])
      assertEquals(listOf(ids[0], ids[2], ids[3], ids[4], ids[6]), ids.distinct())
    } finally {
      vm.viewModelScope.cancel()
      Dispatchers.resetMain()
    }
  }

  @Test
  fun daemonRestartCanReuseLiveIdsWithoutLosingEitherCompletedTurn() = runTest {
    Dispatchers.setMain(StandardTestDispatcher(testScheduler))
    val fake = FakeKepikApi(latencyMillis = 1)
    val session = fake.createSession().sessionId
    val cursors = mutableListOf<Long?>()
    fun frame(fields: String) =
      checkNotNull(parseWireEvent(Json.parseToJsonElement("""{"session":"$session",$fields}""")))
    val client = object : KepikApi by fake {
      override val state = MutableStateFlow(ConnectionState.Connected)
      override val events = MutableSharedFlow<WireEvent>()

      override suspend fun attach(sessionId: String, sinceEventN: Long?): SessionSnapshot {
        cursors += sinceEventN
        val replay = if (cursors.size == 1) emptyList() else listOf(
          frame(
            """"event":"turn_end","turn_id":"first","stop_reason":"done",
              "event_n":17,"journal_n":17,"event_id":"e_journal_${session}_17""""
          )
        )
        return fake.attach(sessionId, sinceEventN).copy(replay = replay, liveTail = emptyList())
      }
    }
    suspend fun completeTurn(turn: String, row: Int) {
      suspend fun live(n: Int, fields: String, id: String = "e_${session}_$n") {
        client.events.emit(frame(""""turn_id":"$turn","event_n":$n,"event_id":"$id",$fields"""))
      }
      live(18, """"event":"turn_start"""")
      live(
        20,
        """"event":"user","journal_n":$row,"accepted_event_n":$row,"text":"Prompt $turn"""",
        "e_journal_${session}_$row",
      )
      live(21, """"event":"provider_request","request_id":"r-$turn","context_n":${row + 1}""")
      live(22, """"event":"text","text":"Reply """")
      live(23, """"event":"assistant_committed","text":"Reply $turn"""")
      live(24, """"event":"turn_end","stop_reason":"done"""")
    }
    val vm = SessionViewModel(client, session)
    try {
      vm.setActive(true)
      advanceUntilIdle()
      completeTurn("first", 10)
      advanceUntilIdle()
      vm.updateDraft("Unsent")
      client.state.value = ConnectionState.Reconnecting
      advanceUntilIdle()
      client.state.value = ConnectionState.Connected
      advanceUntilIdle()
      assertEquals(listOf(null, 10L), cursors)
      assertEquals(setOf(10L, 17L), vm.state.value.transcript.seenJournalNs)
      assertNull(vm.state.value.transcript.turnStartEventN)
      completeTurn("second", 19)
      advanceUntilIdle()
      val transcript = vm.state.value.transcript
      val replies = transcript.items.filterIsInstance<TranscriptItem.Assistant>()
      assertEquals(listOf("Reply first", "Reply second"), replies.map { it.text })
      assertTrue(replies.none { it.streaming })
      assertEquals(4, transcript.items.map { it.stableId() }.distinct().size)
      assertEquals("second", transcript.latestClosedTurnId)
      assertEquals(19L, transcript.lastJournalN)
      assertEquals("Unsent", vm.state.value.draft)
    } finally {
      vm.viewModelScope.cancel()
      Dispatchers.resetMain()
    }
  }

  @Test
  fun reconnectUsesOnlyDurablePositionsEvenAfterLiveEvents() = runTest {
    Dispatchers.setMain(StandardTestDispatcher(testScheduler))
    val fake = FakeKepikApi(latencyMillis = 1)
    val cursors = mutableListOf<Long?>()
    val client = object : KepikApi by fake {
      override val events = MutableSharedFlow<WireEvent>()

      override suspend fun attach(sessionId: String, sinceEventN: Long?): SessionSnapshot {
        cursors += sinceEventN
        return fake.attach(sessionId, sinceEventN).copy(replay = emptyList(), liveTail = emptyList())
      }
    }
    val vm = SessionViewModel(client, fake.createSession().sessionId)
    try {
      vm.setActive(true)
      advanceUntilIdle()
      val frames = listOf(
        """"event":"turn_start","event_n":100""",
        """"event":"user","event_n":101,"journal_n":2,"accepted_event_n":2,"text":"Hi"""",
      )
      for (fields in frames) {
        val raw = """{"session":"${vm.sessionId}","turn_id":"t",$fields}"""
        client.events.emit(checkNotNull(parseWireEvent(Json.parseToJsonElement(raw))))
        advanceUntilIdle()
        vm.setActive(false)
        vm.setActive(true)
        advanceUntilIdle()
      }
      assertEquals(listOf(null, null, 2L), cursors)
      assertEquals(101L, vm.state.value.transcript.lastEventN)
    } finally {
      vm.viewModelScope.cancel()
      Dispatchers.resetMain()
    }
  }

  @Test
  fun switchingChatsRestoresMembershipAndIsolatesAttachments() = runTest {
    Dispatchers.setMain(StandardTestDispatcher(testScheduler))
    val fake = FakeKepikApi(latencyMillis = 1)
    val attached = mutableListOf<String>()
    val client = object : KepikApi by fake {
      override suspend fun attach(sessionId: String, sinceEventN: Long?): SessionSnapshot {
        attached += sessionId
        return fake.attach(sessionId, sinceEventN).copy(provider = "openai")
      }
    }
    val first = SessionViewModel(client, fake.createSession().sessionId)
    val second = SessionViewModel(client, fake.createSession().sessionId)
    try {
      first.setActive(true)
      first.updateDraft("Unsent")
      advanceUntilIdle()
      assertEquals(listOf(first.sessionId), attached)
      assertNull(first.state.value.transcript.cwd)
      assertEquals("openai", first.state.value.transcript.provider)
      first.setActive(false)
      second.setActive(true)
      advanceUntilIdle()
      val item = fake.uploadAttachment(second.sessionId, null, "notes.txt", "text/plain", "YQ==")
      fake.queue(second.sessionId, "", listOf(item))
      fake.queue(first.sessionId, "Delayed event")
      advanceUntilIdle()
      val message = second.state.value.transcript.items.single() as TranscriptItem.User
      assertEquals("notes.txt", message.attachments.single().name)
      second.setActive(false)
      first.setActive(true)
      advanceUntilIdle()
      assertEquals(listOf(first.sessionId, second.sessionId, first.sessionId), attached)
      assertTrue(first.state.value.transcript.items.isEmpty())
      assertEquals("Unsent", first.state.value.draft)
    } finally {
      first.viewModelScope.cancel()
      second.viewModelScope.cancel()
      Dispatchers.resetMain()
    }
  }

  @Test
  fun modelFactsFollowASwitchAndAChoiceMadeInTheDetails() = runTest {
    Dispatchers.setMain(StandardTestDispatcher(testScheduler))
    val fake = FakeKepikApi(latencyMillis = 1)
    var levels = listOf("low")
    val refused = InputFact(value = false, source = FactSource.Service, sendable = true)
    val client = object : KepikApi by fake {
      override val events = MutableSharedFlow<WireEvent>()

      override suspend fun attach(sessionId: String, sinceEventN: Long?): SessionSnapshot {
        val snapshot = fake.attach(sessionId, sinceEventN)
        return snapshot.copy(
          session = snapshot.session.copy(model = "m"),
          provider = "custom-1",
          replay = emptyList(),
          liveTail = emptyList(),
          composerInputs = ComposerInputs(vision = refused),
        )
      }

      override suspend fun reasoning(sessionId: String, effort: String?) =
        ReasoningState(supported = true, levels = levels)
    }
    val vm = SessionViewModel(client, fake.createSession().sessionId)
    fun inputs() = vm.state.value.transcript.composerInputs
    val row =
      ProviderModelItem("m", vision = false)
        .withOverride(ModelOverride(mapOf(ModelFact.Vision to true)))
    try {
      vm.setActive(true)
      advanceUntilIdle()
      assertEquals(refused, inputs()?.vision)

      val accepted = ModelOverrideResult(ProviderStatusSnapshot(), "custom-1", "m", row)
      vm.onModelFactsChanged(accepted.copy(provider = "other"))
      vm.onModelFactsChanged(accepted.copy(row = row.copy(id = "n"), model = "n"))
      advanceUntilIdle()
      assertEquals(refused, inputs()?.vision)

      levels = listOf("low", "high")
      vm.onModelFactsChanged(accepted)
      advanceUntilIdle()
      assertEquals(InputFact(true, FactSource.Person, sendable = true), inputs()?.vision)
      assertEquals(levels, vm.state.value.transcript.reasoning?.levels)

      val effective = ReasoningState(supported = true, levels = listOf("max"))
      val facts = ComposerInputs(vision = InputFact(true, FactSource.Person, sendable = false))
      vm.onModelFactsChanged(accepted.copy(reasoning = effective, composerInputs = facts))
      advanceUntilIdle()
      assertEquals(facts, inputs())
      assertEquals(effective, vm.state.value.transcript.reasoning)

      // The old facts must not describe the new model.
      vm.switchProviderModel("custom-1", "n")
      advanceUntilIdle()
      assertNull(inputs())

      vm.switchProviderModel("custom-1", "org/m")
      advanceUntilIdle()
      vm.onModelFactsChanged(accepted.copy(reasoning = effective, composerInputs = facts))
      advanceUntilIdle()
      assertNull(inputs())

      // Facts that arrived with the switch are kept.
      vm.selectModel("o")
      client.events.emit(
        checkNotNull(
          parseWireEvent(
            Json.parseToJsonElement(
              """{"session":"${vm.sessionId}","event":"meta","event_n":900,"model":"o",
                "composer":{"inputs":{"vision":{"value":true,"source":"service","sendable":true}}}}""",
            ),
          ),
        ),
      )
      advanceUntilIdle()
      assertEquals(InputFact(true, FactSource.Service, sendable = true), inputs()?.vision)
    } finally {
      vm.viewModelScope.cancel()
      Dispatchers.resetMain()
    }
  }
}
