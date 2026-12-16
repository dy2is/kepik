# Typography and symbols

[Guide](README.md) · [Layout](layout.md) · [Content](content.md) · [Color](color.md) · [Interaction and access](interaction.md)

A result says **Budget**, a second says **Budget**, and only the folder names distinguish them. Making both titles larger costs the very space needed to choose. Show the distinguishing text in a readable role, preserve its final segment and give the current result a separate selection cue.

## Choose a role before a size

**Material.** Start with the [type system](https://m3.material.io/styles/typography/overview) and [applying type](https://m3.material.io/styles/typography/applying-type). Display, headline, title, body and label each have three sizes. Each of these fifteen styles also has an emphasized counterpart. Distinguish the job of the text from the strength of the signal. A label can deserve emphasis while the surrounding headline stays quiet.

**Worked example.** A person is choosing a saved document. Keep the same hierarchy as the space changes from a full page to a narrow pane.

| Job | Starting role | When space gets tight |
| --- | --- | --- |
| One-time editorial introduction on an empty page | Display small | Use a shorter headline or omit the introduction once results arrive |
| Page heading **Saved documents** | Headline small emphasized | Wrap at a word boundary. Preserve the semantic heading level |
| Result name **Budget** | Title medium | Allow another line. Use a check and selected semantics on the chosen row |
| Folder and matched passage | Body medium | Put the folder on its own line. Emphasize only the match inside the passage |
| Document itself | Body large | Narrow the measure and let paragraphs grow vertically |
| **Open document** | Label large | Move below the row when a translated label needs more space |
| Nonessential timestamp | Body small | Move to details before reducing the size of the folder |

A row with three bold lines and a bright badge makes every word compete. Read the example again with the page heading emphasized, ordinary titles and a single emphasized match. Can a reader locate the right folder, then the right passage, without opening both documents?

**Editorial choice.** [Material's editorial treatments](https://m3.material.io/styles/typography/editorial-treatments) are useful where the product has room for a voice. Try a short issue title across two lines on a publication cover. Let it rewrap after translation. Keep recurring navigation, forms and error recovery in familiar roles. Preserve headings, lists, quotations, links and author emphasis in the document structure even when two levels look alike.

## Numeric reference

**AndroidX snapshot.** The table translates [Material type scale tokens](https://m3.material.io/styles/typography/type-scale-tokens) into one reproducible implementation. It uses Compose Material 3 [TypeScaleTokens.kt](https://github.com/androidx/androidx/blob/dbf22052e19d295ff062b59c100e7a8f41626f32/compose/material3/material3/src/commonMain/kotlin/androidx/compose/material3/tokens/TypeScaleTokens.kt#L16-L474), file header version `41.1.19`, revision `dbf22052e19d`. [Typeface aliases](https://github.com/androidx/androidx/blob/dbf22052e19d295ff062b59c100e7a8f41626f32/compose/material3/material3/src/commonMain/kotlin/androidx/compose/material3/tokens/TypefaceTokens.kt#L24-L43) resolve through [Compose font weights](https://github.com/androidx/androidx/blob/dbf22052e19d295ff062b59c100e7a8f41626f32/compose/ui/ui-text/src/commonMain/kotlin/androidx/compose/ui/text/font/FontWeight.kt#L54-L67). The [emphasized block](https://github.com/androidx/androidx/blob/dbf22052e19d295ff062b59c100e7a8f41626f32/compose/material3/material3/src/commonMain/kotlin/androidx/compose/material3/tokens/TypeScaleTokens.kt#L249-L263) explicitly awaits regeneration. Recheck it when upgrading. The header identifies a token revision, separate from the library release.

Size, line height and tracking are in Android `sp`. Tracking adds space between letters. At this revision the face slot and all three measurements are identical across each pair. The last two columns give the respective weights.

| Role | Face | Size | Line height | Tracking | Base | Emphasized |
| --- | --- | ---: | ---: | ---: | ---: | ---: |
| Display large | Brand | 57 | 64 | -0.25 | 400 | 500 |
| Display medium | Brand | 45 | 52 | 0 | 400 | 500 |
| Display small | Brand | 36 | 44 | 0 | 400 | 500 |
| Headline large | Brand | 32 | 40 | 0 | 400 | 500 |
| Headline medium | Brand | 28 | 36 | 0 | 400 | 500 |
| Headline small | Brand | 24 | 32 | 0 | 400 | 500 |
| Title large | Brand | 22 | 28 | 0 | 400 | 500 |
| Title medium | Plain | 16 | 24 | 0.15 | 500 | 700 |
| Title small | Plain | 14 | 20 | 0.1 | 500 | 700 |
| Body large | Plain | 16 | 24 | 0.5 | 400 | 500 |
| Body medium | Plain | 14 | 20 | 0.25 | 400 | 500 |
| Body small | Plain | 12 | 16 | 0.4 | 400 | 500 |
| Label large | Plain | 14 | 20 | 0.1 | 500 | 700 |
| Label medium | Plain | 12 | 16 | 0.5 | 500 | 700 |
| Label small | Plain | 11 | 16 | 0.5 | 500 | 700 |

**Two traps.** Title medium and Body large share 16/24 metrics, yet differ in both tracking and weight. A flat list indexed only by size loses this distinction. Also, [Compose gives emphasized styles independent defaults](https://github.com/androidx/androidx/blob/dbf22052e19d295ff062b59c100e7a8f41626f32/compose/material3/material3/src/commonMain/kotlin/androidx/compose/material3/Typography.kt#L39-L45). When changing a family, supply both members of each pair. Inspect the [assembled text styles](https://github.com/androidx/androidx/blob/dbf22052e19d295ff062b59c100e7a8f41626f32/compose/material3/material3/src/commonMain/kotlin/androidx/compose/material3/tokens/TypographyTokens.kt#L26-L45) and [line-height alignment and trim](https://github.com/androidx/androidx/blob/dbf22052e19d295ff062b59c100e7a8f41626f32/compose/material3/material3/src/commonMain/kotlin/androidx/compose/material3/tokens/TypographyTokens.kt#L329-L336) before attributing a baseline shift to padding.

## Fit the actual typeface

**Material and platform.** Use the [font guidance](https://m3.material.io/styles/typography/fonts) to select a recognizable brand face and a legible plain face. Both slots can resolve to the same family. Compare real paragraphs, numbers, `Il1`, `O0`, accented capitals, punctuation and the longest action. Two faces at 16 can have quite different lowercase heights, widths and descenders. Check the right to redistribute and subset each font, including fallback scripts and symbols.

- **Weight** (`wght`) changes stroke strength and can change advances. Measure both states of a selected label. Reserve the larger width or allow reflow so a neighboring button stays under the pointer.
- **Optical size** (`opsz`) changes the drawing for the reading size. On the web, [automatic optical sizing](https://developer.mozilla.org/en-US/docs/Web/CSS/Reference/Properties/font-optical-sizing) works with a supporting font. A static export fixes the drawing at one instance.
- **Width** (`wdth`) changes proportions. Use a designed width when appropriate for an editorial face. Give translated actions room before considering condensation. **Grade** (`GRAD`) is an optional finer strength adjustment. Inspect the file's actual axes, ranges and defaults. See the [registered OpenType axes](https://learn.microsoft.com/en-us/typography/opentype/spec/dvaraxisreg) and [CSS variation controls](https://www.w3.org/TR/css-fonts-4/#font-variation-settings-def).

**Reading.** Measure with the final font, locale and available width after padding and trailing actions. Start with a comfortable column, then read a full paragraph and check how easily the eye finds the next line. Increase paragraph separation before adding more heading levels. Align mixed text on a common baseline. Center an adjacent action on its target. Give code a monospace role, selectable text and its own overflow handling. Preserve whitespace and exact identifiers when copying.

## Give symbols a job

**Material.** Choose one family from [Material Symbols](https://m3.material.io/styles/icons/overview) for related controls. Outlined, Rounded and Sharp describe styles. Fill is a separate axis within a style. Follow [applying icons](https://m3.material.io/styles/icons/applying-icons) for context and [designing icons](https://m3.material.io/styles/icons/designing-icons) for new artwork. Check the actual silhouette at its final size. A small circle may need more area than a square to look equally prominent.

| Axis | [Google Symbols reference](https://developers.google.com/fonts/docs/material_symbols) | Practical decision |
| --- | --- | --- |
| `FILL` | 0 unfilled through 1 filled | Use fill to reinforce a persistent state. Check that the chosen glyph visibly changes |
| `wght` | 100–700 | Start at 400 and inspect next to the label. The apparent size can change |
| `GRAD` | Google gives −25 and +200 as examples | Try 0 first. Inspect a slight reduction for bright ink on dark surfaces. Verify contrast separately |
| `opsz` | 20–48 dp | Pair a 20 dp drawing with a compact 20 dp symbol and a 24 dp drawing with a 24 dp symbol |

**Control contract.** A 24 dp glyph centered in a [48 dp Android target](https://developer.android.com/develop/ui/compose/accessibility/api-defaults) leaves 12 dp per side. Allocate the whole target and keep adjacent hit regions separate. On the web [WCAG 2.2 AA target size](https://www.w3.org/WAI/WCAG22/Understanding/target-size-minimum.html) uses 24 × 24 CSS pixels with specific exceptions. Keep the larger touch target when possible.

A folder with an arrow might mean import, move or open. Show **Open folder** when context leaves doubt. For an icon-only action, name the button in the current language, hide the art from accessibility APIs and offer a tooltip on focus and hover. For a toggle, keep the name stable and expose the [pressed state](https://www.w3.org/WAI/ARIA/apg/patterns/button/). For a momentary command such as **Copy**, expose completion separately. Do not let a ligature name or private-use code point become the label, clipboard text or a fallback word on screen.

## Port a pair of roles

**Web example.** For a 16 CSS pixel reference root, divide size by 16 for `rem`, line height by size for a unitless multiple and tracking by size for `em`. Body large becomes 1 rem with 1.5 line spacing and 0.03125 em tracking. Label large uses 14/16, 20/14 and 0.1/14 respectively. Leave the user's root size intact. These are starting proportions for Latin text. The actual system face may resolve 500 to a neighboring weight.

This self-contained example toggles a local bookmark. It uses a simple inline drawing so the state remains recognizable without a font download. A production version should take its state from the saved document and use the product's icon family.

```html
<style>
  .passage {
    font: 400 1rem/1.5 system-ui, sans-serif;
    letter-spacing: .03125em;
    overflow-wrap: anywhere;
  }
  .save {
    display: inline-flex;
    align-items: center;
    gap: .5rem;
    min-inline-size: 3rem;
    min-block-size: 3rem;
    max-inline-size: 100%;
    padding: .5rem 1rem;
    font: 500 .875rem/1.42857 system-ui, sans-serif;
    letter-spacing: .007143em;
    overflow-wrap: anywhere;
  }
  .save svg { flex: none; fill: none; stroke: currentColor; stroke-width: 2; }
  .save[aria-pressed="true"] svg { fill: currentColor; }
  .save:focus-visible { outline: 3px solid currentColor; outline-offset: 2px; }
</style>
<p class="passage">The new budget includes travel.</p>
<button type="button" class="save" aria-pressed="false">
  <svg aria-hidden="true" width="24" height="24" viewBox="0 0 24 24">
    <path d="M6 3H18V21L12 17L6 21Z"/>
  </svg>
  <span>Bookmark</span>
</button>
<script>
  const save = document.querySelector(".save");
  save.addEventListener("click", () => {
    save.setAttribute("aria-pressed", String(save.getAttribute("aria-pressed") !== "true"));
  });
</script>
```

**Desktop example.** A font identifier supplies family and size. To specify the rest of the text run in [egui 0.32.3](https://github.com/emilk/egui/blob/0.32.3/crates/epaint/src/text/text_layout_types.rs#L260-L285), pass a format to a layout job. This example assumes the desktop fonts have been installed and `ink` is the foreground for the actual surface. Use the same job for measurement and painting.

```rust
fn passage(text: &str, ink: egui::Color32) -> egui::text::LayoutJob {
    let mut job = egui::text::LayoutJob::default();
    job.append(text, 0.0, egui::TextFormat {
        font_id: crate::design::type_scale::body_large(),
        line_height: Some(24.0),
        extra_letter_spacing: 0.5,
        color: ink,
        ..Default::default()
    });
    job
}
```

**Kepik.** [The desktop binding](../../../crates/kepik-desktop/src/design/type.rs) uses static Google Sans Flex instances. The bundled body, medium, bold and display files report weights 400, 500, 700 and 540. Emphasized headings at size 24 and above use the display instance. [Alternative font pairs](../../../crates/kepik-desktop/src/preferences/typography.rs) map medium and display to the available bold face. [Transcript formatting](../../../crates/kepik-desktop/src/conversation/render/prose/parse.rs) sets explicit line heights and leaves tracking at the engine default. The example above shows how to request tracking separately. The [symbol mapping](../../../crates/kepik-desktop/src/design/icons.rs) uses separate Rounded faces for sizes up to 20, larger symbols and the filled state. These static files cannot interpolate axes at runtime.

## Check the limits

1. **Scale.** On [Android 14 and later](https://developer.android.com/about/versions/14/features#non-linear-font-scaling), test nonlinear font scaling at 200%. Set text size and line height in `sp`, spacing in `dp`, and use platform conversion. On the web test [200% text resizing](https://www.w3.org/WAI/WCAG22/Understanding/resize-text.html) and [320 CSS pixel reflow](https://www.w3.org/WAI/WCAG22/Understanding/reflow.html) for vertically scrolling content. Allow rows to grow and actions to wrap. Keep the current field, caret and recovery action reachable.
2. **Override spacing.** For applicable scripts, try the [WCAG spacing test](https://www.w3.org/WAI/WCAG22/Understanding/text-spacing.html) with line height 1.5, space after paragraphs 2 em, letter spacing 0.12 em and word spacing 0.16 em together. These are resilience checks. Keep text and controls intact under the override.
3. **Change scripts.** Test stacked marks, Arabic joins, CJK breaks, emoji sequences and mixed-direction paths. Use a shaping engine and verified fallback coverage. Respect [grapheme boundaries](https://unicode.org/reports/tr29/) when shortening text. Avoid [added tracking in joining scripts](https://www.w3.org/TR/css-text-3/#cursive-tracking). Set the known language and direction. For unknown user content, try [`dir="auto"` and inline `bdi` isolation](https://www.w3.org/International/questions/qa-html-dir). Mirror a back arrow with navigation direction. Preserve the orientation of a logo.
4. **Inspect ink and input.** Check [ordinary text at 4.5∶1](https://www.w3.org/WAI/WCAG22/Understanding/contrast-minimum.html) and [essential control graphics at 3∶1](https://www.w3.org/WAI/WCAG22/Understanding/non-text-contrast.html) against adjacent colors. Repeat in dark mode, with fallback fonts and increased contrast. Tab to the bookmark, press Space and then Enter. Expect two state changes, one stable accessible name and a visible focus ring throughout.
