use std::fmt::Arguments;
use std::io::{self, Write};

/// Diagnostics are best effort. Losing the stderr reader must not stop the
/// daemon or bypass an otherwise valid startup.
pub(crate) fn stderr(message: Arguments<'_>) {
    let _ = writeln!(io::stderr().lock(), "{message}");
}
