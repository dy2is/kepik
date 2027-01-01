//! Reasoning can be very long and grows at its end. Cut it into parts that no
//! longer change, so a delta parses the last part only, and parts outside the
//! view cost neither a parse nor a layout.
use super::{render_part, Above, Ink, Theme, Ui};
use egui::vec2;
use std::borrow::Cow;

/// A part ends at the first safe blank line after this many bytes.
const SEAL: usize = 1024;
/// Without one, at the start of any unindented line.
const SPLIT: usize = 8 * 1024;
/// And in the end anywhere, even inside a code block.
const HARD: usize = 32 * 1024;
const OVERSCAN: f32 = 200.;

#[cfg(test)]
thread_local! {
    /// Bytes handed to the Markdown parser on this thread.
    pub(super) static PARSED: std::cell::Cell<usize> = const { std::cell::Cell::new(0) };
}

#[cfg(test)]
pub(in crate::conversation) fn parsed_bytes() -> usize {
    PARSED.with(std::cell::Cell::get)
}

#[derive(Default)]
pub(in crate::conversation) struct Chunks {
    sealed: Vec<Chunk>,
    tail: Measure,
    /// First byte of the first line that has not been read.
    scan: usize,
    /// A partial last line only needs scanning where the new delta starts.
    checked: usize,
    fence: Option<Fence>,
    after_blank: bool,
    /// Repeated at the top of the last part when it starts inside a code block.
    opener: Option<Box<str>>,
}

struct Chunk {
    end: usize,
    opener: Option<Box<str>>,
    size: Measure,
}

/// The height of a part, valid for one text length and one kind of layout.
#[derive(Default)]
struct Measure(Option<(Key, f32)>);

type Key = (usize, u32, u32, Option<u8>, Option<u32>);

struct Fence {
    mark: u8,
    count: usize,
    indent: usize,
    line: Box<str>,
}

fn fence(line: &str) -> Option<Fence> {
    let body = line.trim_start();
    let mark = *body.as_bytes().first()?;
    // Only the two ASCII markers can be counted and sliced as bytes.
    if !matches!(mark, b'`' | b'~') {
        return None;
    }
    let count = body.bytes().take_while(|&b| b == mark).count();
    let info = &body[count..];
    (count >= 3 && !(mark == b'`' && info.contains('`'))).then(|| Fence {
        mark,
        count,
        indent: line.len() - body.len(),
        // A malformed fence can have a very long info string. Never
        // multiply it by the number of pieces in a long code block.
        line: if body.len() <= 256 {
            body.trim_end().into()
        } else {
            body[..count.min(256)].into()
        },
    })
}

impl Fence {
    fn closed_by(&self, line: &str) -> bool {
        let body = line.trim_start();
        let count = body.bytes().take_while(|&b| b == self.mark).count();
        count >= self.count
            && line.len() - body.len() <= self.indent + 3
            && body[count..].trim().is_empty()
    }
}

fn list_item(line: &str) -> bool {
    let digits = line.bytes().take_while(u8::is_ascii_digit).count();
    let rest = match digits {
        0 => line.strip_prefix(['-', '+', '*']),
        1..=9 => line[digits..].strip_prefix(['.', ')']),
        _ => None,
    };
    rest.is_some_and(|s| s.trim_end().is_empty() || s.starts_with([' ', '\t']))
}

/// This line starts at the margin, so it is not the rest of a list item.
fn flush_left(line: &str) -> bool {
    !line.starts_with(char::is_whitespace) && !line.is_empty()
}

/// The last line with text is bold from end to end.
fn bold_line(text: &str) -> bool {
    let last = text.trim_end().rsplit('\n').next().unwrap_or("").trim();
    last.len() > 4 && last.starts_with("**") && last.ends_with("**")
}

impl Chunks {
    fn start(&self) -> usize {
        self.sealed.last().map_or(0, |c| c.end)
    }

    fn cut(&mut self, end: usize) {
        self.sealed.push(Chunk {
            end,
            opener: self.opener.take(),
            size: Measure::default(),
        });
        self.opener = self.fence.as_ref().map(|f| f.line.clone());
        self.tail = Measure::default();
    }

    /// Read the new complete lines. The text may only grow.
    fn seal(&mut self, text: &str) {
        while self.checked < text.len() {
            let at = self.scan;
            let limit = (at + HARD).min(text.len());
            let bytes = &text.as_bytes()[self.checked..limit];
            let Some(len) = bytes.iter().position(|b| *b == b'\n') else {
                if limit - at < HARD {
                    self.checked = limit;
                    return;
                }
                // A long unbroken line can also arrive in one replay frame.
                let mut end = limit;
                while !text.is_char_boundary(end) {
                    end -= 1;
                }
                let word = text[at..end]
                    .rfind(' ')
                    .filter(|&i| i >= HARD / 2)
                    .map_or(end, |i| at + i + 1);
                self.cut(word);
                self.scan = word;
                self.checked = word;
                continue;
            };
            let newline = self.checked + len;
            let line = &text[at..newline];
            let size = at - self.start();
            let open = self.fence.is_none() && flush_left(line);
            let safe = open && self.after_blank && !list_item(line) && size >= SEAL;
            let split = open && !line.starts_with('|') && size >= SPLIT;
            // A bold title needs the text after it to be recognised as one.
            let (safe, split) = match safe || split {
                true if bold_line(&text[..at]) => (false, false),
                _ => (safe, split),
            };
            if safe || split || size >= HARD {
                self.cut(at);
            }
            match &self.fence {
                Some(open) if open.closed_by(line) => self.fence = None,
                Some(_) => {}
                None => self.fence = fence(line),
            }
            self.after_blank = line.trim().is_empty();
            self.scan = newline + 1;
            self.checked = self.scan;
        }
    }
}

/// The space above a part must not change when the text before it is sealed.
fn above(text: &str) -> Above {
    match text.lines().rev().find(|l| !l.trim().is_empty()) {
        None => Above::Nothing,
        Some(line) => {
            let level = line.bytes().take_while(|b| *b == b'#').count();
            let heading = matches!(level, 1..=6) && line[level..].starts_with([' ', '\t']);
            if heading {
                Above::Heading
            } else {
                Above::Text
            }
        }
    }
}

fn source<'a>(opener: &Option<Box<str>>, text: &'a str) -> Cow<'a, str> {
    match opener {
        Some(line) => Cow::Owned(format!("{line}\n{text}")),
        None => Cow::Borrowed(text),
    }
}

impl Measure {
    /// Draw a part, or leave its place empty when it is out of view.
    fn show(&mut self, ui: &mut Ui, len: usize, add: impl FnOnce(&mut Ui)) {
        let key = (
            len,
            ui.available_width().to_bits(),
            ui.ctx().pixels_per_point().to_bits(),
            crate::preferences::typeface_key(ui.ctx()),
            ui.style()
                .text_styles
                .get(&egui::TextStyle::Body)
                .map(|f| f.size.to_bits()),
        );
        let top = ui.cursor().top();
        let known = self.0.filter(|(k, _)| *k == key).map(|(_, h)| h);
        if let Some(height) = known {
            let view = ui.clip_rect().y_range().expand(OVERSCAN);
            if top > view.max || top + height < view.min {
                let spacing = ui.spacing().item_spacing.y;
                ui.allocate_space(vec2(ui.available_width(), (height - spacing).max(0.)));
                return;
            }
        }
        ui.scope(add);
        self.0 = Some((key, ui.cursor().top() - top));
    }
}

pub(in crate::conversation::render) fn reasoning(
    ui: &mut Ui,
    t: Theme,
    text: &str,
    chunks: &mut Chunks,
    ink: Option<&Ink>,
) {
    chunks.seal(text);
    let mut start = 0;
    for chunk in &mut chunks.sealed {
        let part = &text[start..chunk.end];
        let above = above(&text[..start]);
        start = chunk.end;
        chunk.size.show(ui, part.len(), |ui| {
            render_part(ui, t, &source(&chunk.opener, part), None, above);
        });
    }
    let part = &text[start..];
    let above = above(&text[..start]);
    let opener = &chunks.opener;
    chunks.tail.show(ui, part.len(), |ui| {
        render_part(ui, t, &source(opener, part), ink, above);
    });
}

#[cfg(test)]
mod tests {
    use super::super::{parse::parse, Body, Palette};
    use super::*;
    use egui::{pos2, CentralPanel, Color32, Context, RawInput, Rect};

    fn blocks(text: &str) -> Vec<(usize, usize, String)> {
        let palette = Palette::from(Theme::new(Color32::BLUE, false, false));
        parse(text, palette)
            .into_iter()
            .map(|b| {
                let body = match b.body {
                    Body::Text { job, heading, .. } => format!("text {heading} {}", job.text),
                    Body::Code { language, source } => format!("code {language} {source}"),
                    Body::Rule => "rule".into(),
                    Body::Table(t) => format!(
                        "table {:?}",
                        t.rows
                            .iter()
                            .map(|r| r.iter().map(|c| c.job.text.clone()).collect::<Vec<_>>())
                            .collect::<Vec<_>>()
                    ),
                };
                let marker = b.marker.map(|m| m.text).unwrap_or_default();
                (b.depth, b.quotes, format!("{marker}{body}"))
            })
            .collect()
    }

    #[test]
    fn a_bold_title_is_never_cut_from_the_text_under_it() {
        let body = "word ".repeat(SEAL / 5 + 20);
        let text = format!("{body}\n\n**Title**\n\n{body}\n\nend\n\n");
        // Move the cut across the title by making the text before it longer.
        for pad in 0..40 {
            let text = format!("{}\n\n{text}", "x".repeat(pad * 30 + 1));
            let mut chunks = Chunks::default();
            chunks.seal(&text);
            assert!(!chunks.sealed.is_empty());
            for chunk in &chunks.sealed {
                assert!(!bold_line(&text[..chunk.end]), "{pad}");
            }
        }
        let short = format!("**{}**\n\n**Title**\n\n{body}\n", "x".repeat(SEAL));
        let mut chunks = Chunks::default();
        chunks.seal(&short);
        assert!(chunks.sealed.is_empty());
    }

    fn parts(chunks: &Chunks, text: &str) -> Vec<String> {
        let mut start = 0;
        let mut out: Vec<String> = chunks
            .sealed
            .iter()
            .map(|c| {
                let part = source(&c.opener, &text[start..c.end]).into_owned();
                start = c.end;
                part
            })
            .collect();
        out.push(source(&chunks.opener, &text[start..]).into_owned());
        out
    }

    const MIXED: &str = "First I read **the file**.\nThen the next line.\n\n\
        ## A heading\n\n\
        1. one\n\n   more of one\n\n2. two\n   - nested\n\n   ```rust\n   let a = 1;\n\n\n   let b = 2;\n   ```\n\n3. three\n\n\
        > quoted\n> text\n\n\
        ```sh\necho a\n\n# not a heading\n\n- not a list\n```\n\n\
        | A | B |\n| --- | --- |\n| 1 | 2 |\n\n\
        - bullet\n\n- loose bullet\n\nSo the answer é 界 is clear.\n\n---\n\n";

    #[test]
    fn unicode_line_starts_are_never_sliced_as_ascii_fences() {
        for line in [
            "Éviter une erreur",
            "  🦔 note",
            "日本語",
            "— Résultat",
            "À vérifier",
            "€",
        ] {
            assert!(fence(line).is_none());
        }
        let mut chunks = Chunks::default();
        chunks.seal("État réel\n\n🦔\n\n```rust\n🌍\n```\n");
        assert!(chunks.fence.is_none());
        assert_eq!(fence("~~~~café").unwrap().count, 4);
    }

    #[test]
    fn sealed_parts_render_the_same_blocks_as_the_whole_text() {
        let text = MIXED.repeat(40);
        // Deltas may stop anywhere, even in the middle of a fence or a marker.
        for step in [1, 7, 97, text.len()] {
            let mut chunks = Chunks::default();
            let mut end = 0;
            let mut sealed = Vec::new();
            while end < text.len() {
                end = (end + step).min(text.len());
                while !text.is_char_boundary(end) {
                    end += 1;
                }
                chunks.seal(&text[..end]);
                let now: Vec<usize> = chunks.sealed.iter().map(|c| c.end).collect();
                assert!(now.starts_with(&sealed), "a sealed part never changes");
                sealed = now;
            }
            assert!(sealed.len() > 8);
            let got: Vec<_> = parts(&chunks, &text)
                .iter()
                .flat_map(|p| blocks(p))
                .collect();
            assert_eq!(got, blocks(&text), "step {step}");
            assert!(text.len() - chunks.start() < SPLIT);
        }
    }

    #[test]
    fn replay_with_one_huge_complete_line_never_reparses_it_on_the_next_delta() {
        let line = format!("{}\nnext", "é🦔".repeat(45_000));
        let mut replay = Chunks::default();
        replay.seal(&line);
        assert!(line.len() - replay.start() < HARD);
        let mut live = Chunks::default();
        for end in (1..=line.len())
            .step_by(101)
            .filter(|&i| line.is_char_boundary(i))
        {
            live.seal(&line[..end]);
        }
        live.seal(&line);
        assert_eq!(parts(&replay, &line), parts(&live, &line));
        assert_eq!(parts(&live, &line).join(""), line);
        let malformed = format!("```{}\n{}", "bad".repeat(7000), "thing\n".repeat(65_000));
        let mut code = Chunks::default();
        code.seal(&malformed);
        assert!(code.sealed.len() > 5);
        assert!(code
            .sealed
            .iter()
            .filter_map(|c| c.opener.as_ref())
            .all(|s| s.len() <= 256));
    }

    #[test]
    fn text_without_a_safe_break_is_still_bounded() {
        let lines = "a line of thought without any blank line\n".repeat(3000);
        let code = format!("```rust\n{}", "let value = 1;\n".repeat(6000));
        let list = "- item\n\n".repeat(9000);
        let line = "mot é ".repeat(20_000);
        let table = format!("| A |\n| --- |\n{}", "| 1 |\n".repeat(9000));
        for text in [&lines, &code, &list, &line, &table] {
            let mut chunks = Chunks::default();
            chunks.seal(text);
            assert!(text.len() - chunks.start() <= HARD + 64);
            let mut start = 0;
            for c in &chunks.sealed {
                assert!(c.end - start <= 2 * HARD);
                start = c.end;
            }
        }
        let mut chunks = Chunks::default();
        chunks.seal(&code);
        assert!(chunks.sealed.len() > 1);
        for part in parts(&chunks, &code) {
            let shown = blocks(&part);
            assert_eq!(shown.len(), 1);
            assert!(shown[0].2.starts_with("code rust let value"));
        }
    }

    fn frame(ctx: &Context, text: &str, chunks: &mut Chunks, scroll: f32) -> (usize, f32) {
        let theme = Theme::new(Color32::BLUE, false, false);
        PARSED.with(|n| n.set(0));
        let mut height = 0.;
        let input = RawInput {
            screen_rect: Some(Rect::from_min_size(pos2(0., 0.), vec2(500., 400.))),
            ..Default::default()
        };
        let _ = ctx.run(input, |ctx| {
            CentralPanel::default().show(ctx, |ui| {
                ui.set_clip_rect(ctx.screen_rect());
                let mut child = ui.new_child(egui::UiBuilder::new().max_rect(Rect::from_min_size(
                    pos2(0., -scroll),
                    vec2(460., 1_000_000.),
                )));
                let top = child.cursor().top();
                reasoning(&mut child, theme, text, chunks, None);
                height = child.cursor().top() - top;
            });
        });
        (PARSED.with(std::cell::Cell::get), height)
    }

    #[test]
    fn one_delta_in_a_long_text_parses_only_the_tail() {
        let ctx = Context::default();
        crate::design::fonts(&ctx);
        // Identical parts would share one cached parse.
        let mut text = String::new();
        for n in 0..=200_000 / MIXED.len() {
            text.push_str(&format!("Step {n}\n\n{MIXED}"));
        }
        assert!(text.len() >= 200_000);
        let mut chunks = Chunks::default();
        let (all, height) = frame(&ctx, &text, &mut chunks, 0.);
        assert!(all * 10 >= text.len() * 9, "{all} bytes parsed");
        let bottom = height - 380.;
        // The first frame at the end draws the parts that came into view.
        let (_, scrolled) = frame(&ctx, &text, &mut chunks, bottom);
        assert_eq!(scrolled, height, "a skipped part keeps its exact height");
        text.push_str("one more token");
        let (delta, _) = frame(&ctx, &text, &mut chunks, bottom);
        assert!(delta > 0 && delta < SPLIT, "{delta} bytes parsed");
        assert_eq!(frame(&ctx, &text, &mut chunks, bottom).0, 0);
        // Far above, even the last part needs no parse once it is measured.
        frame(&ctx, &text, &mut chunks, 0.);
        let _ = ctx.run(RawInput::default(), |_| {});
        let (above, _) = frame(&ctx, &text, &mut chunks, 0.);
        assert!(above < 8 * SEAL, "{above} bytes parsed");
        // Another width needs new heights.
        ctx.set_pixels_per_point(1.5);
        assert!(frame(&ctx, &text, &mut chunks, 0.).0 * 10 >= text.len() * 9);
    }
}
