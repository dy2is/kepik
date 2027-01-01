package dev.kepik.mobile.ui.session

import org.junit.Assert.assertEquals
import org.junit.Assert.assertSame
import org.junit.Assert.assertTrue
import org.junit.Test

class StreamingMarkdownTest {
  private val sample =
    """
    # Plan

    First **bold** and `code`.
    Same paragraph.

    - one
    - two

    ```kotlin
    val a = 1

    # not a heading
    ```
    > quoted

    | a | b |
    |---|---|
    | 1 | 2 |

    1. first
    2. second

       more about it

       ```rust
       let a = 1;

         let b = 2;
       ```
       - nested

       after the nested item
    3. ```sh
       ls
       ```

    After the list.

    ~~~
    open fence

    still inside
    """
      .trimIndent()

  @Test
  fun everyCutGivesTheSameBlocksAsAFullParse() {
    for (text in listOf(sample, sample.replace("\n", "\r\n"), sample.replace("\n", "\r"))) {
      val parser = MarkdownParser.Streaming()
      for (cut in 0..text.length) {
        val part = text.take(cut)
        assertEquals("cut $cut", MarkdownParser.parse(part), parser.update(part))
      }
    }
  }

  @Test
  fun mixedTextsGiveTheSameBlocksAsAFullParse() {
    val lines =
      listOf(
        "Plain **bold** words", "", "  ", "# Title", "- item", "2. second", "> quote", "> ```", "```", "```kotlin",
        "````", "~~~", "| a | b |", "|---|---|", "---", "*open", "`code", "    ```", "a\rb", "a\r```\rb",
        "1. first", "1. first", "  indented", "   indented", "   - nested", "- ```", "   ```", " ```", "\t- tab", "- a\r\r  b",
      )
    val random = java.util.Random(7)
    repeat(12_000) {
      val text = List(1 + random.nextInt(14)) { lines[random.nextInt(lines.size)] }.joinToString("\n")
      val parser = MarkdownParser.Streaming()
      var cut = 0
      while (cut < text.length) {
        cut = minOf(cut + 1 + random.nextInt(12), text.length)
        val part = text.take(cut)
        assertEquals(part, MarkdownParser.parse(part), parser.update(part))
      }
    }
  }

  @Test
  fun aReplacedTextStartsAgain() {
    val parser = MarkdownParser.Streaming()
    parser.update("```\ncode\n\nmore")
    assertEquals(MarkdownParser.parse("# New\n\ntext"), parser.update("# New\n\ntext"))
  }

  @Test
  fun oneDeltaOfALongTextReadsOnlyTheTail() {
    val paragraph = "word ".repeat(40).trim() + "\n\n"
    val long = paragraph.repeat(200_000 / paragraph.length + 1)
    val parser = MarkdownParser.Streaming()
    val before = parser.update(long + "tail")
    val read = parser.parsedChars
    val after = parser.update(long + "tail grows")
    assertTrue("read ${parser.parsedChars - read}", parser.parsedChars - read < 100)
    // Finished blocks keep their identity, so Compose skips them.
    assertSame(before.first(), after.first())
    assertSame(before[before.size - 2], after[after.size - 2])
  }

  /** Feeds [text] in small deltas. No delta may read more than two pieces. */
  private fun stream(text: String): List<MarkdownBlock> {
    val parser = MarkdownParser.Streaming()
    var blocks = emptyList<MarkdownBlock>()
    var cut = 0
    while (cut < text.length) {
      cut = minOf(cut + 97, text.length)
      val read = parser.parsedChars
      blocks = parser.update(text.take(cut))
      assertTrue("read at $cut", parser.parsedChars - read <= 2 * MarkdownParser.Streaming.PIECE)
    }
    return blocks
  }

  private fun plain(block: MarkdownBlock) = ((block as MarkdownBlock.Paragraph).spans.single() as InlineSpan.Plain).text

  @Test
  fun aLongTextWithoutBlankLinesIsReadInPieces() {
    val lines = List(4_000) { "Thought $it goes on without a blank line." }
    assertEquals(lines, stream(lines.joinToString("\n")).flatMap { plain(it).split(Regex("(?<=line\\.) ")) })
    val words = List(30_000) { "word" }.joinToString(" ")
    assertEquals(words, stream(words).joinToString(" ") { plain(it).trim() })
  }

  @Test
  fun aLongOpenCodeBlockIsReadInPieces() {
    val code = List(6_000) { "val line$it = \"**$it**\"" }.joinToString("\n")
    val blocks = stream("Before\n```kotlin\n$code\n```\nAfter")
    assertEquals("Before", plain(blocks.first()))
    assertEquals("After", plain(blocks.last()))
    val pieces = blocks.drop(1).dropLast(1).map { it as MarkdownBlock.CodeFence }
    assertTrue(pieces.size > 5 && pieces.all { it.language == "kotlin" })
    assertEquals(code, pieces.joinToString("\n") { it.code })
  }

  @Test
  fun aPieceNeverEndsInsideAMarkerOrATable() {
    fun filler(line: String) = line.repeat(MarkdownParser.Streaming.PIECE / line.length - 2)
    val bold = "**" + "bold words\n".repeat(20) + "end**"
    val spans = stream(filler("Plain words here.\n") + bold).flatMap { (it as MarkdownBlock.Paragraph).spans }
    assertEquals(1, spans.count { it is InlineSpan.Bold })
    assertTrue(spans.filterIsInstance<InlineSpan.Plain>().none { "*" in it.text })

    val table = "| a | b |\n|---|---|\n" + "| 1 | 2 |\n".repeat(20)
    val blocks = stream(filler("- One item here.\n") + table)
    assertEquals(20, (blocks.last() as MarkdownBlock.Table).rows.size)
    assertTrue(blocks.dropLast(1).all { it is MarkdownBlock.ListBlock })
  }
}
