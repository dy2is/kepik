//! Material Symbols Rounded. Only the dedicated symbol families use this cmap.
//! Keep text, emoji and icon fallback independent, including in the installer.

pub const ARROW_CLOCKWISE: &str = "\u{e5d5}"; // refresh
pub const ARROW_COUNTER_CLOCKWISE: &str = "\u{e8b3}"; // history
pub const ARROW_DOWN: &str = "\u{e5db}"; // arrow_downward
pub const ARROW_LEFT: &str = "\u{e5c4}"; // arrow_back
pub const ARROW_SQUARE_OUT: &str = "\u{e89e}"; // open_in_new
pub const ARROW_UP: &str = "\u{e5d8}"; // arrow_upward
pub const ARROW_UP_RIGHT: &str = "\u{f1e1}"; // north_east
pub const ARROWS_CLOCKWISE: &str = "\u{e627}"; // sync
pub const ARROWS_IN_SIMPLE: &str = "\u{f507}"; // collapse_content
pub const ARROWS_OUT_SIMPLE: &str = "\u{f830}"; // expand_content
pub const BRAIN: &str = "\u{e10e}"; // neurology
pub const CARET_DOWN: &str = "\u{e313}"; // keyboard_arrow_down
pub const CARET_RIGHT: &str = "\u{e5cc}"; // chevron_right
pub const CHAT_CIRCLE_TEXT: &str = "\u{e0c9}"; // chat
pub const CHECK: &str = "\u{e668}"; // check
pub const CHECK_CIRCLE: &str = "\u{f0be}"; // check_circle
pub const CLOCK: &str = "\u{efd6}"; // schedule
pub const CLOUD_CHECK: &str = "\u{e2bf}"; // cloud_done
pub const CLOUD_SLASH: &str = "\u{e2c1}"; // cloud_off
pub const COPY: &str = "\u{e14d}"; // content_copy
pub const CPU: &str = "\u{e322}"; // memory
pub const DOTS_THREE: &str = "\u{e5d3}"; // more_horiz
pub const DOWNLOAD_SIMPLE: &str = "\u{f090}"; // download
pub const EYE: &str = "\u{e8f4}"; // visibility
pub const FOLDER_OPEN: &str = "\u{e2c8}"; // folder_open
pub const GAUGE: &str = "\u{e9e4}"; // speed
pub const GEAR: &str = "\u{e8b8}"; // settings
pub const GIT_BRANCH: &str = "\u{ebac}"; // fork_right
pub const HOURGLASS_SIMPLE: &str = "\u{e88b}"; // hourglass_empty
pub const INFO: &str = "\u{e88e}"; // info
pub const KEY: &str = "\u{e73c}"; // key
pub const KEYBOARD: &str = "\u{e312}"; // keyboard
pub const MAGNIFYING_GLASS: &str = "\u{ef7a}"; // search
pub const MINUS: &str = "\u{e15b}"; // remove
pub const MINUS_CIRCLE: &str = "\u{e888}"; // cancel
pub const NOTE_PENCIL: &str = "\u{f88d}"; // edit_square
pub const PALETTE: &str = "\u{e40a}"; // palette
pub const PAPERCLIP: &str = "\u{e226}"; // attach_file
pub const PATH: &str = "\u{eacd}"; // route
pub const PENCIL: &str = "\u{f603}"; // stylus_note
pub const PENCIL_SIMPLE: &str = "\u{f097}"; // edit
pub const PLUGS_CONNECTED: &str = "\u{efe6}"; // cable
pub const PLUS: &str = "\u{e145}"; // add
pub const QUESTION: &str = "\u{e8fd}"; // help
pub const SIDEBAR: &str = "\u{f717}"; // left_panel_close
pub const SLIDERS_HORIZONTAL: &str = "\u{e429}"; // tune
pub const STOP: &str = "\u{e047}"; // stop
pub const TERMINAL: &str = "\u{eb8e}"; // terminal
pub const TEXT_AA: &str = "\u{e262}"; // text_fields
pub const TRANSLATE: &str = "\u{e8e2}"; // translate
pub const TRASH: &str = "\u{e92e}"; // delete
pub const WARNING: &str = "\u{f083}"; // warning
pub const WARNING_CIRCLE: &str = "\u{f8b6}"; // error
pub const WINDOWS_LOGO: &str = "\u{e30c}"; // desktop_windows
pub const WRENCH: &str = "\u{f8cd}"; // build
pub const X: &str = "\u{e5cd}"; // close
pub const ARCHIVE: &str = "\u{e149}"; // archive
pub const UNARCHIVE: &str = "\u{e169}"; // unarchive
pub const PIN: &str = "\u{f027}"; // keep
pub const UNPIN: &str = "\u{e6f9}"; // keep_off
pub const LIBRARY: &str = "\u{e8af}"; // forum
pub const FOLDER: &str = "\u{e2c7}"; // folder
pub const ADD_FOLDER: &str = "\u{e2cc}"; // create_new_folder
pub const OPEN_PANEL: &str = "\u{f716}"; // left_panel_open
pub const DRAFT: &str = "\u{e66d}"; // draft
pub const FILTER: &str = "\u{e152}"; // filter_list
pub const CHAT: &str = "\u{e0cb}"; // chat_bubble
pub const NO_RESULTS: &str = "\u{ea76}"; // search_off
pub const FOLDER_OFF: &str = "\u{eb83}"; // folder_off
pub const SEND: &str = "\u{e163}"; // send
pub const LOCK: &str = "\u{e899}"; // lock
pub const UNDO: &str = "\u{e166}"; // undo
pub const ARROW_FORWARD: &str = "\u{e5c8}"; // arrow_forward
pub const ARROW_DROP_DOWN: &str = "\u{e5c5}"; // arrow_drop_down
pub const CHECK_SMALL: &str = "\u{f88b}"; // check_small
pub const MENU: &str = "\u{e5d2}"; // menu
pub const SEARCH: &str = "\u{ef7a}"; // search
pub const KEYBOARD_RETURN: &str = "\u{e31b}"; // keyboard_return
pub const SIGN_IN: &str = "\u{ea77}"; // login
pub const SIGN_OUT: &str = "\u{e9ba}"; // logout
pub const USER_SWITCH: &str = "\u{e9ed}"; // switch_account

#[test]
fn every_named_symbol_has_ink_in_each_optical_size() {
    use egui::*;
    let ctx = Context::default();
    super::fonts(&ctx);
    let _ = ctx.run(RawInput::default(), |ctx| {
        ctx.fonts(|fonts| {
            for font in [
                super::symbol(20.),
                super::symbol(24.),
                super::filled_symbol(24.),
            ] {
                for glyph in [
                    ARROW_CLOCKWISE,
                    ARROW_COUNTER_CLOCKWISE,
                    ARROW_DOWN,
                    ARROW_LEFT,
                    ARROW_SQUARE_OUT,
                    ARROW_UP,
                    ARROW_UP_RIGHT,
                    ARROWS_CLOCKWISE,
                    ARROWS_IN_SIMPLE,
                    ARROWS_OUT_SIMPLE,
                    BRAIN,
                    CARET_DOWN,
                    CARET_RIGHT,
                    CHAT_CIRCLE_TEXT,
                    CHECK,
                    CHECK_CIRCLE,
                    CLOCK,
                    CLOUD_CHECK,
                    CLOUD_SLASH,
                    COPY,
                    CPU,
                    DOTS_THREE,
                    DOWNLOAD_SIMPLE,
                    EYE,
                    FOLDER_OPEN,
                    GAUGE,
                    GEAR,
                    GIT_BRANCH,
                    HOURGLASS_SIMPLE,
                    INFO,
                    KEY,
                    KEYBOARD,
                    MAGNIFYING_GLASS,
                    MINUS,
                    MINUS_CIRCLE,
                    NOTE_PENCIL,
                    PALETTE,
                    PAPERCLIP,
                    PATH,
                    PENCIL,
                    PENCIL_SIMPLE,
                    PLUGS_CONNECTED,
                    PLUS,
                    QUESTION,
                    SIDEBAR,
                    SLIDERS_HORIZONTAL,
                    STOP,
                    TERMINAL,
                    TEXT_AA,
                    TRANSLATE,
                    TRASH,
                    WARNING,
                    WARNING_CIRCLE,
                    WINDOWS_LOGO,
                    WRENCH,
                    X,
                    ARCHIVE,
                    UNARCHIVE,
                    PIN,
                    UNPIN,
                    LIBRARY,
                    FOLDER,
                    ADD_FOLDER,
                    OPEN_PANEL,
                    DRAFT,
                    FILTER,
                    CHAT,
                    NO_RESULTS,
                    FOLDER_OFF,
                    SEND,
                    LOCK,
                    UNDO,
                    ARROW_FORWARD,
                    ARROW_DROP_DOWN,
                    CHECK_SMALL,
                    MENU,
                    SEARCH,
                    KEYBOARD_RETURN,
                    SIGN_IN,
                    SIGN_OUT,
                    USER_SWITCH,
                ] {
                    let c = glyph.chars().next().unwrap();
                    assert!(
                        fonts.has_glyph(&font, c) && fonts.glyph_width(&font, c) > font.size * 0.55,
                        "{c:?} in {font:?}"
                    );
                }
            }
        });
    });
}
