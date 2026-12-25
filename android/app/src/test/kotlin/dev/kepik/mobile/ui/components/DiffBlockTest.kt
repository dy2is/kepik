package dev.kepik.mobile.ui.components

import org.junit.Assert.assertEquals
import org.junit.Assert.assertFalse
import org.junit.Assert.assertNull
import org.junit.Assert.assertTrue
import org.junit.Test

class DiffBlockTest {
    @Test
    fun isUnifiedDiff_detectsGitAndHunkDiffs() {
        val hunkDiff = """
            --- a/src/Main.kt
            +++ b/src/Main.kt
            @@ -10,3 +10,4 @@
             val a = 1
            -val b = 2
            +val b = 3
            +val c = 4
        """.trimIndent()
        assertTrue(isUnifiedDiff(hunkDiff))

        val gitHeaderOnly = "diff --git a/README.md b/README.md\nindex 123..456 100644"
        assertTrue(isUnifiedDiff(gitHeaderOnly))

        val fileHeaderPair = "--- old.txt\n+++ new.txt\n-foo\n+bar"
        assertTrue(isUnifiedDiff(fileHeaderPair))
    }

    @Test
    fun isUnifiedDiff_ignoresPlainCodeAndMarkdown() {
        assertFalse(isUnifiedDiff(""))
        assertFalse(isUnifiedDiff("   "))
        assertFalse(isUnifiedDiff("fun main() {\n    println(\"hello\")\n}"))
        assertFalse(isUnifiedDiff("# Heading\n- bullet one\n- bullet two"))
    }

    @Test
    fun parseUnifiedDiff_extractsFilePathCountsAndLineNumbers() {
        val diff = """
            --- a/app/Type.kt
            +++ b/app/Type.kt
            @@ -14,4 +14,5 @@
             line14
            -line15old
            +line15new
            +line16added
             line16
        """.trimIndent()

        val parsed = parseUnifiedDiff(diff)
        assertEquals("app/Type.kt", parsed.filePath)
        assertEquals(2, parsed.additions)
        assertEquals(1, parsed.deletions)
        assertEquals(8, parsed.lines.size)

        assertEquals(DiffLineKind.Header, parsed.lines[0].kind)
        assertEquals(DiffLineKind.Header, parsed.lines[1].kind)
        assertEquals(DiffLineKind.Hunk, parsed.lines[2].kind)

        val ctx1 = parsed.lines[3]
        assertEquals(DiffLineKind.Context, ctx1.kind)
        assertEquals(14, ctx1.oldLineNumber)
        assertEquals(14, ctx1.newLineNumber)

        val rem = parsed.lines[4]
        assertEquals(DiffLineKind.Removed, rem.kind)
        assertEquals(15, rem.oldLineNumber)
        assertNull(rem.newLineNumber)

        val add1 = parsed.lines[5]
        assertEquals(DiffLineKind.Added, add1.kind)
        assertNull(add1.oldLineNumber)
        assertEquals(15, add1.newLineNumber)

        val add2 = parsed.lines[6]
        assertEquals(DiffLineKind.Added, add2.kind)
        assertEquals(16, add2.newLineNumber)

        val ctx2 = parsed.lines[7]
        assertEquals(DiffLineKind.Context, ctx2.kind)
        assertEquals(16, ctx2.oldLineNumber)
        assertEquals(17, ctx2.newLineNumber)
    }
}
