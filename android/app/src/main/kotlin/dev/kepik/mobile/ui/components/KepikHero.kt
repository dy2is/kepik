package dev.kepik.mobile.ui.components

import androidx.compose.foundation.layout.Arrangement
import androidx.compose.foundation.layout.Column
import androidx.compose.foundation.layout.fillMaxSize
import androidx.compose.foundation.layout.fillMaxWidth
import androidx.compose.foundation.layout.padding
import androidx.compose.material3.LocalContentColor
import androidx.compose.material3.MaterialTheme
import androidx.compose.material3.Surface
import androidx.compose.material3.Text
import androidx.compose.runtime.Composable
import androidx.compose.runtime.CompositionLocalProvider
import androidx.compose.ui.Modifier
import androidx.compose.ui.tooling.preview.Preview
import androidx.compose.ui.unit.dp
import dev.kepik.mobile.ui.theme.KepikSpacing
import dev.kepik.mobile.ui.theme.KepikTextStyles
import dev.kepik.mobile.ui.theme.KepikTheme
import java.util.Locale

/**
 * Opening statement for a screen: tracked overline, one heavy display line, and a calm body slot.
 *
 * The body slot inherits `onSurfaceVariant`; pass a `Text` with `bodyLarge` or a small row of
 * controls. Keep it to one statement: if a second headline is needed, it belongs in a section.
 */
@Composable
fun KepikHero(
    overline: String,
    title: String,
    modifier: Modifier = Modifier,
    body: (@Composable () -> Unit)? = null,
) {
    Column(
        modifier = modifier.fillMaxWidth(),
        verticalArrangement = Arrangement.spacedBy(KepikSpacing.Space150),
    ) {
        Text(
            text = overline.uppercase(Locale.ROOT),
            style = KepikTextStyles.Overline,
            color = MaterialTheme.colorScheme.primary,
        )
        Text(
            text = title,
            style = MaterialTheme.typography.displaySmall,
            color = MaterialTheme.colorScheme.onBackground,
        )
        if (body != null) {
            CompositionLocalProvider(
                LocalContentColor provides MaterialTheme.colorScheme.onSurfaceVariant,
            ) {
                body()
            }
        }
    }
}

@Preview(name = "KepikHero · light", showBackground = true, widthDp = 412, heightDp = 360)
@Composable
fun KepikHeroLightPreview() {
    KepikTheme(darkTheme = false) {
        Surface(modifier = Modifier.fillMaxSize(), color = MaterialTheme.colorScheme.background) {
            KepikHero(
                overline = "Kepik",
                title = "Every session, in reach.",
                modifier = Modifier.padding(KepikSpacing.Space300),
            ) {
                Text(
                    text = "Pair your phone once, then follow the transcript from anywhere on the tailnet.",
                    style = MaterialTheme.typography.bodyLarge,
                )
            }
        }
    }
}

@Preview(
    name = "KepikHero · dark",
    showBackground = true,
    widthDp = 412,
    heightDp = 360,
    uiMode = android.content.res.Configuration.UI_MODE_NIGHT_YES,
)
@Composable
fun KepikHeroDarkPreview() {
    KepikTheme(darkTheme = true) {
        Surface(modifier = Modifier.fillMaxSize(), color = MaterialTheme.colorScheme.background) {
            KepikHero(
                overline = "Kepik",
                title = "Every session, in reach.",
                modifier = Modifier.padding(KepikSpacing.Space300),
            ) {
                Text(
                    text = "Pair your phone once, then follow the transcript from anywhere on the tailnet.",
                    style = MaterialTheme.typography.bodyLarge,
                )
            }
        }
    }
}
