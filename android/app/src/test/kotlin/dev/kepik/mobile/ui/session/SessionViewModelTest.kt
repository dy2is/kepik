package dev.kepik.mobile.ui.session

import androidx.lifecycle.viewModelScope
import dev.kepik.mobile.data.FakeKepikApi
import dev.kepik.mobile.data.KepikApi
import dev.kepik.mobile.data.SessionSnapshot
import kotlinx.coroutines.Dispatchers
import kotlinx.coroutines.ExperimentalCoroutinesApi
import kotlinx.coroutines.cancel
import kotlinx.coroutines.test.StandardTestDispatcher
import kotlinx.coroutines.test.advanceUntilIdle
import kotlinx.coroutines.test.resetMain
import kotlinx.coroutines.test.runTest
import kotlinx.coroutines.test.setMain
import org.junit.Assert.assertEquals
import org.junit.Assert.assertNull
import org.junit.Assert.assertTrue
import org.junit.Test

@OptIn(ExperimentalCoroutinesApi::class)
class SessionViewModelTest {
  @Test
  fun switchingChatsRestoresMembershipAndIsolatesAttachments() = runTest {
    Dispatchers.setMain(StandardTestDispatcher(testScheduler))
    val fake = FakeKepikApi(latencyMillis = 1)
    val attached = mutableListOf<String>()
    val client = object : KepikApi by fake {
      override suspend fun attach(sessionId: String, sinceEventN: Long?): SessionSnapshot {
        attached += sessionId
        return fake.attach(sessionId, sinceEventN).copy(provider = "openai")
      }
    }
    val first = SessionViewModel(client, fake.createSession().sessionId)
    val second = SessionViewModel(client, fake.createSession().sessionId)
    try {
      first.setActive(true)
      first.updateDraft("Unsent")
      advanceUntilIdle()
      assertEquals(listOf(first.sessionId), attached)
      assertNull(first.state.value.transcript.cwd)
      assertEquals("openai", first.state.value.transcript.provider)
      first.setActive(false)
      second.setActive(true)
      advanceUntilIdle()
      val item = fake.uploadAttachment(second.sessionId, null, "notes.txt", "text/plain", "YQ==")
      fake.queue(second.sessionId, "", listOf(item))
      fake.queue(first.sessionId, "Delayed event")
      advanceUntilIdle()
      val message = second.state.value.transcript.items.single() as TranscriptItem.User
      assertEquals("notes.txt", message.attachments.single().name)
      second.setActive(false)
      first.setActive(true)
      advanceUntilIdle()
      assertEquals(listOf(first.sessionId, second.sessionId, first.sessionId), attached)
      assertTrue(first.state.value.transcript.items.isEmpty())
      assertEquals("Unsent", first.state.value.draft)
    } finally {
      first.viewModelScope.cancel()
      second.viewModelScope.cancel()
      Dispatchers.resetMain()
    }
  }
}
