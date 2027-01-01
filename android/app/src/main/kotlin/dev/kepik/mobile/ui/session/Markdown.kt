package dev.kepik.mobile.ui.session

import android.content.ClipData
import androidx.compose.foundation.Canvas
import androidx.compose.foundation.background
import androidx.compose.foundation.horizontalScroll
import androidx.compose.foundation.layout.Arrangement
import androidx.compose.foundation.layout.Box
import androidx.compose.foundation.layout.BoxWithConstraints
import androidx.compose.foundation.layout.Column
import androidx.compose.foundation.layout.Row
import androidx.compose.foundation.layout.Spacer
import androidx.compose.foundation.layout.absoluteOffset
import androidx.compose.foundation.layout.fillMaxWidth
import androidx.compose.foundation.layout.height
import androidx.compose.foundation.layout.heightIn
import androidx.compose.foundation.layout.padding
import androidx.compose.foundation.layout.size
import androidx.compose.foundation.layout.width
import androidx.compose.foundation.layout.widthIn
import androidx.compose.foundation.rememberScrollState
import androidx.compose.foundation.shape.RoundedCornerShape
import androidx.compose.foundation.text.selection.SelectionContainer
import androidx.compose.foundation.verticalScroll
import androidx.compose.material3.HorizontalDivider
import androidx.compose.material3.MaterialTheme
import androidx.compose.material3.Surface
import androidx.compose.material3.Text
import androidx.compose.runtime.Composable
import androidx.compose.runtime.CompositionLocalProvider
import androidx.compose.runtime.getValue
import androidx.compose.runtime.mutableStateOf
import androidx.compose.runtime.remember
import androidx.compose.runtime.rememberUpdatedState
import androidx.compose.ui.Alignment
import androidx.compose.ui.Modifier
import androidx.compose.ui.draw.drawBehind
import androidx.compose.ui.geometry.CornerRadius
import androidx.compose.ui.geometry.Rect
import androidx.compose.ui.geometry.Size
import androidx.compose.ui.graphics.Color
import androidx.compose.ui.graphics.Path
import androidx.compose.ui.graphics.StrokeCap
import androidx.compose.ui.graphics.StrokeJoin
import androidx.compose.ui.graphics.drawscope.Stroke
import androidx.compose.ui.platform.ClipEntry
import androidx.compose.ui.platform.Clipboard
import androidx.compose.ui.platform.LocalClipboard
import androidx.compose.ui.text.AnnotatedString
import androidx.compose.ui.text.LinkAnnotation
import androidx.compose.ui.text.SpanStyle
import androidx.compose.ui.text.TextLinkStyles
import androidx.compose.ui.text.TextStyle
import androidx.compose.ui.text.buildAnnotatedString
import androidx.compose.ui.text.font.FontFamily
import androidx.compose.ui.text.font.FontStyle
import androidx.compose.ui.text.font.FontWeight
import androidx.compose.ui.text.style.LineHeightStyle
import androidx.compose.ui.text.style.TextDecoration
import androidx.compose.ui.text.withLink
import androidx.compose.ui.text.withStyle
import androidx.compose.ui.unit.IntOffset
import androidx.compose.ui.unit.dp
import androidx.compose.ui.unit.em
import androidx.compose.ui.unit.sp
import dev.kepik.mobile.ui.components.CodeBlock
import dev.kepik.mobile.ui.components.StreamingCursor

/**
 * A deliberately small Markdown subset for assistant prose.
 *
 * Supported: fenced code blocks (backtick or tilde), inline code, bold, italic,
 * links, ATX headings, tables, quotes, and ordered/unordered lists whose items
 * may hold paragraphs, code and nested items. Anything else is rendered as
 * literal text. A malformed fence consumes the rest of the message
 * as code instead of crashing.
 *
 * This parser is pure Kotlin so it can be unit-tested on the JVM.
 */

sealed interface MarkdownBlock {
  data class Paragraph(val spans: List<InlineSpan>) : MarkdownBlock

  data class Heading(val level: Int, val spans: List<InlineSpan>) : MarkdownBlock

  data class CodeFence(val language: String?, val code: String) : MarkdownBlock

  /**
   * Nested items follow their parent in [items], one step deeper in [indents]. [marks] holds the
   * number or bullet to show; it is null for text that goes on with an item after its nested items.
   * [bodies] holds what an item has below its first paragraph.
   */
  data class ListBlock(
    val ordered: Boolean,
    val startNumber: Int,
    val items: List<List<InlineSpan>>,
    val taskStates: List<Boolean?>,
    val indents: List<Int>,
    val marks: List<String?>,
    val bodies: List<List<MarkdownBlock>>,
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
 * Model streams occasionally leak the control token `<system_token>`. Remove the
 * brackets wherever they survive (including inline code spans). Any other name in
 * brackets belongs to the reply: `Vec<u8>`, `<div>`, `List<string>`.
 */
private val controlTokenPattern = Regex("<(system_token)>")

private val lineBreakTag = Regex("<br ?/?> *", RegexOption.IGNORE_CASE)

internal fun sanitizeControlTokens(text: String): String =
  text.replace(controlTokenPattern, "\$1")

object MarkdownParser {
  private val orderedItem = Regex("""^([ \t]*)(\d{1,9})[.)]\s+(.*)$""")
  private val unorderedItem = Regex("""^([ \t]*)[-*+]\s+(.*)$""")
  private val taskItemPrefix = Regex("""^\[([ xX])\]\s+(.*)$""")
  private val heading = Regex("""^(#{1,6})\s+(.*)$""")
  private val horizontalRule = Regex("""^[ \t]{0,3}([-*_])(?:[ \t]*\1){2,}[ \t]*$""")
  private val blockquoteLine = Regex("""^[ \t]{0,3}> ?(.*)$""")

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
          if (cursor > index + 1) code.append('\n')
          code.append(withoutIndent(lines[cursor], fence.indent))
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

      if (isTableStart(lines, index)) {
        val headers = splitTableRow(line).map { InlineParser.parse(it) }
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

      if (itemOf(line) != null) {
        index = readList(lines, index, blocks)
        continue
      }

      // Paragraph: consecutive plain lines join with a soft space.
      val paragraph = StringBuilder()
      var cursor = index
      while (cursor < lines.size) {
        if (endsParagraph(lines, cursor)) break
        if (paragraph.isNotEmpty()) paragraph.append(' ')
        paragraph.append(lines[cursor].trim())
        cursor++
      }
      blocks += MarkdownBlock.Paragraph(InlineParser.parse(paragraph.toString()))
      index = cursor
    }

    return blocks
  }

  private fun endsParagraph(lines: List<String>, index: Int): Boolean {
    val line = lines[index]
    return line.isBlank() ||
      openingFence(line) != null ||
      heading.matches(line) ||
      blockquoteLine.matches(line) ||
      horizontalRule.matches(line) ||
      itemOf(line) != null ||
      isTableStart(lines, index)
  }

  /** The start of a list item: where its mark stands, its number unless it is a bullet, and where its text begins. */
  private class Item(val column: Int, val number: Int?, val textAt: Int)

  private fun itemOf(line: String): Item? {
    if (horizontalRule.matches(line)) return null
    val ordered = orderedItem.matchEntire(line)
    val match = ordered ?: unorderedItem.matchEntire(line) ?: return null
    return Item(
      column = columnOf(match.groupValues[1]),
      number = ordered?.groupValues?.get(2)?.toInt(),
      textAt = line.length - match.groupValues.last().length,
    )
  }

  private fun columnOf(line: String): Int {
    var column = 0
    for (char in line) {
      when (char) {
        ' ' -> column++
        '\t' -> column += 4 - column % 4
        else -> break
      }
    }
    return column
  }

  /** A step of a list that is still open: the column of its marks, the last number written there and the one shown. */
  private class Step(val column: Int, val written: Int?, val shown: Int?)

  /** An item with the lines that belong to it. */
  private class Entry(val indent: Int, val mark: String?) {
    val lines = mutableListOf<String>()
  }

  /**
   * Reads the list that starts at [start] and returns the line after it. A blank line does not end a
   * list: it goes on with the next item, and with text indented under an item.
   */
  private fun readList(lines: List<String>, start: Int, blocks: MutableList<MarkdownBlock>): Int {
    val ordered = itemOf(lines[start])?.number != null
    val entries = mutableListOf<Entry>()
    val open = mutableListOf<Step>()
    var end = start
    var index = start
    while (index < lines.size) {
      val line = lines[index]
      if (line.isBlank()) {
        index++
        continue
      }
      val afterBlank = index > end
      val item = itemOf(line)
      val column = columnOf(line)
      // Models indent by two, three or four columns. Two are enough to belong to the item above.
      val depth = open.indexOfLast { column >= it.column + 2 } + 1
      val entry: Entry
      if (item != null) {
        val previous = open.getOrNull(depth)
        if (depth == 0 && previous != null && ordered != (item.number != null)) break
        while (open.size > depth) open.removeAt(open.lastIndex)
        // Many models write "1." before every item: count on. Otherwise the reply's own numbers stand.
        val written = previous?.written
        val shown =
          if (item.number == null) null
          else if (written == null || item.number < written) item.number
          else (previous.shown ?: written) + maxOf(1, item.number - written)
        open += Step(column, item.number, shown)
        entry = Entry(depth, shown?.let { "$it." } ?: "\u2022")
        entries += entry
      } else if (afterBlank) {
        if (depth == 0) break
        if (depth < open.size) {
          while (open.size > depth) open.removeAt(open.lastIndex)
          entries += Entry(depth - 1, mark = null)
        }
        entry = entries.last()
      } else {
        if (column <= open.first().column) break
        entry = entries.last()
      }
      if (afterBlank) entry.lines += ""
      val fence = fenceIn(line)
      // The column of a fence tells how far its code is indented.
      entry.lines +=
        when {
          fence != null -> " ".repeat(fence.indent) + line.substring(item?.textAt ?: 0).trimStart()
          item != null -> line.substring(item.textAt).trim()
          else -> line.trimStart()
        }
      index++
      if (fence != null) {
        var inside = true
        while (inside && index < lines.size) {
          inside = !isClosingFence(lines[index], fence.marker, fence.length)
          entry.lines += lines[index++]
        }
      }
      end = index
    }

    val taskStates = mutableListOf<Boolean?>()
    val texts = mutableListOf<List<InlineSpan>>()
    val bodies = mutableListOf<List<MarkdownBlock>>()
    for (entry in entries) {
      val own = entry.lines.dropWhile { it.isEmpty() }.toMutableList()
      val task = if (entry.mark == null || own.isEmpty()) null else taskItemPrefix.matchEntire(own[0])
      if (task != null) own[0] = task.groupValues[2].trim()
      taskStates += task?.let { it.groupValues[1].equals("x", ignoreCase = true) }
      var head = if (entry.mark == null || own.isEmpty() || openingFence(own[0]) != null) 0 else 1
      if (head == 1) while (head < own.size && !endsParagraph(own, head)) head++
      texts += InlineParser.parse(own.take(head).joinToString(" ") { it.trim() })
      bodies += parse(own.drop(head).joinToString("\n"))
    }
    blocks +=
      MarkdownBlock.ListBlock(
        ordered = ordered,
        startNumber = itemOf(lines[start])?.number ?: 1,
        items = texts,
        taskStates = taskStates,
        indents = entries.map { it.indent.coerceAtMost(6) },
        marks = entries.map { it.mark },
        bodies = bodies,
      )
    return end
  }

  private data class Fence(val indent: Int, val marker: Char, val length: Int, val language: String?) {
    val opener: String
      get() = " ".repeat(indent) + marker.toString().repeat(length) + language.orEmpty() + "\n"
  }

  /**
   * Follows a text that grows at its end. Blocks end at a blank line or at a fence, and a list at the
   * first line after a blank one that is not part of it, so the blocks before the last one are kept. A block longer than [PIECE] is kept in pieces: use [parse]
   * once the text is complete.
   */
  class Streaming {
    private var text = ""
    private var settled: List<MarkdownBlock> = emptyList()
    private var settledEnd = 0
    private var scanned = 0
    private var fence: Fence? = null
    /** The last block may be a list, which goes on after a blank line. */
    private var list = false
    private var afterBlank = false
    /** The fence line to put back before the tail when a code block was cut. */
    private var opener = ""

    /** Characters read by the parser so far. */
    internal var parsedChars = 0L
      private set

    fun update(next: String): List<MarkdownBlock> {
      if (!next.startsWith(text)) {
        settled = emptyList()
        settledEnd = 0
        scanned = 0
        fence = null
        list = false
        afterBlank = false
        opener = ""
      }
      text = next
      follow()
      while (text.length - settledEnd > PIECE) {
        val end = cut()
        if (end <= settledEnd) break
        settle(end, fence?.opener.orEmpty())
      }
      return settled + read(text.length)
    }

    private fun follow() {
      while (true) {
        val newline = text.indexOf('\n', scanned)
        if (newline < 0) break
        val start = scanned
        val line = text.substring(start, newline)
        scanned = newline + 1
        val open = fence
        // A lone carriage return also separates lines.
        val parts = line.trimEnd('\r').split('\r')
        parts.forEach { part ->
          val current = fence
          if (current == null) {
            if (itemOf(part) != null) list = true
            fence = fenceIn(part)
          } else if (isClosingFence(part, current.marker, current.length)) fence = null
        }
        val inList = list && (line.isBlank() || columnOf(line) > 0 || itemOf(parts[0]) != null)
        when {
          parts.size > 1 -> Unit
          open != null -> if (fence == null && !list) settle(scanned)
          inList -> Unit
          line.isBlank() -> settle(scanned)
          // This line is not part of the list before it.
          fence != null || (list && afterBlank) -> {
            settle(start)
            list = false
          }
        }
        afterBlank = open == null && line.isBlank()
      }
    }

    private fun settle(end: Int, next: String = "") {
      if (end <= settledEnd) return
      // The line break before the next piece of code belongs to neither piece.
      val last = if (next.isNotEmpty() && text[end - 1] == '\n') end - 1 else end
      settled = settled + read(last)
      settledEnd = end
      opener = next
    }

    private fun read(end: Int): List<MarkdownBlock> {
      if (end == settledEnd) return emptyList()
      parsedChars += end - settledEnd
      val part = text.substring(settledEnd, end)
      if (opener.isEmpty()) return parse(part)
      return parse(opener + part).filterNot { it is MarkdownBlock.CodeFence && it.code.isEmpty() }
    }

    /** Where to cut the open block, or [settledEnd] to wait for more text. */
    private fun cut(): Int {
      val limit = minOf(text.length, settledEnd + 2 * PIECE)
      val tail = text.substring(settledEnd, limit)
      val safe = if (fence != null) tail.lastIndexOf('\n') + 1 else safeCut(tail)
      val forced = tail.length == 2 * PIECE
      val at =
        when {
          safe >= PIECE / 2 -> safe
          !forced -> 0
          tail.lastIndexOf('\n') > 0 -> tail.lastIndexOf('\n') + 1
          tail.last().isHighSurrogate() -> tail.length - 1
          else -> tail.length
        }
      return settledEnd + at
    }

    /** The last end of a line outside inline markers and tables, else the last space before a word. */
    private fun safeCut(tail: String): Int {
      var line = 0
      var word = 0
      var table = false
      var marker = ""
      var at = 0
      while (at < tail.length) {
        val char = tail[at]
        val before = tail.getOrNull(at - 1)
        var end = at + 1
        if (char in "`*_~") while (tail.getOrNull(end) == char) end++
        val after = tail.getOrNull(end)
        val run = tail.substring(at, end)
        when {
          char == '\n' -> {
            if (marker.isEmpty() && !table) line = end
            table = false
          }
          char == '|' -> table = true
          char == ' ' -> if (marker.isEmpty() && !table && after?.isLetter() == true) word = end
          marker == "[" && char == ']' -> marker = if (after == '(') "(" else ""
          marker == "(" && char == ')' -> marker = ""
          marker == run && char in "`*_~" -> marker = ""
          marker.isNotEmpty() -> Unit
          char == '[' || char == '`' -> marker = run
          char == '_' && before?.isLetterOrDigit() == true -> Unit
          char in "*_" || run.startsWith("~~") -> if (after?.isWhitespace() == false) marker = run
        }
        at = end
      }
      return if (line >= PIECE / 2) line else word
    }

    internal companion object {
      const val PIECE = 8 * 1024
    }
  }

  /** The fence that [line] opens, also right after the mark of a list item. */
  private fun fenceIn(line: String): Fence? {
    val item = itemOf(line) ?: return openingFence(line)
    return openingFence(" ".repeat(item.textAt) + line.substring(item.textAt))
  }

  private fun openingFence(line: String): Fence? {
    val trimmed = line.trimStart()
    val marker = trimmed.firstOrNull() ?: return null
    if (marker != '`' && marker != '~') return null
    val length = trimmed.takeWhile { it == marker }.length
    if (length < 3) return null
    val info = trimmed.substring(length).trim()
    // A backtick fence's info string may not contain a backtick.
    if (marker == '`' && info.contains('`')) return null
    val language = info.substringBefore(' ').substringBefore('\t').ifBlank { null }
    return Fence(columnOf(line), marker, length, language)
  }

  /** Code under an indented fence is indented as much as the fence. That part is not code. */
  private fun withoutIndent(line: String, indent: Int): String {
    var column = 0
    var at = 0
    while (at < line.length && column < indent) {
      when (line[at]) {
        ' ' -> column++
        '\t' -> column += 4 - column % 4
        else -> break
      }
      at++
    }
    return " ".repeat((column - indent).coerceAtLeast(0)) + line.substring(at)
  }

  private fun isClosingFence(line: String, marker: Char, minimum: Int): Boolean {
    val trimmed = line.trim()
    if (trimmed.length < minimum) return false
    if (trimmed.first() != marker) return false
    return trimmed.all { it == marker }
  }

  private fun splitTableRow(line: String): List<String> {
    if (!line.contains('|')) return emptyList()
    val cells = mutableListOf<String>()
    val cell = StringBuilder()
    var escaped = false
    for (char in line.trim().removePrefix("|")) {
      if (char == '|' && !escaped) {
        cells += cell.toString().trim()
        cell.clear()
      } else {
        if (char == '|') cell.deleteCharAt(cell.lastIndex)
        cell.append(char)
      }
      escaped = char == '\\' && !escaped
    }
    if (cell.isNotEmpty()) cells += cell.toString().trim()
    return cells
  }

  private fun isTableStart(lines: List<String>, index: Int): Boolean =
    splitTableRow(lines[index]).size >= 2 && index + 1 < lines.size && isTableSeparator(lines[index + 1])

  private fun isTableSeparator(line: String): Boolean {
    val cells = splitTableRow(line)
    if (cells.isEmpty()) return false
    return cells.all { cell -> cell.matches(Regex(""":?-+:?""")) }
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
          val token = controlTokenPattern.matchAt(source, index)
          val lineBreak = lineBreakTag.matchAt(source, index)
          if (lineBreak != null) {
            plain.append('\n')
            index = lineBreak.range.last + 1
          } else if (token == null) {
            plain.append(character)
            index++
          } else {
            flushPlain()
            spans += InlineSpan.Code(token.groupValues[1])
            index = token.range.last + 1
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

/** A heading, or the short bold line that many models write instead of one. */
private fun isTitle(block: MarkdownBlock): Boolean =
  when (block) {
    is MarkdownBlock.Heading -> true
    is MarkdownBlock.Paragraph ->
      block.spans.singleOrNull() is InlineSpan.Bold && plainText(block.spans).length <= 80
    else -> false
  }

/** Space in dp above [block]. A bold line only counts as a title once it is [followed]. Ideas stand further apart than lines, and a title belongs to what follows it. */
internal fun blockGap(previous: MarkdownBlock?, block: MarkdownBlock, compact: Boolean, followed: Boolean): Int =
  when {
    previous == null -> 0
    block is MarkdownBlock.Heading || (followed && isTitle(block)) -> if (compact) 14 else 22
    isTitle(previous) -> if (compact) 4 else 6
    compact -> 8
    // A list belongs to the sentence that introduces it.
    previous is MarkdownBlock.Paragraph && block is MarkdownBlock.ListBlock -> 8
    else -> 14
  }

/**
 * Column widths in dp for a table drawn in [room]. A short column stays narrow and leaves the room to the one with
 * sentences. Each entry of [lengths] is the longest cell and the longest word of a column, in characters.
 */
internal fun columnWidths(lengths: List<Pair<Int, Int>>, room: Float): List<Float> {
  // A word may be made of wide letters. A sentence averages out.
  val least = lengths.map { (it.second * 9.2f + 26f).coerceIn(56f, 180f) }
  val wanted = lengths.mapIndexed { i, it -> (it.first * 7.6f + 24f).coerceIn(least[i], 320f) }
  val share = ((room - least.sum()) / (wanted.sum() - least.sum()).coerceAtLeast(1f)).coerceIn(0f, 1f)
  val grow = (room / wanted.sum().coerceAtLeast(1f)).coerceAtLeast(1f)
  return least.indices.map { (least[it] + (wanted[it] - least[it]) * share) * grow }
}

/** [compact] is the quieter size used for reasoning. */
@Composable
fun MarkdownText(
  blocks: List<MarkdownBlock>,
  modifier: Modifier = Modifier,
  color: Color = MaterialTheme.colorScheme.onSurface,
  streamingCursor: Boolean = false,
  compact: Boolean = false,
) {
  Column(modifier = modifier) {
    blocks.forEachIndexed { index, block ->
      val gap = blockGap(blocks.getOrNull(index - 1), block, compact, index < blocks.lastIndex)
      if (gap > 0) Spacer(Modifier.height(gap.dp))
      MarkdownBlockView(block, color, streamingCursor && index == blocks.lastIndex, compact)
    }
  }
}

// Its own function, so blocks that did not change are skipped while text streams.
@Composable
private fun MarkdownBlockView(block: MarkdownBlock, color: Color, cursor: Boolean, compact: Boolean) {
  when (block) {
    is MarkdownBlock.CodeFence -> MarkdownCodeBlock(block.language, block.code, showCursor = cursor)
    is MarkdownBlock.Heading ->
      MarkdownLine(
        text = annotated(block.spans, color),
        cursor = cursor,
        style = headingStyle(block.level, color, compact),
      )
    is MarkdownBlock.ListBlock -> MarkdownList(block, color, cursor, compact)
    is MarkdownBlock.Table -> MarkdownTable(block, color)
    is MarkdownBlock.Blockquote -> MarkdownBlockquote(block, color, cursor, compact)
    MarkdownBlock.HorizontalRule ->
      HorizontalDivider(
        modifier = Modifier.padding(vertical = 4.dp),
        color = MaterialTheme.colorScheme.outlineVariant.copy(alpha = 0.6f),
      )
    is MarkdownBlock.Paragraph ->
      MarkdownLine(annotated(block.spans, color), bodyStyle(color, compact), cursor)
  }
}

@Composable
private fun MarkdownBlockquote(
  block: MarkdownBlock.Blockquote,
  color: Color,
  streamingCursor: Boolean,
  compact: Boolean,
) {
  val rail = MaterialTheme.colorScheme.primary.copy(alpha = 0.6f)
  Surface(
    shape = RoundedCornerShape(topEnd = 10.dp, bottomEnd = 10.dp, topStart = 4.dp, bottomStart = 4.dp),
    color = MaterialTheme.colorScheme.surfaceContainerLow,
    modifier = Modifier.fillMaxWidth(),
  ) {
    MarkdownText(
      blocks = block.blocks,
      color = color.copy(alpha = 0.88f),
      streamingCursor = streamingCursor,
      compact = compact,
      // Drawn, not laid out: a table inside the quote cannot answer intrinsic height queries.
      modifier =
        Modifier.fillMaxWidth()
          .drawBehind { drawRect(rail, size = Size(3.dp.toPx(), size.height)) }
          .padding(start = 15.dp, end = 12.dp, top = 8.dp, bottom = 8.dp),
    )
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
      val lengths =
        remember(block) {
          block.headers.indices.map { column ->
            val cells = (listOf(block.headers) + block.rows).mapNotNull { it.getOrNull(column)?.let(::plainText) }
            val words = cells.flatMap { it.split(' ', '\n') }
            (cells.flatMap { it.split('\n') }.maxOfOrNull { it.length } ?: 0) to (words.maxOfOrNull { it.length } ?: 0)
          }
        }
      val widths = columnWidths(lengths, maxWidth.value)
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
          block.headers.forEachIndexed { column, cell ->
            Text(
              text = annotated(cell, color),
              style = MaterialTheme.typography.labelLarge,
              color = color,
              modifier = Modifier.width(widths[column].dp).padding(horizontal = 12.dp),
            )
          }
        }
        HorizontalDivider(color = MaterialTheme.colorScheme.outlineVariant.copy(alpha = 0.5f))
        block.rows.forEach { row ->
          Row(modifier = Modifier.padding(vertical = 9.dp)) {
            row.take(widths.size).forEachIndexed { column, cell ->
              Text(
                text = annotated(cell, color),
                style = MaterialTheme.typography.bodyMedium,
                color = color,
                modifier = Modifier.width(widths[column].dp).padding(horizontal = 12.dp),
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

@Composable
private fun MarkdownList(block: MarkdownBlock.ListBlock, color: Color, cursor: Boolean, compact: Boolean) {
  Column {
    block.items.forEachIndexed { index, spans ->
      val indent = block.indents[index]
      val taskState = block.taskStates[index]
      val mark = block.marks[index]
      // Text without a mark stands under the item it goes on with.
      val above = (index downTo 0).firstNotNullOfOrNull { at -> block.marks[at].takeIf { block.indents[at] == indent } }
      val body = block.bodies[index]
      val last = index == block.items.lastIndex
      if (index > 0) {
        // An item with several paragraphs needs more air around it than between them.
        val long = body.isNotEmpty() || block.bodies[index - 1].isNotEmpty()
        Spacer(Modifier.height((if (compact) (if (long) 8 else 4) else (if (long) 14 else 6)).dp))
      }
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
            text = mark.orEmpty(),
            style = bodyStyle(color, compact),
            modifier = Modifier.widthIn(min = if (above != "\u2022") 28.dp else 18.dp),
            color = MaterialTheme.colorScheme.onSurfaceVariant,
            softWrap = false,
          )
        }
        Column(modifier = Modifier.weight(1f)) {
          if (spans.isNotEmpty() || body.isEmpty()) {
            MarkdownLine(
              text = annotated(spans, color),
              cursor = cursor && last && body.isEmpty(),
              style = bodyStyle(color, compact),
            )
          }
          body.forEachIndexed { at, part ->
            if (at > 0 || spans.isNotEmpty()) Spacer(Modifier.height(if (compact) 6.dp else 8.dp))
            MarkdownBlockView(part, color, cursor && last && at == body.lastIndex, compact)
          }
        }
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

/** Without it the first and last lines are cut to the glyphs, and the gaps between blocks look smaller than set. */
private val FullLines = LineHeightStyle(LineHeightStyle.Alignment.Center, LineHeightStyle.Trim.None)

@Composable
private fun bodyStyle(color: Color, compact: Boolean): TextStyle =
  if (compact) {
    MaterialTheme.typography.bodyMedium.copy(color = color, lineHeight = 22.sp, lineHeightStyle = FullLines)
  } else {
    MaterialTheme.typography.bodyLarge.copy(
      color = color,
      lineHeight = 27.sp,
      letterSpacing = 0.1.sp,
      lineHeightStyle = FullLines,
    )
  }

@Composable
private fun headingStyle(level: Int, color: Color, compact: Boolean): TextStyle {
  val (size, line) = headingSize(level, compact)
  return MaterialTheme.typography.titleMedium.copy(
    color = color,
    fontSize = size.sp,
    lineHeight = line.sp,
    lineHeightStyle = FullLines,
    fontWeight = FontWeight.SemiBold,
  )
}

/** Font size and line height in sp. A title is never smaller than the text below it (16, or 14 when [compact]). */
internal fun headingSize(level: Int, compact: Boolean): Pair<Int, Int> =
  when {
    compact -> 14 to 22
    level == 1 -> 22 to 28
    level == 2 -> 20 to 26
    level == 3 -> 18 to 25
    else -> 16 to 24
  }

private val SpaceByMark = Regex("(?<=^|[\\p{L}\\p{N})»\"'’”…]) (?=[:;!?%€»](?![\\p{L}\\p{N}]))|(?<=«) ")

/**
 * French puts a space before `:` or `%` and inside `« »`. Make it one that cannot break, so that a line never starts
 * with a lone mark.
 */
internal fun keepMarks(text: String): String = SpaceByMark.replace(text, "\u00a0")

/** With [shown], as it is drawn: see [keepMarks]. */
private fun plainText(spans: List<InlineSpan>, shown: Boolean = false): String =
  spans.joinToString("") { span ->
    when (span) {
      is InlineSpan.Plain -> if (shown) keepMarks(span.text) else span.text
      is InlineSpan.Code -> span.text
      is InlineSpan.Bold -> plainText(span.spans, shown)
      is InlineSpan.Italic -> plainText(span.spans, shown)
      is InlineSpan.Strikethrough -> plainText(span.spans, shown)
      is InlineSpan.Link -> plainText(span.spans, shown)
    }
  }

/** A text on the screen, the same text as the reply has it (character by character), and what stands before it in a copy. */
internal class CopyPart(val shown: String, val text: String, val before: String)

/** The texts of [blocks] in the order in which they are drawn. */
internal fun copyParts(blocks: List<MarkdownBlock>, first: String = ""): List<CopyPart> = buildList {
  fun spans(spans: List<InlineSpan>, before: String) =
    add(CopyPart(plainText(spans, shown = true), plainText(spans), before))
  fun mark(text: String, before: String) = add(CopyPart(text, text, before))
  blocks.forEachIndexed { index, block ->
    val before = if (index == 0) first else "\n\n"
    when (block) {
      is MarkdownBlock.Paragraph -> spans(block.spans, before)
      is MarkdownBlock.Heading -> spans(block.spans, before)
      is MarkdownBlock.CodeFence -> mark(block.code, before)
      is MarkdownBlock.Blockquote -> addAll(copyParts(block.blocks, before))
      MarkdownBlock.HorizontalRule -> Unit
      is MarkdownBlock.Table ->
        (listOf(block.headers) + block.rows).forEachIndexed { row, cells ->
          cells.forEachIndexed { column, cell ->
            spans(cell, if (column > 0) "\t" else if (row > 0) "\n" else before)
          }
        }
      is MarkdownBlock.ListBlock ->
        block.items.forEachIndexed { at, item ->
          val line = (if (at > 0) "\n" else before) + "  ".repeat(block.indents[at])
          val mark = block.marks[at].takeIf { block.taskStates[at] == null }
          if (mark != null) mark(mark, line)
          val next = if (mark != null) " " else line
          val body = block.bodies[at]
          if (item.isNotEmpty() || body.isEmpty()) {
            spans(item, next)
            addAll(copyParts(body, "\n"))
          } else {
            addAll(copyParts(body, next))
          }
        }
    }
  }
}

/**
 * Compose puts every text of a selection on its own line, a list mark too, and the spaces changed by [keepMarks] would
 * end up in the copy. Gives back what the reply says for the part that was [selected].
 */
internal fun copiedText(parts: List<CopyPart>, selected: String): String {
  parts.forEach { part ->
    val at = part.shown.indexOf(selected)
    if (at >= 0) return part.text.substring(at, at + selected.length)
  }
  // Look for the characters without the line breaks, and remember where each one came from.
  val shown = StringBuilder()
  val places = ArrayList<Pair<Int, Int>>()
  parts.forEachIndexed { index, part ->
    part.shown.forEachIndexed { at, char ->
      if (char != '\n') {
        shown.append(char)
        places += index to at
      }
    }
  }
  val wanted = selected.replace("\n", "")
  val start = if (wanted.isEmpty()) -1 else shown.indexOf(wanted)
  if (start < 0) return selected
  val (first, from) = places[start]
  val (last, to) = places[start + wanted.length - 1]
  return buildString {
    for (index in first..last) {
      val part = parts[index]
      if (index > first) append(part.before)
      append(part.text, if (index == first) from else 0, if (index == last) to + 1 else part.text.length)
    }
  }
}

/** [source] without its Markdown marks. */
internal fun markdownPlainText(source: String): String =
  copyParts(MarkdownParser.parse(source)).joinToString("") { it.before + it.text }

/** Text of [blocks] that the user can select. A copy holds exactly what the reply says. */
@Composable
internal fun SelectableMarkdown(blocks: List<MarkdownBlock>, content: @Composable () -> Unit) {
  val clipboard = LocalClipboard.current
  val latest by rememberUpdatedState(blocks)
  val exact =
    remember(clipboard) {
      object : Clipboard by clipboard {
        override suspend fun setClipEntry(clipEntry: ClipEntry?) {
          val selected = clipEntry?.clipData?.takeIf { it.itemCount == 1 }?.getItemAt(0)?.text
          clipboard.setClipEntry(
            if (selected == null) clipEntry
            else ClipEntry(ClipData.newPlainText("Kepik", copiedText(copyParts(latest), selected.toString()))),
          )
        }
      }
    }
  CompositionLocalProvider(LocalClipboard provides exact) {
    SelectionContainer {
      // The copy buttons inside keep the plain clipboard.
      CompositionLocalProvider(LocalClipboard provides clipboard, content = content)
    }
  }
}

/** The caret follows the last line without entering the text read by TalkBack or copied by the user. */
@Composable
private fun MarkdownLine(
  text: AnnotatedString,
  style: TextStyle,
  cursor: Boolean,
  modifier: Modifier = Modifier,
) {
  if (!cursor) {
    Text(text = text, style = style, modifier = modifier)
    return
  }
  val caret = remember { mutableStateOf(Rect.Zero) }
  Box(modifier) {
    Text(
      text = text,
      style = style,
      modifier = Modifier.padding(end = 3.dp),
      onTextLayout = { caret.value = it.getCursorRect(it.layoutInput.text.length) },
    )
    StreamingCursor(
      Modifier.absoluteOffset {
        val rect = caret.value
        IntOffset(rect.left.toInt().coerceAtLeast(0), (rect.center.y - 8.dp.toPx()).toInt().coerceAtLeast(0))
      },
    )
  }
}

@Composable
private fun annotated(
  spans: List<InlineSpan>,
  color: Color,
): AnnotatedString {
  val codeBackground = MaterialTheme.colorScheme.primary.copy(alpha = 0.08f)
  val codeColor = MaterialTheme.colorScheme.onSurface
  val linkColor = MaterialTheme.colorScheme.primary
  return buildAnnotatedString {
    appendSpans(spans, codeBackground, codeColor, linkColor)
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
      is InlineSpan.Plain -> append(keepMarks(span.text))
      is InlineSpan.Code ->
        withStyle(
          SpanStyle(
            fontFamily = FontFamily.Monospace,
            fontSize = 0.9.em,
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
