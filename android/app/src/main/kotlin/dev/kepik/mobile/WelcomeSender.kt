package dev.kepik.mobile

import dev.kepik.mobile.data.AttachmentItem
import dev.kepik.mobile.data.KepikApi
import dev.kepik.mobile.data.KepikClient
import dev.kepik.mobile.data.KepikException
import java.util.UUID

/** The first message of a conversation and the choices made for it. */
internal data class WelcomeMessage(
  val text: String,
  val attachments: List<AttachmentItem> = emptyList(),
  val folder: String? = null,
  val provider: String? = null,
  val model: String? = null,
  val permission: String? = null,
)

/**
 * Creates a conversation and sends its first message. When the answer is lost,
 * sending the same message again reuses that conversation and runs it once.
 */
internal class WelcomeSender(private val client: KepikApi) {
  private data class Started(val message: WelcomeMessage, val sessionId: String, val cqid: String)

  private var unconfirmed: Started? = null

  /** Typing the same words later is a new request. */
  fun draftChanged(text: String) {
    if (text.trim() != unconfirmed?.message?.text) unconfirmed = null
  }

  fun forget() {
    unconfirmed = null
  }

  /** Returns the ID of the conversation that received the message. */
  suspend fun send(message: WelcomeMessage): String {
    val started =
      unconfirmed?.takeIf { it.message == message }
        ?: Started(message, create(message), UUID.randomUUID().toString())
    unconfirmed = started
    try {
      message.permission?.let { client.permissions(started.sessionId, it) }
      client.queue(started.sessionId, message.text, message.attachments, started.cqid)
    } catch (failure: KepikException) {
      // The daemon answered: nothing is left to confirm.
      if (failure.code !in LOST_ANSWER) unconfirmed = null
      throw failure
    }
    unconfirmed = null
    return started.sessionId
  }

  private suspend fun create(message: WelcomeMessage): String =
    if (message.provider != null && message.model != null) {
      client.providersStart(message.provider, message.model, message.folder).session.sessionId
    } else {
      client.createSession(message.folder, message.model).sessionId
    }

  private companion object {
    val LOST_ANSWER =
      setOf(KepikClient.CODE_DISCONNECTED, KepikClient.CODE_TRANSPORT, KepikClient.CODE_NOT_CONNECTED)
  }
}
