package dev.kepik.mobile.ui.components

import android.content.res.Configuration

import androidx.compose.animation.core.LinearEasing
import androidx.compose.animation.core.RepeatMode
import androidx.compose.animation.core.animateFloat
import androidx.compose.animation.core.infiniteRepeatable
import androidx.compose.animation.core.rememberInfiniteTransition
import androidx.compose.animation.core.tween
import androidx.compose.foundation.background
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
import androidx.compose.runtime.Composable
import androidx.compose.runtime.getValue
import androidx.compose.ui.Alignment
import androidx.compose.ui.Modifier
import androidx.compose.ui.draw.alpha
import androidx.compose.ui.draw.scale
import androidx.compose.ui.tooling.preview.Preview
import androidx.compose.ui.unit.dp
import dev.kepik.mobile.ui.theme.KepikMotion
import dev.kepik.mobile.ui.theme.KepikTextStyles
import dev.kepik.mobile.ui.theme.KepikTheme
import dev.kepik.mobile.ui.theme.rememberReducedMotion
import java.util.Locale

/**
 * Running state: a pulsing dot and elapsed time. Never a fake percentage, never a spinner block.
 * The label is monospace so the width does not jitter as the seconds change.
 */
@Composable
fun RunningDot(
    elapsedMillis: Long,
    modifier: Modifier = Modifier,
) {
    val reducedMotion = rememberReducedMotion()
    val transition = rememberInfiniteTransition(label = "running-dot")
    val animatedScale by transition.animateFloat(
        initialValue = 1f,
        targetValue = 1.9f,
        animationSpec = infiniteRepeatable(
            animation = tween(durationMillis = KepikMotion.LivePulseMillis, easing = LinearEasing),
            repeatMode = RepeatMode.Restart,
        ),
        label = "running-dot-scale",
    )
    val animatedAlpha by transition.animateFloat(
        initialValue = 0.4f,
        targetValue = 0f,
        animationSpec = infiniteRepeatable(
            animation = tween(durationMillis = KepikMotion.LivePulseMillis, easing = LinearEasing),
            repeatMode = RepeatMode.Restart,
        ),
        label = "running-dot-alpha",
    )
    val ringScale = if (reducedMotion) 1f else animatedScale
    val ringAlpha = if (reducedMotion) 0f else animatedAlpha

    Row(
        modifier = modifier,
        verticalAlignment = Alignment.CenterVertically,
        horizontalArrangement = Arrangement.spacedBy(8.dp),
    ) {
        Box(
            modifier = Modifier.size(12.dp),
            contentAlignment = Alignment.Center,
        ) {
            Box(
                modifier = Modifier
                    .size(8.dp)
                    .scale(ringScale)
                    .alpha(ringAlpha)
                    .background(MaterialTheme.colorScheme.primary, CircleShape),
            )
            Box(
                modifier = Modifier
                    .size(8.dp)
                    .background(MaterialTheme.colorScheme.primary, CircleShape),
            )
        }
        Text(
            text = formatElapsed(elapsedMillis),
            style = KepikTextStyles.Mono,
            color = MaterialTheme.colorScheme.onSurfaceVariant,
        )
    }
}

/** `m:ss`, or `h:mm:ss` past an hour. Locale-independent digits. */
internal fun formatElapsed(elapsedMillis: Long): String {
    val totalSeconds = elapsedMillis.coerceAtLeast(0) / 1_000
    val hours = totalSeconds / 3_600
    val minutes = (totalSeconds % 3_600) / 60
    val seconds = totalSeconds % 60
    return if (hours > 0) {
        String.format(Locale.ROOT, "%d:%02d:%02d", hours, minutes, seconds)
    } else {
        String.format(Locale.ROOT, "%d:%02d", minutes, seconds)
    }
}

/** `42 ms` below a second, `1.2 s` at or above. Locale-independent digits. */
internal fun formatLatency(latencyMillis: Long): String {
    val clamped = latencyMillis.coerceAtLeast(0L)
    return if (clamped < 1_000L) {
        "$clamped ms"
    } else {
        String.format(Locale.ROOT, "%.1f s", clamped / 1_000.0)
    }
}

@Preview(name = "RunningDot · light", showBackground = true, widthDp = 360)
@Composable
fun RunningDotLightPreview() {
    KepikTheme(darkTheme = false) {
        Surface(modifier = Modifier.fillMaxSize(), color = MaterialTheme.colorScheme.background) {
            RunningDotPreviewContent()
        }
    }
}

@Preview(name = "RunningDot · dark", showBackground = true, widthDp = 360, uiMode = Configuration.UI_MODE_NIGHT_YES)
@Composable
fun RunningDotDarkPreview() {
    KepikTheme(darkTheme = true) {
        Surface(modifier = Modifier.fillMaxSize(), color = MaterialTheme.colorScheme.background) {
            RunningDotPreviewContent()
        }
    }
}

@Composable
private fun RunningDotPreviewContent() {
    Row(
        modifier = Modifier.padding(16.dp),
        horizontalArrangement = Arrangement.spacedBy(24.dp),
    ) {
        RunningDot(elapsedMillis = 83_000)
        RunningDot(elapsedMillis = 3_661_000)
    }
}
