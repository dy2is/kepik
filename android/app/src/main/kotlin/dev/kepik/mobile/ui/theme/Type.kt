package dev.kepik.mobile.ui.theme

import androidx.compose.material3.Typography
import androidx.compose.ui.text.TextStyle
import androidx.compose.ui.text.font.Font
import androidx.compose.ui.text.font.FontFamily
import androidx.compose.ui.text.font.FontWeight
import androidx.compose.ui.unit.sp
import dev.kepik.mobile.R

/**
 * Brand faces, copied from the desktop bundle (`crates/kepik-desktop/assets`, OFL).
 *
 * Google Sans Flex Display carries the display/headline roles; Body/Medium/Bold carry titles,
 * body and labels. Missing glyphs fall back through the Android system font chain, so CJK and
 * emoji still render. The license is shipped in `res/raw/google_sans_flex_ofl.txt`.
 */
val KepikDisplayFont = FontFamily(
    Font(R.font.google_sans_flex_display, FontWeight(540)),
)

val KepikBodyFont = FontFamily(
    Font(R.font.google_sans_flex_body, FontWeight.Normal),
    Font(R.font.google_sans_flex_medium, FontWeight.Medium),
    Font(R.font.google_sans_flex_bold, FontWeight.Bold),
)

/**
 * Expressive type for an instrument, mapped from the Material 3 field guide's role table
 * (`typography.md` §4.1 of DESIGN-REVIEW).
 *
 * Display and headline use the 540 display instance with tight negative tracking; titles and body
 * use the 400/500 body family so long transcripts stay calm. `titleLarge` is 20sp, below the
 * session's content headings, so app chrome cannot be outranked by a Markdown h1.
 */
val KepikTypography = Typography(
    displayLarge = TextStyle(
        fontFamily = KepikDisplayFont,
        fontWeight = FontWeight(540),
        fontSize = 57.sp,
        lineHeight = 64.sp,
        letterSpacing = (-1.0).sp,
    ),
    displayMedium = TextStyle(
        fontFamily = KepikDisplayFont,
        fontWeight = FontWeight(540),
        fontSize = 45.sp,
        lineHeight = 52.sp,
        letterSpacing = (-0.75).sp,
    ),
    displaySmall = TextStyle(
        fontFamily = KepikDisplayFont,
        fontWeight = FontWeight(540),
        fontSize = 36.sp,
        lineHeight = 44.sp,
        letterSpacing = (-0.5).sp,
    ),
    headlineLarge = TextStyle(
        fontFamily = KepikDisplayFont,
        fontWeight = FontWeight(540),
        fontSize = 32.sp,
        lineHeight = 40.sp,
        letterSpacing = (-0.4).sp,
    ),
    headlineMedium = TextStyle(
        fontFamily = KepikDisplayFont,
        fontWeight = FontWeight(540),
        fontSize = 28.sp,
        lineHeight = 36.sp,
        letterSpacing = (-0.3).sp,
    ),
    headlineSmall = TextStyle(
        fontFamily = KepikDisplayFont,
        fontWeight = FontWeight(540),
        fontSize = 24.sp,
        lineHeight = 32.sp,
        letterSpacing = (-0.2).sp,
    ),
    titleLarge = TextStyle(
        fontFamily = KepikBodyFont,
        fontWeight = FontWeight.Medium,
        fontSize = 20.sp,
        lineHeight = 26.sp,
        letterSpacing = 0.sp,
    ),
    titleMedium = TextStyle(
        fontFamily = KepikBodyFont,
        fontWeight = FontWeight.Medium,
        fontSize = 16.sp,
        lineHeight = 24.sp,
        letterSpacing = 0.15.sp,
    ),
    titleSmall = TextStyle(
        fontFamily = KepikBodyFont,
        fontWeight = FontWeight.Medium,
        fontSize = 14.sp,
        lineHeight = 20.sp,
        letterSpacing = 0.1.sp,
    ),
    bodyLarge = TextStyle(
        fontFamily = KepikBodyFont,
        fontWeight = FontWeight.Normal,
        fontSize = 16.sp,
        lineHeight = 25.sp,
        letterSpacing = 0.1.sp,
    ),
    bodyMedium = TextStyle(
        fontFamily = KepikBodyFont,
        fontWeight = FontWeight.Normal,
        fontSize = 14.sp,
        lineHeight = 21.sp,
        letterSpacing = 0.15.sp,
    ),
    bodySmall = TextStyle(
        fontFamily = KepikBodyFont,
        fontWeight = FontWeight.Normal,
        fontSize = 12.sp,
        lineHeight = 17.sp,
        letterSpacing = 0.2.sp,
    ),
    labelLarge = TextStyle(
        fontFamily = KepikBodyFont,
        fontWeight = FontWeight.Medium,
        fontSize = 13.sp,
        lineHeight = 18.sp,
        letterSpacing = 0.2.sp,
    ),
    labelMedium = TextStyle(
        fontFamily = KepikBodyFont,
        fontWeight = FontWeight.Medium,
        fontSize = 12.sp,
        lineHeight = 16.sp,
        letterSpacing = 0.4.sp,
    ),
    labelSmall = TextStyle(
        fontFamily = KepikBodyFont,
        fontWeight = FontWeight.Medium,
        fontSize = 11.sp,
        lineHeight = 16.sp,
        letterSpacing = 0.5.sp,
    ),
)

/**
 * Styles Material 3 has no token for.
 *
 * Code and tool output use the architecture contract: monospace, 13sp, 1.45 line height.
 * [Overline] is the quiet uppercase label for section headers and instrument readouts.
 */
object KepikTextStyles {
    /** Monospace code and tool output: 13sp / 1.45. */
    val Code = TextStyle(
        fontFamily = FontFamily.Monospace,
        fontWeight = FontWeight.Normal,
        fontSize = 13.sp,
        lineHeight = 19.sp,
        letterSpacing = 0.sp,
    )

    val CodeSmall = Code.copy(fontSize = 12.sp, lineHeight = 17.sp)

    /** Tabular-feeling readout for latency, elapsed time, counts. */
    val Mono = TextStyle(
        fontFamily = FontFamily.Monospace,
        fontWeight = FontWeight.Medium,
        fontSize = 12.sp,
        lineHeight = 16.sp,
        letterSpacing = 0.2.sp,
    )

    /** Uppercase tracked label for section headers; never for required information. */
    val Overline = TextStyle(
        fontFamily = KepikBodyFont,
        fontWeight = FontWeight.Medium,
        fontSize = 11.sp,
        lineHeight = 16.sp,
        letterSpacing = 1.2.sp,
    )
}
