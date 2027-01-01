package dev.kepik.mobile.ui.sessions

import dev.kepik.mobile.data.ConnectionState
import dev.kepik.mobile.ui.session.sessionLocalized

/** URL used by the "Use a local daemon" shortcut (reachable over USB with `adb reverse`). */
const val LOCAL_DAEMON_URL: String = "ws://127.0.0.1:8791/"

/**
 * Validates what the pairing field accepts before handing it to the client.
 * Returns a human message, or null when the value is usable. Scheme-less hosts
 * are accepted because [dev.kepik.mobile.data.normalizeServerUrl] adds `wss://`.
 */
fun validateServerUrl(raw: String): String? {
  val trimmed = raw.trim()
  if (trimmed.isEmpty()) return sessionLocalized("Enter the daemon URL.", "Saisissez l’adresse du démon.")
  if (trimmed.contains("://")) {
    val scheme = trimmed.substringBefore("://").lowercase()
    if (scheme != "ws" && scheme != "wss") return sessionLocalized("Use a ws:// or wss:// URL.", "Utilisez une adresse ws:// ou wss://.")
    if (trimmed.substringAfter("://").isBlank()) return sessionLocalized("Add the daemon host after the scheme.", "Ajoutez le nom de la machine après ws:// ou wss://.")
  }
  return null
}

/** Short state label for the connection sheet and pill accessibility. */
fun connectionLabel(state: ConnectionState): String =
  when (state) {
    ConnectionState.Idle -> "Disconnected"
    ConnectionState.Connecting -> "Connecting"
    ConnectionState.Connected -> "Connected"
    ConnectionState.Reconnecting -> "Reconnecting"
    ConnectionState.Failed -> "Failed"
  }

/** One-line explanation of what the connection is doing. */
fun connectionSummary(state: ConnectionState): String =
  when (state) {
    ConnectionState.Idle -> "No socket is open."
    ConnectionState.Connecting -> "Reaching the daemon…"
    ConnectionState.Connected -> "Live with the daemon."
    ConnectionState.Reconnecting -> "The connection dropped; retrying with backoff."
    ConnectionState.Failed -> "The endpoint could not be used."
  }

/** A readable sentence around the raw [cause] of a failed connection. */
fun unreachableDaemon(cause: String?): String {
  val short = cause?.trim()?.takeIf { it.isNotEmpty() }?.let { if (it.length <= 160) it else it.take(160) + "…" }
  return if (short == null) sessionLocalized("Could not reach the daemon.", "Impossible de joindre le démon.")
  else sessionLocalized("Could not reach the daemon ($short).", "Impossible de joindre le démon ($short).")
}

/** True while the client is working on a connection (including automatic retries). */
fun isConnectionInFlight(state: ConnectionState): Boolean =
  state == ConnectionState.Connecting || state == ConnectionState.Reconnecting

/** How the phone reaches the daemon, inferred from the saved endpoint. */
enum class EndpointKind { Tailscale, LocalUsb, Remote }

fun endpointKind(url: String): EndpointKind {
  val value = url.trim().lowercase()
  return when {
    value.contains("127.0.0.1") ||
      value.contains("localhost") ||
      value.contains("10.0.2.2") ||
      value.contains("[::1]") -> EndpointKind.LocalUsb
    value.contains(".ts.net") -> EndpointKind.Tailscale
    else -> EndpointKind.Remote
  }
}

/** The status chip's short label: the transport when live, otherwise the honest state. */
fun statusChipLabel(url: String, state: ConnectionState): String =
  when (state) {
    ConnectionState.Connected,
    ConnectionState.Connecting,
    ConnectionState.Reconnecting ->
      when (endpointKind(url)) {
        EndpointKind.Tailscale -> "Tailscale"
        EndpointKind.LocalUsb -> "Local USB"
        EndpointKind.Remote -> "Remote"
      }
    ConnectionState.Failed,
    ConnectionState.Idle -> "Not connected"
  }

/**
 * Extracts the human cause from a client log line.
 *
 * [dev.kepik.mobile.data.KepikClient] logs transport failures but does not expose the cause as
 * state, so the app shell taps its logger and keeps the exact message for onboarding/settings.
 * Unrelated log lines return null.
 */
fun extractConnectionError(logMessage: String): String? {
  val message = logMessage.trim()
  val cause =
    when {
      message.startsWith("connect to ") && message.contains(" failed: ") ->
        message.substringAfter(" failed: ")
      message.startsWith("reconnect to ") && message.contains(" failed: ") ->
        message.substringAfter(" failed: ")
      message.startsWith("invalid daemon endpoint ") ->
        message.substringAfter(": ", missingDelimiterValue = "")
      else -> return null
    }
  val trimmed = cause.trim()
  return trimmed.takeIf { it.isNotEmpty() && !it.equals("null", ignoreCase = true) }
}
