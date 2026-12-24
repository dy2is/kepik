package dev.kepik.mobile.ui.theme

import android.graphics.Color
import androidx.activity.ComponentActivity
import androidx.activity.SystemBarStyle
import androidx.activity.enableEdgeToEdge

/**
 * Full-bleed edge-to-edge with transparent system bars.
 *
 * The template activity currently calls plain `enableEdgeToEdge()`. Replace that call with
 * `enableKepikEdgeToEdge()` (one line, no other change) so the transparent styles are explicit
 * from the first frame:
 *
 * ```
 * class MainActivity : ComponentActivity() {
 *     override fun onCreate(savedInstanceState: Bundle?) {
 *         super.onCreate(savedInstanceState)
 *         enableKepikEdgeToEdge()
 *         setContent { KepikTheme { ... } }
 *     }
 * }
 * ```
 *
 * `KepikTheme` also enforces the same result at runtime, so the app stays full-bleed even before
 * the activity is updated. Never set a solid `statusBarColor`/`navigationBarColor` in XML or code.
 */
fun ComponentActivity.enableKepikEdgeToEdge() {
    enableEdgeToEdge(
        statusBarStyle = SystemBarStyle.auto(Color.TRANSPARENT, Color.TRANSPARENT),
        navigationBarStyle = SystemBarStyle.auto(Color.TRANSPARENT, Color.TRANSPARENT),
    )
}
