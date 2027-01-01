package dev.kepik.mobile.service

import android.Manifest
import android.app.NotificationChannel
import android.app.NotificationManager
import android.app.PendingIntent
import android.content.Context
import android.content.Intent
import android.content.pm.PackageManager
import android.net.Uri
import android.os.Build
import androidx.core.app.NotificationCompat
import androidx.core.app.NotificationManagerCompat
import dev.kepik.mobile.MainActivity
import dev.kepik.mobile.R
import dev.kepik.mobile.data.GateKind
import dev.kepik.mobile.data.PendingGate
import dev.kepik.mobile.ui.session.markdownPlainText
import dev.kepik.mobile.ui.session.sessionLocalized

/** What a conversation has to say while the app is not on screen. */
internal sealed interface Alert {
  data class Finished(val answer: String?) : Alert

  data class Waiting(val gate: PendingGate) : Alert
}

/**
 * Shows the notifications that [SessionAlerts] decides on: a turn that finished, or a request that waits for an answer.
 *
 * They need the running process and its open connection. Without a foreground service Android may stop both at any
 * time in the background, and then nothing is shown until the app is opened again.
 */
object TurnNotifier {
  const val CHANNEL_ID: String = "kepik.turns"
  const val WAITING_CHANNEL_ID: String = "kepik.waiting"
  const val NOTIFICATION_ID: Int = 4101
  const val WAITING_NOTIFICATION_ID: Int = 4103
  const val EXTRA_SESSION_ID: String = "dev.kepik.mobile.extra.SESSION_ID"

  private const val TITLE_MAX = 48
  private const val BODY_MAX = 140
  private val EVENTS = setOf("turn_end", "approve_request", "ask_request")

  /** Also renames the channels that exist: the phone's language may have changed. */
  fun ensureChannels(context: Context) {
    val manager = context.getSystemService(NotificationManager::class.java) ?: return
    manager.createNotificationChannel(
      NotificationChannel(
        CHANNEL_ID,
        context.getString(R.string.notification_finished_channel),
        NotificationManager.IMPORTANCE_DEFAULT,
      ).apply { description = context.getString(R.string.notification_finished_channel_desc) }
    )
    // The work stands still until the user answers.
    manager.createNotificationChannel(
      NotificationChannel(
        WAITING_CHANNEL_ID,
        context.getString(R.string.notification_waiting_channel),
        NotificationManager.IMPORTANCE_HIGH,
      ).apply { description = context.getString(R.string.notification_waiting_channel_desc) }
    )
  }

  /** Only a completed turn or a request, only when the user enabled notifications and the app is not visible. */
  fun shouldNotify(
    notificationsEnabled: Boolean,
    appInForeground: Boolean,
    event: String,
  ): Boolean = notificationsEnabled && !appInForeground && event in EVENTS

  /** The session title when it is short enough, otherwise a neutral line. */
  fun title(sessionTitle: String?, sessionId: String, waiting: Boolean = false): String {
    val trimmed = sessionTitle?.trim().orEmpty()
    if (trimmed.isEmpty() || trimmed == sessionId) {
      return if (waiting) sessionLocalized("Kepik needs your answer", "Kepik attend votre réponse")
      else sessionLocalized("Kepik finished a turn", "Kepik a terminé")
    }
    return if (trimmed.length <= TITLE_MAX) trimmed else trimmed.take(TITLE_MAX - 1) + "…"
  }

  /** The first line of the final answer that has text, without its Markdown marks, bounded. */
  fun body(lastAssistantText: String?): String =
    firstLine(lastAssistantText)
      ?: sessionLocalized("Open Kepik to see the result.", "Ouvrez Kepik pour voir le résultat.")

  /** What the request asks. */
  fun waitingBody(gate: PendingGate): String {
    val line = firstLine(gate.description) ?: firstLine(gate.preview)
    return if (gate.kind == GateKind.Ask) {
      line ?: sessionLocalized("Kepik has a question.", "Kepik a une question.")
    } else if (line == null) {
      sessionLocalized("Kepik asks for your approval.", "Kepik demande votre autorisation.")
    } else {
      sessionLocalized("Approval needed: $line", "Autorisation demandée : $line")
    }
  }

  private fun firstLine(text: String?): String? {
    val line =
      text
        ?.lineSequence()
        ?.map { line -> markdownPlainText(line).lineSequence().firstOrNull { it.isNotBlank() }?.trim().orEmpty() }
        ?.firstOrNull { it.isNotEmpty() }
        ?: return null
    return if (line.length <= BODY_MAX) line else line.take(BODY_MAX - 1) + "…"
  }

  /** One notification per conversation: a new state replaces the old one. */
  internal fun show(context: Context, sessionId: String, sessionTitle: String?, alert: Alert): Boolean {
    if (
      Build.VERSION.SDK_INT >= Build.VERSION_CODES.TIRAMISU &&
        context.checkSelfPermission(Manifest.permission.POST_NOTIFICATIONS) != PackageManager.PERMISSION_GRANTED
    ) return false
    val manager = NotificationManagerCompat.from(context)
    if (!manager.areNotificationsEnabled()) return false
    ensureChannels(context)
    val waiting = alert is Alert.Waiting
    val intent =
      Intent(context, MainActivity::class.java).apply {
        // Without SINGLE_TOP the open activity would be replaced and lose an unsent draft.
        flags =
          Intent.FLAG_ACTIVITY_NEW_TASK or
            Intent.FLAG_ACTIVITY_CLEAR_TOP or
            Intent.FLAG_ACTIVITY_SINGLE_TOP
        // Android ignores extras when matching a pending intent.
        data = Uri.fromParts("kepik", sessionId, null)
        putExtra(EXTRA_SESSION_ID, sessionId)
      }
    val pending =
      PendingIntent.getActivity(
        context,
        0,
        intent,
        PendingIntent.FLAG_IMMUTABLE or PendingIntent.FLAG_UPDATE_CURRENT,
      )
    val text =
      when (alert) {
        is Alert.Finished -> body(alert.answer)
        is Alert.Waiting -> waitingBody(alert.gate)
      }
    val notification =
      NotificationCompat.Builder(context, if (waiting) WAITING_CHANNEL_ID else CHANNEL_ID)
        .setSmallIcon(R.drawable.ic_kepik_notification)
        .setContentTitle(title(sessionTitle, sessionId, waiting))
        .setContentText(text)
        .setStyle(NotificationCompat.BigTextStyle().bigText(text))
        .setContentIntent(pending)
        // A tap opens a request, only the answer settles it.
        .setAutoCancel(!waiting)
        .setPriority(if (waiting) NotificationCompat.PRIORITY_HIGH else NotificationCompat.PRIORITY_DEFAULT)
        .build()
    manager.cancel(sessionId, if (waiting) NOTIFICATION_ID else WAITING_NOTIFICATION_ID)
    return try {
      manager.notify(sessionId, if (waiting) WAITING_NOTIFICATION_ID else NOTIFICATION_ID, notification)
      true
    } catch (_: SecurityException) {
      // Permission may have been revoked since the check.
      false
    }
  }

  /** The request was answered, here or on the PC. */
  fun clearWaiting(context: Context, sessionId: String) {
    NotificationManagerCompat.from(context).cancel(sessionId, WAITING_NOTIFICATION_ID)
  }
}
