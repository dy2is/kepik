package dev.kepik.mobile.ui.theme

import kotlin.math.PI
import kotlin.math.atan2
import kotlin.math.cbrt
import kotlin.math.cos
import kotlin.math.hypot
import kotlin.math.max
import kotlin.math.min
import kotlin.math.pow
import kotlin.math.roundToInt
import kotlin.math.sin

/**
 * Deterministic tonal math for the Kepik seed palette.
 *
 * The Material color utilities are not on the classpath, so this file implements the small part we
 * need in pure Kotlin: sRGB -> OKLab/OKLCH, a CIE L* tone curve, chroma reduction into sRGB gamut,
 * and WCAG contrast. It has no Compose or Android imports, which keeps it unit-testable on the JVM.
 *
 * Tones follow the Material 3 convention (0 = black, 100 = white, L* in CIE terms). OKLab lightness
 * is derived from the CIE tone through relative luminance, so a "tone 40" here is perceptually the
 * same lightness as a Material tone 40.
 */
internal data class Oklch(val lightness: Double, val chroma: Double, val hue: Double)

/** CIE L* (Material tone) -> relative luminance Y. */
internal fun toneToLuminance(tone: Double): Double {
    val lStar = tone.coerceIn(0.0, 100.0)
    return if (lStar <= 8.0) lStar / 903.3 else ((lStar + 16.0) / 116.0).pow(3.0)
}

/** CIE L* (Material tone) -> OKLab lightness. Neutral colors satisfy L_ok = cbrt(Y). */
internal fun toneToOklabLightness(tone: Double): Double =
    cbrt(toneToLuminance(tone)).coerceIn(0.0, 1.0)

/** Builds an opaque ARGB color from an OKLCH triplet, reducing chroma until it fits sRGB. */
internal fun oklchToArgb(lightness: Double, chroma: Double, hueDegrees: Double): Int {
    val l = lightness.coerceIn(0.0, 1.0)
    val hue = normalizeHue(hueDegrees)
    var c = max(0.0, chroma)
    if (!isInGamut(oklchToLinearRgb(l, c, hue))) {
        var low = 0.0
        var high = c
        repeat(20) {
            val mid = (low + high) / 2.0
            if (isInGamut(oklchToLinearRgb(l, mid, hue))) low = mid else high = mid
        }
        c = low
    }
    return packArgb(oklchToLinearRgb(l, c, hue))
}

/** Convenience: Material tone (0..100) plus a fixed hue/chroma. */
internal fun toneArgb(hueDegrees: Double, chroma: Double, tone: Double): Int =
    oklchToArgb(toneToOklabLightness(tone), chroma, hueDegrees)

/** Converts an opaque ARGB color to OKLCH. Hue is in degrees, normalized to 0..360. */
internal fun argbToOklch(argb: Int): Oklch {
    val r = srgbToLinear(((argb shr 16) and 0xFF) / 255.0)
    val g = srgbToLinear(((argb shr 8) and 0xFF) / 255.0)
    val b = srgbToLinear((argb and 0xFF) / 255.0)

    val l = 0.4122214708 * r + 0.5363325363 * g + 0.0514459929 * b
    val m = 0.2119034982 * r + 0.6806995451 * g + 0.1073969566 * b
    val s = 0.0883024619 * r + 0.2817188376 * g + 0.6299787005 * b

    val lRoot = cbrt(l)
    val mRoot = cbrt(m)
    val sRoot = cbrt(s)

    val okL = 0.2104542553 * lRoot + 0.7936177850 * mRoot - 0.0040720468 * sRoot
    val okA = 1.9779984951 * lRoot - 2.4285922050 * mRoot + 0.4505937099 * sRoot
    val okB = 0.0259040371 * lRoot + 0.7827717662 * mRoot - 0.8086757660 * sRoot

    return Oklch(
        lightness = okL.coerceIn(0.0, 1.0),
        chroma = hypot(okA, okB),
        hue = normalizeHue(atan2(okB, okA) * 180.0 / PI),
    )
}

/** WCAG 2.1 relative luminance of an opaque ARGB color. */
internal fun relativeLuminance(argb: Int): Double {
    val r = srgbToLinear(((argb shr 16) and 0xFF) / 255.0)
    val g = srgbToLinear(((argb shr 8) and 0xFF) / 255.0)
    val b = srgbToLinear((argb and 0xFF) / 255.0)
    return 0.2126 * r + 0.7152 * g + 0.0722 * b
}

/** CIE L* (0..100) of an opaque ARGB color; the inverse of [toneToLuminance]. */
internal fun argbTone(argb: Int): Double {
    val y = relativeLuminance(argb)
    return if (y <= 0.008856) 903.3 * y else 116.0 * cbrt(y) - 16.0
}

/** WCAG contrast ratio, always >= 1. */
internal fun contrastRatio(foreground: Int, background: Int): Double {
    val a = relativeLuminance(foreground)
    val b = relativeLuminance(background)
    val lighter = max(a, b)
    val darker = min(a, b)
    return (lighter + 0.05) / (darker + 0.05)
}

/**
 * Picks opaque black or white, whichever achieves the higher WCAG 2.1 contrast ratio against
 * [backgroundArgb]. Ensures swatch checkmarks and glyphs stay legible on light or bright seeds.
 */
internal fun contrastOnArgb(backgroundArgb: Int): Int {
    val black = 0xFF000000.toInt()
    val white = 0xFFFFFFFF.toInt()
    return if (contrastRatio(black, backgroundArgb) >= contrastRatio(white, backgroundArgb)) {
        black
    } else {
        white
    }
}

private fun normalizeHue(hueDegrees: Double): Double {
    val wrapped = hueDegrees % 360.0
    return if (wrapped < 0.0) wrapped + 360.0 else wrapped
}

private fun srgbToLinear(channel: Double): Double =
    if (channel <= 0.04045) channel / 12.92 else ((channel + 0.055) / 1.055).pow(2.4)

private fun linearToSrgb(channel: Double): Double =
    if (channel <= 0.0031308) 12.92 * channel else 1.055 * channel.pow(1.0 / 2.4) - 0.055

private fun oklchToLinearRgb(lightness: Double, chroma: Double, hueDegrees: Double): DoubleArray {
    val h = hueDegrees * PI / 180.0
    val a = chroma * cos(h)
    val b = chroma * sin(h)

    val lRoot = lightness + 0.3963377774 * a + 0.2158037573 * b
    val mRoot = lightness - 0.1055613458 * a - 0.0638541728 * b
    val sRoot = lightness - 0.0894841775 * a - 1.2914855480 * b

    val l = lRoot * lRoot * lRoot
    val m = mRoot * mRoot * mRoot
    val s = sRoot * sRoot * sRoot

    return doubleArrayOf(
        4.0767416621 * l - 3.3077115913 * m + 0.2309699292 * s,
        -1.2684380046 * l + 2.6097574011 * m - 0.3413193965 * s,
        -0.0041960863 * l - 0.7034186147 * m + 1.7076147010 * s,
    )
}

private fun isInGamut(linearRgb: DoubleArray): Boolean =
    linearRgb.all { it.isFinite() && it >= -0.0001 && it <= 1.0001 }

private fun packArgb(linearRgb: DoubleArray): Int {
    fun channel(value: Double): Int = (linearToSrgb(value).coerceIn(0.0, 1.0) * 255.0).roundToInt()
    val r = channel(linearRgb[0])
    val g = channel(linearRgb[1])
    val b = channel(linearRgb[2])
    return (0xFF shl 24) or (r shl 16) or (g shl 8) or b
}
