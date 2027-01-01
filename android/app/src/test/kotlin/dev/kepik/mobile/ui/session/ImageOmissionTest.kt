package dev.kepik.mobile.ui.session

import dev.kepik.mobile.data.SessionSnapshot
import dev.kepik.mobile.data.SessionSummary
import dev.kepik.mobile.data.WireEvent
import dev.kepik.mobile.data.parseWireEvent
import kotlinx.serialization.json.Json
import kotlinx.serialization.json.JsonNull
import kotlinx.serialization.json.JsonObject
import kotlinx.serialization.json.JsonPrimitive
import org.junit.Assert.assertEquals
import org.junit.Assert.assertFalse
import org.junit.Assert.assertTrue
import org.junit.Test

class ImageOmissionTest {
  private val reducer = SessionReducer()

  // Use the flat daemon shape so these tests also cover the live and replay parser.
  private fun wire(fields: String): WireEvent =
    checkNotNull(parseWireEvent(Json.parseToJsonElement("""{"session":"s1","turn_id":"t",$fields}""")))

  private fun replay(n: Int, fields: String): WireEvent =
    wire(""""event_id":"e_journal_s1_$n","wire_revision":1,"event_n":$n,"journal_n":$n,$fields""")

  private fun WireEvent.withField(key: String, value: JsonPrimitive?): WireEvent {
    val updated = if (value == null) payload - key else payload + (key to value)
    return checkNotNull(parseWireEvent(JsonObject(updated)))
  }

  private val start = wire(""""event":"turn_start","event_n":10""")
  private val attachment =
    """"attachments":[{"name":"private.png","is_image":true,"media_type":"image/png"}]"""
  private val user =
    wire(""""event":"user","event_n":11,"journal_n":2,"accepted_event_n":2,"text":"",$attachment""")
  private val request =
    """"event":"provider_request","request_id":"r","model":"m","context_window":8192,"omitted_input_media_n":2"""
  private val dispatch = wire("""$request,"event_n":12,"context_n":3""")
  private val retry =
    wire(""""event":"provider_request","request_id":"retry","event_n":13,"context_n":4,"omitted_input_media_n":2""")

  private fun project(vararg events: WireEvent) =
    reducer.applyAll(SessionTranscript(), listOf(start, user, *events))

  private fun assertNoNotice(state: SessionTranscript) {
    assertTrue(state.items.none { it is TranscriptItem.Notice })
  }

  @Test
  fun `live replay and reconnect show one notice for the accepted image and retain context`() {
    val snapshot =
      SessionSnapshot(
        session = SessionSummary("s1", "/work", "Chat", "m", true, 12),
        recoveryRequired = false,
        replay =
          listOf(
            replay(1, """"event":"turn_start""""),
            replay(2, """"event":"user","text":"",$attachment"""),
            replay(3, request),
          ),
        liveTail = emptyList(),
        pendingGates = emptyList(),
        attachedClients = 1,
      )
    val live = project(dispatch)
    val original = project().items.single() as TranscriptItem.User
    assertEquals("private.png", original.attachments.single().name)
    assertEquals(2, live.items.size)
    assertEquals(original, live.items.first())
    val notice = live.items.last() as TranscriptItem.Notice
    assertFalse(notice.error)
    assertEquals(
      sessionLocalized(
        "Some images did not fit. Send fewer at once.",
        "Faute de place, certaines images n’ont pas été transmises. Envoyez-en moins à la fois.",
      ),
      notice.text,
    )
    assertEquals(8192L, live.context?.contextWindow)
    assertFalse(live.reportableError)
    assertEquals(live.items, project(dispatch, retry).items)
    assertEquals(live.items, reducer.applySnapshot(SessionTranscript(), snapshot).items)
    for (before in listOf(SessionTranscript(), project(), live)) {
      val replay = reducer.applySnapshot(before, snapshot.copy(liveTail = listOf(start, user, dispatch)))
      assertEquals(live.items, replay.items)
      assertEquals(live.context, replay.context)
    }
  }

  @Test
  fun `verified leading image counts are precise on live dispatch and replay without changing the user row`() {
    fun checkNotice(omitted: Int, total: Int, en: String, fr: String) {
      val images = (1..total).joinToString(",") { """{"name":"$it.png","is_image":true,"media_type":"image/png"}""" }
      val prompt = """"event":"user","text":"Compare","attachments":[$images]"""
      val accepted = wire("""$prompt,"event_n":11,"accepted_event_n":2""")
      val sent = """$request,"input_image_omission":{"omitted":$omitted,"total":$total}"""
      val live = wire("""$sent,"event_n":12,"context_n":3""")
      val before = reducer.applyAll(SessionTranscript(), listOf(start, accepted))
      val after = reducer.applyAll(before, listOf(live, retry))
      assertEquals(2, after.items.size)
      assertEquals(before.items.single(), after.items.first())
      val original = after.items.first() as TranscriptItem.User
      assertEquals("Compare", original.text)
      assertEquals(total, original.attachments.size)
      val notice = after.items.last() as TranscriptItem.Notice
      assertFalse(notice.error)
      assertEquals(sessionLocalized(en, fr), notice.text)
      val history = listOf(replay(1, """"event":"turn_start""""), replay(2, prompt), replay(3, sent))
      assertEquals(after.items, reducer.applyAll(SessionTranscript(), history).items)
      assertEquals(after.items, reducer.applyAll(after, history).items)
    }

    checkNotice(
      2, 4,
      "The first 2 of 4 images were not sent. Send them separately.",
      "Les 2 premières images sur 4 n’ont pas été envoyées. Envoyez-les séparément.",
    )
    checkNotice(
      1, 1,
      "This image did not fit. Try a model with a larger context window.",
      "Cette image n’a pas tenu dans le contexte. Essayez un modèle avec un contexte plus large.",
    )
    checkNotice(
      1, 4,
      "The first of 4 images was not sent. Send it separately.",
      "La première image sur 4 n’a pas été envoyée. Envoyez-la séparément.",
    )
    checkNotice(
      4, 4,
      "None of the 4 images were sent. Send them separately.",
      "Aucune des 4 images n’a été envoyée. Envoyez-les séparément.",
    )
  }

  @Test
  fun `invalid counts keep the generic notice and cannot replace a missing or stale marker`() {
    fun withDetail(detail: String) = wire("""$request,"event_n":12,"context_n":3,"input_image_omission":$detail""")
    val invalid = listOf(
      "null", "[]", "true", "{}", """{"omitted":1}""",
      """{"omitted":"1","total":1}""", """{"omitted":1,"total":"1"}""",
      """{"omitted":1.0,"total":1}""", """{"omitted":1,"total":1.5}""",
      """{"omitted":-1,"total":1}""", """{"omitted":0,"total":1}""",
      """{"omitted":2,"total":1}""",
    )
    val generic = project(dispatch)
    val later = wire(
      """"event":"provider_request","request_id":"retry","event_n":13,"context_n":4,"omitted_input_media_n":2,"input_image_omission":{"omitted":1,"total":1}"""
    )
    for (detail in invalid) {
      assertEquals(detail, generic.items, project(withDetail(detail), later).items)
    }
    val valid = withDetail("""{"omitted":1,"total":1}""")
    assertNoNotice(project(valid.withField("omitted_input_media_n", null), later))
    assertNoNotice(project(valid.withField("omitted_input_media_n", JsonPrimitive(1)), later))
    assertNoNotice(project(valid.withField("turn_id", JsonPrimitive("stale"))))
  }

  @Test
  fun `queued steering keeps the notice beside the original photo live and on replay`() {
    val correction = """"event":"user","steer":true,"steer_qid":"q","text":"Read the sign.""""
    val steer = wire("""$correction,"event_n":12,"journal_n":3,"accepted_event_n":3""")
    val sent = wire("""$request,"event_n":13,"context_n":4""")
    val later = wire(""""event":"provider_request","request_id":"retry","event_n":14,"context_n":5,"omitted_input_media_n":2""")
    val history =
      listOf(
        replay(1, """"event":"turn_start""""),
        replay(2, """"event":"user","text":"",$attachment"""),
        replay(3, correction),
        replay(4, request),
        replay(5, """"event":"provider_request","request_id":"retry","omitted_input_media_n":2"""),
      )
    val live = project(steer, sent, later)
    assertEquals(3, live.items.size)
    assertEquals(project().items.single(), live.items.first())
    assertEquals("notice:image-omission:s1:2", (live.items[1] as TranscriptItem.Notice).id)
    assertEquals("Read the sign.", (live.items[2] as TranscriptItem.User).text)
    assertEquals(live.items, reducer.applyAll(SessionTranscript(), history).items)
    assertEquals(live.items, reducer.applyAll(live, history).items)
    for (replacement in listOf(
      steer.withField("steer", JsonPrimitive(false)),
      steer.withField("steer_qid", null),
      steer.withField("has_media", JsonPrimitive(true)),
      steer.withField("turn_id", JsonPrimitive("other")),
      steer.withField("session", JsonPrimitive("other")),
    )) {
      assertNoNotice(project(replacement, sent, later))
    }
    assertNoNotice(project(steer, sent.withField("omitted_input_media_n", JsonPrimitive(3)), later))
    assertNoNotice(project(steer, sent.withField("omitted_input_media_n", null), later))
    assertNoNotice(project(steer, sent.withField("context_n", JsonPrimitive(3))))
  }

  @Test
  fun `a reconnect accepts the missed dispatch even when its replay number was a live counter`() {
    val earlier = wire(""""event":"phase","event_n":3,"event_id":"e_s1_3","phase":"starting"""")
    val missed = replay(3, request)
    val state = reducer.applyAll(SessionTranscript(), listOf(earlier, start, user, missed, missed))
    assertEquals(project(dispatch).items, state.items)
    assertEquals(11L, state.lastEventN)
    assertEquals(3L, state.lastJournalN)
  }

  @Test
  fun `a missing or incorrect marker on the first attempt cannot be supplied by a retry`() {
    val markers = listOf(null, JsonNull, JsonPrimitive(1), JsonPrimitive(3), JsonPrimitive(2.5), JsonPrimitive("2"))
    for (marker in markers) {
      assertNoNotice(project(dispatch.withField("omitted_input_media_n", marker), retry))
    }
  }

  @Test
  fun `only the latest accepted image in an open turn can be marked`() {
    val others =
      listOf(
        wire(""""event":"user","journal_n":2,"text":"hello""""),
        wire(""""event":"user","journal_n":2,"attachments":[{"name":"x","is_image":false}]"""),
        wire(""""event":"user","journal_n":2,"attachments":[{"name":"x","media_type":"image/png"}]"""),
        wire(""""event":"user","journal_n":2,"attachments":[{"name":"x","is_image":"true"}]"""),
        wire(""""event":"user","event_n":2,$attachment"""),
        user.withField("turn_id", null),
      )
    for (other in others) {
      assertNoNotice(reducer.applyAll(SessionTranscript(), listOf(start, other, dispatch)))
    }
    val steer = wire(""""event":"user","journal_n":3,"steer":true,"text":"next"""")
    assertNoNotice(project(steer, retry))
    assertNoNotice(project(wire(""""event":"turn_end""""), dispatch))
    val next = wire(""""event":"turn_start","event_n":12""").withField("turn_id", JsonPrimitive("new"))
    assertNoNotice(project(next, retry))
  }

  @Test
  fun `unrelated stale and incomplete requests never mark or consume the current image`() {
    val unrelated =
      listOf(
        dispatch.withField("session", JsonPrimitive("other")),
        dispatch.withField("turn_id", JsonPrimitive("other")),
        dispatch.withField("turn_id", null),
        dispatch.withField("request_id", null),
        dispatch.withField("context_n", null),
        dispatch.withField("context_n", JsonPrimitive(1)),
        dispatch.withField("event_n", JsonPrimitive(9)),
        dispatch.withField("event", JsonPrimitive("provider_done")),
      )
    for (ignored in unrelated) {
      assertNoNotice(project(ignored))
      assertEquals(project(retry).items, project(ignored, retry).items)
    }
  }
}
