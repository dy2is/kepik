package dev.kepik.mobile.ui.components

import org.junit.Assert.assertEquals
import org.junit.Assert.assertTrue
import org.junit.Test

class MonogramTest {
    @Test
    fun initials_useTheFirstTwoWords() {
        assertEquals("AL", initialsFor("Ada Lovelace"))
        assertEquals("RT", initialsFor("Release train"))
        assertEquals("K", initialsFor("kepik"))
    }

    @Test
    fun initials_fallBackToQuestionMark() {
        assertEquals("?", initialsFor(""))
        assertEquals("?", initialsFor("   "))
        assertEquals("?", initialsFor("!!!"))
    }

    @Test
    fun toneIndex_isStableAndInRange() {
        val names = listOf("Kepik", "Ada Lovelace", "s_01HQZK", "", "Release train")
        names.forEach { name ->
            val first = monogramToneIndex(name)
            val second = monogramToneIndex(name)
            assertEquals("tone index must be deterministic for '$name'", first, second)
            assertTrue("tone index must be in 0..3 for '$name'", first in 0..3)
        }
    }

    @Test
    fun toneIndex_isCaseInsensitive() {
        assertEquals(monogramToneIndex("Kepik"), monogramToneIndex("kepik"))
        assertEquals(monogramToneIndex("KEPIK"), monogramToneIndex("Kepik"))
    }
}
