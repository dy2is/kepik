package dev.kepik.mobile.ui.session

import org.junit.Assert.assertEquals
import org.junit.Assert.assertTrue
import org.junit.Test

class MarkdownParserTest {

  @Test
  fun `fenced code with backticks keeps the body literal`() {
    val blocks =
      MarkdownParser.parse(
        """
        ```kotlin
        val tick = "`"
        val fence = "```"
        ```
        """
          .trimIndent()
      )

    assertEquals(1, blocks.size)
    val code = blocks.single() as MarkdownBlock.CodeFence
    assertEquals("kotlin", code.language)
    assertEquals("val tick = \"`\"\nval fence = \"```\"", code.code)
  }

  @Test
  fun `inline code wins over bold inside it`() {
    val blocks = MarkdownParser.parse("Use `**not bold**` and **bold `code`**.")
    val paragraph = blocks.single() as MarkdownBlock.Paragraph

    val code = paragraph.spans.filterIsInstance<InlineSpan.Code>().first()
    assertEquals("**not bold**", code.text)

    val bold = paragraph.spans.filterIsInstance<InlineSpan.Bold>().single()
    assertTrue(bold.spans.any { it is InlineSpan.Code && it.text == "code" })
  }

  @Test
  fun `unordered list becomes a list block`() {
    val blocks = MarkdownParser.parse("- one\n- two\n- three")

    val list = blocks.single() as MarkdownBlock.ListBlock
    assertEquals(false, list.ordered)
    assertEquals(3, list.items.size)
    assertEquals("one", (list.items[0].single() as InlineSpan.Plain).text)
  }

  @Test
  fun `ordered list keeps its start number`() {
    val blocks = MarkdownParser.parse("3. three\n4. four")

    val list = blocks.single() as MarkdownBlock.ListBlock
    assertEquals(true, list.ordered)
    assertEquals(3, list.startNumber)
    assertEquals(2, list.items.size)
  }

  @Test
  fun `link is parsed with its url`() {
    val blocks = MarkdownParser.parse("Read [the protocol](https://example.com/protocol) first.")
    val paragraph = blocks.single() as MarkdownBlock.Paragraph

    val link = paragraph.spans.filterIsInstance<InlineSpan.Link>().single()
    assertEquals("https://example.com/protocol", link.url)
    assertEquals("the protocol", (link.spans.single() as InlineSpan.Plain).text)
  }

  @Test
  fun `malformed fence does not crash and keeps the tail as code`() {
    val blocks = MarkdownParser.parse("```\nunclosed **code**\nstill code")

    val code = blocks.single() as MarkdownBlock.CodeFence
    assertEquals("unclosed **code**\nstill code", code.code)
  }

  @Test
  fun `heading levels are preserved`() {
    val blocks = MarkdownParser.parse("## Release notes")

    val heading = blocks.single() as MarkdownBlock.Heading
    assertEquals(2, heading.level)
    assertEquals("Release notes", (heading.spans.single() as InlineSpan.Plain).text)
  }

  @Test
  fun `snake case underscores are not italic`() {
    val blocks = MarkdownParser.parse("call `snake_case_name` here")

    val paragraph = blocks.single() as MarkdownBlock.Paragraph
    assertTrue(paragraph.spans.none { it is InlineSpan.Italic })
  }

  @Test
  fun `paragraph joins soft line breaks`() {
    val blocks = MarkdownParser.parse("first line\nsecond line")

    val paragraph = blocks.single() as MarkdownBlock.Paragraph
    assertEquals("first line second line", (paragraph.spans.single() as InlineSpan.Plain).text)
  }

  @Test
  fun `empty source is an empty block list`() {
    assertTrue(MarkdownParser.parse("").isEmpty())
    assertTrue(MarkdownParser.parse("   \n\n").isEmpty())
  }

  @Test
  fun `tilde fence is supported`() {
    val blocks = MarkdownParser.parse("~~~\ncode\n~~~")

    val code = blocks.single() as MarkdownBlock.CodeFence
    assertEquals("code", code.code)
  }

  @Test
  fun `unmatched emphasis stays literal`() {
    val blocks = MarkdownParser.parse("a ** b and * c")

    val paragraph = blocks.single() as MarkdownBlock.Paragraph
    assertTrue(paragraph.spans.none { it is InlineSpan.Bold || it is InlineSpan.Italic })
    val text = paragraph.spans.filterIsInstance<InlineSpan.Plain>().joinToString("") { it.text }
    assertEquals("a ** b and * c", text)
  }

  @Test
  fun `table becomes a structured table block`() {
    val blocks =
      MarkdownParser.parse(
        """
        | browser | outcome |
        |---|---|
        | without extension | 18.1 s |
        | with extension | never completes |
        """
          .trimIndent()
      )

    val table = blocks.single() as MarkdownBlock.Table
    assertEquals(2, table.headers.size)
    assertEquals(2, table.rows.size)
    assertEquals("browser", (table.headers[0].single() as InlineSpan.Plain).text)
    assertEquals("18.1 s", (table.rows[0][1].single() as InlineSpan.Plain).text)
  }

  @Test
  fun escapedPipesKeepTheNextCellAndTheLastCharacter() {
    val source = """| a\|b | time |
      |---|---|
      | a\|b | 2 s |
      c | d\|
      x\\| 3 s"""
    val table = MarkdownParser.parse(source).single() as MarkdownBlock.Table
    assertEquals(listOf(InlineSpan.Plain("a|b")), table.headers[0])
    assertEquals(listOf(InlineSpan.Plain("a|b")), table.rows[0][0])
    assertEquals(listOf(InlineSpan.Plain("2 s")), table.rows[0][1])
    assertEquals(listOf(InlineSpan.Plain("d|")), table.rows[1][1])
    assertEquals(listOf(InlineSpan.Plain("3 s")), table.rows[2][1])
  }

  @Test
  fun `system tokens are stripped into inline code`() {
    val blocks = MarkdownParser.parse("The stream emitted <system_token> here.")
    val paragraph = blocks.single() as MarkdownBlock.Paragraph

    val code = paragraph.spans.filterIsInstance<InlineSpan.Code>().single()
    assertEquals("system_token", code.text)
    val literal =
      paragraph.spans.filterIsInstance<InlineSpan.Plain>().joinToString("") { it.text }
    assertTrue(!literal.contains("<system_token>"))
  }

  @Test
  fun `control tokens inside inline code are stripped`() {
    val blocks = MarkdownParser.parse("`Bearer <system_token>`")
    val paragraph = blocks.single() as MarkdownBlock.Paragraph
    val code = paragraph.spans.filterIsInstance<InlineSpan.Code>().single()

    assertEquals("Bearer system_token", code.text)
    assertEquals("Bearer system_token", sanitizeControlTokens("Bearer <system_token>"))
  }

  @Test
  fun `a pipe paragraph without a separator stays literal`() {
    val blocks = MarkdownParser.parse("a | b\nnot a table")

    val paragraph = blocks.single() as MarkdownBlock.Paragraph
    val text = paragraph.spans.filterIsInstance<InlineSpan.Plain>().joinToString("") { it.text }
    assertTrue(text.contains("a | b"))
  }

  @Test
  fun `single asterisks are italic`() {
    val blocks = MarkdownParser.parse("an *emphasized* word")

    val paragraph = blocks.single() as MarkdownBlock.Paragraph
    val italic = paragraph.spans.filterIsInstance<InlineSpan.Italic>().single()
    assertEquals("emphasized", (italic.spans.single() as InlineSpan.Plain).text)
  }

  @Test
  fun `strikethrough is parsed as Strikethrough span`() {
    val blocks = MarkdownParser.parse("This is ~~deprecated~~ now.")
    val paragraph = blocks.single() as MarkdownBlock.Paragraph
    val strike = paragraph.spans.filterIsInstance<InlineSpan.Strikethrough>().single()
    assertEquals("deprecated", (strike.spans.single() as InlineSpan.Plain).text)
  }

  @Test
  fun `horizontal rules become HorizontalRule blocks`() {
    val blocks = MarkdownParser.parse("Above\n\n---\n\n***\n\nBelow")
    assertEquals(4, blocks.size)
    assertTrue(blocks[0] is MarkdownBlock.Paragraph)
    assertTrue(blocks[1] is MarkdownBlock.HorizontalRule)
    assertTrue(blocks[2] is MarkdownBlock.HorizontalRule)
    assertTrue(blocks[3] is MarkdownBlock.Paragraph)
  }

  @Test
  fun `blockquotes parse nested markdown blocks`() {
    val blocks = MarkdownParser.parse("> Quoted **text**\n> second line")
    val quote = blocks.single() as MarkdownBlock.Blockquote
    val inner = quote.blocks.single() as MarkdownBlock.Paragraph
    assertTrue(inner.spans.any { it is InlineSpan.Bold })
  }

  @Test
  fun `task list items and nested bullet indentation are preserved`() {
    val blocks =
      MarkdownParser.parse(
        """
        - [x] Finished item
        - [ ] Open item
          - Nested bullet
            - Deep bullet
        """
          .trimIndent()
      )

    val list = blocks.single() as MarkdownBlock.ListBlock
    assertEquals(4, list.items.size)
    assertEquals(listOf(true, false, null, null), list.taskStates)
    assertEquals(listOf(0, 0, 1, 2), list.indents)
    assertEquals("Finished item", (list.items[0].single() as InlineSpan.Plain).text)
    assertEquals("Open item", (list.items[1].single() as InlineSpan.Plain).text)
  }

  @Test
  fun `incremental parsing matches full parse during streaming`() {
    val chunks =
      listOf(
        "First paragraph.\n\n",
        "Second ",
        "~~para~~ with **bold**.\n\n```kotlin\nval x = 1\n",
        "val y = 2\n```\n\n> Quoted line",
      )
    var text = ""
    val parser = MarkdownParser.Streaming()
    for (chunk in chunks) {
      text += chunk
      assertEquals(MarkdownParser.parse(text), parser.update(text))
    }
  }
}
