package dev.kepik.mobile.ui.session

import android.content.ClipboardManager
import androidx.compose.foundation.layout.width
import androidx.compose.runtime.CompositionLocalProvider
import androidx.compose.ui.Modifier
import androidx.compose.ui.geometry.Offset
import androidx.compose.ui.input.key.Key
import androidx.compose.ui.platform.ClipEntry
import androidx.compose.ui.platform.Clipboard
import androidx.compose.ui.platform.LocalClipboard
import androidx.compose.ui.platform.testTag
import androidx.compose.ui.test.ExperimentalTestApi
import androidx.compose.ui.test.junit4.v2.createComposeRule
import androidx.compose.ui.test.onNodeWithTag
import androidx.compose.ui.test.performKeyInput
import androidx.compose.ui.test.performMouseInput
import androidx.compose.ui.test.pressKey
import androidx.compose.ui.test.withKeyDown
import androidx.compose.ui.unit.dp
import dev.kepik.mobile.ui.theme.KepikTheme
import org.junit.Assert.assertEquals
import org.junit.Rule
import org.junit.Test
import org.junit.runner.RunWith
import org.robolectric.RobolectricTestRunner
import org.robolectric.annotation.Config
import org.robolectric.annotation.GraphicsMode

@RunWith(RobolectricTestRunner::class)
@GraphicsMode(GraphicsMode.Mode.NATIVE)
@Config(sdk = [35], qualifiers = "w412dp-h915dp-xhdpi")
class MarkdownCopyTest {
  @get:Rule val compose = createComposeRule()

  private class FakeClipboard : Clipboard {
    var text: String? = null

    override suspend fun getClipEntry(): ClipEntry? = null

    override suspend fun setClipEntry(clipEntry: ClipEntry?) {
      text = clipEntry?.clipData?.getItemAt(0)?.text?.toString()
    }

    @Deprecated("Use getClipEntry and setClipEntry.")
    override val nativeClipboard: ClipboardManager
      get() = error("not used")
  }

  /** Selects the whole reply with the mouse and copies it. */
  @OptIn(ExperimentalTestApi::class)
  private fun copyAll(source: String): String? {
    val clipboard = FakeClipboard()
    val blocks = MarkdownParser.parse(source)
    compose.setContent {
      KepikTheme {
        CompositionLocalProvider(LocalClipboard provides clipboard) {
          SelectableMarkdown(blocks) { MarkdownText(blocks, Modifier.width(380.dp).testTag("reply")) }
        }
      }
    }
    val reply = compose.onNodeWithTag("reply")
    reply.performMouseInput {
      moveTo(Offset(1f, 4f))
      press()
      moveTo(Offset(width / 2f, height / 2f))
      moveTo(Offset(width - 1f, height - 2f))
      release()
    }
    reply.performKeyInput { withKeyDown(Key.CtrlLeft) { pressKey(Key.C) } }
    compose.waitForIdle()
    return clipboard.text
  }

  @Test
  fun aSelectionAcrossBlocksIsCopiedAsTheReplySaysIt() {
    val copied =
      copyAll(
        "Le gain : 80 % « net » sur `Vec<u8>`.\n\n1. Lire\n   - vite\n\n   ```rust\n   let a = 1;\n   ```\n2. Fermer\n\n" +
          "| Nom | Durée |\n|--|--|\n| a | 2 s |\n\nFin !",
      )
    assertEquals(
      "Le gain : 80 % « net » sur Vec<u8>.\n\n1. Lire\n  \u2022 vite\nlet a = 1;\n2. Fermer\n\n" +
        "Nom\tDurée\na\t2 s\n\nFin !",
      copied,
    )
  }

  @Test
  fun aPartIsCopiedExactly() {
    val parts = copyParts(MarkdownParser.parse("Un : deux\n\n10\u00a0km !\n\nUn : trois"))
    assertEquals("n : d", copiedText(parts, "n\u00a0: d"))
    // The reply's own non-breaking space stays.
    assertEquals("10\u00a0km !", copiedText(parts, "10\u00a0km\u00a0!"))
    assertEquals("deux\n\n10", copiedText(parts, "deux10"))
    assertEquals("not in the reply", copiedText(parts, "not in the reply"))
  }
}
