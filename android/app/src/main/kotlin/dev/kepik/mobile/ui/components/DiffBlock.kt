package dev.kepik.mobile.ui.components

import android.content.ClipData
import android.content.res.Configuration
import androidx.compose.foundation.BorderStroke
import androidx.compose.foundation.background
import androidx.compose.foundation.horizontalScroll
import androidx.compose.foundation.layout.Arrangement
import androidx.compose.foundation.layout.Box
import androidx.compose.foundation.layout.Column
import androidx.compose.foundation.layout.IntrinsicSize
import androidx.compose.foundation.layout.Row
import androidx.compose.foundation.layout.Spacer
import androidx.compose.foundation.layout.fillMaxSize
import androidx.compose.foundation.layout.fillMaxWidth
import androidx.compose.foundation.layout.padding
import androidx.compose.foundation.layout.width
import androidx.compose.foundation.layout.widthIn
import androidx.compose.foundation.rememberScrollState
import androidx.compose.foundation.shape.RoundedCornerShape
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
import androidx.compose.ui.graphics.Color
import androidx.compose.ui.platform.ClipEntry
import androidx.compose.ui.platform.LocalClipboard
import androidx.compose.ui.res.stringResource
import androidx.compose.ui.semantics.contentDescription
import androidx.compose.ui.semantics.semantics
import androidx.compose.ui.text.style.TextOverflow
import androidx.compose.ui.tooling.preview.Preview
import androidx.compose.ui.unit.dp
import dev.kepik.mobile.R
import dev.kepik.mobile.ui.theme.KepikTextStyles
import dev.kepik.mobile.ui.theme.KepikTheme
import kotlinx.coroutines.delay
import kotlinx.coroutines.launch

enum class DiffLineKind {
    Header,
    Hunk,
    Added,
    Removed,
    Context,
}

data class DiffLine(
    val kind: DiffLineKind,
    val text: String,
    val oldLineNumber: Int? = null,
    val newLineNumber: Int? = null,
)

data class ParsedDiff(
    val filePath: String?,
    val lines: List<DiffLine>,
    val additions: Int,
    val deletions: Int,
)

private val HUNK_HEADER_REGEX = Regex("""^@@ -(\d+)(?:,\d+)? \+(\d+)(?:,\d+)? @@""")

/**
 * Returns true if [text] looks like a unified diff (`@@ -a,b +c,d @@`, `---`/`+++` pair, or
 * `diff --git` header). Kept pure Kotlin so JVM tests can verify detection directly.
 */
fun isUnifiedDiff(text: String): Boolean {
    if (text.isBlank()) return false
    var hasHunk = false
    var hasOldFile = false
    var hasNewFile = false
    for (rawLine in text.lineSequence()) {
        val line = rawLine.trimEnd('\r')
        when {
            line.startsWith("diff --git ") -> return true
            HUNK_HEADER_REGEX.containsMatchIn(line) -> {
                hasHunk = true
                break
            }
            line.startsWith("--- ") -> hasOldFile = true
            line.startsWith("+++ ") -> hasNewFile = true
        }
    }
    return hasHunk || (hasOldFile && hasNewFile)
}

/**
 * Parses a unified diff string into typed [DiffLine]s with old/new line numbers and counts.
 */
fun parseUnifiedDiff(text: String): ParsedDiff {
    val lines = mutableListOf<DiffLine>()
    var filePath: String? = null
    var oldLine: Int? = null
    var newLine: Int? = null
    var additions = 0
    var deletions = 0

    for (rawLine in text.lineSequence()) {
        val line = rawLine.trimEnd('\r')
        val hunkMatch = HUNK_HEADER_REGEX.find(line)
        when {
            hunkMatch != null -> {
                oldLine = hunkMatch.groupValues[1].toIntOrNull()
                newLine = hunkMatch.groupValues[2].toIntOrNull()
                lines += DiffLine(kind = DiffLineKind.Hunk, text = line)
            }
            line.startsWith("+++ ") -> {
                val candidate = line.removePrefix("+++ ").trim().removePrefix("b/")
                if (candidate.isNotBlank() && candidate != "/dev/null") {
                    filePath = candidate
                }
                lines += DiffLine(kind = DiffLineKind.Header, text = line)
            }
            line.startsWith("--- ") -> {
                if (filePath == null) {
                    val candidate = line.removePrefix("--- ").trim().removePrefix("a/")
                    if (candidate.isNotBlank() && candidate != "/dev/null") {
                        filePath = candidate
                    }
                }
                lines += DiffLine(kind = DiffLineKind.Header, text = line)
            }
            line.startsWith("diff --git ") ||
                line.startsWith("index ") ||
                line.startsWith("\\ No newline") -> {
                lines += DiffLine(kind = DiffLineKind.Header, text = line)
            }
            line.startsWith("+") -> {
                val n = newLine
                if (newLine != null) newLine = newLine + 1
                additions++
                lines += DiffLine(
                    kind = DiffLineKind.Added,
                    text = line,
                    newLineNumber = n,
                )
            }
            line.startsWith("-") -> {
                val o = oldLine
                if (oldLine != null) oldLine = oldLine + 1
                deletions++
                lines += DiffLine(
                    kind = DiffLineKind.Removed,
                    text = line,
                    oldLineNumber = o,
                )
            }
            else -> {
                val o = oldLine
                val n = newLine
                if (oldLine != null) oldLine = oldLine + 1
                if (newLine != null) newLine = newLine + 1
                lines += DiffLine(
                    kind = DiffLineKind.Context,
                    text = line,
                    oldLineNumber = o,
                    newLineNumber = n,
                )
            }
        }
    }

    return ParsedDiff(
        filePath = filePath,
        lines = lines,
        additions = additions,
        deletions = deletions,
    )
}

/**
 * Unified diff renderer for `edit` and `write` tool outputs.
 *
 * Renders semantic added/removed/hunk highlighting from [KepikTheme.colors], aligned monospace
 * line gutters, horizontal scrolling for long lines, and a modern Copy action via [LocalClipboard].
 */
@Composable
fun DiffBlock(
    diff: String,
    modifier: Modifier = Modifier,
    title: String? = null,
) {
    val parsed = remember(diff) { parseUnifiedDiff(diff) }
    val clipboard = LocalClipboard.current
    val scope = rememberCoroutineScope()
    var copied by remember(diff) { mutableStateOf(false) }

    LaunchedEffect(copied) {
        if (copied) {
            delay(1_600)
            copied = false
        }
    }

    val extended = KepikTheme.colors
    val scheme = MaterialTheme.colorScheme
    val headerLabel = title?.takeIf { it.isNotBlank() }
        ?: parsed.filePath
        ?: stringResource(R.string.diff_label)
    val copyLabel = if (copied) {
        stringResource(R.string.action_copied)
    } else {
        stringResource(R.string.action_copy_diff)
    }

    Surface(
        modifier = modifier,
        shape = RoundedCornerShape(16.dp),
        color = scheme.surfaceContainer,
        contentColor = scheme.onSurface,
        border = BorderStroke(1.dp, extended.hairline),
    ) {
        Column {
            Row(
                modifier = Modifier
                    .fillMaxWidth()
                    .padding(start = 14.dp, end = 4.dp, top = 2.dp, bottom = 2.dp),
                verticalAlignment = Alignment.CenterVertically,
                horizontalArrangement = Arrangement.spacedBy(8.dp),
            ) {
                Text(
                    text = headerLabel,
                    style = KepikTextStyles.Mono,
                    color = scheme.onSurfaceVariant,
                    maxLines = 1,
                    overflow = TextOverflow.Ellipsis,
                    modifier = Modifier.weight(1f),
                )
                if (parsed.additions > 0) {
                    Text(
                        text = "+${parsed.additions}",
                        style = KepikTextStyles.Mono,
                        color = extended.diffAddedFg,
                        maxLines = 1,
                    )
                }
                if (parsed.deletions > 0) {
                    Text(
                        text = "-${parsed.deletions}",
                        style = KepikTextStyles.Mono,
                        color = extended.diffRemovedFg,
                        maxLines = 1,
                    )
                }
                IconButton(
                    onClick = {
                        scope.launch {
                            clipboard.setClipEntry(
                                ClipEntry(ClipData.newPlainText(headerLabel, diff)),
                            )
                            copied = true
                        }
                    },
                    colors = IconButtonDefaults.iconButtonColors(
                        contentColor = if (copied) extended.success else scheme.onSurfaceVariant,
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

            HorizontalDivider(thickness = 0.5.dp, color = extended.hairline)

            val visibleLines =
                remember(parsed) {
                    if (parsed.filePath != null) {
                        parsed.lines.filterNot { it.kind == DiffLineKind.Header }
                    } else {
                        parsed.lines
                    }
                }

            Box(
                modifier = Modifier
                    .fillMaxWidth()
                    .background(scheme.surfaceContainerLow)
                    .horizontalScroll(rememberScrollState())
                    .padding(vertical = 8.dp),
            ) {
                Column(modifier = Modifier.width(IntrinsicSize.Max)) {
                    visibleLines.forEach { line ->
                        DiffRow(line = line)
                    }
                }
            }
        }
    }
}

@Composable
private fun DiffRow(line: DiffLine) {
    val extended = KepikTheme.colors
    val scheme = MaterialTheme.colorScheme
    val (bg, fg) = when (line.kind) {
        DiffLineKind.Added -> extended.diffAddedBg to extended.diffAddedFg
        DiffLineKind.Removed -> extended.diffRemovedBg to extended.diffRemovedFg
        DiffLineKind.Hunk -> extended.diffHunkBg to extended.diffHunkFg
        DiffLineKind.Header -> scheme.surfaceContainerHighest.copy(alpha = 0.5f) to scheme.onSurfaceVariant
        DiffLineKind.Context -> Color.Transparent to scheme.onSurface
    }
    val lineNum = when (line.kind) {
        DiffLineKind.Added -> line.newLineNumber?.toString().orEmpty()
        DiffLineKind.Removed -> line.oldLineNumber?.toString().orEmpty()
        DiffLineKind.Context -> (line.newLineNumber ?: line.oldLineNumber)?.toString().orEmpty()
        DiffLineKind.Hunk, DiffLineKind.Header -> ""
    }

    Row(
        modifier = Modifier
            .fillMaxWidth()
            .background(bg)
            .padding(horizontal = 12.dp, vertical = 2.dp),
        verticalAlignment = Alignment.CenterVertically,
    ) {
        Text(
            text = lineNum,
            style = KepikTextStyles.CodeSmall,
            color = fg.copy(alpha = 0.55f),
            softWrap = false,
            modifier = Modifier.widthIn(min = 28.dp),
        )
        Spacer(modifier = Modifier.width(8.dp))
        Text(
            text = line.text,
            style = KepikTextStyles.Code,
            color = fg,
            softWrap = false,
        )
    }
}

@Preview(name = "DiffBlock · light", showBackground = true, widthDp = 380)
@Composable
fun DiffBlockLightPreview() {
    KepikTheme(darkTheme = false) {
        Surface(modifier = Modifier.fillMaxSize(), color = MaterialTheme.colorScheme.background) {
            DiffBlockPreviewContent()
        }
    }
}

@Preview(name = "DiffBlock · dark", showBackground = true, widthDp = 380, uiMode = Configuration.UI_MODE_NIGHT_YES)
@Composable
fun DiffBlockDarkPreview() {
    KepikTheme(darkTheme = true) {
        Surface(modifier = Modifier.fillMaxSize(), color = MaterialTheme.colorScheme.background) {
            DiffBlockPreviewContent()
        }
    }
}

@Composable
private fun DiffBlockPreviewContent() {
    DiffBlock(
        diff = """
            --- a/ui/theme/Type.kt
            +++ b/ui/theme/Type.kt
            @@ -145,7 +145,7 @@
                 labelSmall = TextStyle(
                     fontFamily = KepikBodyFont,
                     fontWeight = FontWeight.Medium,
            -        fontSize = 11.sp,
            +        fontSize = 12.sp,
                     lineHeight = 16.sp,
                     letterSpacing = 0.5.sp,
                 ),
        """.trimIndent(),
        modifier = Modifier.padding(16.dp),
    )
}
