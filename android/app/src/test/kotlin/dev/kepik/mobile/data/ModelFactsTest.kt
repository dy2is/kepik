package dev.kepik.mobile.data

import kotlinx.serialization.json.JsonElement
import kotlinx.serialization.json.JsonObject
import org.junit.Assert.assertEquals
import org.junit.Assert.assertFalse
import org.junit.Assert.assertNull
import org.junit.Assert.assertTrue
import org.junit.Test

class ModelFactsTest {
  private fun json(text: String): JsonElement = WireJson.parseToJsonElement(text)

  private fun row(text: String): ProviderModelItem = checkNotNull(parseProviderModelItem(json(text)))

  @Test
  fun reasoningProtocolCanComeFromTheSessionEvenWithoutACatalogRow() {
    val session = parseReasoningState(json("""{"model":"m","provider":"","reasoning_protocol":"gemini"}"""))
    assertEquals("gemini", session?.reasoningProtocol)
    assertEquals("", session?.provider)
    assertNull(session?.row)
    assertEquals("gemini", row("""{"id":"m","reasoning_protocol":"gemini"}""").reasoningProtocol)
    assertNull(row("""{"id":"gemini-4-neon"}""").reasoningProtocol)
  }

  @Test
  fun absentFactsStayUnknownInsteadOfBecomingNo() {
    val bare = row("""{"id":"m"}""")
    for (fact in ModelFact.entries) assertNull(fact.wire, bare.fact(fact))
    val stated = row("""{"id":"m","vision":false,"tools":true,"video":null}""")
    assertEquals(false, stated.vision)
    assertEquals(true, stated.tools)
    assertNull(stated.video)
    assertTrue(stated.chat)
  }

  @Test
  fun nativeModelsKeepTheConnectionPolicyAndAChatRowCanOverrideIt() {
    val reply = json(
      """{"reasoning_configurable":false,"models":[{"id":"native"},{"id":"chat","reasoning_configurable":true}]}""",
    )
    for (models in listOf(parseProviderConnectResult(reply).models, parseCustomProviderPreview(reply).models)) {
      assertEquals(listOf(false, true), models.map { it.reasoningConfigurable })
    }
    val session = parseReasoningState(json("""{"configurable":false,"row":{"id":"m","vision":false}}"""))
    assertEquals(false, session?.row?.reasoningConfigurable)
    assertEquals(false, session?.row?.vision)
  }

  @Test
  fun aRowKeepsWhatThePersonSetApartFromWhatTheServiceSays() {
    val item =
      row(
        """{"id":"m","vision":true,"tools":false,"file":true,"reasoning":true,
          "reasoning_levels":["low","high"],"reasoning_default":"high","reasoning_field":"thinking","reasoning_origin":"manual",
          "overrides":{"vision":true,"tools":false,"reasoning_levels":["low","high"],"reasoning_field":"thinking"},
          "reported":{"vision":false,"tools":null,"reasoning_levels":["low"]}}""",
      )
    assertEquals(mapOf(ModelFact.Vision to true, ModelFact.Tools to false), item.overrides.facts)
    assertEquals(false, item.serviceFact(ModelFact.Vision))
    assertNull(item.serviceFact(ModelFact.Tools))
    assertEquals(true, item.serviceFact(ModelFact.File))
    assertEquals(listOf("low"), item.serviceLevels)
    assertNull(item.serviceField)
    assertEquals("manual", item.reasoningOrigin)
    assertEquals("high", item.reasoningDefault)
  }

  @Test
  fun manualLevelsNeverBecomeAServiceClaim() {
    val manual = row(
      """{"id":"m","reasoning":true,"reasoning_field":"reasoning","reasoning_levels":["on"],
        "overrides":{"reasoning_levels":["on"]},
        "reported":{"reasoning":null,"reasoning_field":null,"reasoning_levels":null}}""",
    )
    assertNull(manual.serviceFact(ModelFact.Reasoning))
    assertNull(manual.serviceField)
    assertTrue(manual.serviceLevels.isEmpty())
    val toggled = row(
      """{"id":"n","reasoning":false,"overrides":{"reasoning":false},
        "reported":{"reasoning":true,"reasoning_field":"thinking","reasoning_levels":["none","on"]}}""",
    )
    assertEquals("thinking", toggled.serviceField)
    assertEquals(listOf("none", "on"), toggled.serviceLevels)
  }

  @Test
  fun aPatchHoldsOnlyTheChangedKeysAndNullReturnsAKeyToAuto() {
    val saved = ModelOverride(mapOf(ModelFact.Vision to true, ModelFact.Tools to false), listOf("low"))
    val next = saved.with(ModelFact.Vision, null).with(ModelFact.Audio, true).copy(reasoningLevels = null)
    assertEquals(json("""{"vision":null,"audio":true,"reasoning_levels":null}"""), saved.patchTo(next))
    assertEquals(json("{}"), saved.patchTo(saved))
    assertEquals(
      json("""{"reasoning_levels":["low","high"],"reasoning_field":"enable_thinking"}"""),
      ModelOverride().patchTo(ModelOverride(emptyMap(), listOf("low", "high"), "enable_thinking")),
    )
  }

  @Test
  fun aLocalChoiceAndItsUndoGiveBackTheServiceRow() {
    val service = row("""{"id":"m","vision":false,"reasoning_levels":["low"],"reasoning_origin":"reported"}""")
    val edited = service.withOverride(ModelOverride(mapOf(ModelFact.Vision to true), listOf("high")))
    assertEquals(true, edited.vision)
    assertEquals(false, edited.serviceFact(ModelFact.Vision))
    assertEquals(listOf("high"), edited.reasoningLevels)
    assertEquals(service, edited.withOverride(ModelOverride()))
  }

  @Test
  fun theLaunchEndpointSharesOnlyTheCompatibleAccountSettings() {
    assertEquals("compatible", overrideSlot(null))
    assertEquals("compatible", overrideSlot(""))
    assertEquals("compatible", overrideSlot("compatible"))
    assertEquals("custom-1", overrideSlot("custom-1"))
  }

  @Test
  fun statusCarriesTheSavedChoicesByProviderAndExactModel() {
    val status =
      parseProviderStatusSnapshot(
        json("""{"connected":true,"overrides":{"custom-1":{"org/m:x":{"audio":true,"vision":null}}}}""") as JsonObject,
      )
    assertEquals(
      ModelOverride(mapOf(ModelFact.Audio to true)),
      status.overrides["custom-1"]?.get("org/m:x"),
    )
    assertTrue(parseProviderStatusSnapshot(json("{}") as JsonObject).overrides.isEmpty())
  }

  @Test
  fun reasoningReadsTheNewKeysAndKeepsAnOlderReplyDistinct() {
    val new =
      checkNotNull(
        parseReasoningState(
          json(
            """{"session_id":"s","model":"m","levels":["none","low"],"supported":true,"effort":"low","override":"default",
              "choices":["default","none","low"],"field":"reasoning_effort","origin":"reported","default":"low",
              "configurable":true,"provider":"custom-1"}""",
          ),
        ),
      )
    assertEquals(listOf("default", "none", "low"), new.choices)
    assertEquals("reported", new.origin)
    assertEquals("low", new.serviceDefault)
    assertEquals("reasoning_effort", new.field)
    assertTrue(new.configurable)
    assertEquals("m" to "custom-1", new.model to new.provider)
    val old = checkNotNull(parseReasoningState(json("""{"levels":["low"],"supported":true}""")))
    assertNull(old.choices)
    assertFalse(old.configurable)
  }

  private fun inputs(vision: String = "{}", other: String = "{}") =
    parseComposerInputs(json("""{"inputs":{"vision":$vision,"video":$other,"audio":$other,"file":$other}}"""))

  private fun file(type: String) = AttachmentItem(id = type, name = "a", mediaType = type)

  @Test
  fun imageNoticesSeparateARefusalFromAServiceRemark() {
    val image = listOf(file("image/png"))
    fun notice(vision: String) = attachmentNotices(image, inputs(vision))
    assertEquals(
      listOf(AttachmentNotice.ImagesRefused),
      notice("""{"value":false,"source":"person","sendable":true}"""),
    )
    assertEquals(
      listOf(AttachmentNotice.ImagesUnsupported),
      notice("""{"value":false,"source":"service","sendable":true}"""),
    )
    assertEquals(
      listOf(AttachmentNotice.ImagesNotSendable),
      notice("""{"value":true,"source":"service","sendable":false}"""),
    )
    assertTrue(notice("""{"value":null,"source":null,"sendable":true}""").isEmpty())
  }

  @Test
  fun otherMediaIsSentOnlyWhenTheModelTakesItAndKepikCanCarryIt() {
    val files = listOf(file("video/mp4"), file("audio/wav"), file("application/pdf"), file("text/plain"))
    val nameOnly =
      listOf(AttachmentNotice.VideoNameOnly, AttachmentNotice.AudioNameOnly, AttachmentNotice.FileNameOnly)
    fun notices(fact: String) = attachmentNotices(files, inputs(other = fact))
    assertTrue(notices("""{"value":true,"source":"person","sendable":true}""").isEmpty())
    assertEquals(nameOnly, notices("""{"value":true,"source":"person","sendable":false}"""))
    assertEquals(nameOnly, notices("""{"value":null,"source":null,"sendable":true}"""))
  }

  @Test
  fun acceptingPdfDoesNotMeanEveryBinaryCanBeEncoded() {
    val accepted = inputs(other = """{"value":true,"source":"service","sendable":true}""")
    val text = listOf(file("application/sql"), file("text/csv"), file("application/json"))
    assertTrue(attachmentNotices(text + file("application/pdf;version=1.5"), accepted).isEmpty())
    val archive = file("application/zip").copy(textPreview = "local preview")
    assertEquals(listOf(AttachmentNotice.FileNameOnly), attachmentNotices(listOf(archive), accepted))
  }

  @Test
  fun anOlderDaemonOrNoAttachmentGivesNoNotice() {
    assertNull(parseComposerInputs(json("""{"vision":true}""")))
    assertTrue(attachmentNotices(listOf(file("video/mp4")), null).isEmpty())
    assertTrue(attachmentNotices(emptyList(), inputs()).isEmpty())
  }
}
