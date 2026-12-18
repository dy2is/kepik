use super::*;
use design::{control, icons as ic, shape, type_scale, Kind};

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

impl Desktop {
    pub(crate) fn folder_actions(&mut self, ui: &mut Ui) {
        let t = self.theme;
        if self.importing.is_some() {
            if t.motion {
                ui.spinner();
            }
            ui.label(tr("Copying attachments…"));
            return;
        }
        let project = self.explicit_project().is_some();
        let text_only = self.text_only_connection();
        ui.add_enabled_ui(self.can_navigate(), |ui| {
            if self.project.is_none() {
                panels::subtitle(
                    ui,
                    t,
                    tr("Keep the original chat and continue with tools in a local copy."),
                );
                if panels::action(ui, t, ic::PLUS, tr("Continue with tools")) {
                    self.local_space(ui.ctx(), true);
                }
            } else {
                panels::group(ui, t, |ui| {
                    if panels::action(ui, t, ic::PAPERCLIP, tr("Attach files")) {
                        self.choose_attachments(ui.ctx(), false);
                    }
                    if panels::action(ui, t, ic::ADD_FOLDER, tr("Attach folders")) {
                        self.choose_attachments(ui.ctx(), true);
                    }
                    if project
                        && !text_only
                        && panels::action(ui, t, ic::FOLDER, tr("Insert a file reference"))
                    {
                        self.panel = None;
                        self.reference();
                    }
                    // File-access level lives in Settings → Project and
                    // tools (restarting there), not in this quick menu.
                });
                ui.add_space(8.);
                panels::subtitle(
                    ui,
                    t,
                    if project {
                        tr("Copies are saved in the current project.")
                    } else {
                        tr("Copies stay in this conversation. Originals are unchanged.")
                    },
                );
                panels::subtitle(
                    ui,
                    t,
                    if text_only {
                        self.folder_capability()
                    } else {
                        tr("Tools may not be able to read every format.")
                    },
                );
                ui.add_space(12.);
                if project
                    && panels::action(
                        ui,
                        t,
                        ic::NOTE_PENCIL,
                        tr("New conversation in this folder"),
                    )
                {
                    self.fresh();
                }
            }
            if panels::action(ui, t, ic::FOLDER_OPEN, tr("Open a project")) {
                self.change_project(ui.ctx());
            }
            if let Some(path) = self.project.as_deref() {
                if project {
                    location(ui, t, path, self.folder_capability());
                } else if panels::action(ui, t, ic::COPY, tr("Copy conversation folder path")) {
                    ui.ctx().copy_text(display_path(path));
                    self.panel = None;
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
        let t = self.theme;
        let Some(plan) = self.scope.proposal.as_ref() else {
            return;
        };
        let Some(root) = plan.root.as_deref() else {
            return;
        };
        let (detail, action) = match &plan.destination {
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
        ui.spacing_mut().scroll.dormant_handle_opacity = 0.42;
        ScrollArea::vertical().id_salt("grant-path").max_height((height - 72.).max(100.)).show(ui, |ui| {
            let launch = self.launch_prefs();
            location(ui, t, root, launch.access.description());
            if launch.access != preferences::AccessLevel::ReadOnly {
                if launch.access == preferences::AccessLevel::Machine {
                    ui.add_space(6.);
                    panels::subtitle(ui, t, if launch.exec_root_machine {
                        tr("Commands start in the project and can change files in other local folders. Kepik state stays protected.")
                    } else {
                        tr("File tools can use other folders. Commands stay in the project.")
                    });
                }
                let network = launch.network_choice(Some(root)).unwrap_or_else(||
                    std::env::var_os("KEPIK_EXEC_NET").is_some_and(|mode| mode.eq_ignore_ascii_case("full")));
                ui.add_space(6.);
                panels::subtitle(ui, t, if network { tr("Commands can access the full network.") } else { tr("Commands have no network access.") });
            }
            if matches!(plan.destination, Destination::Continue(_)) && self.text_only_connection() {
                ui.add_space(6.);
                Frame::NONE.fill(t.tertiary_container).inner_margin(12).corner_radius(shape::MEDIUM).show(ui, |ui| {
                    ui.add(Label::new(RichText::new(tr("This connection only supports text. Choose a connection with tools to work on files."))
                        .font(type_scale::body_medium()).color(t.on_tertiary_container)).wrap());
                });
            }
            ui.add_space(8.);
            ui.add(Label::new(RichText::new(detail).font(type_scale::body_medium()).color(t.muted)).wrap());
        });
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
                if ui
                    .add_enabled_ui(self.can_navigate(), |ui| {
                        control(ui, t, "", action, Kind::Primary, vec2(button, 44.))
                    })
                    .inner
                    .clicked()
                {
                    if let Some(proposal) = self.scope.proposal.take() {
                        self.begin_scope(ui.ctx(), proposal);
                    }
                }
                if control(ui, t, "", tr("Cancel"), Kind::Soft, vec2(88., 44.)).clicked() {
                    self.cancel_grant();
                }
            },
        );
    }
}
