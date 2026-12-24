package dev.kepik.mobile.data

import kotlinx.coroutines.CompletableDeferred
import kotlinx.coroutines.async
import kotlinx.coroutines.channels.Channel
import kotlinx.coroutines.flow.collect
import kotlinx.coroutines.flow.take
import kotlinx.coroutines.flow.toList
import kotlinx.coroutines.launch
import kotlinx.coroutines.test.advanceTimeBy
import kotlinx.coroutines.test.runTest
import kotlinx.coroutines.yield
import kotlinx.serialization.json.JsonObject
import kotlinx.serialization.json.boolean
import kotlinx.serialization.json.buildJsonArray
import kotlinx.serialization.json.buildJsonObject
import kotlinx.serialization.json.jsonObject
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
              put("cwd", "/home/marty/kepik")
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
  }
}
