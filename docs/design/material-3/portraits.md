# Subagent portraits in Kepik

These are Kepik design decisions. For the general principles see [shape](shape.md), [motion](motion.md) and [color](color.md).

## Keep identity stable

Use the parent session ID and the original zero-based spawn ordinal in every view. Filtering, sorting, retrying a render, switching theme and completing a task must preserve identity. Display the recorded name when one exists. For new agents, give nearby siblings different initials and introduce family names when the given names run out. Keep the name as accessible text and show status separately. A face should never be the only indication that an agent needs help.

The portrait has three layers. A broad silhouette and a readable expression distinguish nearby siblings. A deterministic recipe varies the contour, proportions, gaze and stroke. Color adds recognition across a busy conversation. In monochrome use the paired primary roles and verify that the first two layers still work. Keep the full ordinal in the recipe even when cycling through a finite set of expressions. A unique seed cannot guarantee visually unique pixels.

## Draw at the size people see

- Work in local radii. Fit the face to the inscribed area of the outline and reserve room for antialiasing. Check the narrowest arms of a spark and the point of a diamond.
- Measure the bottom of the eyes including lens rims, rounded stroke caps or the visor. Measure the highest point of the mouth including the nose. Keep at least 0.13 radii or 1.65 logical points of separation, whichever is larger. Split missing space equally between both features. Leave faces with enough room alone.
- Hide delicate details at small radii. Compare identical seeds at 68 and 38 points, then inspect the actual compact strip and conversation card. Hold the interaction target steady while the portrait responds to hover or keyboard focus. Preserve feedback with motion disabled.

## Verify a change

Run `cargo test --locked -p kepik-desktop agent_mark::tests` and `cargo test --locked -p kepik-types subagent_name`. Review the same gallery in light, dark and monochrome. Include ordinals past 128 and 4096. Check a wink, round glasses, a big smile and the feline nose. Look for merged features and clipping during a rapid hover reversal. Numerical checks cover geometry and repeated signatures. Inspect rendered examples for perceptual similarity.
