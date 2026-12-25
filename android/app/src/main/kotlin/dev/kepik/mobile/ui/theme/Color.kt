package dev.kepik.mobile.ui.theme

import androidx.compose.material3.ColorScheme
import androidx.compose.material3.darkColorScheme
import androidx.compose.material3.lightColorScheme
import androidx.compose.runtime.Composable
import androidx.compose.runtime.remember
import androidx.compose.ui.graphics.Color
import androidx.compose.ui.graphics.toArgb

/**
 * The accent presets shared with the desktop app.
 *
 * The names and RGB seeds are the desktop's presets (`crates/kepik-desktop/src/preferences.rs`):
 * System, Iris, Lagoon, Moss, Ember, Rose. Keep them in sync; a future daemon `theme` RPC can send
 * the same key. [Lagoon] is the fallback when dynamic color is unavailable.
 *
 * [seed] is null only for [System], which means "use the platform dynamic palette".
 */
enum class KepikAccent(
    val key: String,
    val label: String,
    val seedArgb: Int?,
) {
    System("system", "System", null),
    Iris("iris", "Iris", 0xFF4D5FCD.toInt()),
    Lagoon("lagoon", "Lagoon", 0xFF008993.toInt()),
    Moss("moss", "Moss", 0xFF688D39.toInt()),
    Ember("ember", "Ember", 0xFFD05A17.toInt()),
    Rose("rose", "Rose", 0xFFBC3C6E.toInt()),
    ;

    val seed: Color?
        get() = seedArgb?.let(::Color)

    val isDynamic: Boolean
        get() = seedArgb == null

    /** Seed to use when this accent must render a fixed scheme (dynamic unavailable). */
    fun seedOrFallback(): Color = seed ?: KepikFallbackSeed

    companion object {
        val Default: KepikAccent = Lagoon

        /** Stable lookup for persisted keys and a future daemon `theme` RPC. */
        fun fromKey(key: String?): KepikAccent =
            entries.firstOrNull { it.key.equals(key?.trim(), ignoreCase = true) } ?: Default
    }
}

/** Lagoon, the Kepik default seed (0, 137, 147). */
val KepikFallbackSeed: Color = Color(0xFF008993)

/** The original brand teal (#00668A) used by the launcher mark, not by the default scheme. */
val KepikBrandTeal: Color = Color(0xFF00668A)

/**
 * Returns [Color.Black] or [Color.White], whichever achieves higher WCAG 2.1 contrast against [bg].
 * Keeps swatch checkmarks and badges readable on light or vibrant accent seeds.
 */
fun contrastOnColor(bg: Color): Color = Color(contrastOnArgb(bg.toArgb()))

/** Every role the generator fills. Kept as an enum so tests can iterate the whole palette. */
internal enum class ColorRole {
    Primary,
    OnPrimary,
    PrimaryContainer,
    OnPrimaryContainer,
    InversePrimary,
    Secondary,
    OnSecondary,
    SecondaryContainer,
    OnSecondaryContainer,
    Tertiary,
    OnTertiary,
    TertiaryContainer,
    OnTertiaryContainer,
    Error,
    OnError,
    ErrorContainer,
    OnErrorContainer,
    Background,
    OnBackground,
    Surface,
    OnSurface,
    SurfaceVariant,
    OnSurfaceVariant,
    SurfaceTint,
    InverseSurface,
    InverseOnSurface,
    Outline,
    OutlineVariant,
    Scrim,
    SurfaceBright,
    SurfaceDim,
    SurfaceContainer,
    SurfaceContainerHigh,
    SurfaceContainerHighest,
    SurfaceContainerLow,
    SurfaceContainerLowest,
    PrimaryFixed,
    PrimaryFixedDim,
    OnPrimaryFixed,
    OnPrimaryFixedVariant,
    SecondaryFixed,
    SecondaryFixedDim,
    OnSecondaryFixed,
    OnSecondaryFixedVariant,
    TertiaryFixed,
    TertiaryFixedDim,
    OnTertiaryFixed,
    OnTertiaryFixedVariant,
}

/**
 * Builds a full tonal set from one seed.
 *
 * The hue comes from the seed; chroma is derived per role (secondary is quieter, tertiary is a
 * 60-degree analogue, neutrals carry a trace of the hue). Tones are the Material 3 role tones, so
 * the output behaves like a Material scheme. Deterministic: same seed + mode, same 48 colors.
 */
internal fun kepikTones(seedArgb: Int, dark: Boolean): Map<ColorRole, Int> {
    val seed = argbToOklch(seedArgb)
    val hue = seed.hue
    val primaryChroma = seed.chroma.coerceIn(0.06, 0.19)
    // Expressive variant contrast: secondary carries genuine hue chroma with a gentle +18° drift,
    // and tertiary steps out into a vibrant +72° analogue rather than washed-out tones.
    val secondaryHue = hue + 18.0
    val secondaryChroma = (primaryChroma * 0.68).coerceIn(0.055, 0.13)
    val tertiaryHue = hue + 72.0
    val tertiaryChroma = (primaryChroma * 0.92).coerceIn(0.08, 0.17)
    val neutralChroma = 0.007 + primaryChroma * 0.022
    val errorHue = 27.0
    val errorChroma = 0.19

    fun primary(tone: Double) = toneArgb(hue, chromaForTone(primaryChroma, tone), tone)
    fun secondary(tone: Double) = toneArgb(secondaryHue, chromaForTone(secondaryChroma, tone), tone)
    fun tertiary(tone: Double) = toneArgb(tertiaryHue, chromaForTone(tertiaryChroma, tone), tone)
    fun neutral(tone: Double) = toneArgb(hue, neutralChroma, tone)
    fun error(tone: Double) = toneArgb(errorHue, errorChroma, tone)

    // Fixed roles are identical in light and dark, by Material definition.
    val fixed = mapOf(
        ColorRole.PrimaryFixed to primary(90.0),
        ColorRole.PrimaryFixedDim to primary(80.0),
        ColorRole.OnPrimaryFixed to primary(10.0),
        ColorRole.OnPrimaryFixedVariant to primary(30.0),
        ColorRole.SecondaryFixed to secondary(90.0),
        ColorRole.SecondaryFixedDim to secondary(80.0),
        ColorRole.OnSecondaryFixed to secondary(10.0),
        ColorRole.OnSecondaryFixedVariant to secondary(30.0),
        ColorRole.TertiaryFixed to tertiary(90.0),
        ColorRole.TertiaryFixedDim to tertiary(80.0),
        ColorRole.OnTertiaryFixed to tertiary(10.0),
        ColorRole.OnTertiaryFixedVariant to tertiary(30.0),
    )

    val roles = if (dark) {
        mapOf(
            ColorRole.Primary to primary(80.0),
            ColorRole.OnPrimary to primary(20.0),
            ColorRole.PrimaryContainer to primary(30.0),
            ColorRole.OnPrimaryContainer to primary(90.0),
            ColorRole.InversePrimary to primary(40.0),
            ColorRole.Secondary to secondary(80.0),
            ColorRole.OnSecondary to secondary(20.0),
            ColorRole.SecondaryContainer to secondary(30.0),
            ColorRole.OnSecondaryContainer to secondary(90.0),
            ColorRole.Tertiary to tertiary(80.0),
            ColorRole.OnTertiary to tertiary(20.0),
            ColorRole.TertiaryContainer to tertiary(30.0),
            ColorRole.OnTertiaryContainer to tertiary(90.0),
            ColorRole.Error to error(80.0),
            ColorRole.OnError to error(20.0),
            ColorRole.ErrorContainer to error(30.0),
            ColorRole.OnErrorContainer to error(90.0),
            ColorRole.Background to neutral(6.0),
            ColorRole.OnBackground to neutral(90.0),
            ColorRole.Surface to neutral(6.0),
            ColorRole.OnSurface to neutral(90.0),
            ColorRole.SurfaceVariant to neutral(30.0),
            ColorRole.OnSurfaceVariant to neutral(80.0),
            ColorRole.SurfaceTint to primary(80.0),
            ColorRole.InverseSurface to neutral(90.0),
            ColorRole.InverseOnSurface to neutral(20.0),
            ColorRole.Outline to neutral(60.0),
            ColorRole.OutlineVariant to neutral(30.0),
            ColorRole.Scrim to 0xFF000000.toInt(),
            ColorRole.SurfaceBright to neutral(24.0),
            ColorRole.SurfaceDim to neutral(6.0),
            ColorRole.SurfaceContainer to neutral(13.0),
            ColorRole.SurfaceContainerHigh to neutral(17.5),
            ColorRole.SurfaceContainerHighest to neutral(22.0),
            ColorRole.SurfaceContainerLow to neutral(8.5),
            ColorRole.SurfaceContainerLowest to neutral(4.0),
        )
    } else {
        mapOf(
            ColorRole.Primary to primary(40.0),
            ColorRole.OnPrimary to primary(100.0),
            ColorRole.PrimaryContainer to primary(90.0),
            ColorRole.OnPrimaryContainer to primary(10.0),
            ColorRole.InversePrimary to primary(80.0),
            ColorRole.Secondary to secondary(40.0),
            ColorRole.OnSecondary to secondary(100.0),
            ColorRole.SecondaryContainer to secondary(90.0),
            ColorRole.OnSecondaryContainer to secondary(10.0),
            ColorRole.Tertiary to tertiary(40.0),
            ColorRole.OnTertiary to tertiary(100.0),
            ColorRole.TertiaryContainer to tertiary(90.0),
            ColorRole.OnTertiaryContainer to tertiary(10.0),
            ColorRole.Error to error(45.0),
            ColorRole.OnError to error(100.0),
            ColorRole.ErrorContainer to error(90.0),
            ColorRole.OnErrorContainer to error(10.0),
            ColorRole.Background to neutral(98.0),
            ColorRole.OnBackground to neutral(10.0),
            ColorRole.Surface to neutral(98.0),
            ColorRole.OnSurface to neutral(10.0),
            ColorRole.SurfaceVariant to neutral(90.0),
            ColorRole.OnSurfaceVariant to neutral(30.0),
            ColorRole.SurfaceTint to primary(40.0),
            ColorRole.InverseSurface to neutral(20.0),
            ColorRole.InverseOnSurface to neutral(95.0),
            ColorRole.Outline to neutral(50.0),
            ColorRole.OutlineVariant to neutral(80.0),
            ColorRole.Scrim to 0xFF000000.toInt(),
            ColorRole.SurfaceBright to neutral(98.0),
            ColorRole.SurfaceDim to neutral(87.0),
            ColorRole.SurfaceContainer to neutral(91.5),
            ColorRole.SurfaceContainerHigh to neutral(87.0),
            ColorRole.SurfaceContainerHighest to neutral(82.5),
            ColorRole.SurfaceContainerLow to neutral(96.0),
            ColorRole.SurfaceContainerLowest to neutral(100.0),
        )
    }

    return roles + fixed
}

/**
 * Material containers are softer than the primary tone while keeping Expressive vibrancy.
 * Tone-90 containers stay pastel enough for high contrast with tone-10 ink without looking gray.
 */
private fun chromaForTone(base: Double, tone: Double): Double = when {
    tone >= 95.0 -> 0.0
    tone >= 85.0 -> base * 0.66
    tone >= 75.0 -> base * 0.85
    else -> base
}

/** Maps the generated tonal set onto a Material 3 [ColorScheme]. */
fun seedColorScheme(seed: Color, dark: Boolean): ColorScheme {
    val tones = kepikTones(seed.toArgb(), dark)
    fun color(role: ColorRole): Color = Color(tones.getValue(role))

    return if (dark) {
        darkColorScheme(
            primary = color(ColorRole.Primary),
            onPrimary = color(ColorRole.OnPrimary),
            primaryContainer = color(ColorRole.PrimaryContainer),
            onPrimaryContainer = color(ColorRole.OnPrimaryContainer),
            inversePrimary = color(ColorRole.InversePrimary),
            secondary = color(ColorRole.Secondary),
            onSecondary = color(ColorRole.OnSecondary),
            secondaryContainer = color(ColorRole.SecondaryContainer),
            onSecondaryContainer = color(ColorRole.OnSecondaryContainer),
            tertiary = color(ColorRole.Tertiary),
            onTertiary = color(ColorRole.OnTertiary),
            tertiaryContainer = color(ColorRole.TertiaryContainer),
            onTertiaryContainer = color(ColorRole.OnTertiaryContainer),
            background = color(ColorRole.Background),
            onBackground = color(ColorRole.OnBackground),
            surface = color(ColorRole.Surface),
            onSurface = color(ColorRole.OnSurface),
            surfaceVariant = color(ColorRole.SurfaceVariant),
            onSurfaceVariant = color(ColorRole.OnSurfaceVariant),
            surfaceTint = color(ColorRole.SurfaceTint),
            inverseSurface = color(ColorRole.InverseSurface),
            inverseOnSurface = color(ColorRole.InverseOnSurface),
            error = color(ColorRole.Error),
            onError = color(ColorRole.OnError),
            errorContainer = color(ColorRole.ErrorContainer),
            onErrorContainer = color(ColorRole.OnErrorContainer),
            outline = color(ColorRole.Outline),
            outlineVariant = color(ColorRole.OutlineVariant),
            scrim = color(ColorRole.Scrim),
            surfaceBright = color(ColorRole.SurfaceBright),
            surfaceDim = color(ColorRole.SurfaceDim),
            surfaceContainer = color(ColorRole.SurfaceContainer),
            surfaceContainerHigh = color(ColorRole.SurfaceContainerHigh),
            surfaceContainerHighest = color(ColorRole.SurfaceContainerHighest),
            surfaceContainerLow = color(ColorRole.SurfaceContainerLow),
            surfaceContainerLowest = color(ColorRole.SurfaceContainerLowest),
            primaryFixed = color(ColorRole.PrimaryFixed),
            primaryFixedDim = color(ColorRole.PrimaryFixedDim),
            onPrimaryFixed = color(ColorRole.OnPrimaryFixed),
            onPrimaryFixedVariant = color(ColorRole.OnPrimaryFixedVariant),
            secondaryFixed = color(ColorRole.SecondaryFixed),
            secondaryFixedDim = color(ColorRole.SecondaryFixedDim),
            onSecondaryFixed = color(ColorRole.OnSecondaryFixed),
            onSecondaryFixedVariant = color(ColorRole.OnSecondaryFixedVariant),
            tertiaryFixed = color(ColorRole.TertiaryFixed),
            tertiaryFixedDim = color(ColorRole.TertiaryFixedDim),
            onTertiaryFixed = color(ColorRole.OnTertiaryFixed),
            onTertiaryFixedVariant = color(ColorRole.OnTertiaryFixedVariant),
        )
    } else {
        lightColorScheme(
            primary = color(ColorRole.Primary),
            onPrimary = color(ColorRole.OnPrimary),
            primaryContainer = color(ColorRole.PrimaryContainer),
            onPrimaryContainer = color(ColorRole.OnPrimaryContainer),
            inversePrimary = color(ColorRole.InversePrimary),
            secondary = color(ColorRole.Secondary),
            onSecondary = color(ColorRole.OnSecondary),
            secondaryContainer = color(ColorRole.SecondaryContainer),
            onSecondaryContainer = color(ColorRole.OnSecondaryContainer),
            tertiary = color(ColorRole.Tertiary),
            onTertiary = color(ColorRole.OnTertiary),
            tertiaryContainer = color(ColorRole.TertiaryContainer),
            onTertiaryContainer = color(ColorRole.OnTertiaryContainer),
            background = color(ColorRole.Background),
            onBackground = color(ColorRole.OnBackground),
            surface = color(ColorRole.Surface),
            onSurface = color(ColorRole.OnSurface),
            surfaceVariant = color(ColorRole.SurfaceVariant),
            onSurfaceVariant = color(ColorRole.OnSurfaceVariant),
            surfaceTint = color(ColorRole.SurfaceTint),
            inverseSurface = color(ColorRole.InverseSurface),
            inverseOnSurface = color(ColorRole.InverseOnSurface),
            error = color(ColorRole.Error),
            onError = color(ColorRole.OnError),
            errorContainer = color(ColorRole.ErrorContainer),
            onErrorContainer = color(ColorRole.OnErrorContainer),
            outline = color(ColorRole.Outline),
            outlineVariant = color(ColorRole.OutlineVariant),
            scrim = color(ColorRole.Scrim),
            surfaceBright = color(ColorRole.SurfaceBright),
            surfaceDim = color(ColorRole.SurfaceDim),
            surfaceContainer = color(ColorRole.SurfaceContainer),
            surfaceContainerHigh = color(ColorRole.SurfaceContainerHigh),
            surfaceContainerHighest = color(ColorRole.SurfaceContainerHighest),
            surfaceContainerLow = color(ColorRole.SurfaceContainerLow),
            surfaceContainerLowest = color(ColorRole.SurfaceContainerLowest),
            primaryFixed = color(ColorRole.PrimaryFixed),
            primaryFixedDim = color(ColorRole.PrimaryFixedDim),
            onPrimaryFixed = color(ColorRole.OnPrimaryFixed),
            onPrimaryFixedVariant = color(ColorRole.OnPrimaryFixedVariant),
            secondaryFixed = color(ColorRole.SecondaryFixed),
            secondaryFixedDim = color(ColorRole.SecondaryFixedDim),
            onSecondaryFixed = color(ColorRole.OnSecondaryFixed),
            onSecondaryFixedVariant = color(ColorRole.OnSecondaryFixedVariant),
            tertiaryFixed = color(ColorRole.TertiaryFixed),
            tertiaryFixedDim = color(ColorRole.TertiaryFixedDim),
            onTertiaryFixed = color(ColorRole.OnTertiaryFixed),
            onTertiaryFixedVariant = color(ColorRole.OnTertiaryFixedVariant),
        )
    }
}

/** Default light scheme: generated from Lagoon, the Kepik default. */
val KepikLightColorScheme: ColorScheme = seedColorScheme(KepikFallbackSeed, dark = false)

/** Default dark scheme: generated from Lagoon. */
val KepikDarkColorScheme: ColorScheme = seedColorScheme(KepikFallbackSeed, dark = true)

/** Seed override path used by the settings sheet and previews. Deterministic and cheap. */
@Composable
fun rememberSeedScheme(seed: Color, dark: Boolean): ColorScheme =
    remember(seed, dark) { seedColorScheme(seed, dark) }
