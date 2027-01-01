use super::*;
use design::{control, icons as ic, shape, type_scale, Kind};

// This grant opens a different project. Its daemon has not started yet and
// the current capability report describes the project we are leaving.
fn command_preview(
    launch: bridge::LaunchPrefs,
    root: &Path,
    inherited: Option<&std::ffi::OsStr>,
) -> (Option<&'static str>, &'static str) {
    let network = launch
        .network_choice(Some(root))
        .or_else(|| match inherited {
            None => Some(false),
            Some(mode) if mode.eq_ignore_ascii_case("isolated") => Some(false),
            Some(mode) if mode.eq_ignore_ascii_case("full") => Some(true),
            _ => None,
        });
    // LaunchPrefs::from_prefs only sets exec_root_machine on Windows.
    let scope = match (launch.access, launch.exec_root_machine, network) {
        (preferences::AccessLevel::Machine, true, Some(true)) => Some(
            "Commands start in the project and run directly on Windows with your account’s permissions. They can read or change private files elsewhere. Kepik’s file tools still restrict access to its internal data.",
        ),
        (preferences::AccessLevel::Machine, true, Some(false)) => Some(
            "Windows MXC runs commands in a sandbox that can read or change private files in permitted folders outside the project.",
        ),
        (preferences::AccessLevel::Machine, false, _) => {
            Some("File tools can use other folders. Commands stay in the project.")
        }
        _ => None,
    };
    let network = match network {
        Some(true) => "Commands can access the full network.",
        Some(false) => "Commands have no network access.",
        None => "Command access is unconfirmed.",
    };
    (scope, network)
}

fn location(ui: &mut Ui, t: Theme, path: &Path, detail: &str) {
    Frame::NONE
        .fill(t.container)
        .corner_radius(shape::LARGE)
        .inner_margin(14)
        .show(ui, |ui| {
            ui.set_width(ui.available_width());
            ui.horizontal(|ui| {
                ui.label(
                    RichText::new(ic::FOLDER)
                        .font(design::filled_symbol(24.))
                        .color(t.primary),
                );
                ui.add(
                    Label::new(RichText::new(folder_name(path)).font(type_scale::title_medium()))
                        .wrap(),
                );
            });
            ui.add_space(2.);
            ui.add(
                Label::new(
                    RichText::new(display_path(path))
                        .font(type_scale::body_medium())
                        .color(t.muted),
                )
                .wrap()
                .selectable(true),
            );
        });
    ui.add_space(8.);
    ui.add(Label::new(RichText::new(detail).font(type_scale::body_large())).wrap());
}

fn menu_row(ui: &mut Ui, t: Theme, glyph: &str, label: &str, width: f32) -> Response {
    let (rect, r) = ui.allocate_exact_size(vec2(width, 36.), Sense::click());
    r.widget_info(|| WidgetInfo::labeled(WidgetType::Button, r.enabled(), label));
    let state = design::Interaction::sample(&r, t);
    let radius = CornerRadius::same(shape::MEDIUM);
    let ink = if r.enabled() { t.text } else { t.muted };
    let icon_ink = if r.enabled() { t.primary } else { t.muted };
    let p = ui.painter();
    state.paint(p, rect, radius, ink, t.primary);
    p.text(
        rect.left_center() + vec2(18., 0.),
        Align2::CENTER_CENTER,
        glyph,
        design::symbol(18.),
        icon_ink,
    );
    let font = type_scale::label_large();
    let text = design::elide(p, label, font.clone(), (width - 44.).max(0.));
    p.text(
        rect.left_center() + vec2(36., 0.),
        Align2::LEFT_CENTER,
        text,
        font,
        ink,
    );
    r.on_hover_cursor(CursorIcon::PointingHand)
}

impl Desktop {
    pub(crate) fn folder_menu_body_height(&self) -> f32 {
        if self.importing.is_some() {
            return 52.;
        }
        if self.project.is_none() {
            return 2. * 36. + shape::GAP + 16.;
        }
        let rows = if self.explicit_project().is_some() && !self.text_only_connection() {
            4.
        } else {
            3.
        };
        rows * 36. + (rows - 1.) * shape::GAP + 9. + 16.
    }

    pub(crate) fn folder_actions(&mut self, ui: &mut Ui) {
        let t = self.theme;
        if self.importing.is_some() {
            design::motion::waiting(ui, t, tr("Copying attachments…"));
            return;
        }
        let project = self.explicit_project().is_some();
        let text_only = self.text_only_connection();
        let w = ui.available_width();
        ui.spacing_mut().item_spacing.y = shape::GAP;
        if self.project.is_none() {
            ui.add_enabled_ui(self.can_navigate(), |ui| {
                if menu_row(ui, t, ic::PLUS, tr("Continue with tools"), w).clicked() {
                    self.local_space(ui.ctx(), true);
                }
                if menu_row(ui, t, ic::FOLDER_OPEN, tr("Open a project"), w).clicked() {
                    self.change_project(ui.ctx());
                }
            });
            return;
        }
        let can_attach = self.can_add_to_conversation();
        ui.add_enabled_ui(can_attach, |ui| {
            if menu_row(ui, t, ic::PAPERCLIP, tr("Attach files"), w).clicked() {
                self.choose_attachments(ui.ctx(), false);
            }
            if menu_row(ui, t, ic::ADD_FOLDER, tr("Attach folders"), w).clicked() {
                self.choose_attachments(ui.ctx(), true);
            }
            if project
                && !text_only
                && menu_row(ui, t, ic::FOLDER, tr("Insert a file reference"), w).clicked()
            {
                self.panel = None;
                self.reference();
            }
        });
        let (sep, _) = ui.allocate_exact_size(vec2(w, 7.), Sense::hover());
        ui.painter().hline(
            sep.left()..=sep.right(),
            sep.center().y,
            Stroke::new(1_f32, t.outline.gamma_multiply(0.45)),
        );
        let path_tip = self.project.as_deref().map(display_path);
        ui.horizontal(|ui| {
            ui.spacing_mut().item_spacing.x = 4.;
            let open_w = if path_tip.is_some() {
                (w - 32.).max(80.)
            } else {
                w
            };
            ui.add_enabled_ui(self.can_navigate(), |ui| {
                let label = if project {
                    tr("Switch folder")
                } else {
                    tr("Open a project")
                };
                let mut resp = menu_row(ui, t, ic::FOLDER_OPEN, label, open_w);
                if let Some(tip) = &path_tip {
                    resp = resp.on_hover_text(tip).on_disabled_hover_text(tip);
                }
                if resp.clicked() {
                    self.change_project(ui.ctx());
                }
            });
            if let Some(path_str) = path_tip {
                if design::icon_button(
                    ui,
                    t,
                    ic::COPY,
                    tr("Copy path"),
                    Kind::Plain,
                    Vec2::splat(28.),
                )
                .clicked()
                {
                    ui.ctx().copy_text(path_str);
                    self.close_popover();
                }
            }
        });
    }

    pub(crate) fn grant_title(&self) -> &'static str {
        match self.scope.proposal.as_ref().map(|plan| &plan.destination) {
            Some(Destination::Resume(_)) => tr("Reopen this folder?"),
            Some(Destination::Blank { carry: false }) => tr("Switch folders?"),
            _ => tr("Add this folder?"),
        }
    }

    pub(crate) fn cancel_grant(&mut self) {
        self.threads.expand_on_attach = None;
        self.library.reveal = None;
        self.panel = self.scope.proposal.take().and_then(|plan| plan.back);
        self.focus = self.panel.is_none();
        if self.panel == Some(Panel::History) {
            self.library.focus_search();
        }
    }

    pub(crate) fn grant(&mut self, ui: &mut Ui, height: f32) {
        if let Some((plan, stops)) = self.folder_choice(ui, height) {
            self.stage_scope(ui.ctx(), plan, stops);
        }
    }

    pub(super) fn folder_choice(
        &mut self,
        ui: &mut Ui,
        height: f32,
    ) -> Option<(Proposal, HashSet<String>)> {
        let t = self.theme;
        let plan = self.scope.proposal.as_ref()?;
        let root = plan.root.as_deref()?;
        let (detail, action) = match &plan.destination {
            // A branch always uses the existing project and skips the grant dialog.
            Destination::Branch { .. } => return None,
            Destination::Resume(_) => (
                tr("Your saved conversation will open here."),
                tr("Reopen folder"),
            ),
            Destination::Blank { carry: false } => (
                tr("A new conversation will start. Your other drafts stay in this window."),
                tr("Switch folders"),
            ),
            Destination::Blank { carry: true } => (
                tr("You can keep writing. Nothing will be sent until you send a message."),
                tr("Add folder"),
            ),
            Destination::Continue(_) => (
                if self.draft.is_empty() || !self.can_carry_draft() {
                    tr("Continue in a copy. The original stays in your history.")
                } else {
                    tr("Your draft moves to a copy of this conversation. The original stays in your history.")
                },
                tr("Allow and continue"),
            ),
        };
        let stopping = self.library.has_background_running(&self.session);
        let warning = stopping.then(|| {
            ui.painter().layout(
                tr("Changing folders will stop replies in other conversations.").into(),
                type_scale::body_medium(),
                t.error,
                ui.available_width(),
            )
        });
        let warning_height = warning.as_ref().map_or(0., |text| text.size().y + 12.);
        let action = if stopping {
            tr("Stop and switch")
        } else {
            action
        };
        ui.spacing_mut().scroll.dormant_handle_opacity = 0.42;
        ScrollArea::vertical().id_salt("grant-path").max_height((height - 72. - warning_height).max(56.)).show(ui, |ui| {
            let launch = self.launch_prefs();
            location(ui, t, root, launch.access.description());
            if launch.access != preferences::AccessLevel::ReadOnly {
                let (scope, network) = command_preview(launch, root, std::env::var_os("KEPIK_EXEC_NET").as_deref());
                if let Some(scope) = scope {
                    ui.add_space(6.);
                    panels::subtitle(ui, t, tr(scope));
                }
                ui.add_space(6.);
                panels::subtitle(ui, t, tr(network));
            }
            if matches!(plan.destination, Destination::Continue(_)) && self.text_only_connection() {
                ui.add_space(6.);
                Frame::NONE.fill(t.tertiary_container).inner_margin(12).corner_radius(shape::MEDIUM).show(ui, |ui| {
                    ui.add(Label::new(RichText::new(tr("Choose a connection with file tools to open files or run commands in this folder."))
                        .font(type_scale::body_medium()).color(t.on_tertiary_container)).wrap());
                });
            }
            ui.add_space(8.);
            ui.add(Label::new(RichText::new(detail).font(type_scale::body_medium()).color(t.muted)).wrap());
        });
        // Keep the consequence beside the action even for a long folder
        // path or enlarged text that makes the permissions scroll.
        if let Some(text) = warning {
            ui.add_space(6.);
            ui.add(Label::new(text));
        }
        ui.add_space(18.);
        ui.allocate_ui_with_layout(
            vec2(ui.available_width(), 44.),
            Layout::right_to_left(Align::Center),
            |ui| {
                let width = ui.available_width();
                let text = type_scale::emphasized(type_scale::label_large());
                let button = (ui
                    .painter()
                    .layout_no_wrap(action.into(), text, t.on_primary)
                    .size()
                    .x
                    + 48.)
                    .clamp(124., (width - 100.).max(124.));
                let confirm = ui
                    .push_id(("confirm-folder", stopping), |ui| {
                        ui.add_enabled_ui(self.can_navigate(), |ui| {
                            control(ui, t, "", action, Kind::Primary, vec2(button, 44.))
                        })
                        .inner
                    })
                    .inner;
                if control(ui, t, "", tr("Cancel"), Kind::Soft, vec2(88., 44.)).clicked() {
                    self.cancel_grant();
                } else if confirm.clicked() && self.can_navigate() {
                    let stops = self
                        .library
                        .background_sessions(&self.session)
                        .cloned()
                        .collect();
                    return self.scope.proposal.take().map(|plan| (plan, stops));
                }
                None
            },
        )
        .inner
    }
}

#[test]
fn folder_grant_preview_separates_machine_files_and_network_authority() {
    let mut launch = bridge::LaunchPrefs {
        access: preferences::AccessLevel::Machine,
        exec_root_machine: true,
        ..Default::default()
    };
    let preview = |prefs, inherited: Option<&str>| {
        command_preview(
            prefs,
            Path::new("other-project"),
            inherited.map(std::ffi::OsStr::new),
        )
    };
    let isolated = preview(launch, None);
    let mxc = isolated.0.unwrap();
    assert!(mxc.contains("Windows MXC") && mxc.contains("permitted folders"));
    assert!(preferences::locale::french(mxc).contains("dossiers autorisés"));
    assert_eq!(isolated.1, "Commands have no network access.");
    assert_eq!(preview(launch, Some("ISOLATED")), isolated);
    let direct = preview(launch, Some("FULL"));
    assert!(direct.0.unwrap().contains("directly on Windows"));
    assert_eq!(direct.1, "Commands can access the full network.");
    assert_eq!(
        preview(launch, Some("allow")),
        (None, "Command access is unconfirmed.")
    );
    launch.exec_net_full = Some(false);
    assert_eq!(preview(launch, Some("full")), isolated);
    launch.exec_net_full = Some(true);
    assert_eq!(preview(launch, Some("isolated")), direct);
    launch.exec_root_machine = false;
    assert!(preview(launch, None)
        .0
        .unwrap()
        .contains("stay in the project"));
}
