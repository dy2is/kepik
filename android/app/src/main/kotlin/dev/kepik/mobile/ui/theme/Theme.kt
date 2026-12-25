package dev.kepik.mobile.ui.theme

import android.app.Activity
import android.content.Context
import android.content.ContextWrapper
import android.os.Build
import androidx.compose.foundation.isSystemInDarkTheme
import androidx.compose.material3.ColorScheme
import androidx.compose.material3.ExperimentalMaterial3ExpressiveApi
import androidx.compose.material3.MaterialExpressiveTheme
import androidx.compose.material3.MotionScheme
import androidx.compose.material3.dynamicDarkColorScheme
import androidx.compose.material3.dynamicLightColorScheme
import androidx.compose.runtime.Composable
import androidx.compose.runtime.CompositionLocalProvider
import androidx.compose.runtime.ReadOnlyComposable
import androidx.compose.runtime.SideEffect
import androidx.compose.runtime.remember
import androidx.compose.ui.graphics.Color
import androidx.compose.ui.platform.LocalContext
import androidx.compose.ui.platform.LocalInspectionMode
import androidx.compose.ui.platform.LocalView
import androidx.core.view.WindowCompat

/** Which palette the app asks for. `Dynamic` falls back to the seed when the OS is too old. */
enum class ThemeMode {
    Dynamic,
    Seed,
}

/**
 * The Kepik theme, built on Material 3 Expressive (`MaterialExpressiveTheme` +
 * `MotionScheme.expressive()`) and providing [KepikExtendedColors] via `KepikTheme.colors` (and
 * `MaterialTheme.kepikColors`).
 *
 * Call as a composable function `KepikTheme(...) { ... }` or read `KepikTheme.colors`.
 */
object KepikTheme {
    val colors: KepikExtendedColors
        @Composable
        @ReadOnlyComposable
        get() = LocalKepikColors.current

    /**
     * - [ThemeMode.Dynamic] uses the phone's wallpaper palette on Android 12+.
     * - [ThemeMode.Seed] generates a full tonal scheme from [seed] (default: Lagoon).
     */
    @Composable
    operator fun invoke(
        mode: ThemeMode,
        seed: Color?,
        darkTheme: Boolean = isSystemInDarkTheme(),
        colorStyle: KepikColorStyle = KepikColorStyle.Tonal,
        reduceMotion: Boolean = false,
        content: @Composable () -> Unit,
    ) {
        val dynamicAvailable = Build.VERSION.SDK_INT >= Build.VERSION_CODES.S
        val colorScheme: ColorScheme = if (mode == ThemeMode.Dynamic && dynamicAvailable) {
            val context = LocalContext.current
            if (darkTheme) dynamicDarkColorScheme(context) else dynamicLightColorScheme(context)
        } else {
            rememberSeedScheme(seed ?: KepikAccent.Default.seedOrFallback(), darkTheme, colorStyle)
        }

        invoke(
            colorScheme = colorScheme,
            darkTheme = darkTheme,
            reduceMotion = reduceMotion,
            content = content,
        )
    }

    /**
     * Convenience overload for the accent picker: [KepikAccent.System] means dynamic, every other
     * accent is a seed.
     */
    @Composable
    operator fun invoke(
        accent: KepikAccent,
        darkTheme: Boolean = isSystemInDarkTheme(),
        colorStyle: KepikColorStyle = KepikColorStyle.Tonal,
        reduceMotion: Boolean = false,
        content: @Composable () -> Unit,
    ) {
        invoke(
            mode = if (accent.isDynamic) ThemeMode.Dynamic else ThemeMode.Seed,
            seed = accent.seedOrFallback(),
            darkTheme = darkTheme,
            colorStyle = colorStyle,
            reduceMotion = reduceMotion,
            content = content,
        )
    }

    /** Default theme: Lagoon seed. */
    @Composable
    operator fun invoke(
        darkTheme: Boolean = isSystemInDarkTheme(),
        content: @Composable () -> Unit,
    ) {
        invoke(
            mode = ThemeMode.Seed,
            seed = KepikAccent.Default.seedOrFallback(),
            darkTheme = darkTheme,
            content = content,
        )
    }

    /**
     * Escape hatch for a scheme computed elsewhere (dynamic previews, tests, a daemon-provided
     * palette). Applies Material 3 Expressive motion, shapes, typography, extended colors, and
     * transparent edge-to-edge system bars.
     */
    @OptIn(ExperimentalMaterial3ExpressiveApi::class)
    @Composable
    operator fun invoke(
        colorScheme: ColorScheme,
        darkTheme: Boolean,
        reduceMotion: Boolean = false,
        content: @Composable () -> Unit,
    ) {
        KepikSystemBars(darkTheme = darkTheme)
        val extendedColors = remember(colorScheme, darkTheme) {
            kepikExtendedColors(colorScheme = colorScheme, dark = darkTheme)
        }

        CompositionLocalProvider(
            LocalKepikColors provides extendedColors,
            LocalReducedMotionOverride provides reduceMotion,
        ) {
            MaterialExpressiveTheme(
                colorScheme = colorScheme,
                motionScheme = MotionScheme.expressive(),
                shapes = KepikShapeScale,
                typography = KepikTypography,
                content = content,
            )
        }
    }
}

/**
 * Keeps the status/navigation bar icons readable and the bars themselves transparent.
 */
@Composable
fun KepikSystemBars(darkTheme: Boolean) {
    if (LocalInspectionMode.current) return

    val view = LocalView.current
    if (view.isInEditMode) return

    val window = view.context.findActivity()?.window ?: return
    SideEffect {
        WindowCompat.setDecorFitsSystemWindows(window, false)
        WindowCompat.getInsetsController(window, view).apply {
            isAppearanceLightStatusBars = !darkTheme
            isAppearanceLightNavigationBars = !darkTheme
        }

        @Suppress("DEPRECATION")
        if (Build.VERSION.SDK_INT < Build.VERSION_CODES.VANILLA_ICE_CREAM) {
            window.statusBarColor = android.graphics.Color.TRANSPARENT
            window.navigationBarColor = android.graphics.Color.TRANSPARENT
            if (Build.VERSION.SDK_INT >= Build.VERSION_CODES.Q) {
                window.isStatusBarContrastEnforced = false
                window.isNavigationBarContrastEnforced = false
            }
        }
    }
}

private tailrec fun Context.findActivity(): Activity? = when (this) {
    is Activity -> this
    is ContextWrapper -> baseContext.findActivity()
    else -> null
}
