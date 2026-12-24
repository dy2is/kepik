package dev.kepik.mobile.ui.components

import android.content.res.Configuration

import androidx.compose.foundation.layout.Column
import androidx.compose.foundation.layout.Arrangement
import androidx.compose.foundation.layout.PaddingValues
import androidx.compose.foundation.layout.RowScope
import androidx.compose.foundation.layout.WindowInsets
import androidx.compose.foundation.layout.fillMaxSize
import androidx.compose.foundation.layout.padding
import androidx.compose.foundation.layout.safeDrawing
import androidx.compose.foundation.lazy.LazyColumn
import androidx.compose.material3.ExperimentalMaterial3Api
import androidx.compose.material3.MaterialTheme
import androidx.compose.material3.Scaffold
import androidx.compose.material3.Surface
import androidx.compose.material3.Text
import androidx.compose.material3.TopAppBar
import androidx.compose.material3.TopAppBarDefaults
import androidx.compose.runtime.Composable
import androidx.compose.ui.Modifier
import androidx.compose.ui.graphics.Color
import androidx.compose.ui.tooling.preview.Preview
import androidx.compose.ui.unit.dp
import dev.kepik.mobile.ui.theme.KepikShapes
import dev.kepik.mobile.ui.theme.KepikTextStyles
import dev.kepik.mobile.ui.theme.KepikTheme

/**
 * The app's only scaffold.
 *
 * It paints [MaterialTheme.colorScheme.background] behind everything and lets the content run
 * behind the system bars. `WindowInsets.safeDrawing` is applied once, here, so screens never
 * re-invent inset math: the top bar consumes the status-bar inset itself, and the content padding
 * accounts for the bar height plus the navigation-bar/IME inset.
 *
 * Full-bleed pattern (transcript, gallery):
 * ```
 * KepikScaffold(topBar = { KepikTopBar(title = { ... }) }) { padding ->
 *     LazyColumn(
 *         contentPadding = PaddingValues(
 *             top = padding.calculateTopPadding(),
 *             bottom = padding.calculateBottomPadding(),
 *             start = 20.dp, end = 20.dp,
 *         ),
 *     ) { ... }   // no Modifier.padding(padding): items scroll under the transparent bar
 * }
 * ```
 *
 * Padded pattern (settings, forms):
 * ```
 * KepikScaffold(topBar = { KepikTopBar(...) }) { padding ->
 *     Column(Modifier.padding(padding)) { ... }
 * }
 * ```
 *
 * Do not set window bar colors; [dev.kepik.mobile.ui.theme.KepikTheme] keeps them transparent.
 */
@Composable
fun KepikScaffold(
    modifier: Modifier = Modifier,
    topBar: @Composable () -> Unit = {},
    bottomBar: @Composable () -> Unit = {},
    snackbarHost: @Composable () -> Unit = {},
    floatingActionButton: @Composable () -> Unit = {},
    containerColor: Color = MaterialTheme.colorScheme.background,
    contentWindowInsets: WindowInsets = WindowInsets.safeDrawing,
    content: @Composable (PaddingValues) -> Unit,
) {
    Scaffold(
        modifier = modifier,
        containerColor = containerColor,
        contentColor = MaterialTheme.colorScheme.onBackground,
        topBar = topBar,
        bottomBar = bottomBar,
        snackbarHost = snackbarHost,
        floatingActionButton = floatingActionButton,
        contentWindowInsets = contentWindowInsets,
        content = content,
    )
}

/**
 * Transparent-by-default top bar. The title sits on the app background; content scrolls under it.
 * Pass a surface color only when a screen needs a hard separation (never a saturated strip).
 */
@OptIn(ExperimentalMaterial3Api::class)
@Composable
fun KepikTopBar(
    title: @Composable () -> Unit,
    modifier: Modifier = Modifier,
    navigationIcon: @Composable () -> Unit = {},
    actions: @Composable RowScope.() -> Unit = {},
    containerColor: Color = Color.Transparent,
) {
    TopAppBar(
        title = title,
        modifier = modifier,
        navigationIcon = navigationIcon,
        actions = actions,
        colors = TopAppBarDefaults.topAppBarColors(
            containerColor = containerColor,
            scrolledContainerColor = containerColor,
            titleContentColor = MaterialTheme.colorScheme.onSurface,
            navigationIconContentColor = MaterialTheme.colorScheme.onSurfaceVariant,
            actionIconContentColor = MaterialTheme.colorScheme.onSurfaceVariant,
        ),
    )
}

/** Compact instrument title used by [KepikTopBar]: a quiet overline plus a strong title. */
@Composable
fun KepikTopBarTitle(
    title: String,
    overline: String? = null,
    modifier: Modifier = Modifier,
) {
    Column(modifier = modifier) {
        if (overline != null) {
            Text(
                text = overline.uppercase(),
                style = KepikTextStyles.Overline,
                color = MaterialTheme.colorScheme.onSurfaceVariant,
            )
        }
        Text(
            text = title,
            style = MaterialTheme.typography.titleLarge,
            color = MaterialTheme.colorScheme.onSurface,
        )
    }
}

@Preview(name = "KepikScaffold · light", showBackground = true, widthDp = 412, heightDp = 915)
@Composable
fun KepikScaffoldLightPreview() {
    KepikTheme(darkTheme = false) {
        KepikScaffoldPreviewBody()
    }
}

@Preview(
    name = "KepikScaffold · dark",
    showBackground = true,
    widthDp = 412,
    heightDp = 915,
    uiMode = Configuration.UI_MODE_NIGHT_YES,
)
@Composable
fun KepikScaffoldDarkPreview() {
    KepikTheme(darkTheme = true) {
        KepikScaffoldPreviewBody()
    }
}

@Composable
private fun KepikScaffoldPreviewBody() {
    KepikScaffold(
        topBar = {
            KepikTopBar(
                title = { KepikTopBarTitle(title = "Sessions", overline = "Kepik") },
                actions = {
                    ConnectionPill(
                        state = ConnectionState.Connected,
                        latencyMs = 18,
                        onClick = {},
                        modifier = Modifier.padding(end = 8.dp),
                    )
                },
            )
        },
    ) { padding ->
        LazyColumn(
            modifier = Modifier.fillMaxSize(),
            contentPadding = PaddingValues(
                start = 20.dp,
                end = 20.dp,
                top = padding.calculateTopPadding() + 8.dp,
                bottom = padding.calculateBottomPadding() + 24.dp,
            ),
            verticalArrangement = Arrangement.spacedBy(12.dp),
        ) {
            items(6) { index ->
                Surface(
                    shape = KepikShapes.Card,
                    color = MaterialTheme.colorScheme.surfaceContainerLow,
                ) {
                    Column(
                        modifier = Modifier.padding(20.dp),
                        verticalArrangement = Arrangement.spacedBy(6.dp),
                    ) {
                        Text(
                            text = "Session ${index + 1}",
                            style = MaterialTheme.typography.titleMedium,
                        )
                        Text(
                            text = "kepik attach --session s_01HQZK",
                            style = KepikTextStyles.Code,
                            color = MaterialTheme.colorScheme.onSurfaceVariant,
                        )
                    }
                }
            }
        }
    }
}
