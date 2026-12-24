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
import androidx.compose.foundation.layout.Box
import androidx.compose.foundation.layout.BoxWithConstraints
import androidx.compose.foundation.layout.Row
import androidx.compose.foundation.layout.fillMaxWidth
import androidx.compose.foundation.layout.height
import androidx.compose.foundation.layout.offset
import androidx.compose.foundation.layout.padding
import androidx.compose.foundation.layout.size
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
import androidx.compose.ui.graphics.drawscope.Stroke
import androidx.compose.ui.graphics.drawscope.rotate
import androidx.compose.ui.unit.Dp
import androidx.compose.ui.unit.dp
import dev.kepik.mobile.ui.theme.KepikMotion
import kotlin.math.PI
import kotlin.math.cos
import kotlin.math.sin

/**
 * The onboarding hero: one flat `primaryContainer` slab with a 56dp bottom curve, a
 * `secondaryContainer` plane behind the mascot, and the wordmark. No gradients, no ambient
 * drift; the only motion is the mascot's first-frame quill fan.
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
  ) {
    val mascotSize = minOf(180.dp, maxHeight * 0.55f)
    Box(
      modifier =
        Modifier.align(Alignment.Center)
          .offset(x = (-12).dp, y = (-12).dp)
          .size(width = mascotSize * 1.22f, height = mascotSize * 0.84f)
          .clip(RoundedCornerShape(48.dp))
          .background(colors.secondaryContainer.copy(alpha = 0.4f))
    )
    KepikMascot(
      size = mascotSize,
      animationsEnabled = animationsEnabled,
      modifier = Modifier.align(Alignment.Center).padding(bottom = 16.dp),
    )
    Text(
      text = "Kepik",
      style = MaterialTheme.typography.displaySmall,
      color = colors.onPrimaryContainer,
      modifier = Modifier.align(Alignment.BottomStart).padding(start = 24.dp, bottom = 48.dp),
    )
  }
}

/**
 * A dot-and-oval hedgehog, ported from the desktop's composition rather than a stock image.
 * The quills fan once on first frame; after that the drawing is still.
 */
@Composable
fun KepikMascot(
  size: Dp,
  animationsEnabled: Boolean,
  modifier: Modifier = Modifier,
) {
  val colors = MaterialTheme.colorScheme
  val body = colors.onPrimaryContainer
  val accent = colors.tertiaryContainer
  val eye = colors.surface

  var grown by remember { mutableStateOf(!animationsEnabled) }
  LaunchedEffect(Unit) { grown = true }
  val quillScale by
    animateFloatAsState(
      targetValue = if (grown) 1f else 0.86f,
      animationSpec = KepikMotion.FastSpatial,
      label = "mascot-quills",
    )

  Canvas(modifier = modifier.size(size)) {
    val w = this.size.width
    val h = this.size.height
    val centerX = w * 0.45f
    val centerY = h * 0.55f

    // Quills: a fan of nine rounded triangles around the back. One tertiary accent.
    val quillCount = 9
    repeat(quillCount) { index ->
      val t = index / (quillCount - 1f)
      val angle = (-0.95f + 0.9f * t) * PI.toFloat()
      val baseX = centerX + cos(angle) * w * 0.24f
      val baseY = centerY + sin(angle) * h * 0.22f
      val length = w * 0.2f * (0.82f + 0.18f * sin(t * PI).toFloat()) * quillScale
      val tipX = baseX + cos(angle) * length
      val tipY = baseY + sin(angle) * length
      val perp = angle + PI.toFloat() / 2f
      val half = w * 0.032f
      val quill =
        Path().apply {
          moveTo(baseX + cos(perp) * half, baseY + sin(perp) * half)
          lineTo(tipX, tipY)
          lineTo(baseX - cos(perp) * half, baseY - sin(perp) * half)
          close()
        }
      drawPath(quill, if (index == 4) accent else body)
    }

    // Feet, then body, head and snout. The body hides the quill bases.
    drawOval(
      color = body,
      topLeft = Offset(w * 0.27f, h * 0.78f),
      size = Size(w * 0.13f, h * 0.06f),
    )
    drawOval(
      color = body,
      topLeft = Offset(w * 0.54f, h * 0.8f),
      size = Size(w * 0.13f, h * 0.06f),
    )
    drawOval(
      color = body,
      topLeft = Offset(w * 0.14f, h * 0.4f),
      size = Size(w * 0.68f, h * 0.44f),
    )
    drawOval(
      color = body,
      topLeft = Offset(w * 0.55f, h * 0.42f),
      size = Size(w * 0.32f, h * 0.3f),
    )
    drawOval(
      color = body,
      topLeft = Offset(w * 0.78f, h * 0.53f),
      size = Size(w * 0.13f, h * 0.11f),
    )

    // Ear.
    drawCircle(
      color = body,
      radius = w * 0.055f,
      center = Offset(w * 0.63f, h * 0.43f),
    )

    // Eye and nose.
    drawCircle(color = eye, radius = w * 0.028f, center = Offset(w * 0.73f, h * 0.52f))
    drawCircle(color = body, radius = w * 0.012f, center = Offset(w * 0.735f, h * 0.525f))
    drawCircle(color = eye, radius = w * 0.014f, center = Offset(w * 0.895f, h * 0.595f))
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
            animation = tween(durationMillis = 1_200, easing = LinearEasing),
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
