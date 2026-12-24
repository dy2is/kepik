package dev.kepik.mobile.service

import android.app.NotificationChannel
import android.app.NotificationManager
import android.app.PendingIntent
import android.content.Context
import android.content.Intent
import android.os.Build
import androidx.core.app.NotificationCompat
import androidx.core.app.NotificationManagerCompat
import dev.kepik.mobile.MainActivity
import dev.kepik.mobile.R

/**
 * Completion notifications for turns that finish while the app is not in the foreground.
 *
 * The notifier is deliberately small: the app owns the socket, this only turns one event into
 * one notification. A foreground service is the next step if background delivery must survive
 * process death; today the notification arrives while the process is alive.
 */
object TurnNotifier {
  const val CHANNEL_ID: String = "kepik.turns"
  const val NOTIFICATION_ID: Int = 4101
  const val EXTRA_SESSION_ID: String = "dev.kepik.mobile.extra.SESSION_ID"

  private const val CHANNEL_NAME = "Turn finished"
  private const val TITLE_MAX = 48
  private const val BODY_MAX = 140

  fun ensureChannel(context: Context) {
    if (Build.VERSION.SDK_INT < Build.VERSION_CODES.O) return
    val manager = context.getSystemService(NotificationManager::class.java) ?: return
    if (manager.getNotificationChannel(CHANNEL_ID) != null) return
    manager.createNotificationChannel(
      NotificationChannel(CHANNEL_ID, CHANNEL_NAME, NotificationManager.IMPORTANCE_DEFAULT).apply {
        description = "Kepik finished a turn on your PC."
        setShowBadge(true)
      }
    )
  }

  /** Only a completed turn, only when the user enabled notifications and the app is not visible. */
  fun shouldNotify(
    notificationsEnabled: Boolean,
    appInForeground: Boolean,
    event: String,
  ): Boolean = notificationsEnabled && !appInForeground && event == "turn_end"

  /** The session title when it is short enough, otherwise a neutral line. */
  fun title(sessionTitle: String?, sessionId: String): String {
    val trimmed = sessionTitle?.trim().orEmpty()
    if (trimmed.isEmpty() || trimmed == sessionId) return "Kepik finished a turn"
    return if (trimmed.length <= TITLE_MAX) trimmed else trimmed.take(TITLE_MAX - 1) + "…"
  }

  /** The first non-blank line of the final answer, bounded. */
  fun body(lastAssistantText: String?): String {
    val line =
      lastAssistantText
        ?.lineSequence()
        ?.firstOrNull { it.isNotBlank() }
        ?.trim()
        .orEmpty()
    if (line.isEmpty()) return "Open Kepik to see the result."
    return if (line.length <= BODY_MAX) line else line.take(BODY_MAX - 1) + "…"
  }

  fun notify(
    context: Context,
    sessionTitle: String?,
    sessionId: String,
    lastAssistantText: String?,
  ) {
    ensureChannel(context)
    val intent =
      Intent(context, MainActivity::class.java).apply {
        flags = Intent.FLAG_ACTIVITY_NEW_TASK or Intent.FLAG_ACTIVITY_CLEAR_TOP
        putExtra(EXTRA_SESSION_ID, sessionId)
      }
    val pending =
      PendingIntent.getActivity(
        context,
        sessionId.hashCode(),
        intent,
        PendingIntent.FLAG_IMMUTABLE or PendingIntent.FLAG_UPDATE_CURRENT,
      )
    val text = body(lastAssistantText)
    val notification =
      NotificationCompat.Builder(context, CHANNEL_ID)
        .setSmallIcon(R.drawable.ic_kepik_notification)
        .setContentTitle(title(sessionTitle, sessionId))
        .setContentText(text)
        .setStyle(NotificationCompat.BigTextStyle().bigText(text))
        .setContentIntent(pending)
        .setAutoCancel(true)
        .setPriority(NotificationCompat.PRIORITY_DEFAULT)
        .build()
    NotificationManagerCompat.from(context).notify(NOTIFICATION_ID, notification)
  }
}
