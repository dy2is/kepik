use crossterm::{
    cursor,
    event::{
        DisableBracketedPaste, DisableMouseCapture, EnableBracketedPaste, EnableMouseCapture,
        KeyboardEnhancementFlags, PopKeyboardEnhancementFlags, PushKeyboardEnhancementFlags,
    },
    execute,
    style::{Attribute, ResetColor, SetAttribute},
    terminal,
};
use std::io::{self, IsTerminal, Write};
use std::sync::{
    atomic::{AtomicBool, Ordering},
    OnceLock,
};

static TERMINAL_ACTIVE: AtomicBool = AtomicBool::new(false);
static TERMINAL_ALTERNATE_SCREEN: AtomicBool = AtomicBool::new(false);
static TERMINAL_KEYBOARD_ENHANCED: AtomicBool = AtomicBool::new(false);
static TERMINAL_PANIC_HOOK: OnceLock<()> = OnceLock::new();

#[cfg(test)]
mod startup_response_tests;

pub(crate) mod agent_text;
pub mod app;
pub(crate) mod background;
pub mod buffer;
pub mod capability;
#[allow(dead_code)] // wired into render.rs after the help overlay lands
pub(crate) mod chrome;
pub mod commands;
pub(crate) mod settings;
// M3 Expressive ranks 5-6: state layers + Oklab LUT color animation.
// Presentation-only; the deterministic/reduced-motion policy gates every
// crossfade through the shared motion registry.
#[allow(dead_code)]
pub(crate) mod color_anim;
pub mod composer;
pub mod daemon_client;
pub(crate) mod diff_view;
pub(crate) mod gate_modal;
pub(crate) mod help_surface;
pub mod history;
pub mod input;
pub(crate) mod inspector;
pub(crate) mod keys;
pub mod markdown;
pub(crate) mod models;
// Motion governance is presentation-only client state. The scheme/spring/
// synchronized-output accessors are groundwork for the rank-2/3 motion kernel;
// the spinner-cadence gate is wired into app.rs now.
#[allow(dead_code)]
pub(crate) mod motion;
pub mod notices;
pub(crate) mod palette;
pub(crate) mod picker;
pub mod prefs;
pub mod python_history;
pub(crate) mod reasoning;
pub(crate) mod recovery_input;
pub mod reducer;
pub mod render;
// One-action GitHub issue draft: sends the daemon's `report` RPC and paints the
// daemon-built prefilled URL. It never builds the report or posts anything.
pub(crate) mod report;
mod scroll;
pub mod scrollbar;
pub(crate) mod service;
pub(crate) mod session_switcher;
pub mod sessions;
pub mod state;
pub(crate) mod surface;
pub mod theme;
pub mod theme_reload;
pub(crate) mod tool_card;
pub(crate) mod tool_grouping;
// M3 Expressive rank 7: presentation-only wait-class policy. The TURN lane's
// spinner/words track the real daemon wait class and halt on resolve and
// disconnect; it never enters the projection reducer or the wire.
pub(crate) mod wait;

pub use buffer::{Cell, CellBuffer};
pub use composer::{ComposerDraft, ComposerEditHistory, PromptHistory};
pub use markdown::{parse_markdown, render_markdown_block, MarkdownBlock, TextSpan};
pub use reducer::ProjectionReducer;
pub use render::TerminalRenderer;
pub use state::{
    GenerationState, HelpView, RenderLine, ReviewSnapshot, StyledSpan, Turn, ViewState,
};
pub use theme::{Theme, ThemeMode};

/// Owns the terminal modes enabled by this session, including partial entry.
/// Cleanup is best effort and resets cursor blinking to off; the terminal's
/// original blink setting cannot be queried or preserved here. A process-wide
/// panic hook resets modes before calling the previously installed hook.
pub struct TerminalSessionGuard {
    raw_mode: bool,
    alternate_screen: bool,
    mouse_capture: bool,
    bracketed_paste: bool,
    cursor_hidden: bool,
    cursor_blinking: bool,
    keyboard_enhanced: bool,
}

impl TerminalSessionGuard {
    pub fn require_interactive() -> io::Result<()> {
        Self::validate_tty(io::stdin().is_terminal(), io::stdout().is_terminal())
    }

    pub fn validate_tty(stdin_is_terminal: bool, stdout_is_terminal: bool) -> io::Result<()> {
        if stdin_is_terminal && stdout_is_terminal {
            Ok(())
        } else {
            Err(io::Error::new(
                io::ErrorKind::NotConnected,
                "kepik-tui requires an interactive terminal (stdin and stdout must be TTYs)",
            ))
        }
    }

    pub fn enter(stdout: &mut io::Stdout) -> io::Result<Self> {
        Self::enter_with_alternate_screen(stdout, true)
    }

    /// Enter the interactive terminal modes, optionally keeping the user's
    /// current screen rather than switching to an alternate screen.
    ///
    /// Interactive input is still required in either mode. The policy is
    /// intentionally explicit so capability detection cannot accidentally
    /// weaken the TTY check performed by [`Self::require_interactive`].
    pub fn enter_with_alternate_screen(
        stdout: &mut io::Stdout,
        use_alternate_screen: bool,
    ) -> io::Result<Self> {
        Self::require_interactive()?;
        let mut guard = Self::acquire()?;
        terminal::enable_raw_mode()?;
        guard.raw_mode = true;
        guard.enable_output_modes(stdout, use_alternate_screen)?;
        // Ctrl-M/Ctrl-I/Ctrl-H only reach the client as themselves when the
        // terminal disambiguates escape codes. The query runs in raw mode and
        // a terminal that does not answer simply keeps the legacy encoding.
        // `TERM=dumb` terminals cannot answer the query; skip its timeout.
        let dumb = std::env::var("TERM").is_ok_and(|term| term == "dumb");
        if !dumb && terminal::supports_keyboard_enhancement().unwrap_or(false) {
            guard.enable_keyboard_enhancement(stdout)?;
        }
        Ok(guard)
    }

    fn enable_keyboard_enhancement(&mut self, stdout: &mut impl Write) -> io::Result<()> {
        // Mark before writing so a partial write is still popped on exit.
        self.keyboard_enhanced = true;
        TERMINAL_KEYBOARD_ENHANCED.store(true, Ordering::SeqCst);
        crate::keys::set_enhanced(true);
        execute!(
            stdout,
            PushKeyboardEnhancementFlags(KeyboardEnhancementFlags::DISAMBIGUATE_ESCAPE_CODES)
        )
    }

    fn acquire() -> io::Result<Self> {
        TERMINAL_PANIC_HOOK.get_or_init(|| {
            let previous = std::panic::take_hook();
            std::panic::set_hook(Box::new(move |panic_info| {
                if TERMINAL_ACTIVE.load(Ordering::SeqCst) {
                    Self::reset_terminal_best_effort();
                }
                previous(panic_info);
            }));
        });
        TERMINAL_ACTIVE
            .compare_exchange(false, true, Ordering::SeqCst, Ordering::SeqCst)
            .map_err(|_| {
                io::Error::new(
                    io::ErrorKind::AlreadyExists,
                    "terminal session already active",
                )
            })?;
        Ok(Self {
            raw_mode: false,
            alternate_screen: false,
            mouse_capture: false,
            bracketed_paste: false,
            cursor_hidden: false,
            cursor_blinking: false,
            keyboard_enhanced: false,
        })
    }

    fn enable_output_modes(
        &mut self,
        stdout: &mut impl Write,
        use_alternate_screen: bool,
    ) -> io::Result<()> {
        if use_alternate_screen {
            // Mark before writing: an error can follow a partially applied
            // escape sequence (including a failed flush).
            self.alternate_screen = true;
            TERMINAL_ALTERNATE_SCREEN.store(true, Ordering::SeqCst);
            execute!(stdout, terminal::EnterAlternateScreen)?;
        }
        self.cursor_hidden = true;
        execute!(stdout, cursor::Hide)?;
        self.mouse_capture = true;
        execute!(stdout, EnableMouseCapture)?;
        self.bracketed_paste = true;
        execute!(stdout, EnableBracketedPaste)?;
        self.cursor_blinking = true;
        execute!(stdout, cursor::EnableBlinking)?;
        Ok(())
    }

    fn reset_terminal_best_effort() {
        let mut stdout = io::stdout();
        if TERMINAL_KEYBOARD_ENHANCED.swap(false, Ordering::SeqCst) {
            let _ = execute!(stdout, PopKeyboardEnhancementFlags);
            crate::keys::set_enhanced(false);
        }
        let _ = execute!(
            stdout,
            cursor::DisableBlinking,
            DisableBracketedPaste,
            DisableMouseCapture,
            cursor::Show,
            ResetColor,
            SetAttribute(Attribute::Reset),
        );
        if TERMINAL_ALTERNATE_SCREEN.load(Ordering::SeqCst) {
            let _ = execute!(stdout, terminal::LeaveAlternateScreen);
        }
        let _ = terminal::disable_raw_mode();
        let _ = stdout.flush();
    }

    fn restore(&mut self) {
        let mut stdout = io::stdout();
        // Reverse order of entry: the keyboard protocol was pushed last.
        if self.keyboard_enhanced {
            if TERMINAL_KEYBOARD_ENHANCED.swap(false, Ordering::SeqCst) {
                let _ = execute!(stdout, PopKeyboardEnhancementFlags);
            }
            crate::keys::set_enhanced(false);
            self.keyboard_enhanced = false;
        }
        if self.cursor_blinking {
            let _ = execute!(stdout, cursor::DisableBlinking);
            self.cursor_blinking = false;
        }
        if self.bracketed_paste {
            let _ = execute!(stdout, DisableBracketedPaste);
            self.bracketed_paste = false;
        }
        if self.mouse_capture {
            let _ = execute!(stdout, DisableMouseCapture);
            self.mouse_capture = false;
        }
        if self.cursor_hidden {
            let _ = execute!(stdout, cursor::Show);
            self.cursor_hidden = false;
        }
        let _ = execute!(stdout, ResetColor, SetAttribute(Attribute::Reset));
        if self.alternate_screen {
            let _ = execute!(stdout, terminal::LeaveAlternateScreen);
            self.alternate_screen = false;
            TERMINAL_ALTERNATE_SCREEN.store(false, Ordering::SeqCst);
        }
        if self.raw_mode {
            let _ = terminal::disable_raw_mode();
            self.raw_mode = false;
        }
        let _ = stdout.flush();
    }
}

impl Drop for TerminalSessionGuard {
    fn drop(&mut self) {
        self.restore();
        TERMINAL_ACTIVE.store(false, Ordering::SeqCst);
    }
}

#[cfg(test)]
mod terminal_tests {
    use super::*;

    struct FailFlush;

    impl Write for FailFlush {
        fn write(&mut self, bytes: &[u8]) -> io::Result<usize> {
            Ok(bytes.len())
        }

        fn flush(&mut self) -> io::Result<()> {
            Err(io::Error::other("injected terminal flush failure"))
        }
    }

    #[cfg(unix)]
    #[test]
    #[ignore = "requires an isolated real PTY; run with script -q -e -c"]
    fn raw_mode_is_restored_after_partial_entry_and_before_previous_panic_hook() {
        use std::sync::Arc;

        TerminalSessionGuard::require_interactive().unwrap();
        let local_flags = || {
            let mut attributes = std::mem::MaybeUninit::<libc::termios>::uninit();
            // SAFETY: stdin is a verified PTY and attributes is writable.
            assert_eq!(
                unsafe { libc::tcgetattr(libc::STDIN_FILENO, attributes.as_mut_ptr()) },
                0
            );
            // SAFETY: successful tcgetattr initialized attributes.
            unsafe { attributes.assume_init().c_lflag }
        };
        let original_flags = local_flags();
        assert_eq!(
            original_flags & (libc::ICANON | libc::ECHO),
            libc::ICANON | libc::ECHO
        );
        let previous_called = Arc::new(AtomicBool::new(false));
        let called = Arc::clone(&previous_called);
        // This ignored test must run alone in its process, before acquire
        // installs the once-only chained hook.
        std::panic::set_hook(Box::new(move |_| {
            assert_eq!(
                local_flags(),
                original_flags,
                "prior panic hook saw raw mode"
            );
            called.store(true, Ordering::SeqCst);
        }));
        let failed_entry = || -> io::Result<TerminalSessionGuard> {
            let mut guard = TerminalSessionGuard::acquire()?;
            terminal::enable_raw_mode()?;
            guard.raw_mode = true;
            assert_eq!(local_flags() & (libc::ICANON | libc::ECHO), 0);
            guard.enable_output_modes(&mut FailFlush, false)?;
            Ok(guard)
        };
        assert!(failed_entry().is_err());
        assert_eq!(
            local_flags(),
            original_flags,
            "partial entry leaked raw mode"
        );
        assert!(!TERMINAL_ACTIVE.load(Ordering::SeqCst));
        for _ in 0..2 {
            let panic = std::panic::catch_unwind(|| {
                let _guard =
                    TerminalSessionGuard::enter_with_alternate_screen(&mut io::stdout(), false)
                        .unwrap();
                assert_eq!(local_flags() & (libc::ICANON | libc::ECHO), 0);
                panic!("injected active-session panic");
            });
            assert!(panic.is_err());
            assert!(previous_called.swap(false, Ordering::SeqCst));
            assert_eq!(local_flags(), original_flags);
            assert!(!TERMINAL_ACTIVE.load(Ordering::SeqCst));
        }
    }

    #[test]
    fn partial_entry_owns_cleanup_and_rejects_a_second_guard() {
        let failed_entry = || -> io::Result<TerminalSessionGuard> {
            let mut guard = TerminalSessionGuard::acquire()?;
            assert!(TERMINAL_ACTIVE.load(Ordering::SeqCst));
            let error = TerminalSessionGuard::acquire().err().unwrap();
            assert_eq!(error.kind(), io::ErrorKind::AlreadyExists);
            assert!(TERMINAL_ACTIVE.load(Ordering::SeqCst));
            guard.enable_output_modes(&mut FailFlush, false)?;
            Ok(guard)
        };
        assert!(failed_entry().is_err());
        assert!(!TERMINAL_ACTIVE.load(Ordering::SeqCst));
        assert!(!TERMINAL_ALTERNATE_SCREEN.load(Ordering::SeqCst));
        drop(TerminalSessionGuard::acquire().unwrap());
    }
}
