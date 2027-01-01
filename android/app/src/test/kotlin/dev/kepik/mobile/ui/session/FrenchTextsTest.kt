package dev.kepik.mobile.ui.session

import dev.kepik.mobile.R
import dev.kepik.mobile.data.KepikClient
import dev.kepik.mobile.data.KepikException
import dev.kepik.mobile.data.SessionSummary
import dev.kepik.mobile.data.WireJson
import dev.kepik.mobile.data.parseServerFrame
import dev.kepik.mobile.data.parseWireEvent
import dev.kepik.mobile.ui.sessions.daemonVersionLabel
import dev.kepik.mobile.ui.sessions.filterSessions
import dev.kepik.mobile.ui.sessions.resolvePcTheme
import dev.kepik.mobile.ui.sessions.sessionDisplayTitle
import dev.kepik.mobile.ui.sessions.sessionSecondaryLine
import dev.kepik.mobile.ui.sessions.unreachableDaemon
import dev.kepik.mobile.ui.sessions.validateServerUrl
import java.util.Locale
import kotlinx.coroutines.CoroutineScope
import kotlinx.coroutines.Job
import kotlinx.coroutines.test.runTest
import org.junit.After
import org.junit.Assert.assertEquals
import org.junit.Assert.assertFalse
import org.junit.Before
import org.junit.Test
import org.junit.runner.RunWith
import org.robolectric.RobolectricTestRunner
import org.robolectric.RuntimeEnvironment
import org.robolectric.annotation.Config

/** Texts that code builds, seen on a French phone. */
@RunWith(RobolectricTestRunner::class)
@Config(sdk = [35], qualifiers = "fr-rFR")
class FrenchTextsTest {
  private val locale = Locale.getDefault()
  private val reducer = SessionReducer(maxToolOutput = 4)

  @Before fun french() = Locale.setDefault(Locale.FRANCE)

  @After fun restore() = Locale.setDefault(locale)

  private fun notices(vararg frames: String): List<String> =
    reducer
      .applyAll(
        SessionTranscript(),
        frames.mapIndexed { n, fields ->
          checkNotNull(parseWireEvent(WireJson.parseToJsonElement("""{"session":"s","turn_id":"t","event_n":${n + 1},$fields}""")))
        },
      )
      .items
      .filterIsInstance<TranscriptItem.Notice>()
      .map { it.text }

  @Test
  fun conversationNoticesAreFrenchAndShowNoInternalNumber() {
    val shown =
      notices(
        """"event":"compact","upto_n":120""",
        """"event":"tool","call_id":"call_9","tool":"exec","arguments":{"cmd":"ls"}""",
        """"event":"result","call_id":"call_9","tool":"exec","status":"succeeded","text":"12345678"""",
        """"event":"result","call_id":"call_7","tool":"exec","status":"succeeded"""",
        """"event":"tool","tool":"exec"""",
        """"event":"result","tool":"exec"""",
        """"event":"approve_response"""",
        """"event":"resync_required"""",
        """"event":"subagent_message","text":"Bonjour"""",
      )
    assertEquals(
      listOf(
        "Contexte compacté.",
        "Sortie d’outil réduite à 4 caractères.",
        "Résultat d’outil sans appel correspondant.",
        "Un appel d’outil n’a pas pu être lu.",
        "Un résultat d’outil n’a pas pu être lu.",
        "Une réponse à une demande n’a pas pu être lue.",
        "Des messages en direct ont été perdus. Reconnectez-vous pour les recharger.",
        "sous-agent → agent principal: Bonjour",
      ),
      shown,
    )
  }

  @Test
  fun anUntitledConversationIsFrenchAndKeepsItsProject() {
    val session = SessionSummary("s_abcdef1234567890", "/work/relay", "s_abcdef1234567890", "", false, 1)
    assertEquals("Conversation sans titre", sessionDisplayTitle(session))
    assertEquals("relay · modèle inconnu · #abcdef", sessionSecondaryLine(session))
    assertEquals(listOf(session), filterSessions(listOf(session), "sans titre"))
  }

  @Test
  fun connectionAndSettingsTextsAreFrench() = runTest {
    assertEquals("Saisissez l’adresse du démon.", validateServerUrl(""))
    assertEquals("Impossible de joindre le démon (timeout).", unreachableDaemon("timeout"))
    assertEquals("Impossible de joindre le démon.", unreachableDaemon(null))
    assertEquals("Version indisponible", daemonVersionLabel(null))
    assertEquals("Thème du PC indisponible, Lagoon est utilisé", resolvePcTheme(null, "invalid").note)
    assertEquals("Le démon a refusé la demande", parseServerFrame("""{"req_id":"1","error":{"code":"x"}}""").error?.message)
    val large = parseServerFrame("""{"req_id":"1","error":{"code":"reply_too_large","message":"This conversation is too large to open in full."}}""")
    assertEquals("Cette conversation est trop longue pour être ouverte en entier.", large.error?.message)
    val offline = KepikClient(scope = CoroutineScope(Job()))
    val failure = runCatching { offline.ping() }.exceptionOrNull() as KepikException
    assertEquals("Non connecté au démon Kepik", failure.message)
  }

  @Test
  fun resourcesUseOneFrenchWordForProvider() {
    val resources = RuntimeEnvironment.getApplication().resources
    val texts = R.string::class.java.fields.map { it.name to resources.getString(it.getInt(null)) }
    // The name of a variable on the PC keeps its spelling.
    val left = texts.filter { (_, text) -> Regex("provider", RegexOption.IGNORE_CASE).containsMatchIn(text.replace("KEPIK_MOBILE_PROVIDERS", "")) }
    assertEquals(emptyList<Pair<String, String>>(), left)
    assertEquals("Reconnexion", resources.getString(R.string.connection_reconnecting))
    assertFalse(resources.getString(R.string.notification_waiting_channel).isBlank())
  }
}
