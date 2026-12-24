package dev.kepik.mobile.ui.theme

import androidx.compose.ui.unit.dp

/**
 * Spacing tokens from the Material 3 spacing scale (`space100` = 8dp). Use these names in
 * components instead of loose numbers so the rhythm stays auditable.
 */
object KepikSpacing {
    val Space0 = 0.dp
    val Space25 = 2.dp
    val Space50 = 4.dp
    val Space75 = 6.dp
    val Space100 = 8.dp
    val Space125 = 10.dp
    val Space150 = 12.dp
    val Space175 = 14.dp
    val Space200 = 16.dp
    val Space225 = 18.dp
    val Space250 = 20.dp
    val Space300 = 24.dp
    val Space400 = 32.dp
    val Space450 = 36.dp
    val Space500 = 40.dp
    val Space600 = 48.dp
    val Space700 = 56.dp
    val Space800 = 64.dp
    val Space900 = 72.dp

    // Semantic aliases so screens stop inventing margins (DESIGN-REVIEW §4.4).
    val ScreenMargin = Space250
    val SectionGap = Space300
    val RowGap = Space25
    val CardPadding = Space250
    val ListTop = Space100
    val ComposerBottom = Space100
}

/** Material elevation levels 0..5: 0, 1, 3, 6, 8, 12 dp. */
object KepikElevation {
    val Level0 = 0.dp
    val Level1 = 1.dp
    val Level2 = 3.dp
    val Level3 = 6.dp
    val Level4 = 8.dp
    val Level5 = 12.dp
}
