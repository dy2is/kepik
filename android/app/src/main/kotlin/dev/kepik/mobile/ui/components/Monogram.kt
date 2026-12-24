package dev.kepik.mobile.ui.components

import android.content.res.Configuration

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
import androidx.compose.runtime.Composable
import androidx.compose.ui.Alignment
import androidx.compose.ui.Modifier
import androidx.compose.ui.draw.clip
import androidx.compose.ui.graphics.Color
import androidx.compose.ui.text.font.FontWeight
import androidx.compose.ui.tooling.preview.Preview
import androidx.compose.ui.unit.Dp
import androidx.compose.ui.unit.dp
import androidx.compose.ui.unit.sp
import dev.kepik.mobile.ui.theme.KepikTheme
import java.util.Locale

/**
 * Deterministic tonal monogram: the first letters of a name on a scheme-colored circle.
 *
 * No stock avatar, no network image, no random color: the same name always lands on the same tone,
 * so a session keeps its identity across restarts and devices.
 */
@Composable
fun Monogram(
    name: String,
    modifier: Modifier = Modifier,
    size: Dp = 40.dp,
) {
    val colors = MaterialTheme.colorScheme
    val pair: Pair<Color, Color> = when (monogramToneIndex(name) % 4) {
        0 -> colors.primaryContainer to colors.onPrimaryContainer
        1 -> colors.secondaryContainer to colors.onSecondaryContainer
        2 -> colors.tertiaryContainer to colors.onTertiaryContainer
        else -> colors.surfaceContainerHighest to colors.onSurfaceVariant
    }

    Box(
        modifier = modifier
            .size(size)
            .clip(CircleShape)
            .background(pair.first),
        contentAlignment = Alignment.Center,
    ) {
        Text(
            text = initialsFor(name),
            color = pair.second,
            style = MaterialTheme.typography.labelLarge.copy(
                fontSize = (size.value * 0.36f).sp,
                fontWeight = FontWeight.SemiBold,
                letterSpacing = 0.4.sp,
            ),
            maxLines = 1,
        )
    }
}

/** First letter of the first two words, uppercased; `?` for an empty name. */
internal fun initialsFor(name: String): String {
    val tokens = name.trim().split(Regex("\\s+")).filter { it.isNotBlank() }
    if (tokens.isEmpty()) return "?"
    val first = tokens.first().firstOrNull { it.isLetterOrDigit() } ?: return "?"
    val second = tokens.getOrNull(1)?.firstOrNull { it.isLetterOrDigit() }
    val initials = if (second == null) "$first" else "$first$second"
    return initials.uppercase(Locale.ROOT)
}

/** Stable tone index in 0..3; a simple folded hash so it is identical on every platform. */
internal fun monogramToneIndex(name: String): Int {
    var hash = 7
    for (char in name.trim().lowercase(Locale.ROOT)) {
        hash = (hash * 31 + char.code) and 0x7FFFFFFF
    }
    return hash % 4
}

@Preview(name = "Monogram · light", showBackground = true, widthDp = 360)
@Composable
fun MonogramLightPreview() {
    KepikTheme(darkTheme = false) {
        Surface(modifier = Modifier.fillMaxSize(), color = MaterialTheme.colorScheme.background) {
            MonogramPreviewContent()
        }
    }
}

@Preview(name = "Monogram · dark", showBackground = true, widthDp = 360, uiMode = Configuration.UI_MODE_NIGHT_YES)
@Composable
fun MonogramDarkPreview() {
    KepikTheme(darkTheme = true) {
        Surface(modifier = Modifier.fillMaxSize(), color = MaterialTheme.colorScheme.background) {
            MonogramPreviewContent()
        }
    }
}

@Composable
private fun MonogramPreviewContent() {
    Column(
        modifier = Modifier.padding(16.dp),
        verticalArrangement = Arrangement.spacedBy(12.dp),
    ) {
        Row(horizontalArrangement = Arrangement.spacedBy(12.dp)) {
            Monogram("Kepik")
            Monogram("Ada Lovelace")
            Monogram("s_01HQZK")
            Monogram("Release train")
            Monogram("")
        }
        Row(horizontalArrangement = Arrangement.spacedBy(12.dp)) {
            Monogram("Kepik", size = 28.dp)
            Monogram("Ada Lovelace", size = 28.dp)
            Monogram("s_01HQZK", size = 28.dp)
        }
    }
}
