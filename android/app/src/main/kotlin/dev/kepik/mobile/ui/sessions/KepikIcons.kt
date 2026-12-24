package dev.kepik.mobile.ui.sessions

import androidx.compose.foundation.Canvas
import androidx.compose.foundation.layout.size
import androidx.compose.material3.LocalContentColor
import androidx.compose.runtime.Composable
import androidx.compose.ui.Modifier
import androidx.compose.ui.geometry.Offset
import androidx.compose.ui.geometry.Size
import androidx.compose.ui.graphics.Color
import androidx.compose.ui.graphics.Path
import androidx.compose.ui.graphics.StrokeCap
import androidx.compose.ui.graphics.drawscope.Stroke
import androidx.compose.ui.unit.dp

/**
 * Small hand-drawn icons for the sessions chrome. The project does not depend on
 * `material-icons-extended`, and these four glyphs are cheaper than pulling it in.
 */

@Composable
fun RefreshIcon(modifier: Modifier = Modifier, tint: Color = LocalContentColor.current) {
  Canvas(modifier.size(24.dp)) {
    val stroke = 2.dp.toPx()
    val inset = 4.dp.toPx()
    drawArc(
      color = tint,
      startAngle = -55f,
      sweepAngle = 275f,
      useCenter = false,
      topLeft = Offset(inset, inset),
      size = Size(size.width - inset * 2, size.height - inset * 2),
      style = Stroke(width = stroke, cap = StrokeCap.Round),
    )
    val head = Path().apply {
      moveTo(size.width - 7.dp.toPx(), 2.5.dp.toPx())
      lineTo(size.width - 2.5.dp.toPx(), 7.dp.toPx())
      lineTo(size.width - 8.5.dp.toPx(), 8.dp.toPx())
      close()
    }
    drawPath(head, tint)
  }
}

@Composable
fun SettingsIcon(modifier: Modifier = Modifier, tint: Color = LocalContentColor.current) {
  Canvas(modifier.size(24.dp)) {
    val stroke = 2.dp.toPx()
    val left = 3.dp.toPx()
    val right = size.width - 3.dp.toPx()
    listOf(7f, 12f, 17f).forEachIndexed { index, yDp ->
      val y = yDp.dp.toPx()
      drawLine(tint, Offset(left, y), Offset(right, y), stroke, StrokeCap.Round)
      val knobX = when (index) {
        0 -> 9.dp.toPx()
        1 -> 15.dp.toPx()
        else -> 7.dp.toPx()
      }
      drawCircle(tint, radius = 2.6.dp.toPx(), center = Offset(knobX, y))
    }
  }
}

@Composable
fun SearchIcon(modifier: Modifier = Modifier, tint: Color = LocalContentColor.current) {
  Canvas(modifier.size(24.dp)) {
    val stroke = 2.dp.toPx()
    drawCircle(
      color = tint,
      radius = 6.dp.toPx(),
      center = Offset(10.dp.toPx(), 10.dp.toPx()),
      style = Stroke(width = stroke),
    )
    drawLine(
      tint,
      Offset(14.5.dp.toPx(), 14.5.dp.toPx()),
      Offset(20.dp.toPx(), 20.dp.toPx()),
      stroke,
      StrokeCap.Round,
    )
  }
}

@Composable
fun CloseIcon(modifier: Modifier = Modifier, tint: Color = LocalContentColor.current) {
  Canvas(modifier.size(20.dp)) {
    val stroke = 2.dp.toPx()
    val a = 5.dp.toPx()
    val b = size.width - 5.dp.toPx()
    drawLine(tint, Offset(a, a), Offset(b, b), stroke, StrokeCap.Round)
    drawLine(tint, Offset(b, a), Offset(a, b), stroke, StrokeCap.Round)
  }
}

@Composable
fun ChevronRightIcon(modifier: Modifier = Modifier, tint: Color = LocalContentColor.current) {
  Canvas(modifier.size(18.dp)) {
    val stroke = 2.dp.toPx()
    drawLine(
      tint,
      Offset(6.dp.toPx(), 4.dp.toPx()),
      Offset(12.dp.toPx(), 9.dp.toPx()),
      stroke,
      StrokeCap.Round,
    )
    drawLine(
      tint,
      Offset(12.dp.toPx(), 9.dp.toPx()),
      Offset(6.dp.toPx(), 14.dp.toPx()),
      stroke,
      StrokeCap.Round,
    )
  }
}

@Composable
fun CheckIcon(modifier: Modifier = Modifier, tint: Color = LocalContentColor.current) {
  Canvas(modifier.size(18.dp)) {
    val stroke = 2.dp.toPx()
    drawLine(
      tint,
      Offset(4.dp.toPx(), 9.dp.toPx()),
      Offset(7.5.dp.toPx(), 12.5.dp.toPx()),
      stroke,
      StrokeCap.Round,
    )
    drawLine(
      tint,
      Offset(7.5.dp.toPx(), 12.5.dp.toPx()),
      Offset(14.dp.toPx(), 5.5.dp.toPx()),
      stroke,
      StrokeCap.Round,
    )
  }
}
