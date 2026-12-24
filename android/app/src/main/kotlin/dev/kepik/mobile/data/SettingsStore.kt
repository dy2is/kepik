package dev.kepik.mobile.data

import android.content.Context
import androidx.datastore.core.DataStore
import androidx.datastore.preferences.core.Preferences
import androidx.datastore.preferences.core.booleanPreferencesKey
import androidx.datastore.preferences.core.edit
import androidx.datastore.preferences.core.emptyPreferences
import androidx.datastore.preferences.core.longPreferencesKey
import androidx.datastore.preferences.core.stringPreferencesKey
import androidx.datastore.preferences.preferencesDataStore
import java.io.IOException
import kotlinx.coroutines.flow.Flow
import kotlinx.coroutines.flow.catch
import kotlinx.coroutines.flow.map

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

/** Everything the settings screen persists. */
data class AppSettings(
  val serverUrl: String = DEFAULT_SERVER_URL,
  val themeMode: ThemeMode = ThemeMode.Dynamic,
  val seedColor: Long = DEFAULT_SEED_COLOR,
  val notifications: Boolean = true,
)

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
          notifications = preferences[Keys.Notifications] ?: true,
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
    notifications: Boolean? = null,
  ) {
    dataStore.edit { preferences ->
      if (serverUrl != null) {
        preferences[Keys.ServerUrl] = serverUrl.trim().ifEmpty { DEFAULT_SERVER_URL }
      }
      if (themeMode != null) preferences[Keys.ThemeMode] = themeMode.wire
      if (seedColor != null) preferences[Keys.SeedColor] = seedColor
      if (notifications != null) preferences[Keys.Notifications] = notifications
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
    val Notifications = booleanPreferencesKey("notifications")
  }
}
