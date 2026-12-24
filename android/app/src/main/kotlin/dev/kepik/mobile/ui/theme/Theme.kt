package dev.kepik.mobile.ui.theme

import android.app.Activity
import android.content.Context
import android.content.ContextWrapper
import android.os.Build
import androidx.compose.foundation.isSystemInDarkTheme
import androidx.compose.material3.ColorScheme
import androidx.compose.material3.MaterialTheme
import androidx.compose.material3.dynamicDarkColorScheme
import androidx.compose.material3.dynamicLightColorScheme
import androidx.compose.runtime.Composable
import androidx.compose.runtime.SideEffect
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
 * The Kepik theme.
 *
 * - [ThemeMode.Dynamic] uses the phone's wallpaper palette on Android 12+.
 * - [ThemeMode.Seed] generates a full tonal scheme from [seed] (default: Lagoon).
 * - Kepik type, shapes and expressive motion (Material 3 1.4.0 keeps `MaterialExpressiveTheme`
 *   internal, so the expressive character comes from our tokens and components).
 * - Full-bleed friendly: system bar icon appearance follows the theme and bar colors are forced
 *   transparent here, so the app paints behind the status and navigation bars.
 */
@Composable
fun KepikTheme(
    mode: ThemeMode,
    seed: Color?,
    darkTheme: Boolean = isSystemInDarkTheme(),
    content: @Composable () -> Unit,
) {
    val dynamicAvailable = Build.VERSION.SDK_INT >= Build.VERSION_CODES.S
    val colorScheme: ColorScheme = if (mode == ThemeMode.Dynamic && dynamicAvailable) {
        val context = LocalContext.current
        if (darkTheme) dynamicDarkColorScheme(context) else dynamicLightColorScheme(context)
    } else {
        rememberSeedScheme(seed ?: KepikAccent.Default.seedOrFallback(), darkTheme)
    }

    KepikTheme(colorScheme = colorScheme, darkTheme = darkTheme, content = content)
}

/**
 * Convenience overload for the accent picker: [KepikAccent.System] means dynamic, every other
 * accent is a seed. This is the API the settings sheet should call.
 */
@Composable
fun KepikTheme(
    accent: KepikAccent,
    darkTheme: Boolean = isSystemInDarkTheme(),
    content: @Composable () -> Unit,
) {
    KepikTheme(
        mode = if (accent.isDynamic) ThemeMode.Dynamic else ThemeMode.Seed,
        seed = accent.seedOrFallback(),
        darkTheme = darkTheme,
        content = content,
    )
}

/** Default theme: Lagoon seed (or dynamic when the caller opts in explicitly). */
@Composable
fun KepikTheme(
    darkTheme: Boolean = isSystemInDarkTheme(),
    content: @Composable () -> Unit,
) {
    KepikTheme(
        mode = ThemeMode.Seed,
        seed = KepikAccent.Default.seedOrFallback(),
        darkTheme = darkTheme,
        content = content,
    )
}

/**
 * Escape hatch for a scheme computed elsewhere (dynamic previews, tests, a daemon-provided
 * palette). Still applies the Kepik type, shapes, motion, and system-bar behavior.
 */
@Composable
fun KepikTheme(
    colorScheme: ColorScheme,
    darkTheme: Boolean,
    content: @Composable () -> Unit,
) {
    KepikSystemBars(darkTheme = darkTheme)

    MaterialTheme(
        colorScheme = colorScheme,
        shapes = KepikShapeScale,
        typography = KepikTypography,
        content = content,
    )
}

/**
 * Keeps the status/navigation bar icons readable and the bars themselves transparent.
 *
 * `enableEdgeToEdge()` in the activity already lays the app out behind the bars; this composable
 * makes the icon appearance follow the app's own light/dark choice and removes the scrims some
 * API levels add. It is a no-op in previews and when hosted outside an activity.
 *
 * Prefer also calling [enableKepikEdgeToEdge] from the activity so the transparent styles are
 * explicit before the first frame.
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
            // Transparent, never a solid strip. On API 35+ edge-to-edge is enforced and these
            // setters are no-ops, so we do not touch them.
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
