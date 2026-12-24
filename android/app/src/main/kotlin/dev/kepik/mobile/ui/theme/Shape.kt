package dev.kepik.mobile.ui.theme

import androidx.compose.foundation.shape.CircleShape
import androidx.compose.foundation.shape.RoundedCornerShape
import androidx.compose.material3.Shapes
import androidx.compose.ui.graphics.Shape
import androidx.compose.ui.unit.dp

/**
 * Expressive shape scale. The Material [Shapes] instance keeps the Kepik scale from the brief
 * (8/12/16/24/32); the named tokens below add the Material 3 Expressive vocabulary from the field
 * guide (`shape.md`): `largeIncreased` 20, `extraLarge` 28, `extraLargeIncreased` 32,
 * `extraExtraLarge` 48.
 */
val KepikShapeScale = Shapes(
    extraSmall = RoundedCornerShape(8.dp),
    small = RoundedCornerShape(12.dp),
    medium = RoundedCornerShape(16.dp),
    large = RoundedCornerShape(24.dp),
    extraLarge = RoundedCornerShape(32.dp),
)

/**
 * Named shapes the components share.
 *
 * Cards use 28dp (`extraLarge`), chips 20dp (`largeIncreased`), sheets and dialogs 32dp
 * (`extraLargeIncreased`), and filled buttons the full pill. Concentric nesting follows
 * `max(0, outerRadius - inset)`.
 */
object KepikShapes {
    val ExtraSmall = RoundedCornerShape(8.dp)
    val Small = RoundedCornerShape(12.dp)
    val Medium = RoundedCornerShape(16.dp)
    val LargeIncreased = RoundedCornerShape(20.dp)
    val Large = RoundedCornerShape(24.dp)
    val ExtraLarge = RoundedCornerShape(28.dp)
    val ExtraLargeIncreased = RoundedCornerShape(32.dp)
    val ExtraExtraLarge = RoundedCornerShape(48.dp)

    /** Full uses half the shorter side; safe for 56dp controls and circular icon targets. */
    val Full: Shape = CircleShape

    val Card = ExtraLarge
    val CardSmall = LargeIncreased
    val Chip = LargeIncreased
    val Field = LargeIncreased
    val Dialog = ExtraLargeIncreased
    val Sheet = RoundedCornerShape(topStart = 32.dp, topEnd = 32.dp)

    /** Right-aligned user message: the tail squares the trailing (bottom-end) edge. */
    val Bubble = RoundedCornerShape(
        topStart = 20.dp,
        topEnd = 20.dp,
        bottomEnd = 6.dp,
        bottomStart = 20.dp,
    )

    /** Grouped list rows: outside ends 20, seams 6. */
    val GroupFirst = RoundedCornerShape(topStart = 20.dp, topEnd = 20.dp, bottomEnd = 6.dp, bottomStart = 6.dp)
    val GroupMiddle = RoundedCornerShape(6.dp)
    val GroupLast = RoundedCornerShape(topStart = 6.dp, topEnd = 6.dp, bottomEnd = 20.dp, bottomStart = 20.dp)
}
