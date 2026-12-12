//! Development and evidence tooling entry point.
//!
//! Not a product surface. Every subcommand takes explicit inputs, refuses
//! fail-closed, and can never approve, waive, sign or promote a gate.

use kepik_devtools::support::{ExitCode, ToolError};
use kepik_devtools::{chat_check, fixture_scan, model_evidence, pty_bench, r1_lab};

type Handler = fn(&[String]) -> Result<ExitCode, ToolError>;

/// Every subcommand, in the order the help text lists it.
fn registry() -> Vec<(&'static str, Handler)> {
    let mut all = Vec::new();
    for module in [
        fixture_scan::subcommands(),
        model_evidence::subcommands(),
        pty_bench::subcommands(),
        chat_check::subcommands(),
        r1_lab::subcommands(),
    ] {
        all.extend(module);
    }
    all
}

fn main() {
    let mut args = std::env::args().skip(1);
    let Some(name) = args.next() else {
        eprintln!("{}", help());
        std::process::exit(ExitCode::Usage.code());
    };
    if name == "--help" || name == "-h" || name == "help" {
        println!("{}", help());
        return;
    }
    let rest: Vec<String> = args.collect();
    let registry = registry();
    let Some((_, handler)) = registry.iter().find(|(candidate, _)| *candidate == name) else {
        eprintln!("kepik-devtools: unknown subcommand {name:?}\n");
        eprintln!("{}", help());
        std::process::exit(ExitCode::Usage.code());
    };
    match handler(&rest) {
        Ok(code) => std::process::exit(code.code()),
        Err(error) => {
            eprintln!("kepik-devtools {name}: {error}");
            std::process::exit(ExitCode::Usage.code());
        }
    }
}

fn help() -> String {
    let mut text = String::from(
        "kepik-devtools — development and evidence tooling; not a product surface\n\n\
         Usage: kepik-devtools <subcommand> [args...]\n\n\
         Subcommands:\n",
    );
    for (name, _) in registry() {
        text.push_str(&format!("  {name}\n"));
    }
    text.push_str(
        "\nEvery tool writes evidence outside the repository and never replaces an\n\
         existing file. Nothing here can approve, waive, sign or promote a gate.\n",
    );
    text
}
