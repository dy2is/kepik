package dev.kepik.mobile.ui.components

import androidx.annotation.DrawableRes
import androidx.compose.foundation.Canvas
import androidx.compose.foundation.Image
import androidx.compose.foundation.layout.Box
import androidx.compose.foundation.layout.defaultMinSize
import androidx.compose.foundation.layout.size
import androidx.compose.material3.LocalContentColor
import androidx.compose.material3.Text
import androidx.compose.runtime.Composable
import androidx.compose.ui.Alignment
import androidx.compose.ui.Modifier
import androidx.compose.ui.geometry.Offset
import androidx.compose.ui.graphics.Color
import androidx.compose.ui.graphics.ColorFilter
import androidx.compose.ui.graphics.Path
import androidx.compose.ui.layout.ContentScale
import androidx.compose.ui.res.painterResource
import androidx.compose.ui.semantics.Role
import androidx.compose.ui.semantics.clearAndSetSemantics
import androidx.compose.ui.semantics.contentDescription
import androidx.compose.ui.semantics.role
import androidx.compose.ui.semantics.semantics
import androidx.compose.ui.text.PlatformTextStyle
import androidx.compose.ui.text.TextStyle
import androidx.compose.ui.text.font.Font
import androidx.compose.ui.text.font.FontFamily
import androidx.compose.ui.text.style.TextAlign
import androidx.compose.ui.unit.Dp
import androidx.compose.ui.unit.dp
import androidx.compose.ui.unit.sp
import dev.kepik.mobile.R
import java.util.Locale
import kotlin.math.PI
import kotlin.math.cos
import kotlin.math.sin

/**
 * Authentic Material Symbols Rounded Unicode codepoints matching Kepik Desktop
 * (`crates/kepik-desktop/src/design/icons.rs`).
 */
object KepikIcons {
    const val MENU = "\uE5D2"
    const val NOTE_PENCIL = "\uF88D"
    const val SEARCH = "\uEF7A"
    const val GEAR = "\uE8B8"
    const val PLUS = "\uE145"
    const val STOP = "\uE047"
    const val CHECK = "\uE668"
    const val CHECK_CIRCLE = "\uF0BE"
    const val COPY = "\uE14D"
    const val PENCIL_SIMPLE = "\uF097"
    const val GIT_BRANCH = "\uEBAC"
    const val CARET_DOWN = "\uE313"
    const val CARET_RIGHT = "\uE5CC"
    const val ARROW_DOWN = "\uE5DB"
    const val ARROW_UP = "\uE5D8"
    const val ARROW_LEFT = "\uE5C4"
    const val ARROW_CLOCKWISE = "\uE5D5"
    const val WARNING = "\uF083"
    const val WARNING_CIRCLE = "\uF8B6"
    const val MINUS_CIRCLE = "\uE888"
    const val LOCK = "\uE899"
    const val CLOCK = "\uEFD6"
    const val TERMINAL = "\uEB8E"
    const val FOLDER = "\uE2C7"
    const val FOLDER_OPEN = "\uE2C8"
    const val FOLDER_OFF = "\uEB83"
    const val PIN = "\uF027"
    const val UNPIN = "\uE6F9"
    const val DOTS_THREE = "\uE5D3"
    const val X = "\uE5CD"
    const val INFO = "\uE88E"
    const val PATH = "\uEACD"
    const val BRAIN = "\uE10E"
    const val SLIDERS_HORIZONTAL = "\uE429"
    const val CLOUD_CHECK = "\uE2BF"
    const val CLOUD_SLASH = "\uE2C1"
    const val HOURGLASS_SIMPLE = "\uE88B"
    const val CHAT_CIRCLE_TEXT = "\uE0C9"
    const val SEND = "\uE163"
    const val DRAFT = "\uE66D"
    const val PALETTE = "\uE40A"
    const val WRENCH = "\uF8CD"

    // Additional Desktop icons from design/icons.rs
    const val ARROW_COUNTER_CLOCKWISE = "\uE8B3"
    const val ARROW_SQUARE_OUT = "\uE89E"
    const val ARROW_UP_RIGHT = "\uF1E1"
    const val ARROW_FORWARD = "\uE5C8"
    const val ARROW_DROP_DOWN = "\uE5C5"
    const val ARROWS_CLOCKWISE = "\uE627"
    const val ARROWS_IN_SIMPLE = "\uF507"
    const val ARROWS_OUT_SIMPLE = "\uF830"
    const val ARCHIVE = "\uE149"
    const val UNARCHIVE = "\uE169"
    const val ADD_FOLDER = "\uE2CC"
    const val CHAT = "\uE0CB"
    const val CHECK_SMALL = "\uF88B"
    const val CPU = "\uE322"
    const val DOWNLOAD_SIMPLE = "\uF090"
    const val EYE = "\uE8F4"
    const val FILTER = "\uE152"
    const val GAUGE = "\uE9E4"
    const val KEY = "\uE73C"
    const val KEYBOARD = "\uE312"
    const val KEYBOARD_RETURN = "\uE31B"
    const val LIBRARY = "\uE8AF"
    const val MAGNIFYING_GLASS = "\uEF7A"
    const val MINUS = "\uE15B"
    const val NO_RESULTS = "\uEA76"
    const val OPEN_PANEL = "\uF716"
    const val PAPERCLIP = "\uE226"
    const val PENCIL = "\uF603"
    const val PLUGS_CONNECTED = "\uEFE6"
    const val QUESTION = "\uE8FD"
    const val SIDEBAR = "\uF717"
    const val SIGN_IN = "\uEA77"
    const val SIGN_OUT = "\uE9BA"
    const val TEXT_AA = "\uE262"
    const val TRANSLATE = "\uE8E2"
    const val TRASH = "\uE92E"
    const val UNDO = "\uE166"
    const val USER_SWITCH = "\uE9ED"
    const val WINDOWS_LOGO = "\uE30C"
}

private val SymbolOutlineFont = FontFamily(Font(R.font.material_symbols_rounded_outline))
private val SymbolFilledFont = FontFamily(Font(R.font.material_symbols_rounded_filled))
private val SymbolSmallFont = FontFamily(Font(R.font.material_symbols_rounded_small))

/**
 * Renders an authentic Material Symbols Rounded glyph from the Desktop TTF optical instances.
 */
@Composable
fun KepikSymbol(
    glyph: String,
    contentDescription: String?,
    modifier: Modifier = Modifier,
    size: Dp = 20.dp,
    tint: Color = LocalContentColor.current,
    filled: Boolean = false,
) {
    val fontFamily = when {
        filled -> SymbolFilledFont
        size <= 20.dp -> SymbolSmallFont
        else -> SymbolOutlineFont
    }
    val semanticsModifier = if (contentDescription != null) {
        Modifier.semantics(mergeDescendants = false) {
            this.contentDescription = contentDescription
            this.role = Role.Image
        }
    } else {
        Modifier.clearAndSetSemantics {}
    }

    Box(
        modifier = modifier
            .then(semanticsModifier)
            .size(size),
        contentAlignment = Alignment.Center,
    ) {
        Text(
            text = glyph,
            color = tint,
            style = TextStyle(
                fontFamily = fontFamily,
                fontSize = size.value.sp,
                lineHeight = size.value.sp,
                textAlign = TextAlign.Center,
                platformStyle = PlatformTextStyle(includeFontPadding = false),
            ),
            softWrap = false,
            maxLines = 1,
            modifier = Modifier.clearAndSetSemantics {},
        )
    }
}

private data class ProviderMarkSpec(
    @param:DrawableRes val resId: Int,
    val monochrome: Boolean = false,
)

private val MARK_CLAUDE = ProviderMarkSpec(R.drawable.mark_claude)
private val MARK_OPENAI = ProviderMarkSpec(R.drawable.mark_openai, monochrome = true)
private val MARK_DEEPSEEK = ProviderMarkSpec(R.drawable.mark_deepseek)
private val MARK_GEMINI = ProviderMarkSpec(R.drawable.mark_gemini)
private val MARK_GROK = ProviderMarkSpec(R.drawable.mark_grok, monochrome = true)
private val MARK_KIMI = ProviderMarkSpec(R.drawable.mark_kimi)
private val MARK_META = ProviderMarkSpec(R.drawable.mark_meta)
private val MARK_MINIMAX = ProviderMarkSpec(R.drawable.mark_minimax)
private val MARK_MISTRAL = ProviderMarkSpec(R.drawable.mark_mistral)
private val MARK_OPENROUTER = ProviderMarkSpec(R.drawable.mark_openrouter)
private val MARK_PERPLEXITY = ProviderMarkSpec(R.drawable.mark_perplexity)
private val MARK_QWEN = ProviderMarkSpec(R.drawable.mark_qwen)
private val MARK_ZAI = ProviderMarkSpec(R.drawable.mark_zai, monochrome = true)
private val MARK_COHERE = ProviderMarkSpec(R.drawable.mark_cohere)

private fun resolveProviderMark(modelId: String?, provider: String? = null): ProviderMarkSpec? {
    val cleanId = modelId?.trim()?.lowercase(Locale.ROOT).orEmpty()
    val leaf = cleanId.substringAfterLast('/')
    val cleanProvider = provider?.trim()?.lowercase(Locale.ROOT).orEmpty()

    return matchMarkFromText(leaf)
        ?: matchMarkFromText(cleanId)
        ?: matchMarkFromText(cleanProvider)
}

private fun matchMarkFromText(text: String): ProviderMarkSpec? {
    if (text.isEmpty()) return null
    if (text == "alibaba-plan" || text == "qwen-plan") return MARK_QWEN
    val tokens = text.split('-', '_', ':', '/', ' ').filter { it.isNotEmpty() }

    // Match explicit token prefixes first (mirrors Desktop models.rs::brand).
    for (token in tokens) {
        when {
            token in setOf("claude", "anthropic") -> return MARK_CLAUDE
            token in setOf("gpt", "o1", "o3", "o4", "chatgpt", "openai", "codex") -> return MARK_OPENAI
            token == "deepseek" -> return MARK_DEEPSEEK
            token in setOf("gemini", "google", "gemma") -> return MARK_GEMINI
            token in setOf("grok", "xai") -> return MARK_GROK
            token in setOf("kimi", "moonshot") -> return MARK_KIMI
            token in setOf("llama", "meta") -> return MARK_META
            token == "minimax" -> return MARK_MINIMAX
            token in setOf("mistral", "codestral", "devstral", "mixtral") -> return MARK_MISTRAL
            token in setOf("perplexity", "sonar") -> return MARK_PERPLEXITY
            token.startsWith("qwen") -> return MARK_QWEN
            token in setOf("glm", "zai", "zhipu") -> return MARK_ZAI
            token in setOf("cohere", "command") -> return MARK_COHERE
        }
    }

    // Fallback substring checks for compound slugs / provider names.
    return when {
        "claude" in text || "anthropic" in text -> MARK_CLAUDE
        "openai" in text || "chatgpt" in text || "codex" in text || "gpt" in text -> MARK_OPENAI
        "deepseek" in text -> MARK_DEEPSEEK
        "gemini" in text || "google" in text -> MARK_GEMINI
        "grok" in text || "xai" in text || "x-ai" in text -> MARK_GROK
        "kimi" in text || "moonshot" in text -> MARK_KIMI
        "llama" in text || "meta" in text -> MARK_META
        "minimax" in text -> MARK_MINIMAX
        "mistral" in text || "codestral" in text || "devstral" in text -> MARK_MISTRAL
        "perplexity" in text || "sonar" in text -> MARK_PERPLEXITY
        "qwen" in text -> MARK_QWEN
        "glm" in text || "zai" in text || "zhipu" in text || "z-ai" in text -> MARK_ZAI
        "cohere" in text || "command" in text -> MARK_COHERE
        "openrouter" in text -> MARK_OPENROUTER
        else -> null
    }
}

/**
 * Resolves the drawable resource ID for a model ID or provider, or null when no brand mark matches.
 */
@DrawableRes
fun providerMarkRes(modelId: String?, provider: String? = null): Int? =
    resolveProviderMark(modelId = modelId, provider = provider)?.resId

/**
 * Renders the authentic brand mark for [modelId]/[provider], tinting monochrome marks (`openai`,
 * `grok`, `zai`) to match [LocalContentColor] just like Kepik Desktop (`models.rs`).
 */
@Composable
fun ProviderMark(
    modelId: String?,
    provider: String? = null,
    modifier: Modifier = Modifier,
    size: Dp = 18.dp,
) {
    val spec = resolveProviderMark(modelId = modelId, provider = provider)
    if (spec != null) {
        val tintColor = LocalContentColor.current
        Image(
            painter = painterResource(spec.resId),
            contentDescription = null,
            modifier = modifier.size(size),
            contentScale = ContentScale.Fit,
            colorFilter = if (spec.monochrome) ColorFilter.tint(tintColor) else null,
        )
    } else {
        KepikSymbol(
            glyph = KepikIcons.SLIDERS_HORIZONTAL,
            contentDescription = null,
            modifier = modifier,
            size = size,
            tint = LocalContentColor.current,
        )
    }
}

/**
 * Formats a clean readable model name matching Kepik Desktop (`models.rs::pretty` & `catalog.rs`).
 */
fun formatModelDisplayName(modelId: String?, label: String? = null): String {
    val cleanId = modelId?.trim().orEmpty()
    val cleanLabel = label?.trim().orEmpty()
    if (cleanLabel.isNotEmpty() && cleanLabel != cleanId) {
        return cleanLabel
    }
    if (cleanId.isEmpty()) return ""

    val leaf = cleanId.substringAfterLast('/')
    val parts = leaf
        .split('-', '_')
        .filter { it.isNotEmpty() }
        .map { segment ->
            when (val lower = segment.lowercase(Locale.ROOT)) {
                "gpt", "glm", "oss", "xl", "ai", "vl", "r1" -> lower.uppercase(Locale.ROOT)
                "deepseek" -> "DeepSeek"
                "minimax" -> "MiniMax"
                "llama" -> "Llama"
                "o1", "o3", "o4" -> lower
                else -> segment.replaceFirstChar { ch ->
                    if (ch.isLowerCase()) ch.titlecase(Locale.ROOT) else ch.toString()
                }
            }
        }
        .toMutableList()

    // Anthropic encodes major and minor version as separate segments (e.g. claude-3-5-sonnet).
    if (parts.firstOrNull() == "Claude") {
        val versionIndex = parts.zipWithNext().indexOfFirst { (a, b) ->
            a.length == 1 && a[0].isDigit() && b.length == 1 && b[0].isDigit()
        }
        if (versionIndex >= 0) {
            val minor = parts.removeAt(versionIndex + 1)
            parts[versionIndex] = "${parts[versionIndex]}.$minor"
        }
    }

    return parts.joinToString(" ")
}

/**
 * Soft, optically centered Material 3 Expressive play polygon with filleted corners,
 * ported 1:1 from `crates/kepik-desktop/src/design.rs::rounded_play_polygon`.
 */
@Composable
fun RoundedPlayMark(
    color: Color,
    modifier: Modifier = Modifier,
) {
    Canvas(
        modifier = modifier
            .defaultMinSize(minWidth = 20.dp, minHeight = 20.dp)
            .clearAndSetSemantics {},
    ) {
        val radius = size.minDimension * 0.46f
        val center = Offset(size.width * 0.5f, size.height * 0.5f)
        val pointsPerCorner = 7
        val fillet = radius * 0.24f
        val orbit = (radius - 2.0f * fillet).coerceAtLeast(0.0f)
        val opticalCenter = center + Offset(0.5f * fillet - 0.18f * radius, 0.0f)
        val fracPi3 = (PI / 3.0).toFloat()
        val tau = (2.0 * PI).toFloat()

        val path = Path()
        var first = true
        for (corner in 0 until 3) {
            val theta = tau * corner / 3.0f
            val arcCenter = opticalCenter + Offset(cos(theta), sin(theta)) * orbit
            for (step in 0 until pointsPerCorner) {
                val t = step.toFloat() / (pointsPerCorner - 1).toFloat()
                val angle = theta + (-fracPi3 + 2.0f * fracPi3 * t)
                val pt = arcCenter + Offset(cos(angle), sin(angle)) * fillet
                if (first) {
                    path.moveTo(pt.x, pt.y)
                    first = false
                } else {
                    path.lineTo(pt.x, pt.y)
                }
            }
        }
        path.close()
        drawPath(path = path, color = color)
    }
}
