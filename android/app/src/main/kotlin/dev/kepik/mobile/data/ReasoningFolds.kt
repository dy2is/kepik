package dev.kepik.mobile.data

import android.content.Context
import androidx.compose.runtime.Stable
import androidx.compose.runtime.getValue
import androidx.compose.runtime.mutableStateOf
import androidx.compose.runtime.setValue
import androidx.datastore.core.DataStore
import androidx.datastore.preferences.core.Preferences
import androidx.datastore.preferences.core.edit
import androidx.datastore.preferences.core.stringPreferencesKey
import androidx.datastore.preferences.preferencesDataStore
import java.io.IOException
import kotlinx.coroutines.CoroutineScope
import kotlinx.coroutines.flow.first
import kotlinx.coroutines.launch
import kotlinx.serialization.json.JsonArray
import kotlinx.serialization.json.JsonPrimitive
import kotlinx.serialization.json.buildJsonArray

/** Oldest choices are dropped past this count. */
const val MAX_REASONING_FOLDS: Int = 400

/** Moves [id] to the newest position and keeps at most [max] choices. */
internal fun recordFold(
  current: Map<String, Boolean>,
  id: String,
  open: Boolean,
  max: Int = MAX_REASONING_FOLDS,
): Map<String, Boolean> {
  val next = LinkedHashMap(current)
  next.remove(id)
  next[id] = open
  val oldest = next.keys.iterator()
  while (next.size > max) {
    oldest.next()
    oldest.remove()
  }
  return next
}

/** One string per choice: `+id` for open, `-id` for folded, oldest first. */
internal fun encodeFolds(folds: Map<String, Boolean>): String =
  buildJsonArray { folds.forEach { (id, open) -> add(JsonPrimitive((if (open) "+" else "-") + id)) } }
    .toString()

internal fun decodeFolds(raw: String?): Map<String, Boolean> {
  if (raw.isNullOrBlank()) return emptyMap()
  val rows =
    runCatching { WireJson.parseToJsonElement(raw) as? JsonArray }.getOrNull() ?: return emptyMap()
  return rows
    .takeLast(MAX_REASONING_FOLDS)
    .mapNotNull { (it as? JsonPrimitive)?.takeIf { value -> value.isString }?.content }
    .filter { it.length > 1 && (it[0] == '+' || it[0] == '-') }
    .associateTo(LinkedHashMap()) { it.drop(1) to (it[0] == '+') }
}

private val Context.reasoningFoldsDataStore: DataStore<Preferences> by
  preferencesDataStore(name = "kepik_reasoning_folds")

/** Bounded local file of fold choices. It holds message IDs only, never reasoning text. */
class ReasoningFoldStore(private val dataStore: DataStore<Preferences>) {
  constructor(context: Context) : this(context.applicationContext.reasoningFoldsDataStore)

  suspend fun load(): Map<String, Boolean> =
    try {
      decodeFolds(dataStore.data.first()[Folds])
    } catch (_: IOException) {
      emptyMap()
    }

  suspend fun record(id: String, open: Boolean) {
    try {
      dataStore.edit { it[Folds] = encodeFolds(recordFold(decodeFolds(it[Folds]), id, open)) }
    } catch (_: IOException) {
      // The choice still holds until the app closes.
    }
  }

  private companion object {
    val Folds = stringPreferencesKey("folds")
  }
}

/** Fold choices shared by the chat and the sub-agent sheet. Only a tap writes to [store]. */
@Stable
class ReasoningFolds(
  private val scope: CoroutineScope? = null,
  private val store: ReasoningFoldStore? = null,
) {
  private var choices by mutableStateOf<Map<String, Boolean>>(emptyMap())

  init {
    if (store != null) {
      scope?.launch {
        val saved = store.load()
        // A tap made while the file was loading is newer than every saved entry.
        if (saved.isNotEmpty()) {
          choices = choices.entries.fold(saved) { old, (id, open) -> recordFold(old, id, open) }
        }
      }
    }
  }

  /** The person's own choice for this message, or null. */
  fun choice(id: String): Boolean? = choices[id]

  /** [durable] is false for a message whose ID does not survive a restart. */
  fun choose(id: String, open: Boolean, durable: Boolean) {
    choices = recordFold(choices, id, open)
    if (durable && store != null) scope?.launch { store.record(id, open) }
  }
}
