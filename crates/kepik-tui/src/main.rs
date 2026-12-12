use kepik_tui::app;

#[tokio::main]
async fn main() {
    // Exit through Display, not Debug: a Rust `Result` main prints
    // `Custom { kind: Other, ... }` struct dumps on failure; the operator
    // gets the message itself, once, after the terminal is restored.
    let code = match run().await {
        Ok(()) => 0,
        Err(error) => {
            eprintln!("kepik-tui: {error}");
            1
        }
    };
    std::process::exit(code);
}

async fn run() -> std::io::Result<()> {
    let no_alt_screen = std::env::var("KEPIK_TUI_NO_ALT_SCREEN")
        .map(|v| v == "1")
        .unwrap_or(false)
        || std::env::args().any(|arg| arg == "--no-alt-screen");
    app::run_with_alt_screen(!no_alt_screen).await
}
