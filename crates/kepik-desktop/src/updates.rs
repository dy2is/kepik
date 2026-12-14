//! Quiet, opt-out Windows release notifications. No automatic download.
use crate::{
    design::{self, Theme},
    tr,
};
use egui::{vec2, Context, Ui};
use egui_phosphor::regular as ic;
use kepik_updates::{Prepared, Release};
use serde::{Deserialize, Serialize};
use std::{
    sync::mpsc::{self, Receiver, TryRecvError},
    time::{Duration, Instant},
};

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Channel {
    Off,
    Stable,
    Nightly,
}
impl Default for Channel {
    fn default() -> Self {
        if kepik_updates::is_nightly() {
            Self::Nightly
        } else {
            Self::Stable
        }
    }
}

enum Message {
    Found(Option<Release>),
    Failed,
    Progress(u8),
    Ready(Prepared),
}
#[derive(Default, Debug, Clone, Copy, PartialEq)]
enum Status {
    #[default]
    Idle,
    Checking,
    Offline,
    Empty,
    Latest,
    Available,
    Download(u8),
    Ready,
    Failed,
}

#[derive(Default)]
pub(super) struct Updates {
    managed: bool,
    channel: Option<Channel>,
    next: Option<Instant>,
    rx: Option<Receiver<Message>>,
    release: Option<Release>,
    status: Status,
    pending: Option<Prepared>,
}

impl Updates {
    pub fn for_installation() -> Self {
        #[cfg(windows)]
        {
            use windows::Win32::{
                Foundation::APPMODEL_ERROR_NO_PACKAGE,
                Storage::Packaging::Appx::GetCurrentPackageFullName,
            };
            let mut size = 0;
            // SAFETY: null buffer with length zero requests only the required size.
            // Only a definite absence of package identity permits in-place updates.
            let status = unsafe { GetCurrentPackageFullName(&mut size, None) };
            Self {
                managed: status != APPMODEL_ERROR_NO_PACKAGE,
                ..Default::default()
            }
        }
        #[cfg(not(windows))]
        Self::default()
    }

    fn check(&mut self, ctx: &Context, channel: Channel) {
        self.channel = Some(channel);
        self.rx = None;
        self.release = None;
        self.pending = None;
        self.status = Status::Idle;
        self.next = None;
        if channel == Channel::Off || !cfg!(windows) {
            return;
        }
        self.status = Status::Checking;
        let (tx, rx) = mpsc::channel();
        self.rx = Some(rx);
        let wake = ctx.clone();
        std::thread::spawn(move || {
            let reply = match kepik_updates::check(channel == Channel::Nightly) {
                Ok(release) => Message::Found(release),
                Err(_) => Message::Failed,
            };
            let _ = tx.send(reply);
            wake.request_repaint();
        });
    }

    pub fn poll(&mut self, ctx: &Context, channel: Channel) {
        if self.managed {
            return;
        }
        // A preference reset must not discard an approved update. The user
        // can still cancel it explicitly from Settings.
        if self.pending.is_none()
            && !matches!(self.status, Status::Download(_))
            && (self.channel != Some(channel) || self.next.is_some_and(|t| Instant::now() >= t))
        {
            self.check(ctx, channel);
        }
        while let Some(rx) = &self.rx {
            let msg = match rx.try_recv() {
                Ok(msg) => msg,
                Err(TryRecvError::Empty) => break,
                Err(_) => Message::Failed,
            };
            match msg {
                Message::Found(Some(release)) if release.ordering().is_gt() => {
                    self.release = Some(release);
                    self.status = Status::Available;
                }
                Message::Found(Some(_)) => self.status = Status::Latest,
                Message::Found(None) => self.status = Status::Empty,
                Message::Failed => {
                    self.status = if self.release.is_some() {
                        Status::Failed
                    } else {
                        Status::Offline
                    }
                }
                Message::Progress(percent) => {
                    self.status = Status::Download(percent);
                    continue;
                }
                Message::Ready(package) => {
                    self.pending = Some(package);
                    self.status = Status::Ready;
                }
            }
            self.rx = None;
            if self.pending.is_none() {
                let delay = Duration::from_secs(6 * 3600);
                self.next = Some(Instant::now() + delay);
                ctx.request_repaint_after(delay);
            }
        }
    }

    fn fetch(&mut self, ctx: &Context) {
        let Some(release) = self.release.clone() else {
            return;
        };
        if self.rx.is_some() || self.pending.is_some() {
            return;
        }
        if !kepik_updates::trusted_build() {
            if release.open().is_err() {
                self.status = Status::Failed;
            }
            return;
        }
        self.next = None;
        self.status = Status::Download(0);
        let (tx, rx) = mpsc::channel();
        self.rx = Some(rx);
        let wake = ctx.clone();
        std::thread::spawn(move || {
            let mut last = 0;
            let result = kepik_updates::acquire(&release, |fraction| {
                let percent = (fraction * 100.) as u8;
                if percent != last {
                    last = percent;
                    tx.send(Message::Progress(percent))
                        .map_err(|_| std::io::ErrorKind::Interrupted)?;
                    wake.request_repaint();
                }
                Ok(())
            });
            let _ = tx.send(result.map_or(Message::Failed, Message::Ready));
            wake.request_repaint();
        });
    }

    pub fn width(&self) -> f32 {
        if self.release.is_some() {
            43.
        } else {
            0.
        }
    }

    pub fn badge(&mut self, ui: &mut Ui, t: Theme) {
        let Some(release) = &self.release else { return };
        let label = format!("Kepik {}\n{}", release.tag(), self.label());
        let response = self.button(ui, t, &label);
        if response.clicked() {
            if self.pending.is_some() {
                ui.ctx().send_viewport_cmd(egui::ViewportCommand::Close);
                return;
            }
            self.fetch(ui.ctx());
        }
    }

    fn button(&self, ui: &mut Ui, t: Theme, label: &str) -> egui::Response {
        let glyph = match self.status {
            Status::Ready => ic::CHECK,
            Status::Failed => ic::WARNING,
            Status::Download(_) => ic::ARROWS_CLOCKWISE,
            _ => ic::DOWNLOAD_SIMPLE,
        };
        let response = design::control(ui, t, glyph, "", design::Kind::Tonal, vec2(40., 40.))
            .on_hover_text(label);
        response.widget_info(|| {
            egui::WidgetInfo::labeled(egui::WidgetType::Button, response.enabled(), label)
        });
        if let Status::Download(percent) = self.status {
            // Trace the real download progress. No idle animation or timer.
            let points = (0..=percent.min(100))
                .map(|n| {
                    let angle = std::f32::consts::TAU * (f32::from(n) / 100. - 0.25);
                    response.rect.center() + egui::Vec2::angled(angle) * 17.
                })
                .collect::<Vec<_>>();
            if points.len() > 1 {
                ui.painter().add(egui::Shape::line(
                    points,
                    egui::Stroke::new(2.0_f32, t.on_accent),
                ));
            }
        }
        response
    }

    fn label(&self) -> String {
        match self.status {
            Status::Idle => tr("Automatic checks are off"),
            Status::Checking => tr("Checking GitHub…"),
            Status::Offline => tr("GitHub is unavailable"),
            Status::Empty => tr("No release on this channel yet"),
            Status::Latest => tr("No newer version on this channel"),
            Status::Available if !kepik_updates::trusted_build() => {
                tr("Update available · Open GitHub")
            }
            Status::Available => tr("Download and install when Kepik closes"),
            Status::Ready => tr("Install on close · Click to close now"),
            Status::Failed => tr("Update failed · Try again"),
            Status::Download(percent) => return format!("{} {percent}%", tr("Downloading")),
        }
        .to_owned()
    }

    pub fn settings(&mut self, ui: &mut Ui, t: Theme, channel: &mut Channel) {
        if self.managed {
            ui.label(tr("Windows manages updates for this package."));
            return;
        }
        ui.add_enabled_ui(
            self.pending.is_none() && !matches!(self.status, Status::Download(_)),
            |ui| {
                crate::preferences::segments(
                    ui,
                    t,
                    channel,
                    [
                        (Channel::Off, tr("Off")),
                        (Channel::Stable, "Stable"),
                        (Channel::Nightly, "Nightly"),
                    ],
                );
            },
        );
        ui.add_space(6.);
        let tag = self
            .release
            .as_ref()
            .map(|r| format!("{} · ", r.tag()))
            .unwrap_or_default();
        ui.label(format!("{tag}{}", self.label()));
        if (self.pending.is_some() || matches!(self.status, Status::Download(_)))
            && crate::panels::action(ui, t, ic::X, tr("Cancel update"))
        {
            self.rx = None;
            self.pending = None;
            self.status = Status::Available;
            self.next = Some(Instant::now() + Duration::from_secs(6 * 3600));
            return;
        }
        if *channel != Channel::Off && self.rx.is_none() && self.pending.is_none() {
            if self.release.is_some() {
                if crate::panels::action(ui, t, ic::DOWNLOAD_SIMPLE, tr("Get update")) {
                    self.fetch(ui.ctx());
                }
            } else if crate::panels::action(ui, t, ic::ARROWS_CLOCKWISE, tr("Check now")) {
                self.check(ui.ctx(), *channel);
            }
        }
    }

    pub fn finish(&mut self) {
        if let Some(package) = self.pending.take() {
            let result = std::env::current_exe().and_then(|path| {
                let dir = path.parent().ok_or(std::io::ErrorKind::NotFound)?;
                package.start(dir, true)
            });
            if result.is_err() {
                rfd::MessageDialog::new()
                    .set_title("Kepik")
                    .set_description(tr("Update could not start. The current version was kept."))
                    .show();
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn managed_package_never_starts_a_github_check() {
        let mut updates = Updates {
            managed: true,
            ..Default::default()
        };
        let ctx = Context::default();
        for channel in [Channel::Stable, Channel::Nightly, Channel::Off] {
            updates.poll(&ctx, channel);
            assert!(updates.channel.is_none() && updates.rx.is_none());
            assert_eq!(updates.width(), 0.);
        }
    }

    #[test]
    fn download_progress_keeps_the_same_hit_target_and_never_steals_focus() {
        let ctx = Context::default();
        design::fonts(&ctx);
        let theme = Theme::new(egui::Color32::BLUE, false, false);
        theme.apply(&ctx);
        let mut updates = Updates::default();
        for status in [
            Status::Available,
            Status::Download(0),
            Status::Download(55),
            Status::Download(100),
            Status::Ready,
            Status::Failed,
        ] {
            updates.status = status;
            let output = ctx.run(Default::default(), |ctx| {
                egui::CentralPanel::default().show(ctx, |ui| {
                    let response = updates.button(ui, theme, &updates.label());
                    assert_eq!(response.rect.size(), vec2(40., 40.));
                    assert!(!response.has_focus());
                });
            });
            if status == Status::Download(55) {
                assert!(output.shapes.iter().any(
                    |entry| matches!(&entry.shape,egui::Shape::Path(path) if path.points.len()==56)
                ));
            }
        }
    }

    #[test]
    fn idle_checks_and_errors_do_not_create_title_bar_noise() {
        let mut updates = Updates::default();
        for status in [
            Status::Checking,
            Status::Empty,
            Status::Offline,
            Status::Latest,
        ] {
            updates.status = status;
            assert_eq!(updates.width(), 0.);
        }
        updates.check(&Context::default(), Channel::Off);
        assert!(updates.rx.is_none() && updates.next.is_none());
    }
}
