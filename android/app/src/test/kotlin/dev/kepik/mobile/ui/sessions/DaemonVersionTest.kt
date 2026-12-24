package dev.kepik.mobile.ui.sessions

import kotlinx.serialization.json.buildJsonObject
import kotlinx.serialization.json.put
import org.junit.Assert.assertEquals
import org.junit.Test

class DaemonVersionTest {

  @Test
  fun `formats version and protocol`() {
    val info = buildJsonObject {
      put("version", "0.9.2")
      put("protocol", 3)
    }
    assertEquals("v0.9.2 · protocol 3", daemonVersionLabel(info))
  }

  @Test
  fun `formats version alone`() {
    val info = buildJsonObject { put("version", "1.0.0") }
    assertEquals("v1.0.0", daemonVersionLabel(info))
  }

  @Test
  fun `formats protocol alone`() {
    val info = buildJsonObject { put("schema_version", "7") }
    assertEquals("protocol 7", daemonVersionLabel(info))
  }

  @Test
  fun `accepts older aliases`() {
    val info = buildJsonObject {
      put("daemon_version", "0.4.0")
      put("protocol_version", "2")
    }
    assertEquals("v0.4.0 · protocol 2", daemonVersionLabel(info))
  }

  @Test
  fun `accepts the daemon running version without a v prefix`() {
    val info = buildJsonObject {
      put("protocol", "1")
      put("running_version", "kepik 0.9.3")
    }
    assertEquals("kepik 0.9.3 · protocol 1", daemonVersionLabel(info))
  }

  @Test
  fun `does not invent a version`() {
    assertEquals("Version unavailable", daemonVersionLabel(null))
    assertEquals("Version unavailable", daemonVersionLabel(buildJsonObject { }))
    assertEquals("Version unavailable", daemonVersionLabel(buildJsonObject { put("ok", true) }))
  }
}
