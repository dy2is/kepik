//! Clean 3-mode permission settings (`Ask` / `Auto` / `Full access`) with
//! a collapsible Advanced drawer and zero double-confirmation friction.
use super::*;
use crate::permissions::PermissionMode;

fn sandbox_summary(report: &Value) -> String {
    let sandbox = &report["sandbox"];
    if report["effects_posture"] == "off" {
        return tr("Commands are off.").into();
    }
    if sandbox["available"] != true || sandbox["command_root"] == "off" {
        return tr("Sandbox unavailable. Commands are off.").into();
    }
    let backend = match sandbox["kind"].as_str() {
        Some("windows_mxc") => "Windows MXC",
        Some("bubblewrap") => "Bubblewrap",
        _ => tr("Sandbox"),
    };
    let files = match sandbox["command_root"].as_str() {
        Some("machine") => tr("Local folders"),
        Some("project") => tr("Project folder"),
        _ => return tr("Command access is unconfirmed.").into(),
    };
    let network = match sandbox["network"].as_str() {
        Some("full") => tr("Full network"),
        Some("isolated") => tr("Isolated network"),
        _ => return tr("Command access is unconfirmed.").into(),
    };
    format!("{backend} · {files} · {network}")
}

impl AccessLevel {
    pub(crate) fn description(self) -> &'static str {
        match self {
            Self::ReadOnly => tr("The model can only read files in this project. No edits or commands."),
            Self::Project => tr("The model can read and change files in this project, and run commands in the project sandbox."),
            Self::Machine => tr("The model can read and change files in other local folders without asking. File contents may reach the provider."),
        }
    }
}

impl Desktop {
    pub(super) fn access_preferences(&mut self, ui: &mut Ui) {
        let t = self.theme;
        group(ui, t, |ui| {
            heading(ui, t, ic::LOCK, tr("Permissions"));
            if self.project.is_none() {
                subtitle(
                    ui,
                    t,
                    tr("No folder attached. File access and commands are off."),
                );
                return;
            }
            subtitle(
                ui,
                t,
                tr("Default mode for new conversations. You can override it per chat in the composer."),
            );
            let editable = self.can_change_access();
            let report = self
                .capabilities_report
                .as_ref()
                .filter(|_| self.online)
                .cloned();
            let mut sync_needed = false;

            ui.add_enabled_ui(editable, |ui| {
                let mut mode = self.prefs.permission_mode;
                segments(
                    ui,
                    t,
                    &mut mode,
                    [
                        (PermissionMode::Ask, PermissionMode::Ask.label()),
                        (PermissionMode::Auto, PermissionMode::Auto.label()),
                        (
                            PermissionMode::FullAccess,
                            PermissionMode::FullAccess.label(),
                        ),
                    ],
                );
                if mode != self.prefs.permission_mode {
                    // 1-click switch with ZERO double-confirmation dialog.
                    self.prefs.set_permission_mode(mode);
                    if self.session.is_empty() {
                        self.permissions.mode = mode;
                    }
                    sync_needed = true;
                }
                ui.add_space(4.);
                if mode == PermissionMode::FullAccess {
                    Frame::NONE
                        .fill(t.tertiary_container)
                        .corner_radius(shape::MEDIUM)
                        .inner_margin(12)
                        .show(ui, |ui| {
                            ui.set_width(ui.available_width());
                            ui.horizontal_top(|ui| {
                                let (r, _) =
                                    ui.allocate_exact_size(Vec2::splat(22.), Sense::hover());
                                ui.painter().text(
                                    r.center(),
                                    Align2::CENTER_CENTER,
                                    ic::TERMINAL,
                                    design::symbol(20.),
                                    t.on_tertiary_container,
                                );
                                ui.add(
                                    Label::new(
                                        RichText::new(mode.description())
                                            .font(type_scale::body_medium())
                                            .color(t.on_tertiary_container),
                                    )
                                    .wrap(),
                                );
                            });
                        });
                } else {
                    subtitle(ui, t, mode.description());
                }
                ui.add_space(6.);

                // Collapsible "Advanced" drawer so power-user toggles never clutter the 3-mode selector.
                let label = tr("Advanced");
                let (r, resp) =
                    ui.allocate_exact_size(vec2(ui.available_width(), 40.), Sense::click());
                if resp.clicked() {
                    self.advanced_access_open = !self.advanced_access_open;
                }
                resp.widget_info(|| {
                    WidgetInfo::selected(
                        WidgetType::Button,
                        resp.enabled(),
                        self.advanced_access_open,
                        label,
                    )
                });
                ui.ctx().accesskit_node_builder(resp.id, |node| {
                    node.set_expanded(self.advanced_access_open)
                });
                let resp = resp.on_hover_cursor(CursorIcon::PointingHand);
                let state = design::Interaction::sample(&resp, t);
                let radius = CornerRadius::same(shape::MEDIUM);
                state.paint(ui.painter(), r, radius, t.text, t.primary);
                let angle = design::motion::Spring::FastSpatial.sample(
                    ui.ctx(),
                    resp.id.with("disclosure"),
                    self.advanced_access_open,
                    t.motion,
                );
                design::motion::chevron(
                    ui.painter(),
                    pos2(r.left() + 14., r.center().y),
                    angle,
                    t.muted,
                );
                ui.painter().text(
                    pos2(r.left() + 30., r.center().y),
                    Align2::LEFT_CENTER,
                    label,
                    type_scale::emphasized(type_scale::label_large()),
                    t.text,
                );

                design::motion::collapsible(
                    ui,
                    resp.id.with("body"),
                    self.advanced_access_open,
                    t.motion,
                    |ui| {
                        ui.add_space(4.);
                        Frame::NONE
                            .fill(t.raised)
                            .corner_radius(shape::MEDIUM)
                            .inner_margin(10)
                            .show(ui, |ui| {
                                ui.set_width(ui.available_width());
                                let mut net_auto = self.prefs.allow_network_in_auto
                                    || (self.prefs.exec_net_full.is_none()
                                        && report
                                            .as_ref()
                                            .is_some_and(|r| r["sandbox"]["network"] == "full"));
                                if toggle(
                                    ui,
                                    t,
                                    &mut net_auto,
                                    tr("Allow network access in Auto mode"),
                                ) {
                                    self.prefs.allow_network_in_auto = net_auto;
                                    if self.prefs.permission_mode == PermissionMode::Auto {
                                        self.prefs.exec_net_full = Some(net_auto);
                                    }
                                    sync_needed = true;
                                }
                                let mut read_outside = self.prefs.allow_read_outside_project;
                                if toggle(
                                    ui,
                                    t,
                                    &mut read_outside,
                                    tr("Allow reading files outside the project"),
                                ) {
                                    self.prefs.allow_read_outside_project = read_outside;
                                    sync_needed = true;
                                }
                                let can_run =
                                    self.prefs.effective_access() != AccessLevel::ReadOnly;
                                let mut children = can_run
                                    && self.prefs.subagents_enabled.unwrap_or_else(|| {
                                        report
                                            .as_ref()
                                            .and_then(|r| r["subagents_enabled"].as_bool())
                                            .unwrap_or(true)
                                    });
                                ui.add_enabled_ui(can_run, |ui| {
                                    if toggle(ui, t, &mut children, tr("Allow sub-agents")) {
                                        self.prefs.subagents_enabled = Some(children);
                                    }
                                });
                                let mut spine =
                                    self.prefs.context_spine_enabled.unwrap_or_else(|| {
                                        report
                                            .as_ref()
                                            .and_then(|r| r["context_spine"].as_bool())
                                            .unwrap_or(true)
                                    });
                                if toggle(ui, t, &mut spine, tr("Context spine (advanced)")) {
                                    self.prefs.context_spine_enabled = Some(spine);
                                }
                                let mut review = can_run
                                    && self.prefs.review_enabled.unwrap_or_else(|| {
                                        report
                                            .as_ref()
                                            .and_then(|r| r["review_enabled"].as_bool())
                                            .unwrap_or(false)
                                    });
                                ui.add_enabled_ui(can_run, |ui| {
                                    if toggle(
                                        ui,
                                        t,
                                        &mut review,
                                        tr("Critical diff reviewer (large changes)"),
                                    ) {
                                        self.prefs.review_enabled = Some(review);
                                    }
                                });
                                subtitle(
                                    ui,
                                    t,
                                    tr("Reviews large or uncertain changes. Extra model calls may incur charges."),
                                );
                            });
                    },
                );
            });

            if sync_needed {
                self.sync_global_permissions();
            }

            ui.add_space(4.);
            ui.separator();
            if self.offline {
                subtitle(ui, t, tr("Disconnected. Access is unconfirmed."));
            } else if let Some(report) = report.as_ref() {
                subtitle(ui, t, &sandbox_summary(report));
                if !editable && self.locked() {
                    subtitle(
                        ui,
                        t,
                        tr("Wait for the current operation to finish before changing access."),
                    );
                }
            } else {
                subtitle(ui, t, tr("Checking access with Kepik…"));
            }
        });
    }
}
