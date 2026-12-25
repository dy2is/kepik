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
import androidx.compose.foundation.layout.Column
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
import androidx.compose.ui.res.stringResource
import androidx.compose.ui.tooling.preview.Preview
import androidx.compose.ui.unit.dp
import dev.kepik.mobile.R
import dev.kepik.mobile.ui.theme.KepikMotion
import dev.kepik.mobile.ui.theme.KepikShapes
import dev.kepik.mobile.ui.theme.KepikTextStyles
import dev.kepik.mobile.ui.theme.KepikTheme
import dev.kepik.mobile.ui.theme.rememberReducedMotion
import java.util.Locale

/**
 * UI mirror of the wire connection state from the data contract.
 */
enum class ConnectionState {
    Idle,
    Connecting,
    Connected,
    Reconnecting,
    Failed,
}

/**
 * Compact connection indicator:
 * - [ConnectionState.Connected] stays calm and quiet: an 8dp `success` dot plus subtle label
 *   (no loud capsule when healthy).
 * - [ConnectionState.Connecting], [ConnectionState.Reconnecting], and [ConnectionState.Failed]
 *   surface clear tonal status badges so interruptions are immediately legible.
 */
@Composable
fun ConnectionPill(
    state: ConnectionState,
    latencyMs: Long?,
    onClick: () -> Unit,
    modifier: Modifier = Modifier,
) {
    val colors = MaterialTheme.colorScheme
    val extended = KepikTheme.colors
    val tone = when (state) {
        ConnectionState.Idle -> PillTone(
            label = stringResource(R.string.connection_idle),
            container = colors.surfaceContainerHigh,
            content = colors.onSurfaceVariant,
            dot = colors.outline,
            pulsing = false,
            quiet = false,
        )
        ConnectionState.Connecting -> PillTone(
            label = stringResource(R.string.connection_connecting),
            container = colors.secondaryContainer,
            content = colors.onSecondaryContainer,
            dot = colors.secondary,
            pulsing = true,
            quiet = false,
        )
        ConnectionState.Connected -> PillTone(
            label = stringResource(R.string.connection_connected),
            container = Color.Transparent,
            content = colors.onSurfaceVariant,
            dot = extended.success,
            pulsing = false,
            quiet = true,
        )
        ConnectionState.Reconnecting -> PillTone(
            label = stringResource(R.string.connection_reconnecting),
            container = extended.warningContainer,
            content = extended.onWarningContainer,
            dot = extended.warning,
            pulsing = true,
            quiet = false,
        )
        ConnectionState.Failed -> PillTone(
            label = stringResource(R.string.connection_failed),
            container = colors.errorContainer,
            content = colors.onErrorContainer,
            dot = colors.error,
            pulsing = false,
            quiet = false,
        )
    }

    val reducedMotion = rememberReducedMotion()
    val transition = rememberInfiniteTransition(label = "connection-dot")
    val pulse by transition.animateFloat(
        initialValue = 0.35f,
        targetValue = 1f,
        animationSpec = infiniteRepeatable(
            animation = tween(durationMillis = KepikMotion.LivePulseMillis, easing = LinearEasing),
            repeatMode = RepeatMode.Reverse,
        ),
        label = "connection-dot-alpha",
    )
    val dotAlpha = if (tone.pulsing && !reducedMotion) pulse else 1f

    Box(modifier = modifier.minimumInteractiveComponentSize()) {
        Surface(
            onClick = onClick,
            shape = KepikShapes.Chip,
            color = tone.container,
            contentColor = tone.content,
        ) {
            Row(
                modifier = Modifier.padding(
                    horizontal = if (tone.quiet) 10.dp else 12.dp,
                    vertical = 7.dp,
                ),
                verticalAlignment = Alignment.CenterVertically,
                horizontalArrangement = Arrangement.spacedBy(8.dp),
            ) {
                Box(
                    modifier = Modifier
                        .size(8.dp)
                        .alpha(dotAlpha)
                        .background(tone.dot, CircleShape),
                )
                Text(
                    text = tone.label,
                    style = MaterialTheme.typography.labelLarge,
                    maxLines = 1,
                )
                if (state == ConnectionState.Connected && latencyMs != null) {
                    Text(
                        text = formatLatency(latencyMs),
                        style = KepikTextStyles.Mono,
                        color = tone.content.copy(alpha = 0.72f),
                        maxLines = 1,
                    )
                }
            }
        }
    }
}

private data class PillTone(
    val label: String,
    val container: Color,
    val content: Color,
    val dot: Color,
    val pulsing: Boolean,
    val quiet: Boolean,
)

internal fun formatLatency(latencyMs: Long): String {
    val ms = latencyMs.coerceAtLeast(0)
    return if (ms < 1_000) "$ms ms" else String.format(Locale.ROOT, "%.1f s", ms / 1000.0)
}

@Preview(name = "ConnectionPill · light", showBackground = true, widthDp = 360)
@Composable
fun ConnectionPillLightPreview() {
    KepikTheme(darkTheme = false) {
        Surface(modifier = Modifier.fillMaxSize(), color = MaterialTheme.colorScheme.background) {
            ConnectionPillPreviewContent()
        }
    }
}

@Preview(name = "ConnectionPill · dark", showBackground = true, widthDp = 360, uiMode = Configuration.UI_MODE_NIGHT_YES)
@Composable
fun ConnectionPillDarkPreview() {
    KepikTheme(darkTheme = true) {
        Surface(modifier = Modifier.fillMaxSize(), color = MaterialTheme.colorScheme.background) {
            ConnectionPillPreviewContent()
        }
    }
}

@Composable
private fun ConnectionPillPreviewContent() {
    Column(
        modifier = Modifier.padding(16.dp),
        verticalArrangement = Arrangement.spacedBy(8.dp),
    ) {
        Row(horizontalArrangement = Arrangement.spacedBy(8.dp)) {
            ConnectionPill(ConnectionState.Connected, latencyMs = 42, onClick = {})
            ConnectionPill(ConnectionState.Connecting, latencyMs = null, onClick = {})
        }
        Row(horizontalArrangement = Arrangement.spacedBy(8.dp)) {
            ConnectionPill(ConnectionState.Reconnecting, latencyMs = null, onClick = {})
            ConnectionPill(ConnectionState.Failed, latencyMs = null, onClick = {})
            ConnectionPill(ConnectionState.Idle, latencyMs = null, onClick = {})
        }
        ConnectionPill(ConnectionState.Connected, latencyMs = 2_400, onClick = {})
    }
}
