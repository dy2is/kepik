package dev.kepik.mobile.ui.components

import android.content.res.Configuration

import androidx.compose.foundation.background
import androidx.compose.foundation.border
import androidx.compose.foundation.rememberScrollState
import androidx.compose.foundation.verticalScroll
import androidx.compose.foundation.layout.Arrangement
import androidx.compose.foundation.layout.Box
import androidx.compose.foundation.layout.Column
import androidx.compose.foundation.layout.PaddingValues
import androidx.compose.foundation.layout.Row
import androidx.compose.foundation.layout.fillMaxSize
import androidx.compose.foundation.layout.fillMaxWidth
import androidx.compose.foundation.layout.height
import androidx.compose.foundation.layout.padding
import androidx.compose.foundation.layout.size
import androidx.compose.foundation.layout.width
import androidx.compose.foundation.lazy.LazyColumn
import androidx.compose.foundation.shape.CircleShape
import androidx.compose.foundation.shape.RoundedCornerShape
import androidx.compose.material3.MaterialTheme
import androidx.compose.material3.Surface
import androidx.compose.material3.Text
import androidx.compose.runtime.Composable
import androidx.compose.ui.Alignment
import androidx.compose.ui.Modifier
import androidx.compose.ui.draw.clip
import androidx.compose.ui.graphics.Brush
import androidx.compose.ui.graphics.Color
import androidx.compose.ui.graphics.SolidColor
import androidx.compose.ui.graphics.toArgb
import androidx.compose.ui.text.font.FontWeight
import androidx.compose.ui.tooling.preview.Preview
import androidx.compose.ui.unit.dp
import dev.kepik.mobile.ui.theme.KepikAccent
import dev.kepik.mobile.ui.theme.KepikShapeScale
import dev.kepik.mobile.ui.theme.KepikShapes
import dev.kepik.mobile.ui.theme.KepikSpacing
import dev.kepik.mobile.ui.theme.KepikTextStyles
import dev.kepik.mobile.ui.theme.KepikTheme
import dev.kepik.mobile.ui.theme.ThemeMode
import java.util.Locale

/**
 * Preview-only theme gallery. It exercises every token and component on one scrollable,
 * full-bleed screen: the background runs behind the system bars, the top bar is transparent, and
 * the list scrolls under it.
 *
 * Render with `android preview render` or open the previews in Android Studio. This is not wired
 * into navigation; the template `MainScreen` stays untouched.
 */
@Composable
fun ThemeGalleryScreen(
    accent: KepikAccent = KepikAccent.Default,
    modifier: Modifier = Modifier,
) {
    KepikScaffold(
        modifier = modifier,
        topBar = {
            KepikTopBar(
                title = {
                    KepikTopBarTitle(
                        title = "Kepik",
                        overline = "Material 3 Expressive",
                    )
                },
                actions = {
                    ConnectionPill(
                        state = ConnectionState.Connected,
                        latencyMs = 24,
                        onClick = {},
                        modifier = Modifier.padding(end = 8.dp),
                    )
                },
            )
        },
    ) { padding ->
        TonalBackdrop {
            LazyColumn(
                modifier = Modifier.fillMaxSize(),
                contentPadding = PaddingValues(
                    start = KepikSpacing.Space250,
                    end = KepikSpacing.Space250,
                    top = padding.calculateTopPadding() + KepikSpacing.Space100,
                    bottom = padding.calculateBottomPadding() + KepikSpacing.Space400,
                ),
                verticalArrangement = Arrangement.spacedBy(KepikSpacing.Space300),
            ) {
                item {
                    KepikHero(
                        overline = "Kepik",
                        title = "A precise instrument for live sessions.",
                    ) {
                        Text(
                            text = "Follow a turn, approve a gate, and read tool output without losing the thread.",
                            style = MaterialTheme.typography.bodyLarge,
                        )
                    }
                }
                item { AccentSection(accent) }
                item { PaletteSection() }
                item { TypeSection() }
                item { ShapeSection() }
                item { ExpressiveSection() }
                item { ComponentsSection() }
                item { FullBleedNote() }
            }
        }
    }
}

@Composable
private fun AccentSection(selected: KepikAccent) {
    Column(verticalArrangement = Arrangement.spacedBy(10.dp)) {
        SectionHeader(title = "Accent", trailing = {
            Text(
                text = selected.label,
                style = KepikTextStyles.Mono,
                color = MaterialTheme.colorScheme.primary,
            )
        })
        Row(
            modifier = Modifier.fillMaxWidth(),
            horizontalArrangement = Arrangement.SpaceBetween,
        ) {
            KepikAccent.entries.forEach { accent ->
                AccentSwatch(accent = accent, selected = accent == selected)
            }
        }
    }
}

@Composable
private fun AccentSwatch(accent: KepikAccent, selected: Boolean) {
    val colors = MaterialTheme.colorScheme
    val brush: Brush = accent.seed?.let { SolidColor(it) }
        ?: Brush.sweepGradient(
            listOf(colors.primary, colors.tertiary, colors.secondary, colors.primary),
        )
    Column(
        horizontalAlignment = Alignment.CenterHorizontally,
        verticalArrangement = Arrangement.spacedBy(6.dp),
    ) {
        Box(
            modifier = Modifier
                .size(42.dp)
                .border(
                    width = if (selected) 2.dp else 1.dp,
                    color = if (selected) colors.primary else colors.outlineVariant,
                    shape = CircleShape,
                )
                .padding(4.dp)
                .clip(CircleShape)
                .background(brush),
        )
        Text(
            text = accent.label,
            style = MaterialTheme.typography.labelSmall,
            color = if (selected) colors.onSurface else colors.onSurfaceVariant,
            maxLines = 1,
        )
    }
}

@Composable
private fun PaletteSection() {
    val colors = MaterialTheme.colorScheme
    val swatches = listOf(
        "primary" to colors.primary,
        "secondary" to colors.secondary,
        "tertiary" to colors.tertiary,
        "primary container" to colors.primaryContainer,
        "secondary container" to colors.secondaryContainer,
        "tertiary container" to colors.tertiaryContainer,
        "surface" to colors.surface,
        "surface container" to colors.surfaceContainer,
        "surface highest" to colors.surfaceContainerHighest,
        "outline" to colors.outline,
        "error" to colors.error,
        "error container" to colors.errorContainer,
    )

    Column(verticalArrangement = Arrangement.spacedBy(10.dp)) {
        SectionHeader(title = "Palette")
        swatches.chunked(3).forEach { row ->
            Row(
                modifier = Modifier.fillMaxWidth(),
                horizontalArrangement = Arrangement.spacedBy(8.dp),
            ) {
                row.forEach { (label, color) ->
                    PaletteSwatch(label = label, color = color, modifier = Modifier.weight(1f))
                }
            }
        }
    }
}

@Composable
private fun PaletteSwatch(label: String, color: Color, modifier: Modifier = Modifier) {
    Column(modifier = modifier, verticalArrangement = Arrangement.spacedBy(4.dp)) {
        Box(
            modifier = Modifier
                .fillMaxWidth()
                .height(44.dp)
                .clip(RoundedCornerShape(12.dp))
                .background(color)
                .border(1.dp, MaterialTheme.colorScheme.outlineVariant, RoundedCornerShape(12.dp)),
        )
        Text(
            text = label,
            style = MaterialTheme.typography.labelSmall,
            color = MaterialTheme.colorScheme.onSurface,
            maxLines = 1,
        )
        Text(
            text = color.hex(),
            style = KepikTextStyles.Mono.copy(fontSize = MaterialTheme.typography.labelSmall.fontSize),
            color = MaterialTheme.colorScheme.onSurfaceVariant,
            maxLines = 1,
        )
    }
}

@Composable
private fun TypeSection() {
    val colors = MaterialTheme.colorScheme
    Column(verticalArrangement = Arrangement.spacedBy(8.dp)) {
        SectionHeader(title = "Type")
        Text(
            text = "Instrument",
            style = MaterialTheme.typography.displaySmall,
            color = colors.onSurface,
        )
        Text(
            text = "Sessions",
            style = MaterialTheme.typography.headlineMedium,
            color = colors.onSurface,
        )
        Text(
            text = "A precise transcript",
            style = MaterialTheme.typography.titleLarge,
            color = colors.onSurface,
        )
        Text(
            text = "Body sits at 16sp with a 24sp line height, so long turns stay readable.",
            style = MaterialTheme.typography.bodyLarge,
            color = colors.onSurface,
        )
        Row(horizontalArrangement = Arrangement.spacedBy(12.dp)) {
            Text(
                text = "LABEL 13",
                style = MaterialTheme.typography.labelLarge,
                color = colors.primary,
            )
            Text(
                text = "42 ms",
                style = KepikTextStyles.Mono,
                color = colors.onSurfaceVariant,
            )
        }
        Text(
            text = "val state = client.state.value",
            style = KepikTextStyles.Code,
            color = colors.onSurfaceVariant,
        )
    }
}

@Composable
private fun ExpressiveSection() {
    val colors = MaterialTheme.colorScheme
    Column(verticalArrangement = Arrangement.spacedBy(KepikSpacing.Space150)) {
        SectionHeader(title = "Expressive primitives")

        KepikCard(onClick = {}) {
            Text(
                text = "Release train",
                style = MaterialTheme.typography.titleLarge,
            )
            Text(
                text = "opus · ~/kepik · 2 attached",
                style = MaterialTheme.typography.bodyMedium,
                color = colors.onSurfaceVariant,
                modifier = Modifier.padding(top = KepikSpacing.Space75),
            )
            Row(
                modifier = Modifier.padding(top = KepikSpacing.Space150),
                horizontalArrangement = Arrangement.spacedBy(KepikSpacing.Space100),
            ) {
                StatusChip(label = "Live", live = true)
                StatusChip(label = "Queued")
            }
        }

        Row(
            horizontalArrangement = Arrangement.spacedBy(KepikSpacing.Space150),
            verticalAlignment = Alignment.CenterVertically,
        ) {
            KepikButton(label = "Approve", onClick = {})
            KepikTextButton(label = "Deny", onClick = {})
        }

        KepikCard(
            color = colors.surfaceContainerHigh,
            tonalBorder = true,
        ) {
            Text(
                text = "Gate preview",
                style = MaterialTheme.typography.titleMedium,
            )
            Text(
                text = "write src/main.rs",
                style = KepikTextStyles.Code,
                color = colors.onSurfaceVariant,
                modifier = Modifier.padding(top = KepikSpacing.Space75),
            )
        }

        Box(
            modifier = Modifier
                .fillMaxWidth()
                .clip(KepikShapes.ExtraLargeIncreased)
                .background(colors.surfaceContainerLow)
                .padding(top = KepikSpacing.Space200),
        ) {
            BottomSheetSurface {
                Text(
                    text = "Connection",
                    style = MaterialTheme.typography.titleLarge,
                )
                Text(
                    text = "Tailscale · windows2dysis",
                    style = MaterialTheme.typography.bodyMedium,
                    color = colors.onSurfaceVariant,
                )
                KepikButton(
                    label = "Continue",
                    onClick = {},
                    modifier = Modifier.fillMaxWidth(),
                )
            }
        }
    }
}

@Composable
private fun ExpressiveScene() {
    TonalBackdrop {
        Column(
            modifier = Modifier
                .fillMaxSize()
                .verticalScroll(rememberScrollState())
                .padding(KepikSpacing.Space250),
            verticalArrangement = Arrangement.spacedBy(KepikSpacing.Space200),
        ) {
            KepikHero(
                overline = "Kepik · sessions",
                title = "A precise instrument for live sessions.",
            ) {
                Text(
                    text = "Follow a turn, approve a gate, and read tool output without losing the thread.",
                    style = MaterialTheme.typography.bodyLarge,
                )
            }
            KepikCard(onClick = {}) {
                Row(
                    modifier = Modifier.fillMaxWidth(),
                    verticalAlignment = Alignment.CenterVertically,
                ) {
                    Monogram(name = "Release train", size = 44.dp)
                    Column(modifier = Modifier.padding(start = KepikSpacing.Space150)) {
                        Text(
                            text = "Release train",
                            style = MaterialTheme.typography.titleLarge,
                        )
                        Text(
                            text = "opus · ~/kepik",
                            style = MaterialTheme.typography.bodyMedium,
                            color = MaterialTheme.colorScheme.onSurfaceVariant,
                        )
                    }
                }
                Row(
                    modifier = Modifier.padding(top = KepikSpacing.Space150),
                    horizontalArrangement = Arrangement.spacedBy(KepikSpacing.Space100),
                ) {
                    StatusChip(label = "Live", live = true)
                    StatusChip(label = "2 attached")
                }
            }
            Row(
                horizontalArrangement = Arrangement.spacedBy(KepikSpacing.Space150),
                verticalAlignment = Alignment.CenterVertically,
            ) {
                KepikButton(label = "Open", onClick = {})
                KepikTextButton(label = "Settings", onClick = {})
            }
            KepikCard(
                color = MaterialTheme.colorScheme.surfaceContainerHigh,
                tonalBorder = true,
            ) {
                Text(
                    text = "Gate · write access",
                    style = MaterialTheme.typography.titleMedium,
                )
                Text(
                    text = "The agent wants to write src/main.rs inside ~/kepik.",
                    style = MaterialTheme.typography.bodyMedium,
                    color = MaterialTheme.colorScheme.onSurfaceVariant,
                    modifier = Modifier.padding(top = KepikSpacing.Space75),
                )
                CodeBlock(
                    code = "write src/main.rs",
                    language = "tool",
                    modifier = Modifier.padding(top = KepikSpacing.Space150),
                )
            }
            BottomSheetSurface {
                Text(
                    text = "Connection",
                    style = MaterialTheme.typography.titleLarge,
                )
                Text(
                    text = "Tailscale · windows2dysis",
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
}

@Composable
private fun ShapeSection() {
    val colors = MaterialTheme.colorScheme
    val shapes = listOf(
        "8" to KepikShapeScale.extraSmall,
        "12" to KepikShapeScale.small,
        "16" to KepikShapeScale.medium,
        "24" to KepikShapeScale.large,
        "32" to KepikShapeScale.extraLarge,
        "28" to KepikShapes.Card,
        "20" to KepikShapes.Chip,
    )
    Column(verticalArrangement = Arrangement.spacedBy(10.dp)) {
        SectionHeader(title = "Shapes")
        Row(
            modifier = Modifier.fillMaxWidth(),
            horizontalArrangement = Arrangement.spacedBy(8.dp),
        ) {
            shapes.forEach { (label, shape) ->
                Column(
                    modifier = Modifier.weight(1f),
                    horizontalAlignment = Alignment.CenterHorizontally,
                    verticalArrangement = Arrangement.spacedBy(4.dp),
                ) {
                    Box(
                        modifier = Modifier
                            .size(48.dp)
                            .clip(shape)
                            .background(colors.surfaceContainerHigh)
                            .border(1.dp, colors.outlineVariant, shape),
                    )
                    Text(
                        text = label,
                        style = MaterialTheme.typography.labelSmall,
                        color = colors.onSurfaceVariant,
                    )
                }
            }
        }
    }
}

@Composable
private fun ComponentsSection() {
    Column(verticalArrangement = Arrangement.spacedBy(10.dp)) {
        SectionHeader(title = "Connection")
        Row(horizontalArrangement = Arrangement.spacedBy(8.dp)) {
            ConnectionPill(ConnectionState.Connected, 24, onClick = {})
            ConnectionPill(ConnectionState.Connecting, null, onClick = {})
        }
        Row(horizontalArrangement = Arrangement.spacedBy(8.dp)) {
            ConnectionPill(ConnectionState.Reconnecting, null, onClick = {})
            ConnectionPill(ConnectionState.Failed, null, onClick = {})
            ConnectionPill(ConnectionState.Idle, null, onClick = {})
        }

        SectionHeader(title = "Identity", trailing = {
            Text(
                text = "deterministic",
                style = KepikTextStyles.Mono,
                color = MaterialTheme.colorScheme.onSurfaceVariant,
            )
        })
        Row(horizontalArrangement = Arrangement.spacedBy(10.dp)) {
            Monogram("Kepik")
            Monogram("Ada Lovelace")
            Monogram("s_01HQZK")
            Monogram("Release train")
        }

        SectionHeader(title = "Running")
        Row(
            verticalAlignment = Alignment.CenterVertically,
            horizontalArrangement = Arrangement.spacedBy(20.dp),
        ) {
            RunningDot(elapsedMillis = 83_000)
            Row(
                verticalAlignment = Alignment.CenterVertically,
                horizontalArrangement = Arrangement.spacedBy(4.dp),
            ) {
                Text(
                    text = "Generating",
                    style = MaterialTheme.typography.bodyLarge,
                    color = MaterialTheme.colorScheme.onSurface,
                )
                StreamingCursor()
            }
        }

        SectionHeader(title = "Output")
        CodeBlock(
            code = "kepik attach --session s_01HQZK --since-event-n 128",
            language = "shell",
        )

        SectionHeader(title = "Empty")
        Box(
            modifier = Modifier
                .fillMaxWidth()
                .height(300.dp),
        ) {
            EmptyState(
                title = "No sessions yet",
                body = "Pair with your PC to see live sessions.",
                actionLabel = "Pair a device",
                onAction = {},
            )
        }
    }
}

@Composable
private fun FullBleedNote() {
    val colors = MaterialTheme.colorScheme
    Surface(
        shape = KepikShapes.Card,
        color = colors.secondaryContainer,
        contentColor = colors.onSecondaryContainer,
    ) {
        Column(
            modifier = Modifier.padding(20.dp),
            verticalArrangement = Arrangement.spacedBy(6.dp),
        ) {
            Text(
                text = "Full-bleed",
                style = MaterialTheme.typography.titleMedium,
                fontWeight = FontWeight.SemiBold,
            )
            Text(
                text = "The background is painted behind the status and navigation bars. " +
                    "Both bars are transparent; the icon appearance follows light/dark.",
                style = MaterialTheme.typography.bodyMedium,
            )
        }
    }
}

private fun Color.hex(): String =
    String.format(Locale.ROOT, "#%06X", toArgb() and 0xFFFFFF)

@Preview(
    name = "Gallery · Lagoon · light",
    showBackground = true,
    showSystemUi = true,
    device = "spec:width=412dp,height=915dp,dpi=440",
)
@Composable
fun ThemeGalleryLagoonLightPreview() {
    KepikTheme(accent = KepikAccent.Lagoon, darkTheme = false) {
        ThemeGalleryScreen(accent = KepikAccent.Lagoon)
    }
}

@Preview(
    name = "Gallery · Lagoon · dark",
    showBackground = true,
    showSystemUi = true,
    uiMode = Configuration.UI_MODE_NIGHT_YES,
    device = "spec:width=412dp,height=915dp,dpi=440",
)
@Composable
fun ThemeGalleryLagoonDarkPreview() {
    KepikTheme(accent = KepikAccent.Lagoon, darkTheme = true) {
        ThemeGalleryScreen(accent = KepikAccent.Lagoon)
    }
}

@Preview(
    name = "Gallery · Ember · light",
    showBackground = true,
    showSystemUi = true,
    device = "spec:width=412dp,height=915dp,dpi=440",
)
@Composable
fun ThemeGalleryEmberLightPreview() {
    KepikTheme(accent = KepikAccent.Ember, darkTheme = false) {
        ThemeGalleryScreen(accent = KepikAccent.Ember)
    }
}

@Preview(
    name = "Gallery · dynamic · light",
    showBackground = true,
    showSystemUi = true,
    device = "spec:width=412dp,height=915dp,dpi=440",
)
@Composable
fun ThemeGalleryDynamicLightPreview() {
    KepikTheme(mode = ThemeMode.Dynamic, seed = null, darkTheme = false) {
        ThemeGalleryScreen(accent = KepikAccent.System)
    }
}

@Preview(
    name = "Gallery · components · light",
    showBackground = true,
    widthDp = 412,
    heightDp = 915,
)
@Composable
fun ThemeGalleryComponentsLightPreview() {
    KepikTheme(accent = KepikAccent.Lagoon, darkTheme = false) {
        GalleryComponentsBody()
    }
}

@Preview(
    name = "Gallery · components · dark",
    showBackground = true,
    widthDp = 412,
    heightDp = 915,
    uiMode = Configuration.UI_MODE_NIGHT_YES,
)
@Composable
fun ThemeGalleryComponentsDarkPreview() {
    KepikTheme(accent = KepikAccent.Lagoon, darkTheme = true) {
        GalleryComponentsBody()
    }
}

@Composable
private fun GalleryComponentsBody() {
    Surface(modifier = Modifier.fillMaxSize(), color = MaterialTheme.colorScheme.background) {
        LazyColumn(
            contentPadding = PaddingValues(20.dp),
            verticalArrangement = Arrangement.spacedBy(24.dp),
        ) {
            item { ShapeSection() }
            item { ExpressiveSection() }
            item { ComponentsSection() }
            item { FullBleedNote() }
        }
    }
}

@Preview(
    name = "Scene · light",
    showBackground = true,
    showSystemUi = true,
    device = "spec:width=412dp,height=915dp,dpi=440",
)
@Composable
fun ExpressiveSceneLightPreview() {
    KepikTheme(accent = KepikAccent.Lagoon, darkTheme = false) {
        ExpressiveScene()
    }
}

@Preview(
    name = "Scene · dark",
    showBackground = true,
    showSystemUi = true,
    uiMode = Configuration.UI_MODE_NIGHT_YES,
    device = "spec:width=412dp,height=915dp,dpi=440",
)
@Composable
fun ExpressiveSceneDarkPreview() {
    KepikTheme(accent = KepikAccent.Lagoon, darkTheme = true) {
        ExpressiveScene()
    }
}

@Preview(
    name = "Gallery · dark swatches",
    showBackground = true,
    widthDp = 412,
    heightDp = 500,
    uiMode = Configuration.UI_MODE_NIGHT_YES,
)
@Composable
fun ThemeGalleryDarkSwatchesPreview() {
    KepikTheme(accent = KepikAccent.Rose, darkTheme = true) {
        Surface(modifier = Modifier.fillMaxSize(), color = MaterialTheme.colorScheme.background) {
            Column(modifier = Modifier.padding(20.dp)) {
                AccentSection(selected = KepikAccent.Rose)
                PaletteSection()
            }
        }
    }
}
