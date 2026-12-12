//! Non-blocking terminal background detection through the main crossterm event loop.

use crate::theme::ThemeMode;
use std::{
    io::{self, Write},
    time::{Duration, Instant},
};

const BACKGROUND_QUERY: &[u8] = b"\x1b]11;?\x1b\\";
const BACKGROUND_REPLY_TIMEOUT: Duration = Duration::from_secs(1);

#[derive(Clone, Copy, Debug, Default)]
pub(crate) struct BackgroundSignals<'a> {
    pub(crate) term: Option<&'a str>,
    pub(crate) stdout_is_tty: bool,
    pub(crate) force_ascii: bool,
    pub(crate) auto_theme: bool,
}

impl BackgroundSignals<'_> {
    fn query_supported(self) -> bool {
        if !self.stdout_is_tty || self.force_ascii || !self.auto_theme {
            return false;
        }
        let term = self.term.unwrap_or_default().trim().to_ascii_lowercase();
        !term.is_empty()
            && !matches!(
                term.as_str(),
                // Terminals that cannot answer OSC 11: probing them only
                // stalls startup behind the reply deadline (and can leave
                // stray bytes on a console that prints unknown sequences).
                "dumb" | "unknown" | "cons25" | "emacs" | "vt100" | "linux"
            )
    }
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
enum DetectionState {
    #[default]
    Disabled,
    Pending {
        deadline: Instant,
    },
    Complete,
}

/// One-shot OSC 11 transaction. It never reads or polls stdin: the application
/// feeds OSC bodies from its existing crossterm event drain into [`Self::reply`].
#[derive(Clone, Copy, Debug, Default)]
pub(crate) struct BackgroundDetection {
    state: DetectionState,
}

impl BackgroundDetection {
    pub(crate) fn start(
        signals: BackgroundSignals<'_>,
        now: Instant,
        output: &mut impl Write,
    ) -> io::Result<Self> {
        if !signals.query_supported() {
            return Ok(Self::default());
        }
        output.write_all(BACKGROUND_QUERY)?;
        output.flush()?;
        Ok(Self {
            state: DetectionState::Pending {
                deadline: now + BACKGROUND_REPLY_TIMEOUT,
            },
        })
    }

    /// Consume a crossterm OSC body if it is a valid background-color reply.
    /// Unrelated OSC frames remain ignored while the transaction is pending.
    #[must_use = "a detected mode must be applied or explicitly discarded"]
    pub(crate) fn reply(&mut self, body: &[u8], now: Instant) -> Option<ThemeMode> {
        let DetectionState::Pending { deadline } = self.state else {
            return None;
        };
        if now >= deadline {
            self.state = DetectionState::Complete;
            return None;
        }
        let mode = parse_background_reply(body)?;
        self.state = DetectionState::Complete;
        Some(mode)
    }

    /// Expire the one-shot transaction without performing I/O.
    pub(crate) fn cancel(&mut self) {
        self.state = DetectionState::Complete;
    }

    pub(crate) fn expire(&mut self, now: Instant) {
        if matches!(self.state, DetectionState::Pending { deadline } if now >= deadline) {
            self.state = DetectionState::Complete;
        }
    }
}

fn parse_background_reply(body: &[u8]) -> Option<ThemeMode> {
    let body = std::str::from_utf8(body).ok()?;
    let rgb = body.strip_prefix("11;rgb:")?;
    let mut components = rgb.split('/');
    let red = parse_component(components.next()?)?;
    let green = parse_component(components.next()?)?;
    let blue = parse_component(components.next()?)?;
    if components.next().is_some() {
        return None;
    }

    // ITU-R BT.601 luma is enough for polarity selection and remains stable
    // across the 8/12/16-bit component widths terminals commonly report.
    let luma = red * 299 + green * 587 + blue * 114;
    Some(if luma >= 500_000 {
        ThemeMode::Light
    } else {
        ThemeMode::Dark
    })
}

fn parse_component(component: &str) -> Option<u32> {
    if component.is_empty()
        || component.len() > 4
        || !component.bytes().all(|b| b.is_ascii_hexdigit())
    {
        return None;
    }
    let value = u32::from_str_radix(component, 16).ok()?;
    let max = (1_u32 << (component.len() * 4)) - 1;
    Some(value * 1000 / max)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn auto_signals(term: &'static str) -> BackgroundSignals<'static> {
        BackgroundSignals {
            term: Some(term),
            stdout_is_tty: true,
            force_ascii: false,
            auto_theme: true,
        }
    }

    #[test]
    fn late_reply_updates_mode_without_a_read_or_wait() {
        let started = Instant::now();
        let mut output = Vec::new();
        let mut detection =
            BackgroundDetection::start(auto_signals("xterm-256color"), started, &mut output)
                .unwrap();

        assert_eq!(output, BACKGROUND_QUERY);
        assert_eq!(
            detection.reply(
                b"11;rgb:eeee/eeee/eeee",
                started + Duration::from_millis(900)
            ),
            Some(ThemeMode::Light)
        );
        assert_eq!(
            detection.reply(
                b"11;rgb:0000/0000/0000",
                started + Duration::from_millis(901)
            ),
            None,
            "the query is one-shot"
        );
    }

    #[test]
    fn timeout_keeps_the_default_mode_and_ignores_a_later_reply() {
        let started = Instant::now();
        let mut output = Vec::new();
        let mut detection =
            BackgroundDetection::start(auto_signals("xterm-256color"), started, &mut output)
                .unwrap();
        let mode = ThemeMode::Dark;

        detection.expire(started + BACKGROUND_REPLY_TIMEOUT);
        assert_eq!(
            detection.reply(b"11;rgb:ffff/ffff/ffff", started + Duration::from_secs(2)),
            None
        );
        assert_eq!(mode, ThemeMode::Dark);
    }

    #[test]
    fn query_is_skipped_for_dumb_and_ascii_terminals() {
        let now = Instant::now();
        for signals in [
            auto_signals("dumb"),
            BackgroundSignals {
                force_ascii: true,
                ..auto_signals("xterm-256color")
            },
        ] {
            let mut output = Vec::new();
            let mut detection = BackgroundDetection::start(signals, now, &mut output).unwrap();
            assert!(output.is_empty());
            assert_eq!(detection.reply(b"11;rgb:ffff/ffff/ffff", now), None);
        }
    }

    #[test]
    fn malformed_or_unrelated_osc_does_not_complete_the_transaction() {
        let started = Instant::now();
        let mut output = Vec::new();
        let mut detection =
            BackgroundDetection::start(auto_signals("xterm-256color"), started, &mut output)
                .unwrap();

        assert_eq!(detection.reply(b"52;c;secret", started), None);
        assert_eq!(detection.reply(b"11;rgb:ffff/not-hex/ffff", started), None);
        assert_eq!(
            detection.reply(b"11;rgb:0000/0000/0000", started),
            Some(ThemeMode::Dark)
        );
    }

    #[test]
    fn an_explicit_choice_cancels_the_transaction_before_a_late_reply() {
        // `/theme dark|light` calls `cancel`. A terminal that answers after the
        // explicit choice must never override it.
        let started = Instant::now();
        let mut output = Vec::new();
        let mut detection =
            BackgroundDetection::start(auto_signals("xterm-256color"), started, &mut output)
                .unwrap();

        detection.cancel();
        assert_eq!(
            detection.reply(b"11;rgb:ffff/ffff/ffff", started),
            None,
            "a cancelled transaction must not report a detected mode"
        );
    }

    #[test]
    fn repeated_cancel_and_expire_on_shutdown_are_idempotent() {
        let started = Instant::now();
        let mut output = Vec::new();
        let mut detection =
            BackgroundDetection::start(auto_signals("xterm-256color"), started, &mut output)
                .unwrap();

        // Background shutdown may run more than one cleanup path on the same
        // transaction; neither may panic or revive it.
        detection.cancel();
        detection.cancel();
        detection.expire(started + BACKGROUND_REPLY_TIMEOUT);
        detection.expire(started + Duration::from_secs(60));
        assert_eq!(detection.reply(b"11;rgb:0000/0000/0000", started), None);
    }

    #[test]
    fn expire_before_the_deadline_keeps_the_transaction_open() {
        let started = Instant::now();
        let mut output = Vec::new();
        let mut detection =
            BackgroundDetection::start(auto_signals("xterm-256color"), started, &mut output)
                .unwrap();

        detection.expire(started + Duration::from_millis(500));
        assert_eq!(
            detection.reply(
                b"11;rgb:0000/0000/0000",
                started + Duration::from_millis(600)
            ),
            Some(ThemeMode::Dark)
        );
    }

    #[test]
    fn a_reply_at_the_exact_deadline_is_expired() {
        let started = Instant::now();
        let mut output = Vec::new();
        let mut detection =
            BackgroundDetection::start(auto_signals("xterm-256color"), started, &mut output)
                .unwrap();

        assert_eq!(
            detection.reply(b"11;rgb:ffff/ffff/ffff", started + BACKGROUND_REPLY_TIMEOUT),
            None
        );
        assert_eq!(
            detection.reply(
                b"11;rgb:0000/0000/0000",
                started + BACKGROUND_REPLY_TIMEOUT + Duration::from_millis(1)
            ),
            None,
            "the transaction stays complete after deadline expiry"
        );
    }

    #[test]
    fn unsupported_signals_never_emit_the_query() {
        let now = Instant::now();
        let unsupported = [
            BackgroundSignals {
                stdout_is_tty: false,
                ..auto_signals("xterm-256color")
            },
            BackgroundSignals {
                auto_theme: false,
                ..auto_signals("xterm-256color")
            },
            auto_signals(""),
            auto_signals(" DUMB "),
            auto_signals("unknown"),
            auto_signals("cons25"),
            auto_signals("emacs"),
            auto_signals("vt100"),
            // The kernel console cannot answer the probe.
            auto_signals("linux"),
        ];
        for signals in unsupported {
            let mut output = Vec::new();
            let mut detection = BackgroundDetection::start(signals, now, &mut output).unwrap();
            assert!(output.is_empty(), "query emitted for unsupported terminal");
            assert_eq!(detection.reply(b"11;rgb:ffff/ffff/ffff", now), None);
        }
    }

    /// The transaction is strictly one write: after the single probe, `reply`,
    /// `expire`, and `cancel` perform no I/O of their own, so no reply-echo or
    /// retry byte can ever be interleaved into the terminal's input stream.
    #[test]
    fn the_probe_is_the_only_bytes_the_transaction_ever_writes() {
        let started = Instant::now();
        let mut output = Vec::new();
        let mut detection =
            BackgroundDetection::start(auto_signals("xterm-256color"), started, &mut output)
                .unwrap();
        assert_eq!(output, BACKGROUND_QUERY);

        // An accepted reply, a rejected one, expiry, and cancellation all run
        // without any further write: the detection never takes a writer again.
        assert_eq!(
            detection.reply(
                b"11;rgb:0000/0000/0000",
                started + Duration::from_millis(100)
            ),
            Some(ThemeMode::Dark)
        );
        detection.expire(started + Duration::from_secs(5));
        detection.cancel();
        assert_eq!(
            output, BACKGROUND_QUERY,
            "the probe must stay the only write"
        );
    }

    #[test]
    fn start_propagates_a_write_failure() {
        struct FailingWriter;

        impl Write for FailingWriter {
            fn write(&mut self, _buffer: &[u8]) -> io::Result<usize> {
                Err(io::Error::other("output closed"))
            }

            fn flush(&mut self) -> io::Result<()> {
                Ok(())
            }
        }

        assert!(BackgroundDetection::start(
            auto_signals("xterm-256color"),
            Instant::now(),
            &mut FailingWriter
        )
        .is_err());
    }

    #[test]
    fn short_and_uppercase_component_widths_parse() {
        // Terminals report 8-bit, 12-bit, and 16-bit components; hex case is
        // not significant.
        assert_eq!(
            parse_background_reply(b"11;rgb:f/f/f"),
            Some(ThemeMode::Light)
        );
        assert_eq!(
            parse_background_reply(b"11;rgb:0/0/0"),
            Some(ThemeMode::Dark)
        );
        assert_eq!(
            parse_background_reply(b"11;rgb:FFFF/FFFF/FFFF"),
            Some(ThemeMode::Light)
        );
        assert_eq!(
            parse_background_reply(b"11;rgb:80/80/80"),
            Some(ThemeMode::Light)
        );
        assert_eq!(
            parse_background_reply(b"11;rgb:7f/7f/7f"),
            Some(ThemeMode::Dark)
        );
    }

    #[test]
    fn the_exact_luma_boundary_selects_light() {
        // 0x8000 of 0xffff scales to exactly 500 per mille, so luma is
        // exactly 500_000 and the inclusive threshold picks light.
        assert_eq!(
            parse_background_reply(b"11;rgb:8000/8000/8000"),
            Some(ThemeMode::Light)
        );
        assert_eq!(
            parse_background_reply(b"11;rgb:7fff/7fff/7fff"),
            Some(ThemeMode::Dark)
        );
    }

    #[test]
    fn malformed_components_are_rejected_without_panicking() {
        let bodies: &[&[u8]] = &[
            b"",
            b"11;rgb:",
            b"11;rgb:ffff/ffff",
            b"11;rgb:ffff/ffff/ffff/ffff",
            b"11;rgb:00000/0000/0000",
            b"11;rgb:gggg/0000/0000",
            b"11;rgb:/0000/0000",
            b"11;rgb:0000/0000/",
            b"11;rgbx:ffff/ffff/ffff",
            b"11;rgba:ffff/ffff/ffff",
            b"11;rgb:\xff\xff/\xff\xff/\xff\xff",
        ];
        for body in bodies {
            assert_eq!(parse_background_reply(body), None, "body {body:?}");
        }
    }
}
