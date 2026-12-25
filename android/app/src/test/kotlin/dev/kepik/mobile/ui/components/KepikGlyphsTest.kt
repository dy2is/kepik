package dev.kepik.mobile.ui.components

import androidx.compose.ui.unit.dp
import org.junit.Assert.assertEquals
import org.junit.Assert.assertTrue
import org.junit.Test

class KepikGlyphsTest {
    @Test
    fun allGlyphs_buildCleanlyOn24dpViewport() {
        val glyphs = listOf(
            KepikGlyphs.Add,
            KepikGlyphs.ArrowUp,
            KepikGlyphs.Stop,
            KepikGlyphs.Send,
            KepikGlyphs.Check,
            KepikGlyphs.Close,
            KepikGlyphs.ChevronDown,
            KepikGlyphs.ChevronRight,
            KepikGlyphs.Copy,
            KepikGlyphs.Edit,
            KepikGlyphs.Branch,
            KepikGlyphs.Refresh,
            KepikGlyphs.Search,
            KepikGlyphs.Settings,
            KepikGlyphs.Tune,
            KepikGlyphs.Sparkles,
            KepikGlyphs.Checklist,
            KepikGlyphs.Terminal,
            KepikGlyphs.Code,
            KepikGlyphs.Folder,
            KepikGlyphs.Lock,
            KepikGlyphs.Help,
            KepikGlyphs.Warning,
            KepikGlyphs.Pin,
            KepikGlyphs.Delete,
            KepikGlyphs.MoreVert,
            KepikGlyphs.Wifi,
            KepikGlyphs.WifiOff,
            KepikGlyphs.Back,
        )

        assertEquals(29, glyphs.size)
        glyphs.forEach { glyph ->
            assertEquals("${glyph.name} width", 24.dp, glyph.defaultWidth)
            assertEquals("${glyph.name} height", 24.dp, glyph.defaultHeight)
            assertEquals("${glyph.name} viewportWidth", 24f, glyph.viewportWidth, 0.01f)
            assertEquals("${glyph.name} viewportHeight", 24f, glyph.viewportHeight, 0.01f)
            assertTrue("${glyph.name} must contain vector nodes", glyph.root.size > 0)
        }
    }
}
