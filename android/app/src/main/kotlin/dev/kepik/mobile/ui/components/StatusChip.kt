package dev.kepik.mobile.ui.components

import androidx.compose.animation.core.LinearEasing
import androidx.compose.animation.core.RepeatMode
import androidx.compose.animation.core.animateFloat
import androidx.compose.animation.core.infiniteRepeatable
import androidx.compose.animation.core.rememberInfiniteTransition
import androidx.compose.animation.core.tween
import androidx.compose.foundation.background
import androidx.compose.foundation.clickable
import androidx.compose.foundation.layout.Arrangement
import androidx.compose.foundation.layout.Box
import androidx.compose.foundation.layout.Row
import androidx.compose.foundation.layout.fillMaxSize
import androidx.compose.foundation.layout.padding
import androidx.compose.foundation.layout.size
import androidx.compose.foundation.shape.CircleShape
import androidx.compose.material3.MaterialTheme
import androidx.compose.material3.Surface
import androidx.compose.material3.Text
import androidx.compose.material3.minimumInteractiveComponentSize
import androidx.compose.runtime.Composable
import androidx.compose.runtime.getValue
import androidx.compose.ui.Alignment
import androidx.compose.ui.Modifier
import androidx.compose.ui.draw.alpha
import androidx.compose.ui.graphics.Color
import androidx.compose.ui.tooling.preview.Preview
import androidx.compose.ui.unit.dp
import dev.kepik.mobile.ui.theme.KepikShapes
import dev.kepik.mobile.ui.theme.KepikSpacing
import dev.kepik.mobile.ui.theme.KepikMotion
import dev.kepik.mobile.ui.theme.KepikTheme
import dev.kepik.mobile.ui.theme.rememberReducedMotion

/**
 * Tonal status chip: an optional 16dp icon or an animated live dot, plus a short label.
 * Use it for connection, queue and turn state; use [ConnectionPill] when the state is the
 * screen's connection contract.
 */
@Composable
fun StatusChip(
    label: String,
    modifier: Modifier = Modifier,
    icon: (@Composable () -> Unit)? = null,
    live: Boolean = false,
    containerColor: Color = MaterialTheme.colorScheme.secondaryContainer,
    contentColor: Color = MaterialTheme.colorScheme.onSecondaryContainer,
    onClick: (() -> Unit)? = null,
) {
    val chip: @Composable () -> Unit = {
        Surface(
            shape = KepikShapes.Chip,
            color = containerColor,
            contentColor = contentColor,
        ) {
            Row(
                modifier = Modifier.padding(
                    horizontal = KepikSpacing.Space150,
                    vertical = KepikSpacing.Space100,
                ),
                verticalAlignment = Alignment.CenterVertically,
                horizontalArrangement = Arrangement.spacedBy(KepikSpacing.Space100),
            ) {
                when {
                    live -> PulsingDot(color = contentColor)
                    icon != null -> Box(
                        modifier = Modifier.size(16.dp),
                        contentAlignment = Alignment.Center,
                    ) {
                        icon()
                    }
                }
                Text(
                    text = label,
                    style = MaterialTheme.typography.labelLarge,
                    maxLines = 1,
                )
            }
        }
    }

    if (onClick != null) {
        Box(
            modifier = modifier
                .minimumInteractiveComponentSize()
                .clickable(onClick = onClick),
            contentAlignment = Alignment.Center,
        ) {
            chip()
        }
    } else {
        Box(modifier = modifier) {
            chip()
        }
    }
}

@Composable
private fun PulsingDot(color: Color) {
    val reducedMotion = rememberReducedMotion()
    val alpha = if (reducedMotion) {
        0.85f
    } else {
        val transition = rememberInfiniteTransition(label = "status-chip-dot")
        val value by transition.animateFloat(
            initialValue = 0.35f,
            targetValue = 1f,
            animationSpec = infiniteRepeatable(
                animation = tween(durationMillis = KepikMotion.LivePulseMillis, easing = LinearEasing),
                repeatMode = RepeatMode.Reverse,
            ),
            label = "status-chip-dot-alpha",
        )
        value
    }

    Box(
        modifier = Modifier
            .size(8.dp)
            .alpha(alpha)
            .background(color, CircleShape),
    )
}

@Preview(name = "StatusChip · light", showBackground = true, widthDp = 412)
@Composable
fun StatusChipLightPreview() {
    KepikTheme(darkTheme = false) {
        Surface(modifier = Modifier.fillMaxSize(), color = MaterialTheme.colorScheme.background) {
            StatusChipPreviewContent()
        }
    }
}

@Preview(
    name = "StatusChip · dark",
    showBackground = true,
    widthDp = 412,
    uiMode = android.content.res.Configuration.UI_MODE_NIGHT_YES,
)
@Composable
fun StatusChipDarkPreview() {
    KepikTheme(darkTheme = true) {
        Surface(modifier = Modifier.fillMaxSize(), color = MaterialTheme.colorScheme.background) {
            StatusChipPreviewContent()
        }
    }
}

@Composable
private fun StatusChipPreviewContent() {
    Row(
        modifier = Modifier.padding(KepikSpacing.Space200),
        horizontalArrangement = Arrangement.spacedBy(KepikSpacing.Space100),
    ) {
        StatusChip(label = "Live", live = true, onClick = {})
        StatusChip(label = "Queued")
        StatusChip(
            label = "Offline",
            containerColor = MaterialTheme.colorScheme.errorContainer,
            contentColor = MaterialTheme.colorScheme.onErrorContainer,
        )
    }
}
