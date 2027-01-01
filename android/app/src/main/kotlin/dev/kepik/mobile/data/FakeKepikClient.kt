package dev.kepik.mobile.data

import kotlinx.coroutines.channels.BufferOverflow
import kotlinx.coroutines.delay
import kotlinx.coroutines.flow.MutableSharedFlow
import kotlinx.coroutines.flow.MutableStateFlow
import kotlinx.coroutines.flow.SharedFlow
import kotlinx.coroutines.flow.StateFlow
import kotlinx.coroutines.flow.asSharedFlow
import kotlinx.coroutines.flow.asStateFlow
import kotlinx.serialization.json.JsonElement
import kotlinx.serialization.json.JsonObject
import kotlinx.serialization.json.JsonPrimitive
import kotlinx.serialization.json.buildJsonArray
import kotlinx.serialization.json.buildJsonObject
import kotlinx.serialization.json.put

/**
 * Deterministic [KepikApi] for Compose previews and UI tests.
 *
 * Three sessions, one running, with a transcript that covers user, assistant,
 * thinking, tool and both gate kinds. Every call waits [latencyMillis] so
 * loading states are visible, and every response is fixed, so screenshots and
 * assertions stay stable.
 */
class FakeKepikApi(
  sessions: List<SessionSummary> = SampleData.sessions,
  private val latencyMillis: Long = 120L,
) : KepikApi {

  private val mutableState = MutableStateFlow(ConnectionState.Connected)
  override val state: StateFlow<ConnectionState> = mutableState.asStateFlow()

  private val mutableLatencyMs = MutableStateFlow<Long?>(latencyMillis)
  override val latencyMs: StateFlow<Long?> = mutableLatencyMs.asStateFlow()

  private val mutableEvents =
    MutableSharedFlow<WireEvent>(
      replay = 0,
      extraBufferCapacity = 64,
      onBufferOverflow = BufferOverflow.DROP_OLDEST,
    )
  override val events: SharedFlow<WireEvent> = mutableEvents.asSharedFlow()

  private val sessionsById = sessions.associateByTo(LinkedHashMap()) { it.sessionId }
  private val queueBySession = LinkedHashMap<String, MutableList<QueueItem>>()
  private val reasoningBySession = LinkedHashMap<String, ReasoningState>()
  private val permissionsBySession = LinkedHashMap<String, PermissionsState>()
  private var globalPermissionsState =
    PermissionsState(
      mode = "ask",
      defaultMode = "ask",
      posture = "staged",
      allowNetworkInAuto = false,
      allowReadOutsideProject = false,
    )
  private val stagedAttachments = LinkedHashMap<String, Pair<AttachmentItem, String>>()
  private val providerKeys = linkedSetOf("openai", "anthropic", "google", "deepseek")
  private var openRouterConnected = true
  private val customProviders =
    linkedMapOf(
      "custom-ollama000000000000000000000000" to
        ProviderPresetInfo(
          id = "custom-ollama000000000000000000000000",
          label = "Local Ollama",
          custom = true,
          origin = "http://localhost:11434/v1",
          source = "ollama",
          anonymous = true,
          revision = "rev-ollama-1",
        )
    )
  private val providerProfiles =
    linkedMapOf(
      "openai" to
        ProviderProfilePool(
          accounts =
            listOf(
              ProviderAccountInfo("acc_openai_1", "Personal key", active = true, connected = true),
              ProviderAccountInfo("acc_openai_2", "Team key", active = false, connected = true),
            ),
          autoSwitch = true,
        ),
      "anthropic" to
        ProviderProfilePool(
          accounts =
            listOf(
              ProviderAccountInfo("acc_anthropic_1", "Primary key", active = true, connected = true),
            ),
          autoSwitch = false,
        ),
    )
  private val customPreviews = LinkedHashMap<String, Pair<ProviderPresetInfo, List<ProviderModelItem>>>()
  private val modelOverrides = LinkedHashMap<String, Map<String, ModelOverride>>()
  private var liveEventN = SampleData.transcript.maxOfOrNull { it.eventN ?: 0L } ?: 0L
  private var syntheticSessionSeq = 0
  private var syntheticQueueSeq = 0
  private var syntheticAttachmentSeq = 0
  private var syntheticPreviewSeq = 0

  /** Sessions as returned by [sessions], without suspending. Handy in previews. */
  val previewSessions: List<SessionSummary> get() = sessionsById.values.toList()

  /** The running session's snapshot, without suspending. Handy in previews. */
  val previewSnapshot: SessionSnapshot
    get() {
      val summary =
        sessionsById.values.firstOrNull { it.running }
          ?: sessionsById.values.firstOrNull()
          ?: SessionSummary("s_preview", "/home/alex/kepik", "Preview session", "unknown", false, 0L)
      return SampleData.snapshotFor(summary)
    }

  override suspend fun connect(url: String) {
    mutableState.value = ConnectionState.Connecting
    delay(latencyMillis)
    mutableState.value = ConnectionState.Connected
  }

  override fun disconnect() {
    mutableState.value = ConnectionState.Idle
  }

  override suspend fun version(): JsonObject {
    delay(latencyMillis)
    return buildJsonObject {
      put("protocol", "1")
      put("schema_version", 1)
      put("running_version", "kepik 0.9.3")
      put("repo_version", "0.9.3")
      put("features", buildJsonArray { add(JsonPrimitive("attach")); add(JsonPrimitive("queue")) })
      put("stale", false)
      put("running", true)
    }
  }

  override suspend fun sessions(): List<SessionSummary> {
    delay(latencyMillis)
    return previewSessions
  }

  override suspend fun createSession(cwd: String?, model: String?): SessionSummary {
    delay(latencyMillis)
    syntheticSessionSeq += 1
    val id = "s_fake_$syntheticSessionSeq"
    val managed = cwd.isNullOrBlank()
    val resolvedCwd = cwd?.takeIf { it.isNotBlank() } ?: "/home/alex/.kepik/conversations/$id"
    val resolvedModel = model?.takeIf { it.isNotBlank() } ?: "claude-sonnet-4.5"
    val summary =
      SessionSummary(
        sessionId = id,
        cwd = resolvedCwd,
        title = "",
        model = resolvedModel,
        running = false,
        lastEventN = 0L,
        managedSpace = managed,
      )
    sessionsById[id] = summary
    return summary
  }

  override suspend fun attach(sessionId: String, sinceEventN: Long?): SessionSnapshot {
    delay(latencyMillis)
    val summary =
      sessionsById[sessionId]
        ?: SessionSummary(sessionId, "/home/alex/kepik", "Unknown session", "unknown", false, 0L)
    return SampleData.snapshotFor(summary)
  }

  override suspend fun history(sessionId: String, start: Long?, limit: Int?): JsonObject {
    delay(latencyMillis)
    val events = SampleData.transcript.filter { start == null || (it.eventN ?: 0L) >= start }
    val page = if (limit == null) events else events.take(limit)
    return buildJsonObject {
      put("session_id", sessionId)
      put("events", buildJsonArray { page.forEach { add(it.payload) } })
      put("total", events.size)
      put("turns", 1)
      put("total_turns", 1)
    }
  }

  override suspend fun historyReplay(sessionId: String, beforeEventN: Long, limit: Int): JsonObject {
    delay(latencyMillis)
    val start = (beforeEventN - limit).coerceAtLeast(0L)
    val replay = SampleData.transcript.filter { (it.journalN ?: -1L) in start until beforeEventN }
    return buildJsonObject {
      put("session_id", sessionId)
      put("before_event_n", beforeEventN)
      put("start_event_n", start)
      put("has_earlier", start > 0L)
      put("replay", buildJsonArray { replay.forEach { add(it.payload) } })
    }
  }

  override suspend fun queue(
    sessionId: String,
    text: String,
    attachments: List<AttachmentItem>,
    cqid: String?,
  ) {
    delay(latencyMillis)
    val running = sessionsById[sessionId]?.running == true
    if (running) {
      syntheticQueueSeq += 1
      val item = QueueItem(qid = "q_fake_$syntheticQueueSeq", text = text, mode = "seam", state = "queued")
      val list = queueBySession.getOrPut(sessionId) { mutableListOf() }
      list += item
      emitQueue(sessionId, "queue_added", list)
    } else {
      val fields = linkedMapOf<String, JsonElement>("text" to JsonPrimitive(text))
      if (attachments.isNotEmpty()) {
        fields["attachments"] = buildJsonArray { attachments.forEach { add(it.toWireJson()) } }
      }
      emit(sessionId, "user", fields)
    }
  }

  override suspend fun uploadAttachment(
    sessionId: String?,
    cwd: String?,
    name: String,
    mediaType: String,
    dataBase64: String,
  ): AttachmentItem {
    delay(latencyMillis)
    syntheticAttachmentSeq += 1
    val id = "att_fake_$syntheticAttachmentSeq"
    val isImage = mediaType.startsWith("image/", ignoreCase = true)
    val relativePath = "attachments-$id/$name"
    val approxSize = ((dataBase64.length * 3L) / 4L).coerceAtLeast(1L)
    val item =
      AttachmentItem(
        id = id,
        name = name,
        relativePath = relativePath,
        mediaType = mediaType,
        sizeBytes = approxSize,
        isImage = isImage,
        textPreview = if (isImage) null else "Preview of $name",
      )
    stagedAttachments[relativePath] = item to dataBase64
    return item
  }

  override suspend fun attachmentPreview(
    sessionId: String,
    relativePath: String,
  ): AttachmentPreviewResult {
    delay(latencyMillis)
    val stored = stagedAttachments[relativePath]
    if (stored != null) {
      val (item, base64) = stored
      return AttachmentPreviewResult(
        name = item.name,
        relativePath = relativePath,
        mediaType = item.mediaType,
        sizeBytes = item.sizeBytes,
        isImage = item.isImage,
        dataBase64 = if (item.isImage) base64 else null,
        textPreview = item.textPreview,
      )
    }
    return AttachmentPreviewResult(
      name = relativePath.substringAfterLast('/'),
      relativePath = relativePath,
      mediaType = "text/plain",
      sizeBytes = 128L,
      isImage = false,
      textPreview = "Sample preview content for $relativePath",
    )
  }

  override suspend fun queueEdit(sessionId: String, qid: String, text: String) {
    delay(latencyMillis)
    val list = queueBySession[sessionId] ?: return
    val idx = list.indexOfFirst { it.qid == qid }
    if (idx >= 0) {
      list[idx] = list[idx].copy(text = text)
      emitQueue(sessionId, "queue_updated", list)
    }
  }

  override suspend fun queueCancel(sessionId: String, qid: String) {
    delay(latencyMillis)
    val list = queueBySession[sessionId] ?: return
    list.removeAll { it.qid == qid }
    emitQueue(sessionId, "queue_cancelled", list)
  }

  override suspend fun interrupt(sessionId: String) {
    delay(latencyMillis)
    emit(
      sessionId,
      "turn_end",
      mapOf(
        "status" to JsonPrimitive("cancelled"),
        "reason" to JsonPrimitive("interrupted"),
        "stop_reason" to JsonPrimitive("cancelled"),
      ),
    )
  }

  override suspend fun approve(sessionId: String, gateId: String, decision: String) {
    delay(latencyMillis)
    emit(
      sessionId,
      "approve_response",
      mapOf(
        "gate_id" to JsonPrimitive(gateId),
        "approval_id" to JsonPrimitive(gateId),
        "decision" to JsonPrimitive(decision),
      ),
    )
  }

  override suspend fun answer(sessionId: String, gateId: String, answer: String) {
    delay(latencyMillis)
    emit(
      sessionId,
      "ask_response",
      mapOf(
        "gate_id" to JsonPrimitive(gateId),
        "ask_id" to JsonPrimitive(gateId),
        "answer" to JsonPrimitive(answer),
      ),
    )
  }

  override suspend fun dismissAsk(sessionId: String, gateId: String) {
    delay(latencyMillis)
    emit(
      sessionId,
      "ask_response",
      mapOf(
        "gate_id" to JsonPrimitive(gateId),
        "ask_id" to JsonPrimitive(gateId),
        "decision" to JsonPrimitive(ApprovalDecision.DENY),
      ),
    )
  }

  override suspend fun setModel(sessionId: String, model: String) {
    delay(latencyMillis)
    sessionsById[sessionId]?.let { summary -> sessionsById[sessionId] = summary.copy(model = model) }
  }

  override suspend fun ping(): JsonObject {
    delay(latencyMillis)
    mutableLatencyMs.value = latencyMillis
    return buildJsonObject { put("ok", true) }
  }

  override suspend fun models(sessionId: String): JsonObject {
    delay(latencyMillis)
    return buildJsonObject {
      put(
        "models",
        buildJsonArray {
          add(
            buildJsonObject {
              put("id", "claude-sonnet-4.5")
              put("label", "Claude Sonnet 4.5")
              put("provider", "Anthropic")
              put("context_length", 200_000L)
            }
          )
          add(
            buildJsonObject {
              put("id", "gpt-5.1-codex")
              put("label", "GPT-5.1 Codex")
              put("provider", "OpenAI")
              put("context_length", 200_000L)
            }
          )
          add(
            buildJsonObject {
              put("id", "gemini-3-pro")
              put("label", "Gemini 3 Pro")
              put("provider", "Google")
              put("context_length", 1_000_000L)
            }
          )
        },
      )
      put("source", "fake")
    }
  }

  override suspend fun modelsCatalog(sessionId: String): ModelsCatalog {
    val raw = models(sessionId)
    val current = sessionsById[sessionId]?.model.orEmpty()
    return parseModelsCatalog(raw, current = current)
  }

  override suspend fun reasoning(sessionId: String, effort: String?): ReasoningState {
    delay(latencyMillis)
    val current =
      reasoningBySession[sessionId]
        ?: ReasoningState(
          supported = true,
          levels = listOf("low", "medium", "high", "max"),
          effort = "medium",
          `override` = "default",
        )
    val next =
      if (effort != null) {
        val effective = if (effort == "default") "medium" else effort
        current.copy(effort = effective, `override` = effort)
      } else {
        current
      }
    reasoningBySession[sessionId] = next
    if (effort != null) {
      emit(
        sessionId,
        "reasoning",
        mapOf(
          "supported" to JsonPrimitive(next.supported),
          "levels" to buildJsonArray { next.levels.forEach { add(JsonPrimitive(it)) } },
          "effort" to JsonPrimitive(next.effort ?: "off"),
          "override" to JsonPrimitive(next.`override`),
        ),
      )
    }
    return next
  }

  override suspend fun permissions(sessionId: String, mode: String?): PermissionsState {
    delay(latencyMillis)
    val current =
      permissionsBySession[sessionId]
        ?: PermissionsState(mode = "ask", `override` = "default", defaultMode = "ask", posture = "staged")
    val next =
      if (mode != null) {
        val effective = if (mode == "default") current.defaultMode else mode
        val posture =
          when (effective) {
            "read_only" -> "read"
            "auto" -> "project"
            "full_access" -> "machine"
            else -> "staged"
          }
        current.copy(mode = effective, `override` = mode, posture = posture)
      } else {
        current
      }
    permissionsBySession[sessionId] = next
    if (mode != null) {
      emit(
        sessionId,
        "permissions",
        mapOf(
          "mode" to JsonPrimitive(next.mode),
          "override" to JsonPrimitive(next.`override` ?: "default"),
          "default_mode" to JsonPrimitive(next.defaultMode),
          "posture" to JsonPrimitive(next.posture),
        ),
      )
    }
    return next
  }

  override suspend fun forkAtTurn(
    sessionId: String,
    turnId: String,
    boundary: String,
  ): SessionSummary {
    delay(latencyMillis)
    syntheticSessionSeq += 1
    val source = sessionsById[sessionId]
    val id = "s_fork_$syntheticSessionSeq"
    val forked =
      SessionSummary(
        sessionId = id,
        cwd = source?.cwd ?: "/home/alex/kepik",
        title = source?.title?.let { "$it (branch)" } ?: "Forked session",
        model = source?.model ?: "claude-sonnet-4.5",
        running = false,
        lastEventN = source?.lastEventN ?: 0L,
      )
    sessionsById[id] = forked
    return forked
  }

  override suspend fun editTurn(
    sessionId: String,
    turnId: String,
    text: String,
    latestTurnId: String?,
  ) {
    delay(latencyMillis)
  }

  override suspend fun continueTurn(sessionId: String, turnId: String) {
    delay(latencyMillis)
    emit(sessionId, "turn_start", mapOf("turn_id" to JsonPrimitive(turnId)))
    emit(
      sessionId,
      "assistant_committed",
      mapOf("text" to JsonPrimitive("Resumed turn $turnId and finished remaining steps.")),
    )
    emit(
      sessionId,
      "turn_end",
      mapOf("turn_id" to JsonPrimitive(turnId), "stop_reason" to JsonPrimitive("done")),
    )
  }

  override suspend fun overrideRefusal(sessionId: String, turnId: String?, note: String?) {
    delay(latencyMillis)
    val message =
      if (!note.isNullOrBlank()) {
        "Continuing with operator note: $note"
      } else {
        "Continuing after operator override."
      }
    emit(sessionId, "assistant_committed", mapOf("text" to JsonPrimitive(message)))
  }

  override suspend fun permissionsGlobal(
    mode: String?,
    allowNetworkInAuto: Boolean?,
    allowReadOutsideProject: Boolean?,
  ): PermissionsState {
    delay(latencyMillis)
    val resolvedMode =
      when (mode?.trim()?.lowercase()) {
        "ask",
        "auto",
        "full_access" -> mode.trim().lowercase()
        else -> globalPermissionsState.mode
      }
    val posture =
      when (resolvedMode) {
        "auto" -> "project"
        "full_access" -> "machine"
        else -> "staged"
      }
    globalPermissionsState =
      globalPermissionsState.copy(
        mode = resolvedMode,
        defaultMode = resolvedMode,
        posture = posture,
        allowNetworkInAuto = allowNetworkInAuto ?: globalPermissionsState.allowNetworkInAuto,
        allowReadOutsideProject =
          allowReadOutsideProject ?: globalPermissionsState.allowReadOutsideProject,
      )
    return globalPermissionsState
  }

  override suspend fun capabilities(): CapabilitiesSnapshot {
    delay(latencyMillis)
    return CapabilitiesSnapshot(
      folderless = false,
      mcpEnabled = true,
      mcpHttpServers = listOf("context7"),
      mcpStdioServers = listOf("filesystem"),
      enabledTools = listOf("read", "edit", "write", "exec", "grep", "glob", "mcp_search", "mcp_call", "update_plan"),
      skills = listOf("kotlin-multiplatform", "wire-protocol-audit"),
    )
  }

  override suspend fun report(sessionId: String): ReportResult {
    delay(latencyMillis)
    return ReportResult(
      markdown = "# Kepik Diagnostic Report\n\n- Session: `$sessionId`\n- Status: Sample diagnostic report\n",
      issueUrl = "https://github.com/kepik-dev/kepik/issues/new?title=Session+$sessionId",
    )
  }

  override suspend fun subagentThread(
    sessionId: String,
    handle: String,
    childSessionId: String?,
    sinceEventN: Long?,
  ): SubagentThreadSnapshot {
    delay(latencyMillis)
    val childId = childSessionId?.takeIf { it.isNotBlank() } ?: "${sessionId}-sub-$handle"
    val replay =
      listOf(
        wireEvent(childId, "user", 1, fields = mapOf("text" to JsonPrimitive("Inspect $handle target files."))),
        wireEvent(
          childId,
          "tool",
          2,
          fields =
            mapOf(
              "call_id" to JsonPrimitive("sub_c1"),
              "tool" to JsonPrimitive("grep"),
              "arguments" to buildJsonObject { put("pattern", "SessionReducer") },
            ),
        ),
        wireEvent(
          childId,
          "result",
          3,
          fields =
            mapOf(
              "call_id" to JsonPrimitive("sub_c1"),
              "tool" to JsonPrimitive("grep"),
              "status" to JsonPrimitive("ok"),
              "text" to JsonPrimitive("Found 1 matching file."),
            ),
        ),
        wireEvent(
          childId,
          "assistant_committed",
          4,
          fields = mapOf("text" to JsonPrimitive("Subagent $handle finished inspection.")),
        ),
      ).filter { sinceEventN == null || (it.eventN ?: 0L) > sinceEventN }
    return SubagentThreadSnapshot(
      parentSessionId = sessionId,
      handle = handle,
      childSessionId = childId,
      running = false,
      finished = true,
      lastEventN = 4L,
      replay = replay,
      liveTail = emptyList(),
    )
  }

  override suspend fun providersStatus(): ProviderStatusSnapshot {
    delay(latencyMillis)
    return buildFakeProviderStatus()
  }

  override suspend fun providersConnect(
    provider: String,
    refresh: Boolean,
    manualReload: Boolean,
    manualModel: String?,
  ): ProviderConnectResult {
    delay(latencyMillis)
    val models =
      when (provider) {
        "openai" ->
          listOf(
            ProviderModelItem("gpt-5.1-codex", "GPT-5.1 Codex", 200_000L, 32_768L, vision = true, reasoning = true, tools = true),
            ProviderModelItem("gpt-5.4", "GPT-5.4", 400_000L, 64_000L, vision = true, reasoning = true, tools = true),
          )
        "anthropic" ->
          listOf(
            ProviderModelItem("claude-sonnet-4.5", "Claude Sonnet 4.5", 200_000L, 64_000L, vision = true, reasoning = true, tools = true),
            ProviderModelItem("claude-opus-4.1", "Claude Opus 4.1", 200_000L, 32_000L, vision = true, reasoning = true, tools = true),
          )
        "deepseek" ->
          listOf(
            ProviderModelItem("deepseek-chat", "DeepSeek V3.2", 128_000L, 16_384L, tools = true),
            ProviderModelItem("deepseek-reasoner", "DeepSeek R1", 128_000L, 32_768L, reasoning = true, tools = true),
          )
        "google" ->
          listOf(
            ProviderModelItem("gemini-3-pro", "Gemini 3 Pro", 1_000_000L, 65_536L, vision = true, reasoning = true, tools = true),
            ProviderModelItem("gemini-3-flash", "Gemini 3 Flash", 1_000_000L, 65_536L, vision = true, reasoning = true, tools = true),
          )
        "openrouter" ->
          listOf(
            ProviderModelItem("anthropic/claude-sonnet-4.5", "Claude Sonnet 4.5 (OR)", 200_000L, vision = true, reasoning = true, tools = true),
            ProviderModelItem("deepseek/deepseek-v4.1-flash", "DeepSeek V4.1 Flash", 128_000L, tools = true),
          )
        else ->
          listOf(
            ProviderModelItem("qwen3-coder:30b", "Qwen3 Coder 30B", 131_072L, tools = true),
            ProviderModelItem("llama3.3:70b", "Llama 3.3 70B", 131_072L, tools = true),
          )
      }
    val withManual =
      (if (!manualModel.isNullOrBlank() && models.none { it.id == manualModel }) {
          models + ProviderModelItem(manualModel, manualModel, manual = true)
        } else {
          models
        })
        .map { row -> modelOverrides[provider]?.get(row.id)?.let(row::withOverride) ?: row }
    return ProviderConnectResult(
      status = buildFakeProviderStatus(),
      models = withManual,
      partial = false,
      notice = "Select a model to start a fresh session.",
    )
  }

  override suspend fun providersStart(
    provider: String,
    model: String,
    cwd: String?,
  ): ProviderStartResult {
    val summary = createSession(cwd = cwd, model = model)
    return ProviderStartResult(session = summary, managedSpace = summary.managedSpace)
  }

  override suspend fun providersSwitchModel(
    sessionId: String,
    provider: String,
    model: String,
  ): JsonObject {
    setModel(sessionId, model)
    return buildJsonObject {
      put("model", model)
      put("provider", provider)
      put("connection_name", provider.ifBlank { "Default" })
    }
  }

  override suspend fun providersSaveKey(provider: String, key: String): ProviderStatusSnapshot {
    delay(latencyMillis)
    providerKeys.add(provider)
    if (provider == "openrouter") openRouterConnected = true
    return buildFakeProviderStatus(notice = "Key saved for $provider.")
  }

  override suspend fun providersForgetKey(provider: String): ProviderStatusSnapshot {
    delay(latencyMillis)
    providerKeys.remove(provider)
    if (provider == "openrouter") openRouterConnected = false
    return buildFakeProviderStatus(notice = "Key removed for $provider.")
  }

  override suspend fun providersSelectAccount(
    provider: String,
    accountId: String,
  ): ProviderStatusSnapshot {
    delay(latencyMillis)
    val pool = providerProfiles[provider]
    if (pool != null) {
      providerProfiles[provider] =
        pool.copy(accounts = pool.accounts.map { it.copy(active = it.id == accountId) })
    }
    return buildFakeProviderStatus(notice = "Account selected.")
  }

  override suspend fun providersAutoSwitch(
    provider: String,
    enabled: Boolean,
  ): ProviderStatusSnapshot {
    delay(latencyMillis)
    val pool = providerProfiles[provider]
    if (pool != null) {
      providerProfiles[provider] = pool.copy(autoSwitch = enabled)
    }
    return buildFakeProviderStatus()
  }

  override suspend fun providersRemoveAccount(
    provider: String,
    accountId: String,
  ): ProviderStatusSnapshot {
    delay(latencyMillis)
    val pool = providerProfiles[provider]
    if (pool != null) {
      providerProfiles[provider] =
        pool.copy(accounts = pool.accounts.filterNot { it.id == accountId })
    }
    return buildFakeProviderStatus()
  }

  override suspend fun providersPreviewCustom(
    label: String,
    baseUrl: String,
    source: String,
    manual: List<String>,
    key: String?,
    providerId: String?,
    revision: String?,
  ): CustomProviderPreview {
    delay(latencyMillis)
    syntheticPreviewSeq += 1
    val previewId = "preview-fake-$syntheticPreviewSeq"
    val id = providerId?.takeIf { it.isNotBlank() } ?: "custom-fake000000000000000000000$syntheticPreviewSeq"
    val models =
      (listOf("custom-model-1", "custom-model-2") + manual)
        .distinct()
        .map { m -> ProviderModelItem(id = m, label = m, manual = m in manual) }
    val preset =
      ProviderPresetInfo(
        id = id,
        label = label,
        custom = true,
        origin = baseUrl,
        source = source,
        manual = manual,
        anonymous = key.isNullOrBlank(),
        revision = "rev-$syntheticPreviewSeq",
      )
    customPreviews[previewId] = preset to models
    return CustomProviderPreview(
      previewId = previewId,
      models = models,
      partial = false,
      origin = baseUrl,
      replace = false,
      anonymous = key.isNullOrBlank(),
    )
  }

  override suspend fun providersSaveCustom(
    previewId: String,
    replace: Boolean,
    hidden: List<String>,
    key: String?,
    overrides: Map<String, JsonObject>,
  ): ProviderStatusSnapshot {
    delay(latencyMillis)
    val entry = customPreviews.remove(previewId)
    if (entry != null) {
      val (preset, _) = entry
      customProviders[preset.id] = preset.copy(anonymous = key.isNullOrBlank() && preset.anonymous)
      overrides.forEach { (model, patch) -> applyOverride(preset.id, model, patch) }
    }
    return buildFakeProviderStatus(notice = "Provider saved.")
  }

  override suspend fun providersSetModelOverride(
    provider: String,
    model: String,
    patch: JsonObject,
    sessionId: String?,
  ): ModelOverrideResult {
    applyOverride(provider, model, patch)
    val row = providersConnect(provider).models.firstOrNull { it.id == model }
    return ModelOverrideResult(buildFakeProviderStatus(), provider, model, row)
  }

  private fun applyOverride(provider: String, model: String, patch: JsonObject) {
    val rows = modelOverrides[provider].orEmpty()
    val next = (rows[model] ?: ModelOverride()).patched(patch)
    modelOverrides[provider] = if (next.isEmpty) rows - model else rows + (model to next)
  }

  override suspend fun providersRemoveCustom(
    providerId: String,
    revision: String,
  ): ProviderStatusSnapshot {
    delay(latencyMillis)
    customProviders.remove(providerId)
    modelOverrides.remove(providerId)
    return buildFakeProviderStatus(notice = "Provider removed.")
  }

  private fun buildFakeProviderStatus(notice: String? = null): ProviderStatusSnapshot {
    val builtInPresets =
      listOf(
        ProviderPresetInfo(
          id = "deepseek",
          label = "DeepSeek",
          origin = "https://api.deepseek.com/v1",
          env = "DEEPSEEK_API_KEY",
        )
      )
    return ProviderStatusSnapshot(
      connected = true,
      account = "alex@example.com",
      router = openRouterConnected,
      routerSaved = openRouterConnected,
      defaultAvailable = true,
      defaultModel = "claude-sonnet-4.5",
      canImport = true,
      customProviders = true,
      keys = providerKeys.toSet(),
      saved = providerKeys.toSet(),
      presets = customProviders.values.toList() + builtInPresets,
      profiles = providerProfiles.toMap(),
      notice = notice,
      overrides = modelOverrides.filterValues { it.isNotEmpty() },
    )
  }

  private suspend fun emitQueue(sessionId: String, kind: String, items: List<QueueItem>) {
    emit(
      sessionId,
      kind,
      mapOf(
        "queue" to
          buildJsonArray {
            items.forEach { item ->
              add(
                buildJsonObject {
                  put("qid", item.qid)
                  put("text", item.text)
                  put("mode", item.mode)
                  put("state", item.state)
                }
              )
            }
          }
      ),
    )
  }

  override suspend fun theme(): JsonObject {
    delay(latencyMillis)
    return buildJsonObject {
      put("accent", "system")
      put("dark", false)
      put("color_style", "expressive")
      put("source", "fake")
    }
  }

  private suspend fun emit(sessionId: String, kind: String, fields: Map<String, JsonElement>) {
    liveEventN += 1
    mutableEvents.emit(
      wireEvent(
        session = sessionId,
        kind = kind,
        eventN = liveEventN,
        turnId = "t_9c1",
        fields = fields,
      ),
    )
  }
}

/** Fixed sample content shared by [FakeKepikApi] and Compose previews. */
object SampleData {

  const val RUNNING_SESSION_ID: String = "s_7f3c1a"
  private const val SECOND_SESSION_ID = "s_2b9d04"
  private const val THIRD_SESSION_ID = "s_51e8c7"
  private const val TURN_ID = "t_9c1"
  private const val CWD = "/home/alex/kepik"

  val sessions: List<SessionSummary> =
    listOf(
      SessionSummary(
        sessionId = RUNNING_SESSION_ID,
        cwd = CWD,
        title = "Wire protocol review",
        model = "claude-sonnet-4.5",
        running = true,
        lastEventN = 42L,
      ),
      SessionSummary(
        sessionId = SECOND_SESSION_ID,
        cwd = "/home/alex/kepik-android",
        title = "Android transcript",
        model = "gpt-5.1-codex",
        running = false,
        lastEventN = 118L,
      ),
      SessionSummary(
        sessionId = THIRD_SESSION_ID,
        cwd = "/home/alex/notes",
        title = "Weekly plan",
        model = "gemini-3-pro",
        running = false,
        lastEventN = 9L,
      ),
    )

  val pendingGates: List<PendingGate> =
    listOf(
      PendingGate(
        gateId = "g_approve_1",
        sessionId = RUNNING_SESSION_ID,
        kind = GateKind.Approval,
        description = "Run `cargo test -p kepik-daemon` in $CWD",
        preview = "cargo test -p kepik-daemon --locked",
        options = emptyList(),
        multiple = false,
      ),
      PendingGate(
        gateId = "g_ask_1",
        sessionId = RUNNING_SESSION_ID,
        kind = GateKind.Ask,
        description = "Which transport should the reconnect use?",
        preview = null,
        options = listOf("Exponential backoff (1s to 30s)", "Fixed 5s retry", "Manual reconnect only"),
        multiple = false,
      ),
    )

  val transcript: List<WireEvent> =
    listOf(
      wireEvent(
        RUNNING_SESSION_ID,
        "meta",
        31,
        fields = mapOf("model" to JsonPrimitive("claude-sonnet-4.5"), "cwd" to JsonPrimitive(CWD)),
      ),
      wireEvent(
        RUNNING_SESSION_ID,
        "turn_start",
        32,
        turnId = TURN_ID,
        fields = mapOf("context_boundary_n" to JsonPrimitive(60)),
      ),
      wireEvent(
        RUNNING_SESSION_ID,
        "user",
        33,
        journalN = 61,
        turnId = TURN_ID,
        fields =
          mapOf(
            "text" to
              JsonPrimitive(
                "Attach keeps dropping when the daemon restarts. Walk me through the reconnect path.",
              )
          ),
      ),
      wireEvent(RUNNING_SESSION_ID, "phase", 34, turnId = TURN_ID, fields = mapOf("phase" to JsonPrimitive("starting"))),
      wireEvent(
        RUNNING_SESSION_ID,
        "thinking",
        35,
        turnId = TURN_ID,
        fields =
          mapOf(
            "summary" to JsonPrimitive(true),
            "text" to JsonPrimitive("Replay and the live tail overlap, so the client dedupes by event id."),
          ),
      ),
      wireEvent(
        RUNNING_SESSION_ID,
        "text",
        36,
        turnId = TURN_ID,
        fields = mapOf("text" to JsonPrimitive("The client reconnects with backoff and re-attaches using ")),
      ),
      wireEvent(
        RUNNING_SESSION_ID,
        "text",
        37,
        turnId = TURN_ID,
        fields = mapOf("text" to JsonPrimitive("`since_event_n`, so the replay starts at the last live event.")),
      ),
      wireEvent(
        RUNNING_SESSION_ID,
        "tool",
        38,
        journalN = 62,
        turnId = TURN_ID,
        fields =
          mapOf(
            "call_id" to JsonPrimitive("c1"),
            "tool" to JsonPrimitive("read"),
            "arguments" to buildJsonObject { put("path", "crates/kepik-daemon/src/wire.rs") },
          ),
      ),
      wireEvent(
        RUNNING_SESSION_ID,
        "result",
        39,
        journalN = 63,
        turnId = TURN_ID,
        fields =
          mapOf(
            "call_id" to JsonPrimitive("c1"),
            "tool" to JsonPrimitive("read"),
            "status" to JsonPrimitive("ok"),
            "executed" to JsonPrimitive(true),
            "text" to JsonPrimitive("pub(crate) fn attach_result(snapshot: &SessionSnapshot) -> Value"),
          ),
      ),
      wireEvent(
        RUNNING_SESSION_ID,
        "approve_request",
        40,
        journalN = 64,
        turnId = TURN_ID,
        fields =
          mapOf(
            "gate_id" to JsonPrimitive("g_approve_1"),
            "gate_kind" to JsonPrimitive("approval"),
            "call_id" to JsonPrimitive("c2"),
            "description" to JsonPrimitive("Run `cargo test -p kepik-daemon` in $CWD"),
            "preview" to JsonPrimitive("cargo test -p kepik-daemon --locked"),
          ),
      ),
      wireEvent(
        RUNNING_SESSION_ID,
        "ask_request",
        41,
        journalN = 65,
        turnId = TURN_ID,
        fields =
          mapOf(
            "gate_id" to JsonPrimitive("g_ask_1"),
            "gate_kind" to JsonPrimitive("ask"),
            "description" to JsonPrimitive("Which transport should the reconnect use?"),
            "options" to
              buildJsonArray {
                add(JsonPrimitive("Exponential backoff (1s to 30s)"))
                add(JsonPrimitive("Fixed 5s retry"))
                add(JsonPrimitive("Manual reconnect only"))
              },
            "multiple" to JsonPrimitive(false),
          ),
      ),
      wireEvent(
        RUNNING_SESSION_ID,
        "assistant_committed",
        42,
        journalN = 66,
        turnId = TURN_ID,
        fields =
          mapOf(
            "text" to
              JsonPrimitive(
                "The client reconnects with backoff and re-attaches using `since_event_n`, so the replay starts at the last live event."
              )
          ),
      ),
    )

  /** A snapshot for [summary], with the sample transcript for the running session. */
  fun snapshotFor(summary: SessionSummary): SessionSnapshot {
    val running = summary.sessionId == RUNNING_SESSION_ID
    return SessionSnapshot(
      session = summary,
      recoveryRequired = false,
      replay = if (running) transcript else emptyList(),
      liveTail = emptyList(),
      pendingGates = if (running) pendingGates else emptyList(),
      attachedClients = if (running) 1 else 0,
    )
  }
}

/** Builds a flat event exactly like the daemon: payload fields are siblings of `event`. */
private fun wireEvent(
  session: String,
  kind: String,
  eventN: Long,
  journalN: Long? = null,
  turnId: String? = null,
  fields: Map<String, JsonElement> = emptyMap(),
): WireEvent {
  val payload = buildJsonObject {
    put("session", session)
    put("event", kind)
    put("event_n", eventN)
    if (journalN != null) put("journal_n", journalN)
    if (turnId != null) put("turn_id", turnId)
    for ((key, value) in fields) put(key, value)
  }
  return WireEvent(
    session = session,
    event = kind,
    eventN = eventN,
    journalN = journalN,
    turnId = turnId,
    payload = payload,
  )
}
