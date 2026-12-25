package dev.kepik.mobile.ui.theme

import androidx.compose.material3.ColorScheme
import androidx.compose.material3.darkColorScheme
import androidx.compose.material3.lightColorScheme
import androidx.compose.runtime.Composable
import androidx.compose.runtime.remember
import androidx.compose.ui.graphics.Color
import androidx.compose.ui.graphics.toArgb
import com.materialkolor.dynamiccolor.ColorSpec
import com.materialkolor.dynamiccolor.DynamicScheme
import com.materialkolor.hct.Hct
import com.materialkolor.scheme.SchemeExpressive
import com.materialkolor.scheme.SchemeMonochrome
import com.materialkolor.scheme.SchemeTonalSpot
import com.materialkolor.scheme.SchemeVibrant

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

/** Palette styles matching Kepik Desktop's ColorStyle presets. */
enum class KepikColorStyle(val wire: String) {
    Tonal("tonal"),
    Expressive("expressive"),
    Vibrant("vibrant"),
    Monochrome("monochrome"),
    ;

    companion object {
        fun fromWire(value: String?): KepikColorStyle =
            when (value?.trim()?.lowercase()) {
                "expressive" -> Expressive
                "vibrant" -> Vibrant
                "monochrome", "mono" -> Monochrome
                else -> Tonal
            }
    }
}

/**
 * Builds a full tonal set from one seed using Google Material Color Utilities
 * (Spec 2025, Phone platform) in the requested [style].
 *
 * Deterministic: same seed + mode + style, same 48 opaque ARGB colors.
 */
internal fun kepikTones(
    seedArgb: Int,
    dark: Boolean,
    style: KepikColorStyle = KepikColorStyle.Tonal,
): Map<ColorRole, Int> {
    val hct = Hct.fromInt(seedArgb)
    val scheme: DynamicScheme = when (style) {
        KepikColorStyle.Tonal -> SchemeTonalSpot(
            sourceColorHct = hct,
            isDark = dark,
            contrastLevel = 0.0,
            specVersion = ColorSpec.SpecVersion.SPEC_2025,
            platform = DynamicScheme.Platform.PHONE,
        )
        KepikColorStyle.Expressive -> SchemeExpressive(
            sourceColorHct = hct,
            isDark = dark,
            contrastLevel = 0.0,
            specVersion = ColorSpec.SpecVersion.SPEC_2025,
            platform = DynamicScheme.Platform.PHONE,
        )
        KepikColorStyle.Vibrant -> SchemeVibrant(
            sourceColorHct = hct,
            isDark = dark,
            contrastLevel = 0.0,
            specVersion = ColorSpec.SpecVersion.SPEC_2025,
            platform = DynamicScheme.Platform.PHONE,
        )
        KepikColorStyle.Monochrome -> SchemeMonochrome(
            sourceColorHct = hct,
            isDark = dark,
            contrastLevel = 0.0,
            specVersion = ColorSpec.SpecVersion.SPEC_2021,
            platform = DynamicScheme.Platform.PHONE,
        )
    }

    return mapOf(
        ColorRole.Primary to scheme.primary,
        ColorRole.OnPrimary to scheme.onPrimary,
        ColorRole.PrimaryContainer to scheme.primaryContainer,
        ColorRole.OnPrimaryContainer to scheme.onPrimaryContainer,
        ColorRole.InversePrimary to scheme.inversePrimary,
        ColorRole.Secondary to scheme.secondary,
        ColorRole.OnSecondary to scheme.onSecondary,
        ColorRole.SecondaryContainer to scheme.secondaryContainer,
        ColorRole.OnSecondaryContainer to scheme.onSecondaryContainer,
        ColorRole.Tertiary to scheme.tertiary,
        ColorRole.OnTertiary to scheme.onTertiary,
        ColorRole.TertiaryContainer to scheme.tertiaryContainer,
        ColorRole.OnTertiaryContainer to scheme.onTertiaryContainer,
        ColorRole.Error to scheme.error,
        ColorRole.OnError to scheme.onError,
        ColorRole.ErrorContainer to scheme.errorContainer,
        ColorRole.OnErrorContainer to scheme.onErrorContainer,
        ColorRole.Background to scheme.background,
        ColorRole.OnBackground to scheme.onBackground,
        ColorRole.Surface to scheme.surface,
        ColorRole.OnSurface to scheme.onSurface,
        ColorRole.SurfaceVariant to scheme.surfaceVariant,
        ColorRole.OnSurfaceVariant to scheme.onSurfaceVariant,
        ColorRole.SurfaceTint to scheme.surfaceTint,
        ColorRole.InverseSurface to scheme.inverseSurface,
        ColorRole.InverseOnSurface to scheme.inverseOnSurface,
        ColorRole.Outline to scheme.outline,
        ColorRole.OutlineVariant to scheme.outlineVariant,
        ColorRole.Scrim to scheme.scrim,
        ColorRole.SurfaceBright to scheme.surfaceBright,
        ColorRole.SurfaceDim to scheme.surfaceDim,
        ColorRole.SurfaceContainer to scheme.surfaceContainer,
        ColorRole.SurfaceContainerHigh to scheme.surfaceContainerHigh,
        ColorRole.SurfaceContainerHighest to scheme.surfaceContainerHighest,
        ColorRole.SurfaceContainerLow to scheme.surfaceContainerLow,
        ColorRole.SurfaceContainerLowest to scheme.surfaceContainerLowest,
        ColorRole.PrimaryFixed to scheme.primaryFixed,
        ColorRole.PrimaryFixedDim to scheme.primaryFixedDim,
        ColorRole.OnPrimaryFixed to scheme.onPrimaryFixed,
        ColorRole.OnPrimaryFixedVariant to scheme.onPrimaryFixedVariant,
        ColorRole.SecondaryFixed to scheme.secondaryFixed,
        ColorRole.SecondaryFixedDim to scheme.secondaryFixedDim,
        ColorRole.OnSecondaryFixed to scheme.onSecondaryFixed,
        ColorRole.OnSecondaryFixedVariant to scheme.onSecondaryFixedVariant,
        ColorRole.TertiaryFixed to scheme.tertiaryFixed,
        ColorRole.TertiaryFixedDim to scheme.tertiaryFixedDim,
        ColorRole.OnTertiaryFixed to scheme.onTertiaryFixed,
        ColorRole.OnTertiaryFixedVariant to scheme.onTertiaryFixedVariant,
    )
}

/** Maps the generated tonal set onto a Material 3 [ColorScheme]. */
fun seedColorScheme(
    seed: Color,
    dark: Boolean,
    style: KepikColorStyle = KepikColorStyle.Tonal,
): ColorScheme {
    val tones = kepikTones(seed.toArgb(), dark, style)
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
fun rememberSeedScheme(
    seed: Color,
    dark: Boolean,
    style: KepikColorStyle = KepikColorStyle.Tonal,
): ColorScheme =
    remember(seed, dark, style) { seedColorScheme(seed, dark, style) }
