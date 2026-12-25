package dev.kepik.mobile.ui.components

import androidx.compose.foundation.Canvas
import androidx.compose.foundation.layout.aspectRatio
import androidx.compose.foundation.layout.size
import androidx.compose.material3.MaterialTheme
import androidx.compose.runtime.Composable
import androidx.compose.ui.Modifier
import androidx.compose.ui.geometry.CornerRadius
import androidx.compose.ui.geometry.Offset
import androidx.compose.ui.geometry.Size
import androidx.compose.ui.graphics.Color
import androidx.compose.ui.graphics.Path
import androidx.compose.ui.graphics.StrokeCap
import androidx.compose.ui.graphics.StrokeJoin
import androidx.compose.ui.graphics.drawscope.DrawScope
import androidx.compose.ui.graphics.drawscope.Stroke
import androidx.compose.ui.semantics.clearAndSetSemantics
import androidx.compose.ui.unit.Dp
import androidx.compose.ui.unit.dp
import kotlin.math.PI
import kotlin.math.abs
import kotlin.math.cos
import kotlin.math.max
import kotlin.math.min
import kotlin.math.pow
import kotlin.math.sin
import kotlin.math.sqrt

private const val TAU_F = (2.0 * PI).toFloat()

/**
 * Kepik's friendly hedgehog mascot nested inside a circular 8-lobed Material 3 Expressive star,
 * ported faithfully from `crates/kepik-desktop/src/illustration.rs::welcome`.
 */
@Composable
fun KepikWelcomeMascot(
    modifier: Modifier = Modifier,
    size: Dp = 128.dp,
) {
    val scheme = MaterialTheme.colorScheme
    val starColor = scheme.tertiaryContainer
    val shadowColor = scheme.onTertiaryContainer.copy(alpha = 0.16f)

    Canvas(
        modifier = modifier
            .size(size)
            .aspectRatio(1f)
            .clearAndSetSemantics {},
    ) {
        val center = Offset(this.size.width * 0.5f, this.size.height * 0.5f)
        val s = this.size.minDimension / 184f

        // 1. Circular 8-lobed scalloped star in tertiaryContainer
        val starOrigin = center - Offset(2f, 0f) * s
        val starPath = Path()
        val starSegments = 192
        for (j in 0..starSegments) {
            val angle = TAU_F * j / starSegments
            val lobes = cos(8f * angle - 0.42f)
            val k = 1f + 0.064f * lobes
            val pt = starOrigin + Offset(cos(angle), sin(angle)) * (84f * s * k)
            if (j == 0) {
                starPath.moveTo(pt.x, pt.y)
            } else {
                starPath.lineTo(pt.x, pt.y)
            }
        }
        starPath.close()
        drawPath(path = starPath, color = starColor)

        // 2. Subtle oval shadow under the paws
        val foot = center + Offset(0f, 52f) * s
        drawEllipseFilled(
            center = foot,
            radii = Offset(67f, 5f) * s,
            color = shadowColor,
        )

        // 3. Hedgehog mascot (welcome_body offset & scale)
        val bodyCenter = center + Offset(2f, 2f) * s
        val scale = s * 1.03f
        fun at(x: Float, y: Float): Offset = bodyCenter + Offset(x - 100f, y - 64f) * scale

        val brown = Color(0xFF402116)
        val ember = Color(0xFFD44E14)
        val mango = Color(0xFFFFAA58)
        val peach = Color(0xFFFFD8AA)
        val cheek = Color(0xFFFA9775)

        // Feet
        drawEllipseFilled(at(75f, 102f), Offset(11f, 6f) * scale, brown)
        drawEllipseFilled(at(124f, 102f), Offset(11f, 6f) * scale, brown)

        // Back spine crest & 12 outer quills
        drawEllipseFilled(at(91f, 69f), Offset(55f, 36f) * scale, ember)
        for (i in 0 until 12) {
            val a = 3.0f + i * 0.285f
            fun tip(theta: Float, w: Float, h: Float) = at(92f + cos(theta) * w, 72f + sin(theta) * h)
            val quill = Path().apply {
                val p0 = tip(a - 0.31f, 50f, 43f)
                val p1 = tip(a, 65f, 59f)
                val p2 = tip(a + 0.21f, 52f, 45f)
                moveTo(p0.x, p0.y)
                lineTo(p1.x, p1.y)
                lineTo(p2.x, p2.y)
                close()
            }
            drawPath(path = quill, color = ember)
        }

        // Mid spine crest & 8 warm inner spine tufts
        drawEllipseFilled(at(90f, 65f), Offset(53f, 44f) * scale, ember)
        val tufts = listOf(
            53f to 54f,
            71f to 39f,
            81f to 60f,
            53f to 82f,
            100f to 34f,
            69f to 73f,
            118f to 38f,
            67f to 91f,
        )
        for ((tx, ty) in tufts) {
            drawLine(
                color = mango,
                start = at(tx - 3f, ty - 2f),
                end = at(tx + 2f, ty + 3f),
                strokeWidth = 3.8f * scale,
                cap = StrokeCap.Round,
            )
        }

        // Inner body
        drawEllipseFilled(at(109f, 79f), Offset(37f, 28f) * scale, mango)

        // Ear (outer + inner cup)
        drawCircle(color = brown, radius = 13f * scale, center = at(98f, 57f))
        drawCircle(color = mango, radius = 9f * scale, center = at(98f, 57f))

        // Face & snout
        drawEllipseFilled(at(123f, 75f), Offset(30f, 27f) * scale, peach)
        val snout = Path().apply {
            val pts = listOf(
                at(139f, 53f),
                at(166f, 76f),
                at(149f, 92f),
                at(123f, 101f),
                at(122f, 66f),
            )
            moveTo(pts[0].x, pts[0].y)
            for (k in 1 until pts.size) lineTo(pts[k].x, pts[k].y)
            close()
        }
        drawPath(path = snout, color = peach)

        // Nose
        drawCircle(color = brown, radius = 6.5f * scale, center = at(162f, 75f))

        // Eye + crisp white specular highlight
        drawCircle(color = brown, radius = 4.7f * scale, center = at(134f, 67f))
        drawCircle(color = Color.White, radius = 1.45f * scale, center = at(135f, 65.6f))

        // Warm pink cheek
        drawEllipseFilled(at(122f, 78f), Offset(6f, 3.8f) * scale, cheek)

        // Gentle curved smile
        val smile = Path().apply {
            val p0 = at(137f, 81f)
            val p1 = at(140f, 83f)
            val p2 = at(144f, 83f)
            val p3 = at(147f, 80f)
            moveTo(p0.x, p0.y)
            lineTo(p1.x, p1.y)
            lineTo(p2.x, p2.y)
            lineTo(p3.x, p3.y)
        }
        drawPath(
            path = smile,
            color = brown,
            style = Stroke(width = 1.7f * scale, cap = StrokeCap.Round, join = StrokeJoin.Round),
        )
    }
}

private fun DrawScope.drawEllipseFilled(center: Offset, radii: Offset, color: Color) {
    drawOval(
        color = color,
        topLeft = Offset(center.x - radii.x, center.y - radii.y),
        size = Size(radii.x * 2f, radii.y * 2f),
    )
}

// ---------------------------------------------------------------------------
// SubagentAvatar — faithful 1:1 port of crates/kepik-desktop/src/agent_mark.rs
// ---------------------------------------------------------------------------

private const val FORMS = 12
private const val SAMPLES = 72
private val TILTS = floatArrayOf(0f, 0.26f, -0.26f)

private val TONES = arrayOf(
    intArrayOf(0xA43528, 0xFFB3A5),
    intArrayOf(0x994500, 0xFFB779),
    intArrayOf(0x735200, 0xF6CE65),
    intArrayOf(0x476412, 0xB9DE80),
    intArrayOf(0x006740, 0x7CDEB2),
    intArrayOf(0x006861, 0x79DBCD),
    intArrayOf(0x00667F, 0x81D6EF),
    intArrayOf(0x0059A6, 0xA4CDFF),
    intArrayOf(0x4D45AB, 0xC4BCFF),
    intArrayOf(0x82349E, 0xE6B1FF),
    intArrayOf(0xA12467, 0xFFAFD5),
)

private fun identity(seed: String, ordinal: Int): Pair<Int, Int> {
    var hash = 0x811c9dc5u
    for (b in seed.encodeToByteArray()) {
        hash = (hash xor b.toUByte().toUInt()) * 0x01000193u
    }
    val ord = ordinal.coerceAtLeast(0)
    val form = ((hash % FORMS.toUInt()).toInt() + (ord % FORMS)) % FORMS
    val hue = ((hash shr 16).toInt() + (ord % TONES.size) * 5) % TONES.size
    return Pair(
        form + FORMS * ((ord / FORMS) % TILTS.size),
        hue * 3 + (ord / TONES.size) % 3,
    )
}

private fun toneColors(tone: Int, dark: Boolean): Pair<Color, Color> {
    val hue = tone / 3
    val mix = tone % 3
    val modeIndex = if (dark) 1 else 0
    val a = TONES[hue % TONES.size][modeIndex]
    val b = TONES[(hue + 1) % TONES.size][modeIndex]
    fun channel(shift: Int): Int {
        val ca = (a shr shift) and 0xFF
        val cb = (b shr shift) and 0xFF
        return (ca * (3 - mix) + cb * mix) / 3
    }
    val fill = Color(channel(16), channel(8), channel(0))
    val eyes = if (dark) Color(30, 23, 36) else Color.White
    return fill to eyes
}

private fun lerpSrgb(a: Color, b: Color, t: Float): Color = Color(
    red = a.red + (b.red - a.red) * t,
    green = a.green + (b.green - a.green) * t,
    blue = a.blue + (b.blue - a.blue) * t,
    alpha = a.alpha + (b.alpha - a.alpha) * t,
)

private fun silhouettePoint(form: Int, angle: Float): Offset {
    val x = sin(angle)
    val y = -cos(angle)
    val ray = Offset(x, y)
    fun wave(n: Float): Float = cos(n * angle)
    fun rounded(p: Float): Offset {
        val denom = (abs(x).pow(p) + abs(y).pow(p)).pow(1f / p)
        return if (denom > 0f) ray / denom else ray
    }
    return when (form) {
        0 -> ray * (0.86f + 0.14f * wave(6f)) // scallop
        1 -> {
            val p = rounded(4f)
            Offset(0.83f * p.x - 0.17f * p.y, 0.91f * p.y)
        }
        2 -> ray * (1.02f - 0.27f * wave(4f)) // clover
        3 -> Offset(x * (0.96f + 0.34f * y), y)
        4 -> ray * (0.85f + 0.15f * wave(8f)) // sun
        5 -> if (y < 0f) {
            Offset(0.91f * x, y)
        } else {
            val p = rounded(5f)
            Offset(0.91f * p.x, 0.89f * p.y)
        }
        6 -> ray * (0.76f + 0.205f * wave(4f) + 0.035f * wave(8f)) // spark
        7 -> Offset(x - 0.18f * sin(2f * angle), y - 0.18f * wave(2f) + 0.17f)
        8 -> ray * (0.85f + 0.19f * wave(5f))
        9 -> rounded(1.29f) // soft diamond
        10 -> {
            val p = rounded(3.2f)
            Offset(p.x, 0.85f * p.y - 0.14f * max(p.y, 0f) * cos(p.x * TAU_F))
        }
        else -> Offset(x, y * (0.84f + 0.24f * x * x) - 0.25f * x)
    }
}

private val BaseOutlines: Array<Array<Offset>> by lazy {
    Array(FORMS * TILTS.size) { i ->
        val tilt = TILTS[i / FORMS]
        val s = sin(tilt)
        val c = cos(tilt)
        var extent = 0f
        val pts = Array(SAMPLES) { j ->
            val p = silhouettePoint(i % FORMS, TAU_F * j / SAMPLES)
            val v = Offset(c * p.x - s * p.y, s * p.x + c * p.y)
            extent = max(extent, max(abs(v.x), abs(v.y)))
            v
        }
        val inv = if (extent > 0f) 1f / extent else 1f
        Array(SAMPLES) { j -> pts[j] * inv }
    }
}

private fun expression(seed: String, ordinal: Int): Int {
    var start = 0u
    for (b in seed.encodeToByteArray()) {
        start = Integer.rotateLeft(start.toInt(), 5).toUInt() xor b.toUByte().toUInt()
    }
    val ord = ordinal.coerceAtLeast(0)
    return ((start % 13u).toInt() + (ord % 13) * 5) % 13
}

private fun recipe(parent: String, n: Int): ULong {
    var salt = 0xcbf29ce484222325uL
    for (b in parent.encodeToByteArray()) {
        salt = (salt xor b.toUByte().toULong()) * 0x100000001b3uL
    }
    var x = salt + n.coerceAtLeast(0).toULong() * 0x9e3779b97f4a7c15uL
    x = (x xor (x shr 30)) * 0xbf58476d1ce4e5b9uL
    x = (x xor (x shr 27)) * 0x94d049bb133111ebuL
    return x xor (x shr 31)
}

private class PortraitDesign(parent: String, n: Int) {
    val pose: Int = expression(parent, n)
    val aspect: Float
    val turn: Float
    val taper: Float
    val ripple: Float
    val phase: Float
    val spread: Float
    val height: Float
    val gaze: Float
    val curl: Float
    val weight: Float
    val freckles: Boolean
    val flip: Float
    val tint: Float

    init {
        val key = recipe(parent, n)
        fun unit(i: Int): Float = ((key shr (5 * i)) and 31uL).toFloat() / 15.5f - 1f
        aspect = 0.14f * unit(0)
        turn = 0.28f * unit(1)
        taper = 0.16f * unit(2)
        ripple = 0.095f * unit(3)
        phase = TAU_F * unit(4) * 0.46f
        spread = 1f + 0.16f * unit(5)
        height = 1f + 0.13f * unit(6)
        gaze = 0.069f * unit(7)
        curl = 1f + 0.45f * unit(8)
        weight = 1f + 0.125f * unit(9)
        freckles = unit(10) > 0.26f
        flip = if ((key shr 63) == 0uL) -1f else 1f
        tint = ((key shr 55) and 255uL).toFloat() / 255f
    }

    fun contour(shape: Int, lift: Float = 0f): Array<Offset> {
        val angle = turn + lift
        val s = sin(angle)
        val c = cos(angle)
        val base = BaseOutlines[shape]
        var extent = 0f
        val pts = Array(SAMPLES) { i ->
            val p = base[i]
            val wave = cos(3f * TAU_F * i / SAMPLES + phase)
            val scale = 1f + ripple * wave
            val x = p.x * (1f + aspect + taper * p.y) * scale
            val y = p.y * (1f - aspect * 0.55f) * scale
            val v = Offset(c * x - s * y, s * x + c * y)
            extent = max(extent, max(abs(v.x), abs(v.y)))
            v
        }
        val inv = if (extent > 0f) 1f / extent else 1f
        return Array(SAMPLES) { i -> pts[i] * inv }
    }

    fun palette(tone: Int, dark: Boolean): Pair<Color, Color> {
        val (color, ink) = toneColors(tone, dark)
        val next = toneColors((tone + 2) % (TONES.size * 3), dark).first
        return lerpSrgb(color, next, tint * 0.54f) to ink
    }
}

private fun featureBounds(d: PortraitDesign, r: Float): Pair<Float, Float> {
    val h = d.height
    fun cap(w: Float): Float = max(w * d.weight, 1.05f / r) * 0.5f
    val eye = -0.015f * h + cap(0.158f)
    val grin = 0.17f * h - cap(0.105f)
    return when (d.pose) {
        0 -> (-0.075f * h + 0.195f + 0.5f * max(0.092f, 1f / r)) to grin
        1 -> (-0.025f * h + cap(0.113f)) to (0.135f * h - cap(0.134f))
        2 -> max(eye, 0.005f * h + cap(0.11f)) to grin
        3 -> (-0.07f * h + 0.195f) to (0.18f * h - cap(0.104f))
        4 -> (-0.105f * h + 0.095f) to (0.213f * h - 0.107f - 0.5f * max(0.115f, 1.1f / r))
        5 -> ((-0.105f + 0.078f * d.curl) * h + cap(0.115f)) to (0.19f * h - cap(0.11f))
        6 -> 0f to 1f // No mouth
        7 -> eye to min(0.146f * h - cap(0.105f), 0.113f * h - 0.064f)
        8 -> (0.069f * h + cap(0.103f)) to grin
        9 -> (-0.046f * h + 0.187f) to (0.23f * h - cap(0.092f))
        10 -> eye to (0.146f * h - cap(0.103f))
        11 -> (-0.118f * h + 0.097f) to (0.078f * h)
        else -> max(eye, -0.036f * h + 0.102f) to grin
    }
}

private fun separation(d: PortraitDesign, r: Float): Float {
    val (bottom, top) = featureBounds(d, r)
    return max(max(0.13f, 1.65f / r) - (top - bottom), 0f)
}

private fun DrawScope.drawSubagentFace(
    center: Offset,
    faceSize: Float,
    design: PortraitDesign,
    fill: Color,
    ink: Color,
    lean: Float,
) {
    val r = faceSize * 0.48f
    val sinLean = sin(lean)
    val cosLean = cos(lean)
    val pose = design.pose
    val gap = separation(design, r)
    fun mouth(y: Float): Float = y + gap / design.height
    fun at(x: Float, y: Float): Offset {
        val lx = (x * design.spread * design.flip + design.gaze) * 0.97f
        val ly = y * design.height - gap * 0.5f
        return center + Offset(cosLean * lx - sinLean * ly, sinLean * lx + cosLean * ly) * r
    }
    fun dot(x: Float, y: Float, w: Float) {
        drawCircle(color = ink, radius = r * w, center = at(x, y))
    }
    fun line(x: Float, y: Float, u: Float, v: Float, w: Float) {
        val a = at(x, y)
        val b = at(u, v)
        val width = max(r * w * design.weight, 1.05f)
        drawLine(color = ink, start = a, end = b, strokeWidth = width, cap = StrokeCap.Round)
    }
    fun arc(x: Float, y: Float, a: Float, h: Float, w: Float) {
        val path = Path()
        for (i in 0..10) {
            val u = i * 0.2f - 1f
            val pt = at(x + a * u, y + h * design.curl * (1f - u * u))
            if (i == 0) path.moveTo(pt.x, pt.y) else path.lineTo(pt.x, pt.y)
        }
        val width = max(r * w * design.weight, 1.05f)
        drawPath(
            path = path,
            color = ink,
            style = Stroke(width = width, cap = StrokeCap.Round, join = StrokeJoin.Round),
        )
    }
    fun eye(x: Float) = line(x, -0.15f, x, -0.015f, 0.158f)
    fun grin() = arc(0f, mouth(0.17f), 0.165f, 0.092f, 0.105f)

    val large = r >= 13f
    if (design.freckles && large && pose !in setOf(0, 3, 6, 9)) {
        for (side in floatArrayOf(-1f, 1f)) {
            dot(side * 0.373f, mouth(0.15f), 0.044f)
            dot(side * 0.448f, mouth(0.114f), 0.034f)
        }
    }

    when (pose) {
        0 -> {
            // Round spectacles
            val strokeW = max(0.092f * r, 1f)
            for (x in floatArrayOf(-0.244f, 0.244f)) {
                drawCircle(
                    color = ink,
                    radius = 0.195f * r,
                    center = at(x, -0.075f),
                    style = Stroke(width = strokeW),
                )
                dot(x, -0.07f, 0.065f)
            }
            line(-0.05f, -0.09f, 0.05f, -0.09f, 0.08f)
            if (large) grin()
        }
        1 -> {
            // Beaming
            for (x in floatArrayOf(-0.24f, 0.24f)) {
                arc(x, -0.025f, 0.107f, -0.12f, 0.113f)
            }
            arc(0f, mouth(0.135f), 0.19f, 0.155f, 0.134f)
        }
        2 -> {
            // Tiny comet
            eye(-0.235f)
            line(0.13f, -0.165f, 0.325f, -0.045f, 0.11f)
            line(0.325f, -0.045f, 0.13f, 0.005f, 0.11f)
            grin()
        }
        3 -> {
            // Visor
            for (x in floatArrayOf(-0.232f, 0.232f)) {
                val c = at(x, -0.07f)
                val w = 0.407f * r
                val h = 0.31f * r
                val cr = 0.105f * r
                drawRoundRect(
                    color = ink,
                    topLeft = Offset(c.x - w * 0.5f, c.y - h * 0.5f),
                    size = Size(w, h),
                    cornerRadius = CornerRadius(cr, cr),
                )
                if (large) {
                    drawLine(
                        color = fill,
                        start = at(x - 0.09f, -0.03f),
                        end = at(x, -0.133f),
                        strokeWidth = r * 0.06f,
                        cap = StrokeCap.Round,
                    )
                }
            }
            line(-0.09f, -0.11f, 0.09f, -0.11f, 0.10f)
            arc(0.05f, mouth(0.18f), 0.135f, 0.058f, 0.104f)
        }
        4 -> {
            // Whistling
            dot(-0.24f, -0.105f, 0.095f)
            dot(0.24f, -0.105f, 0.095f)
            drawCircle(
                color = ink,
                radius = r * 0.107f,
                center = at(0f, mouth(0.213f)),
                style = Stroke(width = max(r * 0.115f, 1.1f)),
            )
        }
        5 -> {
            // Drowsy
            for (x in floatArrayOf(-0.235f, 0.235f)) {
                arc(x, -0.105f, 0.115f, 0.078f, 0.115f)
            }
            line(-0.062f, mouth(0.19f), 0.062f, mouth(0.19f), 0.11f)
        }
        6 -> {
            // One big eye
            drawCircle(color = ink, radius = 0.317f * r, center = at(0f, -0.035f))
            drawCircle(color = fill, radius = 0.186f * r, center = at(0.052f, -0.04f))
            dot(0.115f, -0.115f, 0.062f)
        }
        7 -> {
            // Feline
            for (x in floatArrayOf(-0.25f, 0.25f)) eye(x)
            arc(-0.098f, mouth(0.146f), 0.098f, 0.096f, 0.105f)
            arc(0.098f, mouth(0.146f), 0.098f, 0.096f, 0.105f)
            if (large) dot(0f, mouth(0.113f), 0.064f)
        }
        8 -> {
            // Starry-eyed
            for (x in floatArrayOf(-0.245f, 0.245f)) {
                line(x, -0.243f, x, 0.069f, 0.103f)
                line(x - 0.118f, -0.086f, x + 0.118f, -0.086f, 0.103f)
            }
            grin()
        }
        9 -> {
            // Side glance
            for (x in floatArrayOf(-0.217f, 0.217f)) {
                dot(x, -0.046f, 0.187f)
                drawCircle(color = fill, radius = 0.099f * r, center = at(x + 0.06f, -0.026f))
            }
            if (large) line(0f, mouth(0.26f), 0.112f, mouth(0.23f), 0.092f)
        }
        10 -> {
            // Split fringe
            for (x in floatArrayOf(-0.24f, 0.24f)) eye(x)
            if (large) {
                line(-0.031f, -0.53f, -0.15f, -0.345f, 0.102f)
                line(0.158f, -0.49f, 0.077f, -0.335f, 0.102f)
            }
            arc(0f, mouth(0.146f), 0.233f, 0.164f, 0.103f)
        }
        11 -> {
            // Laughing
            for (x in floatArrayOf(-0.24f, 0.24f)) dot(x, -0.118f, 0.097f)
            val smile = Path().apply {
                val start = at(-0.213f, mouth(0.078f))
                val end = at(0.213f, mouth(0.078f))
                moveTo(start.x, start.y)
                lineTo(end.x, end.y)
                for (i in 1 until 12) {
                    val angle = TAU_F * i / 24f
                    val pt = at(0.213f * cos(angle), mouth(0.078f) + 0.25f * sin(angle))
                    lineTo(pt.x, pt.y)
                }
                close()
            }
            drawPath(path = smile, color = ink)
        }
        else -> {
            eye(-0.23f)
            dot(0.225f, -0.036f, 0.102f)
            line(0.132f, -0.301f, 0.292f, -0.357f, 0.103f)
            grin()
        }
    }
}

/**
 * Deterministic subagent portrait with organic Material 3 Expressive silhouettes, 11 light/dark
 * pastel tones, and 13 distinct faces — ported 1:1 from `crates/kepik-desktop/src/agent_mark.rs`.
 */
@Composable
fun SubagentAvatar(
    seed: String,
    ordinal: Int,
    dark: Boolean,
    modifier: Modifier = Modifier,
    size: Dp = 36.dp,
) {
    Canvas(
        modifier = modifier
            .size(size)
            .aspectRatio(1f)
            .clearAndSetSemantics {},
    ) {
        val minDim = this.size.minDimension
        val radius = minDim * 0.48f
        if (radius < 2f) return@Canvas

        val (shape, tone) = identity(seed, ordinal)
        val design = PortraitDesign(seed, ordinal)
        val (fill, eyes) = design.palette(tone, dark)
        val contour = design.contour(shape, lift = 0f)
        val center = Offset(this.size.width * 0.5f, this.size.height * 0.5f)

        val path = Path().apply {
            for (i in contour.indices) {
                val pt = center + contour[i] * radius
                if (i == 0) moveTo(pt.x, pt.y) else lineTo(pt.x, pt.y)
            }
            close()
        }
        drawPath(path = path, color = fill)

        val minRadiusSq = contour.minOf { it.x * it.x + it.y * it.y }
        val inset = sqrt(minRadiusSq)
        val faceScale = (inset / 0.61f).coerceIn(0.78f, 1f)
        drawSubagentFace(
            center = center,
            faceSize = minDim * faceScale,
            design = design,
            fill = fill,
            ink = eyes,
            lean = design.turn * 0.45f,
        )
    }
}
