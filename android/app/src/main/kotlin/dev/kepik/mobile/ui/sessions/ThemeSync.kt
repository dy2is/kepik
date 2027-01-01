package dev.kepik.mobile.ui.sessions

import dev.kepik.mobile.ui.session.sessionLocalized
import dev.kepik.mobile.ui.theme.KepikAccent

/**
 * PC theme sync helpers.
 *
 * The daemon's `theme` RPC returns `{accent, dark, color_style, source}`. Accent keys are the
 * desktop presets shared through [KepikAccent]. `system` means "follow the phone wallpaper";
 * `default`/`invalid` mean the PC has no usable theme and the app falls back to Lagoon.
 */

/** Sentinel persisted in `seedColor` when a PC-synced theme means dynamic color. */
const val PC_SYSTEM_SEED: Long = 0L

private fun pcFallbackNote(): String =
  sessionLocalized("PC theme unavailable, using Lagoon", "Thème du PC indisponible, Lagoon est utilisé")

/** One of the six seed swatches in the settings sheet. */
data class SeedPreset(val name: String, val argb: Long)

private fun KepikAccent.seedArgbLong(): Long? =
  seedArgb?.toLong()?.and(0xFFFFFFFFL)

/**
 * Six tonal seeds: the five fixed desktop accents plus the original Kepik brand teal.
 * [KepikAccent.System] is not a seed; it is the Dynamic mode.
 */
val KepikSeedPresets: List<SeedPreset> =
  listOfNotNull(
    KepikAccent.Lagoon.seedArgbLong()?.let { SeedPreset(KepikAccent.Lagoon.label, it) },
    KepikAccent.Iris.seedArgbLong()?.let { SeedPreset(KepikAccent.Iris.label, it) },
    KepikAccent.Moss.seedArgbLong()?.let { SeedPreset(KepikAccent.Moss.label, it) },
    KepikAccent.Ember.seedArgbLong()?.let { SeedPreset(KepikAccent.Ember.label, it) },
    KepikAccent.Rose.seedArgbLong()?.let { SeedPreset(KepikAccent.Rose.label, it) },
    SeedPreset("Kepik teal", 0xFF00668A),
  )

/** The seed to persist for a PC accent; null when the accent is unknown. */
fun seedForAccent(accent: KepikAccent?): Long? =
  when {
    accent == null -> null
    accent.isDynamic -> PC_SYSTEM_SEED
    else -> accent.seedArgbLong()
  }

data class PcThemeResolution(
  val seedColor: Long,
  val usedFallback: Boolean,
  val note: String?,
  val displayMode: dev.kepik.mobile.data.DisplayThemeMode? = null,
  val colorStyle: String? = null,
)

/**
 * Maps a `theme` result to the value persisted as `seedColor`.
 *
 * A missing/unknown accent, or `source` equal to `default`/`invalid`, is a fallback: Lagoon,
 * with the one-line note the sheet shows.
 */
fun resolvePcTheme(
  accentKey: String?,
  source: String?,
  dark: Boolean? = null,
  colorStyle: String? = null,
): PcThemeResolution {
  val normalizedSource = source?.trim()?.lowercase()
  val resolvedDisplay =
    when (dark) {
      true -> dev.kepik.mobile.data.DisplayThemeMode.Dark
      false -> dev.kepik.mobile.data.DisplayThemeMode.Light
      null -> null
    }
  val resolvedStyle =
    colorStyle?.trim()?.lowercase()?.takeIf {
      it in setOf("tonal", "expressive", "vibrant", "monochrome")
    }
  val accent = KepikAccent.entries.firstOrNull { it.key.equals(accentKey?.trim(), ignoreCase = true) }
  if (accent == null || normalizedSource == "default" || normalizedSource == "invalid") {
    val lagoon = KepikAccent.Lagoon.seedArgbLong() ?: 0xFF008993
    return PcThemeResolution(
      seedColor = lagoon,
      usedFallback = true,
      note = pcFallbackNote(),
      displayMode = resolvedDisplay,
      colorStyle = resolvedStyle,
    )
  }
  val seed = seedForAccent(accent) ?: PC_SYSTEM_SEED
  return PcThemeResolution(
    seedColor = seed,
    usedFallback = false,
    note = null,
    displayMode = resolvedDisplay,
    colorStyle = resolvedStyle,
  )
}

/** True when the persisted PC theme means dynamic color rather than a fixed seed. */
fun isPcDynamic(seedColor: Long): Boolean = seedColor == PC_SYSTEM_SEED
