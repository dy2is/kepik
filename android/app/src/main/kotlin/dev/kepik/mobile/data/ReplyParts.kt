package dev.kepik.mobile.data

import java.nio.charset.CharacterCodingException
import kotlinx.serialization.json.Json
import kotlinx.serialization.json.JsonNull
import kotlinx.serialization.json.JsonObject
import kotlinx.serialization.json.JsonPrimitive

private const val MAX_PART_BYTES = 4 * 1024 * 1024
private const val MAX_REPLY_BYTES = 256 * 1024 * 1024

/** One assembly per socket. An invalid part ends the connection. */
internal class ReplyParts {
  private class Pending(val id: JsonPrimitive, val total: Int) {
    val text = StringBuilder()
    var bytes = 0
  }

  private var pending: Pending? = null
  val isPending: Boolean get() = pending != null

  /** Pass unrelated frames through. Return null while the result is incomplete. */
  fun push(frame: JsonObject): JsonObject? {
    val result = frame["result"] as? JsonObject
    val reqId = frame["req_id"]?.takeUnless { it is JsonNull }
    val id = frame["id"]?.takeUnless { it is JsonNull }
    val current = pending
    if (result == null || "_kepik_part" !in result) {
      if (current != null) {
        require(reqId != current.id && id != current.id)
      }
      return frame
    }

    val key = reqId ?: id
    require(key is JsonPrimitive && (id == null || id == key))
    require("event" !in frame && (frame["error"] == null || frame["error"] is JsonNull))
    val total = result.byteCount("total_bytes")
    val offset = result.byteCount("_kepik_part")
    require(total in 1..MAX_REPLY_BYTES)
    val part = current ?: Pending(key, total)
    require(key == part.id && total == part.total && offset == part.bytes)
    val data = result["data"]
    require(data is JsonPrimitive && data.isString && data.content.length in 1..MAX_PART_BYTES)
    val size = try {
      data.content.encodeToByteArray(throwOnInvalidSequence = true).size
    } catch (_: CharacterCodingException) {
      throw IllegalArgumentException()
    }
    require(size <= MAX_PART_BYTES && size <= total - offset)
    part.text.append(data.content)
    part.bytes += size
    if (part.bytes < total) {
      pending = part
      return null
    }
    pending = null
    val complete = Json.parseToJsonElement(part.text.toString())
    require(complete is JsonObject && "_kepik_part" !in complete)
    return JsonObject(frame + ("result" to complete))
  }

  private fun JsonObject.byteCount(key: String): Int {
    val value = this[key]
    require(value is JsonPrimitive && !value.isString)
    return value.content.toInt()
  }
}
