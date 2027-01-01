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

/** Kepik Lagoon, the fallback seed color when dynamic color is unavailable or disabled. */
const val DEFAULT_SEED_COLOR: Long = 0xFF008993L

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
  val managedSpace: Boolean = false,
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
  val scopeKey: String? = null,
  val scopeLabel: String? = null,
)

/** Status of a step inside the session's live plan (`todo` events & attach). */
enum class PlanStepStatus {
  Pending,
  Active,
  Done,
  Blocked;

  companion object {
    fun fromWire(value: String?): PlanStepStatus =
      when (value?.trim()?.lowercase()) {
        "active",
        "in_progress" -> Active
        "done",
        "complete",
        "completed" -> Done
        "blocked" -> Blocked
        else -> Pending
      }
  }
}

/** One step in the session plan checklist. */
data class PlanStep(
  val id: String,
  val text: String,
  val status: PlanStepStatus = PlanStepStatus.Pending,
  val doneWhen: String? = null,
)

/** Durable working note attached to the session plan. */
data class WorkingNote(
  val text: String,
  val kind: String? = null,
  val id: Long? = null,
)

/** Session-local plan checklist and working notes. */
data class PlanState(
  val steps: List<PlanStep> = emptyList(),
  val notes: List<WorkingNote> = emptyList(),
) {
  val completedCount: Int
    get() = steps.count { it.status == PlanStepStatus.Done }

  val activeStep: PlanStep?
    get() = steps.firstOrNull { it.status == PlanStepStatus.Active }

  val isEmpty: Boolean
    get() = steps.isEmpty() && notes.isEmpty()
}

/** One entry in the `models` RPC response. */
data class ModelOption(
  val id: String,
  val label: String = id,
  val provider: String? = null,
  val contextLength: Long? = null,
)

/** Available models plus the currently active model id. */
data class ModelsCatalog(
  val current: String = "",
  val models: List<ModelOption> = emptyList(),
)

/** Session-scoped reasoning effort configuration from `attach.reasoning` or `reasoning` RPC. */
data class ReasoningState(
  val supported: Boolean = false,
  val levels: List<String> = emptyList(),
  val effort: String? = null,
  val `override`: String = "default",
  /** Exact list to offer, in order. Null when an older daemon does not send it. */
  val choices: List<String>? = null,
  val field: String? = null,
  /** `verified`, `reported`, `standard` or `manual`. */
  val origin: String? = null,
  /** Level the service uses when nothing is sent, if it says so. */
  val serviceDefault: String? = null,
  /** The person may set levels by hand for this model. */
  val configurable: Boolean = false,
  val model: String? = null,
  val provider: String? = null,
  val composerInputs: ComposerInputs? = null,
  val row: ProviderModelItem? = null,
  val reasoningProtocol: String? = null,
)

/** Session-scoped permission posture from `attach.permissions` or `permissions` RPC. */
data class PermissionsState(
  val mode: String = "ask",
  val `override`: String? = null,
  val defaultMode: String = "ask",
  val posture: String = "staged",
  val allowNetworkInAuto: Boolean? = null,
  val allowReadOutsideProject: Boolean? = null,
)

/** Context window consumption observed from `attach.context` or `provider_done`. */
data class ContextUsageState(
  val model: String? = null,
  val contextWindow: Long? = null,
  val usedTokens: Long? = null,
  val percent: Float? = null,
)

/** One queued steering/prompt item from `attach.queue` or live `queue_*` events. */
data class QueueItem(
  val qid: String,
  val text: String,
  val mode: String = "seam",
  val state: String = "queued",
  val attachments: List<AttachmentItem> = emptyList(),
)

/** Live subagent status tracked from `subagent_spawn` / `subagent_progress` / `subagent_finish`. */
data class SubagentItem(
  val handle: String,
  val role: String? = null,
  val status: String = "running",
  val summary: String? = null,
  val name: String? = null,
  val childSessionId: String? = null,
  val objective: String? = null,
  /** Raw name of the last tool it used. */
  val lastTool: String? = null,
)

/** Staged or committed file/image attachment on a turn or draft. */
data class AttachmentItem(
  val id: String = "",
  val name: String,
  val relativePath: String? = null,
  val stagedId: String? = null,
  val stagedPath: String? = null,
  val mediaType: String = "application/octet-stream",
  val sizeBytes: Long = 0L,
  val isImage: Boolean = mediaType.startsWith("image/", ignoreCase = true),
  val textPreview: String? = null,
  val localUri: String? = null,
  val previewBase64: String? = null,
) {
  fun toWireJson(): JsonObject =
    kotlinx.serialization.json.buildJsonObject {
      if (id.isNotBlank()) put("id", JsonPrimitive(id))
      put("name", JsonPrimitive(name))
      relativePath?.takeIf { it.isNotBlank() }?.let { put("relative_path", JsonPrimitive(it)) }
      stagedId?.takeIf { it.isNotBlank() }?.let { put("staged_id", JsonPrimitive(it)) }
      put("media_type", JsonPrimitive(mediaType))
      put("size_bytes", JsonPrimitive(sizeBytes))
      put("is_image", JsonPrimitive(isImage))
      textPreview?.takeIf { it.isNotBlank() }?.let { put("text_preview", JsonPrimitive(it)) }
    }
}

/** Result of `attachment_preview` for a workspace-confined file. */
data class AttachmentPreviewResult(
  val name: String,
  val relativePath: String,
  val mediaType: String,
  val sizeBytes: Long,
  val isImage: Boolean,
  val dataBase64: String? = null,
  val textPreview: String? = null,
)

/** One account entry inside a provider's profile pool. */
data class ProviderAccountInfo(
  val id: String,
  val label: String,
  val active: Boolean = false,
  val connected: Boolean = false,
  val exhausted: Boolean = false,
)

/** Account pool for a single provider from `providers` (`op: "status"`). */
data class ProviderProfilePool(
  val accounts: List<ProviderAccountInfo> = emptyList(),
  val autoSwitch: Boolean = false,
)

/** Built-in preset or user-defined custom provider metadata. */
data class ProviderPresetInfo(
  val id: String,
  val label: String,
  val custom: Boolean = false,
  val origin: String? = null,
  val source: String? = null,
  val manual: List<String> = emptyList(),
  val anonymous: Boolean = false,
  val revision: String? = null,
  val plan: Boolean = false,
  val keyHint: String? = null,
  val env: String? = null,
  val manageUrl: String? = null,
  val oauthOnly: Boolean = false,
)

/** Snapshot of all provider connections, keys, presets, and pools. */
data class ProviderStatusSnapshot(
  val connected: Boolean = false,
  val account: String? = null,
  val router: Boolean = false,
  val routerSaved: Boolean = false,
  val defaultAvailable: Boolean = false,
  val defaultModel: String? = null,
  val canImport: Boolean = false,
  val customProviders: Boolean = true,
  val keys: Set<String> = emptySet(),
  val saved: Set<String> = emptySet(),
  val presets: List<ProviderPresetInfo> = emptyList(),
  val profiles: Map<String, ProviderProfilePool> = emptyMap(),
  val notice: String? = null,
  /** Facts set by hand, by provider ID then exact model ID. */
  val overrides: Map<String, Map<String, ModelOverride>> = emptyMap(),
) {
  fun allProviders(): List<ProviderPresetInfo> {
    val builtIns =
      listOf(
        ProviderPresetInfo(id = "chatgpt", label = "ChatGPT", oauthOnly = true),
        ProviderPresetInfo(id = "openrouter", label = "OpenRouter"),
        ProviderPresetInfo(id = "openai", label = "OpenAI"),
        ProviderPresetInfo(id = "anthropic", label = "Anthropic"),
        ProviderPresetInfo(id = "google", label = "Gemini API"),
      )
    val customSorted = presets.filter { it.custom }.sortedBy { it.label.lowercase() }
    val standardPresets = presets.filterNot { it.custom }
    val seen = HashSet<String>()
    return (builtIns + customSorted + standardPresets).filter { it.id != "zai" && seen.add(it.id) }
  }

  fun isProviderConnected(id: String): Boolean {
    val pool = profiles[id]
    if (pool != null && pool.accounts.isNotEmpty()) {
      return pool.accounts.any { it.active && it.connected && !it.exhausted }
    }
    return when (id) {
      "chatgpt" -> connected
      "openrouter" -> router || id in keys
      else -> id in keys || presets.any { it.id == id && it.custom && it.anonymous }
    }
  }

  fun connectedSources(): List<Pair<String, String>> = buildList {
    if (defaultAvailable) add("" to (defaultModel?.takeIf { it.isNotBlank() } ?: clientText("Default", "Par défaut")))
    allProviders().forEach { p ->
      if (isProviderConnected(p.id)) add(p.id to p.label)
    }
  }
}

/** Response from `providers` (`op: "connect"`). */
data class ProviderConnectResult(
  val status: ProviderStatusSnapshot,
  val models: List<ProviderModelItem> = emptyList(),
  val partial: Boolean = false,
  val notice: String? = null,
)

/** Response from `providers` (`op: "preview_provider"`). */
data class CustomProviderPreview(
  val previewId: String,
  val models: List<ProviderModelItem> = emptyList(),
  val partial: Boolean = false,
  val origin: String? = null,
  val replace: Boolean = false,
  val anonymous: Boolean = false,
  val hidden: Set<String> = emptySet(),
)

/** Response from `providers` (`op: "start"`). */
data class ProviderStartResult(
  val session: SessionSummary,
  val managedSpace: Boolean = false,
)

/** Read-only child subagent transcript returned by `subagent_thread`. */
data class SubagentThreadSnapshot(
  val parentSessionId: String,
  val handle: String,
  val childSessionId: String,
  val running: Boolean,
  val finished: Boolean,
  val lastEventN: Long,
  val replay: List<WireEvent>,
  val liveTail: List<WireEvent>,
)

/** Daemon runtime capabilities returned by `capabilities`. */
data class CapabilitiesSnapshot(
  val folderless: Boolean = false,
  val mcpEnabled: Boolean = false,
  val mcpHttpServers: List<String> = emptyList(),
  val mcpStdioServers: List<String> = emptyList(),
  val enabledTools: List<String> = emptyList(),
  val skills: List<String> = emptyList(),
)

/** Diagnostic problem report returned by `report`. */
data class ReportResult(
  val markdown: String,
  val issueUrl: String? = null,
)

/** The `attach` result: session summary plus replay, live tail and pending gates. */
data class SessionSnapshot(
  val session: SessionSummary,
  val recoveryRequired: Boolean,
  val replay: List<WireEvent>,
  val liveTail: List<WireEvent>,
  val pendingGates: List<PendingGate>,
  val attachedClients: Int,
  val plan: PlanState = PlanState(),
  val reasoning: ReasoningState? = null,
  val permissions: PermissionsState? = null,
  val context: ContextUsageState? = null,
  val queue: List<QueueItem> = emptyList(),
  val provider: String? = null,
  val historyReplay: Boolean = false,
  /** Last journal row at attach time. Null when an older peer does not report it. */
  val journalEnd: Long? = null,
  /** What the current model accepts. Null when an older daemon does not send it. */
  val composerInputs: ComposerInputs? = null,
  /** Remaining wait on the current turn, separate from journal retries. */
  val activeRetry: JsonObject? = null,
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
    managedSpace = obj.booleanOrNull("managed_space") ?: false,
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
    scopeKey = obj.stringOrNull("scope_key"),
    scopeLabel = obj.stringOrNull("scope_label"),
  )
}

fun parsePlanStep(element: JsonElement?, index: Int = 0): PlanStep? {
  val obj = element as? JsonObject ?: return null
  val text = obj.stringOrNull("text")?.takeIf { it.isNotBlank() } ?: return null
  val id = obj.stringOrNull("id")?.takeIf { it.isNotBlank() } ?: "s${index + 1}"
  val status = PlanStepStatus.fromWire(obj.stringOrNull("status"))
  val doneWhen = obj.stringOrNull("done_when")?.takeIf { it.isNotBlank() }
  return PlanStep(id = id, text = text, status = status, doneWhen = doneWhen)
}

fun parseWorkingNote(element: JsonElement?): WorkingNote? {
  val obj = element as? JsonObject ?: return null
  val text = obj.stringOrNull("text")?.takeIf { it.isNotBlank() } ?: return null
  val kind = obj.stringOrNull("kind")?.takeIf { it.isNotBlank() }
  val id = obj.longOrNull("id")
  return WorkingNote(text = text, kind = kind, id = id)
}

fun parsePlanSteps(element: JsonElement?): List<PlanStep> {
  val array = element as? JsonArray ?: return emptyList()
  return array.mapIndexedNotNull { index, item -> parsePlanStep(item, index) }
}

fun parseWorkingNotes(element: JsonElement?): List<WorkingNote> {
  val array = element as? JsonArray ?: return emptyList()
  return array.mapNotNull(::parseWorkingNote)
}

fun parsePlanState(element: JsonElement?): PlanState {
  val obj = element as? JsonObject ?: return PlanState()
  return PlanState(
    steps = parsePlanSteps(obj.arrayOrNull("items", "steps")),
    notes = parseWorkingNotes(obj.arrayOrNull("notes", "working_notes")),
  )
}

fun parseModelOption(element: JsonElement?): ModelOption? {
  val obj = element as? JsonObject ?: return null
  val id = obj.stringOrNull("id")?.takeIf { it.isNotBlank() } ?: return null
  val label = obj.stringOrNull("label", "name")?.takeIf { it.isNotBlank() } ?: id
  val provider = obj.stringOrNull("provider")?.takeIf { it.isNotBlank() }
  val contextLength = obj.longOrNull("context_length", "context_window")
  return ModelOption(id = id, label = label, provider = provider, contextLength = contextLength)
}

fun parseModelsCatalog(result: JsonObject, current: String = ""): ModelsCatalog {
  val models = result.arrayOrNull("models")?.mapNotNull(::parseModelOption).orEmpty()
  val resolvedCurrent = current.ifBlank { result.stringOrNull("current", "model") ?: "" }
  return ModelsCatalog(current = resolvedCurrent, models = models)
}

fun parseReasoningState(element: JsonElement?): ReasoningState? {
  val obj = element as? JsonObject ?: return null
  val levels = obj.arrayOrNull("levels")?.stringList().orEmpty()
  val supported = obj.booleanOrNull("supported") ?: levels.isNotEmpty()
  val effort = obj.stringOrNull("effort")
  val overrideValue = obj.stringOrNull("override") ?: "default"
  return ReasoningState(
    supported = supported,
    levels = levels,
    effort = effort,
    `override` = overrideValue,
    choices = obj.arrayOrNull("choices")?.stringList(),
    field = obj.stringOrNull("field"),
    origin = obj.stringOrNull("origin"),
    serviceDefault = obj.stringOrNull("default"),
    configurable = obj.booleanOrNull("configurable") ?: false,
    composerInputs = parseComposerInputs(obj["composer"]),
    row = parseProviderModelItem(obj["row"], obj.booleanOrNull("configurable")),
    reasoningProtocol = obj.stringOrNull("reasoning_protocol"),
    model = obj.stringOrNull("model"),
    provider = obj.stringOrNull("provider"),
  )
}

fun parsePermissionsState(element: JsonElement?): PermissionsState? {
  val obj = element as? JsonObject ?: return null
  val mode = obj.stringOrNull("mode") ?: return null
  val overrideValue = obj.stringOrNull("override")
  val defaultMode = obj.stringOrNull("default_mode") ?: mode
  val posture = obj.stringOrNull("posture") ?: "staged"
  val allowNetworkInAuto = obj.booleanOrNull("allow_network_in_auto")
  val allowReadOutsideProject = obj.booleanOrNull("allow_read_outside_project")
  return PermissionsState(
    mode = mode,
    `override` = overrideValue,
    defaultMode = defaultMode,
    posture = posture,
    allowNetworkInAuto = allowNetworkInAuto,
    allowReadOutsideProject = allowReadOutsideProject,
  )
}

fun parseContextUsageState(element: JsonElement?): ContextUsageState? {
  val obj = element as? JsonObject ?: return null
  val model = obj.stringOrNull("model")?.takeIf { it.isNotBlank() }
  val contextWindow = obj.longOrNull("context_window", "context_length")
  val usage = obj["context_usage"] as? JsonObject
  val usedTokens =
    obj.longOrNull("used_tokens", "total_tokens")
      ?: usage?.let { u ->
        u.longOrNull("total_tokens")
          ?: run {
            val input = u.longOrNull("input_tokens")
            val cacheRead = u.longOrNull("cache_read_input_tokens") ?: 0L
            val cacheCreate = u.longOrNull("cache_creation_input_tokens") ?: 0L
            input?.let { it + cacheRead + cacheCreate }
          }
      }
  if (model == null && contextWindow == null && usedTokens == null) return null
  val percent =
    obj.floatOrNull("percent")
      ?: if (contextWindow != null && contextWindow > 0L && usedTokens != null) {
        (usedTokens.toFloat() / contextWindow.toFloat()).coerceIn(0f, 1f)
      } else {
        null
      }
  return ContextUsageState(
    model = model,
    contextWindow = contextWindow,
    usedTokens = usedTokens,
    percent = percent,
  )
}

fun parseQueueItem(element: JsonElement?): QueueItem? {
  val obj = element as? JsonObject ?: return null
  val qid = obj.stringOrNull("qid", "id") ?: return null
  val text = obj.stringOrNull("text") ?: ""
  val mode = obj.stringOrNull("mode") ?: "seam"
  val state = obj.stringOrNull("state") ?: "queued"
  val attachments = (obj["attachments"] as? JsonArray)?.mapNotNull(::parseAttachmentItem).orEmpty()
  return QueueItem(
    qid = qid,
    text = text,
    mode = mode,
    state = state,
    attachments = attachments,
  )
}

fun parseQueueList(element: JsonElement?): List<QueueItem> {
  val array = element as? JsonArray ?: return emptyList()
  return array.mapNotNull(::parseQueueItem)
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
  val plan =
    (result["plan"] as? JsonObject)?.let(::parsePlanState)
      ?: run {
        val todoElement = result["todo"]
        val steps =
          when (todoElement) {
            is JsonArray -> parsePlanSteps(todoElement)
            is JsonObject -> parsePlanSteps(todoElement.arrayOrNull("items", "steps"))
            else -> emptyList()
          }
        val notes =
          parseWorkingNotes(
            result["working_notes"] ?: (todoElement as? JsonObject)?.arrayOrNull("notes"),
          )
        PlanState(steps = steps, notes = notes)
      }
  return SessionSnapshot(
    session = session,
    recoveryRequired = result.booleanOrNull("recovery_required") ?: false,
    replay = parseEventList(result["replay"]),
    liveTail = parseEventList(result["live_tail"]),
    pendingGates =
      (result["pending_gates"] as? JsonArray)?.mapNotNull(::parsePendingGate).orEmpty(),
    attachedClients = result.longOrNull("attached_clients")?.toInt() ?: 0,
    plan = plan,
    reasoning = parseReasoningState(result["reasoning"]),
    permissions = parsePermissionsState(result["permissions"]),
    context = parseContextUsageState(result["context"]),
    queue = parseQueueList(result["queue"]),
    provider = result.stringOrNull("provider", "custom_provider_id"),
    historyReplay = result["history_replay"] == JsonPrimitive(true),
    journalEnd = (result["session"] as? JsonObject)?.longOrNull("last_event_n", "last_event"),
    composerInputs = parseComposerInputs(result["composer"]),
    activeRetry = result["active_retry"] as? JsonObject,
  )
}

/** Parses an event array (replay, live tail, history pages), skipping junk entries. */
fun parseEventList(element: JsonElement?): List<WireEvent> {
  val array = element as? JsonArray ?: return emptyList()
  return array.mapNotNull(::parseWireEvent)
}

/** Formats a context window usage percentage (either 0..1 fraction or 0..100). */
fun formatContextPercent(percent: Float): String {
  val pct = (if (percent <= 1.0f) percent * 100f else percent).coerceAtLeast(0f)
  return when {
    pct > 0f && pct < 0.01f -> String.format(java.util.Locale.US, "%.3f%%", pct)
    pct < 10f -> String.format(java.util.Locale.US, "%.2f%%", pct)
    else -> String.format(java.util.Locale.US, "%.2f%%", pct)
  }
}

fun parseAttachmentItem(element: JsonElement?): AttachmentItem? {
  val obj = element as? JsonObject ?: return null
  val name = obj.stringOrNull("name")?.takeIf { it.isNotBlank() } ?: return null
  val mediaType = obj.stringOrNull("media_type") ?: "application/octet-stream"
  return AttachmentItem(
    id = obj.stringOrNull("id") ?: "",
    name = name,
    relativePath = obj.stringOrNull("relative_path"),
    stagedId = obj.stringOrNull("staged_id"),
    stagedPath = obj.stringOrNull("staged_path"),
    mediaType = mediaType,
    sizeBytes = obj.longOrNull("size_bytes") ?: 0L,
    isImage = obj.booleanOrNull("is_image") ?: mediaType.startsWith("image/", ignoreCase = true),
    textPreview = obj.stringOrNull("text_preview"),
    previewBase64 = obj.stringOrNull("preview_base64"),
  )
}

fun parseAttachmentList(element: JsonElement?): List<AttachmentItem> {
  val array = element as? JsonArray ?: return emptyList()
  return array.mapNotNull(::parseAttachmentItem)
}

fun parseAttachmentPreviewResult(element: JsonElement?): AttachmentPreviewResult? {
  val obj = element as? JsonObject ?: return null
  val name = obj.stringOrNull("name")?.takeIf { it.isNotBlank() } ?: return null
  val relativePath = obj.stringOrNull("relative_path") ?: ""
  val mediaType = obj.stringOrNull("media_type") ?: "application/octet-stream"
  return AttachmentPreviewResult(
    name = name,
    relativePath = relativePath,
    mediaType = mediaType,
    sizeBytes = obj.longOrNull("size_bytes") ?: 0L,
    isImage = obj.booleanOrNull("is_image") ?: mediaType.startsWith("image/", ignoreCase = true),
    dataBase64 = obj.stringOrNull("data_base64"),
    textPreview = obj.stringOrNull("text_preview"),
  )
}

private fun parseProviderAccountInfo(element: JsonElement?): ProviderAccountInfo? {
  val obj = element as? JsonObject ?: return null
  val id = obj.stringOrNull("id")?.takeIf { it.isNotBlank() } ?: return null
  return ProviderAccountInfo(
    id = id,
    label = obj.stringOrNull("label")?.takeIf { it.isNotBlank() } ?: id,
    active = obj.booleanOrNull("active") ?: false,
    connected = obj.booleanOrNull("connected") ?: false,
    exhausted = obj.booleanOrNull("exhausted") ?: false,
  )
}

private fun parseProviderPresetInfo(element: JsonElement?): ProviderPresetInfo? {
  val obj = element as? JsonObject ?: return null
  val id = obj.stringOrNull("id")?.takeIf { it.isNotBlank() } ?: return null
  return ProviderPresetInfo(
    id = id,
    label = obj.stringOrNull("label")?.takeIf { it.isNotBlank() } ?: id,
    custom = obj.booleanOrNull("custom") ?: false,
    origin = obj.stringOrNull("origin"),
    source = obj.stringOrNull("source"),
    manual = obj.arrayOrNull("manual")?.stringList().orEmpty(),
    anonymous = obj.booleanOrNull("anonymous") ?: false,
    revision = obj.stringOrNull("revision"),
    plan = obj.booleanOrNull("plan") ?: false,
    keyHint = obj.stringOrNull("key_hint"),
    env = obj.stringOrNull("env"),
    manageUrl = obj.stringOrNull("manage_url"),
    oauthOnly = obj.booleanOrNull("oauth_only") ?: (id == "chatgpt"),
  )
}

fun parseProviderStatusSnapshot(element: JsonElement?): ProviderStatusSnapshot {
  val obj = element as? JsonObject ?: return ProviderStatusSnapshot()
  val profilesObj = obj["profiles"] as? JsonObject
  val profiles =
    profilesObj
      ?.entries
      ?.mapNotNull { (providerId, poolEl) ->
        val poolObj = poolEl as? JsonObject ?: return@mapNotNull null
        providerId to
          ProviderProfilePool(
            accounts = poolObj.arrayOrNull("accounts")?.mapNotNull(::parseProviderAccountInfo).orEmpty(),
            autoSwitch = poolObj.booleanOrNull("auto_switch") ?: false,
          )
      }
      ?.toMap()
      .orEmpty()
  return ProviderStatusSnapshot(
    connected = obj.booleanOrNull("connected") ?: false,
    account = obj.stringOrNull("account"),
    router = obj.booleanOrNull("router") ?: false,
    routerSaved = obj.booleanOrNull("router_saved") ?: false,
    defaultAvailable = obj.booleanOrNull("default_available") ?: false,
    defaultModel = obj.stringOrNull("default_model"),
    canImport = obj.booleanOrNull("can_import") ?: false,
    customProviders = obj.booleanOrNull("custom_providers") ?: true,
    keys = obj.arrayOrNull("keys")?.stringList()?.toSet().orEmpty(),
    saved = obj.arrayOrNull("saved")?.stringList()?.toSet().orEmpty(),
    presets = obj.arrayOrNull("presets")?.mapNotNull(::parseProviderPresetInfo).orEmpty(),
    profiles = profiles,
    notice = obj.stringOrNull("notice"),
    overrides = parseModelOverrides(obj["overrides"]),
  )
}

private fun JsonObject.providerModels(vararg keys: String): List<ProviderModelItem> {
  val configurable = booleanOrNull("reasoning_configurable")
  return arrayOrNull(*keys)?.mapNotNull { parseProviderModelItem(it, configurable) }.orEmpty()
}

fun parseProviderConnectResult(element: JsonElement?): ProviderConnectResult {
  val obj = element as? JsonObject ?: return ProviderConnectResult(ProviderStatusSnapshot())
  return ProviderConnectResult(
    status = parseProviderStatusSnapshot(obj),
    models = obj.providerModels("models"),
    partial = obj.booleanOrNull("partial") ?: false,
    notice = obj.stringOrNull("notice"),
  )
}

fun parseCustomProviderPreview(element: JsonElement?): CustomProviderPreview {
  val obj = element as? JsonObject ?: return CustomProviderPreview(previewId = "")
  return CustomProviderPreview(
    previewId = obj.stringOrNull("preview_id") ?: "",
    models = obj.providerModels("preview_models", "models"),
    partial = obj.booleanOrNull("partial") ?: false,
    origin = obj.stringOrNull("origin"),
    replace = obj.booleanOrNull("replace") ?: false,
    anonymous = obj.booleanOrNull("anonymous") ?: false,
    hidden = obj.arrayOrNull("hidden")?.stringList()?.toSet().orEmpty(),
  )
}

fun parseSubagentThreadSnapshot(
  element: JsonElement?,
  fallbackParentSessionId: String = "",
  fallbackHandle: String = "",
): SubagentThreadSnapshot {
  val obj = element as? JsonObject
  if (obj == null) {
    return SubagentThreadSnapshot(
      parentSessionId = fallbackParentSessionId,
      handle = fallbackHandle,
      childSessionId = "",
      running = false,
      finished = true,
      lastEventN = 0L,
      replay = emptyList(),
      liveTail = emptyList(),
    )
  }
  val sessionObj = obj["session"] as? JsonObject
  val childSessionId =
    obj.stringOrNull("child_session_id", "session_id")
      ?: sessionObj?.stringOrNull("session_id")
      ?: ""
  val finishedFlag = obj.booleanOrNull("finished")
  val runningFlag = sessionObj?.booleanOrNull("running")
  val running = runningFlag ?: !(finishedFlag ?: false)
  val finished = finishedFlag ?: !running
  return SubagentThreadSnapshot(
    parentSessionId = obj.stringOrNull("parent_session_id") ?: fallbackParentSessionId,
    handle = obj.stringOrNull("handle") ?: fallbackHandle,
    childSessionId = childSessionId,
    running = running,
    finished = finished,
    lastEventN = obj.longOrNull("last_event_n") ?: 0L,
    replay = parseEventList(obj["replay"]),
    liveTail = parseEventList(obj["live_tail"]),
  )
}

fun parseCapabilitiesSnapshot(element: JsonElement?): CapabilitiesSnapshot {
  val obj = element as? JsonObject ?: return CapabilitiesSnapshot()
  val mcpObj = obj["mcp"] as? JsonObject
  return CapabilitiesSnapshot(
    folderless = obj.booleanOrNull("folderless") ?: false,
    mcpEnabled = mcpObj?.booleanOrNull("enabled") ?: obj.booleanOrNull("mcp_enabled") ?: false,
    mcpHttpServers = mcpObj?.arrayOrNull("http_servers")?.stringList().orEmpty(),
    mcpStdioServers = mcpObj?.arrayOrNull("stdio_servers")?.stringList().orEmpty(),
    enabledTools = obj.arrayOrNull("enabled_tools")?.stringList().orEmpty(),
    skills = obj.arrayOrNull("skills")?.stringList().orEmpty(),
  )
}

fun parseReportResult(element: JsonElement?): ReportResult {
  val obj = element as? JsonObject ?: return ReportResult(markdown = "")
  return ReportResult(
    markdown = obj.stringOrNull("markdown") ?: "",
    issueUrl = obj.stringOrNull("issue_url")?.takeIf { it.isNotBlank() },
  )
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

internal fun JsonObject.floatOrNull(vararg keys: String): Float? {
  for (key in keys) {
    val primitive = this[key] as? JsonPrimitive ?: continue
    if (primitive is JsonNull) continue
    primitive.content.trim().toFloatOrNull()?.let { return it }
  }
  return null
}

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
