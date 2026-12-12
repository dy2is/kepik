//! Panic-free stdout output for `kepik-cli`.
//!
//! Rust's std ignores `SIGPIPE`, so writing to a pipe whose reader has gone
//! away (for example `kepik-cli quality report ... | head -n 1`) fails with
//! [`std::io::ErrorKind::BrokenPipe`]. The std print-family macros panic on
//! any write error, which would turn an ordinary `| head` teardown into a
//! panic and a 101 exit. Every output site in the quality commands therefore
//! goes through this module:
//!
//! * [`write_stdout`] / [`write_stdout_line`] render [`fmt::Arguments`] into
//!   one buffer and write it to the locked stdout with `write_all`, returning
//!   the stream error unchanged. The `out!` / `outln!` macros append `?`, so
//!   a broken pipe propagates to `main`, which exits 0 with no message.
//!
//! Output bytes are identical to the std macros they replace: `out!` writes
//! no trailing newline and `outln!` appends exactly one `\n`.

use std::fmt;
use std::io::{self, Write};

/// Write formatted arguments to stdout, without a trailing newline.
///
/// The arguments are rendered into one buffer first so the stream receives a
/// single `write_all`; a closed pipe surfaces as one
/// [`io::ErrorKind::BrokenPipe`] error instead of a partially written line.
/// The caller decides what a write error means: every command propagates it
/// with `?`, and `main` maps `BrokenPipe` to a clean exit 0.
pub(crate) fn write_stdout(arguments: fmt::Arguments<'_>) -> io::Result<()> {
    io::stdout().lock().write_all(render(arguments).as_bytes())
}

/// Like [`write_stdout`], with exactly one trailing newline.
pub(crate) fn write_stdout_line(arguments: fmt::Arguments<'_>) -> io::Result<()> {
    let mut buffer = render(arguments);
    buffer.push('\n');
    io::stdout().lock().write_all(buffer.as_bytes())
}

/// Render `arguments` into an owned buffer.
///
/// `fmt::Write` for `String` is infallible, so the formatting result carries
/// no information; the only failure surface is the stream write itself.
fn render(arguments: fmt::Arguments<'_>) -> String {
    let mut buffer = String::new();
    let _ = fmt::write(&mut buffer, arguments);
    buffer
}

/// `print` replacement: write to stdout and propagate a write error with `?`.
/// The enclosing function must return [`io::Result`].
macro_rules! out {
    ($($arg:tt)*) => {
        $crate::output::write_stdout(format_args!($($arg)*))?
    };
}

/// `println` replacement: one trailing newline, then `?` like [`out!`].
macro_rules! outln {
    () => {
        $crate::output::write_stdout_line(format_args!(""))?
    };
    ($($arg:tt)*) => {
        $crate::output::write_stdout_line(format_args!($($arg)*))?
    };
}

pub(crate) use {out, outln};
