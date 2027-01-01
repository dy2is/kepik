package dev.kepik.mobile.ui.session

import androidx.compose.foundation.layout.width
import androidx.compose.ui.Modifier
import androidx.compose.ui.test.getUnclippedBoundsInRoot
import androidx.compose.ui.test.junit4.v2.createComposeRule
import androidx.compose.ui.test.onNodeWithText
import androidx.compose.ui.unit.dp
import dev.kepik.mobile.ui.theme.KepikTheme
import org.junit.Assert.assertEquals
import org.junit.Assert.assertTrue
import org.junit.Rule
import org.junit.Test
import org.junit.runner.RunWith
import org.robolectric.RobolectricTestRunner
import org.robolectric.annotation.Config
import org.robolectric.annotation.GraphicsMode

@RunWith(RobolectricTestRunner::class)
@GraphicsMode(GraphicsMode.Mode.NATIVE)
@Config(sdk = [35], qualifiers = "w412dp-h915dp-xhdpi")
class MarkdownLayoutTest {
  @get:Rule val compose = createComposeRule()

  @Test
  fun aFrenchMarkStaysWithItsWord() {
    assertEquals(
      "Gain\u00a0: 80\u00a0% «\u00a0oui\u00a0»\u00a0! Vraiment\u00a0?",
      keepMarks("Gain : 80 % « oui » ! Vraiment ?"),
    )
    assertEquals("\u00a0: les photos", keepMarks(" : les photos"))
    for (same in listOf("Gain: 80%", "see :smile: here", "[ ! -f x ]", "a  b", "")) assertEquals(same, keepMarks(same))
  }

  @Test
  fun wrappedListItemsKeepTheGapBelowTheLastFullLine() {
    val first = "Start with a description that takes more than one line."
    val second = "Then check the result on a narrow phone."
    val blocks = MarkdownParser.parse("- $first\n- $second")
    compose.setContent { KepikTheme { MarkdownText(blocks, Modifier.width(190.dp)) } }
    val above = compose.onNodeWithText(first).getUnclippedBoundsInRoot()
    val below = compose.onNodeWithText(second).getUnclippedBoundsInRoot()
    for (bounds in listOf(above, below)) assertTrue((bounds.bottom - bounds.top).value >= 53f)
    assertEquals(6f, (below.top - above.bottom).value, 1f)
  }

  @Test
  fun linesKeepTheirFullHeightAndHeadersAreNotCut() {
    val table = "| Correction | Durée | Gain attendu |\n| --- | --- | --- |\n| Images | 1 h | Environ 5 secondes sur mobile |"
    val blocks = MarkdownParser.parse("one\n\ntwo\n\n- three\n- four\n\n$table")
    compose.setContent { KepikTheme { MarkdownText(blocks, Modifier.width(380.dp)) } }
    fun bounds(text: String) = compose.onNodeWithText(text).getUnclippedBoundsInRoot()
    fun space(above: String, below: String) = (bounds(below).top - bounds(above).bottom).value
    assertEquals(27f, bounds("one").run { bottom - top }.value, 1f)
    assertEquals(14f, space("one", "two"), 1f)
    assertEquals(6f, space("three", "four"), 1f)
    // One line each: no word is cut in two.
    val height = bounds("1 h").run { bottom - top }.value
    assertTrue(bounds("Durée").run { bottom - top }.value < 1.5f * height)
    assertTrue(bounds("Correction").run { bottom - top }.value < 1.5f * height)
  }

  private fun gaps(source: String, compact: Boolean = false): List<Int> {
    val blocks = MarkdownParser.parse(source)
    return blocks.mapIndexed { i, block -> blockGap(blocks.getOrNull(i - 1), block, compact, i < blocks.lastIndex) }
  }

  @Test
  fun paragraphsAreClearlyApartAndATitleBelongsToWhatFollows() {
    val (first, paragraph, title, below, list) = gaps("one\n\ntwo\n\n## Title\n\nthree\n\n- four")
    assertEquals(0, first)
    // The line height is 27 for a 16 sp font: 11 between lines. A smaller gap reads as one block.
    assertTrue(paragraph > 11)
    assertTrue(title > paragraph)
    assertTrue(below < paragraph)
    assertTrue(list < paragraph)
  }

  @Test
  fun aShortBoldLineIsSpacedLikeATitleOnceTextFollows() {
    assertEquals(gaps("one\n\n## Title\n\ntwo"), gaps("one\n\n**Title**\n\ntwo"))
    assertEquals(gaps("one\n\ntwo"), gaps("one\n\n**Title**"))
    assertEquals(gaps("one\n\ntwo\n\nthree"), gaps("one\n\n**Title**: more\n\nthree"))
    val sentence = "word ".repeat(20).trim()
    assertEquals(gaps("one\n\ntwo\n\nthree"), gaps("one\n\n**$sentence**\n\nthree"))
  }

  @Test
  fun aTitleIsNeverSmallerThanTheText() {
    for (level in 1..6) {
      assertTrue(headingSize(level, compact = false).first >= 16)
      assertTrue(headingSize(level, compact = true).first >= 14)
    }
    assertTrue(headingSize(1, false).first > headingSize(3, false).first)
  }

  @Test
  fun aColumnOfSentencesGetsMoreRoomThanAColumnOfNumbers() {
    val phone = columnWidths(listOf(2 to 2, 160 to 12), 340f)
    assertEquals(340f, phone.sum(), 1f)
    assertTrue(phone[1] > 3 * phone[0])
    // A narrow table still fills the room. A wide one scrolls instead of breaking words.
    assertEquals(340f, columnWidths(listOf(2 to 2, 3 to 3), 340f).sum(), 1f)
    assertTrue(columnWidths(List(6) { 14 to 14 }, 340f).sum() > 340f)
  }
}
