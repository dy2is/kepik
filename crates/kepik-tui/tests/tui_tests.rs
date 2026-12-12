use crossterm::style::Color;
use kepik_tui::{CellBuffer, TerminalRenderer, Theme, ViewState};

#[test]
fn test_cell_buffer_basic() {
    let mut buf = CellBuffer::new(10, 5);
    assert_eq!(buf.width, 10);
    assert_eq!(buf.height, 5);

    buf.set_string(0, 0, "hello", Color::White, Color::Black);
    let cell = buf.get(0, 0).unwrap();
    assert_eq!(cell.symbol, 'h');
    assert_eq!(cell.fg, Color::White);
    assert_eq!(cell.bg, Color::Black);
}

#[test]
fn test_renderer_initialization() {
    let theme = Theme::load();
    let mut view_state = ViewState::new(80, 24);
    view_state.push_turn("Hello world".into(), true, &theme);

    let renderer = TerminalRenderer::new(80, 24);
    assert_eq!(renderer.width(), 80);
    assert_eq!(renderer.height(), 24);
}

#[test]
fn test_markdown_rich_formatting() {
    let theme = Theme::load();
    let mut view_state = ViewState::new(80, 24);
    view_state.push_turn("Hello **bold** *italic* `code`".into(), false, &theme);

    assert!(!view_state.wrapped_lines.is_empty());
    let line = &view_state.wrapped_lines[0];
    assert!(line.spans.len() >= 4);

    let bold_span = line.spans.iter().find(|s| s.text == "bold").unwrap();
    assert!(bold_span.bold);

    let italic_span = line.spans.iter().find(|s| s.text == "italic").unwrap();
    assert!(italic_span.italic);

    let code_span = line.spans.iter().find(|s| s.text == "code").unwrap();
    assert_eq!(code_span.fg, theme.accent);
}

#[test]
fn terminal_guard_refuses_non_interactive_streams_before_terminal_modes_change() {
    use kepik_tui::TerminalSessionGuard;

    assert!(TerminalSessionGuard::validate_tty(true, true).is_ok());
    for (stdin_is_terminal, stdout_is_terminal) in [(false, true), (true, false), (false, false)] {
        let error = TerminalSessionGuard::validate_tty(stdin_is_terminal, stdout_is_terminal)
            .expect_err("non-interactive runs must not enter full-screen mode");
        assert_eq!(error.kind(), std::io::ErrorKind::NotConnected);
        assert!(error.to_string().contains("interactive terminal"));
    }
}
