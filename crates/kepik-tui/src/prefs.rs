//! Persisted TUI-only preferences (M10 §9.4).
//!
//! File location: $KEPIK_TUI_PREFS (tests) > $XDG_CONFIG_HOME/kepik/tui.json >
//!                ~/.config/kepik/tui.json. Atomic write (temp+rename). Never
//!                crash on missing/corrupt; fall back to defaults + one notice.
//!                Unknown fields are preserved on rewrite. Load at startup;
//!                save on change. Architecture guard: TUI-only, never touches
//!                daemon, journal, provider, or ~/.kern.

use serde::{Deserialize, Serialize};
use std::path::PathBuf;

fn default_true() -> bool {
    true
}
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, Default)]
#[serde(rename_all = "lowercase")]
pub enum ThemeMode {
    #[default]
    Auto,
    Dark,
    Light,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, Default)]
#[serde(rename_all = "lowercase")]
pub enum Verbosity {
    #[default]
    Normal,
    Quiet,
    Chatty,
}

impl Verbosity {
    /// The wire/notice spelling used by `/verbosity` and the settings file.
    pub fn label(self) -> &'static str {
        match self {
            Self::Quiet => "quiet",
            Self::Normal => "normal",
            Self::Chatty => "chatty",
        }
    }
}

/// What a reasoning card does until the person folds or unfolds it.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, Default)]
#[serde(rename_all = "lowercase")]
pub enum ReasoningView {
    /// Open while the model reasons, folded once the answer or a tool starts.
    #[default]
    Auto,
    Open,
    Folded,
}

impl ReasoningView {
    pub fn label(self) -> &'static str {
        match self {
            Self::Auto => "Automatic",
            Self::Open => "Always open",
            Self::Folded => "Always folded",
        }
    }

    pub(crate) fn step(self, back: bool) -> Self {
        match (self, back) {
            (Self::Auto, false) | (Self::Folded, true) => Self::Open,
            (Self::Open, false) | (Self::Auto, true) => Self::Folded,
            _ => Self::Auto,
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default)]
pub struct Prefs {
    #[serde(default)]
    pub theme_mode: ThemeMode,
    #[serde(default = "default_true")]
    pub bell: bool,
    #[serde(default)]
    pub verbosity: Verbosity,
    /// The older on/off form of `reasoning_view`, still written for older
    /// versions. Read and change both through `reasoning()`.
    #[serde(default)]
    pub thinking_shown: bool,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub reasoning_view: Option<ReasoningView>,
    #[serde(default)]
    pub details_shown: bool,
    /// The designed reduced-motion preference. `KEPIK_TUI_REDUCED_MOTION=1`
    /// still forces it on for a launch; `/motion on|off` persists this value.
    #[serde(default)]
    pub reduced_motion: bool,
    /// Unknown fields are preserved verbatim on rewrite.
    #[serde(flatten)]
    pub extra: serde_json::Map<String, serde_json::Value>,
}

impl Default for Prefs {
    fn default() -> Self {
        Self {
            theme_mode: ThemeMode::Auto,
            bell: true,
            verbosity: Verbosity::Normal,
            thinking_shown: false,
            reasoning_view: None,
            details_shown: false,
            reduced_motion: false,
            extra: serde_json::Map::new(),
        }
    }
}

impl Prefs {
    /// A file from before the three choices has only `thinking_shown`. `true`
    /// was always a choice; `false` was the default and is in every saved
    /// file, so it means Automatic.
    pub fn reasoning(&self) -> ReasoningView {
        self.reasoning_view.unwrap_or(if self.thinking_shown {
            ReasoningView::Open
        } else {
            ReasoningView::Auto
        })
    }

    pub fn set_reasoning(&mut self, view: ReasoningView) {
        self.reasoning_view = Some(view);
        self.thinking_shown = view == ReasoningView::Open;
    }
}

/// Return the prefs file path. Priority: KEPIK_TUI_PREFS env (tests) >
/// $XDG_CONFIG_HOME/kepik/tui.json > ~/.config/kepik/tui.json.
pub fn prefs_path() -> PathBuf {
    if let Ok(p) = std::env::var("KEPIK_TUI_PREFS") {
        return PathBuf::from(p);
    }
    if let Ok(xdg) = std::env::var("XDG_CONFIG_HOME") {
        let mut p = PathBuf::from(xdg);
        p.push("kepik");
        p.push("tui.json");
        return p;
    }
    let mut home = env_home_os()
        .map(PathBuf::from)
        .unwrap_or_else(|| PathBuf::from("."));
    home.push(".config");
    home.push("kepik");
    home.push("tui.json");
    home
}

pub(crate) fn env_home_os() -> Option<std::ffi::OsString> {
    #[cfg(windows)]
    {
        std::env::var_os("HOME").or_else(|| std::env::var_os("USERPROFILE"))
    }
    #[cfg(not(windows))]
    {
        std::env::var_os("HOME")
    }
}

/// Load prefs. On missing file or parse error, return defaults and emit a
/// single notice to stderr (never panic).
pub fn load() -> Prefs {
    load_from(&prefs_path())
}

/// Load from an explicit path. Tests use this so they never mutate process
/// environment variables or touch a developer's real `~/.config/kepik/tui.json`.
pub fn load_from(path: &std::path::Path) -> Prefs {
    if !path.exists() {
        return Prefs::default();
    }
    match std::fs::read_to_string(path) {
        Ok(text) => match serde_json::from_str::<Prefs>(&text) {
            Ok(p) => p,
            Err(e) => {
                eprintln!(
                    "kepik-tui: prefs parse error at {}: {}; using defaults",
                    path.display(),
                    e
                );
                Prefs::default()
            }
        },
        Err(e) => {
            eprintln!(
                "kepik-tui: prefs read error at {}: {}; using defaults",
                path.display(),
                e
            );
            Prefs::default()
        }
    }
}

/// Path of the preserved copy of an unparseable prefs file: a sibling with a
/// `.corrupt` extension, kept so a truncated write or a bad remote copy can be
/// recovered instead of silently destroyed by the next save.
fn corrupt_path(path: &std::path::Path) -> PathBuf {
    let mut backup = path.to_path_buf();
    backup.set_extension("json.corrupt");
    backup
}

/// Never destroy a preferences file that exists but cannot be parsed: move it
/// aside to [`corrupt_path`] before the caller writes a fresh file. A file
/// that is valid, absent, or simply unreadable (permissions, or a directory
/// sitting at the path) is left untouched; the rename failing is a real save
/// error, reported instead of losing the bytes.
fn quarantine_unparseable(path: &std::path::Path) -> std::io::Result<()> {
    let Ok(bytes) = std::fs::read(path) else {
        return Ok(());
    };
    if serde_json::from_slice::<Prefs>(&bytes).is_ok() {
        return Ok(());
    }
    let backup = corrupt_path(path);
    std::fs::rename(path, &backup)?;
    eprintln!(
        "kepik-tui: prefs at {} could not be parsed; preserved at {}; writing a fresh file",
        path.display(),
        backup.display()
    );
    Ok(())
}

/// Unique sibling staging file. Two clients sharing one home (a local session
/// and an SSH one) must not race on a single fixed `.tmp` name, where one
/// process's rename could publish the other's bytes.
fn staging_path(path: &std::path::Path) -> PathBuf {
    let name = path
        .file_name()
        .map(|name| name.to_string_lossy().into_owned())
        .unwrap_or_else(|| "tui.json".to_owned());
    let mut staging = path.to_path_buf();
    staging.set_file_name(format!(".{name}.{}.tmp", std::process::id()));
    staging
}

/// Atomic save: write to a sibling .tmp then rename. Unknown fields in `extra`
/// are preserved because we round-trip the whole struct. An existing file that
/// cannot be parsed is preserved (see [`quarantine_unparseable`]) rather than
/// silently replaced by defaults.
pub fn save(p: &Prefs) -> std::io::Result<()> {
    save_to(&prefs_path(), p)
}

/// Save to an explicit path (see [`load_from`] for why this exists).
pub fn save_to(path: &std::path::Path, p: &Prefs) -> std::io::Result<()> {
    quarantine_unparseable(path)?;
    write_atomic(path, &serde_json::to_string_pretty(p)?)
}

/// Replace a local state file through a sibling staging file.
pub(crate) fn write_atomic(path: &std::path::Path, text: &str) -> std::io::Result<()> {
    if let Some(parent) = path.parent() {
        std::fs::create_dir_all(parent)?;
    }
    let tmp = staging_path(path);
    std::fs::write(&tmp, text)?;
    if let Err(error) = std::fs::rename(&tmp, path) {
        let _ = std::fs::remove_file(&tmp);
        return Err(error);
    }
    Ok(())
}

/// Persist only the theme mode, preserving every other field currently on
/// disk (including unknown ones). `/theme dark|light` calls this so the
/// choice survives restarts; a failed write is reported by the caller.
pub fn save_theme_mode(mode: ThemeMode) -> std::io::Result<()> {
    save_theme_mode_to(&prefs_path(), mode)
}

/// Save the theme mode to an explicit path (see [`load_from`] for why this
/// exists).
pub fn save_theme_mode_to(path: &std::path::Path, mode: ThemeMode) -> std::io::Result<()> {
    let mut prefs = load_from(path);
    prefs.theme_mode = mode;
    save_to(path, &prefs)
}

/// Persist only the reduced-motion preference, preserving every other field
/// currently on disk (including unknown ones). `/motion on|off` calls this so
/// the choice survives restarts; a failed write is reported by the caller.
pub fn save_reduced_motion(reduced_motion: bool) -> std::io::Result<()> {
    save_reduced_motion_to(&prefs_path(), reduced_motion)
}

/// Save the reduced-motion preference to an explicit path (see [`load_from`]
/// for why this exists).
pub fn save_reduced_motion_to(path: &std::path::Path, reduced_motion: bool) -> std::io::Result<()> {
    let mut prefs = load_from(path);
    prefs.reduced_motion = reduced_motion;
    save_to(path, &prefs)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn prefs_round_trip_preserves_known_and_unknown_fields() {
        let dir = tempfile::tempdir().unwrap();
        let p = dir.path().join("tui.json");
        let mut prefs = Prefs {
            bell: false,
            verbosity: Verbosity::Quiet,
            thinking_shown: true,
            details_shown: false,
            theme_mode: ThemeMode::Dark,
            ..Default::default()
        };
        prefs
            .extra
            .insert("custom".into(), serde_json::json!("value"));

        save_to(&p, &prefs).unwrap();
        let loaded = load_from(&p);
        assert!(!loaded.bell, "bell mismatch");
        assert_eq!(loaded.verbosity, Verbosity::Quiet, "verbosity mismatch");
        assert!(loaded.thinking_shown, "thinking_shown mismatch");
        assert!(!loaded.details_shown, "details_shown mismatch");
        assert_eq!(loaded.theme_mode, ThemeMode::Dark, "theme_mode mismatch");
        assert_eq!(
            loaded.extra.get("custom").unwrap(),
            &serde_json::json!("value"),
            "custom extra field mismatch"
        );
    }

    #[test]
    fn reasoning_view_reads_the_older_switch_and_round_trips() {
        let dir = tempfile::tempdir().unwrap();
        let p = dir.path().join("tui.json");
        assert_eq!(load_from(&p).reasoning(), ReasoningView::Auto);
        for (old, view) in [
            (r#"{"thinking_shown":true}"#, ReasoningView::Open),
            (r#"{"thinking_shown":false}"#, ReasoningView::Auto),
            (r#"{"bell":false}"#, ReasoningView::Auto),
        ] {
            std::fs::write(&p, old).unwrap();
            assert_eq!(load_from(&p).reasoning(), view, "{old}");
        }
        for (view, shown) in [
            (ReasoningView::Auto, false),
            (ReasoningView::Open, true),
            (ReasoningView::Folded, false),
        ] {
            std::fs::write(&p, r#"{"thinking_shown":true,"unknown_key":"keep_me"}"#).unwrap();
            let mut prefs = load_from(&p);
            prefs.set_reasoning(view);
            save_to(&p, &prefs).unwrap();
            let loaded = load_from(&p);
            assert_eq!(loaded.reasoning(), view);
            // An older version reads the switch and keeps the rest.
            assert_eq!(loaded.thinking_shown, shown);
            assert_eq!(loaded.extra["unknown_key"], "keep_me");
        }
    }

    #[test]
    fn reduced_motion_defaults_off_and_round_trips_through_the_prefs_file() {
        let dir = tempfile::tempdir().unwrap();
        let p = dir.path().join("tui.json");
        assert!(!Prefs::default().reduced_motion);
        assert!(!load_from(&p).reduced_motion);

        save_reduced_motion_to(&p, true).unwrap();
        assert!(load_from(&p).reduced_motion);
        save_reduced_motion_to(&p, false).unwrap();
        assert!(!load_from(&p).reduced_motion);
    }

    #[test]
    fn saving_reduced_motion_preserves_other_fields_and_unknown_keys() {
        let dir = tempfile::tempdir().unwrap();
        let p = dir.path().join("tui.json");
        std::fs::write(
            &p,
            r#"{"bell":false,"verbosity":"quiet","unknown_key":"keep_me"}"#,
        )
        .unwrap();
        save_reduced_motion_to(&p, true).unwrap();
        let loaded = load_from(&p);
        assert!(loaded.reduced_motion);
        assert!(!loaded.bell);
        assert_eq!(loaded.verbosity, Verbosity::Quiet);
        assert_eq!(
            loaded.extra.get("unknown_key").unwrap(),
            &serde_json::json!("keep_me")
        );
    }

    #[test]
    fn prefs_corrupt_file_falls_back_to_defaults_without_panic() {
        let dir = tempfile::tempdir().unwrap();
        let p = dir.path().join("tui.json");
        std::fs::write(&p, "{not json}").unwrap();

        let loaded = load_from(&p);
        assert_eq!(loaded, Prefs::default());
    }

    #[test]
    fn prefs_missing_file_returns_defaults() {
        let dir = tempfile::tempdir().unwrap();
        let p = dir.path().join("missing.json");
        assert_eq!(load_from(&p), Prefs::default());
    }

    #[test]
    fn prefs_unknown_fields_are_preserved_on_rewrite() {
        let dir = tempfile::tempdir().unwrap();
        let p = dir.path().join("tui.json");

        std::fs::write(&p, r#"{"bell":false,"unknown_key":"keep_me"}"#).unwrap();
        let mut loaded = load_from(&p);
        loaded.verbosity = Verbosity::Chatty;
        save_to(&p, &loaded).unwrap();

        let text = std::fs::read_to_string(&p).unwrap();
        assert!(text.contains("unknown_key"));
        assert!(text.contains("keep_me"));
    }

    #[test]
    fn prefs_save_creates_missing_parent_directories() {
        let dir = tempfile::tempdir().unwrap();
        let p = dir.path().join("nested").join("kepik").join("tui.json");
        save_to(&p, &Prefs::default()).unwrap();
        assert!(p.exists());
    }

    #[test]
    fn theme_mode_round_trips_through_the_prefs_file() {
        let dir = tempfile::tempdir().unwrap();
        let p = dir.path().join("tui.json");
        save_theme_mode_to(&p, ThemeMode::Light).unwrap();
        assert_eq!(load_from(&p).theme_mode, ThemeMode::Light);
        save_theme_mode_to(&p, ThemeMode::Dark).unwrap();
        assert_eq!(load_from(&p).theme_mode, ThemeMode::Dark);
        // A file that never mentioned theme_mode loads as Auto and is not
        // forced into a mode by merely saving another field.
        let fresh = dir.path().join("fresh.json");
        std::fs::write(&fresh, r#"{"bell":false}"#).unwrap();
        assert_eq!(load_from(&fresh).theme_mode, ThemeMode::Auto);
    }

    #[test]
    fn saving_theme_mode_preserves_other_fields_and_unknown_keys() {
        let dir = tempfile::tempdir().unwrap();
        let p = dir.path().join("tui.json");
        std::fs::write(&p, r#"{"bell":false,"unknown_key":"keep_me"}"#).unwrap();
        save_theme_mode_to(&p, ThemeMode::Light).unwrap();
        let loaded = load_from(&p);
        assert_eq!(loaded.theme_mode, ThemeMode::Light);
        assert!(!loaded.bell);
        assert_eq!(
            loaded.extra.get("unknown_key").unwrap(),
            &serde_json::json!("keep_me")
        );
    }
}
