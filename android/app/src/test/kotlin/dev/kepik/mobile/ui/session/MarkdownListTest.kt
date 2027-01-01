package dev.kepik.mobile.ui.session

import org.junit.Assert.assertEquals
import org.junit.Test

class MarkdownListTest {
  private fun list(source: String) = MarkdownParser.parse(source).single() as MarkdownBlock.ListBlock

  private fun text(spans: List<InlineSpan>) =
    spans.joinToString("") { (it as? InlineSpan.Plain)?.text ?: (it as InlineSpan.Code).text }

  private fun rows(list: MarkdownBlock.ListBlock) =
    list.items.indices.map { "${list.indents[it]} ${list.marks[it]} ${text(list.items[it])}" }

  private fun body(list: MarkdownBlock.ListBlock, item: Int) =
    list.bodies[item].map {
      when (it) {
        is MarkdownBlock.Paragraph -> text(it.spans)
        is MarkdownBlock.CodeFence -> "${it.language}: ${it.code}"
        else -> it.toString()
      }
    }

  @Test
  fun aNumberedListKeepsItsNumbersAroundNestedItems() {
    val source = "1. One\n   - a\n   - b\n     1. deep\n2. Two\n   1. x\n   2. y\n3. Three"
    assertEquals(
      listOf("0 1. One", "1 \u2022 a", "1 \u2022 b", "2 1. deep", "0 2. Two", "1 1. x", "1 2. y", "0 3. Three"),
      rows(list(source)),
    )
  }

  @Test
  fun textAndCodeUnderAStepBelongToThatStep() {
    val source =
      """
      1. Write the point.

         It is optional.

      2. Send the last turns.

          ```rust
          let recent = tail(20)?;

              send(recent);
          ```

      3. Show a line.
         It goes away.
      """
        .trimIndent()
    val list = list(source)
    assertEquals(
      listOf("0 1. Write the point.", "0 2. Send the last turns.", "0 3. Show a line. It goes away."),
      rows(list),
    )
    assertEquals(listOf("It is optional."), body(list, 0))
    assertEquals(listOf("rust: let recent = tail(20)?;\n\n    send(recent);"), body(list, 1))
    assertEquals(emptyList<String>(), body(list, 2))
  }

  @Test
  fun aFenceRightAfterTheMarkEndsWithItsStep() {
    val list = list("1. ```sh\n   ls\n   ```\n2. Next")
    assertEquals(listOf("0 1. ", "0 2. Next"), rows(list))
    assertEquals(listOf("sh: ls"), body(list, 0))
  }

  @Test
  fun textAfterNestedItemsReturnsToTheStep() {
    val list = list("1. One\n   - a\n\n   Then this.\n2. Two")
    assertEquals(listOf("0 1. One", "1 \u2022 a", "0 null ", "0 2. Two"), rows(list))
    assertEquals(listOf("Then this."), body(list, 2))
  }

  @Test
  fun theNumbersOfTheReplyStandAndRepeatedOnesCountOn() {
    fun marks(source: String) = list(source).marks
    assertEquals(listOf("1.", "2.", "3."), marks("1. a\n1. b\n1. c"))
    assertEquals(listOf("1.", "2.", "4."), marks("1. a\n2. b\n\n4. c"))
    assertEquals(listOf("3.", "2.", "1."), marks("3. a\n2. b\n1. c"))
  }

  @Test
  fun aListEndsWhereTheTextLeavesIt() {
    assertEquals(2, MarkdownParser.parse("- a\n- b\n\nAfter").size)
    assertEquals(2, MarkdownParser.parse("- a\n- b\nAfter").size)
    assertEquals(2, MarkdownParser.parse("- a\n\n1. b").size)
    // Code that is not indented ends the list. The next step still has its own number.
    val blocks = MarkdownParser.parse("1. a\n```\ncode\n```\n2. b")
    assertEquals(listOf("2."), (blocks[2] as MarkdownBlock.ListBlock).marks)
  }

  @Test
  fun aShortSeparatorAndALineAboveStillMakeATable() {
    for (separator in listOf("|--|--|", "|-|:-:|", "--|--")) {
      val (above, table) = MarkdownParser.parse("The times:\n| a | b |\n$separator\n| 1 | 2 |")
      assertEquals("The times:", text((above as MarkdownBlock.Paragraph).spans))
      assertEquals(1, (table as MarkdownBlock.Table).rows.size)
    }
  }

  @Test
  fun namesInAngleBracketsAreNotChanged() {
    for (source in listOf("Vec<u8>", "a List<string> and <div>", "Option<my_type>")) {
      assertEquals(listOf(InlineSpan.Plain(source)), InlineParser.parse(source))
      assertEquals(listOf(InlineSpan.Code(source)), InlineParser.parse("`$source`"))
    }
    assertEquals(listOf(InlineSpan.Plain("one\ntwo\nthree")), InlineParser.parse("one<br>two<br /> three"))
  }
}
