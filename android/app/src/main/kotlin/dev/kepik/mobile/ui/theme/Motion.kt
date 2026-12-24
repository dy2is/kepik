package dev.kepik.mobile.ui.theme

import android.animation.ValueAnimator
import androidx.compose.animation.core.FiniteAnimationSpec
import androidx.compose.animation.core.spring
import androidx.compose.runtime.Composable
import androidx.compose.runtime.rememberCoroutineScope
import androidx.compose.ui.MotionDurationScale
import androidx.compose.ui.platform.LocalInspectionMode

/**
 * Motion for an instrument: fast, physical, never floaty.
 *
 * Material 3 1.4.0 (the version the Compose BOM resolves) keeps `MotionScheme`,
 * `MotionScheme.expressive()` and `MaterialExpressiveTheme` internal to the library, so we ship
 * the Expressive spring set ourselves. The pairs are the AndroidX Expressive tokens from the
 * Material 3 field guide (`motion.md`): damping ratio ζ and stiffness k.
 *
 * | Token | ζ | k | Use |
 * |---|---:|---:|---|
 * | fast spatial | 0.60 | 800 | thumb travel, small local moves |
 * | default spatial | 0.80 | 380 | sheet travel, container expansion |
 * | slow spatial | 0.80 | 200 | full-screen expansion |
 * | fast effects | 1.00 | 3800 | tint, state layer |
 * | default effects | 1.00 | 1600 | opacity, press cue |
 * | slow effects | 1.00 | 800 | large fades |
 *
 * [Press] is deliberately critically damped: a control should acknowledge input without the
 * radius or ink rebounding (the desktop makes the same adaptation).
 */
object KepikMotion {
    /**
     * One live-indicator pulse for the whole app. Connection pills, status chips and the running
     * dot all use this duration; do not add a second cadence.
     */
    const val LivePulseMillis = 1200

    val FastSpatial: FiniteAnimationSpec<Float> = spring(dampingRatio = 0.60f, stiffness = 800f)
    val DefaultSpatial: FiniteAnimationSpec<Float> = spring(dampingRatio = 0.80f, stiffness = 380f)
    val SlowSpatial: FiniteAnimationSpec<Float> = spring(dampingRatio = 0.80f, stiffness = 200f)
    val FastEffects: FiniteAnimationSpec<Float> = spring(dampingRatio = 1.00f, stiffness = 3800f)
    val DefaultEffects: FiniteAnimationSpec<Float> = spring(dampingRatio = 1.00f, stiffness = 1600f)
    val SlowEffects: FiniteAnimationSpec<Float> = spring(dampingRatio = 1.00f, stiffness = 800f)

    /** Finger-down/up scale and state-layer change. Critically damped. */
    val Press: FiniteAnimationSpec<Float> = DefaultEffects

    /** Release back to rest. */
    val Release: FiniteAnimationSpec<Float> = DefaultSpatial

    /** Opening a card, a sheet, a disclosure. */
    val Expand: FiniteAnimationSpec<Float> = DefaultSpatial

    /** Closing what [Expand] opened. */
    val Collapse: FiniteAnimationSpec<Float> = FastEffects

    /** Route and shared-element transitions. */
    val Screen: FiniteAnimationSpec<Float> = SlowSpatial

    fun <T> press(): FiniteAnimationSpec<T> = spring(dampingRatio = 1.00f, stiffness = 1600f)

    fun <T> expand(): FiniteAnimationSpec<T> = spring(dampingRatio = 0.80f, stiffness = 380f)

    fun <T> screen(): FiniteAnimationSpec<T> = spring(dampingRatio = 0.80f, stiffness = 200f)
}

/**
 * True when decorative motion must be still: preview, system animators disabled, or the
 * composition's [MotionDurationScale] set to zero. Compose 1.10 has no `LocalMotionDurationScale`
 * composition local; reading the scale from the remembered coroutine scope is the equivalent
 * public path, with `ValueAnimator.areAnimatorsEnabled()` as the Android fallback.
 */
@Composable
fun rememberReducedMotion(): Boolean {
    if (LocalInspectionMode.current) return true
    val scope = rememberCoroutineScope()
    val scaleFactor = scope.coroutineContext[MotionDurationScale]?.scaleFactor ?: 1f
    return scaleFactor == 0f || !ValueAnimator.areAnimatorsEnabled()
}
