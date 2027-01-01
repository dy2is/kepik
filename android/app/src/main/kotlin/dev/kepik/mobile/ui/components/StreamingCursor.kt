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
import androidx.compose.foundation.layout.height
import androidx.compose.foundation.layout.padding
import androidx.compose.foundation.layout.width
import androidx.compose.foundation.shape.RoundedCornerShape
import androidx.compose.material3.MaterialTheme
import androidx.compose.material3.Surface
import androidx.compose.material3.Text
import androidx.compose.runtime.Composable
import androidx.compose.runtime.State
import androidx.compose.ui.Alignment
import androidx.compose.ui.Modifier
import androidx.compose.ui.graphics.graphicsLayer
import androidx.compose.ui.tooling.preview.Preview
import androidx.compose.ui.unit.dp
import dev.kepik.mobile.ui.theme.KepikTheme
import dev.kepik.mobile.ui.theme.rememberReducedMotion

/**
 * The caret that follows streaming assistant text: a 2dp bar that breathes, nothing more.
 * Previews freeze it at a readable alpha.
 */
@Composable
fun StreamingCursor(modifier: Modifier = Modifier) {
    // No transition at all under reduced motion: an idle one still wakes every frame.
    val alpha = if (rememberReducedMotion()) null else rememberCursorAlpha()

    Box(
        modifier = modifier
            .width(2.dp)
            .height(16.dp)
            .graphicsLayer { this.alpha = alpha?.value ?: 0.9f }
            .background(MaterialTheme.colorScheme.primary, RoundedCornerShape(1.dp)),
    )
}

@Composable
private fun rememberCursorAlpha(): State<Float> =
    rememberInfiniteTransition(label = "streaming-cursor").animateFloat(
        initialValue = 0.2f,
        targetValue = 1f,
        animationSpec = infiniteRepeatable(
            animation = tween(durationMillis = 620, easing = LinearEasing),
            repeatMode = RepeatMode.Reverse,
        ),
        label = "streaming-cursor-alpha",
    )
@Preview(name = "StreamingCursor · light", showBackground = true, widthDp = 360)
@Composable
fun StreamingCursorLightPreview() {
    KepikTheme(darkTheme = false) {
        Surface(modifier = Modifier.fillMaxSize(), color = MaterialTheme.colorScheme.background) {
            StreamingCursorPreviewContent()
        }
    }
}

@Preview(name = "StreamingCursor · dark", showBackground = true, widthDp = 360, uiMode = Configuration.UI_MODE_NIGHT_YES)
@Composable
fun StreamingCursorDarkPreview() {
    KepikTheme(darkTheme = true) {
        Surface(modifier = Modifier.fillMaxSize(), color = MaterialTheme.colorScheme.background) {
            StreamingCursorPreviewContent()
        }
    }
}

@Composable
private fun StreamingCursorPreviewContent() {
    Row(
        modifier = Modifier.padding(16.dp),
        verticalAlignment = Alignment.CenterVertically,
        horizontalArrangement = Arrangement.spacedBy(4.dp),
    ) {
        Text(
            text = "Compiling the release build",
            style = MaterialTheme.typography.bodyLarge,
            color = MaterialTheme.colorScheme.onSurface,
        )
        StreamingCursor()
    }
}
