//! Shared list and search behavior for nested settings pages and the picker.
use super::*;

/// Arrow keys move and select within a radio group. Tab and Escape retain
/// their normal page behavior, including when a group wraps to two lines.
pub(super) fn choice(ui: &Ui, cells: &[(Rect, Response)], columns: usize) -> Option<usize> {
    if let Some(index) = cells.iter().position(|(_, r)| r.clicked()) {
        return Some(index);
    }
    let current = cells
        .iter()
        .position(|(_, r)| r.enabled() && r.has_focus())?;
    let focused = &cells[current].1;
    if focused.gained_focus() {
        focused.scroll_to_me(None);
    }
    ui.memory_mut(|m| {
        m.set_focus_lock_filter(
            focused.id,
            EventFilter {
                horizontal_arrows: true,
                vertical_arrows: true,
                ..Default::default()
            },
        )
    });
    let n = cells.len();
    let stride = if columns == n { 1 } else { columns };
    let step = ui.input_mut(|input| {
        [
            (Key::ArrowRight, 1),
            (Key::ArrowLeft, n - 1),
            (Key::ArrowDown, stride),
            (Key::ArrowUp, n - stride),
        ]
        .into_iter()
        .find_map(|(key, step)| input.consume_key(Modifiers::NONE, key).then_some(step))
    })?;
    let next = (current + step) % n;
    cells[next].1.request_focus();
    cells[next].1.scroll_to_me(None);
    Some(next)
}

pub(crate) fn search(ui: &mut Ui, t: Theme, query: &mut String, hint: &str) -> Response {
    let width = ui.available_width();
    let field = Frame::NONE
        .fill(t.raised)
        .corner_radius(shape::full(56.))
        .inner_margin(Margin::symmetric(8, 4))
        .show(ui, |ui| {
            ui.set_width((width - 16.).max(1.));
            ui.horizontal(|ui| {
                ui.spacing_mut().item_spacing.x = 0.;
                let (leading, _) = ui.allocate_exact_size(vec2(40., 48.), Sense::hover());
                ui.painter().text(
                    leading.center(),
                    Align2::CENTER_CENTER,
                    ic::SEARCH,
                    design::symbol(24.),
                    t.muted,
                );
                let text_width = (ui.available_width() - 48.).max(1.);
                let mut field = ui.add(
                    TextEdit::singleline(query)
                        .frame(false)
                        .font(type_scale::body_large())
                        .margin(0)
                        .vertical_align(Align::Center)
                        .min_size(vec2(text_width, 48.))
                        .desired_width(text_width)
                        .hint_text(RichText::new(hint).color(t.muted)),
                );
                if !query.is_empty()
                    && design::icon_button(
                        ui,
                        t,
                        ic::X,
                        tr("Clear search"),
                        Kind::Plain,
                        Vec2::splat(48.),
                    )
                    .clicked()
                {
                    query.clear();
                    field.mark_changed();
                    field.request_focus();
                }
                field
            })
            .inner
        });
    if field.inner.has_focus() {
        ui.painter().rect_stroke(
            field.response.rect.shrink(1.),
            shape::full(54.),
            Stroke::new(2.5_f32, t.primary),
            StrokeKind::Inside,
        );
    }
    field.inner
}

/// A checked row announces selection. Navigation rows expose their purpose
/// and a disclosure indicator. Both retain a stable leading and trailing slot.
pub(crate) struct Item<'a> {
    pub title: &'a str,
    pub detail: &'a str,
    pub selected: Option<bool>,
}

impl Item<'_> {
    pub fn show(
        &self,
        ui: &mut Ui,
        t: Theme,
        edges: (bool, bool),
        leading: impl FnOnce(&Ui, Pos2, bool),
    ) -> Response {
        let checked = self.selected == Some(true);
        let (surface, ink, muted) = if checked {
            (t.accent, t.on_accent, t.on_accent)
        } else {
            (t.container, t.text, t.muted)
        };
        let width = ui.available_width();
        let wrap = (width - 96.).max(1.);
        // Localized navigation rows may wrap. The model catalog can contain
        // thousands of entries, so only shape the text for its visible rows.
        let painter = ui.painter().clone();
        let layout = || {
            let line = |text: &str, font: FontId, color| {
                if self.selected.is_some() {
                    let text = design::elide(&painter, text, font.clone(), wrap);
                    painter.layout_no_wrap(text, font, color)
                } else {
                    painter.layout(text.into(), font, color, wrap)
                }
            };
            let title = line(self.title, type_scale::title_medium(), ink);
            let detail = (!self.detail.is_empty())
                .then(|| line(self.detail, type_scale::body_medium(), muted));
            let offset = title.size().y + 2.;
            let height = detail
                .as_ref()
                .map_or(title.size().y, |detail| offset + detail.size().y);
            (title, detail, offset, height)
        };
        let content = self.selected.is_none().then(layout);
        let minimum = if self.detail.is_empty() { 56. } else { 72. };
        let height = content
            .as_ref()
            .map_or(minimum, |(_, _, _, height)| (*height + 16.).max(minimum));
        let (rect, response) = ui.allocate_exact_size(vec2(width, height), Sense::click());
        response.widget_info(|| {
            let label = if self.detail.is_empty() {
                self.title.to_owned()
            } else {
                format!("{}, {}", self.title, self.detail)
            };
            if let Some(selected) = self.selected {
                WidgetInfo::selected(WidgetType::RadioButton, response.enabled(), selected, label)
            } else {
                WidgetInfo::labeled(WidgetType::Button, response.enabled(), label)
            }
        });
        if response.gained_focus() {
            response.scroll_to_me(None);
        }
        if ui.is_rect_visible(rect) {
            let (title, detail, offset, height) = content.unwrap_or_else(layout);
            let p = ui.painter();
            let state = Interaction::sample(&response, t);
            let radius = if checked {
                CornerRadius::same(shape::LARGE)
            } else {
                state.list_radius(edges.0, edges.1)
            };
            p.rect_filled(rect, radius, surface);
            state.paint(p, rect, radius, ink, if checked { ink } else { t.primary });
            leading(
                ui,
                rect.left_center() + vec2(28., 0.),
                checked || state.focused || state.press > 0.5,
            );
            let start = rect.left_center() + vec2(56., -height * 0.5);
            p.galley(start, title, ink);
            if let Some(detail) = detail {
                p.galley(start + vec2(0., offset), detail, muted);
            }
            if checked || self.selected.is_none() {
                p.text(
                    rect.right_center() - vec2(24., 0.),
                    Align2::CENTER_CENTER,
                    if checked { ic::CHECK } else { ic::CARET_RIGHT },
                    design::symbol(20.),
                    if checked { ink } else { muted },
                );
            }
        }
        response.on_hover_cursor(CursorIcon::PointingHand)
    }
}
