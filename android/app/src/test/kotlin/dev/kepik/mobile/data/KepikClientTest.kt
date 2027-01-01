package dev.kepik.mobile.data

import kotlinx.coroutines.CompletableDeferred
import kotlinx.coroutines.Dispatchers
import kotlinx.coroutines.async
import kotlinx.coroutines.channels.Channel
import kotlinx.coroutines.flow.collect
import kotlinx.coroutines.flow.first
import kotlinx.coroutines.flow.take
import kotlinx.coroutines.flow.toList
import kotlinx.coroutines.launch
import kotlinx.coroutines.plus
import kotlinx.coroutines.test.StandardTestDispatcher
import kotlinx.coroutines.test.TestCoroutineScheduler
import kotlinx.coroutines.test.advanceTimeBy
import kotlinx.coroutines.test.runTest
import kotlinx.coroutines.withContext
import kotlinx.coroutines.withTimeout
import kotlinx.coroutines.yield
import kotlinx.serialization.json.JsonObject
import kotlinx.serialization.json.JsonPrimitive
import kotlinx.serialization.json.boolean
import kotlinx.serialization.json.buildJsonArray
import kotlinx.serialization.json.buildJsonObject
import kotlinx.serialization.json.jsonObject
import kotlinx.serialization.json.jsonArray
import kotlinx.serialization.json.jsonPrimitive
import kotlinx.serialization.json.put
import okhttp3.OkHttpClient
import okhttp3.Response
import okhttp3.WebSocket
import okhttp3.WebSocketListener
import okhttp3.mockwebserver.MockResponse
import okhttp3.mockwebserver.MockWebServer
import org.junit.After
import org.junit.Assert.assertEquals
import org.junit.Assert.assertNotEquals
import org.junit.Assert.assertNotNull
import org.junit.Assert.assertTrue
import org.junit.Before
import org.junit.Test

class KepikClientTest {

  private lateinit var server: MockWebServer
  private lateinit var httpClient: OkHttpClient
  private val serverSockets = mutableListOf<WebSocket>()

  @Before
  fun startServer() {
    httpClient = OkHttpClient.Builder().build()
    server = MockWebServer()
    server.start()
  }

  @After
  fun stopServer() {
    // MockWebServer.close() waits for every connection queue to go idle, so an
    // open WebSocket must be torn down explicitly before the server shuts down.
    synchronized(serverSockets) {
      serverSockets.forEach { socket -> runCatching { socket.cancel() } }
      serverSockets.clear()
    }
    httpClient.dispatcher.executorService.shutdown()
    httpClient.connectionPool.evictAll()
    server.shutdown()
  }

  private fun endpoint(): String = server.url("/").toString()

  /** Enqueues one WebSocket upgrade; the client's first connection gets it. */
  private fun upgrade(
    onOpenSocket: (WebSocket) -> Unit = {},
    onText: (WebSocket, String) -> Unit = { _, _ -> },
  ) {
    server.enqueue(
      MockResponse()
        .withWebSocketUpgrade(
          object : WebSocketListener() {
            override fun onOpen(webSocket: WebSocket, response: Response) {
              synchronized(serverSockets) { serverSockets += webSocket }
              onOpenSocket(webSocket)
            }

            override fun onMessage(webSocket: WebSocket, text: String) {
              onText(webSocket, text)
            }

            override fun onClosing(webSocket: WebSocket, code: Int, reason: String) {
              // Echo the close frame so the client can finish the handshake.
              webSocket.close(1000, null)
            }
          }
        )
    )
  }

  private fun response(request: JsonObject, result: JsonObject): String {
    val reqId = request["req_id"]!!
    return buildJsonObject {
      put("req_id", reqId)
      put("id", reqId)
      put("result", result)
    }
      .toString()
  }

  private fun request(text: String): JsonObject = WireJson.parseToJsonElement(text).jsonObject

  private fun part(offset: Int, total: Int, data: String): JsonObject = buildJsonObject {
    put("_kepik_part", offset)
    put("total_bytes", total)
    put("data", data)
  }

  @Test
  fun replyPartsKeepHistoryPendingWhileEventsAndOtherRepliesArrive() = runTest {
    val requests = Channel<Pair<WebSocket, JsonObject>>(Channel.UNLIMITED)
    upgrade { socket, text -> requests.trySend(socket to request(text)) }
    val logs = mutableListOf<String>()
    val client = KepikClient(scope = backgroundScope, httpClient = httpClient, logger = { line, _ -> logs += line })
    try {
      client.connect(endpoint())
      val event = async { client.events.first() }
      val history = async { client.history("s_1") }
      val (socket, frame) = requests.receive()
      assertEquals(JsonPrimitive(true), frame["reply_parts"])
      val first = """{"row":"été🌿"""
      val last = """\nfin"}"""
      val offset = first.encodeToByteArray().size
      val total = offset + last.encodeToByteArray().size
      socket.send(response(frame, part(0, total, first)))
      socket.send("""{"session":"s_1","event":"text","text":"live"}""")
      assertEquals("live", event.await().text)
      val version = async { client.version() }
      val (_, other) = requests.receive()
      assertTrue("reply_parts" !in other)
      socket.send(response(other, request("""{"protocol":"1"}""")))
      assertEquals(JsonPrimitive("1"), version.await()["protocol"])
      assertTrue(!history.isCompleted)
      socket.send(response(frame, part(offset, total, last)))
      assertEquals(request(first + last), history.await())
      val thread = async { client.subagentThread("s_1", "child") }
      val (_, child) = requests.receive()
      assertEquals(JsonPrimitive(true), child["reply_parts"])
      socket.send(response(child, request("""{"handle":"child"}""")))
      assertEquals("child", thread.await().handle)
      assertTrue(logs.isEmpty())
    } finally {
      client.disconnect()
    }
  }

  @OptIn(kotlinx.coroutines.ExperimentalCoroutinesApi::class)
  @Test
  fun onlyAnotherPartExtendsTheWaitForAnInterruptedHistory() = runTest {
    val requests = Channel<Pair<WebSocket, JsonObject>>(Channel.UNLIMITED)
    upgrade { socket, text -> requests.trySend(socket to request(text)) }
    // Socket callbacks run on real OkHttp threads. Advance the part timer only after each receipt.
    val clock = TestCoroutineScheduler()
    val client = KepikClient(
      scope = backgroundScope, httpClient = httpClient, logger = { _, _ -> },
      partTimer = clock + StandardTestDispatcher(clock),
    )
    try {
      client.connect(endpoint())
      val history = async { runCatching { client.history("s_1") }.exceptionOrNull() }
      val (socket, frame) = requests.receive()
      suspend fun step(piece: String?) {
        val seen = async { client.events.first() }
        yield()
        if (piece != null) socket.send(response(frame, part(if (piece == "{") 0 else 1, 3, piece)))
        socket.send("""{"session":"s_1","event":"text","text":"live"}""")
        seen.await()
        clock.advanceTimeBy(16_000)
        yield()
      }
      step("{")
      step(" ")
      assertTrue(!history.isCompleted)
      step(null)
      assertTrue(history.isCompleted)
      assertEquals(KepikClient.CODE_DISCONNECTED, (history.await() as? KepikException)?.code)
    } finally {
      client.disconnect()
    }
  }

  @OptIn(kotlinx.coroutines.ExperimentalCoroutinesApi::class)
  @Test
  fun interruptedOrCorruptHistoryNeverResolvesAcrossConnections() = runTest {
    upgrade { socket, text ->
      socket.send(response(request(text), part(0, 2, "{")))
      socket.close(1011, "interrupted")
    }
    upgrade { socket, text ->
      socket.send(response(request(text), part(0, 2, "{")))
      socket.send(response(request(text), part(0, 2, "}")))
    }
    for (malformed in listOf("""{"result":{"_kepik_part":""", "[]")) {
      upgrade { socket, text ->
        socket.send(response(request(text), part(0, 2, "{")))
        socket.send(malformed)
        // Even a valid final part cannot rescue a broken stream.
        socket.send(response(request(text), part(1, 2, "}")))
      }
    }
    upgrade { socket, text ->
      socket.send(response(request(text), part(0, 2, "{")))
      socket.send(response(request(text), part(1, 2, "}")))
    }
    // Keep the previous reconnect suspended while the newly opened socket
    // sends a corrupt reply. Its close must still schedule the next reconnect.
    val clock = TestCoroutineScheduler()
    val client = KepikClient(
      scope = backgroundScope + clock + StandardTestDispatcher(clock),
      httpClient = httpClient,
      logger = { _, _ -> },
    )
    try {
      client.connect(endpoint())
      repeat(4) {
        val failure = runCatching { client.history("s_1") }.exceptionOrNull()
        assertEquals(KepikClient.CODE_DISCONNECTED, (failure as? KepikException)?.code)
        client.state.first { it == ConnectionState.Reconnecting }
        clock.advanceTimeBy(Backoff.INITIAL_DELAY_MILLIS + 1)
        withContext(Dispatchers.IO) {
          withTimeout(5_000) { client.state.first { it == ConnectionState.Connected } }
        }
      }
      assertEquals(request("{}"), client.history("s_1"))
    } finally {
      client.disconnect()
      clock.runCurrent()
    }
  }

  @Test
  fun transcriptPagingUsesTheAdvertisedReplayProjectionAndExclusiveCursor() = runTest {
    val frames = mutableListOf<JsonObject>()
    upgrade { socket, text ->
      val frame = request(text)
      frames += frame
      val result = if (frame["method"] == JsonPrimitive("attach")) {
        request("""{"session":{"session_id":"s_1"},"history_replay":true}""")
      } else {
        request("""{"session_id":"s_1","replay":[],"before_event_n":20,"start_event_n":0,"has_earlier":false}""")
      }
      socket.send(response(frame, result))
    }
    val client = KepikClient(scope = backgroundScope, httpClient = httpClient, logger = { _, _ -> })
    try {
      client.connect(endpoint())
      assertTrue(client.attach("s_1", 19).historyReplay)
      assertEquals(JsonPrimitive(true), frames.first()["reply_parts"])
      val page = client.historyReplay("s_1", 20, 200)
      assertEquals(0, page["replay"]!!.jsonArray.size)
      assertEquals(
        request("""{"method":"history","session_id":"s_1","projection":"replay","before_event_n":20,"limit":200,"reply_parts":true}"""),
        frames.last() - "req_id",
      )
      assertTrue(!parseSessionSnapshot(request("""{"history_replay":"true"}""")).historyReplay)
      assertTrue(!parseSessionSnapshot(request("""{}""")).historyReplay)
    } finally {
      client.disconnect()
    }
  }

  @Test
  fun providerChatAttachesBeforeQueueAndOnlySendsStagedReferences() = runTest {
    val frames = mutableListOf<JsonObject>()
    upgrade { socket, text ->
      val frame = request(text)
      frames += frame
      val result =
        when (frame["method"]?.jsonPrimitive?.content) {
          "upload_attachment" ->
            request("""{"id":"af","staged_id":"af","name":"pic.jpg","is_image":true,"staged_path":"/private/pic.jpg","relative_path":"staged_uploads/af/pic.jpg"}""")
          "providers" ->
            request("""{"session":{"session_id":"s_1","model":"vision","managed_space":true}}""")
          "attach" -> request("""{"session":{"session_id":"s_1"},"provider":"openai"}""")
          else -> request("""{"accepted":true}""")
        }
      socket.send(response(frame, result))
    }
    val client = KepikClient(scope = backgroundScope, httpClient = httpClient, logger = { _, _ -> })
    try {
      client.connect(endpoint())
      val draft = mutableListOf<AttachmentItem>()
      val photo = PendingUpload {
        DecodedUploadPayload("pic.jpg", "image/jpeg", "YWJj", true, localUri = "content://picker/pic")
      }
      client.uploadSelection(null, draft, listOf(photo)) { draft += it }
      assertEquals("YWJj", draft.single().previewBase64)
      val created = client.providersStart("openai", "vision")
      assertTrue(created.managedSpace)
      client.queue(created.session.sessionId, "", draft, cqid = "c-1")
      assertEquals(
        listOf("upload_attachment", "providers", "attach", "queue"),
        frames.map { it["method"]!!.jsonPrimitive.content },
      )
      assertTrue("cwd" !in frames[0] && "session_id" !in frames[0])
      assertTrue("cwd" !in frames[1])
      assertEquals("start", frames[1]["op"]!!.jsonPrimitive.content)
      assertEquals("openai", frames[1]["provider"]!!.jsonPrimitive.content)
      assertEquals("s_1", frames[2]["session_id"]!!.jsonPrimitive.content)
      assertEquals("c-1", frames.last()["cqid"]!!.jsonPrimitive.content)
      val ref = frames.last()["attachments"]!!.jsonArray.single().jsonObject
      assertEquals("af", ref["staged_id"]!!.jsonPrimitive.content)
      assertTrue(listOf("local_uri", "data_base64", "preview_base64", "staged_path").none { it in ref })
    } finally {
      client.disconnect()
    }
  }

  @Test
  fun aRepeatedMessageWhoseFirstCopyWasCancelledMustNotClearTheDraft() = runTest {
    upgrade { socket, text ->
      socket.send(response(request(text), request("""{"accepted":true,"delivery":"cancelled","qid":"q2"}""")))
    }
    val client = KepikClient(scope = backgroundScope, httpClient = httpClient, logger = { _, _ -> })
    try {
      client.connect(endpoint())
      val failure = runCatching { client.queue("s_1", "Draft", cqid = "c-1") }.exceptionOrNull()
      assertEquals("expired", (failure as? KepikException)?.code)
    } finally {
      client.disconnect()
    }
  }

  @Test
  fun acceptedQueueItemThatExpiredMustNotClearTheDraft() = runTest {
    upgrade { socket, text ->
      val frame = request(text)
      val result = request(
        """{"accepted":true,"delivery":"expired","qid":"q2","queue":[
          {"qid":"q1","detail":"Old failure"},
          {"qid":"q2","detail":"Upload is missing"}
        ]}"""
      )
      socket.send(response(frame, result))
    }
    val client = KepikClient(scope = backgroundScope, httpClient = httpClient, logger = { _, _ -> })
    try {
      client.connect(endpoint())
      val failure = runCatching { client.queue("s_1", "Draft") }.exceptionOrNull()
      assertEquals("expired", (failure as? KepikException)?.code)
      assertEquals("Upload is missing", failure?.message)
    } finally {
      client.disconnect()
    }
  }

  @Test
  fun batchUploadsInOrderAndKeepsEarlierSuccessOnReadFailure() = runTest {
    val client = FakeKepikApi(latencyMillis = 1)
    val draft = mutableListOf<AttachmentItem>()
    val readOrder = mutableListOf<Int>()
    val files = listOf(
      PendingUpload { DecodedUploadPayload("a.txt", "text/plain", "YQ==", false) },
      PendingUpload {
        readOrder += draft.size
        null
      },
    )
    val error = runCatching { client.uploadSelection("s_1", draft, files) { draft += it } }.exceptionOrNull()
    assertTrue(error?.message.orEmpty().contains("file 2"))
    assertEquals(listOf(1), readOrder)
    assertEquals("a.txt", draft.single().name)
    val repeated = List(16) { files.first() }
    val overflow = runCatching { client.uploadSelection("s_1", draft, repeated) { draft += it } }
    assertTrue(overflow.exceptionOrNull() is IllegalArgumentException)
    assertEquals(1, draft.size)
  }

  @Test
  fun requestsAreCorrelatedByReqIdNotOrder() = runTest {
    val received = mutableListOf<JsonObject>()
    val versionResult = buildJsonObject { put("protocol", "1"); put("schema_version", 7) }
    val sessionsResult = buildJsonObject {
      put(
        "sessions",
        buildJsonArray {
          add(
            buildJsonObject {
              put("session_id", "s_1")
              put("cwd", "/home/alex/kepik")
              put("title", "Wire protocol review")
              put("model", "claude-sonnet-4.5")
              put("running", true)
              put("last_event_n", 42)
            }
          )
        },
      )
    }

    upgrade { webSocket, text ->
      val frame = request(text)
      received += frame
      if (received.size == 2) {
        // Answer the newest request first: correlation must be by req_id, not order.
        for (answer in listOf(received[1], received[0])) {
          val method = answer["method"]!!.jsonPrimitive.content
          val result = if (method == "version") versionResult else sessionsResult
          webSocket.send(response(answer, result))
        }
      }
    }

    val client = KepikClient(scope = backgroundScope, httpClient = httpClient, logger = { _, _ -> })
    try {
      client.connect(endpoint())
      val version = async { client.version() }
      val sessions = async { client.sessions() }

      assertEquals("1", version.await()["protocol"]!!.jsonPrimitive.content)
      assertEquals(listOf("s_1"), sessions.await().map { it.sessionId })
      assertEquals(2, received.size)
      assertNotEquals(received[0]["req_id"], received[1]["req_id"])
      assertNotEquals(
        received[0]["method"]!!.jsonPrimitive.content,
        received[1]["method"]!!.jsonPrimitive.content,
      )
    } finally {
      client.disconnect()
    }
  }

  @Test
  fun errorFrameBecomesKepikException() = runTest {
    upgrade { webSocket, text ->
      val frame = request(text)
      webSocket.send(
        buildJsonObject {
          put("req_id", frame["req_id"]!!)
          put(
            "error",
            buildJsonObject {
              put("code", "attach")
              put("message", "session s_missing is unknown")
            },
          )
        }
          .toString()
      )
    }

    val client = KepikClient(scope = backgroundScope, httpClient = httpClient, logger = { _, _ -> })
    try {
      client.connect(endpoint())
      val failure =
        try {
          client.attach("s_missing")
          null
        } catch (error: KepikException) {
          error
        }

      assertNotNull(failure)
      assertEquals("attach", failure?.code)
      assertEquals("session s_missing is unknown", failure?.message)
    } finally {
      client.disconnect()
    }
  }

  @Test
  fun malformedFrameIsSkippedAndNextEventIsParsed() = runTest {
    upgrade { webSocket, text ->
      val frame = request(text)
      webSocket.send("{ this is not json")
      webSocket.send("""{"session":"s_1","event":"assistant_committed","event_n":7,"text":"hello"}""")
      webSocket.send("""{"session":"s_1","event":"brand_new_kind","event_n":8}""")
      webSocket.send(response(frame, buildJsonObject { put("ok", true) }))
    }

    val client = KepikClient(scope = backgroundScope, httpClient = httpClient, logger = { _, _ -> })
    try {
      client.connect(endpoint())
      val collected = async { client.events.take(2).toList() }
      yield()
      client.ping()

      val events = collected.await()
      assertEquals(listOf("assistant_committed", "brand_new_kind"), events.map { it.event })
      assertEquals(7L, events[0].eventN)
      assertEquals(8L, events[1].eventN)
    } finally {
      client.disconnect()
    }
  }

  @Test
  fun responseForUnknownReqIdDoesNotBreakTheLoop() = runTest {
    upgrade { webSocket, text ->
      val frame = request(text)
      webSocket.send("""{"req_id":"ghost","result":{"ok":false}}""")
      webSocket.send(response(frame, buildJsonObject { put("ok", true) }))
    }

    val client = KepikClient(scope = backgroundScope, httpClient = httpClient, logger = { _, _ -> })
    try {
      client.connect(endpoint())
      assertTrue(client.ping()["ok"]!!.jsonPrimitive.boolean)
    } finally {
      client.disconnect()
    }
  }

  @Test
  fun requestBeforeConnectFailsWithNotConnected() = runTest {
    val client = KepikClient(scope = backgroundScope, httpClient = httpClient, logger = { _, _ -> })
    val failure =
      try {
        client.sessions()
        null
      } catch (error: KepikException) {
        error
      }

    assertEquals(KepikClient.CODE_NOT_CONNECTED, failure?.code)
  }

  @OptIn(kotlinx.coroutines.ExperimentalCoroutinesApi::class)
  @Test
  fun reconnectsAfterServerCloses() = runTest {
    val secondOpen = CompletableDeferred<Unit>()
    upgrade(onOpenSocket = { webSocket -> webSocket.close(1011, "daemon restart") })
    upgrade(onOpenSocket = { secondOpen.complete(Unit) })

    val client = KepikClient(scope = backgroundScope, httpClient = httpClient, logger = { _, _ -> })
    val states = Channel<ConnectionState>(Channel.UNLIMITED)
    val collector = launch { client.state.collect { states.send(it) } }
    try {
      client.connect(endpoint())

      // The daemon closes the first socket; the client must report Reconnecting
      // before any retry (the retry waits one virtual second).
      while (states.receive() != ConnectionState.Reconnecting) {
        // keep draining until the drop is observed
      }
      assertEquals(ConnectionState.Reconnecting, client.state.value)

      advanceTimeBy(Backoff.INITIAL_DELAY_MILLIS + 1)
      secondOpen.await()
      assertEquals(ConnectionState.Connected, client.state.value)
    } finally {
      collector.cancel()
      client.disconnect()
    }
  }

  @Test
  fun disconnectReturnsToIdleAndStopsRequests() = runTest {
    upgrade { _, _ -> }
    val client = KepikClient(scope = backgroundScope, httpClient = httpClient, logger = { _, _ -> })
    client.connect(endpoint())
    assertEquals(ConnectionState.Connected, client.state.value)

    client.disconnect()
    assertEquals(ConnectionState.Idle, client.state.value)

    val failure =
      try {
        client.ping()
        null
      } catch (error: KepikException) {
        error
      }
    assertEquals(KepikClient.CODE_NOT_CONNECTED, failure?.code)
    assertEquals(null, client.latencyMs.value)
  }

  @Test
  fun pingMeasuresLatencyMsAndControlRpcsSendExpectedPayloads() = runTest {
    val received = mutableListOf<JsonObject>()
    upgrade { webSocket, text ->
      val frame = request(text)
      received += frame
      val method = frame["method"]!!.jsonPrimitive.content
      val result =
        when (method) {
          "ping" -> buildJsonObject { put("ok", true) }
          "new" ->
            buildJsonObject {
              put(
                "session",
                buildJsonObject {
                  put("session_id", "s_new")
                  put("cwd", "/work/kepik")
                  put("model", "gpt-5.4")
                },
              )
            }
          "reasoning" ->
            buildJsonObject {
              put("supported", true)
              put("levels", buildJsonArray { add(JsonPrimitive("low")); add(JsonPrimitive("high")) })
              put("effort", "high")
              put("override", "high")
            }
          "permissions" ->
            buildJsonObject {
              put("mode", "auto")
              put("override", "auto")
              put("default_mode", "ask")
              put("posture", "project")
            }
          "queue_cancel",
          "answer",
          "queue_edit",
          "edit_turn",
          "override_refusal" -> buildJsonObject { put("accepted", true) }
          "fork_at_turn" -> buildJsonObject { put("session_id", "sess_forked") }
          "models" ->
            buildJsonObject {
              put("current", "gpt-5.4")
              put("models", buildJsonArray { add(buildJsonObject { put("id", "gpt-5.4") }) })
            }
          else -> buildJsonObject { put("ok", true) }
        }
      webSocket.send(response(frame, result))
    }

    val client = KepikClient(scope = backgroundScope, httpClient = httpClient, logger = { _, _ -> })
    try {
      client.connect(endpoint())
      client.ping()
      assertNotNull(client.latencyMs.value)

      val created = client.createSession("/work/kepik", "gpt-5.4")
      assertEquals("s_new", created.sessionId)
      assertEquals("gpt-5.4", created.model)

      val r = client.reasoning("s_new", "high")
      assertEquals("high", r.effort)

      val p = client.permissions("s_new", "auto")
      assertEquals("auto", p.mode)

      client.queueCancel("s_new", "q_9")
      client.dismissAsk("s_new", "g_ask_1")
      val forked = client.forkAtTurn("s_new", "turn_1")
      assertEquals("sess_forked", forked.sessionId)
      client.editTurn("s_new", "turn_1", "revised", latestTurnId = "turn_2")
      client.overrideRefusal("s_new", "turn_1")

      val newReq = received.first { it["method"]!!.jsonPrimitive.content == "new" }
      assertEquals("/work/kepik", newReq["cwd"]!!.jsonPrimitive.content)
      assertEquals("gpt-5.4", newReq["model"]!!.jsonPrimitive.content)

      val reasoningReq = received.first { it["method"]!!.jsonPrimitive.content == "reasoning" }
      assertEquals("s_new", reasoningReq["session_id"]!!.jsonPrimitive.content)
      assertEquals("high", reasoningReq["effort"]!!.jsonPrimitive.content)

      val permsReq = received.first { it["method"]!!.jsonPrimitive.content == "permissions" }
      assertEquals("s_new", permsReq["session_id"]!!.jsonPrimitive.content)
      assertEquals("auto", permsReq["mode"]!!.jsonPrimitive.content)

      val cancelReq = received.first { it["method"]!!.jsonPrimitive.content == "queue_cancel" }
      assertEquals("s_new", cancelReq["session_id"]!!.jsonPrimitive.content)
      assertEquals("q_9", cancelReq["qid"]!!.jsonPrimitive.content)

      val dismissReq = received.first { it["method"]!!.jsonPrimitive.content == "answer" }
      assertEquals("s_new", dismissReq["session_id"]!!.jsonPrimitive.content)
      assertEquals("g_ask_1", dismissReq["gate_id"]!!.jsonPrimitive.content)
      assertEquals("deny", dismissReq["decision"]!!.jsonPrimitive.content)

      val forkReq = received.first { it["method"]!!.jsonPrimitive.content == "fork_at_turn" }
      assertEquals("turn_1", forkReq["turn_id"]!!.jsonPrimitive.content)
      assertEquals("after", forkReq["boundary"]!!.jsonPrimitive.content)

      val editReq = received.first { it["method"]!!.jsonPrimitive.content == "edit_turn" }
      assertEquals("turn_1", editReq["turn_id"]!!.jsonPrimitive.content)
      assertEquals("turn_2", editReq["latest_turn_id"]!!.jsonPrimitive.content)
    } finally {
      client.disconnect()
    }
  }

  @Test
  fun modelOverridesUseTheExactFrames() = runTest {
    val received = Channel<JsonObject>(Channel.UNLIMITED)
    upgrade { socket, text ->
      val frame = request(text)
      received.trySend(frame)
      socket.send(
        response(
          frame,
          request(
            """{"connected":true,"provider":"custom-1","model":"org/m","row":{"id":"org/m","vision":true,
              "overrides":{"vision":true},"reported":{"vision":false}},
              "reasoning":{"supported":true,"choices":["default","max"]},
              "composer":{"inputs":{"vision":{"value":true,"source":"person","sendable":false}}}}""",
          ),
        ),
      )
    }
    val client = KepikClient(scope = backgroundScope, httpClient = httpClient, logger = { _, _ -> })
    suspend fun sent(op: String): JsonObject {
      while (true) {
        val frame = received.receive()
        if (frame["op"] == JsonPrimitive(op)) return frame
      }
    }
    try {
      client.connect(endpoint())
      val patch = request("""{"vision":true,"reasoning_levels":null}""")
      val result = client.providersSetModelOverride("custom-1", "org/m", patch)
      assertEquals(
        request("""{"method":"providers","op":"set_model_override","provider":"custom-1","model":"org/m","override":$patch}"""),
        sent("set_model_override") - "req_id",
      )
      assertEquals("custom-1" to "org/m", result.provider to result.model)
      assertEquals(false, result.row?.serviceFact(ModelFact.Vision))
      val active = client.providersSetModelOverride("custom-1", "org/m", patch, sessionId = "s")
      assertEquals(
        request("""{"method":"providers","op":"set_model_override","provider":"custom-1","model":"org/m","override":$patch,"session_id":"s"}"""),
        sent("set_model_override") - "req_id",
      )
      assertEquals(listOf("default", "max"), active.reasoning?.choices)
      assertEquals(InputFact(true, FactSource.Person, false), active.composerInputs?.vision)

      client.providersSaveCustom("p1", replace = false, hidden = emptyList(), key = null, overrides = mapOf("org/m" to patch))
      assertEquals(request("""{"org/m":$patch}"""), sent("save_provider")["overrides"])
      client.providersSaveCustom("p1", replace = false, hidden = emptyList(), key = null)
      assertTrue("overrides" !in sent("save_provider"))
    } finally {
      client.disconnect()
    }
  }
}
