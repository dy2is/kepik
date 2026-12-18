//! Launch choices and daemon-confirmed access for the current conversation.
use super::*;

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
            heading(ui, t, ic::LOCK, tr("Access and sandbox"));
            if self.project.is_none() {
                subtitle(
                    ui,
                    t,
                    tr("No folder attached: tools are off in folderless chats."),
                );
                return;
            }
            subtitle(
                ui,
                t,
                tr("Changes apply to this window and future chats on this device."),
            );
            let editable = self.can_change_access();
            let report = self.capabilities_report.as_ref().filter(|_| self.online);
            ui.add_enabled_ui(editable, |ui| {
                let mut level = self.prefs.effective_access();
                segments(ui, t, &mut level, [
                    (AccessLevel::ReadOnly, tr("Read only")),
                    (AccessLevel::Project, tr("Project folder")),
                    (AccessLevel::Machine, tr("Whole PC")),
                ]);
                if level != self.prefs.effective_access() {
                    self.prefs.set_access(level);
                }
                ui.add_space(4.);
                if level==AccessLevel::Machine {
                    // Show the wider grant next to the selection, separately
                    // from the daemon's confirmed sandbox state below.
                    Frame::NONE.fill(t.tertiary_container).corner_radius(shape::MEDIUM)
                        .inner_margin(12).show(ui,|ui|{
                            ui.set_width(ui.available_width());
                            ui.horizontal_top(|ui|{
                                let (r,_)=ui.allocate_exact_size(Vec2::splat(22.),Sense::hover());
                                ui.painter().text(r.center(),Align2::CENTER_CENTER,ic::WARNING,design::symbol(20.),t.on_tertiary_container);
                                ui.add(Label::new(RichText::new(level.description()).font(type_scale::body_medium()).color(t.on_tertiary_container)).wrap());
                            });
                        });
                } else {
                    subtitle(ui, t, level.description());
                }
                ui.add_space(4.);

                // Rendering an inherited value must never save an override.
                let can_run = level != AccessLevel::ReadOnly;
                let mut network = can_run && self.prefs.exec_net_full
                    .unwrap_or_else(|| report.is_some_and(|r| r["sandbox"]["network"] == "full"));
                ui.add_enabled_ui(can_run, |ui| {
                    if toggle(ui, t, &mut network, tr("Allow commands full network access")) {
                        self.prefs.exec_net_full = Some(network);
                    }
                });
                if cfg!(windows) {
                    let mut machine = self.prefs.machine_commands();
                    ui.add_enabled_ui(level == AccessLevel::Machine, |ui| {
                        if toggle(ui, t, &mut machine, tr("Allow commands outside the project folder")) {
                            self.prefs.exec_root_machine = Some(machine);
                        }
                    });
                    if machine {
                        subtitle(ui, t, tr("Commands start in the project and can change files in other local folders. Kepik state stays protected."));
                    } else if level == AccessLevel::Machine {
                        subtitle(ui, t, tr("File tools can use other folders. Commands stay in the project."));
                    } else if can_run {
                        subtitle(ui, t, tr("Select Whole PC to allow commands outside the project."));
                    }
                } else if level == AccessLevel::Machine {
                    subtitle(ui, t, tr("On this platform, commands stay in the project."));
                }
                let mut children = can_run && self.prefs.subagents_enabled.unwrap_or_else(||
                    report.and_then(|r| r["subagents_enabled"].as_bool()).unwrap_or(true));
                ui.add_enabled_ui(can_run, |ui| {
                    if toggle(ui, t, &mut children, tr("Allow sub-agents")) {
                        self.prefs.subagents_enabled = Some(children);
                    }
                });
                let mut spine = self.prefs.context_spine_enabled.unwrap_or_else(||
                    report.and_then(|r| r["context_spine"].as_bool()).unwrap_or(true));
                if toggle(ui, t, &mut spine, tr("Context spine (advanced)")) {
                    self.prefs.context_spine_enabled = Some(spine);
                }
            });
            ui.add_space(4.);
            ui.separator();
            if self.offline {
                subtitle(ui, t, tr("Disconnected. Access is unconfirmed."));
            } else if let Some(report) = report {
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
