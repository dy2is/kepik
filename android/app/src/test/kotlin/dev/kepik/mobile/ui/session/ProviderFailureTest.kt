package dev.kepik.mobile.ui.session

import dev.kepik.mobile.data.WireEvent
import dev.kepik.mobile.data.WireJson
import dev.kepik.mobile.data.parseSessionSnapshot
import dev.kepik.mobile.data.parseWireEvent
import java.util.Locale
import kotlinx.serialization.json.jsonObject
import org.junit.After
import org.junit.Assert.assertEquals
import org.junit.Assert.assertFalse
import org.junit.Assert.assertNull
import org.junit.Assert.assertTrue
import org.junit.Test

/** The words for a service that is slow, busy or refuses, and the time they stay on screen. */
class ProviderFailureTest {
  private val reducer = SessionReducer()
  private val locale = Locale.getDefault()
  private var n = 0L

  @After fun restore() = Locale.setDefault(locale)

  private fun event(fields: String, turn: String = "t"): WireEvent {
    n++
    return checkNotNull(parseWireEvent(WireJson.parseToJsonElement("""{"session":"s","turn_id":"$turn","event_n":$n,$fields}""")))
  }

  private fun running() = reducer.apply(SessionTranscript(), event(""""event":"turn_start""""))

  private fun retry(fields: String, turn: String = "t") = event(""""event":"provider_retry",$fields""", turn)

  private fun words(fields: String) = reducer.apply(running(), retry(fields)).providerRetry?.label()

  private val busy = """"status":503,"class":"server","attempt":1,"delay_ms":4000"""

  @Test
  fun everyWaitHasItsOwnWords() {
    fun all() =
      listOf("server", "rate_limit", "transport", "timeout", "a_new_one")
        .map { words(""""status":524,"class":"$it","attempt":1,"delay_ms":4000""") }
    assertEquals(
      listOf(
        "Service busy, trying again in 4 s",
        "Too many requests, trying again in 4 s",
        "No connection, trying again in 4 s",
        "The service is slow to answer, trying again in 4 s",
        "Service busy, trying again in 4 s",
      ),
      all(),
    )
    Locale.setDefault(Locale.FRANCE)
    assertEquals(
      listOf(
        "Service surchargé, nouvel essai dans 4 s",
        "Trop de demandes, nouvel essai dans 4 s",
        "Connexion coupée, nouvel essai dans 4 s",
        "Le service tarde à répondre, nouvel essai dans 4 s",
        "Service surchargé, nouvel essai dans 4 s",
      ),
      all(),
    )
    assertEquals(
      "Service surchargé, nouvel essai dans 5 s (essai 3)",
      words(""""class":"server","attempt":3,"delay_ms":4001"""),
    )
  }

  @Test
  fun olderFramesWithoutAClassStillMakeSense() {
    assertEquals(
      "The service is slow to answer, trying again in 16 s (attempt 9)",
      words(""""status":524,"attempt":9,"delay_ms":16000"""),
    )
    assertEquals("Service busy, trying again in 1 s", words(""""status":503,"attempt":1,"delay_ms":1000"""))
    assertEquals("No connection, trying again in 1 s", words(""""class":"transport","attempt":1,"delay_ms":1000"""))
    assertNull(words(""""class":"transport","attempt":1,"delay_ms":999"""))
    assertNull(words(""""status":503"""))
  }

  @Test
  fun activeRetryIsLiveStateForTheOpenTurnOnly() {
    val note = "The service is slow to answer. Kepik will retry automatically. You can stop at any time."
    val snapshot = parseSessionSnapshot(WireJson.parseToJsonElement("""
      {
        "session":{"session_id":"s","running":true,"last_event_n":3},
        "active_retry":{"turn_id":"t","class":"timeout","attempt":3,"delay_ms":2400},
        "replay":[
          {"session":"s","turn_id":"t","event":"turn_start","journal_n":1},
          {"session":"s","event":"note","journal_n":2,"text":"$note"},
          {"session":"s","event":"retry","journal_n":3,"attempt":1,"delay_ms":9000}
        ]
      }
    """).jsonObject)
    val resumed = reducer.applySnapshot(SessionTranscript(), snapshot)
    assertEquals("The service is slow to answer, trying again in 3 s (attempt 3)", resumed.providerRetry?.label())
    assertEquals(3L, resumed.lastJournalN)
    assertEquals("You can stop automatic retries at any time.", (resumed.items.single() as TranscriptItem.Notice).text)
    val overlap = reducer.apply(resumed, event(""""event":"note","text":"$note""""))
    assertEquals(1, overlap.items.size)
    assertEquals(resumed.providerRetry, overlap.providerRetry)
    assertNull(reducer.applySnapshot(resumed, snapshot.copy(activeRetry = null)).providerRetry)
    assertNull(reducer.applySnapshot(SessionTranscript(), snapshot.copy(session = snapshot.session.copy(running = false))).providerRetry)
    val other = WireJson.parseToJsonElement("""{"turn_id":"old","attempt":1,"delay_ms":4000}""").jsonObject
    assertNull(reducer.applySnapshot(SessionTranscript(), snapshot.copy(activeRetry = other)).providerRetry)
    val ended = snapshot.replay + event(""""event":"turn_end","journal_n":4,"stop_reason":"done"""")
    assertNull(reducer.applySnapshot(SessionTranscript(), snapshot.copy(replay = ended)).providerRetry)
  }

  @Test
  fun retryNotesComplementTheCountdownAndExplainTheWaitOnReplay() {
    Locale.setDefault(Locale.FRANCE)
    for (text in listOf(
      "The provider timed out (HTTP 524). Kepik will retry automatically. You can stop at any time.",
      "The service is slow to answer. Kepik will retry automatically. You can stop at any time.",
    )) {
      val start = running()
      val note = reducer.apply(start, event(""""event":"note","text":"$text""""))
      val waiting = reducer.apply(note, retry(""""status":524,"attempt":1,"delay_ms":1000"""))
      assertEquals("Le service tarde à répondre, nouvel essai dans 1 s", waiting.providerRetry?.label())
      val replay = event(""""event":"note","journal_n":17,"text":"$text"""")
      val live = reducer.apply(waiting, replay).items.single() as TranscriptItem.Notice
      assertEquals("Vous pouvez arrêter les essais automatiques à tout moment.", live.text)
      val history = reducer.apply(start, replay).items.single() as TranscriptItem.Notice
      assertEquals("Le service tardait à répondre. Kepik a prévu un nouvel essai.", history.text)
      val resumed = reducer.apply(waiting, event(""""event":"provider_request","request_id":"r2","context_n":2"""))
      assertEquals(history.text, (resumed.items.single() as TranscriptItem.Notice).text)
      val again = reducer.apply(resumed, retry(""""status":524,"attempt":2,"delay_ms":2000"""))
      assertEquals(live.text, (again.items.single() as TranscriptItem.Notice).text)
      val ended = reducer.apply(again, event(""""event":"turn_end","stop_reason":"done""""))
      assertEquals(history.text, (ended.items.single() as TranscriptItem.Notice).text)
    }
  }

  @Test
  fun aRefusedModelIsNotExplainedAsABadKey() {
    val payload = WireJson.parseToJsonElement("""{"http_status":403,"provider_code":"model_not_found"}""").jsonObject
    val words = errorWords(payload, "provider HTTP 403: private")
    assertEquals("HTTP 403", words.detail)
    assertEquals(errorWords(WireJson.parseToJsonElement("""{"http_status":404}""").jsonObject, null).text, words.text)
  }

  @Test
  fun aStreamFailureHasOneFinalExplanationLiveAndOnReplay() {
    val start = event(""""event":"turn_start"""")
    val attempt = event(""""event":"provider_request","request_id":"r1","context_n":2""")
    val transient = event(""""event":"error","terminal":false,"message":"blocked"""")
    val failure = event(""""event":"error","terminal":true,"message":"blocked","classification":"server","stage":"stream"""")
    val end = event(""""event":"turn_end","stop_reason":"error"""")
    val live = listOf(start, attempt, transient, failure, end).fold(SessionTranscript(), reducer::apply)
    val replay = listOf(start, attempt, failure, end).mapIndexed { i, frame ->
      frame.copy(journalN = i + 1L)
    }.fold(SessionTranscript(), reducer::apply)
    val row = live.items.single() as TranscriptItem.Notice
    assertTrue(live.reportableError && row.error)
    assertEquals(down, row.text)
    assertEquals((replay.items.single() as TranscriptItem.Notice).text, row.text)
  }

  @Test
  fun aSuccessfulRetryLeavesNoStreamErrorWithOrWithoutACountdown() {
    for (countdown in listOf(false, true)) {
      val attempt = reducer.apply(running(), event(""""event":"provider_request","request_id":"r1","context_n":2"""))
      val failed = reducer.apply(attempt, event(""""event":"error","terminal":false,"message":"blocked""""))
      val ready = if (countdown) reducer.apply(failed, retry(busy)) else failed
      if (countdown) assertTrue(ready.items.isEmpty())
      val resumed = reducer.apply(ready, event(""""event":"provider_request","request_id":"r2","context_n":3"""))
      val answer = reducer.apply(resumed, event(""""event":"text","text":"Done""""))
      val end = reducer.apply(answer, event(""""event":"turn_end","stop_reason":"done""""))
      assertEquals("Done", (end.items.single() as TranscriptItem.Assistant).text)
      assertFalse(end.reportableError)
    }
  }

  @Test
  fun theWaitEndsWithTheNextRequestAndNotWithTheErrorThatCausedIt() {
    val waiting = reducer.apply(running(), retry(busy))
    assertEquals(4L, waiting.providerRetry?.seconds)
    val explained = reducer.apply(waiting, event(""""event":"error","terminal":false,"text":"busy""""))
    assertEquals(waiting.providerRetry, explained.providerRetry)
    for (end in listOf(
      """"event":"provider_request","request_id":"r2","context_n":2""",
      """"event":"text","text":"Hi"""",
      """"event":"error","terminal":true,"text":"busy"""",
      """"event":"turn_end","stop_reason":"cancelled"""",
      """"event":"turn_start"""",
    )) assertNull(end, reducer.apply(waiting, event(end)).providerRetry)
  }

  @Test
  fun aWaitOfAnotherTurnIsIgnored() {
    assertNull(reducer.apply(running(), retry(busy, turn = "old")).providerRetry)
    val ended = reducer.apply(running(), event(""""event":"turn_end","stop_reason":"done""""))
    assertNull(reducer.apply(ended, retry(busy)).providerRetry)
  }

  @Test
  fun aStaleRetryCannotStealTheTurnFromItsFinalAnswer() {
    val state = running()
    val stale = retry(busy, turn = "old")
    assertEquals(state, reducer.apply(state, stale))
    assertEquals(state, reducer.apply(state, stale.copy(session = "other", turnId = "t")))
    val answer = event(""""event":"assistant_committed","text":"Done"""")
    assertEquals("Done", (reducer.apply(state, answer).items.single() as TranscriptItem.Assistant).text)
  }

  @Test
  fun aLateRequestOrCompletionDoesNotCancelTheWait() {
    val attempt = """"request_id":"r1","context_n":2"""
    val started = reducer.apply(running(), event(""""event":"provider_request",$attempt"""))
    val waiting = reducer.apply(started, retry(busy))
    for (kind in listOf("provider_request", "provider_done")) {
      val late = event(""""event":"$kind",$attempt""")
      assertEquals(4L, reducer.apply(waiting, late).providerRetry?.seconds)
    }
  }

  @Test
  fun aTransientJsonErrorIsOnlyDetailAndDoesNotAskForAnotherMessage() {
    Locale.setDefault(Locale.FRANCE)
    val started = running()
    val error = event(""""event":"error","terminal":false,"message":"{\"error\":\"busy\"}"""")
    val state = reducer.apply(started, error)
    val row = state.items.single() as TranscriptItem.Notice
    assertEquals("Le service a renvoyé une erreur.", row.text)
    assertEquals("""{"error":"busy"}""", row.detail)
    assertFalse(row.error)
    assertTrue(state.running)
    assertEquals(4L, reducer.apply(state, retry(busy)).providerRetry?.seconds)
  }

  private fun notice(fields: String): TranscriptItem.Notice =
    reducer.apply(running(), event(""""event":"error","terminal":true,$fields""")).items.single() as TranscriptItem.Notice

  private val denied = "The service denied access. Check the active account and its permissions."
  private val missing = "This model is unavailable for the active account. Check the selected model."
  private val limited = "Too many requests. Wait a little before continuing here."
  private val down = "The service is temporarily unavailable. Continue here in a moment."
  private val generic = "The service returned an error. Continue here to try again."

  @Test
  fun aCodeOrAStatusPicksTheSentence() {
    val raw = """"text":"raw words""""
    val cases =
      listOf(
        """"provider_code":"invalid_api_key"""" to denied,
        """"provider_code":"model_not_found"""" to missing,
        """"provider_code":"rate_limit_exceeded"""" to limited,
        """"provider_code":"server_error"""" to down,
        """"provider_code":"insufficient_quota"""" to "Usage limit reached. Check the active account's usage before continuing.",
        """"provider_code":"brand_new"""" to generic,
        """"provider_code":"brand_new","http_status":404""" to missing,
        """"http_status":403""" to denied,
        """"http_status":503""" to down,
        """"http_status":422""" to "The service rejected this request. Check the model and its options.",
        """"classification":"rate_limit"""" to limited,
        """"classification":"transport"""" to
          "Kepik lost its connection to the service. Check your connection, then continue here.",
        """"classification":"stall"""" to "The service stopped answering. Continue here to try again.",
        """"stage":"setup","classification":"unknown"""" to generic,
      )
    for ((fields, sentence) in cases) {
      val shown = notice("$fields,$raw")
      assertEquals(fields, sentence, shown.text)
      assertTrue(fields, shown.error)
      val detail = checkNotNull(shown.detail)
      if (sentence == denied) assertFalse(fields, detail.contains("raw words"))
      else assertTrue(fields, detail.endsWith("raw words"))
    }
    assertEquals("insufficient_quota: raw words", notice(""""provider_code":"insufficient_quota",$raw""").detail)
  }

  @Test
  fun accessRefusalsNeverRepeatTheServiceEcho() {
    val cases = listOf(
      """"text":"provider stream failed: provider HTTP 401: ECHO"""" to "HTTP 401",
      """"message":"ECHO","provider_code":"invalid_api_key"""" to "invalid_api_key",
      """"message":"ECHO","http_status":403,"provider_code":"insufficient_quota"""" to "HTTP 403",
      """"message":"ECHO","http_status":500,"error":{"code":"authentication_error"}""" to "HTTP 500 · authentication_error",
      """"text":"[{\"code\":500},{\"error\":{\"status\":\"403\",\"type\":\"permission_error\",\"message\":\"ECHO\"}}]"""" to "HTTP 403 · permission_error",
    )
    for ((fields, expected) in cases) {
      val row = notice(fields)
      assertEquals(denied, row.text)
      assertEquals(expected, row.detail)
    }
  }

  @Test
  fun olderRowsAreReadFromTheirExactFormat() {
    val cases =
      listOf(
        "provider stream could not start: provider HTTP 503 Service Unavailable" to generic,
        "provider stream could not start after 3 retries: provider HTTP 503: upstream" to down,
        "provider stream could not start: provider HTTP 401 (request r_1): no" to denied,
        "Responses HTTP 429" to limited,
        """provider HTTP 400: {\"error\":{\"code\":\"context_length_exceeded\"}}""" to
          "The model's context is full. Shorten the input or choose a model with a larger context.",
        "provider stream failed: provider transport error: reset" to
          "Kepik lost its connection to the service. Check your connection, then continue here.",
        "the file mentions HTTP 503 somewhere" to generic,
      )
    for ((raw, sentence) in cases) assertEquals(raw, sentence, notice(""""text":"$raw"""").text)
  }

  @Test
  fun theRawTextIsNeverTheSentenceAndStaysShort() {
    val shown = notice(""""text":"${"x".repeat(5_000)}"""")
    assertEquals(generic, shown.text)
    assertEquals(401, shown.detail?.length)
    assertEquals("Kepik ran into an error.", notice(""""stage":"journal","classification":"journal","text":"disk full"""").text)
    assertEquals(
      "Could not prepare conversation history",
      notice(""""stage":"context_spine","classification":"engine","text":"bad row"""").text,
    )
    assertNull(notice(""""stage":"journal","classification":"journal"""").detail)
  }

  @Test
  fun engineNotesAreInFrenchAndShowNoHttpNumber() {
    Locale.setDefault(Locale.FRANCE)
    fun note(text: String) =
      (reducer.apply(running(), event(""""event":"note","text":"$text"""")).items.single() as TranscriptItem.Notice).text
    assertEquals(
      "Le compte n° 1 a atteint sa limite d’utilisation. Kepik continue avec le compte n° 2, chez le même fournisseur et avec le même modèle.",
      note("Account #1 reached its usage limit. Switched to account #2 on the same provider and model."),
    )
    assertFalse("524" in note("The provider timed out (HTTP 524). Kepik will retry automatically. You can stop at any time."))
    assertEquals("Une note du modèle", note("Une note du modèle"))
  }
}
