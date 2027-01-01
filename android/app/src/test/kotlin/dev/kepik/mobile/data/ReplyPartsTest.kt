package dev.kepik.mobile.data

import kotlinx.serialization.json.JsonObject
import kotlinx.serialization.json.JsonPrimitive
import kotlinx.serialization.json.buildJsonObject
import kotlinx.serialization.json.put
import org.junit.Assert.assertEquals
import org.junit.Assert.assertNull
import org.junit.Assert.assertThrows
import org.junit.Test

class ReplyPartsTest {
  private fun part(offset: Int, total: Int, data: String, request: String = "r", id: String = "r") =
    buildJsonObject {
      put("req_id", request)
      put("id", id)
      put("result", buildJsonObject {
        put("_kepik_part", offset)
        put("total_bytes", total)
        put("data", data)
      })
    }

  @Test
  fun theTwoAliasesMustAgreeEvenOnTheFirstPart() {
    assertThrows(IllegalArgumentException::class.java) {
      ReplyParts().push(part(0, 2, "{", request = "r", id = "s"))
    }
    val parts = ReplyParts()
    assertNull(parts.push(JsonObject(part(0, 2, "{") - "id")))
    val complete = parts.push(JsonObject(part(1, 2, "}") - "req_id"))
    assertEquals(JsonObject(emptyMap()), complete?.get("result"))
  }

  @Test
  fun changingAnIdOrBytePositionInvalidatesTheSocket() {
    val plain = buildJsonObject {
      put("id", "r")
      put("result", JsonObject(emptyMap()))
    }
    val first = part(0, 2, "{")
    for (frame in listOf(
      part(1, 2, "}", request = "s"),
      part(1, 2, "}", id = "s"),
      part(1, 3, "}"),
      part(0, 2, "}"),
      part(2, 2, "}"),
      plain,
    )) {
      val parts = ReplyParts()
      assertNull(parts.push(first))
      assertThrows(IllegalArgumentException::class.java) { parts.push(frame) }
    }
    val parts = ReplyParts()
    assertNull(parts.push(JsonObject(first - "id")))
    assertThrows(IllegalArgumentException::class.java) { parts.push(plain) }
  }

  @Test
  fun onlyCompleteJsonObjectsWithTypedFieldsAreAccepted() {
    val whole = part(0, 2, "{}")
    assertEquals(JsonObject(emptyMap()), ReplyParts().push(whole)?.get("result"))
    for (frame in listOf(
      part(0, 2, "[]"),
      part(0, 2, "{!"),
      part(0, 5, "{x:1}"),
      part(0, 1, "{}"),
      part(0, 0, ""),
      part(0, 2, ""),
      part(0, 3, "\uD800"),
      JsonObject(whole - "id" - "req_id"),
      JsonObject(whole + ("error" to JsonPrimitive("bad"))),
      JsonObject(whole + ("result" to buildJsonObject {
        put("_kepik_part", "0")
        put("total_bytes", 2)
        put("data", "{}")
      })),
    )) {
      assertThrows(IllegalArgumentException::class.java) { ReplyParts().push(frame) }
    }
  }

  @Test
  fun aPartCannotBeTheFinalResult() {
    val nested = """{"_kepik_part":0}"""
    assertThrows(IllegalArgumentException::class.java) {
      ReplyParts().push(part(0, nested.length, nested))
    }
  }

  @Test
  fun advertisedSizeIsBoundedEvenWhenOnlyOneByteArrives() {
    val max = 256 * 1024 * 1024
    assertNull(ReplyParts().push(part(0, max, "{")))
    assertThrows(IllegalArgumentException::class.java) { ReplyParts().push(part(0, max + 1, "{")) }
  }

  @Test
  fun partLimitCountsUtf8BytesInsteadOfCharacters() {
    val text = "é".repeat(2 * 1024 * 1024)
    val total = 4 * 1024 * 1024 + 8
    assertNull(ReplyParts().push(part(0, total, text)))
    assertThrows(IllegalArgumentException::class.java) { ReplyParts().push(part(0, total, text + "x")) }
  }
}
