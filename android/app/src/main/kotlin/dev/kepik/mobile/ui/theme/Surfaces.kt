package dev.kepik.mobile.ui.theme

import androidx.compose.material3.MaterialTheme
import androidx.compose.runtime.Composable
import androidx.compose.ui.graphics.Color

/**
 * Semantic surface aliases from the design review (§4.3), so screens stop choosing container
 * levels ad hoc. Each alias maps to one Material role; a theme or contrast change updates all of
 * them at once.
 */
object KepikSurfaces {
    /** The page plane. */
    @Composable
    fun page(): Color = MaterialTheme.colorScheme.surface

    /** A list row or passive card. */
    @Composable
    fun row(): Color = MaterialTheme.colorScheme.surfaceContainerLow

    /** The one raised card that owns the eye. */
    @Composable
    fun raised(): Color = MaterialTheme.colorScheme.surfaceContainerHigh

    /** Menus, sheets, overlays. */
    @Composable
    fun overlay(): Color = MaterialTheme.colorScheme.surfaceContainerHighest

    /** Persistent selection. */
    @Composable
    fun selected(): Color = MaterialTheme.colorScheme.secondaryContainer

    @Composable
    fun pageInk(): Color = MaterialTheme.colorScheme.onSurface

    @Composable
    fun mutedInk(): Color = MaterialTheme.colorScheme.onSurfaceVariant
}
