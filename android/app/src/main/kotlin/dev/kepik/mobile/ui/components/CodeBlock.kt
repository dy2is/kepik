package dev.kepik.mobile.ui.components

import android.content.ClipData
import android.content.res.Configuration
import androidx.compose.foundation.BorderStroke
import androidx.compose.foundation.background
import androidx.compose.foundation.horizontalScroll
import androidx.compose.foundation.layout.Arrangement
import androidx.compose.foundation.layout.Box
import androidx.compose.foundation.layout.Column
import androidx.compose.foundation.layout.Row
import androidx.compose.foundation.layout.fillMaxSize
import androidx.compose.foundation.layout.fillMaxWidth
import androidx.compose.foundation.layout.padding
import androidx.compose.foundation.rememberScrollState
import androidx.compose.foundation.shape.RoundedCornerShape
import androidx.compose.foundation.text.selection.DisableSelection
import androidx.compose.material3.HorizontalDivider
import androidx.compose.material3.IconButton
import androidx.compose.material3.IconButtonDefaults
import androidx.compose.material3.MaterialTheme
import androidx.compose.material3.Surface
import androidx.compose.material3.Text
import androidx.compose.runtime.Composable
import androidx.compose.runtime.LaunchedEffect
import androidx.compose.runtime.getValue
import androidx.compose.runtime.mutableStateOf
import androidx.compose.runtime.remember
import androidx.compose.runtime.rememberCoroutineScope
import androidx.compose.runtime.setValue
import androidx.compose.ui.Alignment
import androidx.compose.ui.Modifier
import androidx.compose.ui.platform.ClipEntry
import androidx.compose.ui.platform.LocalClipboard
import androidx.compose.ui.res.stringResource
import androidx.compose.ui.semantics.contentDescription
import androidx.compose.ui.semantics.semantics
import androidx.compose.ui.tooling.preview.Preview
import androidx.compose.ui.unit.dp
import dev.kepik.mobile.R
import dev.kepik.mobile.ui.theme.KepikTextStyles
import dev.kepik.mobile.ui.theme.KepikTheme
import kotlinx.coroutines.delay
import kotlinx.coroutines.launch
import java.util.Locale

/**
 * Monospace code / tool output on a tonal surface, horizontally scrollable, with a copy affordance.
 * 13sp, 1.45 line height per the architecture contract; long lines never wrap, they scroll.
 */
@Composable
fun CodeBlock(
    code: String,
    modifier: Modifier = Modifier,
    language: String? = null,
) {
    val clipboard = LocalClipboard.current
    val scope = rememberCoroutineScope()
    var copied by remember(code) { mutableStateOf(false) }
    LaunchedEffect(copied) {
        if (copied) {
            delay(1_600)
            copied = false
        }
    }

    val copyLabel = if (copied) {
        stringResource(R.string.action_copied)
    } else {
        stringResource(R.string.action_copy_code)
    }
    val label = (language?.takeIf { it.isNotBlank() } ?: stringResource(R.string.code_label)).lowercase(Locale.ROOT)
    val scheme = MaterialTheme.colorScheme
    val hairline = KepikTheme.colors.hairline

    Surface(
        modifier = modifier,
        shape = RoundedCornerShape(16.dp),
        color = scheme.surfaceContainer,
        contentColor = scheme.onSurface,
        border = BorderStroke(0.5.dp, hairline),
    ) {
        Column {
            // The name and the button are not code: a selection that starts above must not copy them.
            DisableSelection {
                Row(
                    modifier = Modifier
                        .fillMaxWidth()
                        .padding(start = 14.dp, end = 4.dp, top = 2.dp, bottom = 2.dp),
                    verticalAlignment = Alignment.CenterVertically,
                ) {
                    Text(
                        text = label,
                        style = MaterialTheme.typography.labelMedium,
                        color = scheme.onSurfaceVariant,
                        modifier = Modifier.weight(1f),
                        maxLines = 1,
                    )
                    IconButton(
                        onClick = {
                            scope.launch {
                                clipboard.setClipEntry(
                                    ClipEntry(ClipData.newPlainText(label, code)),
                                )
                                copied = true
                            }
                        },
                        colors = IconButtonDefaults.iconButtonColors(
                            contentColor = if (copied) {
                                KepikTheme.colors.success
                            } else {
                                scheme.onSurfaceVariant
                            },
                        ),
                        modifier = Modifier.semantics { contentDescription = copyLabel },
                    ) {
                        KepikSymbol(
                            glyph = if (copied) KepikIcons.CHECK else KepikIcons.COPY,
                            contentDescription = null,
                            size = 18.dp,
                        )
                    }
                }
            }

            HorizontalDivider(thickness = 0.5.dp, color = hairline)

            Box(
                modifier = Modifier
                    .fillMaxWidth()
                    .background(scheme.surfaceContainerLow)
                    .horizontalScroll(rememberScrollState())
                    .padding(horizontal = 16.dp, vertical = 12.dp),
            ) {
                Text(
                    text = code,
                    style = KepikTextStyles.Code,
                    color = scheme.onSurface,
                    softWrap = false,
                )
            }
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
