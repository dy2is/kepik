package dev.kepik.mobile.ui.sessions

import androidx.compose.animation.core.LinearEasing
import androidx.compose.animation.core.RepeatMode
import androidx.compose.animation.core.animateFloat
import androidx.compose.animation.core.animateFloatAsState
import androidx.compose.animation.core.infiniteRepeatable
import androidx.compose.animation.core.rememberInfiniteTransition
import androidx.compose.animation.core.tween
import androidx.compose.foundation.Canvas
import androidx.compose.foundation.background
import androidx.compose.foundation.layout.Arrangement
import androidx.compose.foundation.layout.Box
import androidx.compose.foundation.layout.BoxWithConstraints
import androidx.compose.foundation.layout.Column
import androidx.compose.foundation.layout.Row
import androidx.compose.foundation.layout.WindowInsets
import androidx.compose.foundation.layout.fillMaxWidth
import androidx.compose.foundation.layout.height
import androidx.compose.foundation.layout.padding
import androidx.compose.foundation.layout.size
import androidx.compose.foundation.layout.statusBars
import androidx.compose.foundation.layout.windowInsetsPadding
import androidx.compose.foundation.shape.CircleShape
import androidx.compose.foundation.shape.RoundedCornerShape
import androidx.compose.material3.LocalContentColor
import androidx.compose.material3.MaterialTheme
import androidx.compose.material3.Surface
import androidx.compose.material3.Text
import androidx.compose.runtime.Composable
import androidx.compose.runtime.LaunchedEffect
import androidx.compose.runtime.getValue
import androidx.compose.runtime.mutableStateOf
import androidx.compose.runtime.remember
import androidx.compose.runtime.setValue
import androidx.compose.ui.Alignment
import androidx.compose.ui.Modifier
import androidx.compose.ui.draw.alpha
import androidx.compose.ui.draw.clip
import androidx.compose.ui.geometry.CornerRadius
import androidx.compose.ui.geometry.Offset
import androidx.compose.ui.geometry.Size
import androidx.compose.ui.graphics.Color
import androidx.compose.ui.graphics.Path
import androidx.compose.ui.graphics.StrokeCap
import androidx.compose.ui.graphics.StrokeJoin
import androidx.compose.ui.graphics.drawscope.Stroke
import androidx.compose.ui.graphics.drawscope.rotate
import androidx.compose.ui.res.stringResource
import androidx.compose.ui.unit.Dp
import androidx.compose.ui.unit.dp
import dev.kepik.mobile.R
import dev.kepik.mobile.ui.theme.KepikMotion
import dev.kepik.mobile.ui.theme.KepikTextStyles
import kotlin.math.PI
import kotlin.math.cos
import kotlin.math.min
import kotlin.math.sin

/**
 * The onboarding hero: one flat `primaryContainer` slab with a 56dp bottom curve, the
 * scalloped-star Kepik mascot composition from desktop, and the headline. Zero ambient loops.
 */
@Composable
fun KepikHeroSlab(
  height: Dp,
  animationsEnabled: Boolean,
  modifier: Modifier = Modifier,
) {
  val colors = MaterialTheme.colorScheme
  BoxWithConstraints(
    modifier =
      modifier
        .fillMaxWidth()
        .height(height)
        .clip(RoundedCornerShape(bottomStart = 56.dp, bottomEnd = 56.dp))
        .background(colors.primaryContainer)
        .windowInsetsPadding(WindowInsets.statusBars)
  ) {
    val mascotSize = minOf(176.dp, maxHeight * 0.50f)
    Column(
      modifier =
        Modifier.fillMaxWidth()
          .padding(horizontal = 24.dp)
          .padding(top = 12.dp, bottom = 44.dp),
      horizontalAlignment = Alignment.Start,
      verticalArrangement = Arrangement.SpaceBetween,
    ) {
      Box(
        modifier = Modifier.fillMaxWidth().weight(1f),
        contentAlignment = Alignment.Center,
      ) {
        KepikMascot(
          size = mascotSize,
          animationsEnabled = animationsEnabled,
        )
      }
      Column(verticalArrangement = Arrangement.spacedBy(4.dp)) {
        Text(
          text = stringResource(R.string.onboarding_overline).uppercase(),
          style = KepikTextStyles.Overline,
          color = colors.onPrimaryContainer.copy(alpha = 0.78f),
        )
        Text(
          text = stringResource(R.string.app_name),
          style = MaterialTheme.typography.displaySmall,
          color = colors.onPrimaryContainer,
        )
        Text(
          text = stringResource(R.string.onboarding_title),
          style = MaterialTheme.typography.titleMedium,
          color = colors.onPrimaryContainer.copy(alpha = 0.86f),
        )
      }
    }
  }
}

/**
 * Kepik Desktop's warm multi-tone hedgehog perched in an M3 Expressive 8-lobed scalloped star.
 * Performs a single expressive entrance spring on first frame with zero infinite idle loops.
 */
@Composable
fun KepikMascot(
  size: Dp,
  animationsEnabled: Boolean,
  modifier: Modifier = Modifier,
) {
  val colors = MaterialTheme.colorScheme
  val starTint = colors.tertiaryContainer
  val footShadow = colors.onTertiaryContainer.copy(alpha = 0.16f)

  val brown = Color(0xFF402116)
  val ember = Color(0xFFD44E14)
  val mango = Color(0xFFFFAA58)
  val peach = Color(0xFFFFD8AA)
  val blush = Color(0xFFFA9775)

  var settled by remember { mutableStateOf(!animationsEnabled) }
  LaunchedEffect(Unit) { settled = true }

  val starScale by
    animateFloatAsState(
      targetValue = if (settled) 1f else 0.86f,
      animationSpec = KepikMotion.defaultSpatial(),
      label = "mascot-star-scale",
    )
  val quillScale by
    animateFloatAsState(
      targetValue = if (settled) 1f else 0.82f,
      animationSpec = KepikMotion.fastSpatial(),
      label = "mascot-quill-scale",
    )

  Canvas(modifier = modifier.size(size)) {
    val w = this.size.width
    val h = this.size.height
    val centerX = w * 0.50f
    val centerY = h * 0.50f
    val s = min(w, h) / 188f

    // 1. M3E 8-lobed scalloped star backdrop (`welcome` geometry from Kepik Desktop).
    val starCenterX = centerX - 2f * s
    val starRadius = 84f * s * starScale
    val starPath = Path()
    val segments = 192
    for (j in 0..segments) {
      val angle = (2.0 * PI * j / segments).toFloat()
      val lobes = cos(8f * angle - 0.42f)
      val r = starRadius * (1f + 0.064f * lobes)
      val px = starCenterX + cos(angle) * r
      val py = centerY + sin(angle) * r
      if (j == 0) starPath.moveTo(px, py) else starPath.lineTo(px, py)
    }
    starPath.close()
    drawPath(path = starPath, color = starTint)

    // 2. Soft ground shadow below the hedgehog.
    drawOval(
      color = footShadow,
      topLeft = Offset(centerX - 67f * s, centerY + 47f * s),
      size = Size(134f * s, 10f * s),
    )

    // 3. Hedgehog mapped from Desktop's 200x128 coordinates around (100, 64).
    val bodyCenterX = centerX + 2f * s
    val bodyCenterY = centerY + 2f * s
    val bs = s * 1.03f
    fun at(x: Float, y: Float): Offset =
      Offset(bodyCenterX + (x - 100f) * bs, bodyCenterY + (y - 64f) * bs)

    fun drawCenteredOval(x: Float, y: Float, rx: Float, ry: Float, color: Color) {
      val c = at(x, y)
      drawOval(
        color = color,
        topLeft = Offset(c.x - rx * bs, c.y - ry * bs),
        size = Size(rx * 2f * bs, ry * 2f * bs),
      )
    }

    // Feet
    drawCenteredOval(75f, 102f, 11f, 6f, brown)
    drawCenteredOval(124f, 102f, 11f, 6f, brown)

    // Base ember torso
    drawCenteredOval(91f, 69f, 55f, 36f, ember)

    // 12 warm ember quills fanned around the back
    for (i in 0 until 12) {
      val a = 3.0f + i * 0.285f
      val tipX = 92f + cos(a) * (50f + 15f * quillScale)
      val tipY = 72f + sin(a) * (43f + 16f * quillScale)
      val p1 = at(92f + cos(a - 0.31f) * 50f, 72f + sin(a - 0.31f) * 43f)
      val p2 = at(tipX, tipY)
      val p3 = at(92f + cos(a + 0.21f) * 52f, 72f + sin(a + 0.21f) * 45f)
      val quillPath =
        Path().apply {
          moveTo(p1.x, p1.y)
          lineTo(p2.x, p2.y)
          lineTo(p3.x, p3.y)
          close()
        }
      drawPath(quillPath, ember)
    }

    // Rounded back dome
    drawCenteredOval(90f, 65f, 53f, 44f, ember)

    // Mango quill flecks
    val flecks =
      listOf(
        53f to 54f,
        71f to 39f,
        81f to 60f,
        53f to 82f,
        100f to 34f,
        69f to 73f,
        118f to 38f,
        67f to 91f,
      )
    flecks.forEach { (fx, fy) ->
      drawLine(
        color = mango,
        start = at(fx - 3f, fy - 2f),
        end = at(fx + 2f, fy + 3f),
        strokeWidth = 3.8f * bs,
        cap = StrokeCap.Round,
      )
    }

    // Warm mango belly + ear
    drawCenteredOval(109f, 79f, 37f, 28f, mango)
    drawCircle(color = brown, radius = 13f * bs, center = at(98f, 57f))
    drawCircle(color = mango, radius = 9f * bs, center = at(98f, 57f))

    // Peach cheek & snout
    drawCenteredOval(123f, 75f, 30f, 27f, peach)
    val snout =
      Path().apply {
        val pts =
          listOf(
            at(139f, 53f),
            at(166f, 76f),
            at(149f, 92f),
            at(123f, 101f),
            at(122f, 66f),
          )
        moveTo(pts[0].x, pts[0].y)
        for (idx in 1 until pts.size) lineTo(pts[idx].x, pts[idx].y)
        close()
      }
    drawPath(snout, peach)

    // Nose, eye + catchlight, blush, and smile
    drawCircle(color = brown, radius = 6.5f * bs, center = at(162f, 75f))
    drawCircle(color = brown, radius = 4.7f * bs, center = at(134f, 67f))
    drawCircle(color = Color.White, radius = 1.45f * bs, center = at(135.2f, 65.5f))
    drawCenteredOval(122f, 78f, 6f, 3.8f, blush)

    val smile =
      Path().apply {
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
      style = Stroke(width = 1.7f * bs, cap = StrokeCap.Round, join = StrokeJoin.Round),
    )
  }
}

/**
 * Status chip for the connection card. The dot pulses only while the transport is working; a
 * connected or idle chip is still. Pass [animationsEnabled] from the system motion preference.
 */
@Composable
fun KepikStatusChip(
  label: String,
  containerColor: Color,
  contentColor: Color,
  dotColor: Color,
  pulsing: Boolean,
  modifier: Modifier = Modifier,
  animationsEnabled: Boolean = true,
) {
  Surface(
    modifier = modifier,
    shape = CircleShape,
    color = containerColor,
    contentColor = contentColor,
  ) {
    Row(
      modifier = Modifier.padding(horizontal = 12.dp, vertical = 6.dp),
      verticalAlignment = Alignment.CenterVertically,
    ) {
      PulsingDot(
        color = dotColor,
        pulsing = pulsing && animationsEnabled,
      )
      Text(
        text = label,
        modifier = Modifier.padding(start = 8.dp),
        style = MaterialTheme.typography.labelLarge,
        maxLines = 1,
      )
    }
  }
}

@Composable
private fun PulsingDot(color: Color, pulsing: Boolean) {
  if (pulsing) {
    val transition = rememberInfiniteTransition(label = "status-dot")
    val alpha by
      transition.animateFloat(
        initialValue = 0.35f,
        targetValue = 1f,
        animationSpec =
          infiniteRepeatable(
            animation = tween(durationMillis = KepikMotion.LivePulseMillis, easing = LinearEasing),
            repeatMode = RepeatMode.Reverse,
          ),
        label = "status-dot-alpha",
      )
    Box(
      modifier =
        Modifier.size(7.dp)
          .alpha(alpha)
          .background(color, CircleShape)
    )
  } else {
    Box(modifier = Modifier.size(7.dp).background(color, CircleShape))
  }
}

@Composable
fun LinkGlyph(modifier: Modifier = Modifier, tint: Color = LocalContentColor.current) {
  Canvas(modifier.size(18.dp)) {
    val stroke = 1.8.dp.toPx()
    rotate(-45f, pivot = center) {
      drawRoundRect(
        color = tint,
        topLeft = Offset(size.width * 0.18f, size.height * 0.02f),
        size = Size(size.width * 0.3f, size.height * 0.62f),
        cornerRadius = CornerRadius(size.width * 0.15f),
        style = Stroke(stroke),
      )
      drawRoundRect(
        color = tint,
        topLeft = Offset(size.width * 0.52f, size.height * 0.36f),
        size = Size(size.width * 0.3f, size.height * 0.62f),
        cornerRadius = CornerRadius(size.width * 0.15f),
        style = Stroke(stroke),
      )
    }
  }
}

@Composable
fun UsbGlyph(modifier: Modifier = Modifier, tint: Color = LocalContentColor.current) {
  Canvas(modifier.size(18.dp)) {
    val stroke = 1.8.dp.toPx()
    val cx = size.width / 2f
    drawLine(
      color = tint,
      start = Offset(cx, size.height * 0.95f),
      end = Offset(cx, size.height * 0.16f),
      strokeWidth = stroke,
      cap = StrokeCap.Round,
    )
    drawCircle(
      color = tint,
      radius = size.width * 0.09f,
      center = Offset(cx, size.height * 0.9f),
      style = Stroke(stroke),
    )
    val head =
      Path().apply {
        moveTo(cx, size.height * 0.04f)
        lineTo(cx - size.width * 0.12f, size.height * 0.22f)
        lineTo(cx + size.width * 0.12f, size.height * 0.22f)
        close()
      }
    drawPath(head, tint)
    drawLine(
      color = tint,
      start = Offset(cx, size.height * 0.54f),
      end = Offset(cx + size.width * 0.23f, size.height * 0.54f),
      strokeWidth = stroke,
      cap = StrokeCap.Round,
    )
    drawRect(
      color = tint,
      topLeft = Offset(cx + size.width * 0.19f, size.height * 0.47f),
      size = Size(size.width * 0.1f, size.height * 0.14f),
    )
    drawLine(
      color = tint,
      start = Offset(cx, size.height * 0.7f),
      end = Offset(cx - size.width * 0.23f, size.height * 0.7f),
      strokeWidth = stroke,
      cap = StrokeCap.Round,
    )
    drawCircle(
      color = tint,
      radius = size.width * 0.07f,
      center = Offset(cx - size.width * 0.25f, size.height * 0.7f),
    )
  }
}

@Composable
fun ArrowRightGlyph(modifier: Modifier = Modifier, tint: Color = LocalContentColor.current) {
  Canvas(modifier.size(18.dp)) {
    val stroke = 1.8.dp.toPx()
    drawLine(
      color = tint,
      start = Offset(size.width * 0.16f, size.height * 0.5f),
      end = Offset(size.width * 0.84f, size.height * 0.5f),
      strokeWidth = stroke,
      cap = StrokeCap.Round,
    )
    drawLine(
      color = tint,
      start = Offset(size.width * 0.6f, size.height * 0.26f),
      end = Offset(size.width * 0.84f, size.height * 0.5f),
      strokeWidth = stroke,
      cap = StrokeCap.Round,
    )
    drawLine(
      color = tint,
      start = Offset(size.width * 0.84f, size.height * 0.5f),
      end = Offset(size.width * 0.6f, size.height * 0.74f),
      strokeWidth = stroke,
      cap = StrokeCap.Round,
    )
  }
}

@Composable
fun CheckGlyph(modifier: Modifier = Modifier, tint: Color = LocalContentColor.current) {
  Canvas(modifier.size(18.dp)) {
    val stroke = 2.dp.toPx()
    drawLine(
      color = tint,
      start = Offset(size.width * 0.18f, size.height * 0.52f),
      end = Offset(size.width * 0.42f, size.height * 0.76f),
      strokeWidth = stroke,
      cap = StrokeCap.Round,
    )
    drawLine(
      color = tint,
      start = Offset(size.width * 0.42f, size.height * 0.76f),
      end = Offset(size.width * 0.84f, size.height * 0.24f),
      strokeWidth = stroke,
      cap = StrokeCap.Round,
    )
  }
}
