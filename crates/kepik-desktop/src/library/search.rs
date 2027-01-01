use super::*;
use design::{control, icons as ic, motion::Spring, shape, type_scale, Interaction, Kind};

fn chip(ui: &mut Ui, t: Theme, label: &str, selected: bool, menu: bool, width: f32) -> Response {
    let (r, response) = ui.allocate_exact_size(vec2(width, 48.), Sense::click());
    response.widget_info(|| {
        WidgetInfo::selected(
            WidgetType::SelectableLabel,
            response.enabled(),
            selected,
            label,
        )
    });
    let state = Interaction::sample(&response, t);
    let p = ui.painter();
    let height = 32.;
    let visual = Rect::from_center_size(r.center(), vec2(width, height));
    let radius = CornerRadius::same(shape::SMALL);
    let ink = if selected { t.on_accent } else { t.muted };
    if selected {
        p.rect_filled(visual, radius, t.accent);
    } else {
        p.rect_stroke(
            visual,
            radius,
            Stroke::new(1_f32, t.control_outline),
            StrokeKind::Inside,
        );
    }
    state.paint(
        p,
        visual,
        radius,
        ink,
        if selected { ink } else { t.primary },
    );
    let start = if selected { 31. } else { 12. };
    let end = if menu { 28. } else { 12. };
    if selected {
        p.text(
            r.left_center() + vec2(16., 0.),
            Align2::CENTER_CENTER,
            ic::CHECK,
            design::symbol(18.),
            ink,
        );
    }
    if menu {
        p.text(
            r.right_center() - vec2(15., 0.),
            Align2::CENTER_CENTER,
            ic::ARROW_DROP_DOWN,
            design::symbol(20.),
            ink,
        );
    }
    let font = type_scale::label_large();
    let visible = design::elide(p, label, font.clone(), (width - start - end).max(0.));
    p.text(
        r.left_center() + vec2(start, 0.),
        Align2::LEFT_CENTER,
        visible,
        font,
        ink,
    );
    response
}

impl Desktop {
    // Both Enter and the painted / announced selection use this cursor.
    // With no explicit cursor, start on the open conversation if visible.
    fn sync_cursor(&mut self) {
        if self.library.results.is_empty() {
            self.library.cursor = None;
        } else if self
            .library
            .cursor
            .is_none_or(|i| i >= self.library.results.len())
        {
            self.library.cursor = Some(
                self.library
                    .results
                    .iter()
                    .position(|row| row.id == self.session)
                    .unwrap_or(0),
            );
        }
    }

    pub(super) fn navigation_hint(&self) -> &'static str {
        if !self.online {
            tr("Disconnected")
        } else if self.can_switch_in_scope()
            && (self.conversation.busy() || self.library.has_running())
        {
            tr("Wait for replies to finish before changing folders.")
        } else if self.conversation.busy()
            || self.submitting.is_some()
            || self.library.has_running()
        {
            tr("Wait for the reply or stop it before switching conversations.")
        } else {
            tr("Waiting for Kepik…")
        }
    }

    fn search_field(&mut self, ui: &mut Ui) -> Option<usize> {
        let t = self.theme;
        let id = ui.id().with("conversation-query");
        let focused = ui.memory(|m| m.has_focus(id)) || self.library.focus;
        let len = self.library.results.len();
        let mut enter = None;
        if focused
            && len > 0
            && self.panel == Some(Panel::History)
            && !design::motion::is_any_menu_open(ui.ctx())
        {
            ui.input_mut(|input| {
                let cursor = &mut self.library.cursor;
                if input.consume_key(Modifiers::NONE, Key::ArrowDown) {
                    *cursor = Some(cursor.map_or(0, |i| (i + 1) % len));
                    self.library.inspected = None;
                    self.library.scroll_to_cursor = true;
                } else if input.consume_key(Modifiers::NONE, Key::ArrowUp) {
                    *cursor = Some(cursor.map_or(len - 1, |i| (i + len - 1) % len));
                    self.library.inspected = None;
                    self.library.scroll_to_cursor = true;
                } else if input.consume_key(Modifiers::NONE, Key::Enter) {
                    enter = *cursor;
                }
            });
        }
        let expand = Spring::FastSpatial.sample(ui.ctx(), id.with("focused"), focused, t.motion);
        let side = (12. * (1. - expand)).clamp(0., 12.);
        let (_, area) = ui.allocate_space(vec2(ui.available_width(), 56.));
        let r = area.shrink2(vec2(side, 0.));
        let radius = shape::full(r.height());
        ui.painter().rect_filled(r, radius, t.high);
        if focused {
            ui.painter()
                .rect_stroke(r, radius, Stroke::new(2_f32, t.primary), StrokeKind::Inside);
        }
        ui.painter().text(
            r.left_center() + vec2(28., 0.),
            Align2::CENTER_CENTER,
            ic::SEARCH,
            design::symbol(24.),
            t.muted,
        );
        let name = tr("Search conversations");
        let text = Rect::from_min_max(r.min + vec2(52., 6.), r.max - vec2(54., 6.));
        let mut edit = ui.new_child(
            UiBuilder::new()
                .max_rect(text)
                .layout(Layout::left_to_right(Align::Center)),
        );
        let query = &mut self.library.filter.query;
        let hint = if ui
            .painter()
            .layout_no_wrap(name.into(), type_scale::body_large(), t.text)
            .size()
            .x
            + 8.
            > text.width()
        {
            tr("Search")
        } else {
            name
        };
        let response = edit.add(
            TextEdit::singleline(query)
                .id(id)
                .hint_text(
                    RichText::new(hint)
                        .font(type_scale::body_large())
                        .color(t.muted),
                )
                .frame(false)
                .char_limit(128)
                .font(type_scale::body_large())
                .desired_width(text.width())
                .margin(0),
        );
        ui.ctx().accesskit_node_builder(id, |node| {
            node.set_role(accesskit::Role::SearchInput);
            node.set_label(name);
        });
        if std::mem::take(&mut self.library.focus) {
            response.request_focus();
        }
        let mut changed = response.changed();
        if !query.is_empty() {
            let action = Rect::from_center_size(r.right_center() - vec2(30., 0.), Vec2::splat(48.));
            let mut end = ui.new_child(UiBuilder::new().max_rect(action));
            if design::icon_button(
                &mut end,
                t,
                ic::X,
                tr("Clear search"),
                Kind::Plain,
                Vec2::splat(48.),
            )
            .clicked()
            {
                query.clear();
                response.request_focus();
                changed = true;
            }
        }
        if changed {
            self.library.changed(ui.input(|i| i.time));
            ui.ctx().request_repaint();
            enter = None;
        }
        enter
    }

    fn filters(&mut self, ui: &mut Ui) {
        let t = self.theme;
        let before = self.library.filter.clone();
        let width = ui.available_width();
        let mut scope = before.scope.clone();
        let mut archived = before.archived;
        let name = match &before.scope {
            Scope::All => tr("All conversations"),
            Scope::Chats => tr("Without a folder"),
            Scope::Project(path) => self
                .library
                .index
                .project_hint(path)
                .unwrap_or_else(|| scope::folder_name(path)),
        };
        let narrow = width < 430.;
        ui.horizontal(|ui| {
            ui.spacing_mut().item_spacing.x = 8.;
            let menu_width = (width - if narrow { 134. } else { 178. }).clamp(142., 248.);
            let compact = scope == Scope::All
                && ui
                    .painter()
                    .layout_no_wrap(name.into(), type_scale::label_large(), t.text)
                    .size()
                    .x
                    + 40.
                    > menu_width;
            let menu = chip(
                ui,
                t,
                if compact { tr("All chats") } else { name },
                scope != Scope::All,
                true,
                menu_width,
            );
            design::motion::menu_popup(ui, t, &menu, 264., |ui| {
                ScrollArea::vertical()
                    .animated(t.motion)
                    .max_height(280.)
                    .show(ui, |ui| {
                        let entries = [
                            (Scope::All, tr("All conversations"), ic::LIBRARY),
                            (Scope::Chats, tr("Without a folder"), ic::FOLDER_OFF),
                        ];
                        for (key, label, glyph) in entries {
                            if panels::action(
                                ui,
                                t,
                                if key == scope { ic::CHECK } else { glyph },
                                label,
                            ) {
                                scope = key;
                                ui.close();
                            }
                        }
                        for path in self.library.index.projects() {
                            let glyph = if matches!(&scope,Scope::Project(p) if p==path) {
                                ic::CHECK
                            } else {
                                ic::FOLDER
                            };
                            let label = self
                                .library
                                .index
                                .project_hint(path)
                                .unwrap_or_else(|| scope::folder_name(path));
                            if control(
                                ui,
                                t,
                                glyph,
                                label,
                                Kind::Plain,
                                vec2(ui.available_width(), 48.),
                            )
                            .on_hover_text(scope::display_path(path))
                            .clicked()
                            {
                                scope = Scope::Project(path.clone());
                                ui.close();
                            }
                        }
                    });
            });
            if chip(
                ui,
                t,
                tr("Archived"),
                archived,
                false,
                if archived { 120. } else { 100. },
            )
            .clicked()
            {
                archived = !archived;
            }
        });
        if before.scope != scope || before.archived != archived {
            self.library.filter.scope = scope;
            self.library.filter.archived = archived;
            self.library.inspected = None;
            self.library.cursor = None;
            self.library.scroll_to_cursor = true;
            self.library.update_results();
            self.library.focus = true;
        }
    }

    pub(super) fn empty_results(&self, ui: &mut Ui, h: f32) {
        let t = self.theme;
        if !self.online || self.library.incomplete() || !self.library.notice.is_empty() {
            // The status above the list already explains the problem.
            return;
        }
        let waiting = self.library.loading();
        if waiting
            && !self.library.filter.query.trim().is_empty()
            && self.can_navigate()
            && !self.library.has_running()
        {
            // The live status above the list already announces the search.
            return;
        }
        let (glyph, title) = if waiting {
            (ic::SEARCH, tr("Searching…"))
        } else if !self.library.filter.query.trim().is_empty() {
            (ic::NO_RESULTS, tr("No conversations match."))
        } else if self.library.filter.archived {
            (ic::ARCHIVE, tr("No archived conversations"))
        } else {
            (ic::CHAT, tr("No conversations yet"))
        };
        ui.vertical_centered(|ui| {
            ui.add_space(((h - 110.) * 0.34).max(4.));
            ui.label(
                RichText::new(glyph)
                    .font(design::symbol(32.))
                    .color(t.primary),
            );
            ui.add_space(6.);
            ui.label(RichText::new(title).font(type_scale::title_medium()));
            if !waiting && h > 130. && !self.library.filter.query.trim().is_empty() {
                ui.label(
                    RichText::new(tr("Try a word from a message or clear the filters."))
                        .font(type_scale::body_medium())
                        .color(t.muted),
                );
            }
        });
    }

    pub(crate) fn search_view(&mut self, ui: &mut Ui, height: f32) {
        self.sync_cursor();
        let mut selected = self.search_field(ui);
        self.filters(ui);
        self.sync_cursor();
        let t = self.theme;
        let count = self.library.results.len();
        let retry = self.can_retry_library();
        let info = if self.library.unavailable {
            tr("Could not save your changes on this device.").to_owned()
        } else if !self.library.notice.is_empty() {
            self.library.notice.clone()
        } else if retry {
            tr("Some conversations could not be loaded.").to_owned()
        } else if !self.can_navigate() || self.library.has_running() {
            self.navigation_hint().to_owned()
        } else if self.library.incomplete() {
            tr("Searching…").to_owned()
        } else if !self.library.filter.query.trim().is_empty() {
            if self.library.loading() {
                tr("Searching…").to_owned()
            } else {
                format!(
                    "{count} {}",
                    if count == 1 {
                        tr("result")
                    } else {
                        tr("results")
                    }
                )
            }
        } else {
            tr("Search titles and messages. Use quotes for an exact phrase.").into()
        };
        let error = self.library.unavailable || retry || !self.library.notice.is_empty();
        let hint = Label::new(
            RichText::new(&info)
                .font(type_scale::body_small())
                .color(if error { t.error } else { t.muted }),
        )
        .wrap();
        let hint = if retry {
            ui.horizontal(|ui| {
                let button = vec2(124., 40.);
                let width = (ui.available_width() - button.x - ui.spacing().item_spacing.x).max(1.);
                let status = ui.add_sized(vec2(width, button.y), hint);
                if control(
                    ui,
                    t,
                    ic::ARROW_CLOCKWISE,
                    tr("Try again"),
                    Kind::Tonal,
                    button,
                )
                .clicked()
                {
                    self.retry_library();
                    ui.ctx().request_repaint();
                }
                status
            })
            .inner
        } else {
            ui.add(hint)
        };
        ui.ctx().accesskit_node_builder(hint.id, |node| {
            node.set_role(accesskit::Role::Status);
            node.set_live(accesskit::Live::Polite);
            if let Some((i, row)) = self
                .library
                .cursor
                .and_then(|i| self.library.results.get(i).map(|row| (i, row)))
            {
                node.set_label(format!("{info} · {} / {count} · {}", i + 1, row.title));
            } else {
                node.set_label(info);
            }
        });
        let remaining = (ui.available_height() - 4.).min(height).max(80.);
        if let Some(row) = selected
            .take()
            .and_then(|i| self.library.results.get(i))
            .cloned()
        {
            self.select_result(ui.ctx(), &row);
        }
        self.rows(ui, true, remaining);
    }
}
