package dev.kepik.mobile.ui.theme

import android.animation.ValueAnimator
import androidx.compose.animation.core.FiniteAnimationSpec
import androidx.compose.material3.ExperimentalMaterial3ExpressiveApi
import androidx.compose.material3.MotionScheme
import androidx.compose.runtime.Composable
import androidx.compose.runtime.compositionLocalOf
import androidx.compose.runtime.rememberCoroutineScope
import androidx.compose.ui.MotionDurationScale
import androidx.compose.ui.platform.LocalInspectionMode

val LocalReducedMotionOverride = compositionLocalOf { false }

/**
 * Motion for an instrument: backed by Material 3 Expressive's [MotionScheme.expressive].
 *
 * Exposes both the `MotionScheme` instance (applied in `MaterialExpressiveTheme`) and typed
 * spring presets (`fastSpatial`, `defaultSpatial`, `slowSpatial`, `fastEffects`, `defaultEffects`,
 * `slowEffects`), while preserving the existing `Float` specs for backwards compatibility.
 */
@OptIn(ExperimentalMaterial3ExpressiveApi::class)
object KepikMotion {
    /**
     * One live-indicator pulse for the whole app. Connection pills, status chips and the running
     * dot all use this duration; do not add a second cadence.
     */
    const val LivePulseMillis = 1200

    val expressiveScheme: MotionScheme = MotionScheme.expressive()

    val FastSpatial: FiniteAnimationSpec<Float> = expressiveScheme.fastSpatialSpec()
    val DefaultSpatial: FiniteAnimationSpec<Float> = expressiveScheme.defaultSpatialSpec()
    val SlowSpatial: FiniteAnimationSpec<Float> = expressiveScheme.slowSpatialSpec()
    val FastEffects: FiniteAnimationSpec<Float> = expressiveScheme.fastEffectsSpec()
    val DefaultEffects: FiniteAnimationSpec<Float> = expressiveScheme.defaultEffectsSpec()
    val SlowEffects: FiniteAnimationSpec<Float> = expressiveScheme.slowEffectsSpec()

    /** Finger-down/up state-layer and press transitions. */
    val Press: FiniteAnimationSpec<Float> = DefaultEffects

    /** Release back to rest. */
    val Release: FiniteAnimationSpec<Float> = DefaultSpatial

    /** Opening a card, a sheet, a disclosure. */
    val Expand: FiniteAnimationSpec<Float> = DefaultSpatial

    /** Closing what [Expand] opened. */
    val Collapse: FiniteAnimationSpec<Float> = FastEffects

    /** Route and shared-element transitions. */
    val Screen: FiniteAnimationSpec<Float> = SlowSpatial

    fun <T> fastSpatial(): FiniteAnimationSpec<T> = expressiveScheme.fastSpatialSpec()

    fun <T> defaultSpatial(): FiniteAnimationSpec<T> = expressiveScheme.defaultSpatialSpec()

    fun <T> slowSpatial(): FiniteAnimationSpec<T> = expressiveScheme.slowSpatialSpec()

    fun <T> fastEffects(): FiniteAnimationSpec<T> = expressiveScheme.fastEffectsSpec()

    fun <T> defaultEffects(): FiniteAnimationSpec<T> = expressiveScheme.defaultEffectsSpec()

    fun <T> slowEffects(): FiniteAnimationSpec<T> = expressiveScheme.slowEffectsSpec()

    fun <T> press(): FiniteAnimationSpec<T> = fastSpatial()

    fun <T> expand(): FiniteAnimationSpec<T> = defaultSpatial()

    fun <T> screen(): FiniteAnimationSpec<T> = slowSpatial()
}

/**
 * True when decorative motion must be still: preview, system animators disabled, or the
 * composition's [MotionDurationScale] set to zero.
 */
@Composable
fun rememberReducedMotion(): Boolean {
    if (LocalInspectionMode.current) return true
    if (LocalReducedMotionOverride.current) return true
    val scope = rememberCoroutineScope()
    val scaleFactor = scope.coroutineContext[MotionDurationScale]?.scaleFactor ?: 1f
    return scaleFactor == 0f || !ValueAnimator.areAnimatorsEnabled()
}
