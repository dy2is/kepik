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
        let on = self.can_navigate()
            && (!self.session.is_empty()
                || !self.draft.is_empty()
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
            self.new_conversation(ui.ctx());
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

    pub(crate) fn sidebar(&mut self, ui: &mut Ui) {
        let t = self.theme;
        let outer = ui.max_rect();
        self.compose_button(ui, false);
        ui.add_space(10.);
        self.search_button(ui, vec2(ui.available_width() - 4., 56.));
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
