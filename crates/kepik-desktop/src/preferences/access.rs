//! Permission defaults, advanced options and the daemon's reported command scope.
use super::*;
use crate::permissions::PermissionMode;

fn sandbox_summary(report: &Value) -> String {
    let sandbox = &report["sandbox"];
    if report["effects_posture"] == "off" || report["effects_posture"] == "staged" {
        return tr("Commands are off.").into();
    }
    if sandbox["command_root"] == "machine" {
        return if report["effects_posture"] == "machine"
            && report["enabled_tools"]
                .as_array()
                .is_some_and(|tools| tools.iter().any(|tool| tool == "exec"))
            && sandbox["network"] == "full"
        {
            tr("Windows account · Local folders · Full network").into()
        } else {
            tr("Command access is unconfirmed.").into()
        };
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

#[test]
fn windows_machine_summary_follows_approved_command_scope_not_the_mxc_probe() {
    let mut report = json!({
        "effects_posture":"machine", "enabled_tools":["exec"],
        "sandbox":{"available":false,"network":"full","command_root":"machine","kind":"windows_mxc"}
    });
    assert_eq!(
        sandbox_summary(&report),
        tr("Windows account · Local folders · Full network")
    );
    report["enabled_tools"] = json!(["read"]);
    assert_eq!(
        sandbox_summary(&report),
        tr("Command access is unconfirmed.")
    );
    report["effects_posture"] = json!("staged");
    report["sandbox"]["command_root"] = json!("off");
    assert_eq!(sandbox_summary(&report), tr("Commands are off."));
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
                tr("Applies to chats that use the default. Choose a different mode in the composer for one chat."),
            );
            let editable = self.can_change_access();
            let report = self
                .capabilities_report
                .as_ref()
                .filter(|_| self.online && !self.elevation.paired())
                .cloned();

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
                    self.prefs.set_permission_mode(mode);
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
                                }
                                let can_run =
                                    self.prefs.effective_access() != AccessLevel::ReadOnly;
                                self.restart_notice(ui);
                                let active_children = report
                                    .as_ref()
                                    .and_then(|r| r["subagents_enabled"].as_bool());
                                let mut children = can_run && self.prefs.subagents_enabled
                                    .or(active_children)
                                    .unwrap_or(true);
                                ui.add_enabled_ui(can_run, |ui| {
                                    if toggle(ui, t, &mut children, tr("Allow sub-agents")) {
                                        self.prefs.subagents_enabled = Some(children);
                                    }
                                });
                                if !can_run {
                                    subtitle(ui, t, tr("Sub-agents are off in read-only projects."));
                                } else {
                                    subtitle(ui, t, tr("The model can delegate independent tasks. This may cost more. Start a message with /solo to skip delegation for one turn."));
                                    if self.elevation.paired() {
                                        subtitle(ui, t, tr("Sub-agents are off in Admin mode. This choice applies to standard chats."));
                                    } else if active_children.is_some_and(|active| active != children) {
                                        subtitle(ui, t, tr(if children {
                                            "Currently off. Saved as on for the next launch."
                                        } else {
                                            "Currently on. Saved as off for the next launch."
                                        }));
                                    }
                                }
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

            ui.add_space(4.);
            ui.separator();
            if self.offline {
                subtitle(ui, t, tr("Disconnected. Access is unconfirmed."));
            } else if self.global_permissions_pending.is_some()
                || self.permissions.pending.is_some()
            {
                subtitle(ui, t, tr("Checking access with Kepik…"));
            } else if !self.permissions.error.is_empty() || self.default_access_unconfirmed() {
                subtitle(ui, t, tr("Kepik could not confirm this access mode. Check permissions before sending."));
            } else if self.elevation.paired() {
                subtitle(
                    ui,
                    t,
                    if self.sync_permissions_on_ready {
                        self.kept_access_notice()
                    } else {
                        tr("These defaults apply outside Admin. This chat keeps its current access.")
                    },
                );
            } else if self.default_access_refused() {
                subtitle(ui, t, self.kept_access_notice());
                if self.permissions.is_override {
                    subtitle(
                        ui,
                        t,
                        &format!("{} · {}", tr("This chat"), self.permissions.mode.label()),
                    );
                }
            } else if let Some(report) = report.as_ref() {
                subtitle(
                    ui,
                    t,
                    &format!("{} · {}", tr("Default"), sandbox_summary(report)),
                );
                if self.permissions.is_override {
                    subtitle(
                        ui,
                        t,
                        &format!("{} · {}", tr("This chat"), self.permissions.mode.label()),
                    );
                    if self.permissions.mode != self.prefs.permission_mode {
                        subtitle(ui, t, self.permissions.mode.description());
                    }
                }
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

#[test]
fn permission_footer_reports_a_refused_default_without_presenting_the_old_report() {
    let ctx = Context::default();
    ctx.enable_accesskit();
    design::fonts(&ctx);
    let (bridge, mut peer) = bridge::fixture::pair();
    let (standard, mut defaults) = bridge::fixture::pair();
    let mut app = Desktop::with_bridge(
        &ctx,
        PathBuf::from("chosen"),
        bridge,
        Preferences::default(),
    );
    app.theme.motion = false;
    app.online = true;
    app.session = "chat".into();
    app.permissions.session_id = app.session.clone();
    app.permissions.mode = PermissionMode::Ask;
    app.permissions.is_override = true;
    let report = json!({
        "effects_posture":"project","enabled_tools":["read","edit","exec"],
        "sandbox":{"available":true,"network":"isolated","command_root":"project","kind":"bubblewrap"}
    });
    app.capabilities_report = Some(report.clone());
    let old_default = format!("{} · {}", tr("Default"), sandbox_summary(&report));
    let own_mode = format!("{} · {}", tr("This chat"), PermissionMode::Ask.label());
    let kept = tr("Could not confirm the new defaults. This chat keeps the access you chose.");
    let admin_kept = tr("Could not confirm the new defaults. This chat still has Admin access.");
    let checking = tr("Checking access with Kepik…");
    // Every line must be both painted and exposed to assistive technology.
    let footer = |app: &mut Desktop| {
        let out = ctx.run(
            RawInput {
                screen_rect: Some(Rect::from_min_size(Pos2::ZERO, vec2(720., 1200.))),
                ..Default::default()
            },
            |ctx| {
                CentralPanel::default().show(ctx, |ui| app.access_preferences(ui));
            },
        );
        let tree = out.platform_output.accesskit_update.unwrap();
        let mut lines = vec![];
        for shape in &out.shapes {
            if let Shape::Text(text) = &shape.shape {
                let line = text.galley.text();
                if tree
                    .nodes
                    .iter()
                    .any(|(_, node)| node.value() == Some(line) || node.label() == Some(line))
                {
                    lines.push(line.to_owned());
                }
            }
        }
        lines
    };
    let has = |lines: &[String], text: &str| lines.iter().any(|line| line == text);
    let no_default = |lines: &[String]| {
        let prefix = format!("{} · ", tr("Default"));
        !lines.iter().any(|line| line.starts_with(&prefix))
    };

    let lines = footer(&mut app);
    assert!(
        has(&lines, &old_default) && has(&lines, &own_mode),
        "{lines:?}"
    );
    assert!(!has(&lines, kept) && !has(&lines, admin_kept));

    // The old report stays loaded, but it no longer describes the default.
    app.sync_global_permissions();
    let (id, method, _) = peer.next().unwrap();
    let lines = footer(&mut app);
    assert!(has(&lines, checking) && !has(&lines, kept) && no_default(&lines));
    peer.reply(id, &method, Err("refused".into()));
    app.receive(&ctx);
    assert!(app.capabilities_report.is_some());
    let lines = footer(&mut app);
    assert!(has(&lines, kept) && has(&lines, &own_mode), "{lines:?}");
    assert!(no_default(&lines) && !has(&lines, checking), "{lines:?}");

    // The check wins over the earlier refusal until the daemon replies.
    app.sync_global_permissions();
    let (id, method, _) = peer.next().unwrap();
    let lines = footer(&mut app);
    assert!(has(&lines, checking) && !has(&lines, kept) && no_default(&lines));
    peer.reply(id, &method, Ok(json!({"scope":"global","mode":"auto"})));
    app.receive(&ctx);
    let (id, method, _) = peer.next().unwrap();
    assert_eq!(method, "capabilities");
    peer.reply(id, &method, Ok(report));
    app.receive(&ctx);
    let lines = footer(&mut app);
    assert!(
        has(&lines, &old_default) && has(&lines, &own_mode),
        "{lines:?}"
    );
    assert!(!has(&lines, kept) && !has(&lines, checking));

    // An Admin chat saves the defaults through its standard worker.
    let outside = tr("These defaults apply outside Admin. This chat keeps its current access.");
    app.elevation.bind("chat");
    app.standard_settings = standard_settings::Worker::with_bridge(standard);
    let lines = footer(&mut app);
    assert!(has(&lines, outside) && !has(&lines, admin_kept));
    app.sync_global_permissions();
    let (id, method, _) = defaults.next().unwrap();
    defaults.reply(id, &method, Err("refused".into()));
    app.receive(&ctx);
    let lines = footer(&mut app);
    assert!(has(&lines, admin_kept), "{lines:?}");
    assert!(!has(&lines, kept) && !has(&lines, outside) && no_default(&lines));
    assert!(peer.next().is_none());
}
