# Color that still works after the theme changes

Start with the task. On a model picker, the reader must find the current model, distinguish its exact ID from its display name, spot the keyboard focus and recognize an unavailable action. If a change of wallpaper breaks one of those tasks, the color system needs work.

**For a component change**, start at [Choose a role pair](#choose-a-role-pair), then [Resolve the interaction](#resolve-the-interaction) and [Check the result](#check-the-result). **For a new theme or a port**, first pin the inputs below. The [worked example](#one-seed-in-two-appearances) gives numerical checkpoints to identify which step changed.

**Material** sections explain Google's system and cite its public sources. **Kepik** sections describe a desktop implementation. **Review** steps are practical recommendations. The WCAG references supply measurable accessibility criteria. They do not certify an application.

## Separate the design language from the generator

| Decision | What it changes | Example |
|---|---|---|
| Design system | How color, type, shape, hierarchy and motion express the task | Material 3 Expressive |
| Color source | The starting point for personalization | A system accent, a brand seed, a color extracted from artwork |
| Scheme variant | How the generator derives the palette families | Expressive, Tonal Spot or Vibrant |
| Color specification | The algorithm for palettes, roles and their constraints | MCU 2021 or 2025 |
| Platform, appearance and contrast | Which role rules and contrast curves apply | Phone, dark, standard |
| Component tokens | Which roles paint each part in each state | A filled tonal button uses a secondary container and its own foreground |

**Material.** [Material 3 Expressive](https://developer.android.com/develop/ui/compose/designsystems/material3) extends the design system across multiple subsystems. An app can use Tonal Spot and still follow Expressive component guidance. Setting a generator to Expressive leaves layout, type, motion and focus behavior up to the implementation. [Google's research](https://design.google/library/expressive-material-design-google-research) is useful when deciding which action actually deserves stronger emphasis.

**Version trap.** In the pinned Java reference, [the default spec is 2021](https://github.com/material-foundation/material-color-utilities/blob/e7dd2e6b54aa20d9a820aa11598a020e04ff9aa1/java/dynamiccolor/DynamicScheme.java#L39-L40). The [2021 Expressive primary palette](https://github.com/material-foundation/material-color-utilities/blob/e7dd2e6b54aa20d9a820aa11598a020e04ff9aa1/java/dynamiccolor/ColorSpec2021.java#L1283-L1305) rotates the source hue by 240° and requests chroma 40. [The 2025 rules](https://github.com/material-foundation/material-color-utilities/blob/e7dd2e6b54aa20d9a820aa11598a020e04ff9aa1/java/dynamiccolor/ColorSpec2025.java#L1961-L2017) retain the source hue for primary. The Phone profile requests chroma 48 in light appearance and 36 in dark appearance. It rotates secondary according to hue ranges. A purple seed yielding teal primary can be a version mismatch.

The [Java dispatcher](https://github.com/material-foundation/material-color-utilities/blob/e7dd2e6b54aa20d9a820aa11598a020e04ff9aa1/java/dynamiccolor/ColorSpecs.java#L23-L44) also includes 2026. Its [variant fallback](https://github.com/material-foundation/material-color-utilities/blob/e7dd2e6b54aa20d9a820aa11598a020e04ff9aa1/java/dynamiccolor/DynamicScheme.java#L212-L229) maps a request for 2026 Expressive to 2025. Verify the **effective** spec in the library and language you ship. Record the library version, spec, variant, platform, source, appearance and contrast in each visual fixture.

### Which variant fits the task?

**Material.** Google's [Java variant list](https://github.com/material-foundation/material-color-utilities/blob/e7dd2e6b54aa20d9a820aa11598a020e04ff9aa1/java/dynamiccolor/Variant.java#L19-L30) defines ten choices. The table follows the non-watch [2021 palette rules](https://github.com/material-foundation/material-color-utilities/blob/e7dd2e6b54aa20d9a820aa11598a020e04ff9aa1/java/dynamiccolor/ColorSpec2021.java#L1283-L1442), [2025 palette rules](https://github.com/material-foundation/material-color-utilities/blob/e7dd2e6b54aa20d9a820aa11598a020e04ff9aa1/java/dynamiccolor/ColorSpec2025.java#L1961-L2217) and [2026 CMF constructor](https://github.com/material-foundation/material-color-utilities/blob/e7dd2e6b54aa20d9a820aa11598a020e04ff9aa1/java/scheme/SchemeCmf.java#L29-L92). Compare the actual role generators when a one-line scheme description leaves the hue behavior ambiguous.

**Kepik.** The last column gives the desktop primary, secondary and tertiary roles at standard contrast in light appearance for the same `#704CB9` seed. These are measured examples after local contrast adjustments. A palette may share its primary with another choice and still differ significantly in tertiary or surface colors.

| English / French | Spec | What changes | Primary · Secondary · Tertiary |
|---|---:|---|---|
| Expressive / Expressive | 2025 | Retains the main hue while rotating supporting hues in steps according to the source hue. Useful for distinct accents on tinted surfaces. | `#664A9E` · `#4B5F3C` · `#40630E` |
| Tonal Spot / Ton sur ton | 2025 | A softer primary with restrained secondary chroma. Try this first when reading dominates. | `#615182` · `#5E566C` · `#764C69` |
| Vibrant / Vive | 2025 | Requests primary chroma 74. Inspect the gamut-mapped output before assuming a brighter color. | `#692DD1` · `#713DA1` · `#973153` |
| Neutral / Neutre | 2025 | Low chroma keeps a hint of source hue. Works well beside strongly colored content. | `#5C5861` · `#5C595D` · `#585773` |
| Rainbow / Arc-en-ciel | 2021 | Retains the main hue, shifts tertiary by +60° and removes chroma from neutral palettes. | `#63489C` · `#5C5569` · `#774C58` |
| Fruit Salad / Salade de fruits | 2021 | Shifts primary and secondary by −50°. Tertiary and neutral families retain the original hue. | `#005B96` · `#2D5B87` · `#614E88` |
| Fidelity / Fidélité | 2021 | Uses source hue and chroma for the primary family and a temperature-based complement for tertiary. Check individual roles before promising exact brand matching. | `#57329F` · `#5F517D` · `#654300` |
| Content / Contenu | 2021 | Shares the primary approach with Fidelity. The third hue comes from an analogous color, useful for a related accent. | `#57329F` · `#5F517D` · `#822364` |
| Monochrome / Monochrome | 2021 | Uses achromatic accents and surfaces. Keep the error family and distinguish outcomes with icons and words. | `#000000` · `#585858` · `#3B3B3B` |
| CMF / CMF | 2026 | Accepts a second source to steer the tertiary family. The values shown here use a single source. | `#643FAC` · `#61537E` · `#604991` |

**Try a two-color scheme.** Choose CMF in [the palette picker](../../../crates/kepik-desktop/src/preferences/palette.rs) and turn on **Use a second accent**. With the example seed and Lagoon (`#008993`) as the second source, tertiary changes from `#604991` to `#00646B` in light appearance and from `#AE95E3` to `#47B0BA` in dark appearance. Primary and secondary stay unchanged. With no second source, or two identical inputs, the tertiary palette requests 75% of the first source's chroma at the same hue. [CMF role calculations](https://github.com/material-foundation/material-color-utilities/blob/e7dd2e6b54aa20d9a820aa11598a020e04ff9aa1/java/dynamiccolor/ColorSpec2026.java#L765-L841) can also use source tone, so construct the complete two-source scheme before resolving any roles.

**A subtle dependency.** A second source can change the error hue as well. In the [reference CMF decision table](https://github.com/material-foundation/material-color-utilities/blob/e7dd2e6b54aa20d9a820aa11598a020e04ff9aa1/java/scheme/SchemeCmf.java#L70-L107), a primary hue above 272° requests error hue 32° when the tertiary hue is greater than 12° and at most 28°. Outside that tertiary interval it requests 16°. These are requested hue angles. Resolve them to sRGB before measuring contrast. Refresh every dependent role when the person changes either input.

The picker paints primary on the left, secondary on the upper right and tertiary on the lower right. A check uses the preview's own on-primary ink. It caches the resolved samples for one combination of source colors, appearance and contrast. Switching variants, focusing a choice or changing motion preferences can reuse those samples. The second accent stays saved when leaving CMF and has no effect on the other nine choices.

## Build a scheme

**Material.** [Material Color Utilities](https://github.com/material-foundation/material-color-utilities) (MCU) can quantize an image and score candidate colors. If the OS already supplies a resolved Material scheme, use its roles directly. On Android 12 and newer, [dynamic light and dark schemes](https://developer.android.com/develop/ui/compose/designsystems/material3#dynamic_color_schemes) can come from the system. Keep a designed light and dark fallback. Feeding an already resolved primary back into a generator can rotate or recolor the scheme a second time.

When the input is a single opaque sRGB seed, the useful mental model is

```text
seed → HCT → family palettes → roles and contrast constraints → component states
```

1. **Measure the seed.** [HCT](https://github.com/material-foundation/material-color-utilities/blob/e7dd2e6b54aa20d9a820aa11598a020e04ff9aa1/java/hct/Hct.java#L22-L58) combines CAM16 hue, CAM16 chroma and CIE L* tone. Hue wraps around 360°. Chroma describes colorfulness and has no universal percentage ceiling. Tone goes from 0 at black to 100 at white. An HSL lightness value cannot stand in for L*.
2. **Generate the families.** Primary, secondary and tertiary carry accents. Neutral and neutral variant support surfaces, text and boundaries. Error has its own palette. [The 2025 error rules](https://github.com/material-foundation/material-color-utilities/blob/e7dd2e6b54aa20d9a820aa11598a020e04ff9aa1/java/dynamiccolor/ColorSpec2025.java#L2191-L2217) choose hue and chroma according to source, variant and platform. A universal hard-coded red loses that behavior.
3. **Distinguish a key color from a role.** A tonal palette requests a particular hue and chroma at different tones. For a hue/chroma request, MCU's [key-color search](https://github.com/material-foundation/material-color-utilities/blob/e7dd2e6b54aa20d9a820aa11598a020e04ff9aa1/java/palettes/TonalPalette.java#L144-L198) starts around tone 50 and looks for a representative that can realize the requested chroma. The key color can differ from both the seed and the button fill. Near black or white, the [HCT solver](https://github.com/material-foundation/material-color-utilities/blob/e7dd2e6b54aa20d9a820aa11598a020e04ff9aa1/java/hct/HctSolver.java) may reduce chroma to stay in gamut. Check the returned sRGB values.
4. **Resolve roles together.** A role can depend on its background, a second background, a contrast curve or a required tone separation from another role. [Tone delta pairs](https://github.com/material-foundation/material-color-utilities/blob/e7dd2e6b54aa20d9a820aa11598a020e04ff9aa1/java/dynamiccolor/ToneDeltaPair.java) preserve hierarchy between related colors. [Contrast curves](https://github.com/material-foundation/material-color-utilities/blob/e7dd2e6b54aa20d9a820aa11598a020e04ff9aa1/java/dynamiccolor/ContrastCurve.java) give targets at levels −1, 0, 0.5 and 1, with interpolation between them. For instance, [2025 Phone onPrimary](https://github.com/material-foundation/material-color-utilities/blob/e7dd2e6b54aa20d9a820aa11598a020e04ff9aa1/java/dynamiccolor/ColorSpec2025.java#L697-L709) uses [targets of 6, 6, 7 and 11](https://github.com/material-foundation/material-color-utilities/blob/e7dd2e6b54aa20d9a820aa11598a020e04ff9aa1/java/dynamiccolor/ColorSpec2025.java#L1746-L1768) against primary. A level of 0.5 is a curve input. It says nothing about a 50% opacity.

**Review.** Resolve the scheme again when any input changes. Cache the result across paint frames. Invalidate retained rich text, tinted icons and cached previews that captured the old roles. Keep the user's choice of *System* separate from the most recent system value so that future changes propagate. Resolve fixed accent and fixed light/dark preferences independently.

## Choose a role pair

**Material.** Read the [role guide](https://m3.material.io/styles/color/roles) and the [ColorScheme property definitions](https://github.com/androidx/androidx/blob/dbf22052e19d295ff062b59c100e7a8f41626f32/compose/material3/material3/src/commonMain/kotlin/androidx/compose/material3/ColorScheme.kt#L48-L140) as a map from the surface under the content to the ink above it. In this chapter, *ink* includes text and meaningful symbols.

| Purpose | Background | Ink | Example |
|---|---|---|---|
| Dominant action | `primary` | `onPrimary` | Send |
| Lower-emphasis branded area | `primaryContainer` | `onPrimaryContainer` | A highlighted project summary |
| Complementary action | `secondary` | `onSecondary` | A secondary filled control when its component calls for it |
| Tonal action or persistent selection | `secondaryContainer` | `onSecondaryContainer` | Selected model with a check |
| Distinct supporting emphasis | `tertiary` or `tertiaryContainer` | `onTertiary` or `onTertiaryContainer`, respectively | A special category cue |
| Failure | `error` or `errorContainer` | `onError` or `onErrorContainer`, respectively | A failure notice with a label and icon |
| Reading and grouping | `surface` or a `surfaceContainer*` | `onSurface`, then `onSurfaceVariant` for supporting text | Title and model ID |
| Deliberately inverted surface | `inverseSurface` | `inverseOnSurface`, with `inversePrimary` for an action | A transient message |

For intentional continuity across appearances, consider a fixed family such as `primaryFixed` or the stronger `primaryFixedDim`, paired with `onPrimaryFixed` or `onPrimaryFixedVariant`. These roles preserve tone across modes. Test them against both surrounding surfaces. Use `outline` where a boundary carries meaning and `outlineVariant` for decorative separation.

**Kepik.** In [the desktop theme](../../../crates/kepik-desktop/src/design/color.rs), `accent` and `on_accent` mean the secondary **container** pair. `tint` holds the raw seed. `text` and `muted` represent the on-surface roles. `control_outline` is the stronger boundary and `outline` the decorative one. Look up these aliases before porting a component.

### A custom success role

**Material.** Start from the meaning of the new color. [Custom color guidance](https://m3.material.io/styles/color/advanced/define-new-colors) and MCU's [harmonization function](https://github.com/material-foundation/material-color-utilities/blob/e7dd2e6b54aa20d9a820aa11598a020e04ff9aa1/java/blend/Blend.java#L30-L50) support bringing a custom hue closer to the source. The function turns the custom hue halfway toward the source along the shorter arc, capped at 15°. This step does not set contrast.

**Kepik.** Success starts from `#196449`, harmonizes toward the seed and takes the generated error tone as an emphasis reference. The foreground then goes through readability checks against neutral surfaces. Monochrome uses on-surface ink for success. In every scheme, include a check and a success label. A success banner would need its own tested container and foreground. Reusing the foreground as a fill with white type would create an untested pair. Keep brand marks in their approved colors or approved monochrome versions.

## Separate surfaces, elevation and scrims

**Material.** Start with [surface roles](https://github.com/androidx/androidx/blob/dbf22052e19d295ff062b59c100e7a8f41626f32/compose/material3/material3/src/commonMain/kotlin/androidx/compose/material3/ColorScheme.kt#L75-L119). Use the lowest, low, regular, high and highest containers to stage emphasis. In a typical light scheme, higher emphasis means a darker container. Dark schemes reverse that progression. `surfaceBright` and `surfaceDim` explicitly request brightness or dimness. The five container names do not prescribe five nested panels.

| Decision | Implementation |
|---|---|
| A component defines a surface token | Apply that role once. The [dialog tokens](https://github.com/androidx/androidx/blob/dbf22052e19d295ff062b59c100e7a8f41626f32/compose/material3/material3/src/commonMain/kotlin/androidx/compose/material3/tokens/DialogTokens.kt) specify a high surface container. |
| A toolkit computes tonal elevation from plain `surface` | Let the toolkit apply its tint. [Compose's formula](https://github.com/androidx/androidx/blob/dbf22052e19d295ff062b59c100e7a8f41626f32/compose/material3/material3/src/commonMain/kotlin/androidx/compose/material3/ColorScheme.kt#L1160-L1165) uses zero tint at 0 dp and `(4.5 × ln(dp + 1) + 2) / 100` otherwise. At 3 dp that is about 8.24%. Avoid tinting an already resolved container again. |
| A physical overlap needs a shadow | Set shadow elevation separately. [Material elevation levels](https://github.com/androidx/androidx/blob/dbf22052e19d295ff062b59c100e7a8f41626f32/compose/material3/material3/src/commonMain/kotlin/androidx/compose/material3/tokens/ElevationTokens.kt) use 0, 1, 3, 6, 8 and 12 dp. A shadow cannot substitute for a required control outline. |
| A blocking dialog opens | Draw one [scrim](https://github.com/androidx/androidx/blob/dbf22052e19d295ff062b59c100e7a8f41626f32/compose/material3/material3/src/commonMain/kotlin/androidx/compose/material3/tokens/ScrimTokens.kt) behind the dialog. The referenced token uses 32% opacity. Keep dialog content opaque and isolate focus and pointer input from the background. |

**Review.** A scrim can obscure irrelevant content while a dialog is active. If the user still needs a filename or command to decide, repeat that information inside the dialog. Stacking two 32% scrims produces about 54% opacity and can hide context unintentionally.

## Resolve the interaction

**Material.** Choose the base pair first. Then paint a state layer clipped to the target, underneath its content. Use the component's state-layer color. [Filled buttons](https://github.com/androidx/androidx/blob/dbf22052e19d295ff062b59c100e7a8f41626f32/compose/material3/material3/src/commonMain/kotlin/androidx/compose/material3/tokens/FilledButtonTokens.kt) use the primary pair and [filled tonal buttons](https://github.com/androidx/androidx/blob/dbf22052e19d295ff062b59c100e7a8f41626f32/compose/material3/material3/src/commonMain/kotlin/androidx/compose/material3/tokens/FilledTonalButtonTokens.kt) the secondary container pair. [AndroidX state tokens](https://github.com/androidx/androidx/blob/dbf22052e19d295ff062b59c100e7a8f41626f32/compose/material3/material3/src/commonMain/kotlin/androidx/compose/material3/tokens/StateLayerTokens.kt#L21-L26) give the following reference opacities.

| Interaction | Layer | Additional cue |
|---|---:|---|
| Rest | 0% | Persistent selection stays visible |
| Hover | 8% | Cursor and target bounds |
| Focus | 10% | Independently visible focus indicator |
| Press | 10% | Press feedback or ripple where supported |
| Drag | 16% | Movement and destination feedback |

**Kepik.** The [shared interaction painter](../../../crates/kepik-desktop/src/design.rs) uses one layer. Focus takes precedence, otherwise the stronger animated hover or press opacity wins. A separate inset ring marks keyboard focus. A selected row keeps its check and container when the pointer leaves. A focused neighboring row gets a ring without taking selection.

**Disabled controls.** Use the exact component and release tokens. In the [pinned filled-button tokens](https://github.com/androidx/androidx/blob/dbf22052e19d295ff062b59c100e7a8f41626f32/compose/material3/material3/src/commonMain/kotlin/androidx/compose/material3/tokens/FilledButtonTokens.kt#L121-L123), the disabled container uses 10% on-surface and label or icon 38% on-surface. Apply each opacity to its intended layer. Fading the entire subtree again can make the label illegible. Kepik uses egui's disabled UI treatment with local surface roles. Disable activation by pointer, keyboard and accessibility action, expose the unavailable state and keep any explanation outside the faded area. Read-only information that people still need should stay legible.

## One seed in two appearances

**Kepik, measured.** The [system fallback](../../../crates/kepik-desktop/src/system_theme.rs) is `#704CB9`, approximately H301.51°, C57.67, T41.40. The following values come from the repository's [locked](../../../Cargo.lock) `material-colors 0.5.0` implementation, using standard contrast. The desktop uses the MCU Phone profile as its non-watch reference. Platform libraries and different revisions can produce different bytes.

```rust
use material_colors::{
    color::Rgb,
    dynamic_color::{DynamicScheme, Platform, SpecVersion, Variant},
    scheme::Scheme,
};

for dark in [false, true] {
    let raw: Scheme = DynamicScheme::from_spec(
        Rgb::new(112, 76, 185).into(),
        Variant::Expressive,
        dark,
        Some(0.0),
        Platform::Phone,
        SpecVersion::Spec2025,
    ).into();
    let p = raw.primary;
    println!("dark={dark} primary=#{:02X}{:02X}{:02X}", p.red, p.green, p.blue);
}
```

The loop prints the raw primary in each appearance. For this hue, the secondary rotation is −165°, yielding about 136.51°. The primary key becomes `#8368BE` in light appearance and `#806DA8` in dark appearance. Derive roles from the scheme before applying local guards.

| Checkpoint | Light | Dark |
|---|---|---|
| Raw 2021 Expressive primary for comparison | `#006B5D` | `#77D7C4` |
| Raw 2025 Expressive primary | `#6B4FA3` | `#CCB6F7` |
| Final surface / text | `#FEF7FF` / `#382B54` | `#100C1A` / `#EDE0FF` |
| Final primary / on primary | `#664A9E` / `#FDF7FF` | `#CCB6F7` / `#443269` |
| Final secondary container / its ink | `#E0F8CA` / `#4C603D` | `#1E2916` / `#9BA88E` |
| Final surface containers from lowest through highest | `#FFFFFF`, `#F9F1FF`, `#F4EAFF`, `#EFE3FF`, `#EADDFF` | `#000000`, `#161022`, `#1D162B`, `#231B34`, `#2A213D` |
| Success foreground | `#036558` | `#62AFA0` |

**Why did the light primary change?** Kepik also uses primary as ink on neutral surfaces. A 10% layer of `#382B54` over `#EADDFF` gives `#D8CBEE` in the test model. Raw primary on that surface gives 4.186 to 1. The local tone search finds `#664A9E`, giving 4.508 to 1. This is a narrow pass. Check actual renderer output around the threshold. In dark appearance the original primary already clears the check.

The [appearance settings](../../../crates/kepik-desktop/src/preferences.rs) expose all ten variants independently from Standard, Medium and High contrast, mapped to 0, 0.5 and 1. At the two higher settings Kepik targets 7 to 1 for selected foreground roles on a pressed neutral surface. For example, dark Fidelity at high contrast yields only 6.986 to 1 for white on the original highest container after the state layer. Kepik adjusts that container's tone when the ink alone cannot reach the target. The interactive pair guard still targets 4.5 to 1. Verify individual pairings before claiming a higher threshold everywhere.

## Check the result

**Accessibility.** Under [WCAG 2.2 text contrast](https://www.w3.org/WAI/WCAG22/Understanding/contrast-minimum.html), normal text needs 4.5 to 1 at AA and qualifying large text needs 3 to 1. Use 4.5 for ordinary control labels. [Non-text contrast](https://www.w3.org/WAI/WCAG22/Understanding/non-text-contrast.html) requires 3 to 1 against adjacent colors for required visual cues such as control boundaries, state marks and focus indicators. Inactive controls have exceptions. Also check [focus visibility](https://www.w3.org/WAI/WCAG22/Understanding/focus-visible.html) and [color-independent meaning](https://www.w3.org/WAI/WCAG22/Understanding/use-of-color.html).

**Review.** Composite translucent layers in the renderer's blending space first. For the opaque sRGB endpoints in the Kepik tests, `lerp_to_gamma` approximates a uniform state wash by interpolating encoded channels and rounding to 8 bits. Linearize the resulting sRGB colors for the [relative luminance calculation](https://www.w3.org/TR/WCAG22/#dfn-relative-luminance). Keep full precision until after the comparison.

```text
channel = byte / 255
linear  = channel / 12.92                         when channel ≤ 0.04045
          ((channel + 0.055) / 1.055) ^ 2.4        otherwise
Y       = 0.2126 × linearR + 0.7152 × linearG + 0.0722 × linearB
ratio   = (max(Y1, Y2) + 0.05) / (min(Y1, Y2) + 0.05)
```

For the light filled button, the red channel under pressure is `round(0.90 × 102 + 0.10 × 253) = 117`. The three channels yield `#755BA8`. Its luminance is 0.140912 and the label's is 0.946242. The ratio is `(0.946242 + 0.05) / (0.140912 + 0.05) ≈ 5.218`.

| Tested content | Rest | Hover | Press |
|---|---:|---:|---:|
| Light primary button | 6.558 | 5.441 | 5.218 |
| Dark primary button | 6.087 | 5.406 | 5.268 |
| Light selected model | 6.053 | 5.430 | 5.280 |
| Dark selected model | 6.059 | 5.292 | 5.071 |
| Counterexample with `#737373` on white, using the gray as the layer | 4.742 | 4.311 | 4.198 |

**Diagnosis.** The counterexample passes only at rest. Adjust the foreground tone and recompute the layer using the new ink. If even black or white cannot clear the threshold in every state, move the fill tone too. A different failure occurs when a selected row inherits `onPrimary` from the last button. On the light secondary container above, `#FDF7FF` achieves only 1.080 to 1. Restoring `onSecondaryContainer` fixes the pairing without changing the theme.

### Verify a port against a reference

Compare semantic names and 8-bit RGB values **before** local contrast floors, state layers and custom colors. A single screenshot cannot tell you whether the problem was the source, the palette, a role, a renderer or a local override. Pin both implementations and save the complete input tuple for every mismatch. Use the same specification and platform on both sides.

1. Make a deterministic set of inks. Include black, white, values one step away, grays around midtone, a saturated hue sweep, muted colors, the system fallback and the product swatches. Include the same and a different second color for CMF.
2. Expand across variants, light and dark, and every supported contrast level. For a test with 96 unique sources, ten variants, one extra CMF pairing, two appearances and three contrast values, expect `96 × 11 × 2 × 3 = 6,336` schemes. At 49 roles per scheme the comparison has 310,464 cells.
3. Emit rows as `source / variant / appearance / contrast / second / role → #RRGGBB`. Compare keys, counts and values. Sort by key before hashing. Never compare colors from a different role simply because they look alike.
4. Diagnose a mismatch in this order. Check the effective spec and palette, inspect requested tone and chroma before solving HCT, check gamut mapping and rounding, then inspect the final encoded color. A near-zero negative L* can trigger a fallback meant for an invalid tone. A very pale yellow can follow a special path. Fix the rule, then repeat the whole set.
5. Test the final role pairs again after the product applies its accessibility policy. Matching a generator by itself cannot guarantee a legible interaction.

**Useful counterexamples.** These values refer to [MCU Java e7dd2e6](https://github.com/material-foundation/material-color-utilities/tree/e7dd2e6b54aa20d9a820aa11598a020e04ff9aa1/java), Phone, light appearance and standard contrast, before product adjustments.

| Input and role | Expected | What it exercises |
|---|---|---|
| `#688D39` · Vibrant 2025 · surface | `#FCFFDE` | Check the neutral palette hue after rotation. Yellow tone 99 uses the per-channel rounded midpoint of tones 98 and 100. See [TonalPalette](https://github.com/material-foundation/material-color-utilities/blob/e7dd2e6b54aa20d9a820aa11598a020e04ff9aa1/java/palettes/TonalPalette.java#L75-L99). |
| `#EAFF00` · Neutral 2025 · inverse primary | `#FEFDF4` | The primary palette can hit the same exception on the inverse surface. Resolve the requested tone before applying the midpoint. |
| `#000000` · Fidelity or Content 2021 · on primary container | `#848484` | The initial foreground and the contrast adjustment use different stages of the background calculation. Clamp floating-point noise at the black boundary. See [foreground selection](https://github.com/material-foundation/material-color-utilities/blob/e7dd2e6b54aa20d9a820aa11598a020e04ff9aa1/java/dynamiccolor/ColorSpec2021.java#L426-L442). |

Kepik keeps the compatibility adjustments in [resolve_roles](../../../crates/kepik-desktop/src/design/color.rs). Recheck them when the dependency changes. Remove a workaround only when its counterexample and the broader comparison still agree with the reference.

### Release checks

- Exercise black, white, almost gray, saturated yellow, blue and real user accents in both appearances. Include all exposed contrast settings. Change the system accent while an override is active, then switch back to System.
- Inspect rest, hover, press, keyboard focus, selected plus focus, disabled and any drag state. Sample animation midpoints. Simultaneously fading two opposite foreground/background pairs can make both gray in the middle.
- Read the UI without color. Confirm a selected model has a check, an error has a description and a focused control has a persistent indicator. Confirm the same states in the accessibility tree.
- Compare the generated scheme, the product-adjusted roles and the composited pixels separately. Sample flat fills away from antialiased edges. For text, use the authored foreground and the actual background behind the glyphs. A ratio of 4.499 fails a 4.5 threshold.
- In Kepik, run `cargo test --locked -p kepik-desktop design::color::tests` and `cargo test --locked -p kepik-desktop preferences::palette::tests`. The [role tests](../../../crates/kepik-desktop/src/design/color.rs) check 600 combinations of ten seeds, ten variants, two appearances and three contrast levels, plus two-source CMF and state-layer counterexamples. The [picker tests](../../../crates/kepik-desktop/src/preferences/palette/tests.rs) exercise cache invalidation, saved choices and accessibility actions. Still inspect rendered frames for a wrong role, a clipped focus ring or a different compositor.
