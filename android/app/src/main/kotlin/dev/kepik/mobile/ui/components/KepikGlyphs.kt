package dev.kepik.mobile.ui.components

import androidx.compose.ui.graphics.Color
import androidx.compose.ui.graphics.PathFillType
import androidx.compose.ui.graphics.SolidColor
import androidx.compose.ui.graphics.StrokeCap
import androidx.compose.ui.graphics.StrokeJoin
import androidx.compose.ui.graphics.vector.ImageVector
import androidx.compose.ui.graphics.vector.PathBuilder
import androidx.compose.ui.graphics.vector.path
import androidx.compose.ui.unit.dp

/**
 * Crisp Material-Symbols-style rounded vector icons on a 24x24 viewport.
 * Built once and cached lazily so screens avoid hand-drawn Canvas paths and extra dependencies.
 */
object KepikGlyphs {
    private val Black = SolidColor(Color.Black)

    private inline fun strokeGlyph(
        name: String,
        autoMirror: Boolean = false,
        strokeWidth: Float = 1.9f,
        block: PathBuilder.() -> Unit,
    ): ImageVector = ImageVector.Builder(
        name = name,
        defaultWidth = 24.dp,
        defaultHeight = 24.dp,
        viewportWidth = 24f,
        viewportHeight = 24f,
        autoMirror = autoMirror,
    ).apply {
        path(
            fill = null,
            stroke = Black,
            strokeLineWidth = strokeWidth,
            strokeLineCap = StrokeCap.Round,
            strokeLineJoin = StrokeJoin.Round,
            pathBuilder = block,
        )
    }.build()

    private inline fun fillGlyph(
        name: String,
        autoMirror: Boolean = false,
        block: PathBuilder.() -> Unit,
    ): ImageVector = ImageVector.Builder(
        name = name,
        defaultWidth = 24.dp,
        defaultHeight = 24.dp,
        viewportWidth = 24f,
        viewportHeight = 24f,
        autoMirror = autoMirror,
    ).apply {
        path(
            fill = Black,
            pathFillType = PathFillType.NonZero,
            pathBuilder = block,
        )
    }.build()

    val Add: ImageVector by lazy {
        strokeGlyph("Kepik.Add") {
            moveTo(12f, 5f)
            lineTo(12f, 19f)
            moveTo(5f, 12f)
            lineTo(19f, 12f)
        }
    }

    val ArrowUp: ImageVector by lazy {
        strokeGlyph("Kepik.ArrowUp") {
            moveTo(12f, 19f)
            lineTo(12f, 5f)
            moveTo(6f, 11f)
            lineTo(12f, 5f)
            lineTo(18f, 11f)
        }
    }

    val Stop: ImageVector by lazy {
        fillGlyph("Kepik.Stop") {
            // Rounded square stop mark (6.5..17.5, corner ~2.5)
            moveTo(9f, 6.5f)
            lineTo(15f, 6.5f)
            curveTo(16.38f, 6.5f, 17.5f, 7.62f, 17.5f, 9f)
            lineTo(17.5f, 15f)
            curveTo(17.5f, 16.38f, 16.38f, 17.5f, 15f, 17.5f)
            lineTo(9f, 17.5f)
            curveTo(7.62f, 17.5f, 6.5f, 16.38f, 6.5f, 15f)
            lineTo(6.5f, 9f)
            curveTo(6.5f, 7.62f, 7.62f, 6.5f, 9f, 6.5f)
            close()
        }
    }

    val Send: ImageVector by lazy {
        strokeGlyph("Kepik.Send", autoMirror = true) {
            moveTo(20.5f, 12f)
            lineTo(4.2f, 4.8f)
            curveTo(3.7f, 4.58f, 3.2f, 5.08f, 3.45f, 5.56f)
            lineTo(6.4f, 11.2f)
            lineTo(13f, 12f)
            lineTo(6.4f, 12.8f)
            lineTo(3.45f, 18.44f)
            curveTo(3.2f, 18.92f, 3.7f, 19.42f, 4.2f, 19.2f)
            close()
        }
    }

    val Check: ImageVector by lazy {
        strokeGlyph("Kepik.Check", strokeWidth = 2.1f) {
            moveTo(4.5f, 12.5f)
            lineTo(9.5f, 17.5f)
            lineTo(19.5f, 6.5f)
        }
    }

    val Close: ImageVector by lazy {
        strokeGlyph("Kepik.Close") {
            moveTo(6f, 6f)
            lineTo(18f, 18f)
            moveTo(18f, 6f)
            lineTo(6f, 18f)
        }
    }

    val ChevronDown: ImageVector by lazy {
        strokeGlyph("Kepik.ChevronDown") {
            moveTo(6f, 9f)
            lineTo(12f, 15f)
            lineTo(18f, 9f)
        }
    }

    val ChevronRight: ImageVector by lazy {
        strokeGlyph("Kepik.ChevronRight", autoMirror = true) {
            moveTo(9f, 6f)
            lineTo(15f, 12f)
            lineTo(9f, 18f)
        }
    }

    val Copy: ImageVector by lazy {
        strokeGlyph("Kepik.Copy", strokeWidth = 1.8f) {
            // Front rounded rectangle (9..19, 9..20)
            moveTo(11f, 9f)
            lineTo(17f, 9f)
            curveTo(18.1f, 9f, 19f, 9.9f, 19f, 11f)
            lineTo(19f, 18f)
            curveTo(19f, 19.1f, 18.1f, 20f, 17f, 20f)
            lineTo(11f, 20f)
            curveTo(9.9f, 20f, 9f, 19.1f, 9f, 18f)
            lineTo(9f, 11f)
            curveTo(9f, 9.9f, 9.9f, 9f, 11f, 9f)
            close()
            // Back sheet edge
            moveTo(6f, 15f)
            curveTo(5.45f, 15f, 5f, 14.55f, 5f, 14f)
            lineTo(5f, 6f)
            curveTo(5f, 4.9f, 5.9f, 4f, 7f, 4f)
            lineTo(14f, 4f)
            curveTo(14.55f, 4f, 15f, 4.45f, 15f, 5f)
        }
    }

    val Edit: ImageVector by lazy {
        strokeGlyph("Kepik.Edit", strokeWidth = 1.8f) {
            moveTo(4f, 20f)
            lineTo(8.2f, 19.1f)
            lineTo(18.4f, 8.9f)
            curveTo(19.2f, 8.1f, 19.2f, 6.9f, 18.4f, 6.1f)
            lineTo(17.9f, 5.6f)
            curveTo(17.1f, 4.8f, 15.9f, 4.8f, 15.1f, 5.6f)
            lineTo(4.9f, 15.8f)
            close()
            moveTo(13.5f, 7.2f)
            lineTo(16.8f, 10.5f)
        }
    }

    val Branch: ImageVector by lazy {
        ImageVector.Builder(
            name = "Kepik.Branch",
            defaultWidth = 24.dp,
            defaultHeight = 24.dp,
            viewportWidth = 24f,
            viewportHeight = 24f,
        ).apply {
            path(
                fill = null,
                stroke = Black,
                strokeLineWidth = 1.9f,
                strokeLineCap = StrokeCap.Round,
                strokeLineJoin = StrokeJoin.Round,
            ) {
                // Trunk line
                moveTo(7f, 7.5f)
                lineTo(7f, 16.5f)
                // Branch curve
                moveTo(17f, 8.5f)
                curveTo(17f, 12.5f, 7f, 11.5f, 7f, 15.5f)
                // Nodes (circles approximated cleanly)
                moveTo(9.2f, 5.5f)
                arcTo(2.2f, 2.2f, 0f, true, true, 4.8f, 5.5f)
                arcTo(2.2f, 2.2f, 0f, true, true, 9.2f, 5.5f)
                moveTo(19.2f, 6.5f)
                arcTo(2.2f, 2.2f, 0f, true, true, 14.8f, 6.5f)
                arcTo(2.2f, 2.2f, 0f, true, true, 19.2f, 6.5f)
                moveTo(9.2f, 18.5f)
                arcTo(2.2f, 2.2f, 0f, true, true, 4.8f, 18.5f)
                arcTo(2.2f, 2.2f, 0f, true, true, 9.2f, 18.5f)
            }
        }.build()
    }

    val Refresh: ImageVector by lazy {
        strokeGlyph("Kepik.Refresh") {
            moveTo(20f, 12f)
            arcTo(8f, 8f, 0f, true, true, 17.6f, 6.3f)
            moveTo(20f, 4.5f)
            lineTo(20f, 8.5f)
            lineTo(16f, 8.5f)
        }
    }

    val Search: ImageVector by lazy {
        strokeGlyph("Kepik.Search") {
            moveTo(16.2f, 10.5f)
            arcTo(5.7f, 5.7f, 0f, true, true, 4.8f, 10.5f)
            arcTo(5.7f, 5.7f, 0f, true, true, 16.2f, 10.5f)
            moveTo(14.8f, 14.8f)
            lineTo(19.5f, 19.5f)
        }
    }

    val Settings: ImageVector by lazy {
        strokeGlyph("Kepik.Settings", strokeWidth = 1.8f) {
            // Center hole
            moveTo(15f, 12f)
            arcTo(3f, 3f, 0f, true, true, 9f, 12f)
            arcTo(3f, 3f, 0f, true, true, 15f, 12f)
            // Outer gear ring (8 teeth rounded)
            moveTo(10.5f, 3.4f)
            lineTo(13.5f, 3.4f)
            lineTo(14.1f, 5.4f)
            lineTo(16.0f, 6.2f)
            lineTo(17.8f, 5.2f)
            lineTo(19.8f, 7.2f)
            lineTo(18.8f, 9.0f)
            lineTo(19.6f, 10.9f)
            lineTo(21.6f, 11.5f)
            lineTo(21.6f, 14.5f)
            lineTo(19.6f, 15.1f)
            lineTo(18.8f, 17.0f)
            lineTo(19.8f, 18.8f)
            lineTo(17.8f, 20.8f)
            lineTo(16.0f, 19.8f)
            lineTo(14.1f, 20.6f)
            lineTo(13.5f, 22.0f)
            lineTo(10.5f, 22.0f)
            lineTo(9.9f, 20.6f)
            lineTo(8.0f, 19.8f)
            lineTo(6.2f, 20.8f)
            lineTo(4.2f, 18.8f)
            lineTo(5.2f, 17.0f)
            lineTo(4.4f, 15.1f)
            lineTo(2.4f, 14.5f)
            lineTo(2.4f, 11.5f)
            lineTo(4.4f, 10.9f)
            lineTo(5.2f, 9.0f)
            lineTo(4.2f, 7.2f)
            lineTo(6.2f, 5.2f)
            lineTo(8.0f, 6.2f)
            lineTo(9.9f, 5.4f)
            close()
        }
    }

    val Tune: ImageVector by lazy {
        ImageVector.Builder(
            name = "Kepik.Tune",
            defaultWidth = 24.dp,
            defaultHeight = 24.dp,
            viewportWidth = 24f,
            viewportHeight = 24f,
        ).apply {
            path(
                fill = null,
                stroke = Black,
                strokeLineWidth = 1.9f,
                strokeLineCap = StrokeCap.Round,
                strokeLineJoin = StrokeJoin.Round,
            ) {
                moveTo(4f, 7f)
                lineTo(7f, 7f)
                moveTo(11.5f, 7f)
                lineTo(20f, 7f)
                moveTo(4f, 12f)
                lineTo(13f, 12f)
                moveTo(17.5f, 12f)
                lineTo(20f, 12f)
                moveTo(4f, 17f)
                lineTo(5.5f, 17f)
                moveTo(10f, 17f)
                lineTo(20f, 17f)
                // Knobs
                moveTo(11.5f, 7f)
                arcTo(2.2f, 2.2f, 0f, true, true, 7.1f, 7f)
                arcTo(2.2f, 2.2f, 0f, true, true, 11.5f, 7f)
                moveTo(17.4f, 12f)
                arcTo(2.2f, 2.2f, 0f, true, true, 13f, 12f)
                arcTo(2.2f, 2.2f, 0f, true, true, 17.4f, 12f)
                moveTo(10f, 17f)
                arcTo(2.2f, 2.2f, 0f, true, true, 5.6f, 17f)
                arcTo(2.2f, 2.2f, 0f, true, true, 10f, 17f)
            }
        }.build()
    }

    val Sparkles: ImageVector by lazy {
        strokeGlyph("Kepik.Sparkles", strokeWidth = 1.8f) {
            // Main 4-point star
            moveTo(10.5f, 3.5f)
            curveTo(10.8f, 7.6f, 11.9f, 8.7f, 16f, 9f)
            curveTo(11.9f, 9.3f, 10.8f, 10.4f, 10.5f, 14.5f)
            curveTo(10.2f, 10.4f, 9.1f, 9.3f, 5f, 9f)
            curveTo(9.1f, 8.7f, 10.2f, 7.6f, 10.5f, 3.5f)
            close()
            // Secondary small star
            moveTo(17.5f, 14f)
            curveTo(17.7f, 16.1f, 18.4f, 16.8f, 20.5f, 17f)
            curveTo(18.4f, 17.2f, 17.7f, 17.9f, 17.5f, 20f)
            curveTo(17.3f, 17.9f, 16.6f, 17.2f, 14.5f, 17f)
            curveTo(16.6f, 16.8f, 17.3f, 16.1f, 17.5f, 14f)
            close()
        }
    }

    val Checklist: ImageVector by lazy {
        strokeGlyph("Kepik.Checklist") {
            moveTo(4f, 7f)
            lineTo(6f, 9f)
            lineTo(9.5f, 5.5f)
            moveTo(12.5f, 7.5f)
            lineTo(20f, 7.5f)
            moveTo(4f, 13f)
            lineTo(6f, 15f)
            lineTo(9.5f, 11.5f)
            moveTo(12.5f, 13.5f)
            lineTo(20f, 13.5f)
            moveTo(5f, 19f)
            lineTo(8.5f, 19f)
            moveTo(12.5f, 19f)
            lineTo(20f, 19f)
        }
    }

    val Terminal: ImageVector by lazy {
        strokeGlyph("Kepik.Terminal", strokeWidth = 1.85f) {
            moveTo(5f, 5f)
            lineTo(19f, 5f)
            curveTo(20.1f, 5f, 21f, 5.9f, 21f, 7f)
            lineTo(21f, 17f)
            curveTo(21f, 18.1f, 20.1f, 19f, 19f, 19f)
            lineTo(5f, 19f)
            curveTo(3.9f, 19f, 3f, 18.1f, 3f, 17f)
            lineTo(3f, 7f)
            curveTo(3f, 5.9f, 3.9f, 5f, 5f, 5f)
            close()
            moveTo(7.5f, 9.5f)
            lineTo(10.5f, 12f)
            lineTo(7.5f, 14.5f)
            moveTo(12.5f, 14.5f)
            lineTo(16.5f, 14.5f)
        }
    }

    val Code: ImageVector by lazy {
        strokeGlyph("Kepik.Code") {
            moveTo(8.5f, 7.5f)
            lineTo(4f, 12f)
            lineTo(8.5f, 16.5f)
            moveTo(15.5f, 7.5f)
            lineTo(20f, 12f)
            lineTo(15.5f, 16.5f)
            moveTo(13.2f, 5.5f)
            lineTo(10.8f, 18.5f)
        }
    }

    val Folder: ImageVector by lazy {
        strokeGlyph("Kepik.Folder", strokeWidth = 1.85f) {
            moveTo(4f, 6f)
            curveTo(3.45f, 6f, 3f, 6.45f, 3f, 7f)
            lineTo(3f, 17.5f)
            curveTo(3f, 18.6f, 3.9f, 19.5f, 5f, 19.5f)
            lineTo(19f, 19.5f)
            curveTo(20.1f, 19.5f, 21f, 18.6f, 21f, 17.5f)
            lineTo(21f, 9.5f)
            curveTo(21f, 8.4f, 20.1f, 7.5f, 19f, 7.5f)
            lineTo(12f, 7.5f)
            lineTo(10.2f, 5.7f)
            curveTo(9.8f, 5.3f, 9.3f, 5f, 8.7f, 5f)
            lineTo(5f, 5f)
            curveTo(4.45f, 5f, 4f, 5.45f, 4f, 6f)
            close()
        }
    }

    val Lock: ImageVector by lazy {
        strokeGlyph("Kepik.Lock", strokeWidth = 1.85f) {
            moveTo(6.5f, 10.5f)
            lineTo(17.5f, 10.5f)
            curveTo(18.6f, 10.5f, 19.5f, 11.4f, 19.5f, 12.5f)
            lineTo(19.5f, 18.5f)
            curveTo(19.5f, 19.6f, 18.6f, 20.5f, 17.5f, 20.5f)
            lineTo(6.5f, 20.5f)
            curveTo(5.4f, 20.5f, 4.5f, 19.6f, 4.5f, 18.5f)
            lineTo(4.5f, 12.5f)
            curveTo(4.5f, 11.4f, 5.4f, 10.5f, 6.5f, 10.5f)
            close()
            moveTo(8f, 10.5f)
            lineTo(8f, 7.5f)
            arcTo(4f, 4f, 0f, true, true, 16f, 7.5f)
            lineTo(16f, 10.5f)
            moveTo(12f, 14.5f)
            lineTo(12f, 16.5f)
        }
    }

    val Help: ImageVector by lazy {
        ImageVector.Builder(
            name = "Kepik.Help",
            defaultWidth = 24.dp,
            defaultHeight = 24.dp,
            viewportWidth = 24f,
            viewportHeight = 24f,
        ).apply {
            path(
                fill = null,
                stroke = Black,
                strokeLineWidth = 1.85f,
                strokeLineCap = StrokeCap.Round,
                strokeLineJoin = StrokeJoin.Round,
            ) {
                moveTo(21f, 12f)
                arcTo(9f, 9f, 0f, true, true, 3f, 12f)
                arcTo(9f, 9f, 0f, true, true, 21f, 12f)
                moveTo(9.5f, 9.5f)
                curveTo(9.5f, 8.1f, 10.6f, 7f, 12f, 7f)
                curveTo(13.4f, 7f, 14.5f, 8.1f, 14.5f, 9.4f)
                curveTo(14.5f, 10.7f, 13.4f, 11.2f, 12.5f, 11.9f)
                curveTo(12.1f, 12.2f, 12f, 12.6f, 12f, 13.4f)
            }
            path(fill = Black) {
                moveTo(13.1f, 16.7f)
                arcTo(1.1f, 1.1f, 0f, true, true, 10.9f, 16.7f)
                arcTo(1.1f, 1.1f, 0f, true, true, 13.1f, 16.7f)
            }
        }.build()
    }

    val Warning: ImageVector by lazy {
        ImageVector.Builder(
            name = "Kepik.Warning",
            defaultWidth = 24.dp,
            defaultHeight = 24.dp,
            viewportWidth = 24f,
            viewportHeight = 24f,
        ).apply {
            path(
                fill = null,
                stroke = Black,
                strokeLineWidth = 1.9f,
                strokeLineCap = StrokeCap.Round,
                strokeLineJoin = StrokeJoin.Round,
            ) {
                moveTo(10.6f, 4.4f)
                lineTo(3.2f, 17.4f)
                curveTo(2.6f, 18.5f, 3.4f, 19.8f, 4.6f, 19.8f)
                lineTo(19.4f, 19.8f)
                curveTo(20.6f, 19.8f, 21.4f, 18.5f, 20.8f, 17.4f)
                lineTo(13.4f, 4.4f)
                curveTo(12.8f, 3.3f, 11.2f, 3.3f, 10.6f, 4.4f)
                close()
                moveTo(12f, 9.5f)
                lineTo(12f, 13.5f)
            }
            path(fill = Black) {
                moveTo(13.05f, 16.5f)
                arcTo(1.05f, 1.05f, 0f, true, true, 10.95f, 16.5f)
                arcTo(1.05f, 1.05f, 0f, true, true, 13.05f, 16.5f)
            }
        }.build()
    }

    val Pin: ImageVector by lazy {
        strokeGlyph("Kepik.Pin", strokeWidth = 1.85f) {
            moveTo(9f, 4.5f)
            lineTo(15f, 4.5f)
            lineTo(14.5f, 10.5f)
            lineTo(17.5f, 13.5f)
            lineTo(6.5f, 13.5f)
            lineTo(9.5f, 10.5f)
            close()
            moveTo(12f, 13.5f)
            lineTo(12f, 20.5f)
        }
    }

    val Delete: ImageVector by lazy {
        strokeGlyph("Kepik.Delete", strokeWidth = 1.85f) {
            moveTo(4.5f, 6.5f)
            lineTo(19.5f, 6.5f)
            moveTo(9.5f, 6.5f)
            lineTo(9.5f, 4.5f)
            curveTo(9.5f, 4.0f, 9.9f, 3.6f, 10.4f, 3.6f)
            lineTo(13.6f, 3.6f)
            curveTo(14.1f, 3.6f, 14.5f, 4.0f, 14.5f, 4.5f)
            lineTo(14.5f, 6.5f)
            moveTo(6.5f, 6.5f)
            lineTo(7.4f, 18.5f)
            curveTo(7.5f, 19.6f, 8.4f, 20.4f, 9.5f, 20.4f)
            lineTo(14.5f, 20.4f)
            curveTo(15.6f, 20.4f, 16.5f, 19.6f, 16.6f, 18.5f)
            lineTo(17.5f, 6.5f)
            moveTo(10.3f, 10.5f)
            lineTo(10.3f, 16.5f)
            moveTo(13.7f, 10.5f)
            lineTo(13.7f, 16.5f)
        }
    }

    val MoreVert: ImageVector by lazy {
        fillGlyph("Kepik.MoreVert") {
            moveTo(13.6f, 5.5f)
            arcTo(1.6f, 1.6f, 0f, true, true, 10.4f, 5.5f)
            arcTo(1.6f, 1.6f, 0f, true, true, 13.6f, 5.5f)
            moveTo(13.6f, 12f)
            arcTo(1.6f, 1.6f, 0f, true, true, 10.4f, 12f)
            arcTo(1.6f, 1.6f, 0f, true, true, 13.6f, 12f)
            moveTo(13.6f, 18.5f)
            arcTo(1.6f, 1.6f, 0f, true, true, 10.4f, 18.5f)
            arcTo(1.6f, 1.6f, 0f, true, true, 13.6f, 18.5f)
        }
    }

    val Wifi: ImageVector by lazy {
        ImageVector.Builder(
            name = "Kepik.Wifi",
            defaultWidth = 24.dp,
            defaultHeight = 24.dp,
            viewportWidth = 24f,
            viewportHeight = 24f,
        ).apply {
            path(
                fill = null,
                stroke = Black,
                strokeLineWidth = 1.9f,
                strokeLineCap = StrokeCap.Round,
                strokeLineJoin = StrokeJoin.Round,
            ) {
                moveTo(3.2f, 8.8f)
                curveTo(8.1f, 4.4f, 15.9f, 4.4f, 20.8f, 8.8f)
                moveTo(6.3f, 12.2f)
                curveTo(9.5f, 9.2f, 14.5f, 9.2f, 17.7f, 12.2f)
                moveTo(9.4f, 15.5f)
                curveTo(10.9f, 14.1f, 13.1f, 14.1f, 14.6f, 15.5f)
            }
            path(fill = Black) {
                moveTo(13.3f, 18.8f)
                arcTo(1.3f, 1.3f, 0f, true, true, 10.7f, 18.8f)
                arcTo(1.3f, 1.3f, 0f, true, true, 13.3f, 18.8f)
            }
        }.build()
    }

    val WifiOff: ImageVector by lazy {
        ImageVector.Builder(
            name = "Kepik.WifiOff",
            defaultWidth = 24.dp,
            defaultHeight = 24.dp,
            viewportWidth = 24f,
            viewportHeight = 24f,
        ).apply {
            path(
                fill = null,
                stroke = Black,
                strokeLineWidth = 1.9f,
                strokeLineCap = StrokeCap.Round,
                strokeLineJoin = StrokeJoin.Round,
            ) {
                moveTo(3.5f, 3.5f)
                lineTo(20.5f, 20.5f)
                moveTo(10.8f, 5.6f)
                curveTo(14.4f, 5.3f, 18.1f, 6.4f, 20.8f, 8.8f)
                moveTo(3.2f, 8.8f)
                curveTo(4.3f, 7.8f, 5.6f, 7.0f, 7.0f, 6.5f)
                moveTo(6.3f, 12.2f)
                curveTo(7.4f, 11.2f, 8.8f, 10.5f, 10.2f, 10.2f)
                moveTo(14.6f, 10.4f)
                curveTo(15.7f, 10.8f, 16.8f, 11.4f, 17.7f, 12.2f)
                moveTo(9.4f, 15.5f)
                curveTo(10.5f, 14.5f, 12.0f, 14.2f, 13.3f, 14.7f)
            }
            path(fill = Black) {
                moveTo(13.3f, 18.8f)
                arcTo(1.3f, 1.3f, 0f, true, true, 10.7f, 18.8f)
                arcTo(1.3f, 1.3f, 0f, true, true, 13.3f, 18.8f)
            }
        }.build()
    }

    val Back: ImageVector by lazy {
        strokeGlyph("Kepik.Back", autoMirror = true) {
            moveTo(19f, 12f)
            lineTo(5f, 12f)
            moveTo(11f, 6f)
            lineTo(5f, 12f)
            lineTo(11f, 18f)
        }
    }
}
