package dev.kepik.mobile.ui.session

import dev.kepik.mobile.data.KepikApi
import dev.kepik.mobile.data.WireEvent
import dev.kepik.mobile.data.parseWireEvent
import kotlinx.serialization.json.JsonArray
import kotlinx.serialization.json.JsonPrimitive
import kotlinx.serialization.json.longOrNull

internal const val HISTORY_PAGE_SIZE = 200

/** Before is exclusive. A page may start midway through an earlier turn. */
internal data class HistoryCursor(val before: Long, val fragment: List<WireEvent>)

internal data class HistorySlice(val replay: List<WireEvent>, val earlier: HistoryCursor?)

/**
 * Reduce each turn once, in chronological order. Receipts, tool actions and
 * image notices can be on opposite sides of a page and need the same reducer.
 * The transport cursor advances even across ranges containing only spool rows.
 */
internal class SessionHistory(private val client: KepikApi, private val sessionId: String) {
  suspend fun readTurns(cursor: HistoryCursor, projected: Boolean): HistorySlice {
    val newer = ArrayDeque<List<WireEvent>>()
    var page = cursor
    while (true) {
      val split = if (page.before == 0L) 0 else page.fragment.indexOfFirst { it.event == "turn_start" }
      if (split >= 0) {
        val earlier = if (page.before == 0L) null else HistoryCursor(page.before, page.fragment.take(split))
        val replay = buildList {
          addAll(page.fragment.subList(split, page.fragment.size))
          for (chunk in newer) addAll(chunk)
        }
        return HistorySlice(replay, earlier)
      }
      if (page.fragment.isNotEmpty()) newer.addFirst(page.fragment)
      page = if (projected) projectedPage(page.before) else legacyPage(page.before)
    }
  }

  private suspend fun projectedPage(before: Long): HistoryCursor {
    val response = client.historyReplay(sessionId, before, HISTORY_PAGE_SIZE)
    require(response["session_id"] == JsonPrimitive(sessionId) && response["before_event_n"] == JsonPrimitive(before)) {
      "History page does not match the requested session and cursor"
    }
    val start = (response["start_event_n"] as? JsonPrimitive)?.takeUnless { it.isString }?.longOrNull
    require(start != null && start in 0L until before &&
      response["has_earlier"] == JsonPrimitive(start > 0L)) { "Invalid history range" }
    val replay = requireNotNull(response["replay"] as? JsonArray) { "Missing transcript projection" }
    // Imported journals can have gaps. Limit the number of rows, not their distance.
    require(replay.size <= HISTORY_PAGE_SIZE) { "History page exceeds the requested limit" }
    var previous = start - 1
    val rows = replay.map { row ->
      val event = requireNotNull(parseWireEvent(row)) { "Invalid history event" }
      val n = event.journalN
      require(event.session == sessionId && n != null && n > previous && n < before) {
        "History event outside its session or range"
      }
      previous = n
      event
    }
    return HistoryCursor(start, rows)
  }

  // Old history.events contains raw journal records. Only attach offers the
  // public replay projection on these peers. Never ingest its overlapping tail.
  private suspend fun legacyPage(before: Long): HistoryCursor {
    val start = (before - HISTORY_PAGE_SIZE).coerceAtLeast(0L)
    val snapshot = client.attach(sessionId, (start - 1).takeIf { it >= 0L })
    require(snapshot.session.sessionId == sessionId) { "History session changed" }
    return HistoryCursor(start, snapshot.replay.filter { (it.journalN ?: -1L) in start until before })
  }
}
