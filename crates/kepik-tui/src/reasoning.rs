//! Reasoning cards: the heading words, the growing Markdown body and the
//! local file that remembers which cards the person folded or unfolded.

use crate::capability::GlyphTier;
use crate::markdown::MarkdownBlock;
use crate::state::RenderLine;
use serde::{Deserialize, Serialize};
use std::borrow::Cow;
use std::collections::HashMap;
use std::io;
use std::path::{Path, PathBuf};

/// One accepted `thinking` frame, addressed to its ledger row.
pub(crate) struct ReasoningDelta<'a> {
    pub(crate) id: String,
    pub(crate) response_id: &'a str,
    pub(crate) text: &'a str,
    /// The model's own reasoning, as opposed to a summary the provider wrote.
    pub(crate) raw: bool,
    pub(crate) elapsed_ms: Option<u64>,
}

#[derive(Default)]
pub(crate) struct ReasoningCard {
    pub(crate) response_id: String,
    pub(crate) raw: bool,
    pub(crate) elapsed_ms: Option<u64>,
    pub(crate) body: GrowingMarkdown,
}

impl ReasoningCard {
    pub(crate) fn title(&self, live: bool, show_time: bool, glyph: GlyphTier) -> String {
        let time = self
            .elapsed_ms
            .filter(|_| show_time && !live)
            .and_then(duration_text);
        let separator = crate::surface::structural_glyph(glyph, '·', '-');
        match (self.raw, time) {
            (false, None) => "Reasoning summary".into(),
            (false, Some(time)) => format!("Reasoning summary {separator} {time}"),
            (true, _) if live => "Reasoning".into(),
            (true, None) => "Reasoned".into(),
            (true, Some(time)) => format!("Reasoned for {time}"),
        }
    }
}

/// Whole seconds; nothing below one second.
fn duration_text(milliseconds: u64) -> Option<String> {
    match (milliseconds / 1000 / 60, milliseconds / 1000 % 60) {
        (0, 0) => None,
        (0, seconds) => Some(format!("{seconds} s")),
        (minutes, seconds) => Some(format!("{minutes} min {seconds} s")),
    }
}

/// Painted rows of an append-only Markdown text. Finished blocks are kept, so
/// a new delta parses and wraps only the open tail.
#[derive(Default)]
pub(crate) struct GrowingMarkdown {
    sealed: usize,
    /// Opening line and list indentation of a cut fence.
    fence: Option<(String, usize)>,
    rows: Vec<RenderLine>,
    #[cfg(test)]
    pub(crate) parsed_bytes: usize,
}

impl GrowingMarkdown {
    /// Must be called when the width, palette or glyphs change, and when the
    /// text is replaced instead of extended.
    pub(crate) fn clear(&mut self) {
        self.sealed = 0;
        self.fence = None;
        self.rows = Vec::new();
    }

    pub(crate) fn sealed_rows(&self) -> usize {
        self.rows.len()
    }

    pub(crate) fn render(
        &mut self,
        retained: usize,
        source: &str,
        lines: &mut Vec<RenderLine>,
        paint: impl Fn(&MarkdownBlock, &mut Vec<RenderLine>),
    ) {
        if !source.is_char_boundary(self.sealed) {
            self.clear();
        }
        let mut tail = Cow::Borrowed(&source[self.sealed..]);
        let mut item = 0;
        if let Some((line, indent)) = &self.fence {
            tail.to_mut().insert_str(0, line);
            item = *indent;
        }
        #[cfg(test)]
        {
            self.parsed_bytes += tail.len();
        }
        let continues_line = self.fence.is_none()
            && self.sealed > 0
            && !source[..self.sealed].ends_with(['\n', '\r']);
        let parsed = crate::markdown::parse_growing_markdown(&tail, item, continues_line);
        let (sealed, open) = parsed.blocks.split_at(parsed.sealed_blocks);
        // The parts of one code block share one frame.
        let mut continued = self.fence.is_some();
        let mut paint = |block: &MarkdownBlock, rows: &mut Vec<RenderLine>| {
            let top = rows.len();
            paint(block, rows);
            if std::mem::take(&mut continued) && top < rows.len() {
                rows.remove(top);
            }
        };
        for block in sealed {
            paint(block, &mut self.rows);
        }
        if parsed.sealed_bytes > 0 {
            self.sealed +=
                parsed.sealed_bytes - self.fence.as_ref().map_or(0, |(line, _)| line.len());
            self.fence = parsed.fence;
            if self.fence.is_some() {
                self.rows.pop();
            }
        }
        lines.extend(self.rows[retained..].iter().cloned());
        for block in open {
            paint(block, lines);
        }
    }
}

const MAX_SESSIONS: usize = 100;
const MAX_CHOICES: usize = 100;
const MAX_ID_BYTES: usize = 128;
const MAX_FILE_BYTES: u64 = 2 * 1024 * 1024;

#[derive(Default, Serialize, Deserialize)]
struct FoldFile {
    version: u32,
    /// Oldest first.
    #[serde(default)]
    sessions: Vec<SessionFolds>,
}

#[derive(Serialize, Deserialize)]
struct SessionFolds {
    id: String,
    /// `(response id, unfolded)`, oldest first.
    cards: Vec<(String, bool)>,
}

/// The fold file sits beside the preferences file, so an unreadable fold file
/// can never cost the person their preferences.
pub(crate) fn folds_path(prefs: &Path) -> PathBuf {
    let stem = prefs
        .file_stem()
        .map_or_else(|| "tui".into(), |stem| stem.to_string_lossy());
    prefs.with_file_name(format!("{stem}-reasoning.json"))
}

fn read_folds(path: &Path) -> FoldFile {
    std::fs::metadata(path)
        .ok()
        .filter(|meta| meta.is_file() && meta.len() <= MAX_FILE_BYTES)
        .and_then(|_| std::fs::read(path).ok())
        .and_then(|bytes| serde_json::from_slice::<FoldFile>(&bytes).ok())
        .unwrap_or_default()
}

fn write_folds(path: &Path, mut file: FoldFile) -> io::Result<()> {
    file.version = 1;
    let extra = file.sessions.len().saturating_sub(MAX_SESSIONS);
    file.sessions.drain(..extra);
    let mut encoded = serde_json::to_string(&file)?;
    // JSON escaping can double the size of an otherwise valid identity.
    if encoded.len() as u64 > MAX_FILE_BYTES {
        let mut bytes = encoded.len() as u64;
        let mut drop_count = 0;
        for old in &file.sessions {
            bytes = bytes.saturating_sub(serde_json::to_string(old)?.len() as u64);
            drop_count += 1;
            if bytes <= MAX_FILE_BYTES {
                break;
            }
        }
        file.sessions.drain(..drop_count);
        encoded = serde_json::to_string(&file)?;
    }
    crate::prefs::write_atomic(path, &encoded)
}

fn valid_id(id: &str) -> bool {
    !id.is_empty() && id.len() <= MAX_ID_BYTES && !id.chars().any(char::is_control)
}

/// Choices made earlier in `session`, by response id.
pub(crate) fn load_folds(path: &Path, session: &str) -> HashMap<String, bool> {
    read_folds(path)
        .sessions
        .into_iter()
        .find(|folds| folds.id == session)
        .map(|folds| folds.cards.into_iter().take(MAX_CHOICES).collect())
        .unwrap_or_default()
}

/// Remember one choice. The file is read again first, so two terminals keep
/// each other's choices.
pub(crate) fn save_fold(path: &Path, session: &str, response: &str, open: bool) -> io::Result<()> {
    if !valid_id(session) || !valid_id(response) {
        return Err(io::Error::new(
            io::ErrorKind::InvalidInput,
            "this reasoning has no usable identity",
        ));
    }
    let mut file = read_folds(path);
    let mut folds = file
        .sessions
        .iter()
        .position(|folds| folds.id == session)
        .map(|index| file.sessions.remove(index))
        .unwrap_or_else(|| SessionFolds {
            id: session.into(),
            cards: Vec::new(),
        });
    folds.cards.retain(|(id, _)| id != response);
    folds.cards.push((response.into(), open));
    let extra = folds.cards.len().saturating_sub(MAX_CHOICES);
    folds.cards.drain(..extra);
    file.sessions.push(folds);
    write_folds(path, file)
}

/// Drop the single choices of a session after the person set all its cards.
pub(crate) fn clear_folds(path: &Path, session: &str) -> io::Result<()> {
    let mut file = read_folds(path);
    let before = file.sessions.len();
    file.sessions.retain(|folds| folds.id != session);
    if file.sessions.len() == before {
        return Ok(());
    }
    write_folds(path, file)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn card(raw: bool, elapsed_ms: Option<u64>) -> ReasoningCard {
        ReasoningCard {
            raw,
            elapsed_ms,
            ..Default::default()
        }
    }

    #[test]
    fn titles_name_the_kind_and_show_only_a_known_finished_time() {
        let u = GlyphTier::UnicodeSafe;
        let raw = card(true, Some(12_900));
        assert_eq!(raw.title(true, true, u), "Reasoning");
        assert_eq!(raw.title(false, true, u), "Reasoned for 12 s");
        assert_eq!(raw.title(false, false, u), "Reasoned");
        for unknown in [None, Some(0), Some(999)] {
            assert_eq!(card(true, unknown).title(false, true, u), "Reasoned");
            assert_eq!(
                card(false, unknown).title(false, true, u),
                "Reasoning summary"
            );
        }
        assert_eq!(
            card(true, Some(1000)).title(false, true, u),
            "Reasoned for 1 s"
        );
        assert_eq!(
            card(true, Some(125_000)).title(false, true, u),
            "Reasoned for 2 min 5 s"
        );
        let summary = card(false, Some(12_000));
        assert_eq!(summary.title(true, true, u), "Reasoning summary");
        assert_eq!(summary.title(false, true, u), "Reasoning summary · 12 s");
        assert_eq!(
            summary.title(false, true, GlyphTier::Ascii),
            "Reasoning summary - 12 s"
        );
    }

    #[test]
    fn a_fold_choice_survives_a_restart_and_stays_in_its_session() {
        let dir = tempfile::tempdir().unwrap();
        let path = folds_path(&dir.path().join("tui.json"));
        assert_eq!(path.file_name().unwrap(), "tui-reasoning.json");
        assert!(load_folds(&path, "s").is_empty());
        assert!(!path.exists(), "reading must not create the file");

        save_fold(&path, "s", "r1", true).unwrap();
        save_fold(&path, "s", "r2", false).unwrap();
        save_fold(&path, "other", "r1", false).unwrap();
        let folds = load_folds(&path, "s");
        assert_eq!(folds.get("r1"), Some(&true));
        assert_eq!(folds.get("r2"), Some(&false));
        assert_eq!(load_folds(&path, "other").get("r1"), Some(&false));

        save_fold(&path, "s", "r1", false).unwrap();
        assert_eq!(load_folds(&path, "s").get("r1"), Some(&false));
        clear_folds(&path, "s").unwrap();
        assert!(load_folds(&path, "s").is_empty());
        assert_eq!(load_folds(&path, "other").len(), 1);
        let left = std::fs::read_dir(dir.path()).unwrap().count();
        assert_eq!(left, 1, "the staging file must not stay behind");
    }

    #[test]
    fn the_fold_file_is_bounded_and_drops_the_oldest_first() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("folds.json");
        for n in 0..MAX_CHOICES + 5 {
            save_fold(&path, "s", &format!("r{n}"), true).unwrap();
        }
        let folds = load_folds(&path, "s");
        assert_eq!(folds.len(), MAX_CHOICES);
        assert!(!folds.contains_key("r4") && folds.contains_key("r5"));
        for n in 0..MAX_SESSIONS + 1 {
            save_fold(&path, &format!("s{n}"), "r", true).unwrap();
        }
        assert_eq!(read_folds(&path).sessions.len(), MAX_SESSIONS);
        assert!(load_folds(&path, "s").is_empty());
        assert!(load_folds(&path, "s0").is_empty());
        assert_eq!(load_folds(&path, "s1").len(), 1);

        let long = "r".repeat(MAX_ID_BYTES + 1);
        for bad in ["", "a\nb", &long] {
            assert!(save_fold(&path, "s1", bad, true).is_err());
            assert!(save_fold(&path, bad, "r", true).is_err());
        }
    }

    #[test]
    fn escaped_ids_cannot_overflow_the_fold_reader() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("folds.json");
        let sessions = (0..MAX_SESSIONS)
            .map(|i| SessionFolds {
                id: format!("s{i}"),
                cards: (0..MAX_CHOICES)
                    .map(|n| (format!("{n:04}{}", "\\".repeat(MAX_ID_BYTES - 4)), true))
                    .collect(),
            })
            .collect();
        write_folds(
            &path,
            FoldFile {
                version: 1,
                sessions,
            },
        )
        .unwrap();
        assert!(std::fs::metadata(&path).unwrap().len() <= MAX_FILE_BYTES);
        assert_eq!(load_folds(&path, "s99").len(), MAX_CHOICES);
        assert!(load_folds(&path, "s0").is_empty());
    }

    #[test]
    fn an_unreadable_fold_file_is_ignored_then_replaced() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("folds.json");
        std::fs::write(&path, "{broken").unwrap();
        assert!(load_folds(&path, "s").is_empty());
        save_fold(&path, "s", "r", true).unwrap();
        assert_eq!(load_folds(&path, "s").len(), 1);

        let huge = format!(
            r#"{{"version":1,"sessions":[{{"id":"s","cards":[["r",true]]}}],"pad":"{}"}}"#,
            "x".repeat(MAX_FILE_BYTES as usize)
        );
        std::fs::write(&path, huge).unwrap();
        assert!(load_folds(&path, "s").is_empty());
    }
}
