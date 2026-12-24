package dev.kepik.mobile.ui.components

import androidx.compose.animation.core.animateDpAsState
import androidx.compose.animation.core.animateFloatAsState
import androidx.compose.foundation.interaction.MutableInteractionSource
import androidx.compose.foundation.interaction.collectIsPressedAsState
import androidx.compose.foundation.layout.Arrangement
import androidx.compose.foundation.layout.PaddingValues
import androidx.compose.foundation.layout.Row
import androidx.compose.foundation.layout.Spacer
import androidx.compose.foundation.layout.fillMaxSize
import androidx.compose.foundation.layout.height
import androidx.compose.foundation.layout.heightIn
import androidx.compose.foundation.layout.padding
import androidx.compose.foundation.layout.size
import androidx.compose.foundation.layout.width
import androidx.compose.foundation.shape.RoundedCornerShape
import androidx.compose.material3.Button
import androidx.compose.material3.CircularProgressIndicator
import androidx.compose.material3.LocalContentColor
import androidx.compose.material3.MaterialTheme
import androidx.compose.material3.Surface
import androidx.compose.material3.Text
import androidx.compose.material3.TextButton
import androidx.compose.runtime.Composable
import androidx.compose.runtime.getValue
import androidx.compose.runtime.remember
import androidx.compose.ui.Alignment
import androidx.compose.ui.Modifier
import androidx.compose.ui.draw.scale
import androidx.compose.ui.semantics.semantics
import androidx.compose.ui.semantics.stateDescription
import androidx.compose.ui.tooling.preview.Preview
import androidx.compose.ui.unit.dp
import dev.kepik.mobile.ui.theme.KepikMotion
import dev.kepik.mobile.ui.theme.KepikSpacing
import dev.kepik.mobile.ui.theme.KepikTheme
import dev.kepik.mobile.ui.theme.rememberReducedMotion

/**
 * The one filled action: 56dp tall, full pill, primary/onPrimary, press scale 0.97.
 *
 * [loading] keeps the label and hit area stable, swaps in a 18dp indicator, and ignores taps while
 * the caller owns the pending request. The caller still decides when the action succeeded.
 */
@Composable
fun KepikButton(
    label: String,
    onClick: () -> Unit,
    modifier: Modifier = Modifier,
    loading: Boolean = false,
    enabled: Boolean = true,
    icon: (@Composable () -> Unit)? = null,
) {
    val reducedMotion = rememberReducedMotion()
    val interactionSource = remember { MutableInteractionSource() }
    val pressed by interactionSource.collectIsPressedAsState()
    val targetScale = if (enabled && !loading && pressed) 0.97f else 1f
    val scale = if (reducedMotion) {
        targetScale
    } else {
        animateFloatAsState(
            targetValue = targetScale,
            animationSpec = KepikMotion.press(),
            label = "kepik-button-press",
        ).value
    }
    val targetCorner = if (enabled && !loading && pressed) 16.dp else 28.dp
    val corner = if (reducedMotion) {
        targetCorner
    } else {
        animateDpAsState(
            targetValue = targetCorner,
            animationSpec = KepikMotion.press(),
            label = "kepik-button-corner",
        ).value
    }

    Button(
        onClick = { if (!loading) onClick() },
        modifier = modifier
            .height(56.dp)
            .scale(scale)
            .semantics { if (loading) stateDescription = "Loading" },
        enabled = enabled,
        shape = RoundedCornerShape(corner),
        contentPadding = PaddingValues(horizontal = KepikSpacing.Space300),
        interactionSource = interactionSource,
    ) {
        if (loading) {
            CircularProgressIndicator(
                modifier = Modifier.size(18.dp),
                color = LocalContentColor.current,
                strokeWidth = 2.dp,
            )
            Spacer(modifier = Modifier.width(KepikSpacing.Space150))
        } else if (icon != null) {
            icon()
            Spacer(modifier = Modifier.width(KepikSpacing.Space100))
        }
        Text(
            text = label,
            style = MaterialTheme.typography.labelLarge,
            maxLines = 1,
        )
    }
}

/** Secondary action: text only, 48dp target, primary ink. */
@Composable
fun KepikTextButton(
    label: String,
    onClick: () -> Unit,
    modifier: Modifier = Modifier,
    enabled: Boolean = true,
) {
    TextButton(
        onClick = onClick,
        modifier = modifier.heightIn(min = 48.dp),
        enabled = enabled,
    ) {
        Text(
            text = label,
            style = MaterialTheme.typography.labelLarge,
            maxLines = 1,
        )
    }
}

@Preview(name = "KepikButton · light", showBackground = true, widthDp = 412, heightDp = 320)
@Composable
fun KepikButtonLightPreview() {
    KepikTheme(darkTheme = false) {
        Surface(modifier = Modifier.fillMaxSize(), color = MaterialTheme.colorScheme.background) {
            KepikButtonPreviewContent()
        }
    }
}

@Preview(
    name = "KepikButton · dark",
    showBackground = true,
    widthDp = 412,
    heightDp = 320,
    uiMode = android.content.res.Configuration.UI_MODE_NIGHT_YES,
)
@Composable
fun KepikButtonDarkPreview() {
    KepikTheme(darkTheme = true) {
        Surface(modifier = Modifier.fillMaxSize(), color = MaterialTheme.colorScheme.background) {
            KepikButtonPreviewContent()
        }
    }
}

@Composable
private fun KepikButtonPreviewContent() {
    Row(
        modifier = Modifier.padding(KepikSpacing.Space200),
        horizontalArrangement = Arrangement.spacedBy(KepikSpacing.Space150),
        verticalAlignment = Alignment.CenterVertically,
    ) {
        KepikButton(label = "Pair", onClick = {})
        KepikButton(label = "Pairing", onClick = {}, loading = true)
        KepikTextButton(label = "Later", onClick = {})
    }
}
