package dev.kepik.mobile.data

import android.util.Log
import java.util.Locale
import java.util.concurrent.ConcurrentHashMap
import java.util.concurrent.TimeUnit
import java.util.concurrent.atomic.AtomicLong
import kotlin.coroutines.CoroutineContext
import kotlinx.coroutines.CancellationException
import kotlinx.coroutines.CompletableDeferred
import kotlinx.coroutines.CoroutineScope
import kotlinx.coroutines.Dispatchers
import kotlinx.coroutines.Job
import kotlinx.coroutines.channels.BufferOverflow
import kotlinx.coroutines.delay
import kotlinx.coroutines.flow.MutableSharedFlow
import kotlinx.coroutines.flow.MutableStateFlow
import kotlinx.coroutines.flow.SharedFlow
import kotlinx.coroutines.flow.StateFlow
import kotlinx.coroutines.flow.asSharedFlow
import kotlinx.coroutines.flow.asStateFlow
import kotlinx.coroutines.launch
import kotlinx.coroutines.sync.Mutex
import kotlinx.coroutines.sync.withLock
import kotlinx.coroutines.withContext
import kotlinx.serialization.json.Json
import kotlinx.serialization.json.JsonElement
import kotlinx.serialization.json.JsonNull
import kotlinx.serialization.json.JsonObject
import kotlinx.serialization.json.JsonPrimitive
import kotlinx.serialization.json.buildJsonArray
import kotlinx.serialization.json.buildJsonObject
import kotlinx.serialization.json.contentOrNull
import kotlinx.serialization.json.put
import okhttp3.OkHttpClient
import okhttp3.Request
import okhttp3.Response
import okhttp3.WebSocket
import okhttp3.WebSocketListener

/** The daemon surface the app talks to. Implemented by [KepikClient] and [FakeKepikApi]. */
interface KepikApi {
  /** Connection lifecycle, safe to collect from the UI. */
  val state: StateFlow<ConnectionState>

  /** Most recent round-trip latency measured by [ping], in milliseconds. */
  val latencyMs: StateFlow<Long?>

  /**
   * Every server frame carrying an `event` field. Replay is 0: the attach
   * snapshot owns history, this flow owns live frames only. The UI dedupes by
   * `eventN`/`journalN`.
   */
  val events: SharedFlow<WireEvent>

  /** Opens the socket and awaits the first open attempt (see [KepikClient]). */
  suspend fun connect(url: String)

  /** Closes the socket and stops reconnecting. */
  fun disconnect()

  suspend fun version(): JsonObject

  suspend fun sessions(): List<SessionSummary>

  suspend fun createSession(cwd: String? = null, model: String? = null): SessionSummary

  suspend fun attach(sessionId: String, sinceEventN: Long? = null): SessionSnapshot

  suspend fun history(sessionId: String, start: Long? = null, limit: Int? = null): JsonObject

  /** Public transcript rows only, when attach advertised history_replay. */
  suspend fun historyReplay(sessionId: String, beforeEventN: Long, limit: Int): JsonObject

  /** The daemon runs a message once per [cqid], however often it is sent. */
  suspend fun queue(
    sessionId: String,
    text: String,
    attachments: List<AttachmentItem> = emptyList(),
    cqid: String? = null,
  )

  suspend fun uploadAttachment(
    sessionId: String?,
    cwd: String?,
    name: String,
    mediaType: String,
    dataBase64: String,
  ): AttachmentItem

  suspend fun attachmentPreview(sessionId: String, relativePath: String): AttachmentPreviewResult

  suspend fun queueEdit(sessionId: String, qid: String, text: String)

  suspend fun queueCancel(sessionId: String, qid: String)

  suspend fun interrupt(sessionId: String)

  suspend fun approve(sessionId: String, gateId: String, decision: String)

  suspend fun answer(sessionId: String, gateId: String, answer: String)

  suspend fun dismissAsk(sessionId: String, gateId: String)

  suspend fun setModel(sessionId: String, model: String)

  suspend fun ping(): JsonObject

  suspend fun models(sessionId: String): JsonObject

  suspend fun modelsCatalog(sessionId: String): ModelsCatalog

  suspend fun reasoning(sessionId: String, effort: String? = null): ReasoningState

  suspend fun permissions(sessionId: String, mode: String? = null): PermissionsState

  suspend fun forkAtTurn(sessionId: String, turnId: String, boundary: String = "after"): SessionSummary

  suspend fun editTurn(sessionId: String, turnId: String, text: String, latestTurnId: String? = null)

  suspend fun continueTurn(sessionId: String, turnId: String)

  suspend fun overrideRefusal(sessionId: String, turnId: String? = null, note: String? = null)

  suspend fun permissionsGlobal(
    mode: String? = null,
    allowNetworkInAuto: Boolean? = null,
    allowReadOutsideProject: Boolean? = null,
  ): PermissionsState

  suspend fun capabilities(): CapabilitiesSnapshot

  suspend fun report(sessionId: String): ReportResult

  suspend fun subagentThread(
    sessionId: String,
    handle: String,
    childSessionId: String? = null,
    sinceEventN: Long? = null,
  ): SubagentThreadSnapshot

  suspend fun providersStatus(): ProviderStatusSnapshot

  suspend fun providersConnect(
    provider: String,
    refresh: Boolean = false,
    manualReload: Boolean = false,
    manualModel: String? = null,
  ): ProviderConnectResult

  suspend fun providersStart(
    provider: String,
    model: String,
    cwd: String? = null,
  ): ProviderStartResult

  suspend fun providersSwitchModel(sessionId: String, provider: String, model: String): JsonObject

  suspend fun providersSaveKey(provider: String, key: String): ProviderStatusSnapshot

  suspend fun providersForgetKey(provider: String): ProviderStatusSnapshot

  suspend fun providersSelectAccount(provider: String, accountId: String): ProviderStatusSnapshot

  suspend fun providersAutoSwitch(provider: String, enabled: Boolean): ProviderStatusSnapshot

  suspend fun providersRemoveAccount(provider: String, accountId: String): ProviderStatusSnapshot

  suspend fun providersPreviewCustom(
    label: String,
    baseUrl: String,
    source: String = "standard",
    manual: List<String> = emptyList(),
    key: String? = null,
    providerId: String? = null,
    revision: String? = null,
  ): CustomProviderPreview

  suspend fun providersSaveCustom(
    previewId: String,
    replace: Boolean = false,
    hidden: List<String> = emptyList(),
    key: String? = null,
    /** Patches by model ID, with the keys of [providersSetModelOverride]. */
    overrides: Map<String, JsonObject> = emptyMap(),
  ): ProviderStatusSnapshot

  /** Applies a [ModelOverride.patchTo] patch. An absent key stays, `null` returns it to Auto. */
  suspend fun providersSetModelOverride(
    provider: String,
    model: String,
    patch: JsonObject,
    sessionId: String? = null,
  ): ModelOverrideResult

  suspend fun providersRemoveCustom(providerId: String, revision: String): ProviderStatusSnapshot

  /** Read-only PC theme projection: `{accent, dark, color_style, source}`. */
  suspend fun theme(): JsonObject
}

/**
 * Pure reconnect schedule: 1s, 2s, 4s, 8s, 16s, then 30s forever.
 *
 * `attempt` is the number of failures already observed. [nextDelayMillis] is
 * the wait before the next attempt; [next] advances, [reset] returns to the
 * first attempt and is applied whenever a socket opens successfully.
 */
data class Backoff(val attempt: Int = 0) {
  val nextDelayMillis: Long
    get() = delayFor(attempt + 1)

  fun next(): Backoff = Backoff(attempt + 1)

  fun reset(): Backoff = Backoff(0)

  companion object {
    const val INITIAL_DELAY_MILLIS: Long = 1_000L
    const val MAX_DELAY_MILLIS: Long = 30_000L

    /** Wait before attempt [attempt] (1-based). */
    fun delayFor(attempt: Int): Long {
      if (attempt <= 1) return INITIAL_DELAY_MILLIS
      var wait = INITIAL_DELAY_MILLIS
      repeat(attempt - 1) { wait = (wait * 2).coerceAtMost(MAX_DELAY_MILLIS) }
      return wait
    }
  }
}

/**
 * WebSocket client for the Kepik daemon.
 *
 * Requests are flat JSON objects correlated by an exact `req_id`; responses are
 * settled on a per-request [CompletableDeferred], so out-of-order replies are
 * fine. Any frame with an `event` field is published on [events]. A malformed
 * frame is skipped unless it could interrupt a multipart reply.
 *
 * Reconnection uses [Backoff] and only runs while [connect] was called and
 * [disconnect] was not. On [ConnectionState.Connected], re-attach with the last
 * durable `journal_n` as `since_event_n`. Omit the cursor until a durable row arrives.
 */
class KepikClient(
  private val scope: CoroutineScope,
  private val httpClient: OkHttpClient = defaultHttpClient(),
  private val logger: (String, Throwable?) -> Unit = { message, error -> Log.w(TAG, message, error) },
  private val partTimer: CoroutineContext = Dispatchers.IO,
  /** Called with the result of every [attach], whoever asked for it. */
  private val onSnapshot: (SessionSnapshot) -> Unit = {},
) : KepikApi {

  private val mutableState = MutableStateFlow(ConnectionState.Idle)
  override val state: StateFlow<ConnectionState> = mutableState.asStateFlow()

  private val mutableLatencyMs = MutableStateFlow<Long?>(null)
  override val latencyMs: StateFlow<Long?> = mutableLatencyMs.asStateFlow()

  private val mutableEvents =
    MutableSharedFlow<WireEvent>(
      replay = 0,
      extraBufferCapacity = EVENT_BUFFER_CAPACITY,
      onBufferOverflow = BufferOverflow.DROP_OLDEST,
    )
  override val events: SharedFlow<WireEvent> = mutableEvents.asSharedFlow()

  private val pending = ConcurrentHashMap<String, CompletableDeferred<JsonObject>>()
  private val requestCounter = AtomicLong(0)
  private val connectMutex = Mutex()

  @Volatile private var targetUrl: String? = null
  @Volatile private var connectRequested = false
  @Volatile private var backoff = Backoff()

  /** Newest socket, used for closing. */
  @Volatile private var socket: WebSocket? = null

  /** Open socket that requests may be sent on; null until `onOpen`. */
  @Volatile private var sendSocket: WebSocket? = null

  /** Monotonic attempt id; callbacks from older sockets are ignored. */
  @Volatile private var socketGeneration = 0

  /** Serializes socket bookkeeping between connect, disconnect and reconnects. */
  private val socketLock = Any()

  /** Bumped by connect/disconnect so a stale reconnect cannot install a socket. */
  @Volatile private var connectionEpoch = 0

  /** The open attempt the caller of [connect] is awaiting. */
  @Volatile private var pendingOpen: CompletableDeferred<Unit>? = null

  @Volatile private var reconnectJob: Job? = null

  override suspend fun connect(url: String) =
    connectMutex.withLock {
      val normalized = normalizeServerUrl(url)
      if (mutableState.value == ConnectionState.Connected && sendSocket != null && targetUrl == normalized) {
        return@withLock
      }
      targetUrl = normalized
      connectRequested = true
      reconnectJob?.cancel()
      reconnectJob = null
      backoff = Backoff()
      failPending(KepikException(CODE_DISCONNECTED, clientText("Reconnecting to $normalized", "Reconnexion à $normalized")))

      // Retire the previous socket and invalidate in-flight reconnects.
      val epoch =
        synchronized(socketLock) {
          connectionEpoch += 1
          socketGeneration += 1
          socket?.close(CLOSE_NORMAL, "reconnecting")
          socket = null
          sendSocket = null
          pendingOpen?.completeExceptionally(
            KepikException(CODE_DISCONNECTED, clientText("Superseded by a new connection", "Remplacée par une nouvelle connexion"))
          )
          pendingOpen = null
          connectionEpoch
        }

      val opened =
        try {
          openSocket(normalized, ConnectionState.Connecting, epoch)
        } catch (invalid: Throwable) {
          if (invalid is CancellationException) throw invalid
          connectRequested = false
          mutableState.value = ConnectionState.Failed
          logger("invalid daemon endpoint $normalized: ${invalid.message}", invalid)
          return@withLock
        }
      if (opened == null) return@withLock

      try {
        opened.await()
      } catch (cancellation: CancellationException) {
        throw cancellation
      } catch (failure: Throwable) {
        logger("connect to $normalized failed: ${failure.message}", failure)
        if (connectRequested) {
          mutableState.value = ConnectionState.Reconnecting
          scheduleReconnect()
        } else {
          mutableState.value = ConnectionState.Idle
        }
      }
    }

  override fun disconnect() {
    connectRequested = false
    reconnectJob?.cancel()
    reconnectJob = null
    backoff = Backoff()
    synchronized(socketLock) {
      connectionEpoch += 1
      socketGeneration += 1
      val closing = socket
      socket = null
      sendSocket = null
      pendingOpen?.completeExceptionally(
        KepikException(CODE_DISCONNECTED, clientText("Disconnected from the Kepik daemon", "Déconnecté du démon Kepik"))
      )
      pendingOpen = null
      closing?.close(CLOSE_NORMAL, "client disconnect")
    }
    failPending(KepikException(CODE_DISCONNECTED, clientText("Disconnected from the Kepik daemon", "Déconnecté du démon Kepik")))
    mutableLatencyMs.value = null
    mutableState.value = ConnectionState.Idle
  }

  override suspend fun version(): JsonObject = request(METHOD_VERSION)

  override suspend fun sessions(): List<SessionSummary> {
    val result = request(METHOD_SESSIONS)
    return parseSessionList(result["sessions"] ?: result["items"])
  }

  override suspend fun createSession(cwd: String?, model: String?): SessionSummary {
    val params = buildJsonObject {
      if (!cwd.isNullOrBlank()) put("cwd", cwd)
      if (!model.isNullOrBlank()) put("model", model)
    }
    val result = request(METHOD_NEW, params)
    return parseSessionSummary(result["session"] ?: result)
      ?: throw KepikException(CODE_PROTOCOL, unreadableAnswer())
  }

  override suspend fun attach(sessionId: String, sinceEventN: Long?): SessionSnapshot {
    val params = buildJsonObject {
      put("session_id", sessionId)
      if (sinceEventN != null) put("since_event_n", sinceEventN)
    }
    return parseSessionSnapshot(request(METHOD_ATTACH, params), fallbackSessionId = sessionId).also(onSnapshot)
  }

  override suspend fun history(sessionId: String, start: Long?, limit: Int?): JsonObject {
    val params = buildJsonObject {
      put("session_id", sessionId)
      if (start != null) put("start", start)
      if (limit != null) put("limit", limit)
    }
    return request(METHOD_HISTORY, params)
  }

  override suspend fun historyReplay(sessionId: String, beforeEventN: Long, limit: Int): JsonObject =
    request(
      METHOD_HISTORY,
      buildJsonObject {
        put("session_id", sessionId)
        put("projection", "replay")
        put("before_event_n", beforeEventN)
        put("limit", limit)
      },
    )

  override suspend fun queue(
    sessionId: String,
    text: String,
    attachments: List<AttachmentItem>,
    cqid: String?,
  ) {
    val params = buildJsonObject {
      put("session_id", sessionId)
      put("text", text)
      if (cqid != null) put("cqid", cqid)
      if (attachments.isNotEmpty()) {
        put("attachments", buildJsonArray { attachments.forEach { add(it.toWireJson()) } })
      }
    }
    val result = request(METHOD_QUEUE, params)
    // Admission into the queue is acknowledged even if immediate promotion
    // failed. Do not clear the text or attachments in that case. The same
    // goes for a message sent again after its first copy was cancelled.
    if (result.stringOrNull("delivery") in listOf("expired", "cancelled")) {
      val qid = result.stringOrNull("qid")
      val item = result.arrayOrNull("queue")
        ?.filterIsInstance<JsonObject>()
        ?.firstOrNull { qid != null && it.stringOrNull("qid") == qid }
      val detail =
        item?.stringOrNull("detail")?.takeIf { it.isNotBlank() }
          ?: result.stringOrNull("message")?.takeIf { it.isNotBlank() }
      throw KepikException(
        CODE_EXPIRED,
        detail ?: defaultExpiredQueueMessage(),
      )
    }
  }

  override suspend fun uploadAttachment(
    sessionId: String?,
    cwd: String?,
    name: String,
    mediaType: String,
    dataBase64: String,
  ): AttachmentItem {
    val params = buildJsonObject {
      if (!sessionId.isNullOrBlank()) put("session_id", sessionId)
      if (!cwd.isNullOrBlank()) put("cwd", cwd)
      put("name", name)
      put("media_type", mediaType)
      put("data_base64", dataBase64)
    }
    // Serializing an upload can touch several MiB. Keep it off the UI thread.
    val result = withContext(Dispatchers.IO) { request(METHOD_UPLOAD_ATTACHMENT, params) }
    return parseAttachmentItem(result)
      ?: throw KepikException(
        CODE_PROTOCOL,
        unreadableAnswer(),
      )
  }

  override suspend fun attachmentPreview(
    sessionId: String,
    relativePath: String,
  ): AttachmentPreviewResult {
    val params = buildJsonObject {
      put("session_id", sessionId)
      put("relative_path", relativePath)
    }
    val result = request(METHOD_ATTACHMENT_PREVIEW, params)
    return parseAttachmentPreviewResult(result)
      ?: throw KepikException(
        CODE_PROTOCOL,
        unreadableAnswer(),
      )
  }

  override suspend fun queueEdit(sessionId: String, qid: String, text: String) {
    request(
      METHOD_QUEUE_EDIT,
      buildJsonObject {
        put("session_id", sessionId)
        put("qid", qid)
        put("text", text)
      },
    )
  }

  override suspend fun queueCancel(sessionId: String, qid: String) {
    request(
      METHOD_QUEUE_CANCEL,
      buildJsonObject {
        put("session_id", sessionId)
        put("qid", qid)
      },
    )
  }

  override suspend fun interrupt(sessionId: String) {
    request(METHOD_INTERRUPT, buildJsonObject { put("session_id", sessionId) })
  }

  override suspend fun approve(sessionId: String, gateId: String, decision: String) {
    request(
      METHOD_APPROVE,
      buildJsonObject {
        put("session_id", sessionId)
        put("approval_id", gateId)
        put("decision", decision)
      },
    )
  }

  override suspend fun answer(sessionId: String, gateId: String, answer: String) {
    request(
      METHOD_ANSWER,
      buildJsonObject {
        put("session_id", sessionId)
        put("ask_id", gateId)
        put("answer", answer)
      },
    )
  }

  override suspend fun dismissAsk(sessionId: String, gateId: String) {
    request(
      METHOD_ANSWER,
      buildJsonObject {
        put("session_id", sessionId)
        put("gate_id", gateId)
        put("decision", ApprovalDecision.DENY)
      },
    )
  }

  override suspend fun setModel(sessionId: String, model: String) {
    request(METHOD_MODEL, buildJsonObject { put("session_id", sessionId); put("model", model) })
  }

  override suspend fun ping(): JsonObject {
    val startNanos = System.nanoTime()
    val result = request(METHOD_PING)
    val elapsedMs = ((System.nanoTime() - startNanos) / 1_000_000L).coerceAtLeast(0L)
    mutableLatencyMs.value = elapsedMs
    return result
  }

  override suspend fun models(sessionId: String): JsonObject =
    request(METHOD_MODELS, buildJsonObject { put("session_id", sessionId) })

  override suspend fun modelsCatalog(sessionId: String): ModelsCatalog {
    val result = models(sessionId)
    return parseModelsCatalog(result)
  }

  override suspend fun reasoning(sessionId: String, effort: String?): ReasoningState {
    val params = buildJsonObject {
      put("session_id", sessionId)
      if (effort != null) put("effort", effort)
    }
    return parseReasoningState(request(METHOD_REASONING, params)) ?: ReasoningState()
  }

  override suspend fun permissions(sessionId: String, mode: String?): PermissionsState {
    val params = buildJsonObject {
      put("session_id", sessionId)
      if (mode != null) put("mode", mode)
    }
    return parsePermissionsState(request(METHOD_PERMISSIONS, params)) ?: PermissionsState()
  }

  override suspend fun forkAtTurn(
    sessionId: String,
    turnId: String,
    boundary: String,
  ): SessionSummary {
    val result =
      request(
        METHOD_FORK_AT_TURN,
        buildJsonObject {
          put("session_id", sessionId)
          put("turn_id", turnId)
          put("boundary", boundary)
        },
      )
    return parseSessionSummary(result["session"] ?: result)
      ?: throw KepikException(CODE_PROTOCOL, unreadableAnswer())
  }

  override suspend fun editTurn(
    sessionId: String,
    turnId: String,
    text: String,
    latestTurnId: String?,
  ) {
    request(
      METHOD_EDIT_TURN,
      buildJsonObject {
        put("session_id", sessionId)
        put("turn_id", turnId)
        put("latest_turn_id", latestTurnId ?: turnId)
        put("text", text)
      },
    )
  }

  override suspend fun continueTurn(sessionId: String, turnId: String) {
    request(
      METHOD_CHAT,
      buildJsonObject {
        put("session_id", sessionId)
        put("text", "")
        put("continue_turn", true)
        put("turn_id", turnId)
      },
    )
  }

  override suspend fun overrideRefusal(sessionId: String, turnId: String?, note: String?) {
    val params = buildJsonObject {
      put("session_id", sessionId)
      if (!turnId.isNullOrBlank()) put("turn_id", turnId)
      if (!note.isNullOrBlank()) put("note", note)
    }
    request(METHOD_OVERRIDE_REFUSAL, params)
  }

  override suspend fun permissionsGlobal(
    mode: String?,
    allowNetworkInAuto: Boolean?,
    allowReadOutsideProject: Boolean?,
  ): PermissionsState {
    val params = buildJsonObject {
      put("scope", "global")
      if (!mode.isNullOrBlank()) put("mode", mode)
      if (allowNetworkInAuto != null) put("allow_network_in_auto", allowNetworkInAuto)
      if (allowReadOutsideProject != null) {
        put("allow_read_outside_project", allowReadOutsideProject)
      }
    }
    return parsePermissionsState(request(METHOD_PERMISSIONS, params)) ?: PermissionsState()
  }

  override suspend fun capabilities(): CapabilitiesSnapshot =
    parseCapabilitiesSnapshot(request(METHOD_CAPABILITIES))

  override suspend fun report(sessionId: String): ReportResult {
    val result = request(METHOD_REPORT, buildJsonObject { put("session_id", sessionId) })
    return parseReportResult(result)
  }

  override suspend fun subagentThread(
    sessionId: String,
    handle: String,
    childSessionId: String?,
    sinceEventN: Long?,
  ): SubagentThreadSnapshot {
    val params = buildJsonObject {
      put("session_id", sessionId)
      put("handle", handle)
      if (!childSessionId.isNullOrBlank()) put("child_session_id", childSessionId)
      if (sinceEventN != null) put("since_event_n", sinceEventN)
    }
    return parseSubagentThreadSnapshot(
      request(METHOD_SUBAGENT_THREAD, params),
      fallbackParentSessionId = sessionId,
      fallbackHandle = handle,
    )
  }

  override suspend fun providersStatus(): ProviderStatusSnapshot =
    parseProviderStatusSnapshot(
      request(METHOD_PROVIDERS, buildJsonObject { put("op", "status") }),
    )

  override suspend fun providersConnect(
    provider: String,
    refresh: Boolean,
    manualReload: Boolean,
    manualModel: String?,
  ): ProviderConnectResult {
    val params = buildJsonObject {
      put("op", "connect")
      put("provider", provider)
      if (refresh) put("refresh", true)
      if (manualReload) put("manual_reload", true)
      if (!manualModel.isNullOrBlank()) put("model", manualModel)
    }
    return parseProviderConnectResult(request(METHOD_PROVIDERS, params))
  }

  override suspend fun providersStart(
    provider: String,
    model: String,
    cwd: String?,
  ): ProviderStartResult {
    val params = buildJsonObject {
      put("op", "start")
      put("provider", provider)
      put("model", model)
      if (!cwd.isNullOrBlank()) put("cwd", cwd)
    }
    val result = request(METHOD_PROVIDERS, params)
    val session =
      parseSessionSummary(result["session"] ?: result)
        ?: throw KepikException(
          CODE_PROTOCOL,
          unreadableAnswer(),
        )
    val managed = result.booleanOrNull("managed_space") ?: session.managedSpace
    // Unlike "new", provider setup runs outside the socket's attachment loop.
    // Wait for membership before a caller can change permissions or queue work.
    attach(session.sessionId)
    return ProviderStartResult(session = session.copy(managedSpace = managed), managedSpace = managed)
  }

  override suspend fun providersSwitchModel(
    sessionId: String,
    provider: String,
    model: String,
  ): JsonObject =
    request(
      METHOD_PROVIDERS,
      buildJsonObject {
        put("op", "switch_model")
        put("session_id", sessionId)
        put("provider", provider)
        put("model", model)
      },
    )

  override suspend fun providersSaveKey(provider: String, key: String): ProviderStatusSnapshot =
    parseProviderStatusSnapshot(
      request(
        METHOD_PROVIDERS,
        buildJsonObject {
          put("op", "save_key")
          put("provider", provider)
          put("key", key)
        },
      ),
    )

  override suspend fun providersForgetKey(provider: String): ProviderStatusSnapshot =
    parseProviderStatusSnapshot(
      request(
        METHOD_PROVIDERS,
        buildJsonObject {
          put("op", "forget_key")
          put("provider", provider)
        },
      ),
    )

  override suspend fun providersSelectAccount(
    provider: String,
    accountId: String,
  ): ProviderStatusSnapshot =
    parseProviderStatusSnapshot(
      request(
        METHOD_PROVIDERS,
        buildJsonObject {
          put("op", "select_account")
          put("provider", provider)
          put("account_id", accountId)
        },
      ),
    )

  override suspend fun providersAutoSwitch(
    provider: String,
    enabled: Boolean,
  ): ProviderStatusSnapshot =
    parseProviderStatusSnapshot(
      request(
        METHOD_PROVIDERS,
        buildJsonObject {
          put("op", "auto_switch")
          put("provider", provider)
          put("enabled", enabled)
        },
      ),
    )

  override suspend fun providersRemoveAccount(
    provider: String,
    accountId: String,
  ): ProviderStatusSnapshot =
    parseProviderStatusSnapshot(
      request(
        METHOD_PROVIDERS,
        buildJsonObject {
          put("op", "remove_account")
          put("provider", provider)
          put("account_id", accountId)
        },
      ),
    )

  override suspend fun providersPreviewCustom(
    label: String,
    baseUrl: String,
    source: String,
    manual: List<String>,
    key: String?,
    providerId: String?,
    revision: String?,
  ): CustomProviderPreview {
    val params = buildJsonObject {
      put("op", "preview_provider")
      put("label", label)
      put("base_url", baseUrl)
      put("source", source)
      if (manual.isNotEmpty()) {
        put("manual", buildJsonArray { manual.forEach { add(JsonPrimitive(it)) } })
      }
      if (!key.isNullOrBlank()) put("key", key)
      if (!providerId.isNullOrBlank()) put("provider", providerId)
      if (!revision.isNullOrBlank()) put("revision", revision)
    }
    return parseCustomProviderPreview(request(METHOD_PROVIDERS, params))
  }

  override suspend fun providersSaveCustom(
    previewId: String,
    replace: Boolean,
    hidden: List<String>,
    key: String?,
    overrides: Map<String, JsonObject>,
  ): ProviderStatusSnapshot {
    val params = buildJsonObject {
      put("op", "save_provider")
      put("preview_id", previewId)
      put("replace", replace)
      if (hidden.isNotEmpty()) {
        put("hidden", buildJsonArray { hidden.forEach { add(JsonPrimitive(it)) } })
      }
      if (!key.isNullOrBlank()) put("key", key)
      if (overrides.isNotEmpty()) put("overrides", JsonObject(overrides))
    }
    return parseProviderStatusSnapshot(request(METHOD_PROVIDERS, params))
  }

  override suspend fun providersSetModelOverride(
    provider: String,
    model: String,
    patch: JsonObject,
    sessionId: String?,
  ): ModelOverrideResult {
    val params = buildJsonObject {
      put("op", "set_model_override")
      if (!sessionId.isNullOrBlank()) put("session_id", sessionId)
      put("provider", provider)
      put("model", model)
      put("override", patch)
    }
    return parseModelOverrideResult(request(METHOD_PROVIDERS, params), provider, model)
  }

  override suspend fun providersRemoveCustom(
    providerId: String,
    revision: String,
  ): ProviderStatusSnapshot =
    parseProviderStatusSnapshot(
      request(
        METHOD_PROVIDERS,
        buildJsonObject {
          put("op", "remove_provider")
          put("provider", providerId)
          put("revision", revision)
        },
      ),
    )

  override suspend fun theme(): JsonObject = request(METHOD_THEME)

  // -------------------------------------------------------------------------
  // Requests
  // -------------------------------------------------------------------------

  private suspend fun request(method: String, params: JsonObject = JsonObject(emptyMap())): JsonObject {
    val socket = sendSocket ?: throw KepikException(CODE_NOT_CONNECTED, clientText("Not connected to the Kepik daemon", "Non connecté au démon Kepik"))
    val reqId = "kepik-${requestCounter.incrementAndGet()}"
    val deferred = CompletableDeferred<JsonObject>()
    pending[reqId] = deferred
    val frame = buildJsonObject {
      put("req_id", reqId)
      put("method", method)
      for ((key, value) in params) put(key, value)
      if (method == METHOD_ATTACH || method == METHOD_HISTORY || method == METHOD_SUBAGENT_THREAD) {
        put("reply_parts", true)
      }
    }
    val sent =
      try {
        socket.send(frame.toString())
      } catch (failure: Throwable) {
        false
      }
    if (!sent) {
      pending.remove(reqId)
      throw KepikException(CODE_TRANSPORT, clientText("The connection dropped before the request could be sent", "La connexion a été coupée avant l’envoi de la demande"))
    }
    return try {
      deferred.await()
    } finally {
      pending.remove(reqId)
    }
  }

  private fun failPending(error: KepikException) {
    if (pending.isEmpty()) return
    for (reqId in pending.keys.toList()) {
      pending.remove(reqId)?.completeExceptionally(error)
    }
  }

  // -------------------------------------------------------------------------
  // Socket lifecycle
  // -------------------------------------------------------------------------

  private fun openSocket(
    url: String,
    openingState: ConnectionState,
    epoch: Int,
  ): CompletableDeferred<Unit>? {
    synchronized(socketLock) {
      if (epoch != connectionEpoch) return null
      val opened = CompletableDeferred<Unit>()
      val generation = socketGeneration + 1
      socketGeneration = generation
      val request = Request.Builder().url(url).build()
      val webSocket = httpClient.newWebSocket(request, SocketListener(generation, opened))
      socket = webSocket
      sendSocket = null
      pendingOpen = opened
      mutableState.value = openingState
      return opened
    }
  }

  private fun scheduleReconnect() {
    if (!connectRequested) return
    val url = targetUrl ?: return
    if (reconnectJob?.isActive == true) return
    val epoch = connectionEpoch
    reconnectJob =
      scope.launch {
        while (connectRequested && epoch == connectionEpoch) {
          mutableState.value = ConnectionState.Reconnecting
          val wait = backoff.nextDelayMillis
          backoff = backoff.next()
          delay(wait)
          if (!connectRequested || epoch != connectionEpoch) return@launch
          val opened =
            try {
              openSocket(url, ConnectionState.Reconnecting, epoch)
            } catch (cancellation: CancellationException) {
              throw cancellation
            } catch (failure: Throwable) {
              logger("reconnect to $url failed: ${failure.message}", failure)
              null
            }
          if (opened == null) {
            if (epoch != connectionEpoch) return@launch
            continue
          }
          try {
            opened.await()
            return@launch
          } catch (cancellation: CancellationException) {
            throw cancellation
          } catch (failure: Throwable) {
            logger("reconnect to $url failed: ${failure.message}", failure)
          }
        }
      }
  }

  private fun handleDisconnect(generation: Int, reason: String) {
    synchronized(socketLock) {
      if (generation != socketGeneration) return
      socketGeneration += 1
      sendSocket = null
      socket = null
    }
    failPending(KepikException(CODE_DISCONNECTED, reason))
    if (!connectRequested) {
      mutableState.value = ConnectionState.Idle
      return
    }
    scheduleReconnect()
    mutableState.value = ConnectionState.Reconnecting
  }

  private inner class SocketListener(
    private val generation: Int,
    private val opened: CompletableDeferred<Unit>,
  ) : WebSocketListener() {
    private val parts = ReplyParts()
    private var partTimeout: Job? = null

    override fun onOpen(webSocket: WebSocket, response: Response) {
      val accepted =
        synchronized(socketLock) {
          if (generation != socketGeneration) {
            false
          } else {
            // This socket may close before the previous reconnect coroutine
            // resumes from opened.await(). The next drop needs its own retry.
            reconnectJob = null
            sendSocket = webSocket
            true
          }
        }
      if (!accepted) {
        webSocket.close(CLOSE_NORMAL, "stale connection")
        return
      }
      backoff = Backoff()
      mutableState.value = ConnectionState.Connected
      opened.complete(Unit)
    }

    override fun onMessage(webSocket: WebSocket, text: String) {
      if (generation != socketGeneration) return
      val envelope = try {
        val parser = if (parts.isPending) Json else WireJson
        parser.parseToJsonElement(text) as? JsonObject
      } catch (_: IllegalArgumentException) {
        null
      }
      if (envelope == null && !parts.isPending) {
        logger("dropping malformed frame", null)
        return
      }
      val ready = try {
        parts.push(requireNotNull(envelope))
      } catch (_: IllegalArgumentException) {
        partTimeout?.cancel()
        handleDisconnect(generation, unreadableAnswer())
        webSocket.cancel()
        return
      }
      if (ready == null) {
        // Only a valid part extends the wait. Other replies and live events do not.
        partTimeout?.cancel()
        partTimeout = scope.launch(partTimer) {
          delay(PART_TIMEOUT_MS)
          if (generation == socketGeneration) {
            handleDisconnect(generation, clientText("The reply stopped arriving.", "La réponse a été interrompue."))
            webSocket.cancel()
          }
        }
        return
      }
      if (!parts.isPending) {
        partTimeout?.cancel()
        partTimeout = null
      }
      if (generation == socketGeneration) handleFrame(ready)
    }

    override fun onClosing(webSocket: WebSocket, code: Int, reason: String) {
      webSocket.close(CLOSE_NORMAL, null)
    }

    override fun onClosed(webSocket: WebSocket, code: Int, reason: String) {
      partTimeout?.cancel()
      if (generation != socketGeneration) return
      val detail = if (reason.isBlank()) "$code" else "$code: $reason"
      handleDisconnect(generation, clientText("Connection closed by the daemon ($detail)", "Connexion fermée par le démon ($detail)"))
    }

    override fun onFailure(webSocket: WebSocket, t: Throwable, response: Response?) {
      partTimeout?.cancel()
      if (generation != socketGeneration) return
      opened.completeExceptionally(t)
      val cause = t.message ?: t.toString()
      handleDisconnect(generation, clientText("The connection dropped ($cause)", "La connexion a été coupée ($cause)"))
    }
  }

  // -------------------------------------------------------------------------
  // Frame dispatch
  // -------------------------------------------------------------------------

  private fun handleFrame(envelope: JsonObject) {
    val frame =
      try {
        parseServerFrame(envelope)
      } catch (_: IllegalArgumentException) {
        logger("dropping malformed frame", null)
        return
      }
    frame.event?.let { mutableEvents.tryEmit(it) }
    val reqId = frame.reqId
    if (reqId != null) {
      val deferred = pending.remove(reqId)
      when {
        deferred == null -> logger("dropping response for unknown req_id $reqId", null)
        frame.error != null -> deferred.completeExceptionally(frame.error)
        frame.result != null -> deferred.complete(frame.result)
        else -> deferred.completeExceptionally(KepikException(CODE_PROTOCOL, unreadableAnswer()))
      }
    }
    if (frame.event == null && reqId == null) {
      logger("dropping unrecognised frame", null)
    }
  }

  companion object {
    const val TAG: String = "KepikClient"

    /** Live event buffer before the oldest frames are dropped for a slow collector. */
    const val EVENT_BUFFER_CAPACITY: Int = 256

    private const val CLOSE_NORMAL = 1000
    private const val PART_TIMEOUT_MS = 30_000L
    private const val METHOD_VERSION = "version"
    private const val METHOD_SESSIONS = "sessions"
    private const val METHOD_NEW = "new"
    private const val METHOD_ATTACH = "attach"
    private const val METHOD_HISTORY = "history"
    private const val METHOD_QUEUE = "queue"
    private const val METHOD_QUEUE_EDIT = "queue_edit"
    private const val METHOD_QUEUE_CANCEL = "queue_cancel"
    private const val METHOD_INTERRUPT = "interrupt"
    private const val METHOD_APPROVE = "approve"
    private const val METHOD_ANSWER = "answer"
    private const val METHOD_MODEL = "model"
    private const val METHOD_PING = "ping"
    private const val METHOD_MODELS = "models"
    private const val METHOD_REASONING = "reasoning"
    private const val METHOD_PERMISSIONS = "permissions"
    private const val METHOD_FORK_AT_TURN = "fork_at_turn"
    private const val METHOD_EDIT_TURN = "edit_turn"
    private const val METHOD_CHAT = "chat"
    private const val METHOD_OVERRIDE_REFUSAL = "override_refusal"
    private const val METHOD_UPLOAD_ATTACHMENT = "upload_attachment"
    private const val METHOD_ATTACHMENT_PREVIEW = "attachment_preview"
    private const val METHOD_PROVIDERS = "providers"
    private const val METHOD_SUBAGENT_THREAD = "subagent_thread"
    private const val METHOD_CAPABILITIES = "capabilities"
    private const val METHOD_REPORT = "report"
    private const val METHOD_THEME = "theme"
    const val CODE_NOT_CONNECTED: String = "not_connected"
    const val CODE_TRANSPORT: String = "transport"
    const val CODE_DISCONNECTED: String = "disconnected"
    const val CODE_PROTOCOL: String = "protocol"
    const val CODE_EXPIRED: String = "expired"

    internal const val DEFAULT_EXPIRED_MESSAGE_EN: String =
      "The queued message expired before delivery. Check the conversation before retrying."
    internal const val DEFAULT_EXPIRED_MESSAGE_FR: String =
      "Le message en file a expiré avant son envoi. Vérifiez la conversation avant de réessayer."

    internal fun defaultExpiredQueueMessage(): String =
      clientText(DEFAULT_EXPIRED_MESSAGE_EN, DEFAULT_EXPIRED_MESSAGE_FR)

    internal fun isDefaultExpiredMessage(message: String?): Boolean =
      message.isNullOrBlank() ||
        message == DEFAULT_EXPIRED_MESSAGE_EN ||
        message == DEFAULT_EXPIRED_MESSAGE_FR

    private fun defaultHttpClient(): OkHttpClient =
      OkHttpClient.Builder()
        .connectTimeout(10, TimeUnit.SECONDS)
        .pingInterval(20, TimeUnit.SECONDS)
        .retryOnConnectionFailure(true)
        .build()
  }
}

/**
 * One decoded server frame. A frame is a response when it carries `req_id`/`id`,
 * and an event when it carries a string `event`; a frame may legally be both
 * (the daemon never does today, but the client tolerates it).
 */
internal data class ServerFrame(
  val event: WireEvent? = null,
  val reqId: String? = null,
  val result: JsonObject? = null,
  val error: KepikException? = null,
)

/**
 * Decodes a text frame. Throws when the text is not JSON; returns a frame with
 * no event and no req_id when the object is neither (the caller logs and skips).
 */
internal fun parseServerFrame(text: String): ServerFrame {
  val element = WireJson.parseToJsonElement(text)
  return parseServerFrame(element as? JsonObject ?: return ServerFrame())
}

private fun parseServerFrame(obj: JsonObject): ServerFrame {
  val event = parseWireEvent(obj)
  val reqId = obj.stringOrNull("req_id", "id")
  if (event != null) {
    return ServerFrame(event = event, reqId = reqId)
  }
  if (reqId == null) return ServerFrame()
  val error = obj["error"]
  if (error != null && error !is JsonNull) {
    return ServerFrame(reqId = reqId, error = parseError(error))
  }
  val result = obj["result"]
  if (result != null && result !is JsonNull) {
    return ServerFrame(reqId = reqId, result = result.asResultObject())
  }
  return ServerFrame(reqId = reqId, error = KepikException(KepikClient.CODE_PROTOCOL, unreadableAnswer()))
}

private fun JsonElement.asResultObject(): JsonObject =
  this as? JsonObject ?: buildJsonObject { put("value", this@asResultObject) }

/** These messages reach the user inside a notice. */
internal fun clientText(en: String, fr: String): String =
  if (Locale.getDefault().language.equals("fr", ignoreCase = true)) fr else en

private fun unreadableAnswer(): String =
  clientText("The daemon sent an answer that could not be read", "La réponse du démon n’a pas pu être lue")

private fun rejectedRequest(): String =
  clientText("The daemon rejected the request", "Le démon a refusé la demande")

private fun parseError(element: JsonElement): KepikException {
  val obj = element as? JsonObject
  if (obj != null) {
    val code = obj.stringOrNull("code") ?: "error"
    if (code == "reply_too_large") {
      return KepikException(code, clientText(
        "This conversation is too large to open in full.",
        "Cette conversation est trop longue pour être ouverte en entier.",
      ))
    }
    val message = obj.stringOrNull("message", "detail") ?: rejectedRequest()
    return KepikException(code, message)
  }
  val text = (element as? JsonPrimitive)?.contentOrNull ?: rejectedRequest()
  return KepikException("error", text)
}
