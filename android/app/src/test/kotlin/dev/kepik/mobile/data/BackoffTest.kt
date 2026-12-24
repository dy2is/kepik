package dev.kepik.mobile.data

import org.junit.Assert.assertEquals
import org.junit.Test

class BackoffTest {

  @Test
  fun sequenceMatchesContract() {
    val delays =
      generateSequence(Backoff()) { it.next() }.take(8).map { it.nextDelayMillis }.toList()

    assertEquals(
      listOf(1_000L, 2_000L, 4_000L, 8_000L, 16_000L, 30_000L, 30_000L, 30_000L),
      delays,
    )
  }

  @Test
  fun delayForStartsAtOneSecondAndCapsAtThirty() {
    assertEquals(1_000L, Backoff.delayFor(0))
    assertEquals(1_000L, Backoff.delayFor(1))
    assertEquals(2_000L, Backoff.delayFor(2))
    assertEquals(16_000L, Backoff.delayFor(5))
    assertEquals(30_000L, Backoff.delayFor(6))
    assertEquals(30_000L, Backoff.delayFor(60))
  }

  @Test
  fun resetReturnsToFirstAttempt() {
    val afterFailures = Backoff().next().next().next()

    assertEquals(3, afterFailures.attempt)
    assertEquals(8_000L, afterFailures.nextDelayMillis)

    val afterSuccess = afterFailures.reset()
    assertEquals(0, afterSuccess.attempt)
    assertEquals(1_000L, afterSuccess.nextDelayMillis)
  }
}
