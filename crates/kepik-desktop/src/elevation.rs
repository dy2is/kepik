//! An administrator window is a separate process. Only Windows grants elevation.
//! Neither a model request nor a receipt can start a privileged process.
use super::*;
use design::{icons as ic, type_scale as ty, Kind};
use std::io;
use std::sync::mpsc::{self, Receiver, TryRecvError};

#[cfg(windows)]
mod native;

pub(super) const MARKER: &str = "--kepik-admin-window";

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub(crate) enum Request {
    OpenWindow,
    EnableStartup,
}

#[derive(Default)]
pub(super) struct State {
    // None on other platforms and when the Windows token could not be queried.
    elevated: Option<bool>,
    pending: Option<Request>,
    worker: Option<Receiver<io::Result<()>>>,
    notice: Option<&'static str>,
}

const CANCELLED: &str =
    "The Windows prompt was cancelled. This window keeps its current permissions.";
const FAILED: &str = "Windows could not open an administrator window. Check your account and the local installation.";
const UNKNOWN: &str = "Kepik could not verify this window’s Windows permissions. Administrator requests are unavailable.";

fn launch() -> io::Result<()> {
    // Even an accidental confirmation in an interactive test must stay inert.
    if cfg!(test) {
        return Err(io::Error::from_raw_os_error(1223));
    }
    #[cfg(windows)]
    return native::launch();
    #[cfg(not(windows))]
    Err(io::ErrorKind::Unsupported.into())
}

fn failure(error: io::Error) -> &'static str {
    if error.raw_os_error() == Some(1223) {
        CANCELLED
    } else {
        FAILED
    }
}

fn offer_id() -> Id {
    Id::new("windows-admin-offer")
}
fn click_id() -> Id {
    Id::new("windows-admin-click")
}
pub(crate) fn can_offer_window(ctx: &Context) -> bool {
    ctx.data(|d| d.get_temp::<bool>(offer_id()) == Some(true))
}
pub(crate) fn request_window(ctx: &Context) {
    if can_offer_window(ctx) {
        ctx.data_mut(|d| d.insert_temp(click_id(), true));
    }
}
pub(crate) fn take_window_request(ctx: &Context) -> bool {
    ctx.data_mut(|d| d.remove_temp::<bool>(click_id()))
        .unwrap_or(false)
}
#[cfg(test)]
pub(crate) fn set_test_window_offer(ctx: &Context, allowed: bool) {
    ctx.data_mut(|d| d.insert_temp(offer_id(), allowed));
}

impl State {
    pub(super) fn startup(argument: Option<&std::ffi::OsStr>, prefs: &Preferences) -> Option<Self> {
        #[cfg(windows)]
        let elevated = native::elevated().ok();
        #[cfg(not(windows))]
        let elevated = None;
        let mut state = Self {
            elevated,
            ..Self::default()
        };
        // The fixed marker neither grants access nor selects a project. No
        // directory from a shortcut or command line is silently elevated.
        if cfg!(windows) && elevated.is_none() {
            state.notice = Some(UNKNOWN);
        } else if state.should_launch(prefs.request_admin_on_start, argument.is_some()) {
            match std::thread::Builder::new().spawn(launch).and_then(|task| {
                task.join()
                    .unwrap_or_else(|_| Err(io::Error::other("UAC worker stopped")))
            }) {
                Ok(()) => return None,
                Err(error) => state.notice = Some(failure(error)),
            }
        } else if cfg!(windows)
            && argument == Some(std::ffi::OsStr::new(MARKER))
            && !state.is_elevated()
        {
            state.notice = Some(FAILED);
        }
        Some(state)
    }

    fn should_launch(&self, enabled: bool, has_argument: bool) -> bool {
        enabled && !has_argument && self.elevated == Some(false)
    }

    pub(super) fn is_elevated(&self) -> bool {
        self.elevated == Some(true)
    }

    pub(super) fn publish(&self, ctx: &Context) {
        ctx.data_mut(|d| d.insert_temp(offer_id(), self.elevated == Some(false)));
    }

    pub(super) fn blocking(&self) -> bool {
        self.pending.is_some() || self.notice.is_some() || self.worker.is_some()
    }

    pub(super) fn request(&mut self, request: Request) {
        if self.blocking() || (request == Request::OpenWindow && self.is_elevated()) {
            return;
        }
        self.pending = Some(request);
    }

    #[cfg(test)]
    pub(crate) fn pending(&self) -> Option<Request> {
        self.pending
    }

    fn open_window(&mut self, ctx: Context) {
        if self.elevated != Some(false) || self.worker.is_some() {
            self.notice = Some(UNKNOWN);
            return;
        }
        let (tx, rx) = mpsc::channel();
        match std::thread::Builder::new().spawn(move || {
            let _ = tx.send(launch());
            ctx.request_repaint();
        }) {
            Ok(_) => self.worker = Some(rx),
            Err(_) => self.notice = Some(FAILED),
        }
    }

    fn poll(&mut self) {
        if let Some(rx) = &self.worker {
            self.notice = match rx.try_recv() {
                Ok(Ok(())) => None,
                Ok(Err(err)) => Some(failure(err)),
                Err(TryRecvError::Disconnected) => Some(FAILED),
                Err(TryRecvError::Empty) => return,
            };
            self.worker = None;
        }
    }

    pub(super) fn banner(&self, ctx: &Context, t: Theme) {
        if !self.is_elevated() {
            return;
        }
        TopBottomPanel::top("administrator-active")
            .frame(
                Frame::NONE
                    .fill(t.error_container)
                    .inner_margin(Margin::symmetric(12, 5)),
            )
            .show_separator_line(false)
            .show(ctx, |ui| {
                ui.horizontal(|ui| {
                    ui.label(
                        RichText::new(ic::WARNING)
                            .font(design::filled_symbol(20.))
                            .color(t.on_error_container),
                    );
                    ui.add(
                        Label::new(
                            RichText::new(tr("Administrator access until this window closes"))
                                .font(ty::emphasized(ty::label_large()))
                                .color(t.on_error_container),
                        )
                        .wrap(),
                    );
                });
            });
    }
}

impl Desktop {
    pub(super) fn elevation_dialog(&mut self, ctx: &Context) {
        if take_window_request(ctx) && self.elevation.elevated == Some(false) {
            self.elevation.request(Request::OpenWindow);
        }
        self.elevation.poll();
        if !self.elevation.blocking() {
            return;
        }
        let t = self.theme;
        let request = self.elevation.pending;
        let waiting = self.elevation.worker.is_some();
        let startup = request == Some(Request::EnableStartup);
        let width = (ctx.screen_rect().width() - 64.).clamp(200., 408.);
        let mut confirm = false;
        let mut cancel = false;
        let modal = Modal::new(Id::new("admin-warning"))
            .frame(Frame::NONE.fill(t.surface).inner_margin(20).corner_radius(design::shape::XL))
            .backdrop_color(t.scrim.gamma_multiply(0.55))
            .show(ctx, |ui| {
                ui.set_width(width);
                ui.horizontal_top(|ui| {
                    ui.label(RichText::new(ic::WARNING).font(design::filled_symbol(25.)).color(t.error));
                    ui.add(Label::new(RichText::new(tr("Windows administrator")).font(ty::emphasized(ty::title_large())).color(t.text)).wrap());
                });
                ui.add_space(8.);
                if waiting {
                    ui.label(tr("Waiting for Windows approval…"));
                    return;
                }
                let detail = if let Some(message) = self.elevation.notice {
                    message
                } else if startup {
                    "At each normal launch, Windows will be asked to open Kepik as administrator. Cancel the prompt to open a standard window. This setting stores no password."
                } else {
                    "Windows will ask to open a separate window. Your draft stays here. Open a trusted conversation there and request only the step you need. Nothing is retried automatically."
                };
                ScrollArea::vertical().max_height((ctx.screen_rect().height() - 238.).max(60.)).show(ui, |ui| {
                    ui.set_width(ui.available_width());
                    if request.is_some() {
                        Frame::NONE.fill(t.error_container).corner_radius(design::shape::MEDIUM).inner_margin(12)
                            .show(ui, |ui| {
                                ui.add(Label::new(RichText::new(tr("All chats and tools in that window can use administrator rights within their permissions. A mistake could erase files, change security settings or prevent Windows from starting."))
                                    .font(ty::emphasized(ty::body_medium())).color(t.on_error_container)).wrap());
                            });
                        ui.add_space(10.);
                    }
                    ui.add(Label::new(RichText::new(tr(detail)).font(ty::body_medium()).color(t.text)).wrap());
                });
                ui.add_space(12.);
                let size = vec2(width, 42.);
                if request.is_some() {
                    let label = if startup { tr("Enable startup request") } else { tr("Continue to Windows") };
                    confirm = design::control(ui, t, ic::WINDOWS_LOGO, label, Kind::Tonal, size).clicked();
                }
                cancel = design::control(ui, t, "", if request.is_some() { tr("Cancel") } else { tr("Close") }, Kind::Plain, size).clicked();
            });
        if !waiting && (cancel || modal.should_close()) {
            self.elevation.pending = None;
            self.elevation.notice = None;
        } else if confirm {
            match self.elevation.pending.take() {
                Some(Request::OpenWindow) => self.elevation.open_window(ctx.clone()),
                Some(Request::EnableStartup) if !self.persist_admin_choice(true) => {
                    self.elevation.notice = Some("Could not save your desktop preferences.");
                }
                Some(Request::EnableStartup) | None => {}
            }
        }
        if cancel || confirm || !self.elevation.blocking() {
            ctx.request_repaint();
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn uac_startup_needs_explicit_opt_in_a_standard_token_and_no_project_argument() {
        for elevated in [None, Some(false), Some(true)] {
            let state = State {
                elevated,
                ..State::default()
            };
            assert!(!state.should_launch(false, false));
            assert!(!state.should_launch(true, true));
            assert_eq!(state.should_launch(true, false), elevated == Some(false));
            let ctx = Context::default();
            state.publish(&ctx);
            assert_eq!(can_offer_window(&ctx), elevated == Some(false));
        }
    }

    #[test]
    fn uac_rejects_duplicate_requests_and_never_promotes_the_calling_window() {
        let mut state = State {
            elevated: Some(true),
            ..State::default()
        };
        state.request(Request::OpenWindow);
        assert!(!state.blocking());
        state.elevated = Some(false);
        state.request(Request::OpenWindow);
        state.request(Request::EnableStartup);
        assert_eq!(state.pending(), Some(Request::OpenWindow));
        assert!(state.worker.is_none());
        for (result, notice) in [
            (Err(io::Error::from_raw_os_error(1223)), Some(CANCELLED)),
            (Err(io::Error::from_raw_os_error(5)), Some(FAILED)),
            (Ok(()), None),
        ] {
            let (tx, rx) = mpsc::channel();
            state.pending = None;
            state.notice = None;
            state.worker = Some(rx);
            state.request(Request::OpenWindow);
            assert_eq!(state.pending(), None);
            tx.send(result).unwrap();
            state.poll();
            assert!(state.worker.is_none());
            assert_eq!(state.notice, notice);
            assert_eq!(state.elevated, Some(false));
        }
    }

    #[test]
    fn uac_warning_is_dismissible_and_cannot_submit_the_draft() {
        let (bridge, _peer) = bridge::fixture::pair();
        let ctx = Context::default();
        ctx.enable_accesskit();
        design::fonts(&ctx);
        let mut app = Desktop::with_bridge(&ctx, None, bridge, Default::default());
        app.draft = "untouched".into();
        app.elevation.elevated = Some(false);
        app.elevation.publish(&ctx);
        for kind in [Request::OpenWindow, Request::EnableStartup] {
            if kind == Request::OpenWindow {
                request_window(&ctx);
            } else {
                app.elevation.request(kind);
            }
            let input = |events| RawInput {
                screen_rect: Some(Rect::from_min_size(Pos2::ZERO, vec2(354., 408.))),
                events,
                ..Default::default()
            };
            let _ = ctx.run(input(vec![]), |ctx| app.elevation_dialog(ctx));
            let out = ctx.run(input(vec![]), |ctx| app.elevation_dialog(ctx));
            let tree = out.platform_output.accesskit_update.unwrap();
            let action = if kind == Request::OpenWindow {
                "Continue to Windows"
            } else {
                "Enable startup request"
            };
            for label in [tr(action), tr("Cancel")] {
                let button = tree
                    .nodes
                    .iter()
                    .find(|(_, n)| n.label() == Some(label))
                    .unwrap()
                    .1
                    .bounds()
                    .unwrap();
                assert!(button.y0 >= 0. && button.y1 <= 409., "{label}: {button:?}");
            }
            assert_eq!(app.elevation.pending(), Some(kind));
            let escape = Event::Key {
                key: Key::Escape,
                physical_key: None,
                pressed: true,
                repeat: false,
                modifiers: Modifiers::NONE,
            };
            let _ = ctx.run(input(vec![escape]), |ctx| app.elevation_dialog(ctx));
            assert!(!app.elevation.blocking());
            assert!(!app.prefs.request_admin_on_start);
            assert_eq!(app.draft, "untouched");
        }
    }
}
