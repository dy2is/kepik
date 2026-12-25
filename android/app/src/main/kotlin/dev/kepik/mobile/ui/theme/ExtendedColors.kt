package dev.kepik.mobile.ui.theme

import androidx.compose.material3.ColorScheme
import androidx.compose.material3.MaterialTheme
import androidx.compose.runtime.Composable
import androidx.compose.runtime.Immutable
import androidx.compose.runtime.ReadOnlyComposable
import androidx.compose.runtime.staticCompositionLocalOf
import androidx.compose.ui.graphics.Color
import androidx.compose.ui.graphics.toArgb
import com.materialkolor.blend.Blend
import com.materialkolor.hct.Hct

/**
 * Semantic extended color roles that Material 3's [ColorScheme] does not model directly:
 * connection/verification status (`success`, `warning`), unified diff semantics, and hairline
 * dividers. All tones are perceptually calibrated via OKLCH for >= 4.5:1 foreground contrast.
 */
@Immutable
data class KepikExtendedColors(
    val success: Color,
    val onSuccess: Color,
    val successContainer: Color,
    val onSuccessContainer: Color,
    val warning: Color,
    val onWarning: Color,
    val warningContainer: Color,
    val onWarningContainer: Color,
    val diffAddedBg: Color,
    val diffAddedFg: Color,
    val diffRemovedBg: Color,
    val diffRemovedFg: Color,
    val diffHunkBg: Color,
    val diffHunkFg: Color,
    val hairline: Color,
)

/** Pure JVM-testable extended role palette in ARGB ints. */
internal enum class ExtendedColorRole {
    Success,
    OnSuccess,
    SuccessContainer,
    OnSuccessContainer,
    Warning,
    OnWarning,
    WarningContainer,
    OnWarningContainer,
    DiffAddedBg,
    DiffAddedFg,
    DiffRemovedBg,
    DiffRemovedFg,
    DiffHunkBg,
    DiffHunkFg,
}

internal fun kepikExtendedTones(dark: Boolean): Map<ExtendedColorRole, Int> {
    val successHue = 152.0
    val warningHue = 72.0
    val addedHue = 150.0
    val removedHue = 24.0
    val hunkHue = 238.0

    return if (dark) {
        mapOf(
            ExtendedColorRole.Success to toneArgb(successHue, 0.125, 78.0),
            ExtendedColorRole.OnSuccess to toneArgb(successHue, 0.10, 16.0),
            ExtendedColorRole.SuccessContainer to toneArgb(successHue, 0.08, 25.0),
            ExtendedColorRole.OnSuccessContainer to toneArgb(successHue, 0.08, 92.0),
            ExtendedColorRole.Warning to toneArgb(warningHue, 0.13, 80.0),
            ExtendedColorRole.OnWarning to toneArgb(warningHue, 0.10, 16.0),
            ExtendedColorRole.WarningContainer to toneArgb(warningHue, 0.08, 26.0),
            ExtendedColorRole.OnWarningContainer to toneArgb(warningHue, 0.085, 92.0),
            ExtendedColorRole.DiffAddedBg to toneArgb(addedHue, 0.055, 20.0),
            ExtendedColorRole.DiffAddedFg to toneArgb(addedHue, 0.115, 84.0),
            ExtendedColorRole.DiffRemovedBg to toneArgb(removedHue, 0.055, 20.0),
            ExtendedColorRole.DiffRemovedFg to toneArgb(removedHue, 0.125, 84.0),
            ExtendedColorRole.DiffHunkBg to toneArgb(hunkHue, 0.045, 22.0),
            ExtendedColorRole.DiffHunkFg to toneArgb(hunkHue, 0.095, 82.0),
        )
    } else {
        mapOf(
            ExtendedColorRole.Success to toneArgb(successHue, 0.13, 38.0),
            ExtendedColorRole.OnSuccess to toneArgb(successHue, 0.01, 100.0),
            ExtendedColorRole.SuccessContainer to toneArgb(successHue, 0.075, 92.0),
            ExtendedColorRole.OnSuccessContainer to toneArgb(successHue, 0.10, 14.0),
            ExtendedColorRole.Warning to toneArgb(warningHue, 0.13, 45.0),
            ExtendedColorRole.OnWarning to toneArgb(warningHue, 0.01, 100.0),
            ExtendedColorRole.WarningContainer to toneArgb(warningHue, 0.085, 91.0),
            ExtendedColorRole.OnWarningContainer to toneArgb(warningHue, 0.10, 16.0),
            ExtendedColorRole.DiffAddedBg to toneArgb(addedHue, 0.045, 94.0),
            ExtendedColorRole.DiffAddedFg to toneArgb(addedHue, 0.13, 28.0),
            ExtendedColorRole.DiffRemovedBg to toneArgb(removedHue, 0.045, 94.0),
            ExtendedColorRole.DiffRemovedFg to toneArgb(removedHue, 0.15, 32.0),
            ExtendedColorRole.DiffHunkBg to toneArgb(hunkHue, 0.035, 92.0),
            ExtendedColorRole.DiffHunkFg to toneArgb(hunkHue, 0.10, 34.0),
        )
    }
}

fun kepikExtendedColors(
    dark: Boolean,
    hairline: Color = Color(toneArgb(200.0, 0.01, if (dark) 30.0 else 80.0)).copy(alpha = 0.50f),
): KepikExtendedColors {
    val tones = kepikExtendedTones(dark)
    fun role(r: ExtendedColorRole): Color = Color(tones.getValue(r))
    return KepikExtendedColors(
        success = role(ExtendedColorRole.Success),
        onSuccess = role(ExtendedColorRole.OnSuccess),
        successContainer = role(ExtendedColorRole.SuccessContainer),
        onSuccessContainer = role(ExtendedColorRole.OnSuccessContainer),
        warning = role(ExtendedColorRole.Warning),
        onWarning = role(ExtendedColorRole.OnWarning),
        warningContainer = role(ExtendedColorRole.WarningContainer),
        onWarningContainer = role(ExtendedColorRole.OnWarningContainer),
        diffAddedBg = role(ExtendedColorRole.DiffAddedBg),
        diffAddedFg = role(ExtendedColorRole.DiffAddedFg),
        diffRemovedBg = role(ExtendedColorRole.DiffRemovedBg),
        diffRemovedFg = role(ExtendedColorRole.DiffRemovedFg),
        diffHunkBg = role(ExtendedColorRole.DiffHunkBg),
        diffHunkFg = role(ExtendedColorRole.DiffHunkFg),
        hairline = hairline,
    )
}

fun kepikExtendedColors(colorScheme: ColorScheme, dark: Boolean): KepikExtendedColors {
    val harmonized = Hct.fromInt(
        Blend.harmonize(0xFF196449.toInt(), colorScheme.primary.toArgb()),
    )
    val success = Color(harmonized.withTone(if (dark) 78.0 else 38.0).toInt())
    return kepikExtendedColors(
        dark = dark,
        hairline = colorScheme.outlineVariant.copy(alpha = if (dark) 0.55f else 0.65f),
    ).copy(
        success = success,
    )
}

val LocalKepikColors = staticCompositionLocalOf { kepikExtendedColors(dark = false) }

val MaterialTheme.kepikColors: KepikExtendedColors
    @Composable
    @ReadOnlyComposable
    get() = LocalKepikColors.current
