package dev.kepik.mobile.service

import dev.kepik.mobile.data.GateKind
import dev.kepik.mobile.data.PendingGate
import dev.kepik.mobile.data.SessionSnapshot
import dev.kepik.mobile.data.SessionSummary
import dev.kepik.mobile.data.WireEvent
import dev.kepik.mobile.data.WireJson
import dev.kepik.mobile.data.parseWireEvent
import kotlinx.coroutines.CompletableDeferred
import kotlinx.coroutines.ExperimentalCoroutinesApi
import kotlinx.coroutines.test.TestScope
import kotlinx.coroutines.test.runCurrent
import kotlinx.coroutines.test.runTest
import org.junit.Assert.assertEquals
import org.junit.Test

@OptIn(ExperimentalCoroutinesApi::class)
class SessionAlertsTest {
  /** What the notification area holds: conversation to title and text. */
  private val area = linkedMapOf<String, String>()
  private var allowed = true
  private var permission = true
  private var title: suspend (String) -> String? = { "Relay" }

  private fun TestScope.alerts() =
    SessionAlerts(
      scope = this,
      allowed = { allowed },
      title = { title(it) },
      show = post@{ id, name, alert ->
        if (!permission) return@post false
        area[id] =
          "$name: " +
            when (alert) {
              is Alert.Finished -> "finished ${alert.answer}"
              is Alert.Waiting -> "${alert.gate.kind} ${alert.gate.description}"
            }
        true
      },
      clearWaiting = { id -> if (area[id]?.contains("finished") == false) area.remove(id) },
    )

  private fun event(session: String, fields: String): WireEvent =
    checkNotNull(parseWireEvent(WireJson.parseToJsonElement("""{"session":"$session","turn_id":"t",$fields}""")))

  private fun approve(id: String, text: String) = """"event":"approve_request","approval_id":"$id","description":"$text""""

  private fun snapshot(vararg gates: PendingGate) =
    SessionSnapshot(
      session = SessionSummary("a", "/work", "From snapshot", "m", true, 4),
      recoveryRequired = false,
      replay = emptyList(),
      liveTail = emptyList(),
      pendingGates = gates.toList(),
      attachedClients = 1,
    )

  private fun gate(id: String, text: String) = PendingGate(id, "a", GateKind.Ask, text, null, emptyList(), false)

  @Test
  fun aRequestNamesItsConversationAndGoesAwayWithTheAnswer() = runTest {
    val alerts = alerts()
    alerts.onEvent(event("a", approve("g1", "Run tests")))
    alerts.onEvent(event("b", """"event":"ask_request","ask_id":"q1","question":"Which one?""""))
    runCurrent()
    assertEquals(mapOf("a" to "Relay: Approval Run tests", "b" to "Relay: Ask Which one?"), area)
    alerts.onEvent(event("a", """"event":"approve_response","approval_id":"g1","decision":"approve""""))
    assertEquals(setOf("b"), area.keys)
  }

  @Test
  fun theNextRequestTakesThePlaceOfAnAnsweredOne() = runTest {
    val alerts = alerts()
    alerts.onEvent(event("a", approve("g1", "First")))
    alerts.onEvent(event("a", approve("g2", "Second")))
    runCurrent()
    assertEquals("Relay: Approval First", area["a"])
    alerts.onEvent(event("a", """"event":"approve_response","approval_id":"g1""""))
    runCurrent()
    assertEquals("Relay: Approval Second", area["a"])
  }

  @Test
  fun returningToTheAppDuringLookupSuppressesTheNotification() = runTest {
    val lookup = CompletableDeferred<String?>()
    title = { lookup.await() }
    val alerts = alerts()
    alerts.onEvent(event("a", """"event":"assistant","text":"Done""""))
    alerts.onEvent(event("a", """"event":"turn_end""""))
    runCurrent()
    allowed = false
    lookup.complete("Relay")
    runCurrent()
    assertEquals(emptyMap<String, String>(), area)
  }

  @Test
  fun completedJobsDoNotKeepAnswersInTheApp() = runTest {
    val alerts = alerts()
    alerts.onEvent(event("a", """"event":"assistant","text":"Done""""))
    alerts.onEvent(event("a", """"event":"turn_end""""))
    runCurrent()
    assertEquals("Relay: finished Done", area["a"])
    val field = SessionAlerts::class.java.getDeclaredField("jobs").apply { isAccessible = true }
    assertEquals(0, (field.get(alerts) as Map<*, *>).size)
  }

  @Test
  fun aRequestThatAndroidBlockedCanStillBeShownAfterPermissionReturns() = runTest {
    val alerts = alerts()
    val pending = snapshot(gate("g1", "Continue?"))
    permission = false
    alerts.onSnapshot(pending)
    runCurrent()
    assertEquals(emptyMap<String, String>(), area)
    permission = true
    alerts.onSnapshot(pending)
    runCurrent()
    assertEquals("Relay: Ask Continue?", area["a"])
  }

  @Test
  fun anAnsweredRequestGoesAwayEvenIfTheNextOneIsSilent() = runTest {
    val alerts = alerts()
    alerts.onSnapshot(snapshot(gate("g1", "First"), gate("g2", "Second")))
    runCurrent()
    assertEquals("Relay: Ask First", area["a"])
    allowed = false
    alerts.onSnapshot(snapshot(gate("g2", "Second")))
    runCurrent()
    assertEquals(emptyMap<String, String>(), area)
    allowed = true
    alerts.onSnapshot(snapshot(gate("g2", "Second")))
    runCurrent()
    assertEquals("Relay: Ask Second", area["a"])
  }

  @Test
  fun anAnswerDuringTheTitleLookupShowsNothing() = runTest {
    val lookup = CompletableDeferred<String?>()
    title = { lookup.await() }
    val alerts = alerts()
    alerts.onEvent(event("a", approve("g1", "Run")))
    runCurrent()
    alerts.onEvent(event("a", """"event":"approve_response","approval_id":"g1""""))
    lookup.complete("Relay")
    runCurrent()
    assertEquals(emptyMap<String, String>(), area)
  }

  @Test
  fun aNewConnectionBringsMissedRequestsAndRemovesSettledOnes() = runTest {
    title = { error("not connected") }
    val alerts = alerts()
    alerts.onSnapshot(snapshot(gate("q1", "Which one?")))
    runCurrent()
    assertEquals("From snapshot: Ask Which one?", area["a"])
    alerts.onSnapshot(snapshot())
    assertEquals(emptyMap<String, String>(), area)
  }

  @Test
  fun aFinishedTurnShowsItsOwnAnswerEvenWhenTheConnectionComesBack() = runTest {
    val alerts = alerts()
    alerts.onEvent(event("a", """"event":"assistant","text":"Old""""))
    alerts.onEvent(event("a", """"event":"turn_start""""))
    alerts.onEvent(event("a", approve("g1", "Run")))
    runCurrent()
    alerts.onEvent(event("a", """"event":"turn_end","stop_reason":"done""""))
    alerts.onSnapshot(snapshot())
    runCurrent()
    assertEquals("Relay: finished null", area["a"])
  }

  @Test
  fun nothingIsShownWhileTheAppIsOnScreen() = runTest {
    allowed = false
    val alerts = alerts()
    alerts.onEvent(event("a", approve("g1", "Run")))
    alerts.onEvent(event("b", """"event":"turn_end""""))
    runCurrent()
    assertEquals(emptyMap<String, String>(), area)
  }
}
