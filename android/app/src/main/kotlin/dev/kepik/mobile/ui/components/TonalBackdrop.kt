package dev.kepik.mobile.ui.components

import androidx.compose.animation.core.LinearEasing
import androidx.compose.animation.core.RepeatMode
import androidx.compose.animation.core.animateFloat
import androidx.compose.animation.core.infiniteRepeatable
import androidx.compose.animation.core.rememberInfiniteTransition
import androidx.compose.animation.core.tween
import androidx.compose.foundation.Canvas
import androidx.compose.foundation.background
import androidx.compose.foundation.layout.Arrangement
import androidx.compose.foundation.layout.Box
import androidx.compose.foundation.layout.BoxScope
import androidx.compose.foundation.layout.Column
import androidx.compose.foundation.layout.fillMaxSize
import androidx.compose.foundation.layout.offset
import androidx.compose.foundation.layout.padding
import androidx.compose.foundation.layout.size
import androidx.compose.foundation.shape.RoundedCornerShape
import androidx.compose.material3.MaterialTheme
import androidx.compose.material3.Text
import androidx.compose.runtime.Composable
import androidx.compose.runtime.getValue
import androidx.compose.ui.Alignment
import androidx.compose.ui.Modifier
import androidx.compose.ui.draw.clip
import androidx.compose.ui.geometry.Offset
import androidx.compose.ui.graphics.Brush
import androidx.compose.ui.graphics.Color
import androidx.compose.ui.tooling.preview.Preview
import androidx.compose.ui.unit.dp
import dev.kepik.mobile.ui.theme.KepikSpacing
import dev.kepik.mobile.ui.theme.KepikTheme
import dev.kepik.mobile.ui.theme.rememberReducedMotion

/**
 * Full-bleed tonal backdrop: three large, overlapping container washes and one very slow radial
 * gradient. It replaces imagery with the scheme itself, so every accent produces a different
 * atmosphere without shipping assets.
 *
 * The drift is opt-in ([animated] defaults to false) because a still screen should not spend
 * frames on ambient motion. When enabled, it respects reduced motion: in previews, when animators
 * are disabled, or when the composition's motion duration scale is zero, the gradient freezes.
 */
@Composable
fun TonalBackdrop(
    modifier: Modifier = Modifier,
    animated: Boolean = false,
    content: @Composable BoxScope.() -> Unit = {},
) {
    val colors = MaterialTheme.colorScheme
    val reducedMotion = rememberReducedMotion()
    val drift = if (animated && !reducedMotion) {
        val transition = rememberInfiniteTransition(label = "tonal-backdrop")
        val value by transition.animateFloat(
            initialValue = 0f,
            targetValue = 1f,
            animationSpec = infiniteRepeatable(
                animation = tween(durationMillis = 28_000, easing = LinearEasing),
                repeatMode = RepeatMode.Reverse,
            ),
            label = "tonal-backdrop-drift",
        )
        value
    } else {
        0.45f
    }

    Box(
        modifier = modifier
            .fillMaxSize()
            .background(colors.surface),
    ) {
        Box(
            modifier = Modifier
                .align(Alignment.TopEnd)
                .offset(x = 120.dp, y = (-170).dp)
                .size(360.dp)
                .clip(RoundedCornerShape(180.dp))
                .background(colors.primaryContainer.copy(alpha = 0.55f)),
        )
        Box(
            modifier = Modifier
                .align(Alignment.CenterStart)
                .offset(x = (-150).dp, y = 90.dp)
                .size(300.dp)
                .clip(RoundedCornerShape(64.dp))
                .background(colors.secondaryContainer.copy(alpha = 0.45f)),
        )
        Box(
            modifier = Modifier
                .align(Alignment.BottomEnd)
                .offset(x = 90.dp, y = 130.dp)
                .size(width = 320.dp, height = 240.dp)
                .clip(RoundedCornerShape(72.dp))
                .background(colors.tertiaryContainer.copy(alpha = 0.40f)),
        )

        Canvas(modifier = Modifier.fillMaxSize()) {
            val radius = size.maxDimension * 0.60f
            val center = Offset(
                x = size.width * (0.18f + 0.28f * drift),
                y = size.height * (0.10f + 0.22f * drift),
            )
            drawCircle(
                brush = Brush.radialGradient(
                    colors = listOf(
                        colors.primaryContainer.copy(alpha = 0.45f),
                        Color.Transparent,
                    ),
                    center = center,
                    radius = radius,
                ),
                radius = radius,
                center = center,
            )
        }

        content()
    }
}

@Preview(name = "TonalBackdrop · light", showBackground = true, widthDp = 412, heightDp = 480)
@Composable
fun TonalBackdropLightPreview() {
    KepikTheme(darkTheme = false) {
        TonalBackdrop {
            Column(
                modifier = Modifier.padding(KepikSpacing.Space300),
                verticalArrangement = Arrangement.spacedBy(KepikSpacing.Space150),
            ) {
                Text(
                    text = "BACKDROP",
                    style = MaterialTheme.typography.labelLarge,
                    color = MaterialTheme.colorScheme.primary,
                )
                Text(
                    text = "Scheme as atmosphere",
                    style = MaterialTheme.typography.displaySmall,
                    color = MaterialTheme.colorScheme.onSurface,
                )
            }
        }
    }
}

@Preview(
    name = "TonalBackdrop · dark",
    showBackground = true,
    widthDp = 412,
    heightDp = 480,
    uiMode = android.content.res.Configuration.UI_MODE_NIGHT_YES,
)
@Composable
fun TonalBackdropDarkPreview() {
    KepikTheme(darkTheme = true) {
        TonalBackdrop {
            Column(
                modifier = Modifier.padding(KepikSpacing.Space300),
                verticalArrangement = Arrangement.spacedBy(KepikSpacing.Space150),
            ) {
                Text(
                    text = "BACKDROP",
                    style = MaterialTheme.typography.labelLarge,
                    color = MaterialTheme.colorScheme.primary,
                )
                Text(
                    text = "Scheme as atmosphere",
                    style = MaterialTheme.typography.displaySmall,
                    color = MaterialTheme.colorScheme.onSurface,
                )
            }
        }
    }
}
