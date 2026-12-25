use super::*;
use design::{control, icon_button, icons as ic, shape, type_scale, Interaction, Kind};
use workspace::area;

impl Desktop {
    /// Small extended FAB and compact counterpart are one action. The icon,
    /// label and interaction layer share a single hit target and accessible name.
    fn compose_button(&mut self, ui: &mut Ui, compact: bool) {
        let t = self.theme;
        let label = tr("New conversation");
        let text = type_scale::title_medium();
        let size = ui
            .painter()
            .layout_no_wrap(label.into(), text.clone(), t.text)
            .size()
            .x;
        let width = if compact {
            56.
        } else {
            (size + 72.).min(ui.available_width())
        };
        let in_scope_new = (self.conversation.busy() || self.library.has_running())
            && self.can_switch_in_scope()
            && self.project.is_some();
        let on = (self.can_navigate() || in_scope_new)
            && (!self.session.is_empty()
                || !self.draft.is_empty()
                || !self.attachments.is_empty()
                || self.explicit_project().is_some());
        let (r, response) = ui.allocate_exact_size(vec2(width, 56.), Sense::click());
        response.widget_info(|| WidgetInfo::labeled(WidgetType::Button, on, label));
        let p = ui.painter();
        let state = Interaction::sample(&response, t);
        let radius = CornerRadius::same((16. + state.press * 12.).round() as u8);
        let fill = if on { t.primary_container } else { t.container };
        let ink = if on { t.on_primary_container } else { t.muted };
        p.rect_filled(r, radius, fill);
        state.paint(p, r, radius, ink, ink);
        p.text(
            r.left_center() + vec2(28., 0.),
            Align2::CENTER_CENTER,
            ic::NOTE_PENCIL,
            design::symbol(24.),
            ink,
        );
        if !compact {
            let tx = design::elide(p, label, text.clone(), width - 64.);
            p.text(
                r.left_center() + vec2(51., 0.),
                Align2::LEFT_CENTER,
                tx,
                text,
                ink,
            );
        }
        let tip = format!("{}   {}", label, self.prefs.keys.label(keys::Action::New));
        if response.on_hover_text(tip).clicked() && on {
            if (self.conversation.busy() || self.library.has_running())
                && self.can_switch_in_scope()
                && self.project.is_some()
            {
                self.fresh_preserving_running();
            } else {
                self.new_conversation(ui.ctx());
            }
        }
    }

    pub(crate) fn search_button(&mut self, ui: &mut Ui, size: Vec2) {
        let t = self.theme;
        let (r, response) = ui.allocate_exact_size(size, Sense::click());
        let label = tr("Search conversations");
        response.widget_info(|| WidgetInfo::labeled(WidgetType::Button, response.enabled(), label));
        let p = ui.painter();
        let state = Interaction::sample(&response, t);
        let radius = shape::full(r.height());
        p.rect_filled(r, radius, t.raised);
        state.paint(p, r, radius.into(), t.text, t.primary);
        p.text(
            r.left_center() + vec2(27., 0.),
            Align2::CENTER_CENTER,
            ic::SEARCH,
            design::symbol(24.),
            t.muted,
        );
        let hint = self.prefs.keys.label(keys::Action::History);
        let hint_width = p
            .layout_no_wrap(hint.clone(), type_scale::label_medium(), t.muted)
            .size()
            .x;
        let room = r.width() - 64. - hint_width;
        let title = if p
            .layout_no_wrap(label.into(), type_scale::body_medium(), t.muted)
            .size()
            .x
            + 10.
            > room
        {
            tr("Search")
        } else {
            label
        };
        p.text(
            r.left_center() + vec2(50., 0.),
            Align2::LEFT_CENTER,
            title,
            type_scale::body_medium(),
            t.muted,
        );
        p.text(
            r.right_center() - vec2(16., 0.),
            Align2::RIGHT_CENTER,
            hint,
            type_scale::label_medium(),
            t.muted,
        );
        if response.on_hover_cursor(CursorIcon::PointingHand).clicked() {
            self.open_library();
        }
    }

    /// Inline M3E search pill for live filtering of loaded sidebar conversations.
    fn sidebar_search(&mut self, ui: &mut Ui) {
        let t = self.theme;
        let id = ui.id().with("sidebar-search");
        let focused = ui.memory(|m| m.has_focus(id));
        let width = (ui.available_width() - 4.).max(60.);
        let (r, _) = ui.allocate_exact_size(vec2(width, 44.), Sense::hover());
        let radius = shape::full(r.height());
        let p = ui.painter();
        p.rect_filled(r, radius, t.high);
        if focused {
            p.rect_stroke(r, radius, Stroke::new(2_f32, t.primary), StrokeKind::Inside);
        }
        p.text(
            r.left_center() + vec2(22., 0.),
            Align2::CENTER_CENTER,
            ic::SEARCH,
            design::symbol(20.),
            if focused { t.primary } else { t.muted },
        );
        let empty = self.library.sidebar_query.is_empty();
        let text_right = if empty {
            let hint_key = self.prefs.keys.label(keys::Action::History);
            let key_font = type_scale::label_medium();
            let key_width = p
                .layout_no_wrap(hint_key.clone(), key_font.clone(), t.muted)
                .size()
                .x;
            let badge_w = key_width + 14.;
            let badge = Rect::from_center_size(
                pos2(r.right() - 10. - badge_w * 0.5, r.center().y),
                vec2(badge_w, 24.),
            );
            if badge.left() > r.left() + 80. {
                p.rect(
                    badge,
                    CornerRadius::same(shape::SMALL),
                    t.container,
                    Stroke::new(1_f32, t.outline.gamma_multiply(0.45)),
                    StrokeKind::Inside,
                );
                p.text(
                    badge.center(),
                    Align2::CENTER_CENTER,
                    hint_key,
                    key_font,
                    t.muted,
                );
                badge.left() - 8.
            } else {
                r.right() - 12.
            }
        } else {
            r.right() - 42.
        };
        let name = tr("Search conversations");
        let text = Rect::from_min_max(
            pos2(r.left() + 40., r.top() + 4.),
            pos2(text_right.max(r.left() + 48.), r.bottom() - 4.),
        );
        let font = type_scale::body_medium();
        let hint =
            if p.layout_no_wrap(name.into(), font.clone(), t.text).size().x + 4. > text.width() {
                tr("Search")
            } else {
                name
            };
        let mut edit = ui.new_child(
            UiBuilder::new()
                .max_rect(text)
                .layout(Layout::left_to_right(Align::Center)),
        );
        let response = edit.add(
            TextEdit::singleline(&mut self.library.sidebar_query)
                .id(id)
                .hint_text(RichText::new(hint).font(font.clone()).color(t.muted))
                .frame(false)
                .char_limit(128)
                .font(font)
                .desired_width(text.width())
                .margin(0),
        );
        ui.ctx().accesskit_node_builder(id, |node| {
            node.set_role(accesskit::Role::SearchInput);
            node.set_label(name);
        });
        if response.lost_focus()
            && ui.is_enabled()
            && self.panel.is_none()
            && !design::motion::is_any_menu_open(ui.ctx())
            && ui.input_mut(|i| i.consume_key(Modifiers::NONE, Key::Escape))
        {
            self.library.sidebar_query.clear();
            design::motion::request_repaint_if_visible(ui.ctx(), None);
        }
        if response.changed() {
            design::motion::request_repaint_if_visible(ui.ctx(), None);
        }
        let mut clear_hovered = false;
        if !empty {
            let action = Rect::from_center_size(r.right_center() - vec2(22., 0.), Vec2::splat(36.));
            let mut end = ui.new_child(UiBuilder::new().max_rect(action));
            let clear = icon_button(
                &mut end,
                t,
                ic::X,
                tr("Clear search"),
                Kind::Plain,
                Vec2::splat(36.),
            );
            clear_hovered = clear.hovered();
            if clear.clicked() {
                self.library.sidebar_query.clear();
                response.request_focus();
                ui.ctx().request_repaint();
            }
        }
        if ui.is_enabled()
            && !clear_hovered
            && ui.rect_contains_pointer(r)
            && ui.input(|i| i.pointer.primary_clicked())
        {
            response.request_focus();
        }
    }

    pub(crate) fn sidebar(&mut self, ui: &mut Ui) {
        let t = self.theme;
        let outer = ui.max_rect();
        self.compose_button(ui, false);
        ui.add_space(10.);
        self.sidebar_search(ui);
        ui.add_space(8.);
        let top = ui.cursor().min.y;
        let bottom = outer.bottom();
        let list = Rect::from_min_max(
            pos2(outer.left(), top),
            pos2(outer.right(), (bottom - 60.).max(top)),
        );
        area(ui, "recent", list, |ui| self.rows(ui, false, list.height()));
        area(
            ui,
            "preferences",
            Rect::from_min_max(pos2(outer.left(), bottom - 48.), outer.max),
            |ui| {
                if control(
                    ui,
                    t,
                    ic::GEAR,
                    tr("Settings"),
                    Kind::Plain,
                    vec2(ui.available_width(), 48.),
                )
                .on_hover_text(self.prefs.keys.label(keys::Action::Settings))
                .clicked()
                {
                    self.panel = Some(Panel::Settings);
                }
            },
        );
    }

    pub(crate) fn navigation_rail(&mut self, ui: &mut Ui) {
        let t = self.theme;
        let bounds = ui.max_rect();
        self.compose_button(ui, true);
        ui.add_space(10.);
        if icon_button(
            ui,
            t,
            ic::SEARCH,
            tr("Search conversations"),
            Kind::Plain,
            vec2(56., 48.),
        )
        .clicked()
        {
            self.open_library();
        }
        let r = Rect::from_min_size(pos2(bounds.left(), bounds.bottom() - 48.), vec2(56., 48.));
        area(ui, "settings", r, |ui| {
            if icon_button(ui, t, ic::GEAR, tr("Settings"), Kind::Plain, r.size()).clicked() {
                self.panel = Some(Panel::Settings);
            }
        });
    }
}
