# Embedded text and artwork

The Desktop and Setup renderers use local font subsets. Building the project and opening Settings do not require a Google Fonts request. The runtime registration lives in [design/type.rs](../src/design/type.rs). The exact private-use symbol assignments are in [design/icons.rs](../src/design/icons.rs). Font and symbol notices are also readable in the application under **Fonts and icons**.

## Sources and transformations

- [Google Sans Flex variable font](https://github.com/google/fonts/tree/main/ofl/googlesansflex), copyright 2015 The Google Sans Flex Authors. Distributed under [SIL Open Font License 1.1](GoogleSansFlex-OFL.txt). The upstream variable TTF used for these generated instances had SHA-256 `A9AC770798857D5E8AC593CED42B22E40A7C08CEC98319F92B0ECCC2783A77BA`.
- [Material Symbols Rounded](https://github.com/google/material-design-icons/tree/master/variablefont), Google LLC. Distributed under [Apache License 2.0](MaterialSymbols-LICENSE.txt). The upstream variable TTF used here had SHA-256 `7E74E36533CCEE12C2B81E75BFCF3CCF123D3BB7E7E46D65D94445F23DB0C97C`. Kepik subsets the symbols, drops the ligature tables and hinting and instantiates the axes below. The unmodified source also supports other configurations.
- [DM Sans](https://github.com/googlefonts/dm-fonts), copyright 2014 The DM Sans Project Authors. Regular and Bold are the existing optional desktop faces, distributed under [SIL Open Font License 1.1](OFL.txt).
- Provider marks are the existing local [Lobe Icons](https://github.com/lobehub/lobe-icons) assets from `@lobehub/icons-static-png` 2.13.0 under the [MIT license](marks/LICENSE). They are identifiers. A provider logo has no bearing on the supported capabilities of a model.
- The Kepik hedgehog is drawn by [illustration.rs](../src/illustration.rs). It remains distinct from the icon font and follows the project’s own geometry. The outer shape uses a scheme role. The mascot’s own colors remain recognizable in monochrome UI.

### Static text instances

The application renderer consumes static faces. All instances fix `wdth=100` and `slnt=0`.

| File stem | wght | opsz | ROND | Intended use |
| --- | ---: | ---: | ---: | --- |
| GoogleSansFlex-Body | 400 | 14 | 0 | Reading |
| GoogleSansFlex-Medium | 500 | 16 | 15 | Labels, emphasis and short titles |
| GoogleSansFlex-Bold | 700 | 16 | 15 | Strong inline emphasis, active labels |
| GoogleSansFlex-Display | 540 | 36 | 35 | Headline and display emphasis |

The FontTools text subset retained available glyphs in these ranges, preserved layout features and removed hinting before instantiation.

```text
U+0000-024F,U+02B0-02FF,U+0300-036F,U+0370-052F,U+1E00-1EFF,
U+2000-206F,U+20A0-20CF,U+2100-214F,U+2190-21FF,U+2200-22FF,
U+FEFF,U+FFFD
```

The renderer keeps text fallbacks after the selected family. A range in the filter is not a guarantee of upstream glyphs, shaping or complete script coverage. Check the actual string on every target OS. Typeface selection and system-font availability live in [preferences/typography.rs](../src/preferences/typography.rs).

### Chinese text

[Noto Sans SC](https://github.com/google/fonts/tree/a85815a42757630ce188fdad368c2dfc444d4773/ofl/notosanssc)
by Adobe supplies Han and East Asian punctuation in text and code. The static
Regular subset is shared by Desktop and Setup under [SIL OFL 1.1](NotoSansSC-OFL.txt).
It follows the existing fonts in the fallback order and supplies no Latin or
Material icon glyphs. The upstream `NotoSansSC[wght].ttf` has SHA-256
`A3041811A78C361B1DE50F953C805E0244951C21C5BD412F7232EF0D899AF0DA`.
Rebuild offline with FontTools 4.69.1.

```sh
pyftsubset 'NotoSansSC[wght].ttf' --unicodes=U+2E80-31FF,U+3400-4DBF,U+4E00-9FFF,U+F900-FAFF,U+FE10-FE1F,U+FE30-FE6F,U+FF01-FFEE,U+20000-3FFFF --no-hinting --layout-features='' --no-recalc-timestamp --name-IDs=0,1,2,3,4,5,6,13,14,16,17 --output-file=HanSubset.ttf
fonttools varLib.instancer HanSubset.ttf wght=400 --update-name-table --no-recalc-timestamp -o NotoSansSC-Han.ttf
```

### Static rounded symbols

All three subsets use `GRAD=0`.

| File stem | FILL | wght | opsz |
| --- | ---: | ---: | ---: |
| MaterialSymbolsRounded-Small | 0 | 400 | 20 |
| MaterialSymbolsRounded-Outline | 0 | 400 | 24 |
| MaterialSymbolsRounded-Filled | 1 | 500 | 24 |

To add a glyph, confirm its canonical name and code point against the [Rounded code point list](https://github.com/google/material-design-icons/blob/master/variablefont/MaterialSymbolsRounded%5BFILL%2CGRAD%2Copsz%2Cwght%5D.codepoints). Update the constant, its coverage test and each embedded subset together. Use the same source revision across sizes. The code point must never be its accessible name. Each control needs its own text label or programmatic action name.

## Regenerating a subset

Use FontTools as an offline asset-preparation tool. The Rust build and shipped application have no such runtime dependency. The following illustrates one instance of each family. Set `CODEPOINTS` to the comma-separated set of Unicode assignments in the icon table. Repeat with the axes above and retain the license files.

```sh
pyftsubset "$TEXT_SOURCE" --unicodes="$TEXT_RANGES" --no-hinting --layout-features='*' --output-file=Text.ttf
fonttools varLib.instancer Text.ttf wght=540 opsz=36 ROND=35 wdth=100 slnt=0 --no-recalc-timestamp -o GoogleSansFlex-Display.ttf
pyftsubset "$SYMBOL_SOURCE" --unicodes="$CODEPOINTS" --no-hinting --layout-features='' --output-file=Icons.ttf
fonttools varLib.instancer Icons.ttf FILL=1 wght=500 opsz=24 GRAD=0 --no-recalc-timestamp -o MaterialSymbolsRounded-Filled.ttf
cargo test --locked -p kepik-desktop -p kepik-setup design::
```

Check the installed text, visible baseline and stroke in addition to the existence of glyphs. Release archives should carry the notices with the binaries. See the [type and icon decisions](../../../docs/design/material-3/typography.md).

## Text symbols

DejaVuSans-Symbols.ttf is a subset of DejaVu Sans 2.37 from the Ubuntu
fonts-dejavu-core package. It supplies 1,473 code points in U+2190–U+2BFF
for text families, including arrows, mathematical notation, technical
symbols and box drawing. The dedicated Material icon families and color
emoji renderer remain separate. See [the font license](DejaVuSans-LICENSE.txt).

Rebuild with FontTools using the original DejaVuSans.ttf.

```sh
pyftsubset DejaVuSans.ttf --unicodes=U+2190-2BFF --no-hinting --layout-features='' --drop-tables+=FFTM,MATH --output-file=DejaVuSans-Symbols.ttf
```
