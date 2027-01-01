package dev.kepik.mobile.data

import androidx.datastore.preferences.core.PreferenceDataStoreFactory
import java.io.File
import kotlinx.coroutines.CoroutineScope
import kotlinx.coroutines.Dispatchers
import kotlinx.coroutines.Job
import kotlinx.coroutines.SupervisorJob
import kotlinx.coroutines.cancelAndJoin
import kotlinx.coroutines.runBlocking
import org.junit.Assert.assertEquals
import org.junit.Assert.assertNull
import org.junit.Assert.assertTrue
import org.junit.Rule
import org.junit.Test
import org.junit.rules.TemporaryFolder
import org.junit.runner.RunWith
import org.robolectric.RobolectricTestRunner
import org.robolectric.annotation.Config

@RunWith(RobolectricTestRunner::class)
@Config(sdk = [35])
class ReasoningFoldsTest {
  @get:Rule val folder = TemporaryFolder()

  private fun <T> withStore(file: File, block: suspend (ReasoningFoldStore) -> T): T = runBlocking {
    val job = SupervisorJob()
    val store =
      ReasoningFoldStore(
        PreferenceDataStoreFactory.create(scope = CoroutineScope(Dispatchers.IO + job)) { file },
      )
    try {
      block(store)
    } finally {
      (job as Job).cancelAndJoin()
    }
  }

  @Test
  fun theOldestChoicesAreDroppedAndARepeatedChoiceBecomesTheNewest() {
    var folds = emptyMap<String, Boolean>()
    for (n in 1..3) folds = recordFold(folds, "m$n", true, max = 3)
    folds = recordFold(folds, "m1", false, max = 3)
    folds = recordFold(folds, "m4", true, max = 3)
    assertEquals(listOf("m3" to true, "m1" to false, "m4" to true), folds.toList())
  }

  @Test
  fun choicesRoundTripAndDamagedTextIsIgnored() {
    val folds = linkedMapOf("thinking:s:-a" to true, "thinking:s:\"b\"" to false)
    assertEquals(folds.toList(), decodeFolds(encodeFolds(folds)).toList())
    for (bad in listOf(null, "", "{", "{}", "[1,\"\",\"x\",\"+\"]")) assertTrue("$bad", decodeFolds(bad).isEmpty())
  }

  @Test
  fun loadingAnOversizedOrMalformedFileStaysBounded() {
    val saved = (0..MAX_REASONING_FOLDS).associate { "row$it" to true }
    val read = decodeFolds(encodeFolds(saved))
    assertEquals(MAX_REASONING_FOLDS, read.size)
    assertNull(read["row0"])
    assertTrue(decodeFolds("""[{"id":"+fake"}]""").isEmpty())
  }

  @Test
  fun aChoiceSurvivesClosingTheAppAndTheFileStaysBounded() {
    val file = File(folder.root, "folds.preferences_pb")
    withStore(file) { store ->
      for (n in 0..MAX_REASONING_FOLDS) store.record("m$n", n % 2 == 0)
    }
    val saved = withStore(file) { it.load() }
    assertEquals(MAX_REASONING_FOLDS, saved.size)
    assertNull(saved["m0"])
    assertEquals(false, saved["m1"])
    assertEquals(true, saved["m$MAX_REASONING_FOLDS"])
  }

  @Test
  fun onlyADurableChoiceIsWritten() {
    val file = File(folder.root, "folds.preferences_pb")
    withStore(file) { store ->
      val job = SupervisorJob()
      val folds = ReasoningFolds(CoroutineScope(Dispatchers.Unconfined + job), store)
      folds.choose("kept", open = true, durable = true)
      folds.choose("local", open = false, durable = false)
      assertEquals(true to false, folds.choice("kept") to folds.choice("local"))
      assertNull(folds.choice("other"))
      job.children.forEach { it.join() }
      job.cancelAndJoin()
    }
    assertEquals(mapOf("kept" to true), withStore(file) { it.load() })
  }
}
