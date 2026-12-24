package dev.kepik.mobile.ui.sessions

import kotlinx.serialization.json.JsonObject
import kotlinx.serialization.json.JsonPrimitive

/**
 * Builds the daemon version line from the `version` result.
 *
 * The daemon has shipped `version` under a few names over time; the parser accepts the
 * documented `version` plus the older aliases and never invents a value.
 */
fun daemonVersionLabel(info: JsonObject?): String {
  if (info == null) return "Version unavailable"
  val version =
    info.text("version", "running_version", "repo_version", "daemon_version", "build", "app_version")
  val protocol = info.text("protocol", "protocol_version", "schema_version")
  if (version == null && protocol == null) return "Version unavailable"
  val displayVersion =
    version?.let { value -> if (value.firstOrNull()?.isDigit() == true) "v$value" else value }
  return when {
    displayVersion == null -> "protocol $protocol"
    protocol == null -> displayVersion
    else -> "$displayVersion · protocol $protocol"
  }
}

private fun JsonObject.text(vararg keys: String): String? {
  for (key in keys) {
    val primitive = this[key] as? JsonPrimitive ?: continue
    val value = primitive.content.trim()
    if (value.isNotEmpty() && value != "null") return value
  }
  return null
}
