package dev.kepik.mobile.ui.components

import androidx.compose.animation.core.animateDpAsState
import androidx.compose.foundation.BorderStroke
import androidx.compose.foundation.interaction.MutableInteractionSource
import androidx.compose.foundation.interaction.collectIsPressedAsState
import androidx.compose.foundation.layout.Arrangement
import androidx.compose.foundation.layout.Column
import androidx.compose.foundation.layout.ColumnScope
import androidx.compose.foundation.layout.PaddingValues
import androidx.compose.foundation.layout.fillMaxSize
import androidx.compose.foundation.layout.fillMaxWidth
import androidx.compose.foundation.layout.padding
import androidx.compose.foundation.shape.RoundedCornerShape
import androidx.compose.material3.MaterialTheme
import androidx.compose.material3.Surface
import androidx.compose.material3.Text
import androidx.compose.runtime.Composable
import androidx.compose.runtime.getValue
import androidx.compose.runtime.remember
import androidx.compose.ui.Modifier
import androidx.compose.ui.graphics.Color
import androidx.compose.ui.tooling.preview.Preview
import androidx.compose.ui.unit.dp
import dev.kepik.mobile.ui.theme.KepikElevation
import dev.kepik.mobile.ui.theme.KepikMotion
import dev.kepik.mobile.ui.theme.KepikShapes
import dev.kepik.mobile.ui.theme.KepikSpacing
import dev.kepik.mobile.ui.theme.KepikTheme
import dev.kepik.mobile.ui.theme.rememberReducedMotion

/**
 * The shared card: 28dp resting shape morphing to 16dp on press via Material 3 Expressive fast
 * spatial spring, paired with subtle tonal elevation and state layer while keeping hit bounds
 * fixed. Use `surfaceContainerLow` for passive cards and `surfaceContainerHigh` for emphasis.
 */
@Composable
fun KepikCard(
    modifier: Modifier = Modifier,
    onClick: (() -> Unit)? = null,
    color: Color = MaterialTheme.colorScheme.surfaceContainerLow,
    contentColor: Color = MaterialTheme.colorScheme.onSurface,
    tonalBorder: Boolean = false,
    contentPadding: PaddingValues = PaddingValues(KepikSpacing.Space250),
    content: @Composable ColumnScope.() -> Unit,
) {
    val reducedMotion = rememberReducedMotion()
    val interactionSource = remember { MutableInteractionSource() }
    val pressed by interactionSource.collectIsPressedAsState()

    val targetCorner = if (onClick != null && pressed) {
        KepikShapes.PressedCardCorner
    } else {
        KepikShapes.CardCorner
    }
    val corner = if (reducedMotion) {
        targetCorner
    } else {
        animateDpAsState(
            targetValue = targetCorner,
            animationSpec = KepikMotion.fastSpatial(),
            label = "kepik-card-corner",
        ).value
    }

    val targetElevation = if (onClick != null && pressed) {
        KepikElevation.Level2
    } else {
        KepikElevation.Level0
    }
    val tonalElevation = if (reducedMotion) {
        targetElevation
    } else {
        animateDpAsState(
            targetValue = targetElevation,
            animationSpec = KepikMotion.fastEffects(),
            label = "kepik-card-elevation",
        ).value
    }

    val shape = RoundedCornerShape(corner)
    val border = if (tonalBorder) {
        BorderStroke(1.dp, KepikTheme.colors.hairline)
    } else {
        null
    }
    val cardModifier = modifier.fillMaxWidth()

    if (onClick != null) {
        Surface(
            onClick = onClick,
            modifier = cardModifier,
            shape = shape,
            color = color,
            contentColor = contentColor,
            tonalElevation = tonalElevation,
            border = border,
            interactionSource = interactionSource,
        ) {
            Column(modifier = Modifier.padding(contentPadding), content = content)
        }
    } else {
        Surface(
            modifier = cardModifier,
            shape = shape,
            color = color,
            contentColor = contentColor,
            border = border,
        ) {
            Column(modifier = Modifier.padding(contentPadding), content = content)
        }
    }
}

@Preview(name = "KepikCard · light", showBackground = true, widthDp = 412, heightDp = 420)
@Composable
fun KepikCardLightPreview() {
    KepikTheme(darkTheme = false) {
        Surface(modifier = Modifier.fillMaxSize(), color = MaterialTheme.colorScheme.background) {
            KepikCardPreviewContent()
        }
    }
}

@Preview(
    name = "KepikCard · dark",
    showBackground = true,
    widthDp = 412,
    heightDp = 420,
    uiMode = android.content.res.Configuration.UI_MODE_NIGHT_YES,
)
@Composable
fun KepikCardDarkPreview() {
    KepikTheme(darkTheme = true) {
        Surface(modifier = Modifier.fillMaxSize(), color = MaterialTheme.colorScheme.background) {
            KepikCardPreviewContent()
        }
    }
}

@Composable
private fun KepikCardPreviewContent() {
    Column(
        modifier = Modifier.padding(KepikSpacing.Space250),
        verticalArrangement = Arrangement.spacedBy(KepikSpacing.Space150),
    ) {
        KepikCard(onClick = {}) {
            Text(
                text = "Passive card",
                style = MaterialTheme.typography.titleMedium,
            )
            Text(
                text = "surfaceContainerLow, 28dp -> 16dp expressive morph on press",
                style = MaterialTheme.typography.bodyMedium,
                color = MaterialTheme.colorScheme.onSurfaceVariant,
                modifier = Modifier.padding(top = KepikSpacing.Space75),
            )
        }
        KepikCard(
            color = MaterialTheme.colorScheme.surfaceContainerHigh,
            tonalBorder = true,
            onClick = {},
        ) {
            Text(
                text = "Emphasized card",
                style = MaterialTheme.typography.titleMedium,
            )
            Text(
                text = "surfaceContainerHigh with a hairline boundary",
                style = MaterialTheme.typography.bodyMedium,
                color = MaterialTheme.colorScheme.onSurfaceVariant,
                modifier = Modifier.padding(top = KepikSpacing.Space75),
            )
        }
    }
}
