# Shape, spacing and elevation

[Guide](README.md) · [Layout](layout.md) · [Color](color.md) · [Motion](motion.md) · [Interaction](interaction.md)

Cover the labels and remove the color from a settings page. Can you still find the groups, the currently lifted object and the edge where the page meets a panel? Use distance to establish relationships, contours to show ownership and depth to explain overlap. Restore labels, state marks and contrast before judging usability.

## Choose the smallest useful intervention

| Problem | First move | Check |
| --- | --- | --- |
| A caption appears to describe the next item | Reduce the gap to its own title, then increase the gap between items | Association survives a two-line title |
| Several actions form one choice | Give the group one silhouette with smaller facing corners | Each action still has a separate target and focus indicator |
| A panel appears detached from the edge it slides out of | Square the attached edge and round the exposed corners | The correct edge changes in a mirrored layout |
| A person cannot tell what they are dragging | Lift the moving object and expose its destination | The source location remains legible after pickup |
| An important opening state lacks identity | Try one distinctive contour around a meaningful image or symbol | The focal action remains easy to find |
| Everything looks like a button | Flatten passive surfaces and remove repeated borders | Interactive affordances remain visible without hover |

These are design heuristics. Check the [component's own rules](components/README.md) before substituting a generic radius, gap or shadow.

## Give each distance an owner

[Material spacing](https://m3.material.io/styles/spacing) separates **padding** inside a boundary, a **gap** between siblings and a **margin** outside a component. Assign each gap to one parent. When a list owns the row gap, adjacent rows each adding a bottom and top margin can triple the intended distance. Resolve horizontal and vertical values independently. Use leading and trailing in the reading direction, top and bottom on the vertical axis.

### Read the scale

[Spacing tokens](https://m3.material.io/styles/spacing/tokens) use `md.sys.measurement.space100` for 8 dp. The suffix is a percentage of that base. Material documents this token system for Compose. On other platforms, give the same relationships local semantic names and convert through the host's density system. Use these conversions as a scale reference. Check the installed toolkit before assuming a symbol is exposed.

| Suffix after `space` | Distance in dp | Example product use |
| --- | --- | --- |
| 0, 25, 50, 75 | 0, 2, 4, 6 | Flush edges, connected seams, small internal relationships |
| 100, 125, 150, 175, 200 | 8, 10, 12, 14, 16 | Icon gaps, row padding, aligned text insets |
| 250, 300, 400, 450 | 20, 24, 32, 36 | Section separation and outer margins |
| 500, 600, 700, 800, 900 | 40, 48, 56, 64, 72 | Larger breaks between independent regions |

Start with 8 dp multiples. Use smaller increments for nested content and optical corrections. If a repeatable product need calls for 18 dp, the [extension convention](https://m3.material.io/styles/spacing/tokens) gives `space225` because `8 × 2.25 = 18`. Record the need. Keep component attributes such as `search.margin.leading` separate from the underlying value so only the relevant distances adapt.

**Worked example.** [Applying spacing](https://m3.material.io/styles/spacing/applying-spacing) lets the outside margin change while padding and gaps stay stable. Take a 360 dp-wide window. Use a search surface with 24 dp margins at rest and 12 dp when focused. These example contents add 16 dp padding at each edge, two 24 dp glyphs and two 8 dp gaps.

```text
available width = 360 − 2 × margin
text width      = available width − 2 × 16 − 2 × 24 − 2 × 8
rest            = 312 − 96 = 216 dp
focused         = 336 − 96 = 240 dp
```

This first pass measures visible content. If each icon needs an independent 48 dp hit box, the simple version above leaves only 8 dp between icon and text, short of the 12 dp needed on that side. Reserve 48 dp action slots at both edges and 4 dp from each slot to the editor. The resulting text widths are 208 and 232 dp. Verify the caret, clear action and editor have disjoint targets. For a decorative leading icon, omit its separate target and let the field own the space. See [target sizing](interaction.md#size-the-usable-region).

## Choose corners from the final bounds

Use [shape principles](https://m3.material.io/styles/shape/overview-principles) and the [corner scale](https://m3.material.io/styles/shape/corner-radius-scale). The table maps the [AndroidX shape tokens](https://github.com/androidx/androidx/blob/dbf22052e19d295ff062b59c100e7a8f41626f32/compose/material3/material3/src/commonMain/kotlin/androidx/compose/material3/tokens/ShapeTokens.kt) to the [Kepik helpers](../../../crates/kepik-desktop/src/design/shape.rs). Values are dp in Compose. Kepik uses egui logical points.

| AndroidX corner token | Radius | Kepik |
| --- | ---: | --- |
| `CornerNone` | 0 | `0` |
| `CornerExtraSmall` | 4 | `XS` |
| `CornerSmall` | 8 | `SMALL` |
| `CornerMedium` | 12 | `MEDIUM` |
| `CornerLarge` | 16 | `LARGE` |
| `CornerLargeIncreased` | 20 | `LARGE_PLUS` |
| `CornerExtraLarge` | 28 | `XL` |
| `CornerExtraLargeIncreased` | 32 | `XL_PLUS` |
| `CornerExtraExtraLarge` | 48 | `XXL` |
| `CornerFull` | Half the shorter side | `full(height)` for horizontal controls |

**Full is relative.** A 120 × 40 control has radius 20. A 40 × 40 control becomes a circle. A tall 40 × 120 control still needs radius 20. Use the shorter dimension when either orientation is possible. [Compose CircleShape](https://developer.android.com/reference/kotlin/androidx/compose/foundation/shape/package-summary#CircleShape%28%29) uses 50% corner sizing. In CSS, setting `border-radius` to `50%` on a wide rectangle yields an ellipse. For a horizontal capsule use a sufficiently large circular length and let [overlap resolution](https://www.w3.org/TR/css-backgrounds-3/#corner-overlap) constrain it.

### Construct a group

Describe corners in logical order `topStart, topEnd, bottomEnd, bottomStart`. Resolve to physical corners once, after layout direction and wrapping. The following **example** uses 16 for an outside corner and 4 for a seam.

| Vertical group | Corners | Reason |
| --- | --- | --- |
| Sole item | `16 16 16 16` | It owns both ends |
| First | `16 16 4 4` | Its lower edge faces a sibling |
| Middle | `4 4 4 4` | Both edges are internal |
| Last | `4 4 16 16` | It closes the group |

Recompute ends after filtering, inserting a section heading or wrapping a horizontal group. Base them on the logical group, including off-screen items. Virtualization alone should never turn a middle row into the first. Apply the same outline to the fill, content clip, state layer and border. Reserve room for focus. Keep target bounds fixed during a press.

### Fit and nest geometry

For circular corners on a custom rectangle, each adjacent pair must fit its edge. One portable policy follows [CSS corner overlap](https://www.w3.org/TR/css-backgrounds-3/#corner-overlap). For each edge with a positive sum of endpoint radii, divide its length by that sum. Multiply **all** radii by the smallest of those ratios and 1. This preserves proportions. Frameworks can resolve collisions differently.

**Example.** A 60 × 40 box requests top radii 32 and bottom radii 16. The limiting pair is on each side, where `40 / (32 + 16) = 5/6`. The adjusted radii are approximately 26.67 and 13.33. Keep fractional values until painting. Integer rounding can cause an extra pixel of overlap, so check the final edge sums again.

For matching concentric corners, a uniformly inset child starts at `max(0, outerRadius − inset)`. An outer radius of 28 and a 12-unit inset give a child radius of 16. Include border thickness in the measured inset. [CSS corner shaping](https://www.w3.org/TR/css-backgrounds-3/#corner-shaping) illustrates this relationship. Different horizontal and vertical insets can require elliptical inner corners. Independent objects may have their own shapes.

## Choose a silhouette and a morph

The [AndroidX MaterialShapes library](https://github.com/androidx/androidx/blob/dbf22052e19d295ff062b59c100e7a8f41626f32/compose/material3/material3/src/commonMain/kotlin/androidx/compose/material3/MaterialShapes.kt) defines 35 normalized rounded polygons in this revision. The [public API catalog](https://developer.android.com/reference/kotlin/androidx/compose/material3/MaterialShapes) shows the available names. Check the dependency version. A theme's [corner shapes](https://github.com/androidx/androidx/blob/dbf22052e19d295ff062b59c100e7a8f41626f32/compose/material3/material3/src/commonMain/kotlin/androidx/compose/material3/Shapes.kt) and this polygon library solve different geometry problems.

| Need | Candidates to try | Guardrail |
| --- | --- | --- |
| Stable frame for a photo or illustration | `Arch`, `Oval`, `Pill` | Keep faces and essential details within the clip |
| Recognizable emphasis around a small symbol | `Gem`, `Cookie6Sided`, `Clover4Leaf` | Inspect the smallest interior width before placing an icon |
| A brief expressive change of state | `SoftBurst`, `Sunny`, `Flower` | Keep the result readable after motion stops |
| Dense labels and editable text | Ordinary corner-based container | Preserve a predictable reading and caret area |

**Choose the calculation.** When only corner radii change, interpolate the corresponding corners. For a change in outline features, use [Material shape morphs](https://m3.material.io/styles/shape/shape-morph) and the [Compose polygon and morph guide](https://developer.android.com/develop/ui/compose/graphics/draw/shapes). [CornerRounding](https://developer.android.com/reference/kotlin/androidx/graphics/shapes/CornerRounding) separates radius from smoothing. Zero smoothing uses a circular arc. Increasing smoothing toward 1 gives more of the transition to the curves on either side.

### Worked polygon transition

Suppose a compact favorite control changes from a circle to a six-lobed frame. Keep the star, accessible name, selected state and hit region independent of the frame. The following is renderer-neutral pseudocode using AndroidX names for the endpoints.

```text
on endpoint change
    morph = Morph(MaterialShapes.Circle, MaterialShapes.Cookie6Sided)

on draw
    t = clamp(currentSpatialProgress, 0, 1)
    path = morph.toPath(progress = t)
    side = min(slot.width, slot.height) − 2 × safeInset
    if side > 0
        map each point p to slot.center + side × (p − (0.5, 0.5))
        fill the transformed path
    draw the symbol at its stable optical center
```

[Normalized polygons](https://developer.android.com/reference/kotlin/androidx/graphics/shapes/RoundedPolygon) fit a unit square. Keep one uniform transform throughout. Re-fitting the bounds of each intermediate frame can make the design pulse. For rotation, reserve the maximum rotating bounds and inspect intermediate contours. For custom paths, align winding, start feature and corresponding landmarks before interpolation. A naïve vertex pairing can twist the contour. Use a path-aware morph or simplify the transition if the shapes have incompatible holes or disconnected regions.

Inspect progress at 0, 0.25, 0.5, 0.75 and 1, plus the point where a fast reversal occurs. Check self-intersections, clipping, perceived weight and icon clearance. Retarget from the current state and preserve velocity where possible. With reduced motion, show the selected endpoint immediately. See [motion and interruption](motion.md).

## Use depth to explain overlap

[Material elevation](https://m3.material.io/styles/elevation/overview) uses a small scale. The [token reference](https://m3.material.io/styles/elevation/tokens) and [AndroidX values](https://github.com/androidx/androidx/blob/dbf22052e19d295ff062b59c100e7a8f41626f32/compose/material3/material3/src/commonMain/kotlin/androidx/compose/material3/tokens/ElevationTokens.kt) give levels 0 through 5 as **0, 1, 3, 6, 8 and 12 dp**. An elevation value describes depth. Shadow blur and offset depend on the renderer.

[Apply elevation](https://m3.material.io/styles/elevation/applying-elevation) by component and state. These references use **levels** from the pinned Compose tokens. A token for a dragged state does not enable dragging.

| Component | Rest | Focus | Press | Hover | Drag |
| --- | ---: | ---: | ---: | ---: | ---: |
| [Filled card](https://github.com/androidx/androidx/blob/dbf22052e19d295ff062b59c100e7a8f41626f32/compose/material3/material3/src/commonMain/kotlin/androidx/compose/material3/tokens/FilledCardTokens.kt) | 0 | 0 | 0 | 1 | 3 |
| [Elevated card](https://github.com/androidx/androidx/blob/dbf22052e19d295ff062b59c100e7a8f41626f32/compose/material3/material3/src/commonMain/kotlin/androidx/compose/material3/tokens/ElevatedCardTokens.kt) | 1 | 1 | 1 | 2 | 4 |
| [Primary floating action button](https://github.com/androidx/androidx/blob/dbf22052e19d295ff062b59c100e7a8f41626f32/compose/material3/material3/src/commonMain/kotlin/androidx/compose/material3/tokens/FabPrimaryTokens.kt) | 3 | 3 | 3 | 4 | — |

The elevated card moves from 1 dp at rest to 3 dp on hover and 8 dp during a drag. A press can return to the resting level while a state layer confirms the input. Avoid assigning a larger shadow to every selected or pressed object.

**Keep four decisions separate.** A tonal surface identifies the plane. A shadow suggests separation from what lies behind it. Drawing order determines which object appears on top. Input routing decides which one receives the action. In [Compose Surface](https://developer.android.com/reference/kotlin/androidx/compose/material3/Surface.composable), shadow elevation leaves the drawing order unchanged. See [surface roles and scrims](color.md#separate-surfaces-elevation-and-scrims) for tonal elevation and [modal behavior](interaction.md#design-keyboard-and-desktop-behavior) for input isolation.

## Read the Kepik implementation

These are local adaptations. Check them against the active revision before extending them.

- [Shared controls](../../../crates/kepik-desktop/src/design.rs) use 8 × 6 item spacing by default. [Corner helpers](../../../crates/kepik-desktop/src/design/shape.rs) use a 2-point group gap and round interpolated radii to bytes. A 40-point button goes from 20 to 8 when pressed. Stop starts at 16 and moves toward full. The helper for full corners assumes width at least equal to height.
- [Preference choices](../../../crates/kepik-desktop/src/preferences.rs) keep outer ends full. Interior corners move from 8 toward full on selection and toward 4 on press. The helper resolves physical left and right ends. Check the visual order before applying it to mirrored controls.
- [The composer](../../../crates/kepik-desktop/src/workspace.rs) tightens its upper corners from 32 toward 20 on focus. The lower corners remain 28 and 32. A translated tonal shape underneath suggests lift. Its offset has no direct mapping to a Material elevation level.
- [The waiting indicator](../../../crates/kepik-desktop/src/design/motion.rs) samples four local radial contours on 72 rays. This works for silhouettes with one boundary point per ray about the center. A general polygon with holes requires a different tessellation strategy.

**Review at real scale.** Test a single row, two rows, a long scrolled group, a filtered list and a wrapped group. Repeat at fractional display scaling and in both directions. Check for doubled gaps, hairline cracks, clipped focus rings and shadows cut by a scroll parent. Compare rest, press and reversal frames. If disabling all shadows makes the task impossible, strengthen the boundary or hierarchy that carried the meaning.
