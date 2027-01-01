package dev.kepik.mobile

import dev.kepik.mobile.data.AttachmentItem
import dev.kepik.mobile.data.FakeKepikApi
import dev.kepik.mobile.data.KepikApi
import dev.kepik.mobile.data.KepikClient
import dev.kepik.mobile.data.KepikException
import dev.kepik.mobile.data.SessionSummary
import kotlinx.coroutines.test.runTest
import org.junit.Assert.assertEquals
import org.junit.Assert.assertNotEquals
import org.junit.Test

class WelcomeSenderTest {
  @Test
  fun aFirstMessageSentAgainAfterALostAnswerReusesItsConversation() = runTest {
    val fake = FakeKepikApi(latencyMillis = 1)
    val lost = KepikException(KepikClient.CODE_DISCONNECTED, "dropped")
    val refused = KepikException("invalid", "refused")
    val answers = ArrayDeque<Throwable?>(listOf(lost, null, null, lost, null, lost, null, refused, null))
    val sent = mutableListOf<Pair<String, String?>>()
    var created = 0
    val client = object : KepikApi by fake {
      override suspend fun createSession(cwd: String?, model: String?): SessionSummary {
        created++
        return fake.createSession(cwd, model)
      }

      override suspend fun queue(sessionId: String, text: String, attachments: List<AttachmentItem>, cqid: String?) {
        sent += sessionId to cqid
        answers.removeFirst()?.let { throw it }
      }
    }
    val sender = WelcomeSender(client)
    val message = WelcomeMessage("Fix the build")
    suspend fun send(it: WelcomeMessage = message) = runCatching { sender.send(it) }.getOrNull()

    assertEquals(null, send())
    assertEquals(sent[0].first, send())
    assertEquals(sent[0], sent[1])
    assertEquals(1, created)
    // Once it is confirmed, the same words start a new conversation.
    send()
    assertNotEquals(sent[1], sent[2])
    // Another folder or an edited draft is another request.
    send()
    send(message.copy(folder = "/work"))
    assertNotEquals(sent[3], sent[4])
    send()
    sender.draftChanged("Fix the")
    send()
    assertNotEquals(sent[5], sent[6])
    // A refusal is an answer.
    send()
    send()
    assertNotEquals(sent[7], sent[8])
    assertEquals(8, created)
  }
}
