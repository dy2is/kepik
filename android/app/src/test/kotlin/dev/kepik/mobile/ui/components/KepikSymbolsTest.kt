package dev.kepik.mobile.ui.components

import dev.kepik.mobile.R
import org.junit.Assert.assertEquals
import org.junit.Assert.assertNull
import org.junit.Test

class KepikSymbolsTest {

    @Test
    fun providerMarkRes_resolvesAllMajorProviders() {
        assertEquals(R.drawable.mark_claude, providerMarkRes("claude-sonnet-4.5"))
        assertEquals(R.drawable.mark_deepseek, providerMarkRes("deepseek/deepseek-v4.1-flash"))
        assertEquals(R.drawable.mark_openai, providerMarkRes("gpt-6.2-sol"))
        assertEquals(R.drawable.mark_openai, providerMarkRes("o3-mini"))
        assertEquals(R.drawable.mark_gemini, providerMarkRes("gemini-2.5-pro"))
        assertEquals(R.drawable.mark_grok, providerMarkRes("grok-3"))
        assertEquals(R.drawable.mark_kimi, providerMarkRes("moonshot/kimi-k2"))
        assertEquals(R.drawable.mark_mistral, providerMarkRes("codestral-latest"))
        assertEquals(R.drawable.mark_qwen, providerMarkRes("qwen-3-coder"))
        assertEquals(R.drawable.mark_zai, providerMarkRes("glm-4.5"))
        assertNull(providerMarkRes("unknown-custom-local-model"))
    }

    @Test
    fun formatModelDisplayName_cleansSlugsAndHonorsCustomLabels() {
        assertEquals("DeepSeek V4.1 Flash", formatModelDisplayName("deepseek/deepseek-v4.1-flash"))
        assertEquals("GPT 6.2 Sol", formatModelDisplayName("openai/gpt-6.2-sol"))
        assertEquals("Claude Sonnet 4.5", formatModelDisplayName("claude-sonnet-4.5"))
        assertEquals("My Custom Model", formatModelDisplayName("raw-slug", label = "My Custom Model"))
    }
}
