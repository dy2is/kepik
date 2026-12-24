package dev.kepik.mobile.ui.components

import android.content.res.Configuration

import androidx.compose.foundation.Canvas
import androidx.compose.foundation.horizontalScroll
import androidx.compose.foundation.layout.Arrangement
import androidx.compose.foundation.layout.Box
import androidx.compose.foundation.layout.Column
import androidx.compose.foundation.layout.Row
import androidx.compose.foundation.layout.fillMaxSize
import androidx.compose.foundation.layout.fillMaxWidth
import androidx.compose.foundation.layout.padding
import androidx.compose.foundation.layout.size
import androidx.compose.foundation.rememberScrollState
import androidx.compose.material3.IconButton
import androidx.compose.material3.IconButtonDefaults
import androidx.compose.material3.LocalContentColor
import androidx.compose.material3.MaterialTheme
import androidx.compose.material3.Surface
import androidx.compose.material3.Text
import androidx.compose.runtime.Composable
import androidx.compose.runtime.LaunchedEffect
import androidx.compose.runtime.getValue
import androidx.compose.runtime.mutableStateOf
import androidx.compose.runtime.remember
import androidx.compose.runtime.setValue
import androidx.compose.ui.Alignment
import androidx.compose.ui.Modifier
import androidx.compose.ui.geometry.CornerRadius
import androidx.compose.ui.geometry.Offset
import androidx.compose.ui.geometry.Size
import androidx.compose.ui.graphics.StrokeCap
import androidx.compose.ui.graphics.drawscope.Stroke
import androidx.compose.ui.platform.LocalClipboardManager
import androidx.compose.ui.semantics.contentDescription
import androidx.compose.ui.semantics.semantics
import androidx.compose.ui.text.AnnotatedString
import androidx.compose.ui.tooling.preview.Preview
import androidx.compose.ui.unit.dp
import dev.kepik.mobile.ui.theme.KepikShapes
import dev.kepik.mobile.ui.theme.KepikTextStyles
import dev.kepik.mobile.ui.theme.KepikTheme
import kotlinx.coroutines.delay
import java.util.Locale

/**
 * Monospace code / tool output on a tonal surface, horizontally scrollable, with a copy affordance.
 * 13sp, 1.45 line height per the architecture contract; long lines never wrap, they scroll.
 */
@Suppress("DEPRECATION")
@Composable
fun CodeBlock(
    code: String,
    modifier: Modifier = Modifier,
    language: String? = null,
) {
    val clipboard = LocalClipboardManager.current
    var copied by remember(code) { mutableStateOf(false) }
    LaunchedEffect(copied) {
        if (copied) {
            delay(1_600)
            copied = false
        }
    }

    Surface(
        modifier = modifier,
        shape = KepikShapes.CardSmall,
        color = MaterialTheme.colorScheme.surfaceContainerHigh,
        contentColor = MaterialTheme.colorScheme.onSurface,
    ) {
        Column {
            Row(
                modifier = Modifier
                    .fillMaxWidth()
                    .padding(start = 16.dp, end = 4.dp, top = 2.dp, bottom = 2.dp),
                verticalAlignment = Alignment.CenterVertically,
            ) {
                Text(
                    text = (language ?: "code").uppercase(Locale.ROOT),
                    style = KepikTextStyles.Overline,
                    color = MaterialTheme.colorScheme.onSurfaceVariant,
                    modifier = Modifier.weight(1f),
                    maxLines = 1,
                )
                IconButton(
                    onClick = {
                        clipboard.setText(AnnotatedString(code))
                        copied = true
                    },
                    colors = IconButtonDefaults.iconButtonColors(
                        contentColor = MaterialTheme.colorScheme.onSurfaceVariant,
                    ),
                    modifier = Modifier.semantics {
                        contentDescription = if (copied) "Copied" else "Copy code"
                    },
                ) {
                    CopyGlyph(copied = copied)
                }
            }

            Box(
                modifier = Modifier
                    .horizontalScroll(rememberScrollState())
                    .padding(start = 16.dp, end = 16.dp, bottom = 14.dp),
            ) {
                Text(
                    text = code,
                    style = KepikTextStyles.Code,
                    color = MaterialTheme.colorScheme.onSurface,
                    softWrap = false,
                )
            }
        }
    }
}

@Composable
private fun CopyGlyph(copied: Boolean) {
    val color = LocalContentColor.current
    Canvas(modifier = Modifier.size(18.dp)) {
        val stroke = 1.6.dp.toPx()
        val corner = CornerRadius(2.dp.toPx())
        if (copied) {
            drawLine(
                color = color,
                start = Offset(size.width * 0.20f, size.height * 0.55f),
                end = Offset(size.width * 0.42f, size.height * 0.76f),
                strokeWidth = stroke,
                cap = StrokeCap.Round,
            )
            drawLine(
                color = color,
                start = Offset(size.width * 0.42f, size.height * 0.76f),
                end = Offset(size.width * 0.82f, size.height * 0.28f),
                strokeWidth = stroke,
                cap = StrokeCap.Round,
            )
        } else {
            val sheet = Size(size.width * 0.50f, size.height * 0.50f)
            drawRoundRect(
                color = color,
                topLeft = Offset(size.width * 0.32f, size.height * 0.12f),
                size = sheet,
                cornerRadius = corner,
                style = Stroke(stroke),
            )
            drawRoundRect(
                color = color,
                topLeft = Offset(size.width * 0.12f, size.height * 0.32f),
                size = sheet,
                cornerRadius = corner,
                style = Stroke(stroke),
            )
        }
    }
}

@Preview(name = "CodeBlock · light", showBackground = true, widthDp = 380)
@Composable
fun CodeBlockLightPreview() {
    KepikTheme(darkTheme = false) {
        Surface(modifier = Modifier.fillMaxSize(), color = MaterialTheme.colorScheme.background) {
            CodeBlockPreviewContent()
        }
    }
}

@Preview(name = "CodeBlock · dark", showBackground = true, widthDp = 380, uiMode = Configuration.UI_MODE_NIGHT_YES)
@Composable
fun CodeBlockDarkPreview() {
    KepikTheme(darkTheme = true) {
        Surface(modifier = Modifier.fillMaxSize(), color = MaterialTheme.colorScheme.background) {
            CodeBlockPreviewContent()
        }
    }
}

@Composable
private fun CodeBlockPreviewContent() {
    Column(
        modifier = Modifier.padding(16.dp),
        verticalArrangement = Arrangement.spacedBy(12.dp),
    ) {
        CodeBlock(
            code = "kepik attach --session s_01HQZK --since-event-n 128",
            language = "shell",
        )
        CodeBlock(
            code = "val snapshot = client.attach(\"s_01HQZK\", sinceEventN = 128L)",
            language = "kotlin",
        )
    }
}
