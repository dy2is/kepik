package dev.kepik.mobile.data

import dev.kepik.mobile.BuildConfig
import kotlinx.serialization.json.Json
import kotlinx.serialization.json.JsonArray
import kotlinx.serialization.json.JsonElement
import kotlinx.serialization.json.JsonNull
import kotlinx.serialization.json.JsonObject
import kotlinx.serialization.json.JsonPrimitive

/**
 * Client-side projection of the Kepik daemon wire protocol.
 *
 * The Rust types in `crates/kepik-types` are the source of truth. Parsing here is
 * deliberately tolerant: the daemon evolves, so unknown fields are kept inside
 * [WireEvent.payload] and never rejected, numeric fields may arrive as strings,
 * and absent optional fields fall back to defaults.
 */

/**
 * Default daemon endpoint. Tailscale Serve proxies the loopback daemon into the
 * tailnet. The value is machine specific: it comes from `local.properties`
 * (`kepik.serverUrl`) through `BuildConfig.KEPIK_SERVER_URL`, with a placeholder
 * for a fresh checkout.
 */
val DEFAULT_SERVER_URL: String = BuildConfig.KEPIK_SERVER_URL

/** Kepik teal, the fallback seed color when dynamic color is unavailable or disabled. */
const val DEFAULT_SEED_COLOR: Long = 0xFF00668A

/** Connection lifecycle as observed by the UI. */
enum class ConnectionState {
  /** No socket has been requested, or [KepikApi.disconnect] was called. */
  Idle,

  /** The first connection attempt is in flight. */
  Connecting,

  /** The socket is open and requests can be sent. */
  Connected,

  /** The socket dropped (or an attempt failed) and a retry is scheduled. */
  Reconnecting,

  /** Terminal failure: the endpoint is unusable, so retrying cannot help. */
  Failed,
}

/** One row of the `sessions` result. */
data class SessionSummary(
  val sessionId: String,
  val cwd: String,
  val title: String,
  val model: String,
  val running: Boolean,
  val lastEventN: Long,
)

/** Which kind of interactive gate a [PendingGate] represents. */
enum class GateKind { Approval, Ask }

/** A gate the daemon is waiting on: an approval prompt or an ask question. */
data class PendingGate(
  val gateId: String,
  val sessionId: String,
  val kind: GateKind,
  val description: String,
  val preview: String?,
  val options: List<String>,
  val multiple: Boolean,
)

/** The `attach` result: session summary plus replay, live tail and pending gates. */
data class SessionSnapshot(
  val session: SessionSummary,
  val recoveryRequired: Boolean,
  val replay: List<WireEvent>,
  val liveTail: List<WireEvent>,
  val pendingGates: List<PendingGate>,
  val attachedClients: Int,
)

/**
 * One flat daemon event.
 *
 * [payload] is the whole JSON object, so a renderer can read any field the
 * daemon sends without a model change. Unknown event kinds are valid values of
 * [event]; the UI renders them generically instead of dropping them.
 */
data class WireEvent(
  val session: String,
  val event: String,
  val eventN: Long?,
  val journalN: Long?,
  val turnId: String?,
  val payload: JsonObject,
) {
  /** Durable identity when the daemon supplied one. */
  val eventId: String? get() = payload.stringOrNull("event_id")

  /** Body text for `user`, `assistant*`, `thinking*`, `note` and `error` events. */
  val text: String? get() = payload.stringOrNull("text", "message")

  val callId: String? get() = payload.stringOrNull("call_id")

  /** Tool name for `tool_call`/`action`/`tool` and `tool_result`/`result`. */
  val toolName: String? get() = payload.stringOrNull("tool", "name")

  val status: String? get() = payload.stringOrNull("status")

  /** Gate identity for `approve_*` and `ask_*` events. */
  val gateId: String? get() = payload.stringOrNull("gate_id", "approval_id", "ask_id")

  /** Decision for `approve_response`, answer or decision for `ask_response`. */
  val decision: String? get() = payload.stringOrNull("decision", "answer")

  val description: String? get() = payload.stringOrNull("description")

  val phase: String? get() = payload.stringOrNull("phase")

  /** Stop reason for `turn_end` (`done`, `cancelled`, `budget`, `error`). */
  val stopReason: String? get() = payload.stringOrNull("stop_reason", "status", "reason")

  /** True for streaming deltas that append to the bubble instead of replacing it. */
  val isDelta: Boolean get() = event == "text" || event.endsWith("_delta")

  /** True for thinking frames, which the transcript collapses by default. */
  val isThinking: Boolean get() = event.startsWith("thinking")
}

/**
 * A failed request or a transport failure.
 *
 * [code] is the daemon's `error.code` (usually the method name) or a stable
 * client-side code: `not_connected`, `transport`, `disconnected`, `protocol`.
 * [message] is human readable and must be shown verbatim.
 */
class KepikException(val code: String, override val message: String) : Exception(message) {
  override fun toString(): String = "KepikException(code=$code, message=$message)"
}

/** Values accepted by the `approve` method. */
object ApprovalDecision {
  const val ALLOW = "allow"
  const val ALLOW_SIMILAR = "allow_similar"
  const val ALLOW_FAMILY = "allow_family"
  const val DENY = "deny"
  const val DENY_FAMILY = "deny_family"
}

// ---------------------------------------------------------------------------
// URL handling
// ---------------------------------------------------------------------------

/**
 * Normalizes a user supplied endpoint to an http(s) URL that OkHttp accepts.
 *
 * OkHttp only parses `http`/`https` URLs; the protocol documents `ws`/`wss`.
 * A scheme-less value is treated as a Tailscale host and gets `wss://`.
 * An empty value falls back to [DEFAULT_SERVER_URL].
 */
fun normalizeServerUrl(raw: String): String {
  val trimmed = raw.trim()
  if (trimmed.isEmpty()) return normalizeServerUrl(DEFAULT_SERVER_URL)
  val withScheme = if (trimmed.contains("://")) trimmed else "wss://$trimmed"
  return when {
    withScheme.startsWith("wss://", ignoreCase = true) -> "https://" + withScheme.substring(6)
    withScheme.startsWith("ws://", ignoreCase = true) -> "http://" + withScheme.substring(5)
    else -> withScheme
  }
}

// ---------------------------------------------------------------------------
// Parsing
// ---------------------------------------------------------------------------

/** Lenient parser shared by every frame reader. */
internal val WireJson: Json =
  Json {
    ignoreUnknownKeys = true
    isLenient = true
  }

/**
 * Parses one flat event object. Returns null when the object is not an event
 * (no string `event` field). Unknown kinds and unknown fields are preserved.
 */
fun parseWireEvent(element: JsonElement?): WireEvent? {
  val obj = element as? JsonObject ?: return null
  val kindElement = obj["event"] as? JsonPrimitive
  if (kindElement == null || kindElement is JsonNull || !kindElement.isString) return null
  val kind = kindElement.content
  return WireEvent(
    session = obj.stringOrNull("session", "session_id") ?: "",
    event = kind,
    eventN = obj.longOrNull("event_n"),
    journalN = obj.longOrNull("journal_n"),
    turnId = obj.stringOrNull("turn_id"),
    payload = obj,
  )
}

/** Parses a `sessions` array element. Returns null when there is no usable id. */
fun parseSessionSummary(element: JsonElement?): SessionSummary? {
  val obj = element as? JsonObject ?: return null
  val id = obj.stringOrNull("session_id", "session", "id", "sid") ?: return null
  return SessionSummary(
    sessionId = id,
    cwd = obj.stringOrNull("cwd") ?: "",
    title = obj.stringOrNull("title") ?: "",
    model = obj.stringOrNull("model") ?: "",
    running = obj.booleanOrNull("running") ?: false,
    lastEventN = obj.longOrNull("last_event_n", "last_event") ?: 0L,
  )
}

/** Parses the `sessions` result into summaries, skipping malformed entries. */
fun parseSessionList(element: JsonElement?): List<SessionSummary> {
  val array = element as? JsonArray ?: return emptyList()
  return array.mapNotNull(::parseSessionSummary)
}

/**
 * Parses a `pending_gates` entry. The gate id is the only required field; the
 * kind falls back to [GateKind.Ask] when options are present, else approval.
 */
fun parsePendingGate(element: JsonElement?): PendingGate? {
  val obj = element as? JsonObject ?: return null
  val gateId = obj.stringOrNull("gate_id", "approval_id", "ask_id", "id") ?: return null
  val options = obj.arrayOrNull("options")?.stringList().orEmpty()
  val kind =
    when (obj.stringOrNull("gate_kind", "kind")?.trim()?.lowercase()) {
      "ask" -> GateKind.Ask
      "approval", "approve" -> GateKind.Approval
      else -> if (options.isNotEmpty()) GateKind.Ask else GateKind.Approval
    }
  return PendingGate(
    gateId = gateId,
    sessionId = obj.stringOrNull("session_id", "session") ?: "",
    kind = kind,
    description = obj.stringOrNull("description", "prompt", "text") ?: "",
    preview = obj.stringOrNull("preview"),
    options = options,
    multiple = obj.booleanOrNull("multiple") ?: false,
  )
}

/**
 * Parses an `attach` result. Missing collections become empty lists; a missing
 * `session` falls back to [fallbackSessionId] so a partial result still renders.
 */
fun parseSessionSnapshot(result: JsonObject, fallbackSessionId: String = ""): SessionSnapshot {
  val session =
    parseSessionSummary(result["session"])
      ?: SessionSummary(
        sessionId = fallbackSessionId,
        cwd = "",
        title = "",
        model = result.stringOrNull("model") ?: "",
        running = result.booleanOrNull("running") ?: false,
        lastEventN = 0L,
      )
  return SessionSnapshot(
    session = session,
    recoveryRequired = result.booleanOrNull("recovery_required") ?: false,
    replay = parseEventList(result["replay"]),
    liveTail = parseEventList(result["live_tail"]),
    pendingGates =
      (result["pending_gates"] as? JsonArray)?.mapNotNull(::parsePendingGate).orEmpty(),
    attachedClients = result.longOrNull("attached_clients")?.toInt() ?: 0,
  )
}

/** Parses an event array (replay, live tail, history pages), skipping junk entries. */
fun parseEventList(element: JsonElement?): List<WireEvent> {
  val array = element as? JsonArray ?: return emptyList()
  return array.mapNotNull(::parseWireEvent)
}

// ---------------------------------------------------------------------------
// Primitive readers
// ---------------------------------------------------------------------------

internal fun JsonObject.stringOrNull(vararg keys: String): String? {
  for (key in keys) {
    val value = this[key] ?: continue
    if (value is JsonNull) continue
    if (value is JsonPrimitive) return value.content
  }
  return null
}

internal fun JsonObject.longOrNull(vararg keys: String): Long? {
  for (key in keys) {
    val primitive = this[key] as? JsonPrimitive ?: continue
    if (primitive is JsonNull) continue
    val text = primitive.content.trim()
    text.toLongOrNull()?.let {
      return it
    }
    text.toDoubleOrNull()?.let {
      return it.toLong()
    }
  }
  return null
}

internal fun JsonObject.intOrNull(vararg keys: String): Int? = longOrNull(*keys)?.toInt()

internal fun JsonObject.booleanOrNull(vararg keys: String): Boolean? {
  for (key in keys) {
    val primitive = this[key] as? JsonPrimitive ?: continue
    if (primitive is JsonNull) continue
    when (primitive.content.trim().lowercase()) {
      "true",
      "1",
      "yes",
      "on" -> return true
      "false",
      "0",
      "no",
      "off" -> return false
    }
  }
  return null
}

internal fun JsonObject.arrayOrNull(vararg keys: String): JsonArray? {
  for (key in keys) {
    val value = this[key]
    if (value is JsonArray) return value
  }
  return null
}

internal fun JsonArray.stringList(): List<String> =
  mapNotNull { element ->
    when (element) {
      is JsonNull -> null
      is JsonPrimitive -> element.content
      is JsonObject -> element.stringOrNull("label", "value", "text", "id")
      else -> null
    }
  }
