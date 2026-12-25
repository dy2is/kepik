package dev.kepik.mobile.ui.components

import android.content.res.Configuration
import androidx.compose.animation.core.animateDpAsState
import androidx.compose.foundation.background
import androidx.compose.foundation.interaction.MutableInteractionSource
import androidx.compose.foundation.interaction.collectIsPressedAsState
import androidx.compose.foundation.layout.Arrangement
import androidx.compose.foundation.layout.Box
import androidx.compose.foundation.layout.Column
import androidx.compose.foundation.layout.PaddingValues
import androidx.compose.foundation.layout.Row
import androidx.compose.foundation.layout.Spacer
import androidx.compose.foundation.layout.fillMaxSize
import androidx.compose.foundation.layout.fillMaxWidth
import androidx.compose.foundation.layout.height
import androidx.compose.foundation.layout.heightIn
import androidx.compose.foundation.layout.padding
import androidx.compose.foundation.layout.width
import androidx.compose.foundation.shape.RoundedCornerShape
import androidx.compose.material3.ButtonDefaults
import androidx.compose.material3.FilledTonalButton
import androidx.compose.material3.MaterialTheme
import androidx.compose.material3.Surface
import androidx.compose.material3.Text
import androidx.compose.runtime.Composable
import androidx.compose.runtime.getValue
import androidx.compose.runtime.remember
import androidx.compose.ui.Alignment
import androidx.compose.ui.Modifier
import androidx.compose.ui.draw.clip
import androidx.compose.ui.text.style.TextAlign
import androidx.compose.ui.tooling.preview.Preview
import androidx.compose.ui.unit.dp
import dev.kepik.mobile.ui.theme.KepikMotion
import dev.kepik.mobile.ui.theme.KepikShapes
import dev.kepik.mobile.ui.theme.KepikSpacing
import dev.kepik.mobile.ui.theme.KepikTheme
import dev.kepik.mobile.ui.theme.rememberReducedMotion

/**
 * Editorial empty state: left-aligned inside the top third of the viewport, a quiet accent rule,
 * a `titleLarge` headline, a concise one-sentence subtitle, and an optional expressive action pill.
 */
@Composable
fun EmptyState(
    title: String,
    body: String,
    modifier: Modifier = Modifier,
    actionLabel: String? = null,
    onAction: (() -> Unit)? = null,
) {
    val reducedMotion = rememberReducedMotion()
    Column(
        modifier = modifier
            .fillMaxSize()
            .padding(horizontal = KepikSpacing.Space300, vertical = KepikSpacing.Space250),
        horizontalAlignment = Alignment.Start,
    ) {
        Spacer(modifier = Modifier.weight(0.24f))

        Row(
            horizontalArrangement = Arrangement.spacedBy(KepikSpacing.Space75),
            verticalAlignment = Alignment.CenterVertically,
        ) {
            Box(
                modifier = Modifier
                    .width(24.dp)
                    .height(4.dp)
                    .clip(RoundedCornerShape(2.dp))
                    .background(MaterialTheme.colorScheme.primary),
            )
            Box(
                modifier = Modifier
                    .width(8.dp)
                    .height(4.dp)
                    .clip(RoundedCornerShape(2.dp))
                    .background(MaterialTheme.colorScheme.secondaryContainer),
            )
        }

        Text(
            text = title,
            modifier = Modifier
                .fillMaxWidth()
                .padding(top = KepikSpacing.Space200),
            style = MaterialTheme.typography.titleLarge,
            color = MaterialTheme.colorScheme.onSurface,
            textAlign = TextAlign.Start,
        )
        Text(
            text = body,
            modifier = Modifier
                .fillMaxWidth()
                .padding(top = KepikSpacing.Space100),
            style = MaterialTheme.typography.bodyMedium,
            color = MaterialTheme.colorScheme.onSurfaceVariant,
            textAlign = TextAlign.Start,
        )
        if (actionLabel != null && onAction != null) {
            val interactionSource = remember { MutableInteractionSource() }
            val pressed by interactionSource.collectIsPressedAsState()
            val targetCorner = if (pressed) KepikShapes.PressedPillCorner else KepikShapes.PillCorner
            val corner = if (reducedMotion) {
                targetCorner
            } else {
                animateDpAsState(
                    targetValue = targetCorner,
                    animationSpec = KepikMotion.fastSpatial(),
                    label = "empty-action-corner",
                ).value
            }
            FilledTonalButton(
                onClick = onAction,
                modifier = Modifier
                    .padding(top = KepikSpacing.Space250)
                    .heightIn(min = 48.dp),
                shape = RoundedCornerShape(corner),
                contentPadding = PaddingValues(
                    horizontal = KepikSpacing.Space250,
                    vertical = KepikSpacing.Space150,
                ),
                colors = ButtonDefaults.filledTonalButtonColors(),
                interactionSource = interactionSource,
            ) {
                Text(
                    text = actionLabel,
                    style = MaterialTheme.typography.labelLarge,
                    maxLines = 1,
                )
            }
        }

        Spacer(modifier = Modifier.weight(0.76f))
    }
}

@Preview(name = "EmptyState · light", showBackground = true, widthDp = 360, heightDp = 480)
@Composable
fun EmptyStateLightPreview() {
    KepikTheme(darkTheme = false) {
        Surface(modifier = Modifier.fillMaxSize(), color = MaterialTheme.colorScheme.background) {
            EmptyState(
                title = "No sessions yet",
                body = "Start a new session or pair with your computer to follow live runs here.",
                actionLabel = "Pair a device",
                onAction = {},
            )
        }
    }
}

@Preview(name = "EmptyState · dark", showBackground = true, widthDp = 360, heightDp = 480, uiMode = Configuration.UI_MODE_NIGHT_YES)
@Composable
fun EmptyStateDarkPreview() {
    KepikTheme(darkTheme = true) {
        Surface(modifier = Modifier.fillMaxSize(), color = MaterialTheme.colorScheme.background) {
            EmptyState(
                title = "No sessions yet",
                body = "Start a new session or pair with your computer to follow live runs here.",
                actionLabel = "Pair a device",
                onAction = {},
            )
        }
    }
}
