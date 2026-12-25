package dev.kepik.mobile.ui.session

import androidx.compose.foundation.Canvas
import androidx.compose.foundation.background
import androidx.compose.foundation.horizontalScroll
import androidx.compose.foundation.layout.Arrangement
import androidx.compose.foundation.layout.Box
import androidx.compose.foundation.layout.BoxWithConstraints
import androidx.compose.foundation.layout.Column
import androidx.compose.foundation.layout.IntrinsicSize
import androidx.compose.foundation.layout.Row
import androidx.compose.foundation.layout.fillMaxHeight
import androidx.compose.foundation.layout.fillMaxWidth
import androidx.compose.foundation.layout.height
import androidx.compose.foundation.layout.heightIn
import androidx.compose.foundation.layout.padding
import androidx.compose.foundation.layout.size
import androidx.compose.foundation.layout.width
import androidx.compose.foundation.rememberScrollState
import androidx.compose.foundation.shape.RoundedCornerShape
import androidx.compose.foundation.text.selection.SelectionContainer
import androidx.compose.foundation.verticalScroll
import androidx.compose.material3.HorizontalDivider
import androidx.compose.material3.MaterialTheme
import androidx.compose.material3.Surface
import androidx.compose.material3.Text
import androidx.compose.runtime.Composable
import androidx.compose.ui.Alignment
import androidx.compose.ui.Modifier
import androidx.compose.ui.geometry.CornerRadius
import androidx.compose.ui.geometry.Offset
import androidx.compose.ui.graphics.Color
import androidx.compose.ui.graphics.Path
import androidx.compose.ui.graphics.StrokeCap
import androidx.compose.ui.graphics.StrokeJoin
import androidx.compose.ui.graphics.drawscope.Stroke
import androidx.compose.ui.text.AnnotatedString
import androidx.compose.ui.text.LinkAnnotation
import androidx.compose.ui.text.SpanStyle
import androidx.compose.ui.text.TextLinkStyles
import androidx.compose.ui.text.TextStyle
import androidx.compose.ui.text.buildAnnotatedString
import androidx.compose.ui.text.font.FontFamily
import androidx.compose.ui.text.font.FontStyle
import androidx.compose.ui.text.font.FontWeight
import androidx.compose.ui.text.style.TextDecoration
import androidx.compose.ui.text.withLink
import androidx.compose.ui.text.withStyle
import androidx.compose.ui.unit.dp
import androidx.compose.ui.unit.sp
import dev.kepik.mobile.ui.components.CodeBlock
import dev.kepik.mobile.ui.components.StreamingCursor

/**
 * A deliberately small Markdown subset for assistant prose.
 *
 * Supported: fenced code blocks (backtick or tilde), inline code, bold, italic,
 * links, ATX headings, and flat ordered/unordered lists. Anything else is
 * rendered as literal text. A malformed fence consumes the rest of the message
 * as code instead of crashing.
 *
 * This parser is pure Kotlin so it can be unit-tested on the JVM.
 */

sealed interface MarkdownBlock {
  data class Paragraph(val spans: List<InlineSpan>) : MarkdownBlock

  data class Heading(val level: Int, val spans: List<InlineSpan>) : MarkdownBlock

  data class CodeFence(val language: String?, val code: String) : MarkdownBlock

  data class ListBlock(
    val ordered: Boolean,
    val startNumber: Int,
    val items: List<List<InlineSpan>>,
    val taskStates: List<Boolean?> = emptyList(),
    val indents: List<Int> = emptyList(),
  ) : MarkdownBlock

  data class Table(
    val headers: List<List<InlineSpan>>,
    val rows: List<List<List<InlineSpan>>>,
  ) : MarkdownBlock

  data class Blockquote(val blocks: List<MarkdownBlock>) : MarkdownBlock

  data object HorizontalRule : MarkdownBlock
}

sealed interface InlineSpan {
  data class Plain(val text: String) : InlineSpan

  data class Code(val text: String) : InlineSpan

  data class Bold(val spans: List<InlineSpan>) : InlineSpan

  data class Italic(val spans: List<InlineSpan>) : InlineSpan

  data class Strikethrough(val spans: List<InlineSpan>) : InlineSpan

  data class Link(val spans: List<InlineSpan>, val url: String) : InlineSpan
}

/**
 * Model streams occasionally leak control tokens such as `<system_token>`.
 * Remove the brackets wherever they survive (including inline code spans);
 * the remaining identifier stays readable and copyable.
 */
private val controlTokenPattern = Regex("<([a-z][a-z0-9_]*)>")

internal fun sanitizeControlTokens(text: String): String =
  text.replace(controlTokenPattern, "\$1")

object MarkdownParser {
  private val orderedItem = Regex("""^([ \t]*)(\d{1,9})[.)]\s+(.*)$""")
  private val unorderedItem = Regex("""^([ \t]*)[-*+]\s+(.*)$""")
  private val taskItemPrefix = Regex("""^\[([ xX])\]\s+(.*)$""")
  private val heading = Regex("""^(#{1,6})\s+(.*)$""")
  private val horizontalRule = Regex("""^[ \t]{0,3}([-*_])(?:[ \t]*\1){2,}[ \t]*$""")
  private val blockquoteLine = Regex("""^[ \t]{0,3}> ?(.*)$""")

  /**
   * Incrementally updates parsed blocks during streaming by reusing settled
   * prefix blocks before the last blank-line boundary when safe.
   */
  fun parseIncremental(
    text: String,
    previousText: String,
    previousBlocks: List<MarkdownBlock>,
  ): List<MarkdownBlock> {
    if (previousText.isEmpty() || previousBlocks.isEmpty()) return parse(text)
    val normalizedText = text.replace("\r\n", "\n").replace('\r', '\n')
    val normalizedPrev = previousText.replace("\r\n", "\n").replace('\r', '\n')
    if (normalizedText == normalizedPrev) return previousBlocks
    if (!normalizedText.startsWith(normalizedPrev)) return parse(text)
    val boundary = normalizedPrev.lastIndexOf("\n\n")
    if (boundary <= 0) return parse(text)
    val stablePrefix = normalizedPrev.substring(0, boundary)
    if (hasUnclosedFence(stablePrefix)) return parse(text)
    val prevTailBlocks = parse(normalizedPrev.substring(boundary + 2))
    val stableCount = previousBlocks.size - prevTailBlocks.size
    if (stableCount <= 0) return parse(text)
    val newTailBlocks = parse(normalizedText.substring(boundary + 2))
    return previousBlocks.subList(0, stableCount) + newTailBlocks
  }

  private fun hasUnclosedFence(source: String): Boolean {
    var activeFence: Fence? = null
    for (line in source.split('\n')) {
      val current = activeFence
      if (current == null) {
        activeFence = openingFence(line)
      } else if (isClosingFence(line, current.marker, current.length)) {
        activeFence = null
      }
    }
    return activeFence != null
  }

  fun parse(source: String): List<MarkdownBlock> {
    if (source.isEmpty()) return emptyList()
    val lines = source.replace("\r\n", "\n").replace('\r', '\n').split('\n')
    val blocks = mutableListOf<MarkdownBlock>()
    var index = 0

    while (index < lines.size) {
      val line = lines[index]
      if (line.isBlank()) {
        index++
        continue
      }

      val fence = openingFence(line)
      if (fence != null) {
        val code = StringBuilder()
        var cursor = index + 1
        var closed = false
        while (cursor < lines.size) {
          if (isClosingFence(lines[cursor], fence.marker, fence.length)) {
            closed = true
            cursor++
            break
          }
          if (code.isNotEmpty()) code.append('\n')
          code.append(lines[cursor])
          cursor++
        }
        // An unterminated fence is malformed; keep everything as code rather
        // than dropping the tail or throwing.
        blocks += MarkdownBlock.CodeFence(fence.language, code.toString())
        index = cursor
        if (!closed) break
        continue
      }

      val headingMatch = heading.matchEntire(line)
      if (headingMatch != null) {
        blocks +=
          MarkdownBlock.Heading(
            level = headingMatch.groupValues[1].length,
            spans = InlineParser.parse(headingMatch.groupValues[2].trim()),
          )
        index++
        continue
      }

      val quoteMatch = blockquoteLine.matchEntire(line)
      if (quoteMatch != null) {
        val quotedLines = mutableListOf<String>()
        var cursor = index
        while (cursor < lines.size) {
          val candidate = lines[cursor]
          if (candidate.isBlank()) break
          val match = blockquoteLine.matchEntire(candidate) ?: break
          quotedLines += match.groupValues[1]
          cursor++
        }
        blocks += MarkdownBlock.Blockquote(parse(quotedLines.joinToString("\n")))
        index = cursor
        continue
      }

      val tableHeader = splitTableRow(line)
      if (
        tableHeader.size >= 2 &&
          index + 1 < lines.size &&
          isTableSeparator(lines[index + 1])
      ) {
        val headers = tableHeader.map { InlineParser.parse(it) }
        val rows = mutableListOf<List<List<InlineSpan>>>()
        var cursor = index + 2
        while (cursor < lines.size && lines[cursor].contains('|') && lines[cursor].isNotBlank()) {
          val cells = splitTableRow(lines[cursor])
          rows +=
            headers.indices.map { column ->
              InlineParser.parse(cells.getOrElse(column) { "" })
            }
          cursor++
        }
        blocks += MarkdownBlock.Table(headers, rows)
        index = cursor
        continue
      }

      if (horizontalRule.matches(line)) {
        blocks += MarkdownBlock.HorizontalRule
        index++
        continue
      }

      val unordered = unorderedItem.matchEntire(line)
      val ordered = orderedItem.matchEntire(line)
      if (unordered != null || ordered != null) {
        val isOrdered = ordered != null
        val startNumber = if (ordered != null) ordered.groupValues[2].toIntOrNull() ?: 1 else 1
        val items = mutableListOf<List<InlineSpan>>()
        val taskStates = mutableListOf<Boolean?>()
        val indents = mutableListOf<Int>()
        var cursor = index
        while (cursor < lines.size) {
          val candidate = lines[cursor]
          if (candidate.isBlank()) break
          if (horizontalRule.matches(candidate)) break
          val match =
            if (isOrdered) orderedItem.matchEntire(candidate)
            else unorderedItem.matchEntire(candidate)
          if (match == null) break
          val indentSpaces = match.groupValues[1].replace("\t", "  ").length
          val indent = (indentSpaces / 2).coerceIn(0, 6)
          val rawBody =
            if (isOrdered) match.groupValues[3].trim() else match.groupValues[2].trim()
          val taskMatch = taskItemPrefix.matchEntire(rawBody)
          val taskState =
            taskMatch?.let { tm ->
              tm.groupValues[1].equals("x", ignoreCase = true)
            }
          val body = taskMatch?.groupValues?.get(2)?.trim() ?: rawBody
          items += InlineParser.parse(body)
          taskStates += taskState
          indents += indent
          cursor++
        }
        blocks += MarkdownBlock.ListBlock(isOrdered, startNumber, items, taskStates, indents)
        index = cursor
        continue
      }

      // Paragraph: consecutive plain lines join with a soft space.
      val paragraph = StringBuilder()
      var cursor = index
      while (cursor < lines.size) {
        val candidate = lines[cursor]
        if (candidate.isBlank()) break
        if (openingFence(candidate) != null) break
        if (heading.matchEntire(candidate) != null) break
        if (blockquoteLine.matchEntire(candidate) != null) break
        if (horizontalRule.matches(candidate)) break
        if (orderedItem.matchEntire(candidate) != null) break
        if (unorderedItem.matchEntire(candidate) != null) break
        if (paragraph.isNotEmpty()) paragraph.append(' ')
        paragraph.append(candidate.trim())
        cursor++
      }
      blocks += MarkdownBlock.Paragraph(InlineParser.parse(paragraph.toString()))
      index = cursor
    }

    return blocks
  }

  private data class Fence(val marker: Char, val length: Int, val language: String?)

  private fun openingFence(line: String): Fence? {
    val trimmed = line.trimStart()
    if (trimmed.length - trimmed.trimStart(' ', '\t').length > 3) return null
    val marker = trimmed.firstOrNull() ?: return null
    if (marker != '`' && marker != '~') return null
    val length = trimmed.takeWhile { it == marker }.length
    if (length < 3) return null
    val info = trimmed.substring(length).trim()
    // A backtick fence's info string may not contain a backtick.
    if (marker == '`' && info.contains('`')) return null
    val language = info.substringBefore(' ').substringBefore('\t').ifBlank { null }
    return Fence(marker, length, language)
  }

  private fun isClosingFence(line: String, marker: Char, minimum: Int): Boolean {
    val trimmed = line.trim()
    if (trimmed.length < minimum) return false
    if (trimmed.first() != marker) return false
    return trimmed.all { it == marker }
  }

  private fun splitTableRow(line: String): List<String> {
    if (!line.contains('|')) return emptyList()
    var body = line.trim()
    if (body.startsWith("|")) body = body.substring(1)
    if (body.endsWith("|")) body = body.dropLast(1)
    return body.split('|').map { it.trim() }
  }

  private fun isTableSeparator(line: String): Boolean {
    val cells = splitTableRow(line)
    if (cells.isEmpty()) return false
    return cells.all { cell -> cell.matches(Regex(""":?-{3,}:?""")) }
  }
}

object InlineParser {
  fun parse(source: String): List<InlineSpan> {
    if (source.isEmpty()) return emptyList()
    val spans = mutableListOf<InlineSpan>()
    val plain = StringBuilder()
    var index = 0

    fun flushPlain() {
      if (plain.isNotEmpty()) {
        spans += InlineSpan.Plain(plain.toString())
        plain.setLength(0)
      }
    }

    while (index < source.length) {
      val character = source[index]
      when {
        character == '`' -> {
          val run = runLength(source, index, '`')
          val closing = findBacktickRun(source, index + run, run)
          if (closing == null) {
            plain.append(source, index, index + run)
            index += run
          } else {
            flushPlain()
            spans += InlineSpan.Code(
              sanitizeControlTokens(source.substring(index + run, closing))
            )
            index = closing + run
          }
        }
        character == '[' -> {
          val link = parseLink(source, index)
          if (link == null) {
            plain.append(character)
            index++
          } else {
            flushPlain()
            spans += link.span
            index = link.end
          }
        }
        character == '<' -> {
          val token = parseAngleToken(source, index)
          if (token == null) {
            plain.append(character)
            index++
          } else {
            flushPlain()
            spans += token.span
            index = token.end
          }
        }
        character == '*' || character == '_' -> {
          val emphasis = parseEmphasis(source, index)
          if (emphasis == null) {
            plain.append(character)
            index++
          } else {
            flushPlain()
            spans += emphasis.span
            index = emphasis.end
          }
        }
        character == '~' && index + 1 < source.length && source[index + 1] == '~' -> {
          val strike = parseStrikethrough(source, index)
          if (strike == null) {
            plain.append("~~")
            index += 2
          } else {
            flushPlain()
            spans += strike.span
            index = strike.end
          }
        }
        else -> {
          plain.append(character)
          index++
        }
      }
    }
    flushPlain()
    return spans
  }

  private fun runLength(source: String, start: Int, marker: Char): Int {
    var end = start
    while (end < source.length && source[end] == marker) end++
    return end - start
  }

  private fun findBacktickRun(source: String, start: Int, length: Int): Int? {
    var cursor = start
    while (cursor < source.length) {
      val next = source.indexOf('`', cursor)
      if (next < 0) return null
      val run = runLength(source, next, '`')
      if (run == length) return next
      cursor = next + run
    }
    return null
  }

  private data class ParsedSpan(val span: InlineSpan, val end: Int)

  /**
   * Model streams occasionally leak control tokens such as `<system_token>`.
   * Strip the angle brackets and render the token as inline code; unknown
   * angle-bracket text that is not a simple identifier stays literal.
   */
  private fun parseAngleToken(source: String, start: Int): ParsedSpan? {
    val close = source.indexOf('>', start + 1)
    if (close < 0) return null
    val body = source.substring(start + 1, close)
    if (body.isEmpty() || body.length > 64) return null
    if (!body.first().isLowerCase()) return null
    if (!body.all { it.isLowerCase() || it.isDigit() || it == '_' || it == '-' }) return null
    return ParsedSpan(InlineSpan.Code(body), close + 1)
  }

  private fun parseLink(source: String, start: Int): ParsedSpan? {
    val labelEnd = source.indexOf(']', start + 1)
    if (labelEnd < 0) return null
    if (labelEnd + 1 >= source.length || source[labelEnd + 1] != '(') return null
    val urlEnd = source.indexOf(')', labelEnd + 2)
    if (urlEnd < 0) return null
    val url = source.substring(labelEnd + 2, urlEnd).trim()
    if (url.isEmpty()) return null
    val label = source.substring(start + 1, labelEnd)
    return ParsedSpan(
      InlineSpan.Link(parse(label), url),
      urlEnd + 1,
    )
  }

  private fun parseStrikethrough(source: String, start: Int): ParsedSpan? {
    val contentStart = start + 2
    if (contentStart >= source.length || source[contentStart].isWhitespace()) return null
    val closing = findEmphasisClose(source, contentStart, '~', 2) ?: return null
    if (closing == contentStart) return null
    val inner = source.substring(contentStart, closing)
    return ParsedSpan(InlineSpan.Strikethrough(parse(inner)), closing + 2)
  }

  private fun parseEmphasis(source: String, start: Int): ParsedSpan? {
    val marker = source[start]
    val double = start + 1 < source.length && source[start + 1] == marker
    // Underscores inside identifiers (snake_case) are not emphasis.
    if (marker == '_') {
      val before = source.getOrNull(start - 1)
      if (before != null && (before.isLetterOrDigit())) return null
    }
    val delimiterLength = if (double) 2 else 1
    val contentStart = start + delimiterLength
    if (contentStart >= source.length) return null
    if (source[contentStart].isWhitespace()) return null
    val closing = findEmphasisClose(source, contentStart, marker, delimiterLength)
    if (closing == null) return null
    if (closing == contentStart) return null
    if (marker == '_') {
      val after = source.getOrNull(closing + delimiterLength)
      if (after != null && after.isLetterOrDigit()) return null
    }
    val inner = source.substring(contentStart, closing)
    val span: InlineSpan =
      if (double) InlineSpan.Bold(parse(inner)) else InlineSpan.Italic(parse(inner))
    return ParsedSpan(span, closing + delimiterLength)
  }

  private fun findEmphasisClose(
    source: String,
    start: Int,
    marker: Char,
    delimiterLength: Int,
  ): Int? {
    var cursor = start
    while (cursor < source.length) {
      val next = source.indexOf(marker, cursor)
      if (next < 0) return null
      val run = runLength(source, next, marker)
      if (run >= delimiterLength) {
        // For a single delimiter, do not close on the first half of a double.
        if (delimiterLength == 1 && run >= 2) {
          cursor = next + run
          continue
        }
        if (next == start) {
          cursor = next + run
          continue
        }
        return next
      }
      cursor = next + run
    }
    return null
  }
}

// ---------------------------------------------------------------------------
// Compose rendering
// ---------------------------------------------------------------------------

@Composable
fun MarkdownText(
  blocks: List<MarkdownBlock>,
  modifier: Modifier = Modifier,
  color: Color = MaterialTheme.colorScheme.onSurface,
  streamingCursor: Boolean = false,
) {
  Column(modifier = modifier, verticalArrangement = Arrangement.spacedBy(8.dp)) {
    blocks.forEachIndexed { index, block ->
      val isLast = index == blocks.lastIndex
      when (block) {
        is MarkdownBlock.CodeFence ->
          MarkdownCodeBlock(block.language, block.code, showCursor = streamingCursor && isLast)
        is MarkdownBlock.Heading ->
          Text(
            text = annotated(block.spans, color),
            style = headingStyle(block.level, color),
          )
        is MarkdownBlock.ListBlock ->
          MarkdownList(block, color, streamingCursor && isLast)
        is MarkdownBlock.Table -> MarkdownTable(block, color)
        is MarkdownBlock.Blockquote ->
          MarkdownBlockquote(block, color, streamingCursor && isLast)
        MarkdownBlock.HorizontalRule ->
          HorizontalDivider(
            modifier = Modifier.padding(vertical = 4.dp),
            color = MaterialTheme.colorScheme.outlineVariant.copy(alpha = 0.6f),
          )
        is MarkdownBlock.Paragraph ->
          Text(
            text = annotated(block.spans, color, streamingCursor && isLast),
            style = bodyStyle(color),
          )
      }
    }
  }
}

@Composable
private fun MarkdownBlockquote(
  block: MarkdownBlock.Blockquote,
  color: Color,
  streamingCursor: Boolean,
) {
  Surface(
    shape = RoundedCornerShape(topEnd = 10.dp, bottomEnd = 10.dp, topStart = 4.dp, bottomStart = 4.dp),
    color = MaterialTheme.colorScheme.surfaceContainerLow,
    modifier = Modifier.fillMaxWidth(),
  ) {
    Row(modifier = Modifier.fillMaxWidth().height(IntrinsicSize.Min)) {
      Box(
        modifier =
          Modifier.width(3.dp)
            .fillMaxHeight()
            .background(MaterialTheme.colorScheme.primary.copy(alpha = 0.6f))
      )
      MarkdownText(
        blocks = block.blocks,
        color = color.copy(alpha = 0.88f),
        streamingCursor = streamingCursor,
        modifier = Modifier.weight(1f).padding(horizontal = 12.dp, vertical = 8.dp),
      )
    }
  }
}

@Composable
private fun MarkdownTable(block: MarkdownBlock.Table, color: Color) {
  Surface(
    shape = RoundedCornerShape(12.dp),
    color = MaterialTheme.colorScheme.surfaceContainerHigh,
    modifier = Modifier.fillMaxWidth(),
  ) {
    BoxWithConstraints(modifier = Modifier.fillMaxWidth()) {
      val cellWidth = maxOf(120.dp, maxWidth / block.headers.size.coerceAtLeast(1))
      SelectionContainer {
        Column(
          modifier =
            Modifier.fillMaxWidth()
              .horizontalScroll(rememberScrollState())
        ) {
          Row(
            modifier =
              Modifier.background(MaterialTheme.colorScheme.surfaceContainerHighest)
                .padding(vertical = 8.dp)
          ) {
            block.headers.forEach { cell ->
              Text(
                text = annotated(cell, color),
                style = MaterialTheme.typography.labelLarge,
                color = color,
                modifier = Modifier.width(cellWidth).padding(horizontal = 10.dp),
              )
            }
          }
          HorizontalDivider(color = MaterialTheme.colorScheme.outlineVariant.copy(alpha = 0.5f))
          block.rows.forEach { row ->
            Row(modifier = Modifier.padding(vertical = 7.dp)) {
              row.forEach { cell ->
                Text(
                  text = annotated(cell, color),
                  style = MaterialTheme.typography.bodySmall,
                  color = color,
                  modifier = Modifier.width(cellWidth).padding(horizontal = 10.dp),
                )
              }
            }
            HorizontalDivider(
              color = MaterialTheme.colorScheme.outlineVariant.copy(alpha = 0.25f)
            )
          }
        }
      }
    }
  }
}

@Composable
private fun MarkdownList(block: MarkdownBlock.ListBlock, color: Color, cursor: Boolean) {
  Column(verticalArrangement = Arrangement.spacedBy(4.dp)) {
    block.items.forEachIndexed { index, spans ->
      val indent = block.indents.getOrElse(index) { 0 }
      val taskState = block.taskStates.getOrNull(index)
      Row(
        modifier = Modifier.fillMaxWidth().padding(start = (indent * 16).dp),
        verticalAlignment = Alignment.Top,
      ) {
        if (taskState != null) {
          TaskCheckboxGlyph(
            checked = taskState,
            modifier = Modifier.padding(top = 6.dp, end = 8.dp),
          )
        } else {
          Text(
            text = if (block.ordered) "${block.startNumber + index}." else "\u2022",
            style = bodyStyle(color),
            modifier = Modifier.width(if (block.ordered) 28.dp else 18.dp),
            color = MaterialTheme.colorScheme.onSurfaceVariant,
          )
        }
        Text(
          text = annotated(spans, color, cursor && index == block.items.lastIndex),
          style = bodyStyle(color),
          modifier = Modifier.weight(1f),
        )
      }
    }
  }
}

@Composable
private fun TaskCheckboxGlyph(checked: Boolean, modifier: Modifier = Modifier) {
  val primary = MaterialTheme.colorScheme.primary
  val outline = MaterialTheme.colorScheme.outline
  val onPrimary = MaterialTheme.colorScheme.onPrimary
  Canvas(modifier = modifier.size(16.dp)) {
    val radius = CornerRadius(4.dp.toPx(), 4.dp.toPx())
    if (checked) {
      drawRoundRect(color = primary, cornerRadius = radius)
      val path =
        Path().apply {
          moveTo(size.width * 0.24f, size.height * 0.52f)
          lineTo(size.width * 0.43f, size.height * 0.72f)
          lineTo(size.width * 0.78f, size.height * 0.30f)
        }
      drawPath(
        path = path,
        color = onPrimary,
        style = Stroke(width = 2.dp.toPx(), cap = StrokeCap.Round, join = StrokeJoin.Round),
      )
    } else {
      drawRoundRect(
        color = outline,
        cornerRadius = radius,
        style = Stroke(width = 1.5.dp.toPx()),
      )
    }
  }
}

@Composable
private fun MarkdownCodeBlock(language: String?, code: String, showCursor: Boolean) {
  Column(verticalArrangement = Arrangement.spacedBy(6.dp)) {
    Box(
      modifier =
        Modifier.fillMaxWidth()
          .heightIn(max = 420.dp)
          .verticalScroll(rememberScrollState())
    ) {
      CodeBlock(code = code, language = language, modifier = Modifier.fillMaxWidth())
    }
    if (showCursor) {
      StreamingCursor()
    }
  }
}

@Composable
private fun bodyStyle(color: Color): TextStyle =
  MaterialTheme.typography.bodyLarge.copy(
    color = color,
    lineHeight = 27.sp,
    letterSpacing = 0.1.sp,
  )

@Composable
private fun headingStyle(level: Int, color: Color): TextStyle {
  val base =
    when (level) {
      1 -> MaterialTheme.typography.titleLarge.copy(fontSize = 20.sp, lineHeight = 26.sp)
      2 -> MaterialTheme.typography.titleMedium
      3 -> MaterialTheme.typography.titleSmall
      else -> MaterialTheme.typography.labelLarge
    }
  return base.copy(color = color, fontWeight = FontWeight.SemiBold)
}

@Composable
private fun annotated(
  spans: List<InlineSpan>,
  color: Color,
  cursor: Boolean = false,
): AnnotatedString {
  val codeBackground = MaterialTheme.colorScheme.primary.copy(alpha = 0.08f)
  val codeColor = MaterialTheme.colorScheme.onSurface
  val linkColor = MaterialTheme.colorScheme.primary
  return buildAnnotatedString {
    appendSpans(spans, codeBackground, codeColor, linkColor)
    if (cursor) {
      withStyle(SpanStyle(color = MaterialTheme.colorScheme.primary)) { append("\u258D") }
    }
  }
}

private fun AnnotatedString.Builder.appendSpans(
  spans: List<InlineSpan>,
  codeBackground: Color,
  codeColor: Color,
  linkColor: Color,
) {
  for (span in spans) {
    when (span) {
      is InlineSpan.Plain -> append(span.text)
      is InlineSpan.Code ->
        withStyle(
          SpanStyle(
            fontFamily = FontFamily.Monospace,
            fontSize = 13.sp,
            background = codeBackground,
            color = codeColor,
          )
        ) {
          append(span.text)
        }
      is InlineSpan.Bold ->
        withStyle(SpanStyle(fontWeight = FontWeight.SemiBold)) {
          appendSpans(span.spans, codeBackground, codeColor, linkColor)
        }
      is InlineSpan.Italic ->
        withStyle(SpanStyle(fontStyle = FontStyle.Italic)) {
          appendSpans(span.spans, codeBackground, codeColor, linkColor)
        }
      is InlineSpan.Strikethrough ->
        withStyle(SpanStyle(textDecoration = TextDecoration.LineThrough)) {
          appendSpans(span.spans, codeBackground, codeColor, linkColor)
        }
      is InlineSpan.Link -> {
        val linkStyle =
          SpanStyle(color = linkColor, textDecoration = TextDecoration.Underline)
        withLink(
          LinkAnnotation.Url(
            url = span.url,
            styles = TextLinkStyles(style = linkStyle),
          )
        ) {
          appendSpans(span.spans, codeBackground, codeColor, linkColor)
        }
      }
    }
  }
}
