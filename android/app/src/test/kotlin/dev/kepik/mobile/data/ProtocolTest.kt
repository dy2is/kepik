package dev.kepik.mobile.data

import kotlinx.serialization.json.jsonObject
import kotlinx.serialization.json.jsonPrimitive
import org.junit.Assert.assertEquals
import org.junit.Assert.assertNotNull
import org.junit.Assert.assertNull
import org.junit.Assert.assertTrue
import org.junit.Test

class ProtocolTest {

  @Test
  fun remoteAttachmentCannotRequestAccessToAPhoneUri() {
    val item = parseAttachmentItem(obj("""{"name":"img","is_image":true,"local_uri":"content://local"}"""))
    assertNotNull(item)
    assertEquals(null, item?.localUri)
  }

  @Test
  fun inactiveKeysDoNotOfferAProviderForChat() {
    val status = parseProviderStatusSnapshot(
      obj("""{"profiles":{"openai":{"accounts":[{"id":"a","active":false,"connected":true}]}}}""")
    )
    assertTrue(status.connectedSources().isEmpty())
    assertTrue(status.allProviders().any { it.id == "openai" })
  }

  private fun obj(text: String) = WireJson.parseToJsonElement(text).jsonObject

  @Test
  fun flatEventBecomesWireEvent() {
    val event =
      parseWireEvent(
        obj(
          """
          {"session":"s_7f3c1a","event":"tool","event_n":18,"journal_n":9,
           "turn_id":"t_1","event_id":"e_18","call_id":"c1","tool":"read",
           "arguments":{"path":"a.rs"}}
          """
            .trimIndent()
        )
      )

    assertNotNull(event)
    event!!
    assertEquals("s_7f3c1a", event.session)
    assertEquals("tool", event.event)
    assertEquals(18L, event.eventN)
    assertEquals(9L, event.journalN)
    assertEquals("t_1", event.turnId)
    assertEquals("e_18", event.eventId)
    assertEquals("c1", event.callId)
    assertEquals("read", event.toolName)
    assertEquals("a.rs", event.payload["arguments"]!!.jsonObject["path"]!!.jsonPrimitive.content)
  }

  @Test
  fun unknownEventKindIsPreserved() {
    val event = parseWireEvent(obj("""{"session":"s_1","event":"brand_new_kind","event_n":4}"""))

    assertNotNull(event)
    assertEquals("brand_new_kind", event!!.event)
    assertEquals(4L, event.eventN)
  }

  @Test
  fun unknownEventFieldsDoNotThrow() {
    val event =
      parseWireEvent(
        obj(
          """{"session":"s_1","event":"text","event_n":5,"text":"hi",
              "brand_new":{"nested":[1,2,3]},"extra_flag":true}"""
        )
      )

    assertNotNull(event)
    assertEquals("hi", event!!.text)
    assertEquals("""{"nested":[1,2,3]}""", event.payload["brand_new"].toString())
  }

  @Test
  fun eventWithoutStringKindIsNotAnEvent() {
    assertNull(parseWireEvent(obj("""{"session":"s_1","event_n":1}""")))
    assertNull(parseWireEvent(obj("""{"session":"s_1","event":42}""")))
    assertNull(parseWireEvent(obj("""{"session":"s_1","event":null}""")))
  }

  @Test
  fun numericFieldsAcceptStrings() {
    val event =
      parseWireEvent(obj("""{"session":"s_1","event":"text","event_n":"17","journal_n":"4"}"""))

    assertEquals(17L, event!!.eventN)
    assertEquals(4L, event.journalN)
  }

  @Test
  fun sessionSummaryReadsDaemonShape() {
    val summary =
      parseSessionSummary(
        obj(
          """{"session_id":"s_1","cwd":"/home/alex/kepik","title":"Wire protocol review",
              "model":"claude-sonnet-4.5","owner":null,"view_only":false,"running":true,
              "last_event_n":42}"""
        )
      )

    assertNotNull(summary)
    assertEquals("s_1", summary!!.sessionId)
    assertEquals("/home/alex/kepik", summary.cwd)
    assertEquals("Wire protocol review", summary.title)
    assertEquals("claude-sonnet-4.5", summary.model)
    assertTrue(summary.running)
    assertEquals(42L, summary.lastEventN)
  }

  @Test
  fun sessionSummaryMissingOptionalFieldsUseDefaults() {
    val summary = parseSessionSummary(obj("""{"session_id":"s_1"}"""))

    assertNotNull(summary)
    assertEquals("", summary!!.cwd)
    assertEquals("", summary.title)
    assertEquals("", summary.model)
    assertEquals(false, summary.running)
    assertEquals(0L, summary.lastEventN)
    assertNull(parseSessionSummary(obj("""{"title":"no id"}""")))
  }

  @Test
  fun snapshotParsesReplayLiveTailAndGates() {
    val snapshot =
      parseSessionSnapshot(
        obj(
          """
          {"session":{"session_id":"s_1","cwd":"/home/alex/kepik","title":"Review",
                      "model":"claude-sonnet-4.5","owner":null,"view_only":false,
                      "running":true,"last_event_n":42},
           "recovery_required":true,
           "replay":[{"session":"s_1","event":"user","event_n":1,"text":"hello"}],
           "live_tail":[{"session":"s_1","event":"text","event_n":2,"text":"hi"}],
           "queue":[{"text":"next"}],
           "pending_gates":[
             {"gate_id":"g_approve","session_id":"s_1","gate_kind":"approval",
              "description":"Run tests","preview":"cargo test","options":[],"multiple":false},
             {"gate_id":"g_ask","session_id":"s_1","gate_kind":"ask",
              "description":"Pick one","options":["A","B"],"multiple":true}
           ],
           "attached_clients":2,
           "attach_revision":7,
           "context":{"request_id":"r_1"}}
          """
            .trimIndent()
        ),
        fallbackSessionId = "s_1",
      )

    assertEquals("s_1", snapshot.session.sessionId)
    assertEquals(42L, snapshot.journalEnd)
    assertTrue(snapshot.recoveryRequired)
    assertEquals(1, snapshot.replay.size)
    assertEquals(1, snapshot.liveTail.size)
    assertEquals(2, snapshot.attachedClients)
    assertEquals(2, snapshot.pendingGates.size)
    assertEquals(GateKind.Approval, snapshot.pendingGates[0].kind)
    assertEquals("cargo test", snapshot.pendingGates[0].preview)
    assertEquals(GateKind.Ask, snapshot.pendingGates[1].kind)
    assertEquals(listOf("A", "B"), snapshot.pendingGates[1].options)
    assertTrue(snapshot.pendingGates[1].multiple)
  }

  @Test
  fun snapshotToleratesMissingCollectionsAndExtraFields() {
    val snapshot =
      parseSessionSnapshot(
        obj("""{"session":{"session_id":"s_9"},"brand_new_field":{"a":1}}"""),
        fallbackSessionId = "s_9",
      )

    assertEquals("s_9", snapshot.session.sessionId)
    assertEquals(null, snapshot.journalEnd)
    assertEquals(false, snapshot.recoveryRequired)
    assertTrue(snapshot.replay.isEmpty())
    assertTrue(snapshot.liveTail.isEmpty())
    assertTrue(snapshot.pendingGates.isEmpty())
    assertEquals(0, snapshot.attachedClients)
  }

  @Test
  fun gateKindFallsBackToOptions() {
    val withOptions = parsePendingGate(obj("""{"gate_id":"g_1","options":["Yes","No"]}"""))
    assertEquals(GateKind.Ask, withOptions!!.kind)

    val explicitApproval =
      parsePendingGate(obj("""{"gate_id":"g_2","gate_kind":"approval","options":["Yes"]}"""))
    assertEquals(GateKind.Approval, explicitApproval!!.kind)

    assertNull(parsePendingGate(obj("""{"description":"no id"}""")))
  }

  @Test
  fun frameParserRoutesResultsErrorsAndEvents() {
    val response = parseServerFrame("""{"req_id":"7","id":"7","result":{"ok":true}}""")
    assertEquals("7", response.reqId)
    assertEquals("true", response.result!!["ok"].toString())
    assertNull(response.event)
    assertNull(response.error)

    val failure = parseServerFrame("""{"req_id":"8","error":{"code":"attach","message":"boom"}}""")
    assertEquals("8", failure.reqId)
    assertEquals("attach", failure.error!!.code)
    assertEquals("boom", failure.error.message)

    val event = parseServerFrame("""{"session":"s_1","event":"user","event_n":3,"text":"hi"}""")
    assertNotNull(event.event)
    assertNull(event.reqId)

    val empty = parseServerFrame("""{"req_id":"9"}""")
    assertEquals(KepikClient.CODE_PROTOCOL, empty.error!!.code)

    val unknown = parseServerFrame("""{"ok":true}""")
    assertNull(unknown.event)
    assertNull(unknown.reqId)
  }

  @Test
  fun malformedJsonIsRejectedByTheFrameParser() {
    val failure = try {
      parseServerFrame("{ this is not json")
      null
    } catch (error: Exception) {
      error
    }

    assertNotNull(failure)
  }

  @Test
  fun normalizeServerUrlAcceptsWsWssAndBareHosts() {
    assertEquals("http://127.0.0.1:8791", normalizeServerUrl("ws://127.0.0.1:8791"))
    assertEquals("https://windows.example.ts.net/", normalizeServerUrl("wss://windows.example.ts.net/"))
    assertEquals("https://windows.example.ts.net", normalizeServerUrl("windows.example.ts.net"))
    assertEquals("https://windows.example.ts.net/", normalizeServerUrl("  wss://windows.example.ts.net/  "))
    assertEquals("https://already.example/", normalizeServerUrl("https://already.example/"))
    assertEquals(normalizeServerUrl(DEFAULT_SERVER_URL), normalizeServerUrl(""))
  }

  @Test
  fun gateParsesScopeKeyAndScopeLabel() {
    val gate =
      parsePendingGate(
        obj(
          """{"gate_id":"g_scope","gate_kind":"approval","description":"Run tests",
              "scope_key":"exec:cargo","scope_label":"cargo test commands"}"""
        )
      )

    assertNotNull(gate)
    assertEquals("exec:cargo", gate!!.scopeKey)
    assertEquals("cargo test commands", gate.scopeLabel)
  }

  @Test
  fun snapshotParsesPlanReasoningPermissionsContextAndQueue() {
    val snapshot =
      parseSessionSnapshot(
        obj(
          """
          {
            "session":{"session_id":"s_1","model":"gpt-5.4","running":true},
            "todo":[
              {"id":"s1","text":"Inspect code","status":"done"},
              {"id":"s2","text":"Run tests","status":"in_progress","done_when":"All green"}
            ],
            "working_notes":[
              {"id":1,"text":"Keep API compatible","kind":"constraint"}
            ],
            "reasoning":{"supported":true,"levels":["low","medium","high","max"],"effort":"high","override":"high"},
            "permissions":{"mode":"auto","override":"auto","default_mode":"ask","posture":"project"},
            "context":{"model":"gpt-5.4","context_window":200000,"context_usage":{"input_tokens":40000,"cache_read_input_tokens":10000}},
            "queue":[{"qid":"q_1","text":"Next prompt","mode":"seam","state":"queued"}]
          }
          """
            .trimIndent()
        ),
        fallbackSessionId = "s_1",
      )

    assertEquals(2, snapshot.plan.steps.size)
    assertEquals(1, snapshot.plan.completedCount)
    assertEquals("s2", snapshot.plan.activeStep?.id)
    assertEquals(PlanStepStatus.Active, snapshot.plan.steps[1].status)
    assertEquals("All green", snapshot.plan.steps[1].doneWhen)
    assertEquals(1, snapshot.plan.notes.size)
    assertEquals("constraint", snapshot.plan.notes[0].kind)

    val reasoning = snapshot.reasoning!!
    assertTrue(reasoning.supported)
    assertEquals(listOf("low", "medium", "high", "max"), reasoning.levels)
    assertEquals("high", reasoning.effort)
    assertEquals("high", reasoning.`override`)

    val permissions = snapshot.permissions!!
    assertEquals("auto", permissions.mode)
    assertEquals("auto", permissions.`override`)
    assertEquals("ask", permissions.defaultMode)
    assertEquals("project", permissions.posture)

    val context = snapshot.context!!
    assertEquals("gpt-5.4", context.model)
    assertEquals(200_000L, context.contextWindow)
    assertEquals(50_000L, context.usedTokens)
    assertEquals(0.25f, context.percent!!, 0.0001f)

    assertEquals(1, snapshot.queue.size)
    assertEquals("q_1", snapshot.queue[0].qid)
    assertEquals("Next prompt", snapshot.queue[0].text)
    assertEquals("seam", snapshot.queue[0].mode)
    assertEquals("queued", snapshot.queue[0].state)
  }

  @Test
  fun modelsCatalogParsesOptionsAndDefaultsLabelToId() {
    val catalog =
      parseModelsCatalog(
        obj(
          """
          {
            "current":"gpt-5.4",
            "models":[
              {"id":"gpt-5.4","label":"GPT-5.4","provider":"OpenAI","context_length":400000},
              {"id":"local-model"}
            ]
          }
          """
            .trimIndent()
        )
      )

    assertEquals("gpt-5.4", catalog.current)
    assertEquals(2, catalog.models.size)
    assertEquals("GPT-5.4", catalog.models[0].label)
    assertEquals("OpenAI", catalog.models[0].provider)
    assertEquals(400_000L, catalog.models[0].contextLength)
    assertEquals("local-model", catalog.models[1].label)
  }

  @Test
  fun providerStatusAndAttachmentsAndCapabilitiesParseCleanly() {
    val status =
      parseProviderStatusSnapshot(
        obj(
          """
          {
            "connected": true,
            "account": "alex@example.com",
            "router": true,
            "default_available": true,
            "default_model": "gpt-6.3-astra",
            "keys": ["openai", "anthropic"],
            "saved": ["openai"],
            "presets": [
              {"id": "custom-0123456789abcdef0123456789abcdef", "label": "LM Studio", "custom": true, "origin": "http://127.0.0.1:1234/v1", "anonymous": true}
            ],
            "profiles": {
              "chatgpt": {
                "auto_switch": true,
                "accounts": [{"id": "acc_1", "label": "#1 · alex@example.com", "active": true, "connected": true}]
              }
            }
          }
          """
            .trimIndent()
        )
      )
    assertTrue(status.isProviderConnected("chatgpt"))
    assertTrue(status.isProviderConnected("openrouter"))
    assertTrue(status.isProviderConnected("openai"))
    assertTrue(status.isProviderConnected("custom-0123456789abcdef0123456789abcdef"))
    assertTrue(status.connectedSources().size >= 5)

    val preview =
      parseAttachmentPreviewResult(
        obj(
          """{"name":"notes.md","relative_path":"attachments-123/notes.md","media_type":"text/markdown","size_bytes":42,"is_image":false,"text_preview":"# Title"}"""
        )
      )
    assertNotNull(preview)
    assertEquals("notes.md", preview!!.name)
    assertEquals("# Title", preview.textPreview)

    val caps =
      parseCapabilitiesSnapshot(
        obj(
          """{"folderless":false,"mcp":{"enabled":true,"http_servers":["web-search"],"stdio_servers":["github"]},"enabled_tools":["read","exec"],"skills":["pdf","rust"]}"""
        )
      )
    assertTrue(caps.mcpEnabled)
    assertEquals(listOf("web-search"), caps.mcpHttpServers)
    assertEquals(listOf("pdf", "rust"), caps.skills)
  }

  @Test
  fun parseQueueItemParsesAttachmentsIncludingAttachmentOnlyItems() {
    val withTextAndAttachments =
      parseQueueItem(
        obj(
          """
          {
            "qid": "q_att_1",
            "text": "Review these files",
            "mode": "seam",
            "state": "queued",
            "attachments": [
              {"id": "a1", "name": "shot.png", "relative_path": "attachments-1/shot.png", "media_type": "image/png", "size_bytes": 2048, "is_image": true},
              {"id": "a2", "name": "config.toml", "relative_path": "attachments-1/config.toml", "media_type": "application/toml", "size_bytes": 512, "is_image": false}
            ]
          }
          """
            .trimIndent()
        )
      )
    assertNotNull(withTextAndAttachments)
    withTextAndAttachments!!
    assertEquals("q_att_1", withTextAndAttachments.qid)
    assertEquals("Review these files", withTextAndAttachments.text)
    assertEquals(2, withTextAndAttachments.attachments.size)
    assertEquals("shot.png", withTextAndAttachments.attachments[0].name)
    assertTrue(withTextAndAttachments.attachments[0].isImage)
    assertEquals("config.toml", withTextAndAttachments.attachments[1].name)
    assertEquals(512L, withTextAndAttachments.attachments[1].sizeBytes)

    val attachmentOnly =
      parseQueueItem(
        obj(
          """
          {
            "qid": "q_att_2",
            "text": "",
            "state": "queued",
            "attachments": [
              {"name": "diagram.png", "relative_path": "attachments-2/diagram.png", "media_type": "image/png", "size_bytes": 4096, "is_image": true}
            ]
          }
          """
            .trimIndent()
        )
      )
    assertNotNull(attachmentOnly)
    attachmentOnly!!
    assertEquals("q_att_2", attachmentOnly.qid)
    assertEquals("", attachmentOnly.text)
    assertEquals(1, attachmentOnly.attachments.size)
    assertEquals("diagram.png", attachmentOnly.attachments.single().name)
    assertEquals("attachments-2/diagram.png", attachmentOnly.attachments.single().relativePath)
    assertTrue(attachmentOnly.attachments.single().isImage)

    val noAttachments = parseQueueItem(obj("""{"qid": "q_plain", "text": "Plain prompt"}"""))
    assertNotNull(noAttachments)
    assertTrue(noAttachments!!.attachments.isEmpty())
  }
}
