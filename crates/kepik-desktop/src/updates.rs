//! Quiet, opt-out GitHub release notifications and in-app Windows updates.
use crate::design::icons as ic;
use crate::preferences::locale;
use crate::{
    design::{self, motion::Spring, shape, type_scale, Interaction, Kind, Theme},
    panels::{group, subtitle},
    tr,
};
use chrono::Datelike;
use egui::{
    lerp, pos2, vec2, Align, Align2, Color32, Context, CornerRadius, CursorIcon, Frame, Id, Label,
    Margin, Rect, Response, RichText, Sense, Shape, Stroke, StrokeKind, Ui, Vec2, ViewportCommand,
    WidgetInfo, WidgetType,
};
use kepik_updates::{Prepared, Release, ReleaseChannel};
use serde::{Deserialize, Serialize};
use std::{
    sync::mpsc::{self, Receiver, TryRecvError},
    time::{Duration, Instant},
};

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Channel {
    #[serde(alias = "Off")]
    Off,
    #[serde(alias = "Stable")]
    Stable,
    #[serde(alias = "Preview")]
    Preview,
    #[serde(alias = "Nightly")]
    Nightly,
}

impl Default for Channel {
    fn default() -> Self {
        if kepik_updates::current_preview_build().is_some() {
            Self::Preview
        } else if kepik_updates::is_nightly() {
            Self::Nightly
        } else {
            Self::Stable
        }
    }
}

impl Channel {
    pub const ALL: [Self; 4] = [Self::Off, Self::Stable, Self::Preview, Self::Nightly];

    pub fn index(self) -> usize {
        match self {
            Self::Off => 0,
            Self::Stable => 1,
            Self::Preview => 2,
            Self::Nightly => 3,
        }
    }

    pub fn release_channel(self) -> Option<ReleaseChannel> {
        match self {
            Self::Off => None,
            Self::Stable => Some(ReleaseChannel::Stable),
            Self::Preview => Some(ReleaseChannel::Preview),
            Self::Nightly => Some(ReleaseChannel::Nightly),
        }
    }

    pub fn label(self) -> &'static str {
        tr(match self {
            Self::Off => "Off",
            Self::Stable => "Stable",
            Self::Preview => "Preview",
            Self::Nightly => "Nightly",
        })
    }

    pub fn description(self) -> &'static str {
        tr(match self {
            Self::Off => "Automatic update checks are paused.",
            Self::Stable => "Tested public releases recommended for everyday use.",
            Self::Preview => "Early Windows builds with the latest features and fixes.",
            Self::Nightly => "Automated daily builds with the newest changes.",
        })
    }
}

enum Message {
    Found(Option<Release>),
    CheckFailed(Option<Duration>),
    Progress(f32),
    Ready(Prepared),
    DownloadFailed(String),
}

const CHECK_INTERVAL: Duration = Duration::from_secs(30 * 60);
const MAX_RETRY: Duration = Duration::from_secs(6 * 3600);
const RETRY_INTERVAL: Duration = Duration::from_secs(15 * 60);

#[derive(Clone)]
enum Failure {
    Check { rate_limited: bool },
    Other(String),
}

impl Failure {
    fn description(&self, automatic: bool) -> String {
        let cause = match self {
            Self::Check { rate_limited: true } => tr("GitHub temporarily limited update requests."),
            Self::Check {
                rate_limited: false,
            } => tr("Kepik couldn’t check GitHub for new releases."),
            Self::Other(message) => return message.clone(),
        };
        if automatic {
            format!("{cause} {}", tr("Kepik will try again automatically."))
        } else {
            cause.to_owned()
        }
    }
}

#[derive(Default, Debug, Clone, Copy, PartialEq)]
enum Status {
    #[default]
    Idle,
    Checking,
    Empty,
    Latest,
    Available,
    Download(u8),
    Ready,
    Failed,
}

#[derive(Clone)]
struct PillSnapshot {
    label: String,
    tooltip: String,
    status: Status,
    ready: bool,
}

#[derive(Default)]
pub(super) struct Updates {
    managed: bool,
    channel: Option<Channel>,
    next: Option<Instant>,
    failures: u32,
    rx: Option<Receiver<Message>>,
    release: Option<Release>,
    checked_release: Option<Release>,
    status: Status,
    progress: f32,
    error: Option<Failure>,
    pending: Option<Prepared>,
    open_requested: bool,
    pill_reveal: f32,
    pill_width: f32,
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

    pub fn has_attention(&self) -> bool {
        !self.managed
            && (self.release.is_some()
                || (self.next.is_some() && matches!(self.error, Some(Failure::Check { .. }))))
    }

    pub fn settings_summary(&self) -> &'static str {
        if !self.has_attention() {
            tr("Version, release channel and changelog")
        } else if self.release.is_some() {
            tr("Update available")
        } else {
            tr("Update check failed")
        }
    }

    pub fn take_open_request(&mut self) -> bool {
        std::mem::take(&mut self.open_requested)
    }

    fn check(&mut self, ctx: &Context, channel: Channel) {
        if self.channel != Some(channel) {
            self.channel = Some(channel);
            self.rx = None;
            self.release = None;
            self.checked_release = None;
            self.error = None;
            self.failures = 0;
            self.progress = 0.;
            self.status = Status::Idle;
            self.next = None;
        }
        let Some(release_channel) = channel.release_channel() else {
            return;
        };
        self.start_check(ctx, release_channel);
    }

    fn start_check(&mut self, ctx: &Context, release_channel: ReleaseChannel) {
        // Only a successful refresh or a channel change supersedes a known release.
        if self.rx.is_some() || self.pending.is_some() || self.managed {
            return;
        }
        self.error = None;
        self.progress = 0.;
        self.status = Status::Checking;
        self.next = None;
        let (tx, rx) = mpsc::channel();
        self.rx = Some(rx);
        let wake = ctx.clone();
        std::thread::spawn(move || {
            let reply = match kepik_updates::check_channel(release_channel) {
                Ok(release) => Message::Found(release),
                Err(err) => Message::CheckFailed(kepik_updates::retry_delay(&err)),
            };
            let _ = tx.send(reply);
            wake.request_repaint();
        });
    }

    pub fn poll(&mut self, ctx: &Context, channel: Channel) {
        if self.managed {
            return;
        }
        // Keep the original deadline while away. Focus restoration already
        // generates a frame, so there is no need to tick in the background.
        let foreground = ctx.input(|i| i.focused && i.viewport().minimized != Some(true));
        // A preference reset must not discard an approved update. The user
        // can still cancel it explicitly from Settings.
        if self.pending.is_none()
            && !matches!(self.status, Status::Download(_))
            && (self.channel != Some(channel)
                || (foreground && self.next.is_some_and(|t| Instant::now() >= t)))
        {
            self.check(ctx, channel);
        }
        while let Some(rx) = &self.rx {
            let msg = match rx.try_recv() {
                Ok(msg) => msg,
                Err(TryRecvError::Empty) => break,
                Err(_) if matches!(self.status, Status::Download(_)) => {
                    Message::DownloadFailed(tr("Download failed").to_owned())
                }
                Err(_) => Message::CheckFailed(None),
            };
            let mut delay = CHECK_INTERVAL;
            match msg {
                Message::Found(release) => {
                    self.failures = 0;
                    self.error = None;
                    self.release = release.as_ref().filter(|r| r.is_newer()).cloned();
                    self.status = if self.release.is_some() {
                        Status::Available
                    } else if release.is_some() {
                        Status::Latest
                    } else {
                        Status::Empty
                    };
                    self.checked_release = release;
                }
                Message::CheckFailed(retry_after) => {
                    delay = (RETRY_INTERVAL * (1 << self.failures.min(5)))
                        .min(MAX_RETRY)
                        .max(retry_after.unwrap_or_default());
                    self.failures = self.failures.saturating_add(1);
                    self.error = Some(Failure::Check {
                        rate_limited: retry_after.is_some(),
                    });
                    self.status = if self.release.is_some() {
                        Status::Available
                    } else {
                        Status::Failed
                    };
                }
                Message::DownloadFailed(err) => {
                    self.error = Some(Failure::Other(err));
                    self.progress = 0.;
                    self.status = Status::Failed;
                }
                Message::Progress(fraction) => {
                    self.progress = fraction.clamp(0., 1.);
                    self.status = Status::Download((self.progress * 100.).round() as u8);
                    continue;
                }
                Message::Ready(package) => {
                    self.pending = Some(package);
                    self.progress = 1.;
                    self.error = None;
                    self.status = Status::Ready;
                }
            }
            self.rx = None;
            self.schedule(channel, delay);
        }

        // An intervening repaint can replace the original wake-up. Re-arm
        // the same deadline, never a periodic UI timer.
        if let Some(deadline) = self.next.filter(|_| foreground) {
            ctx.request_repaint_after(deadline.saturating_duration_since(Instant::now()));
        }

        let motion = ctx.style().animation_time > 0.;
        let current = self.current_pill();
        let _ = self.sample_pill(ctx, motion, current);
    }

    fn schedule(&mut self, channel: Channel, delay: Duration) {
        self.next = if self.pending.is_none() && channel != Channel::Off {
            Instant::now().checked_add(delay)
        } else {
            None
        };
    }

    fn current_pill(&self) -> Option<PillSnapshot> {
        if !self.has_attention() {
            return None;
        }
        let Some(release) = self.release.as_ref() else {
            return Some(PillSnapshot {
                label: tr("Updates").to_owned(),
                tooltip: tr("Update check failed").to_owned(),
                status: Status::Failed,
                ready: false,
            });
        };
        Some(PillSnapshot {
            label: self.pill_label(),
            tooltip: format!("Kepik {}\n{}", release.tag(), self.status_tooltip()),
            status: self.status,
            ready: self.pending.is_some(),
        })
    }

    fn sample_pill(
        &mut self,
        ctx: &Context,
        motion: bool,
        current: Option<PillSnapshot>,
    ) -> Option<(design::motion::Retained<PillSnapshot>, f32)> {
        let retained = design::motion::retain(
            ctx,
            Id::new("titlebar-update-pill"),
            current.as_ref(),
            motion,
            design::motion::PresenceSpec::FAST,
        );
        let Some(retained) = retained else {
            self.pill_reveal = 0.;
            self.pill_width = 0.;
            return None;
        };
        let reveal = retained.presence.effects.clamp(0., 1.);
        let spatial = retained.presence.spatial.clamp(0., 1.);
        self.pill_reveal = reveal;
        let text_w = ctx.fonts(|fonts| {
            fonts
                .layout_no_wrap(
                    retained.value.label.clone(),
                    type_scale::emphasized(type_scale::label_medium()),
                    Color32::WHITE,
                )
                .size()
                .x
        });
        let full_w = (text_w + 40.).clamp(78., 128.);
        let anim_w = (full_w * spatial).round().max(1.);
        self.pill_width = anim_w + 3.;
        Some((retained, anim_w))
    }

    fn fetch(&mut self, ctx: &Context) {
        let Some(release) = self.release.clone() else {
            return;
        };
        if self.rx.is_some() || self.pending.is_some() {
            return;
        }
        if !kepik_updates::can_in_app_update() {
            self.open_release_in_browser(&release);
            return;
        }
        self.next = None;
        self.error = None;
        self.progress = 0.;
        self.status = Status::Download(0);
        let (tx, rx) = mpsc::channel();
        self.rx = Some(rx);
        let wake = ctx.clone();
        std::thread::spawn(move || {
            let mut last = -1.0_f32;
            let result = kepik_updates::acquire(&release, |fraction| {
                let clamped = fraction.clamp(0., 1.);
                if (clamped - last).abs() >= 0.004 || (clamped >= 1. && last < 1.) {
                    last = clamped;
                    tx.send(Message::Progress(clamped))
                        .map_err(|_| std::io::ErrorKind::Interrupted)?;
                    wake.request_repaint();
                }
                Ok(())
            });
            let reply = match result {
                Ok(prepared) => Message::Ready(prepared),
                Err(err) => Message::DownloadFailed(err.to_string()),
            };
            let _ = tx.send(reply);
            wake.request_repaint();
        });
    }

    fn open_release_in_browser(&mut self, release: &Release) {
        if let Err(err) = release.open() {
            self.error = Some(Failure::Other(format!(
                "{} ({err})",
                tr("Could not open the release page in your browser.")
            )));
            self.status = Status::Failed;
        }
    }

    pub fn width(&self) -> f32 {
        if self.has_attention() || self.pill_reveal > 0.001 {
            self.pill_width
        } else {
            0.
        }
    }

    fn pill_label(&self) -> String {
        match self.status {
            Status::Ready => tr("Restart").to_owned(),
            Status::Download(percent) => format!("{percent}%"),
            _ => tr("Update").to_owned(),
        }
    }

    pub fn badge(&mut self, ui: &mut Ui, t: Theme) {
        let current = self.current_pill();
        self.badge_with(ui, t, current);
    }

    fn badge_with(&mut self, ui: &mut Ui, t: Theme, current: Option<PillSnapshot>) {
        let Some((retained, anim_w)) = self.sample_pill(ui.ctx(), t.motion, current) else {
            return;
        };
        let reveal = retained.presence.effects.clamp(0., 1.);
        let interactive = retained.presence.interactive;
        let snap = retained.value;
        let response = ui
            .add_enabled_ui(interactive, |ui| {
                self.pill_button(ui, t, &snap, reveal, anim_w, interactive)
            })
            .inner;
        if interactive && response.clicked() {
            if snap.ready {
                ui.ctx().send_viewport_cmd(ViewportCommand::Close);
            } else {
                self.open_requested = true;
            }
        }
    }

    fn pill_button(
        &self,
        ui: &mut Ui,
        t: Theme,
        snap: &PillSnapshot,
        reveal: f32,
        anim_w: f32,
        interactive: bool,
    ) -> Response {
        let label = &snap.label;
        let tip = &snap.tooltip;
        let font = type_scale::emphasized(type_scale::label_medium());
        let sense = if interactive {
            Sense::click()
        } else {
            Sense::hover()
        };
        let (rect, response) = ui.allocate_exact_size(vec2(anim_w, 32.), sense);
        response.widget_info(|| WidgetInfo::labeled(WidgetType::Button, interactive, tip));
        let (fill, ink, icon) = match snap.status {
            Status::Ready => (t.primary, t.on_primary, ic::ARROW_CLOCKWISE),
            Status::Failed => (t.error_container, t.on_error_container, ic::WARNING),
            Status::Download(_) => (
                t.primary_container,
                t.on_primary_container,
                ic::DOWNLOAD_SIMPLE,
            ),
            _ => (
                t.primary_container,
                t.on_primary_container,
                ic::DOWNLOAD_SIMPLE,
            ),
        };
        let state = Interaction::sample(&response, t);
        let radius = CornerRadius::same(shape::full(32.));
        let p = ui.painter();
        p.rect_filled(rect, radius, fill.gamma_multiply(reveal));
        if let Status::Download(pct) = snap.status {
            let frac = (f32::from(pct) / 100.).clamp(0., 1.);
            if frac > 0.01 {
                let mut prog = rect;
                prog.max.x = lerp(rect.left()..=rect.right(), frac);
                let clipped = p.with_clip_rect(prog);
                clipped.rect_filled(rect, radius, t.primary.gamma_multiply(0.22 * reveal));
            }
        }
        state.paint(p, rect, radius, ink, ink);
        if rect.width() >= 28. {
            let clipped = p.with_clip_rect(rect);
            let ink_alpha = ink.gamma_multiply(reveal);
            clipped.text(
                rect.left_center() + vec2(15., 0.),
                Align2::CENTER_CENTER,
                icon,
                design::symbol(16.),
                ink_alpha,
            );
            let avail = (rect.width() - 34.).max(0.);
            let shown = design::elide(&clipped, label, font.clone(), avail);
            clipped.text(
                rect.left_center() + vec2(27., 0.),
                Align2::LEFT_CENTER,
                shown,
                font,
                ink_alpha,
            );
        }
        if interactive {
            response
                .on_hover_cursor(CursorIcon::PointingHand)
                .on_hover_text(tip)
        } else {
            response
        }
    }

    fn status_tooltip(&self) -> String {
        match self.status {
            Status::Idle => tr("Automatic updates are off").to_owned(),
            Status::Checking => tr("Checking for updates…").to_owned(),
            Status::Empty => tr("No releases on this channel yet").to_owned(),
            Status::Latest => tr("You’re up to date").to_owned(),
            Status::Available if !kepik_updates::can_in_app_update() => {
                tr("Open release page").to_owned()
            }
            Status::Available => tr("Download & install").to_owned(),
            Status::Ready => tr("Install on close · Click to close now").to_owned(),
            Status::Failed => tr("Update failed · Try again").to_owned(),
            Status::Download(percent) => format!("{} {percent}%", tr("Downloading")),
        }
    }

    pub fn settings(&mut self, ui: &mut Ui, t: Theme, channel: &mut Channel) {
        if self.managed {
            group(ui, t, |ui| {
                ui.horizontal(|ui| {
                    let (icon_rect, _) = ui.allocate_exact_size(Vec2::splat(40.), Sense::hover());
                    ui.painter().rect_filled(
                        icon_rect,
                        CornerRadius::same(shape::MEDIUM),
                        t.primary_container,
                    );
                    ui.painter().text(
                        icon_rect.center(),
                        Align2::CENTER_CENTER,
                        ic::WINDOWS_LOGO,
                        design::symbol(22.),
                        t.on_primary_container,
                    );
                    ui.vertical(|ui| {
                        ui.label(
                            RichText::new(format!("Kepik v{}", kepik_updates::build_version()))
                                .font(type_scale::emphasized(type_scale::title_medium()))
                                .color(t.text),
                        );
                        subtitle(ui, t, tr("Windows manages updates for this package."));
                    });
                });
            });
            return;
        }

        self.hero_card(ui, t, *channel);

        // The card itself reports a failed check when no release is known.
        let banner = self.error.as_ref().filter(|_| !self.check_failed());
        let err_open = banner.is_some();
        if let Some(retained_err) = design::motion::retain(
            ui.ctx(),
            Id::new("updates-error-banner-data"),
            banner,
            t.motion,
            design::motion::PresenceSpec::FAST,
        ) {
            design::motion::collapsible(
                ui,
                Id::new("updates-error-banner"),
                err_open,
                t.motion,
                |ui| {
                    ui.add_space(10.);
                    self.error_banner(ui, t, *channel, &retained_err.value);
                },
            );
        } else {
            design::motion::Presence::clear(
                ui.ctx(),
                Id::new("updates-error-banner").with("presence"),
            );
        }

        ui.add_space(10.);
        self.channel_card(ui, t, channel);

        let notes_release = self
            .release
            .as_ref()
            .or(self.checked_release.as_ref())
            .filter(|r| !r.notes.is_empty())
            .cloned();
        let notes_open = notes_release.is_some();
        if let Some(retained_notes) = design::motion::retain(
            ui.ctx(),
            Id::new("updates-release-notes-data"),
            notes_release.as_ref(),
            t.motion,
            design::motion::PresenceSpec::FAST,
        ) {
            design::motion::collapsible(
                ui,
                Id::new("updates-release-notes"),
                notes_open,
                t.motion,
                |ui| {
                    ui.add_space(10.);
                    self.release_notes_card(ui, t, &retained_notes.value);
                },
            );
        } else {
            design::motion::Presence::clear(
                ui.ctx(),
                Id::new("updates-release-notes").with("presence"),
            );
        }
    }

    fn check_failed(&self) -> bool {
        self.status == Status::Failed && self.release.is_none()
    }

    fn hero_card(&mut self, ui: &mut Ui, t: Theme, channel: Channel) {
        let highlight = self.error.is_none()
            && matches!(
                self.status,
                Status::Available | Status::Download(_) | Status::Ready
            );
        let k = Spring::Effects
            .sample(ui.ctx(), Id::new("updates-hero-tone"), highlight, t.motion)
            .clamp(0., 1.);
        let card_fill = t.base.lerp_to_gamma(t.primary_container, k);
        let title_ink = t.text.lerp_to_gamma(t.on_primary_container, k);
        let muted_ink = t.muted.lerp_to_gamma(t.on_primary_container, k);

        Frame::NONE
            .fill(card_fill)
            .corner_radius(CornerRadius::same(shape::XL))
            .inner_margin(Margin::same(20))
            .show(ui, |ui| {
                ui.set_width(ui.available_width());
                ui.horizontal(|ui| {
                    ui.spacing_mut().item_spacing.x = 14.;
                    self.hero_status_icon(ui, t, highlight);
                    ui.vertical(|ui| {
                        ui.spacing_mut().item_spacing.y = 4.;
                        let headline = self.hero_headline(channel);
                        ui.add(
                            Label::new(
                                RichText::new(headline)
                                    .font(type_scale::emphasized(type_scale::title_large()))
                                    .color(title_ink),
                            )
                            .wrap(),
                        );
                        if let Some(err) = self.error.as_ref().filter(|_| self.check_failed()) {
                            ui.add(
                                Label::new(
                                    RichText::new(err.description(self.next.is_some()))
                                        .font(type_scale::body_medium())
                                        .color(muted_ink),
                                )
                                .wrap()
                                .selectable(true),
                            );
                        }
                        ui.horizontal_wrapped(|ui| {
                            ui.spacing_mut().item_spacing = vec2(6., 4.);
                            info_chip(
                                ui,
                                if highlight {
                                    t.surface.gamma_multiply(0.55)
                                } else {
                                    t.container
                                },
                                title_ink,
                                &format!("Kepik v{}", kepik_updates::build_version()),
                            );
                            if let Some(build) = kepik_updates::current_preview_build() {
                                info_chip(
                                    ui,
                                    if highlight {
                                        t.surface.gamma_multiply(0.55)
                                    } else {
                                        t.container
                                    },
                                    muted_ink,
                                    &format!("{} #{build}", tr("Build")),
                                );
                            }
                            info_chip(
                                ui,
                                if highlight {
                                    t.surface.gamma_multiply(0.55)
                                } else {
                                    t.container
                                },
                                muted_ink,
                                channel.label(),
                            );
                        });
                    });
                });

                design::motion::collapsible(
                    ui,
                    Id::new("updates-download-bar"),
                    matches!(self.status, Status::Download(_)),
                    t.motion,
                    |ui| {
                        ui.add_space(16.);
                        self.download_progress_bar(ui, t, title_ink, muted_ink);
                    },
                );

                ui.add_space(16.);
                self.hero_actions(ui, t, channel);
            });
    }

    fn hero_headline(&self, channel: Channel) -> String {
        let tag = self.release.as_ref().map(Release::tag).unwrap_or_default();
        match self.status {
            Status::Idle if channel == Channel::Off => tr("Automatic updates are off").to_owned(),
            Status::Idle => tr("Check for updates").to_owned(),
            Status::Checking => tr("Checking for updates…").to_owned(),
            Status::Empty => tr("No releases on this channel yet").to_owned(),
            Status::Latest => tr("You’re up to date").to_owned(),
            Status::Available => format!("{} · {tag}", tr("Update available")),
            Status::Download(_) => format!("{} {tag}", tr("Downloading")),
            Status::Ready => format!("{} · {tag}", tr("Ready to install")),
            Status::Failed if self.release.is_some() => {
                format!("{} · {tag}", tr("Download failed"))
            }
            Status::Failed => tr("Update check failed").to_owned(),
        }
    }

    fn hero_status_icon(&self, ui: &mut Ui, t: Theme, highlight: bool) {
        let (rect, _) = ui.allocate_exact_size(Vec2::splat(48.), Sense::hover());
        let pop = Spring::FastSpatial.sample(
            ui.ctx(),
            Id::new("updates-hero-icon-pop"),
            highlight,
            t.motion,
        );
        let (bg, fg) = match self.status {
            Status::Failed => (t.error_container, t.on_error_container),
            Status::Available | Status::Ready => (t.primary, t.on_primary),
            Status::Checking | Status::Download(_) => (t.primary.gamma_multiply(0.14), t.primary),
            Status::Latest => (t.container, t.success),
            Status::Idle | Status::Empty => (t.container, t.primary),
        };
        let radius = CornerRadius::same(
            lerp(
                f32::from(shape::LARGE)..=f32::from(shape::full(48.)),
                pop.clamp(0., 1.),
            )
            .round() as u8,
        );
        let p = ui.painter();
        p.rect_filled(rect, radius, bg);
        match self.status {
            Status::Checking | Status::Download(_) => {
                if t.motion {
                    design::motion::request_repaint_if_visible(
                        ui.ctx(),
                        Some(Duration::from_millis(32)),
                    );
                    let base = (ui.input(|i| i.time) * 3.8) as f32;
                    let r = 13.;
                    let steps = 28;
                    let span = std::f32::consts::TAU * 0.72;
                    let pts: Vec<_> = (0..=steps)
                        .map(|i| {
                            let a = base + span * (i as f32 / steps as f32);
                            rect.center() + egui::Vec2::angled(a) * r
                        })
                        .collect();
                    p.circle_stroke(
                        rect.center(),
                        r,
                        Stroke::new(2.5_f32, fg.gamma_multiply(0.2)),
                    );
                    p.add(Shape::line(pts, Stroke::new(2.5_f32, fg)));
                } else {
                    p.text(
                        rect.center(),
                        Align2::CENTER_CENTER,
                        ic::ARROWS_CLOCKWISE,
                        design::symbol(24.),
                        fg,
                    );
                }
            }
            Status::Latest => {
                p.text(
                    rect.center(),
                    Align2::CENTER_CENTER,
                    ic::CHECK_CIRCLE,
                    design::filled_symbol(24.),
                    fg,
                );
            }
            Status::Ready => {
                p.text(
                    rect.center(),
                    Align2::CENTER_CENTER,
                    ic::ARROW_CLOCKWISE,
                    design::symbol(24.),
                    fg,
                );
            }
            Status::Failed => {
                p.text(
                    rect.center(),
                    Align2::CENTER_CENTER,
                    ic::WARNING_CIRCLE,
                    design::filled_symbol(24.),
                    fg,
                );
            }
            _ => {
                p.text(
                    rect.center(),
                    Align2::CENTER_CENTER,
                    ic::DOWNLOAD_SIMPLE,
                    design::symbol(24.),
                    fg,
                );
            }
        }
    }

    fn download_progress_bar(&self, ui: &mut Ui, t: Theme, title_ink: Color32, muted_ink: Color32) {
        let smooth = Spring::Effects
            .sample_value(
                ui.ctx(),
                Id::new("update-download-progress"),
                self.progress,
                t.motion,
            )
            .clamp(0., 1.);
        let width = ui.available_width();
        let bar_h = 10.;
        let (track, _) = ui.allocate_exact_size(vec2(width, bar_h), Sense::hover());
        let p = ui.painter();
        let radius = CornerRadius::same(shape::full(bar_h));
        p.rect_filled(track, radius, t.surface.gamma_multiply(0.65));
        if smooth > 0.005 {
            let fill_w = (track.width() * smooth).max(bar_h);
            let fill_rect = Rect::from_min_size(track.min, vec2(fill_w.min(track.width()), bar_h));
            p.rect_filled(fill_rect, radius, t.primary);
        }
        ui.add_space(6.);
        ui.horizontal(|ui| {
            let pct = (smooth * 100.).round() as u8;
            ui.label(
                RichText::new(format!("{pct}%"))
                    .font(type_scale::emphasized(type_scale::label_large()))
                    .color(title_ink),
            );
            ui.with_layout(egui::Layout::right_to_left(Align::Center), |ui| {
                ui.label(
                    RichText::new(tr("Downloading and verifying files…"))
                        .font(type_scale::body_small())
                        .color(muted_ink),
                );
            });
        });
    }

    fn hero_actions(&mut self, ui: &mut Ui, t: Theme, channel: Channel) {
        let release = self.release.clone();
        ui.horizontal_wrapped(|ui| {
            ui.spacing_mut().item_spacing = vec2(8., 8.);
            match self.status {
                Status::Checking => {}
                Status::Download(_) => {
                    let cancel_label = tr("Cancel");
                    let w = action_width(ui, cancel_label, 112.);
                    if design::control(ui, t, ic::X, cancel_label, Kind::Soft, vec2(w, 42.))
                        .clicked()
                    {
                        self.rx = None;
                        self.progress = 0.;
                        self.status = Status::Available;
                        self.schedule(channel, CHECK_INTERVAL);
                    }
                }
                Status::Ready => {
                    let restart_label = tr("Restart to update");
                    let w = action_width(ui, restart_label, 168.);
                    if design::control(
                        ui,
                        t,
                        ic::ARROW_CLOCKWISE,
                        restart_label,
                        Kind::Primary,
                        vec2(w, 44.),
                    )
                    .clicked()
                    {
                        ui.ctx().send_viewport_cmd(ViewportCommand::Close);
                    }
                    let cancel_label = tr("Cancel");
                    let cw = action_width(ui, cancel_label, 96.);
                    if design::control(ui, t, ic::X, cancel_label, Kind::Plain, vec2(cw, 44.))
                        .clicked()
                    {
                        self.pending = None;
                        self.progress = 0.;
                        self.status = Status::Available;
                        self.schedule(channel, CHECK_INTERVAL);
                    }
                }
                Status::Available | Status::Failed if release.is_some() => {
                    let rel = release.unwrap();
                    if kepik_updates::can_in_app_update() {
                        let dl_label = tr("Download & install");
                        let w = action_width(ui, dl_label, 176.);
                        if design::control(
                            ui,
                            t,
                            ic::DOWNLOAD_SIMPLE,
                            dl_label,
                            Kind::Primary,
                            vec2(w, 44.),
                        )
                        .clicked()
                        {
                            self.fetch(ui.ctx());
                        }
                        let gh_label = tr("View on GitHub");
                        let gw = action_width(ui, gh_label, 132.);
                        if design::control(
                            ui,
                            t,
                            ic::ARROW_SQUARE_OUT,
                            gh_label,
                            Kind::Soft,
                            vec2(gw, 44.),
                        )
                        .clicked()
                        {
                            self.open_release_in_browser(&rel);
                        }
                    } else {
                        let open_label = tr("Open release page");
                        let w = action_width(ui, open_label, 168.);
                        if design::control(
                            ui,
                            t,
                            ic::ARROW_SQUARE_OUT,
                            open_label,
                            Kind::Primary,
                            vec2(w, 44.),
                        )
                        .clicked()
                        {
                            self.open_release_in_browser(&rel);
                        }
                    }
                }
                _ => {
                    let check_label = if self.check_failed() {
                        tr("Retry")
                    } else {
                        tr("Check for updates")
                    };
                    let w = action_width(ui, check_label, 164.);
                    if design::control(
                        ui,
                        t,
                        ic::ARROWS_CLOCKWISE,
                        check_label,
                        Kind::Primary,
                        vec2(w, 44.),
                    )
                    .clicked()
                    {
                        let target = channel
                            .release_channel()
                            .or_else(|| Channel::default().release_channel())
                            .unwrap_or(ReleaseChannel::Stable);
                        self.start_check(ui.ctx(), target);
                    }
                }
            }
        });
    }

    fn error_banner(&mut self, ui: &mut Ui, t: Theme, channel: Channel, err: &Failure) {
        let retry_download = self.release.is_some() && !matches!(err, Failure::Check { .. });
        Frame::NONE
            .fill(t.error_container)
            .corner_radius(CornerRadius::same(shape::LARGE_PLUS))
            .inner_margin(Margin::symmetric(16, 14))
            .show(ui, |ui| {
                ui.set_width(ui.available_width());
                ui.horizontal(|ui| {
                    ui.spacing_mut().item_spacing.x = 12.;
                    let (icon_rect, _) = ui.allocate_exact_size(Vec2::splat(28.), Sense::hover());
                    ui.painter().text(
                        icon_rect.center(),
                        Align2::CENTER_CENTER,
                        ic::WARNING_CIRCLE,
                        design::filled_symbol(22.),
                        t.on_error_container,
                    );
                    ui.vertical(|ui| {
                        ui.spacing_mut().item_spacing.y = 4.;
                        let heading = if retry_download {
                            tr("Download failed")
                        } else {
                            tr("Update check failed")
                        };
                        ui.label(
                            RichText::new(heading)
                                .font(type_scale::emphasized(type_scale::title_small()))
                                .color(t.on_error_container),
                        );
                        ui.add(
                            Label::new(
                                RichText::new(err.description(self.next.is_some()))
                                    .font(type_scale::body_medium())
                                    .color(t.on_error_container),
                            )
                            .wrap()
                            .selectable(true),
                        );
                        ui.add_space(4.);
                        let retry_label = tr("Retry");
                        let w = crate::panels::button_width(ui, retry_label, 96.);
                        let (rect, resp) = ui.allocate_exact_size(vec2(w, 38.), Sense::click());
                        resp.widget_info(|| {
                            WidgetInfo::labeled(WidgetType::Button, resp.enabled(), retry_label)
                        });
                        let state = Interaction::sample(&resp, t);
                        let radius = shape::button(Kind::Primary, 38., state.press);
                        let p = ui.painter();
                        p.rect_filled(rect, radius, t.error);
                        state.paint(p, rect, radius, t.on_error, t.on_error);
                        let font = type_scale::emphasized(type_scale::label_large());
                        p.text(
                            rect.center(),
                            Align2::CENTER_CENTER,
                            retry_label,
                            font,
                            t.on_error,
                        );
                        if resp.on_hover_cursor(CursorIcon::PointingHand).clicked() {
                            self.error = None;
                            if retry_download {
                                self.fetch(ui.ctx());
                            } else {
                                let target = channel
                                    .release_channel()
                                    .or_else(|| Channel::default().release_channel())
                                    .unwrap_or(ReleaseChannel::Stable);
                                self.start_check(ui.ctx(), target);
                            }
                        }
                    });
                });
            });
    }

    fn channel_card(&mut self, ui: &mut Ui, t: Theme, channel: &mut Channel) {
        let enabled = self.pending.is_none() && !matches!(self.status, Status::Download(_));
        group(ui, t, |ui| {
            ui.horizontal(|ui| {
                let (icon_rect, _) = ui.allocate_exact_size(Vec2::splat(24.), Sense::hover());
                ui.painter().text(
                    icon_rect.center(),
                    Align2::CENTER_CENTER,
                    ic::SLIDERS_HORIZONTAL,
                    design::symbol(22.),
                    t.primary,
                );
                ui.label(
                    RichText::new(tr("Release channel"))
                        .font(type_scale::emphasized(type_scale::title_medium()))
                        .color(t.text),
                );
            });
            ui.add_space(8.);
            ui.add_enabled_ui(enabled, |ui| {
                channel_selector(ui, t, channel);
            });
            ui.add_space(6.);
            subtitle(ui, t, channel.description());
        });
    }

    fn release_notes_card(&mut self, ui: &mut Ui, t: Theme, release: &Release) {
        group(ui, t, |ui| {
            ui.horizontal(|ui| {
                let title = if release.name.is_empty() {
                    release.tag()
                } else {
                    release.name.clone()
                };
                ui.vertical(|ui| {
                    ui.label(
                        RichText::new(title)
                            .font(type_scale::emphasized(type_scale::title_medium()))
                            .color(t.text),
                    );
                    let date = format_published_date(&release.published_at);
                    let meta = if date.is_empty() {
                        release.tag()
                    } else {
                        format!("{} · {} {date}", release.tag(), tr("Published"))
                    };
                    ui.label(
                        RichText::new(meta)
                            .font(type_scale::body_small())
                            .color(t.muted),
                    );
                });
                ui.with_layout(egui::Layout::right_to_left(Align::Center), |ui| {
                    if design::icon(ui, t, ic::ARROW_SQUARE_OUT, tr("View on GitHub")).clicked() {
                        self.open_release_in_browser(release);
                    }
                });
            });
            ui.add_space(8.);
            crate::conversation::markdown(ui, t, &release.notes);
        });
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

// design::control reserves 27 pt for the icon and 16 pt for text insets.
// The standard text button only reserves 40 pt.
fn action_width(ui: &Ui, label: &str, min_width: f32) -> f32 {
    crate::panels::button_width(ui, label, min_width) + 8.
}

fn info_chip(ui: &mut Ui, fill: Color32, ink: Color32, text: &str) {
    Frame::NONE
        .fill(fill)
        .corner_radius(CornerRadius::same(shape::full(24.)))
        .inner_margin(Margin::symmetric(10, 4))
        .show(ui, |ui| {
            ui.label(
                RichText::new(text)
                    .font(type_scale::label_medium())
                    .color(ink),
            );
        });
}

fn format_published_date(raw: &str) -> String {
    let trimmed = raw.trim();
    if trimmed.is_empty() {
        return String::new();
    }
    if let Ok(dt) = chrono::DateTime::parse_from_rfc3339(trimmed) {
        let month = if locale::is_french() {
            match dt.month() {
                1 => "janv.",
                2 => "févr.",
                3 => "mars",
                4 => "avr.",
                5 => "mai",
                6 => "juin",
                7 => "juil.",
                8 => "août",
                9 => "sept.",
                10 => "oct.",
                11 => "nov.",
                _ => "déc.",
            }
        } else {
            match dt.month() {
                1 => "Jan",
                2 => "Feb",
                3 => "Mar",
                4 => "Apr",
                5 => "May",
                6 => "Jun",
                7 => "Jul",
                8 => "Aug",
                9 => "Sep",
                10 => "Oct",
                11 => "Nov",
                _ => "Dec",
            }
        };
        return if locale::is_french() {
            format!("{} {month} {}", dt.day(), dt.year())
        } else {
            format!("{month} {}, {}", dt.day(), dt.year())
        };
    }
    trimmed.chars().take(10).collect()
}

fn channel_selector(ui: &mut Ui, t: Theme, channel: &mut Channel) {
    let labels = Channel::ALL.map(Channel::label);
    let regular_font = type_scale::label_large();
    let active_font = type_scale::emphasized(regular_font.clone());
    let available = ui.available_width();
    let margin = 4.;
    let gap = 2.;
    let natural = labels.map(|label| {
        ui.painter()
            .layout_no_wrap(label.into(), active_font.clone(), t.text)
            .size()
            .x
    });
    let min_needed = margin * 2. + natural.iter().sum::<f32>() + 18. * 4. + gap * 3.;
    if min_needed > available {
        crate::preferences::segments(
            ui,
            t,
            channel,
            [
                (Channel::Off, Channel::Off.label()),
                (Channel::Stable, Channel::Stable.label()),
                (Channel::Preview, Channel::Preview.label()),
                (Channel::Nightly, Channel::Nightly.label()),
            ],
        );
        return;
    }

    let height = 42.;
    let inner_h = height - 2. * margin;
    let inner_w = available - 2. * margin - gap * 3.;
    let total_nat: f32 = natural.iter().sum();
    let extra = ((inner_w - total_nat) / 4.).max(16.);
    let widths = natural.map(|w| w + extra);
    let (track_rect, _) = ui.allocate_exact_size(vec2(available, height), Sense::hover());

    let mut slots = [Rect::NOTHING; 4];
    let mut x = track_rect.left() + margin;
    let top = track_rect.top() + margin;
    for i in 0..4 {
        let w = if i == 3 {
            (track_rect.right() - margin - x).max(widths[i])
        } else {
            widths[i]
        };
        slots[i] = Rect::from_min_size(pos2(x, top), vec2(w, inner_h));
        x += w + gap;
    }

    let slider_id = ui.id().with("update-channel-selector");
    let mut chosen = None;
    let mut responses: [Option<Response>; 4] = [None, None, None, None];
    for (i, ch) in Channel::ALL.into_iter().enumerate() {
        let response = ui.interact(slots[i], slider_id.with(i), Sense::click());
        if response.clicked() && *channel != ch {
            chosen = Some(ch);
        }
        let response = if response.enabled() {
            response.on_hover_cursor(CursorIcon::PointingHand)
        } else {
            response
        }
        .on_hover_text(ch.description());
        responses[i] = Some(response);
    }

    if let Some(next) = chosen {
        *channel = next;
    }

    let current = *channel;
    let mut hovers = [0.; 4];
    let mut presses = [0.; 4];
    let mut focused = [false; 4];
    for (i, ch) in Channel::ALL.into_iter().enumerate() {
        let r = responses[i].as_ref().expect("channel segment");
        let active = current == ch;
        r.widget_info(|| {
            WidgetInfo::selected(WidgetType::RadioButton, r.enabled(), active, ch.label())
        });
        hovers[i] = Spring::FastEffects.sample(
            ui.ctx(),
            r.id.with("hover"),
            r.enabled() && r.hovered(),
            t.motion,
        );
        presses[i] = design::motion::press(r, t.motion);
        focused[i] = r.has_focus();
    }

    let pos = Spring::FastSpatial.sample_value(
        ui.ctx(),
        slider_id.with("pos"),
        current.index() as f32,
        t.motion,
    );

    let p = ui.painter();
    p.rect(
        track_rect,
        shape::full(height),
        t.high,
        Stroke::new(1_f32, t.control_outline.gamma_multiply(0.3)),
        StrokeKind::Inside,
    );

    let pill = sliding_channel_pill(slots, pos);
    let coverages = slots.map(|seg| {
        let overlap = pill.intersect(seg);
        if overlap.is_positive() && seg.width() > 0. {
            (overlap.width() / seg.width()).clamp(0., 1.)
        } else {
            0.
        }
    });

    let seg_radius = shape::full(inner_h);
    for i in 0..4 {
        let wash = (0.08 * hovers[i]).max(0.10 * presses[i]) * (1. - coverages[i]);
        if wash > 0.002 {
            p.rect_filled(slots[i], seg_radius, t.text.gamma_multiply(wash));
        }
    }

    let active_press = presses[current.index()];
    let active_hover = hovers[current.index()];
    let pill_radius = CornerRadius::same(
        lerp(
            f32::from(seg_radius)..=f32::from(shape::SMALL),
            active_press,
        )
        .round() as u8,
    );
    p.rect_filled(pill, pill_radius, t.primary);
    let pill_state = (0.08 * active_hover).max(0.10 * active_press);
    if pill_state > 0.002 {
        p.rect_filled(pill, pill_radius, t.on_primary.gamma_multiply(pill_state));
    }

    for i in 0..4 {
        let cov = coverages[i];
        let inactive_fg = t.muted.lerp_to_gamma(t.text, hovers[i]);
        let fg = inactive_fg.lerp_to_gamma(t.on_primary, cov);
        let font = if cov >= 0.5 {
            active_font.clone()
        } else {
            regular_font.clone()
        };
        p.text(
            slots[i].center(),
            Align2::CENTER_CENTER,
            labels[i],
            font,
            fg,
        );
        if focused[i] {
            let ring = if cov >= 0.5 { t.on_primary } else { t.primary };
            p.rect_stroke(
                slots[i].shrink(1.),
                seg_radius.saturating_sub(1),
                Stroke::new(2_f32, ring),
                StrokeKind::Inside,
            );
        }
    }
}

fn sliding_channel_pill(slots: [Rect; 4], pos: f32) -> Rect {
    let last = slots[3];
    let first = slots[0];
    let (left, right) = if pos <= 0. {
        let over = (-pos).min(0.25);
        let max_squash = (first.width() * 0.12).min(8.);
        (first.left(), first.right() - over * max_squash * 4.)
    } else if pos >= 3. {
        let over = (pos - 3.).min(0.25);
        let max_squash = (last.width() * 0.12).min(8.);
        (last.left() + over * max_squash * 4., last.right())
    } else {
        let idx = (pos.floor() as usize).min(2);
        let k = pos - idx as f32;
        (
            lerp(slots[idx].left()..=slots[idx + 1].left(), k),
            lerp(slots[idx].right()..=slots[idx + 1].right(), k),
        )
    };
    let left = left.clamp(first.left(), last.right());
    let right = right.clamp(left, last.right());
    Rect::from_min_max(pos2(left, first.top()), pos2(right, first.bottom()))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    #[ignore = "queries public releases, run with an older Preview build"]
    fn public_preview_keeps_available_button_after_refresh_failure() {
        let ctx = Context::default();
        design::fonts(&ctx);
        let mut updates = Updates {
            channel: Some(Channel::Preview),
            ..Default::default()
        };
        let release = kepik_updates::check_channel(ReleaseChannel::Preview)
            .unwrap()
            .unwrap();
        println!("{} -> {}", kepik_updates::build_version(), release.tag());
        assert!(release.is_newer(), "run with an older Preview build");
        for msg in [
            Message::Found(Some(release)),
            Message::CheckFailed(Some(Duration::from_secs(900))),
        ] {
            let (tx, rx) = mpsc::channel();
            tx.send(msg).unwrap();
            updates.rx = Some(rx);
            updates.status = Status::Checking;
            let _ = ctx.run(Default::default(), |ctx| {
                updates.poll(ctx, Channel::Preview)
            });
            assert_eq!(updates.status, Status::Available);
            assert!(updates.has_attention() && updates.current_pill().is_some());
        }
        let _ = ctx.run(Default::default(), |ctx| updates.poll(ctx, Channel::Off));
        assert!(updates.current_pill().is_none());
    }

    #[test]
    fn managed_package_never_starts_a_github_check() {
        let mut updates = Updates {
            managed: true,
            ..Default::default()
        };
        let ctx = Context::default();
        for channel in Channel::ALL {
            updates.poll(&ctx, channel);
            assert!(updates.channel.is_none() && updates.rx.is_none());
            assert_eq!(updates.width(), 0.);
            assert!(!updates.has_attention());
        }
    }

    #[test]
    fn channel_serde_preserves_legacy_values_and_supports_preview() {
        assert_eq!(
            serde_json::from_str::<Channel>(r#""off""#).unwrap(),
            Channel::Off
        );
        assert_eq!(
            serde_json::from_str::<Channel>(r#""stable""#).unwrap(),
            Channel::Stable
        );
        assert_eq!(
            serde_json::from_str::<Channel>(r#""preview""#).unwrap(),
            Channel::Preview
        );
        assert_eq!(
            serde_json::from_str::<Channel>(r#""nightly""#).unwrap(),
            Channel::Nightly
        );
        assert_eq!(
            serde_json::from_str::<Channel>(r#""Preview""#).unwrap(),
            Channel::Preview
        );
        assert_eq!(Channel::Off.release_channel(), None);
        assert_eq!(
            Channel::Stable.release_channel(),
            Some(ReleaseChannel::Stable)
        );
        assert_eq!(
            Channel::Preview.release_channel(),
            Some(ReleaseChannel::Preview)
        );
        assert_eq!(
            Channel::Nightly.release_channel(),
            Some(ReleaseChannel::Nightly)
        );
    }

    #[test]
    fn idle_checks_and_manual_errors_do_not_create_title_bar_noise() {
        let mut updates = Updates::default();
        for status in [
            Status::Idle,
            Status::Checking,
            Status::Empty,
            Status::Latest,
            Status::Failed,
        ] {
            updates.status = status;
            assert_eq!(updates.width(), 0.);
            assert!(!updates.has_attention());
        }
        updates.check(&Context::default(), Channel::Off);
        assert!(updates.rx.is_none() && updates.next.is_none());
    }

    #[test]
    fn automatic_check_failure_warns_without_claiming_an_update_and_rearms_deadline() {
        let ctx = Context::default();
        design::fonts(&ctx);
        let theme = Theme::new(egui::Color32::BLUE, false, false);
        theme.apply(&ctx);
        let mut updates = Updates {
            channel: Some(Channel::Preview),
            status: Status::Checking,
            ..Default::default()
        };
        let (tx, rx) = mpsc::channel();
        let wait = Duration::from_secs(3600);
        tx.send(Message::CheckFailed(Some(wait))).unwrap();
        updates.rx = Some(rx);
        let mut channel = Channel::Preview;
        let start = Instant::now();
        let out = ctx.run(Default::default(), |ctx| {
            updates.poll(ctx, channel);
            egui::CentralPanel::default().show(ctx, |ui| {
                ui.set_width(480.);
                updates.badge(ui, theme);
                updates.settings(ui, theme, &mut channel);
            });
        });
        let deadline = updates.next.unwrap();
        assert!(deadline >= start + wait && deadline <= Instant::now() + wait);
        assert!(updates.width() > 0.);
        assert_eq!(updates.settings_summary(), tr("Update check failed"));
        assert!(!updates.take_open_request());
        let has = |needle: &str| {
            out.shapes.iter().any(|s| match &s.shape {
                Shape::Text(txt) => txt.galley.job.text.contains(needle),
                _ => false,
            })
        };
        assert!(has(tr("Updates")));
        assert!(has(tr("GitHub temporarily limited update requests.")));
        assert!(has(tr("Kepik will try again automatically.")));
        assert!(!has(tr("Update available")));
        assert!(has(tr("Retry")));
        assert!(has(Channel::Preview.label()));

        // Unrelated frames must neither consume nor postpone the wake-up.
        let mut idle = || ctx.run(Default::default(), |ctx| updates.poll(ctx, channel));
        let _ = idle();
        let _ = idle();
        let out = idle();
        let wake = out.viewport_output[&egui::ViewportId::ROOT].repaint_delay;
        assert!(
            wake > wait - Duration::from_secs(10) && wake <= wait,
            "{wake:?}"
        );
        assert_eq!(updates.next, Some(deadline));
        assert!(updates.rx.is_none());
    }

    #[test]
    fn a_failed_check_is_said_once_with_its_reason_and_a_retry() {
        let ctx = Context::default();
        design::fonts(&ctx);
        let theme = Theme::new(egui::Color32::BLUE, false, false);
        theme.apply(&ctx);
        let mut updates = Updates {
            channel: Some(Channel::Stable),
            status: Status::Failed,
            error: Some(Failure::Check { rate_limited: true }),
            ..Default::default()
        };
        let mut channel = Channel::Stable;
        let out = ctx.run(Default::default(), |ctx| {
            egui::CentralPanel::default().show(ctx, |ui| {
                ui.set_width(480.);
                updates.settings(ui, theme, &mut channel);
            });
        });
        let count = |needle: &str| {
            let has = |s: &egui::epaint::ClippedShape| match &s.shape {
                Shape::Text(txt) => txt.galley.job.text.contains(needle),
                _ => false,
            };
            out.shapes.iter().filter(|s| has(s)).count()
        };
        assert_eq!(count(tr("Update check failed")), 1);
        assert_eq!(count(tr("GitHub temporarily limited update requests.")), 1);
        assert_eq!(count(tr("Retry")), 1);
        assert_eq!(count(tr("Check for updates")), 0);
    }

    #[test]
    fn background_updates_sleep_until_foreground_without_resetting_the_deadline() {
        let ctx = Context::default();
        let mut updates = Updates {
            channel: Some(Channel::Preview),
            ..Default::default()
        };
        let frame = |updates: &mut Updates, focused, minimized| {
            let mut input = egui::RawInput {
                focused,
                ..Default::default()
            };
            input
                .viewports
                .get_mut(&egui::ViewportId::ROOT)
                .unwrap()
                .minimized = Some(minimized);
            ctx.run(input, |ctx| updates.poll(ctx, Channel::Preview))
                .viewport_output[&egui::ViewportId::ROOT]
                .repaint_delay
        };
        updates.schedule(Channel::Preview, CHECK_INTERVAL);
        let deadline = updates.next;
        for (focused, minimized) in [(false, false), (true, true), (false, true)] {
            for _ in 0..3 {
                frame(&mut updates, focused, minimized);
            }
            assert_eq!(frame(&mut updates, focused, minimized), Duration::MAX);
            assert_eq!(updates.next, deadline);
            assert!(updates.rx.is_none());
        }
        for _ in 0..3 {
            frame(&mut updates, true, false);
        }
        let remaining = frame(&mut updates, true, false);
        assert!(
            remaining <= CHECK_INTERVAL && remaining > CHECK_INTERVAL - Duration::from_secs(10)
        );
        assert_eq!(updates.next, deadline);
        assert!(updates.rx.is_none());
    }

    #[test]
    fn failed_checks_back_off_and_recover_while_off_stays_manual() {
        let ctx = Context::default();
        design::fonts(&ctx);
        Theme::new(egui::Color32::BLUE, false, false).apply(&ctx);
        let mut updates = Updates {
            channel: Some(Channel::Preview),
            ..Default::default()
        };
        let complete = |updates: &mut Updates, msg, channel| {
            let (tx, rx) = mpsc::channel();
            tx.send(msg).unwrap();
            updates.rx = Some(rx);
            updates.next = None;
            updates.status = Status::Checking;
            let _ = ctx.run(Default::default(), |ctx| updates.poll(ctx, channel));
        };
        for minutes in [15, 30, 60, 120, 240, 360, 360] {
            let start = Instant::now();
            complete(&mut updates, Message::CheckFailed(None), Channel::Preview);
            let delay = Duration::from_secs(60 * minutes);
            let deadline = updates.next.unwrap();
            assert!(deadline >= start + delay && deadline <= Instant::now() + delay);
            assert!(updates.has_attention());
        }
        complete(&mut updates, Message::Found(None), Channel::Preview);
        assert_eq!(updates.status, Status::Empty);
        assert_eq!(updates.failures, 0);
        assert!(updates.error.is_none() && !updates.has_attention());
        let _ = ctx.run(Default::default(), |ctx| updates.poll(ctx, Channel::Off));
        assert!(updates.next.is_none());
        complete(&mut updates, Message::CheckFailed(None), Channel::Off);
        assert!(updates.next.is_none() && !updates.has_attention());
        assert!(!updates
            .error
            .unwrap()
            .description(false)
            .contains(tr("Kepik will try again automatically.")));
    }

    #[test]
    fn update_actions_fit_french_and_english_labels() {
        let ctx = Context::default();
        design::fonts(&ctx);
        let theme = Theme::new(egui::Color32::BLUE, false, false);
        theme.apply(&ctx);
        for action in [
            "Check for updates",
            "Download & install",
            "Restart to update",
            "Open release page",
            "View on GitHub",
        ] {
            for label in [action, locale::french(action)] {
                let out = ctx.run(Default::default(), |ctx| {
                    egui::CentralPanel::default().show(ctx, |ui| {
                        let w = action_width(ui, label, 0.);
                        design::control(
                            ui,
                            theme,
                            ic::ARROWS_CLOCKWISE,
                            label,
                            Kind::Primary,
                            vec2(w, 44.),
                        );
                    });
                });
                assert!(
                    out.shapes.iter().any(
                        |s| matches!(&s.shape, Shape::Text(txt) if txt.galley.job.text == label)
                    ),
                    "{label}"
                );
            }
        }
    }

    #[test]
    fn titlebar_update_pill_retains_snapshot_during_exit_and_respects_minimized() {
        let ctx = Context::default();
        design::fonts(&ctx);
        let theme = Theme::new(egui::Color32::BLUE, false, true);
        theme.apply(&ctx);
        let mut updates = Updates {
            channel: Some(Channel::Stable),
            status: Status::Available,
            ..Default::default()
        };
        let sample = PillSnapshot {
            label: tr("Update").to_owned(),
            tooltip: "Kepik v9.9.9\nDownload & install".into(),
            status: Status::Available,
            ready: false,
        };

        let pill_rect = std::cell::Cell::new(Rect::NOTHING);
        let step = |time: f64,
                    updates: &mut Updates,
                    current: Option<PillSnapshot>,
                    events: Vec<egui::Event>| {
            let raw = egui::RawInput {
                time: Some(time),
                screen_rect: Some(Rect::from_min_size(egui::Pos2::ZERO, vec2(600., 400.))),
                events,
                ..Default::default()
            };
            let mut painted_w = 0.;
            let out = ctx.run(raw, |ctx| {
                let _ = updates.sample_pill(ctx, true, current.clone());
                egui::CentralPanel::default().show(ctx, |ui| {
                    ui.horizontal(|ui| {
                        let before = ui.cursor().min.x;
                        updates.badge_with(ui, theme, current.clone());
                        painted_w = (ui.cursor().min.x - before).max(0.);
                    });
                });
            });
            for s in &out.shapes {
                if let Shape::Rect(r) = &s.shape {
                    if r.rect.height() == 32. && r.rect.width() > 20. {
                        pill_rect.set(r.rect);
                    }
                }
            }
            (out, painted_w)
        };

        step(0.0, &mut updates, Some(sample.clone()), vec![]);
        let _ = step(1.0, &mut updates, Some(sample.clone()), vec![]);
        assert!(updates.pill_width > 78.);
        assert!((updates.pill_width - (pill_rect.get().width() + 3.)).abs() < 1.);
        let settled_w = updates.pill_width;

        // Clear release: Retained replays "Update" while animating out, ignoring clicks.
        let _ = step(1.02, &mut updates, None, vec![]);
        let pos = pill_rect.get().center();
        let (out_exit, _) = step(
            1.025,
            &mut updates,
            None,
            vec![
                egui::Event::PointerMoved(pos),
                egui::Event::PointerButton {
                    pos,
                    button: egui::PointerButton::Primary,
                    pressed: true,
                    modifiers: egui::Modifiers::NONE,
                },
                egui::Event::PointerButton {
                    pos,
                    button: egui::PointerButton::Primary,
                    pressed: false,
                    modifiers: egui::Modifiers::NONE,
                },
            ],
        );
        assert!(updates.pill_width > 0. && updates.pill_width < settled_w);
        assert!(!updates.take_open_request());
        assert!(out_exit.shapes.iter().any(|s| matches!(
            &s.shape,
            Shape::Text(txt) if txt.galley.job.text == tr("Update")
        )));

        // Settle exit completely.
        step(1.5, &mut updates, None, vec![]);
        assert_eq!(updates.pill_width, 0.);

        // Minimized checking state schedules zero spinner repaints.
        updates.status = Status::Checking;
        let mut channel = Channel::Stable;
        let mut raw = egui::RawInput {
            time: Some(2.0),
            ..Default::default()
        };
        raw.viewports
            .entry(egui::ViewportId::ROOT)
            .or_default()
            .minimized = Some(true);
        let full = ctx.run(raw, |ctx| {
            egui::CentralPanel::default().show(ctx, |ui| {
                updates.settings(ui, theme, &mut channel);
            });
        });
        assert!(full
            .viewport_output
            .get(&egui::ViewportId::ROOT)
            .is_some_and(|v| v.repaint_delay > Duration::from_secs(1)));
    }
}
