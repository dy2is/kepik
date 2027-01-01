package dev.kepik.mobile.data

import android.content.Context
import androidx.datastore.core.DataStore
import androidx.datastore.preferences.core.Preferences
import androidx.datastore.preferences.core.booleanPreferencesKey
import androidx.datastore.preferences.core.edit
import androidx.datastore.preferences.core.emptyPreferences
import androidx.datastore.preferences.core.longPreferencesKey
import androidx.datastore.preferences.core.stringPreferencesKey
import androidx.datastore.preferences.core.stringSetPreferencesKey
import androidx.datastore.preferences.preferencesDataStore
import java.io.IOException
import kotlinx.coroutines.flow.Flow
import kotlinx.coroutines.flow.catch
import kotlinx.coroutines.flow.map
import kotlinx.serialization.json.JsonArray
import kotlinx.serialization.json.JsonPrimitive
import kotlinx.serialization.json.buildJsonArray

/** How the theme picks its color scheme. */
enum class ThemeMode(val wire: String) {
  /** Material You dynamic color from the phone wallpaper. */
  Dynamic("dynamic"),

  /** A fixed palette derived from [AppSettings.seedColor]. */
  Seed("seed"),

  /** Mirror the PC daemon's theme through the read-only `theme` RPC. */
  Pc("pc");

  companion object {
    /** Tolerant decode: unknown or missing values fall back to [Dynamic]. */
    fun fromWire(value: String?): ThemeMode =
      entries.firstOrNull { it.wire == value?.trim()?.lowercase() } ?: Dynamic
  }
}

/** Light / Dark / System display mode override. */
enum class DisplayThemeMode(val wire: String) {
  System("system"),
  Light("light"),
  Dark("dark");

  companion object {
    fun fromWire(value: String?): DisplayThemeMode =
      entries.firstOrNull { it.wire == value?.trim()?.lowercase() } ?: System
  }
}

/** When reasoning is unfolded, unless the person chose otherwise on that message. */
enum class ReasoningView(val wire: String) {
  /** Open while the model thinks, folded once it answers or uses a tool. */
  Auto("auto"),
  Open("open"),
  Folded("folded");

  companion object {
    fun fromWire(value: String?): ReasoningView =
      entries.firstOrNull { it.wire == value?.trim()?.lowercase() } ?: Auto
  }
}

/** Everything the settings screen persists. */
data class AppSettings(
  val serverUrl: String = DEFAULT_SERVER_URL,
  val themeMode: ThemeMode = ThemeMode.Dynamic,
  val seedColor: Long = DEFAULT_SEED_COLOR,
  val displayMode: DisplayThemeMode = DisplayThemeMode.System,
  val colorStyle: String = "tonal",
  val reduceMotion: Boolean = false,
  val notifications: Boolean = true,
  val pinnedSessions: Set<String> = emptySet(),
  val recentUrls: List<String> = emptyList(),
  val reasoningView: ReasoningView = ReasoningView.Auto,
)

internal fun togglePinnedInSet(current: Set<String>, sessionId: String): Set<String> {
  val trimmed = sessionId.trim()
  if (trimmed.isEmpty()) return current
  return if (trimmed in current) current - trimmed else current + trimmed
}

internal fun recordRecentUrlInList(
  current: List<String>,
  url: String,
  maxEntries: Int = SettingsStore.MAX_RECENT_URLS,
): List<String> {
  val trimmed = url.trim()
  if (trimmed.isEmpty()) return current
  return (listOf(trimmed) + current.filterNot { it == trimmed }).take(maxEntries)
}

internal fun decodeRecentUrls(raw: String?): List<String> {
  if (raw.isNullOrBlank()) return emptyList()
  return runCatching {
    (WireJson.parseToJsonElement(raw) as? JsonArray)?.stringList().orEmpty()
  }.getOrElse { emptyList() }
}

internal fun encodeRecentUrls(urls: List<String>): String =
  buildJsonArray { urls.forEach { add(JsonPrimitive(it)) } }.toString()

private val Context.kepikSettingsDataStore: DataStore<Preferences> by
  preferencesDataStore(name = "kepik_settings")

/**
 * DataStore-backed app settings: daemon endpoint, theme mode, seed color and
 * completion notifications.
 *
 * Reads never fail on a corrupt file: an [IOException] falls back to defaults.
 */
class SettingsStore(context: Context) {
  private val dataStore: DataStore<Preferences> = context.applicationContext.kepikSettingsDataStore

  /** The current settings, updated on every write. */
  val settings: Flow<AppSettings> =
    dataStore.data
      .catch { failure ->
        if (failure is IOException) {
          emit(emptyPreferences())
        } else {
          throw failure
        }
      }
      .map { preferences ->
        AppSettings(
          serverUrl = preferences[Keys.ServerUrl]?.takeIf { it.isNotBlank() } ?: DEFAULT_SERVER_URL,
          themeMode = ThemeMode.fromWire(preferences[Keys.ThemeMode]),
          seedColor = preferences[Keys.SeedColor] ?: DEFAULT_SEED_COLOR,
          displayMode = DisplayThemeMode.fromWire(preferences[Keys.DisplayMode]),
          colorStyle = preferences[Keys.ColorStyle]?.takeIf { it.isNotBlank() } ?: "tonal",
          reduceMotion = preferences[Keys.ReduceMotion] ?: false,
          notifications = preferences[Keys.Notifications] ?: true,
          pinnedSessions = preferences[Keys.PinnedSessions] ?: emptySet(),
          recentUrls = decodeRecentUrls(preferences[Keys.RecentUrls]),
          reasoningView = ReasoningView.fromWire(preferences[Keys.ReasoningView]),
        )
      }

  /**
   * Writes the provided fields and leaves the rest untouched. A blank server URL
   * is stored as [DEFAULT_SERVER_URL] so the daemon endpoint is never empty.
   */
  suspend fun update(
    serverUrl: String? = null,
    themeMode: ThemeMode? = null,
    seedColor: Long? = null,
    displayMode: DisplayThemeMode? = null,
    colorStyle: String? = null,
    reduceMotion: Boolean? = null,
    notifications: Boolean? = null,
    pinnedSessions: Set<String>? = null,
    recentUrls: List<String>? = null,
    reasoningView: ReasoningView? = null,
  ) {
    dataStore.edit { preferences ->
      if (serverUrl != null) {
        preferences[Keys.ServerUrl] = serverUrl.trim().ifEmpty { DEFAULT_SERVER_URL }
      }
      if (themeMode != null) preferences[Keys.ThemeMode] = themeMode.wire
      if (seedColor != null) preferences[Keys.SeedColor] = seedColor
      if (displayMode != null) preferences[Keys.DisplayMode] = displayMode.wire
      if (colorStyle != null) preferences[Keys.ColorStyle] = colorStyle.trim().lowercase()
      if (reduceMotion != null) preferences[Keys.ReduceMotion] = reduceMotion
      if (notifications != null) preferences[Keys.Notifications] = notifications
      if (pinnedSessions != null) preferences[Keys.PinnedSessions] = pinnedSessions
      if (reasoningView != null) preferences[Keys.ReasoningView] = reasoningView.wire
      if (recentUrls != null) {
        preferences[Keys.RecentUrls] = encodeRecentUrls(recentUrls.take(MAX_RECENT_URLS))
      }
    }
  }

  /** Toggles [sessionId] in the persisted set of pinned sessions. */
  suspend fun togglePinnedSession(sessionId: String) {
    dataStore.edit { preferences ->
      val current = preferences[Keys.PinnedSessions] ?: emptySet()
      preferences[Keys.PinnedSessions] = togglePinnedInSet(current, sessionId)
    }
  }

  /** Records [url] at the front of the recent daemon URL list (bounded to 5). */
  suspend fun recordRecentUrl(url: String) {
    dataStore.edit { preferences ->
      val current = decodeRecentUrls(preferences[Keys.RecentUrls])
      preferences[Keys.RecentUrls] = encodeRecentUrls(recordRecentUrlInList(current, url))
    }
  }

  /** Restores every setting to its default. */
  suspend fun reset() {
    dataStore.edit { preferences -> preferences.clear() }
  }

  private object Keys {
    val ServerUrl = stringPreferencesKey("server_url")
    val ThemeMode = stringPreferencesKey("theme_mode")
    val SeedColor = longPreferencesKey("seed_color")
    val DisplayMode = stringPreferencesKey("display_mode")
    val ColorStyle = stringPreferencesKey("color_style")
    val ReduceMotion = booleanPreferencesKey("reduce_motion")
    val Notifications = booleanPreferencesKey("notifications")
    val PinnedSessions = stringSetPreferencesKey("pinned_sessions")
    val RecentUrls = stringPreferencesKey("recent_urls")
    val ReasoningView = stringPreferencesKey("reasoning_view")
  }

  companion object {
    const val MAX_RECENT_URLS: Int = 5
  }
}
