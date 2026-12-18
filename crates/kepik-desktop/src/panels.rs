use super::*;
use crate::design::icons as ic;
use design::{control, icon, Kind};

mod outgoing;
pub(super) use outgoing::Outgoing;

mod accounts;
mod custom;
pub(super) use custom::{CatalogWatch, ProviderDraft};

#[cfg(test)]
mod key_entry;

const KEY_FIELD: &str = "settings-api-key";

pub(super) fn clear_key_field(ctx: &Context) {
    // Removing the backing string alone leaves the undo history in egui.
    ctx.data_mut(|d| d.remove::<egui::text_edit::TextEditState>(Id::new(KEY_FIELD)));
}

fn begin_entry(ctx: &Context, secret: bool) -> bool {
    let opening = ctx
        .data_mut(|d| d.remove_temp::<bool>(Id::new("account-entry-focus")))
        .is_some();
    if opening && secret {
        // Reset before constructing the field, including after an interruption.
        clear_key_field(ctx);
    }
    opening
}

fn account_field(
    ui: &mut Ui,
    t: Theme,
    id: Id,
    caption: &str,
    text: &mut String,
    hint: &str,
    secret: bool,
) -> Response {
    let label = ui.add(
        Label::new(
            RichText::new(caption)
                .font(design::type_scale::label_large())
                .color(t.primary),
        )
        .sense(Sense::click()),
    );
    let width = ui.available_width();
    let response = ui
        .add(
            TextEdit::singleline(text)
                .id(id)
                .hint_text(RichText::new(hint).color(t.muted))
                .password(secret)
                .frame(false)
                .vertical_align(Align::Center)
                .margin(Margin::symmetric(16, 0))
                .font(design::type_scale::body_large())
                .min_size(vec2(width, 48.))
                .desired_width((width - 32.).max(1.)),
        )
        .labelled_by(label.id);
    if label.clicked() {
        response.request_focus();
    }
    let stroke = if response.has_focus() {
        Stroke::new(2_f32, t.primary)
    } else if response.hovered() {
        Stroke::new(1_f32, t.text)
    } else {
        Stroke::new(1_f32, t.control_outline)
    };
    ui.painter()
        .rect_stroke(response.rect, design::shape::XS, stroke, StrokeKind::Inside);
    if response.gained_focus() {
        response.scroll_to_me(None);
    }
    response
}

pub(super) fn group(ui: &mut Ui, t: Theme, f: impl FnOnce(&mut Ui)) {
    Frame::NONE
        .fill(t.container)
        .inner_margin(Margin::symmetric(16, 12))
        .corner_radius(design::shape::LARGE_PLUS)
        .show(ui, |ui| {
            ui.set_width(ui.available_width());
            f(ui);
        });
}
pub(super) fn subtitle(ui: &mut Ui, t: Theme, text: &str) {
    ui.add(
        Label::new(
            RichText::new(text)
                .font(design::type_scale::body_medium())
                .color(t.muted),
        )
        .wrap(),
    );
}
pub(super) fn action(ui: &mut Ui, t: Theme, icon: &str, label: &str) -> bool {
    control(
        ui,
        t,
        icon,
        label,
        Kind::Plain,
        vec2(ui.available_width(), 48.),
    )
    .clicked()
}

// The header stays put on page changes. Rapid backtracking should not pulse.
#[derive(Clone, Copy)]
struct PageChange {
    page: Id,
    depth: u8,
    start: Option<(f64, f32)>,
}

#[derive(Clone, Copy, PartialEq, Debug)]
struct PageMotion {
    alpha: f32,
    shift: f32,
}

impl PageMotion {
    const STILL: Self = Self {
        alpha: 1.,
        shift: 0.,
    };

    fn body(self, ui: &mut Ui, show: impl FnOnce(&mut Ui)) {
        // Move paint and hit targets together. Measure the unshifted bounds so
        // the dialog does not expand or drift relative to its center anchor.
        let delta = vec2(self.shift, 0.);
        let bounds = ui.available_rect_before_wrap().translate(delta);
        let mut body = ui.new_child(UiBuilder::new().max_rect(bounds));
        body.multiply_opacity(self.alpha);
        show(&mut body);
        ui.advance_cursor_after_rect(body.min_rect().translate(-delta));
    }
}

fn transition(ctx: &Context, page: Id, depth: u8, enabled: bool) -> PageMotion {
    let id = Id::new("settings-fade");
    let now = ctx.input(|i| i.time);
    let start = ctx.data_mut(|d| {
        let start = match d.get_temp::<PageChange>(id) {
            None => None,
            Some(_) if !enabled => None,
            Some(old) if old.page == page => old.start,
            Some(old) if old.start.is_some_and(|(t, _)| now - t < 0.14) => None,
            Some(old) => Some((
                now,
                (f32::from(depth) - f32::from(old.depth)).clamp(-1., 1.),
            )),
        };
        d.insert_temp(id, PageChange { page, depth, start });
        start
    });
    let Some((at, direction)) = start else {
        return PageMotion::STILL;
    };
    let elapsed = (now - at).max(0.) as f32;
    if elapsed >= 0.32 || (direction == 0. && elapsed >= 0.14) {
        return PageMotion::STILL;
    }
    ctx.request_repaint();
    PageMotion {
        alpha: 1. - 0.25 * (1. - elapsed / 0.14).max(0.).powi(2),
        shift: 20. * direction * design::motion::Spring::Spatial.remaining(elapsed),
    }
}

impl Desktop {
    /// Retire the local IDs before another picker can open. The bridge
    /// still drains both RPC replies, including a late browser result.
    pub(super) fn cancel_picker_requests(&mut self) {
        if !matches!(self.panel, Some(Panel::Models | Panel::Accounts)) {
            return;
        }
        let pending = self.picker.pending.take();
        let settings = self.accounts.request.as_ref().and_then(|(id, op)| {
            matches!(
                op.as_str(),
                "connect" | "add_account" | "refresh_models" | "preview_provider"
            )
            .then_some(*id)
        });
        if settings.is_some() {
            self.accounts.request = None;
        }
        for id in pending.into_iter().chain(settings) {
            self.request("settings", json!({"op":"cancel_pending","request_id":id}));
        }
        self.accounts.watch = Default::default();
    }

    fn back(&mut self) {
        self.cancel_picker_requests();
        if self.panel == Some(Panel::Grant) {
            self.cancel_grant();
            return;
        }
        if self.panel == Some(Panel::Rename) {
            self.cancel_rename();
            return;
        }
        if self.panel == Some(Panel::Models)
            && self.picker.source.is_some()
            && self.accounts.request.is_none()
        {
            self.picker = models::Picker::default();
            self.accounts.models.clear();
            self.accounts.query.clear();
            self.accounts.message.clear();
            return;
        }
        if self.panel == Some(Panel::Accounts) {
            self.accounts.message.clear();
            if let Some(Entry::Provider(draft)) = &mut self.accounts.entry {
                if draft.leave_preview() {
                    return;
                }
            }
            if self.accounts.entry.take().is_some() {
                if !self.accounts.managing() {
                    self.accounts.provider.clear();
                }
                return;
            }
            if self.accounts.catalog {
                self.accounts.catalog = false;
                self.accounts.models.clear();
                self.accounts.query.clear();
                if !self.accounts.managing() {
                    self.accounts.provider.clear();
                }
                return;
            }
            if self.accounts.managing() {
                self.accounts.provider.clear();
                return;
            }
            self.panel = if self.from_picker {
                if self.model_sources().is_empty() {
                    self.focus = true;
                    None
                } else {
                    Some(Panel::Models)
                }
            } else {
                Some(Panel::Settings)
            };
            self.from_picker = false;
            return;
        }
        if self.panel == Some(Panel::Keys) && self.sheet.from_help {
            self.panel = Some(Panel::Help);
            self.sheet = Default::default();
            return;
        }
        if matches!(
            self.panel,
            Some(Panel::Project | Panel::Chat | Panel::Display | Panel::Keys)
        ) {
            self.panel = Some(Panel::Settings);
            return;
        }
        self.panel = None;
        self.focus = true;
    }
    pub fn modal(&mut self, ctx: &Context) {
        let editing_key = matches!(
            self.accounts.entry,
            Some(Entry::Key(_) | Entry::Provider(_))
        );
        let reveal = chrome::reveal(
            ctx,
            "dialog-motion",
            self.panel.is_some(),
            self.theme.motion,
        );
        let k = reveal.opacity;
        if self.panel != Some(Panel::Rename) {
            self.finish_rename();
        }
        let Some(panel) = self.panel else {
            if editing_key {
                self.accounts.entry = None;
                clear_key_field(ctx);
            }
            if k <= 0.001 || !self.theme.motion {
                self.outgoing = None;
                ctx.data_mut(|d| d.remove::<PageChange>(Id::new("settings-fade")));
            } else if let Some(last) = &self.outgoing {
                last.paint(ctx, reveal);
            }
            return;
        };
        let t = self.theme;
        let view = ctx.screen_rect();
        let short = matches!(
            panel,
            Panel::Exit | Panel::Rename | Panel::Grant | Panel::Folder | Panel::Review
        );
        let full = !short && view.width() < 600.;
        let padding = if full {
            16
        } else if view.width() < 600. {
            18
        } else {
            24
        };
        let limit = match panel {
            Panel::History => 720.,
            Panel::Grant | Panel::Exit | Panel::Folder | Panel::Rename => 448.,
            _ => 540.,
        };
        let margin = if full {
            0.
        } else if view.width() < 600. {
            12.
        } else {
            24.
        };
        let w = (view.width() - 2. * (padding as f32 + margin))
            .clamp(240., if full { 600. } else { limit });
        let h = (view.height() - 2. * (padding as f32 + margin) - 64.)
            .clamp(188., if full { view.height().max(188.) } else { 658. });
        let frame = Frame::NONE
            .corner_radius(if full {
                0
            } else {
                (16. + 12. * reveal.position).round() as u8
            })
            .fill(t.surface.gamma_multiply(k))
            .stroke(if t.dark && !full {
                Stroke::new(1_f32, t.outline.gamma_multiply(k))
            } else {
                Stroke::NONE
            })
            .inner_margin(padding - i8::from(t.dark && !full));
        // A geometry change is still the same task. Keep text selection,
        // scroll memory and keyboard focus at the compact breakpoint.
        let id = Id::new((
            "preferences",
            short.then_some(panel),
            panel == Panel::History,
        ));
        let offset = vec2(0., (1. - reveal.position) * 24.);
        let depth = match panel {
            Panel::Settings | Panel::Help | Panel::History | Panel::Exit | Panel::Effort => 0,
            Panel::Models => u8::from(self.picker.source.is_some()),
            Panel::Accounts => {
                1 + u8::from(self.accounts.managing())
                    + u8::from(self.accounts.entry.is_some() || self.accounts.catalog)
                    + u8::from(self.accounts.previewing())
            }
            _ => 1,
        };
        let page = Id::new((panel, depth, self.accounts.entry.is_some()));
        let motion = transition(ctx, page, depth, t.motion);
        let before = self.prefs;
        let modal = Modal::new(id)
            .area(
                Modal::default_area(id)
                    .fade_in(false)
                    .anchor(Align2::CENTER_CENTER, offset),
            )
            .backdrop_color(t.scrim.gamma_multiply(0.32 * k))
            .frame(frame)
            .show(ctx, |ui| {
                ui.set_opacity(k);
                ui.set_width(w);
                if !short {
                    ui.set_height(h + 64.);
                }
                let bounds = ui.max_rect();
                ui.scope_builder(UiBuilder::new().id_salt(page).max_rect(bounds), |ui| {
                    ui.set_clip_rect(ui.clip_rect().intersect(bounds.expand(3.)));
                    self.panel_header(ui, panel, w);
                    motion.body(ui, |ui| self.panel_body(ui, panel, page, h));
                });
            });
        if before != self.prefs {
            if before.launch_differs(&self.prefs) {
                // Commit the preference before changing authority. Never drain
                // a running turn or leave a stale connection after a downgrade.
                if !self.can_change_access() || !self.persist_preferences() {
                    self.prefs = before;
                } else {
                    if panel != Panel::Project {
                        self.prefs.apply(ctx);
                        self.refresh_theme(ctx);
                    }
                    if self.project.is_some() {
                        self.restart_bridge(ctx);
                    }
                }
            } else {
                self.save(ctx);
            }
        }
        if modal.should_close() && self.panel == Some(panel) {
            self.back();
        }
        self.outgoing = self.theme.motion.then(|| {
            Outgoing::record(
                ctx,
                panel,
                modal.response.layer_id,
                offset,
                k,
                self.outgoing.take(),
            )
        });
        if self.panel != Some(Panel::Accounts) {
            self.accounts.entry = None;
        }
        if editing_key
            && !matches!(
                self.accounts.entry,
                Some(Entry::Key(_) | Entry::Provider(_))
            )
        {
            clear_key_field(ctx);
        }
    }
    fn panel_header(&mut self, ui: &mut Ui, panel: Panel, w: f32) {
        let t = self.theme;
        let provider = (panel == Panel::Accounts
            && self.accounts.managing()
            && self.accounts.entry.is_none()
            && !self.accounts.catalog)
            .then(|| self.accounts.current_provider())
            .flatten();
        let name = match panel {
            Panel::Models => tr("Choose a model"),
            Panel::Settings => tr("Settings"),
            Panel::Accounts if matches!(self.accounts.entry, Some(Entry::Confirm { .. })) => {
                tr("Confirm action")
            }
            Panel::Accounts if self.accounts.previewing() => tr("Review models"),
            Panel::Accounts if matches!(self.accounts.entry, Some(Entry::Provider(_))) => {
                tr("Custom provider")
            }
            Panel::Accounts if self.accounts.entry.is_some() => tr("Connection details"),
            Panel::Accounts if self.accounts.catalog => tr("Choose a model"),
            Panel::Accounts => provider
                .as_ref()
                .map_or_else(|| tr("Accounts & models"), |p| p.label.as_str()),
            Panel::Display => tr("Appearance"),
            Panel::Chat => tr("Conversation"),
            Panel::Project => tr("Project and tools"),
            Panel::Help => tr("Keyboard shortcuts"),
            Panel::Keys => tr("Edit shortcuts"),
            Panel::Effort => tr("Reasoning effort"),
            Panel::History => tr("Conversations"),
            Panel::Exit => tr("Close Kepik?"),
            Panel::Grant => self.grant_title(),
            Panel::Review => tr("Review interruption"),
            Panel::Rename => tr("Rename conversation"),
            Panel::Folder => tr("Add to conversation"),
        };
        ui.horizontal(|ui| {
            let nested = matches!(
                panel,
                Panel::Accounts | Panel::Display | Panel::Chat | Panel::Keys | Panel::Project
            ) || (panel == Panel::Models && self.picker.source.is_some());
            if nested && icon(ui, t, ic::ARROW_LEFT, tr("Back")).clicked() {
                self.back();
            }
            if let Some(provider) = &provider {
                let (r, _) = ui.allocate_exact_size(vec2(26., 32.), Sense::hover());
                models::mark(ui, t, &provider.id, r.center());
            }
            let mut font = design::type_scale::emphasized(if w < 395. {
                design::type_scale::title_large()
            } else {
                design::type_scale::headline_small()
            });
            let available = (ui.available_width() - 48.).max(1.);
            if provider.is_some() {
                let width = ui
                    .painter()
                    .layout_no_wrap(name.into(), font.clone(), t.text)
                    .size()
                    .x;
                if width > available {
                    font.size = ((available - 2.) * font.size / width).floor().max(15.);
                }
            }
            if w < 395.
                && font.size > design::type_scale::title_medium().size
                && ui
                    .painter()
                    .layout_no_wrap(name.into(), font.clone(), t.text)
                    .size()
                    .x
                    > available
            {
                font = design::type_scale::emphasized(design::type_scale::title_medium());
            }
            let title = design::elide(ui.painter(), name, font.clone(), available);
            let truncated = title != name;
            let heading = ui.label(RichText::new(title).font(font));
            if truncated {
                ui.ctx()
                    .accesskit_node_builder(heading.id, |node| node.set_value(name));
                heading.on_hover_text(name);
            }
            ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                if icon(ui, t, ic::X, tr("Close")).clicked() {
                    if matches!(panel, Panel::Grant | Panel::Rename) {
                        self.back();
                    } else {
                        self.cancel_picker_requests();
                        self.panel = None;
                        self.focus = true;
                    }
                }
            });
        });
        ui.add_space(12.);
    }

    fn panel_body(&mut self, ui: &mut Ui, panel: Panel, page: Id, h: f32) {
        let t = self.theme;
        match panel {
            Panel::Settings
            | Panel::Display
            | Panel::Chat
            | Panel::Project
            | Panel::Help
            | Panel::Keys
            | Panel::Effort => {
                // Keep overflow discoverable at rest, including with keyboard navigation.
                ui.spacing_mut().scroll.dormant_handle_opacity = 0.42;
                ScrollArea::vertical()
                    .id_salt(page)
                    .animated(t.motion)
                    .max_height(h)
                    .auto_shrink([false, true])
                    .show(ui, |ui| match panel {
                        Panel::Settings => self.preferences(ui),
                        Panel::Chat => self.chat_preferences(ui),
                        Panel::Project => self.project_preferences(ui),
                        Panel::Display => self.display_preferences(ui),
                        Panel::Effort => self.effort_options(ui),
                        _ => self.shortcuts(ui, panel == Panel::Keys),
                    });
            }
            Panel::Models => self.model_picker(ui),
            Panel::Accounts => self.connections(ui, h),

            Panel::History if self.archive_height(ui.ctx()) >= 0.5 => {
                let height = self.archive_height(ui.ctx());
                let mut results = ui.available_rect_before_wrap();
                let mut footer = results;
                results.max.y -= height;
                footer.min.y = results.bottom() + 8.;
                ui.scope_builder(UiBuilder::new().max_rect(results), |ui| {
                    self.search_view(ui, results.height())
                });
                self.archive_bar(ui, footer, height);
            }
            Panel::History => self.search_view(ui, h),
            Panel::Grant => self.grant(ui, h),
            Panel::Review => self.project_review(ui, h),
            Panel::Rename => self.rename(ui),
            Panel::Folder => {
                ScrollArea::vertical()
                    .id_salt(page)
                    .animated(t.motion)
                    .max_height(h)
                    .auto_shrink([false, true])
                    .show(ui, |ui| self.folder_actions(ui));
            }
            Panel::Exit => {
                ui.label(tr("Closing stops active work and discards unsent drafts. Saved conversations stay on this device."));
                ui.add_space(16.);
                ui.horizontal(|ui| {
                    if control(ui, t, "", tr("Keep open"), Kind::Primary, vec2(156., 46.)).clicked()
                    {
                        self.panel = None;
                    }
                    if control(ui, t, "", tr("Close"), Kind::Plain, vec2(110., 46.)).clicked() {
                        self.close = true;
                        ui.ctx().send_viewport_cmd(ViewportCommand::Close);
                    }
                });
            }
        }
    }

    fn connections(&mut self, ui: &mut Ui, h: f32) {
        let t = self.theme;
        if !self.online {
            subtitle(ui, t, tr("Reconnect to Kepik before managing accounts."));
            return;
        }
        if let Some((_, op)) = self
            .accounts
            .request
            .as_ref()
            .filter(|(_, op)| op != "refresh_models")
        {
            let label = if op == "add_account" {
                tr("Check your browser for consent. Waiting for the provider…")
            } else if op == "preview_provider" {
                tr("Reading model catalog…")
            } else {
                tr("Waiting for Kepik…")
            };
            design::motion::waiting(ui, t, label);
            return;
        }
        if matches!(self.accounts.entry, Some(Entry::Provider(_))) {
            self.provider_editor(ui, h);
            return;
        }
        if self.accounts.entry.is_some() || self.accounts.managing() && !self.accounts.catalog {
            ui.spacing_mut().scroll.dormant_handle_opacity = 0.42;
            ScrollArea::vertical()
                .id_salt((
                    "provider",
                    &self.accounts.provider,
                    self.accounts.entry.is_some(),
                ))
                .auto_shrink([false, true])
                .animated(t.motion)
                .max_height(h)
                .show(ui, |ui| {
                    if !self.accounts.message.is_empty() {
                        subtitle(ui, t, &self.accounts.message);
                    }
                    if self.accounts.entry.is_some() {
                        self.connection_entry(ui);
                    } else {
                        self.manage_provider(ui);
                    }
                });
            return;
        }
        if !self.accounts.message.is_empty() {
            subtitle(ui, t, &self.accounts.message);
        }
        self.connection_list(ui, h);
    }

    fn connection_entry(&mut self, ui: &mut Ui) {
        let t = self.theme;
        let plan = plan_info(&self.accounts.info, &self.accounts.provider);
        if let Some(entry) = &mut self.accounts.entry {
            let (secret, value) = match entry {
                Entry::Key(key) => (true, key),
                Entry::Model(id) => (false, id),
                Entry::Confirm { .. } => return self.confirm_removal(ui),
                Entry::Provider(_) => return,
            };
            let provider_label = providers(&self.accounts.info)
                .into_iter()
                .find(|p| p.id == self.accounts.provider)
                .map(|p| p.label)
                .unwrap_or_default();
            ui.label(
                RichText::new(provider_label).font(design::type_scale::emphasized(
                    design::type_scale::title_medium(),
                )),
            );
            if let Some(metadata) = plan {
                subtitle(ui,t,tr("Use the dedicated plan key. Check your plan’s overage settings before use."));
                if self.accounts.provider == "minimax-plan" {
                    subtitle(
                        ui,
                        t,
                        tr("After the included quota, MiniMax may use your remaining credits."),
                    );
                }
                if let Some(hint) = metadata["key_hint"].as_str().filter(|v| !v.is_empty()) {
                    subtitle(ui, t, &format!("{} · {hint}", tr("Plan key")));
                }
                if let Some(link) = metadata["manage_url"]
                    .as_str()
                    .filter(|s| s.starts_with("https://"))
                {
                    ui.hyperlink_to(tr("Manage plan"), link);
                }
            }
            let label = if !secret {
                tr("Exact model ID")
            } else if plan.is_some() {
                tr("Plan key")
            } else {
                tr("API key")
            };
            ui.add_space(6.);
            let opening = begin_entry(ui.ctx(), secret);
            let id = if secret {
                Id::new(KEY_FIELD)
            } else {
                Id::new(("manual-model", &self.accounts.provider))
            };
            let field = account_field(ui, t, id, label, value, "", secret);
            if opening {
                field.request_focus();
                field.scroll_to_me(None);
            }
            if secret {
                subtitle(ui,t,tr("Your Windows profile protects saved keys. If encryption is unavailable, the key stays in memory for this session."));
            }
            let valid = !value.trim().is_empty();
            ui.add_space(6.);
            let submit = ui
                .add_enabled_ui(valid, |ui| {
                    control(
                        ui,
                        t,
                        "",
                        if secret {
                            tr("Save key")
                        } else {
                            tr("Select model")
                        },
                        Kind::Primary,
                        vec2(ui.available_width(), 48.),
                    )
                })
                .inner
                .clicked()
                || (valid && field.lost_focus() && ui.input(|i| i.key_pressed(Key::Enter)));
            if submit {
                let v = value.trim().to_owned();
                self.accounts.entry = None;
                self.settings(if secret {
                    json!({"op":"save_key","provider":self.accounts.provider,"key":v})
                } else {
                    json!({"op":"connect","provider":self.accounts.provider,"model":v})
                });
            }
        }
    }
    fn connection_list(&mut self, ui: &mut Ui, h: f32) {
        let t = self.theme;
        let choosing = self.accounts.catalog;
        if choosing {
            self.model_switch_hint(ui, &self.accounts.provider);
            let source = self.accounts.provider.clone();
            self.catalog_refresh(ui, &source, true);
        }
        if !choosing {
            preferences::segments(
                ui,
                t,
                &mut self.accounts.filter,
                [(0, tr("All")), (1, tr("Plans")), (2, tr("Connected"))],
            );
        }
        let hint = if choosing {
            tr("Search models")
        } else {
            tr("Search providers")
        };
        preferences::search(ui, t, &mut self.accounts.query, hint);
        let query = self.accounts.query.trim().to_lowercase();
        let mut choice = None;
        ui.spacing_mut().scroll.dormant_handle_opacity = 0.42;
        ScrollArea::vertical()
            .id_salt(("list", choosing, self.accounts.filter, &query))
            .animated(t.motion)
            .max_height((ui.available_height() - 4.).min(h - 52.).max(96.))
            .auto_shrink([false, false])
            .show(ui, |ui| {
                if choosing {
                    if let Some(id) = self
                        .model_catalog(ui, &self.accounts.provider, &query, &[])
                        .filter(|_| !self.accounts.refreshing())
                    {
                        choice = Some(
                            json!({"op":"start","provider":self.accounts.provider,"model":id}),
                        );
                    }
                    return;
                }
                let rows = visible_providers(&self.accounts.info, self.accounts.filter, &query);
                let create =
                    self.accounts.info["custom_providers"] == true && self.accounts.filter == 0;
                if create
                    && control(
                        ui,
                        t,
                        ic::PLUS,
                        tr("Add custom provider"),
                        Kind::Tonal,
                        vec2(ui.available_width(), 46.),
                    )
                    .clicked()
                {
                    self.accounts.new_provider(ui.ctx());
                }
                if rows.is_empty() && !create {
                    subtitle(ui, t, tr("No matches. Try a shorter name."));
                }
                ui.spacing_mut().item_spacing.y = design::shape::GAP;
                for (i, provider) in rows.iter().enumerate() {
                    let edges = (i == 0, i + 1 == rows.len());
                    ui.push_id(&provider.id, |ui| {
                        if let Some(op) = provider_row(ui, t, &mut self.accounts, provider, edges) {
                            choice = Some(op);
                        }
                    });
                }
            });
        if let Some(request) = choice {
            if request["op"] == "start" && (self.locked() || self.threads.inspecting()) {
                self.accounts.message = tr("Finish this turn before switching.").into();
            } else {
                self.settings(request);
            }
        }
    }
}

fn visible_providers(info: &Value, filter: u8, query: &str) -> Vec<Provider> {
    providers(info)
        .into_iter()
        .filter(|p| {
            let plan = p.id == "chatgpt" || plan_info(info, &p.id).is_some();
            let connected = connected(info, &p.id);
            (filter != 1 || plan)
                && (filter != 2 || connected)
                && format!("{} {}", p.id, p.label)
                    .to_lowercase()
                    .contains(query)
        })
        .collect()
}

fn provider_row(
    ui: &mut Ui,
    t: Theme,
    accounts: &mut Accounts,
    p: &Provider,
    edges: (bool, bool),
) -> Option<Value> {
    let id = p.id.as_str();
    // Account mutations require the opaque ID of the chosen profile. Keep the
    // old key shortcuts only for providers without a list of profiles.
    let unprofiled = profiles(&accounts.info, id).is_empty();
    let saved = id != "zai"
        && unprofiled
        && custom::definition(&accounts.info, id).is_none()
        && has(&accounts.info, "saved", id);
    let shortcuts = unprofiled && (!p.key || has(&accounts.info, "keys", id));
    enum Secondary {
        Key,
        Model,
        Forget,
    }
    let actions = [
        (
            p.key && shortcuts,
            Secondary::Key,
            ic::KEY,
            tr("Change key"),
        ),
        (
            p.manual && shortcuts,
            Secondary::Model,
            ic::PENCIL,
            tr("Enter a model ID"),
        ),
        (saved, Secondary::Forget, ic::TRASH, tr("Forget saved key")),
    ];
    let count = actions.iter().filter(|(show, ..)| *show).count();
    let ctx = ui.ctx().clone();
    let edit = |accounts: &mut Accounts, entry| {
        accounts.provider = p.id.clone();
        accounts.entry = Some(entry);
        ctx.data_mut(|d| d.insert_temp(Id::new("account-entry-focus"), true));
    };
    let detail = accounts::provider_detail(p, &accounts.info);
    let item = preferences::Item {
        title: &p.label,
        detail: &detail,
        selected: None,
    };
    let response = item.show(ui, t, (edges.0, edges.1 && count == 0), |ui, center, _| {
        models::mark(ui, t, id, center);
    });
    if response.clicked() {
        accounts.provider = p.id.clone();
        accounts.message.clear();
        match id {
            "compatible" if accounts.info["can_import"] != true => {
                return Some(json!({"op":"connect","provider":id}))
            }
            "zai" => {
                // A discontinued provider can only be removed.
                accounts.entry = Some(Entry::Confirm {
                    op: "forget_key",
                    account_id: None,
                    label: p.label.clone(),
                });
            }
            // Refresh first: another client or auto-switch may have changed
            // the active profile while this list was open.
            _ => return Some(json!({"op":"status"})),
        }
    }
    if count > 0 {
        // Keep secondary actions outside the navigation hit target. A narrow
        // dialog still leaves the entire provider name and key source legible.
        Frame::NONE
            .fill(t.base)
            .corner_radius(design::shape::list(false, edges.1, 0., 0.))
            .inner_margin(4)
            .show(ui, |ui| {
                ui.set_width(ui.available_width());
                ui.horizontal(|ui| {
                    ui.spacing_mut().item_spacing.x = design::shape::GAP;
                    let width = (ui.available_width() - design::shape::GAP * (count - 1) as f32)
                        / count as f32;
                    for (_, action, glyph, name) in actions.into_iter().filter(|(show, ..)| *show) {
                        let label = format!("{name} · {}", p.label);
                        let size = vec2(width, 40.);
                        let w = ui
                            .painter()
                            .layout_no_wrap(name.into(), FontId::proportional(15.), t.text)
                            .size()
                            .x;
                        let response = if w + 44. <= width {
                            control(ui, t, glyph, name, Kind::Plain, size).on_hover_text(label)
                        } else {
                            design::icon_button(ui, t, glyph, &label, Kind::Plain, size)
                        };
                        if response.clicked() {
                            match action {
                                Secondary::Key => edit(accounts, Entry::Key(String::new())),
                                Secondary::Model => edit(accounts, Entry::Model(String::new())),
                                Secondary::Forget => {
                                    accounts.provider = p.id.clone();
                                    accounts.entry = Some(Entry::Confirm {
                                        op: "forget_key",
                                        account_id: None,
                                        label: p.label.clone(),
                                    });
                                }
                            }
                        }
                    }
                });
            });
    }
    None
}

fn plan_info<'a>(info: &'a Value, id: &str) -> Option<&'a Value> {
    info["presets"]
        .as_array()?
        .iter()
        .find(|p| p["id"] == id && p["plan"] == true)
}
pub(super) fn has(info: &Value, field: &str, id: &str) -> bool {
    info[field]
        .as_array()
        .is_some_and(|items| items.iter().any(|v| v == id))
}
fn profiles<'a>(info: &'a Value, provider: &str) -> &'a [Value] {
    info["profiles"][provider]["accounts"]
        .as_array()
        .map_or(&[], Vec::as_slice)
}
fn connected(info: &Value, provider: &str) -> bool {
    let rows = profiles(info, provider);
    if !rows.is_empty() {
        return rows.iter().any(|a| a["connected"] == true);
    }
    // Externally supplied API keys do not require a saved profile.
    match provider {
        "chatgpt" => info["connected"] == true,
        "openrouter" => info["router"] == true,
        "compatible" => info["can_import"] == true,
        id if custom::definition(info, id).is_some_and(|p| p["anonymous"] == true) => true,
        _ => has(info, "keys", provider),
    }
}
pub(super) fn can_choose_models(info: &Value, provider: &str) -> bool {
    let rows = profiles(info, provider);
    if rows.is_empty() {
        return connected(info, provider);
    }
    rows.iter()
        .any(|a| a["active"] == true && a["connected"] == true && a["exhausted"] != true)
}
pub(super) struct Provider {
    pub id: String,
    pub label: String,
    detail: String,
    key: bool,
    manual: bool,
}
pub(super) fn providers(info: &Value) -> Vec<Provider> {
    let mut list = Vec::new();
    let mut add = |id: &str, label: &str, detail: &str, key, manual| {
        list.push(Provider {
            id: id.into(),
            label: label.into(),
            detail: detail.into(),
            key,
            manual,
        });
    };
    add(
        "chatgpt",
        tr("ChatGPT plan"),
        tr("Sign in with an eligible ChatGPT plan"),
        false,
        false,
    );
    add(
        "openrouter",
        "OpenRouter",
        tr("Authorize a key with your OpenRouter credits"),
        false,
        false,
    );
    add(
        "openai",
        tr("OpenAI API"),
        tr("Separate API billing"),
        true,
        false,
    );
    add(
        "anthropic",
        tr("Anthropic API"),
        tr("Separate API billing"),
        true,
        false,
    );
    add("google", tr("Gemini API"), tr("Text only"), true, false);
    if has(info, "saved", "zai") {
        add(
            "zai",
            "Z.ai Coding Plan",
            tr("Unsupported here. Remove saved access."),
            false,
            false,
        );
    }
    if info["custom_providers"] != true
        || info["can_import"] == true
        || info["default_available"] == true
    {
        add(
            "compatible",
            tr("Compatible API"),
            tr("Configured Chat Completions server"),
            false,
            true,
        );
    }
    for p in info["presets"].as_array().into_iter().flatten() {
        if let (Some(id), Some(label), Some(origin)) =
            (p["id"].as_str(), p["label"].as_str(), p["origin"].as_str())
        {
            add(
                id,
                label,
                if p["plan"] == true {
                    tr("Coding subscription key")
                } else {
                    origin
                },
                true,
                true,
            );
        }
    }
    list
}
#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn provider_actions_are_based_on_the_daemon_snapshot() {
        let rows = providers(
            &json!({"connected":true,"registration":true,"router":true,"router_saved":true,
                "saved":["go"],"presets":[{"id":"go","label":"OpenCode Go","origin":"fixture"}]}),
        );
        assert_eq!(rows.iter().filter(|p| p.id == "chatgpt").count(), 1);
        assert_eq!(rows.iter().filter(|p| p.id == "openrouter").count(), 1);
        assert!(!rows
            .iter()
            .any(|p| matches!(p.id.as_str(), "usage" | "logout" | "forget_router")));
        assert!(rows.iter().any(|p| p.id == "go" && p.manual && p.key));
        assert!(!rows.iter().any(|p| p.id == "chatgpt" && p.key));
    }

    #[test]
    fn account_filters_retain_only_available_actions_and_search_provider_ids() {
        let info = json!({"connected":false,"keys":["openai","work"],"saved":["work"],
            "presets":[{"id":"work","label":"A coding plan","origin":"fixture","plan":true}]});
        let ids = |filter, query: &str| {
            visible_providers(&info, filter, query)
                .into_iter()
                .map(|p| p.id)
                .collect::<Vec<_>>()
        };
        assert_eq!(ids(1, ""), ["chatgpt", "work"]);
        assert_eq!(ids(2, ""), ["openai", "work"]);
        assert_eq!(ids(2, "work"), ["work"]);
        assert!(ids(1, "openai").is_empty());
        assert!(ids(0, "logout").is_empty());
    }

    #[test]
    fn a_saved_provider_keeps_three_secondary_actions_off_the_main_click_target() {
        let ctx = Context::default();
        design::fonts(&ctx);
        let t = Theme::new(Color32::BLUE, false, false);
        t.apply(&ctx);
        let mut accounts = Accounts {
            info: json!({"keys":["work"], "saved":["work"],
                "presets":[{"id":"work","label":"Un fournisseur de modèles","origin":"https://example.test/api"}]}),
            ..Default::default()
        };
        let provider = visible_providers(&accounts.info, 2, "work").pop().unwrap();
        let mut point = Pos2::ZERO;
        for click in [false, true] {
            let mut input = RawInput::default();
            if click {
                input.events.push(Event::PointerMoved(point));
                for pressed in [true, false] {
                    input.events.push(Event::PointerButton {
                        pos: point,
                        button: PointerButton::Primary,
                        pressed,
                        modifiers: Modifiers::NONE,
                    });
                }
            }
            let output = ctx.run(input, |ctx| {
                CentralPanel::default().show(ctx, |ui| {
                    let mut body = ui.new_child(
                        UiBuilder::new()
                            .max_rect(Rect::from_min_size(ui.max_rect().min, vec2(344., 260.))),
                    );
                    let ui = &mut body;
                    let op = provider_row(ui, t, &mut accounts, &provider, (true, true));
                    assert!(op.is_none());
                    assert!(ui.min_rect().width() <= 344.5, "{:?}", ui.min_rect());
                });
            });
            let center = |icon: &str| {
                output
                    .shapes
                    .iter()
                    .find_map(|s| match &s.shape {
                        Shape::Text(txt) if txt.galley.job.text == icon => {
                            Some(txt.pos + txt.galley.size() * 0.5)
                        }
                        _ => None,
                    })
                    .expect("visible account action")
            };
            point = center(ic::KEY);
            assert!(point.x + 40. < center(ic::PENCIL).x);
            assert!(center(ic::PENCIL).x + 40. < center(ic::TRASH).x);
        }
        assert_eq!(accounts.provider, "work");
        assert!(matches!(accounts.entry, Some(Entry::Key(_))));
    }
}

#[cfg(test)]
mod motion_tests {
    use super::*;

    #[test]
    fn page_body_follows_depth_without_changing_parent_bounds() {
        let ctx = Context::default();
        let frame = |time, depth, enabled| {
            let mut motion = PageMotion::STILL;
            let _ = ctx.run(
                RawInput {
                    time: Some(time),
                    ..Default::default()
                },
                |ctx| {
                    motion = transition(ctx, Id::new(depth), depth, enabled);
                    CentralPanel::default().show(ctx, |ui| {
                        let mut area = ui.new_child(UiBuilder::new());
                        let left = area.max_rect().left();
                        motion.body(&mut area, |body| {
                            let (rect, hit) =
                                body.allocate_exact_size(vec2(120., 40.), Sense::click());
                            assert_eq!(rect, hit.rect);
                            assert!((rect.left() - left - motion.shift).abs() < 0.1);
                        });
                        assert!((area.min_rect().width() - 120.).abs() < 0.1);
                    });
                },
            );
            motion
        };
        assert_eq!(frame(0., 0, true), PageMotion::STILL);
        assert_eq!(frame(1., 1, true).shift, 20.);
        assert!((1.0..18.0).contains(&frame(1.1, 1, true).shift));
        assert_eq!(frame(1.4, 1, true), PageMotion::STILL);
        assert_eq!(frame(2., 0, true).shift, -20.);
        assert_eq!(frame(2.01, 1, true), PageMotion::STILL);
        assert_eq!(frame(3., 0, false), PageMotion::STILL);
    }

    #[test]
    fn page_fade_is_brief_and_stops_on_back_or_reduced_motion() {
        let ctx = Context::default();
        let frame = |time, page, enabled| {
            let mut alpha = 0.;
            let input = egui::RawInput {
                time: Some(time),
                ..Default::default()
            };
            let _ = ctx.run(input, |ctx| {
                alpha = transition(ctx, Id::new(page), 0, enabled).alpha
            });
            alpha
        };
        assert_eq!(frame(0., "settings", true), 1.);
        assert_eq!(frame(1., "display", true), 0.75);
        assert!((0.93..0.95).contains(&frame(1.07, "display", true)));
        assert_eq!(frame(1.15, "display", true), 1.);
        assert_eq!(frame(2., "settings", true), 0.75);
        assert_eq!(frame(2.04, "display", true), 1.);
        assert_eq!(frame(3., "settings", false), 1.);
        assert_eq!(frame(3.01, "settings", true), 1.);
    }
}
