package dev.kepik.mobile.ui.components

import androidx.compose.foundation.background
import androidx.compose.foundation.layout.Arrangement
import androidx.compose.foundation.layout.Box
import androidx.compose.foundation.layout.Column
import androidx.compose.foundation.layout.ColumnScope
import androidx.compose.foundation.layout.fillMaxSize
import androidx.compose.foundation.layout.fillMaxWidth
import androidx.compose.foundation.layout.padding
import androidx.compose.foundation.layout.size
import androidx.compose.foundation.shape.RoundedCornerShape
import androidx.compose.material3.MaterialTheme
import androidx.compose.material3.Surface
import androidx.compose.material3.Text
import androidx.compose.runtime.Composable
import androidx.compose.ui.Alignment
import androidx.compose.ui.Modifier
import androidx.compose.ui.draw.clip
import androidx.compose.ui.tooling.preview.Preview
import androidx.compose.ui.unit.dp
import dev.kepik.mobile.ui.theme.KepikElevation
import dev.kepik.mobile.ui.theme.KepikShapes
import dev.kepik.mobile.ui.theme.KepikSpacing
import dev.kepik.mobile.ui.theme.KepikTheme

/**
 * Visual shell for a bottom sheet: 32dp top corners, a 32×4dp handle, `surfaceContainerHigh`, and
 * the sheet's own padding. Wrap it in `ModalBottomSheet` (or a scrim + sheet state) when the
 * surface is modal; this composable owns geometry, not dismissal or focus.
 */
@Composable
fun BottomSheetSurface(
    modifier: Modifier = Modifier,
    showHandle: Boolean = true,
    content: @Composable ColumnScope.() -> Unit,
) {
    Surface(
        modifier = modifier.fillMaxWidth(),
        shape = KepikShapes.Sheet,
        color = MaterialTheme.colorScheme.surfaceContainerHigh,
        contentColor = MaterialTheme.colorScheme.onSurface,
        tonalElevation = KepikElevation.Level2,
    ) {
        Column(modifier = Modifier.fillMaxWidth()) {
            if (showHandle) {
                Box(
                    modifier = Modifier
                        .fillMaxWidth()
                        .padding(top = KepikSpacing.Space125),
                    contentAlignment = Alignment.Center,
                ) {
                    Box(
                        modifier = Modifier
                            .size(width = 32.dp, height = 4.dp)
                            .clip(RoundedCornerShape(2.dp))
                            .background(MaterialTheme.colorScheme.onSurfaceVariant.copy(alpha = 0.4f)),
                    )
                }
            }
            Column(
                modifier = Modifier.padding(
                    start = KepikSpacing.Space250,
                    end = KepikSpacing.Space250,
                    top = KepikSpacing.Space150,
                    bottom = KepikSpacing.Space300,
                ),
                verticalArrangement = Arrangement.spacedBy(KepikSpacing.Space200),
                content = content,
            )
        }
    }
}

@Preview(name = "BottomSheetSurface · light", showBackground = true, widthDp = 412, heightDp = 420)
@Composable
fun BottomSheetSurfaceLightPreview() {
    KepikTheme(darkTheme = false) {
        BottomSheetSurfacePreviewContent()
    }
}

@Preview(
    name = "BottomSheetSurface · dark",
    showBackground = true,
    widthDp = 412,
    heightDp = 420,
    uiMode = android.content.res.Configuration.UI_MODE_NIGHT_YES,
)
@Composable
fun BottomSheetSurfaceDarkPreview() {
    KepikTheme(darkTheme = true) {
        BottomSheetSurfacePreviewContent()
    }
}

@Composable
private fun BottomSheetSurfacePreviewContent() {
    Box(
        modifier = Modifier
            .fillMaxSize()
            .background(MaterialTheme.colorScheme.surfaceContainerLowest),
        contentAlignment = Alignment.BottomCenter,
    ) {
        BottomSheetSurface {
            Text(
                text = "Connection",
                style = MaterialTheme.typography.titleLarge,
            )
            Text(
                text = "The daemon is reachable over the tailnet. Keep this sheet open while the first snapshot arrives.",
                style = MaterialTheme.typography.bodyMedium,
                color = MaterialTheme.colorScheme.onSurfaceVariant,
            )
            KepikButton(
                label = "Continue",
                onClick = {},
                modifier = Modifier.fillMaxWidth(),
            )
        }
    }
}
