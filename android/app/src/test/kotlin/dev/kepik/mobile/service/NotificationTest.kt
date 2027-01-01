package dev.kepik.mobile.service

import android.Manifest
import android.app.Notification
import android.app.NotificationManager
import android.content.Intent
import androidx.test.core.app.ApplicationProvider
import android.app.Application
import dev.kepik.mobile.MainActivity
import dev.kepik.mobile.data.GateKind
import dev.kepik.mobile.data.PendingGate
import org.junit.Assert.assertEquals
import org.junit.Assert.assertFalse
import org.junit.Assert.assertNotEquals
import org.junit.Assert.assertTrue
import org.junit.Before
import org.junit.Test
import org.junit.runner.RunWith
import org.robolectric.RobolectricTestRunner
import org.robolectric.Shadows.shadowOf
import org.robolectric.annotation.Config

/** The notifications as Android receives them. */
@RunWith(RobolectricTestRunner::class)
@Config(sdk = [35], qualifiers = "fr-rFR", application = Application::class)
class NotificationTest {
  private val app = ApplicationProvider.getApplicationContext<Application>()
  private val manager = app.getSystemService(NotificationManager::class.java)

  @Before fun allow() = shadowOf(app).grantPermissions(Manifest.permission.POST_NOTIFICATIONS)

  private fun request(kind: GateKind, text: String) =
    Alert.Waiting(PendingGate("g", "s_1", kind, text, null, emptyList(), false))

  private fun shown() = manager.activeNotifications.associate { it.tag to it.notification }

  private fun Notification.text(key: String) = extras.getCharSequence(key).toString()

  @Test
  fun revokingPermissionPreventsBothKindsOfNotification() {
    shadowOf(app).denyPermissions(Manifest.permission.POST_NOTIFICATIONS)
    assertFalse(TurnNotifier.show(app, "s_1", null, request(GateKind.Ask, "Continuer ?")))
    assertFalse(TurnNotifier.show(app, "s_2", null, Alert.Finished("Fini")))
    assertTrue(shown().isEmpty())
    allow()
    assertTrue(TurnNotifier.show(app, "s_1", null, request(GateKind.Ask, "Continuer ?")))
    assertEquals(setOf("s_1"), shown().keys)
  }

  @Test
  fun eachConversationHasItsOwnNotificationWithoutMarkdown() {
    TurnNotifier.show(app, "s_1", "Relais", Alert.Finished("## Bilan\n\nTout **va** bien."))
    TurnNotifier.show(app, "s_2", null, Alert.Finished("- `cargo test` passe"))
    val shown = shown()
    assertEquals(setOf("s_1", "s_2"), shown.keys)
    assertEquals("Relais", shown.getValue("s_1").text(Notification.EXTRA_TITLE))
    assertEquals("Bilan", shown.getValue("s_1").text(Notification.EXTRA_TEXT))
    assertEquals("Kepik a terminé", shown.getValue("s_2").text(Notification.EXTRA_TITLE))
    assertTrue("cargo test passe" in shown.getValue("s_2").text(Notification.EXTRA_TEXT))
    assertTrue(shown.getValue("s_2").text(Notification.EXTRA_TEXT).none { it == '`' })
  }

  @Test
  fun sessionsWithTheSameHashOpenTheirOwnConversation() {
    val ids = listOf("s_Aa", "s_BB")
    assertEquals(ids.first().hashCode(), ids.last().hashCode())
    for (id in ids) TurnNotifier.show(app, id, null, Alert.Finished("Fini"))
    val notifications = shown()
    for (id in ids) {
      val intent = shadowOf(notifications.getValue(id).contentIntent).savedIntent
      assertEquals(id, intent.getStringExtra(TurnNotifier.EXTRA_SESSION_ID))
    }
  }

  @Test
  fun aRequestOpensItsConversationAndIsRemovedOnlyByTheAnswer() {
    TurnNotifier.show(app, "s_1", "Relais", request(GateKind.Approval, "Lancer les tests"))
    TurnNotifier.show(app, "s_2", "Docs", request(GateKind.Ask, "Quelle **version** ?"))
    val approval = shown().getValue("s_1")
    assertEquals("Relais", approval.text(Notification.EXTRA_TITLE))
    assertEquals("Autorisation demandée : Lancer les tests", approval.text(Notification.EXTRA_TEXT))
    assertEquals("Quelle version ?", shown().getValue("s_2").text(Notification.EXTRA_TEXT))
    assertEquals(TurnNotifier.WAITING_CHANNEL_ID, approval.channelId)
    assertEquals(NotificationManager.IMPORTANCE_HIGH, manager.getNotificationChannel(approval.channelId).importance)
    assertEquals(0, approval.flags and Notification.FLAG_AUTO_CANCEL)

    val intents = shown().mapValues { shadowOf(it.value.contentIntent).savedIntent }
    assertEquals("s_1", intents.getValue("s_1").getStringExtra(TurnNotifier.EXTRA_SESSION_ID))
    assertEquals("s_2", intents.getValue("s_2").getStringExtra(TurnNotifier.EXTRA_SESSION_ID))
    assertEquals(MainActivity::class.java.name, intents.getValue("s_1").component?.className)
    // The open activity gets the tap, so an unsent draft stays.
    assertNotEquals(0, intents.getValue("s_1").flags and Intent.FLAG_ACTIVITY_SINGLE_TOP)

    TurnNotifier.clearWaiting(app, "s_1")
    assertEquals(setOf("s_2"), shown().keys)
  }

  @Test
  fun aFinishedTurnReplacesTheRequestOfTheSameConversation() {
    TurnNotifier.show(app, "s_1", "Relais", request(GateKind.Ask, "Laquelle ?"))
    TurnNotifier.show(app, "s_1", "Relais", Alert.Finished("Fini"))
    assertEquals(listOf("Fini"), manager.activeNotifications.map { it.notification.text(Notification.EXTRA_TEXT) })
    // A settled request must not take the result away.
    TurnNotifier.clearWaiting(app, "s_1")
    assertEquals(1, manager.activeNotifications.size)
  }

  @Test
  fun requestsNotifyUnderTheSameConditionsAsAFinishedTurn() {
    for (event in listOf("approve_request", "ask_request")) {
      assertTrue(TurnNotifier.shouldNotify(true, appInForeground = false, event = event))
      assertEquals(false, TurnNotifier.shouldNotify(true, appInForeground = true, event = event))
      assertEquals(false, TurnNotifier.shouldNotify(false, appInForeground = false, event = event))
    }
  }
}
