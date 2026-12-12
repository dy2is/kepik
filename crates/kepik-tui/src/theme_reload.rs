//! /theme command parsing and reload request/commit helpers.

use crate::state::ViewState;
use crate::theme::{Theme, ThemeMode};
use std::io;
use std::panic::{catch_unwind, AssertUnwindSafe};

/// Consume only implemented exact operations, never a prompt with arguments.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum ThemeCommand {
    Reload,
    Select(ThemeMode),
    /// Terminal auto-detection is ephemeral; never persist a mode choice.
    Detected(ThemeMode),
}

pub(crate) fn theme_command(input: &str) -> Option<ThemeCommand> {
    match input {
        "/theme reload" => Some(ThemeCommand::Reload),
        "/theme dark" => Some(ThemeCommand::Select(ThemeMode::Dark)),
        "/theme light" => Some(ThemeCommand::Select(ThemeMode::Light)),
        _ => None,
    }
}

/// Record an explicit mode choice and name the request notice. Kept apart
/// from the loader so tests can pin the file the preference lands in; a
/// plain reload never reaches this.
fn persist_select_notice(
    mode: ThemeMode,
    save: impl FnOnce(crate::prefs::ThemeMode) -> io::Result<()>,
) -> &'static str {
    match save(mode.to_preference()) {
        Ok(()) => "theme reload requested; preference saved",
        Err(_) => "theme reload requested; preference save failed",
    }
}

/// One read-only filesystem load runs off the terminal event loop. Plain
/// reloads and automatic detections are coalesced while a result is pending;
/// an explicit `/theme dark|light` supersedes the pending load instead, so the
/// newest choice is never swallowed by one still in flight.
pub(crate) fn request_theme_reload(
    pending: &mut Option<tokio::sync::oneshot::Receiver<io::Result<Theme>>>,
    command: ThemeCommand,
    active_mode: ThemeMode,
) -> &'static str {
    request_theme_reload_with(pending, command, active_mode, crate::prefs::save_theme_mode)
}

fn request_theme_reload_with(
    pending: &mut Option<tokio::sync::oneshot::Receiver<io::Result<Theme>>>,
    command: ThemeCommand,
    active_mode: ThemeMode,
    save: impl FnOnce(crate::prefs::ThemeMode) -> io::Result<()>,
) -> &'static str {
    // An explicit `/theme dark|light` is the persisted preference; a plain
    // reload never touches it. The choice is recorded when the request starts
    // so it survives restarts even when this session keeps its last-good
    // palette because the source is unreadable right now.
    let (notice, supersedes) = match command {
        ThemeCommand::Reload => ("theme reload requested", false),
        ThemeCommand::Select(mode) => (persist_select_notice(mode, save), true),
        ThemeCommand::Detected(_) => ("theme background detected", false),
    };
    if supersedes {
        // The newest explicit choice wins even while a loader is in flight.
        // Dropping the receiver turns the superseded task's send into a no-op,
        // so a wedged or slow load can never block the next choice forever.
        *pending = None;
    } else if pending.is_some() {
        return "theme reload pending; no duplicate started";
    }
    let (sender, receiver) = tokio::sync::oneshot::channel();
    tokio::task::spawn_blocking(move || {
        let _ = sender.send(load_theme(command, active_mode));
    });
    *pending = Some(receiver);
    notice
}

/// Run one read-only load. A malformed source that trips a panic inside the
/// palette parser must degrade to the retained palette — never tear down the
/// session or print a panic report into the alternate screen mid-frame.
fn load_theme(command: ThemeCommand, active_mode: ThemeMode) -> io::Result<Theme> {
    catch_theme_panic(move || match command {
        ThemeCommand::Reload => {
            #[cfg(windows)]
            let mode = if crate::prefs::load().theme_mode == crate::prefs::ThemeMode::Auto {
                ThemeMode::from_preference(crate::prefs::ThemeMode::Auto)
            } else {
                active_mode
            };
            #[cfg(not(windows))]
            let mode = active_mode;
            Theme::try_load_mode(mode)
        }
        ThemeCommand::Select(mode) | ThemeCommand::Detected(mode) => Theme::select_mode(mode),
    })
}

fn catch_theme_panic(load: impl FnOnce() -> io::Result<Theme>) -> io::Result<Theme> {
    catch_unwind(AssertUnwindSafe(load))
        .unwrap_or_else(|_| Err(io::Error::other("theme loader panicked; palette retained")))
}

pub(crate) fn commit_theme_reload(
    result: io::Result<Theme>,
    theme: &mut Theme,
    view: &mut ViewState,
) -> &'static str {
    match result {
        Ok(candidate) if candidate == *theme => "theme unchanged",
        Ok(candidate) => {
            // Layout and chrome switch together at the next paint. No ledger,
            // gate, queue, prompt, or provider state is changed by this reload.
            view.recompute_layout(&candidate);
            *theme = candidate;
            "theme reloaded"
        }
        Err(_) => "theme reload failed; current palette retained",
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn select_persists_the_mode_preference_and_reports_a_failed_save() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("prefs").join("tui.json");
        let notice = persist_select_notice(ThemeMode::Light, |mode| {
            crate::prefs::save_theme_mode_to(&path, mode)
        });
        assert_eq!(notice, "theme reload requested; preference saved");
        let prefs = crate::prefs::load_from(&path);
        assert_eq!(prefs.theme_mode, crate::prefs::ThemeMode::Light);
        // The persisted spelling resolves back to the requested mode.
        assert_eq!(
            ThemeMode::from_preference(prefs.theme_mode),
            ThemeMode::Light
        );

        let notice =
            persist_select_notice(ThemeMode::Dark, |_| Err(io::Error::other("unwritable")));
        assert_eq!(notice, "theme reload requested; preference save failed");
    }

    #[tokio::test]
    async fn an_explicit_select_supersedes_a_pending_load_and_still_persists() {
        let saved = std::cell::Cell::new(None);
        let (_sender, receiver) = tokio::sync::oneshot::channel::<io::Result<Theme>>();
        let mut pending = Some(receiver);

        let notice = request_theme_reload_with(
            &mut pending,
            ThemeCommand::Select(ThemeMode::Light),
            ThemeMode::Dark,
            |mode| {
                saved.set(Some(mode));
                Ok(())
            },
        );
        assert_eq!(notice, "theme reload requested; preference saved");
        assert_eq!(saved.get(), Some(crate::prefs::ThemeMode::Light));
        // The pending slot holds a NEW receiver: the superseded load is gone
        // and the session can never be wedged behind it.
        assert!(pending.is_some());
    }

    #[test]
    fn plain_reload_and_detection_still_coalesce_while_pending() {
        let (_sender, receiver) = tokio::sync::oneshot::channel::<io::Result<Theme>>();
        let mut pending = Some(receiver);

        assert_eq!(
            request_theme_reload_with(&mut pending, ThemeCommand::Reload, ThemeMode::Dark, |_| {
                panic!("a coalesced reload must not persist anything")
            }),
            "theme reload pending; no duplicate started"
        );
        assert_eq!(
            request_theme_reload_with(
                &mut pending,
                ThemeCommand::Detected(ThemeMode::Light),
                ThemeMode::Dark,
                |_| panic!("a coalesced detection must not persist anything")
            ),
            "theme reload pending; no duplicate started"
        );
        assert!(pending.is_some());
    }

    #[test]
    fn a_loader_panic_becomes_a_failed_reload_that_retains_the_palette() {
        let result = catch_theme_panic(|| panic!("malformed source"));
        assert_eq!(
            result.unwrap_err().to_string(),
            "theme loader panicked; palette retained"
        );
        let result = catch_theme_panic(|| Ok(Theme::stock_for_tests(ThemeMode::Dark)));
        assert!(result.is_ok());
    }
}
