package dev.kepik.mobile.ui.sessions

import dev.kepik.mobile.data.ConnectionState
import org.junit.Assert.assertEquals
import org.junit.Assert.assertFalse
import org.junit.Assert.assertNull
import org.junit.Assert.assertTrue
import org.junit.Test

class ConnectionLogicTest {

  @Test
  fun `accepts ws and wss urls`() {
    assertNull(validateServerUrl("wss://windows2dysis.taila40d2c.ts.net/"))
    assertNull(validateServerUrl("ws://127.0.0.1:8791"))
    assertNull(validateServerUrl("  wss://example.ts.net  "))
  }

  @Test
  fun `accepts a scheme-less tailscale host`() {
    assertNull(validateServerUrl("windows2dysis.taila40d2c.ts.net"))
  }

  @Test
  fun `rejects an empty url with a concrete message`() {
    assertEquals("Enter the daemon URL.", validateServerUrl(""))
    assertEquals("Enter the daemon URL.", validateServerUrl("   "))
  }

  @Test
  fun `rejects http and other schemes`() {
    assertEquals("Use a ws:// or wss:// URL.", validateServerUrl("https://example.com"))
    assertEquals("Use a ws:// or wss:// URL.", validateServerUrl("ftp://example.com"))
  }

  @Test
  fun `rejects a scheme with no host`() {
    assertEquals("Add the daemon host after the scheme.", validateServerUrl("wss://"))
  }

  @Test
  fun `connection labels cover every state`() {
    assertEquals("Disconnected", connectionLabel(ConnectionState.Idle))
    assertEquals("Connecting", connectionLabel(ConnectionState.Connecting))
    assertEquals("Connected", connectionLabel(ConnectionState.Connected))
    assertEquals("Reconnecting", connectionLabel(ConnectionState.Reconnecting))
    assertEquals("Failed", connectionLabel(ConnectionState.Failed))
  }

  @Test
  fun `in flight covers connecting and reconnecting only`() {
    assertTrue(isConnectionInFlight(ConnectionState.Connecting))
    assertTrue(isConnectionInFlight(ConnectionState.Reconnecting))
    assertFalse(isConnectionInFlight(ConnectionState.Idle))
    assertFalse(isConnectionInFlight(ConnectionState.Connected))
    assertFalse(isConnectionInFlight(ConnectionState.Failed))
  }

  @Test
  fun `every state has a summary`() {
    ConnectionState.entries.forEach { state ->
      assertTrue(connectionSummary(state).isNotBlank())
    }
  }

  @Test
  fun `extracts the cause from connect failures`() {
    assertEquals(
      "Failed to connect to /100.64.0.1:443",
      extractConnectionError(
        "connect to https://windows2dysis.taila40d2c.ts.net/ failed: Failed to connect to /100.64.0.1:443"
      ),
    )
    assertEquals(
      "timeout",
      extractConnectionError("reconnect to http://127.0.0.1:8791/ failed: timeout"),
    )
    assertEquals(
      "Invalid URL host",
      extractConnectionError("invalid daemon endpoint https://bad host: Invalid URL host"),
    )
  }

  @Test
  fun `ignores unrelated or empty log lines`() {
    assertEquals(null, extractConnectionError("dropping malformed frame"))
    assertEquals(null, extractConnectionError("connect to wss://x failed: null"))
    assertEquals(null, extractConnectionError(""))
  }

  @Test
  fun `infers the endpoint transport`() {
    assertEquals(EndpointKind.Tailscale, endpointKind("wss://windows2dysis.taila40d2c.ts.net/"))
    assertEquals(EndpointKind.LocalUsb, endpointKind("ws://127.0.0.1:8791/"))
    assertEquals(EndpointKind.LocalUsb, endpointKind("ws://localhost:8791"))
    assertEquals(EndpointKind.Remote, endpointKind("wss://kepik.example.com/"))
    assertEquals(EndpointKind.Remote, endpointKind(""))
  }

  @Test
  fun `status chip names the transport only while live`() {
    val url = "wss://windows2dysis.taila40d2c.ts.net/"
    assertEquals("Tailscale", statusChipLabel(url, ConnectionState.Connected))
    assertEquals("Tailscale", statusChipLabel(url, ConnectionState.Connecting))
    assertEquals("Not connected", statusChipLabel(url, ConnectionState.Failed))
    assertEquals("Not connected", statusChipLabel(url, ConnectionState.Idle))
    assertEquals(
      "Local USB",
      statusChipLabel("ws://127.0.0.1:8791/", ConnectionState.Connected),
    )
  }
}
