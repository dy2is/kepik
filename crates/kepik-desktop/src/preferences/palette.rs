//! Previews use the same resolved roles as the application, including local
//! contrast corrections. The current choice only changes the selection mark.
use super::*;
use std::sync::Arc;

#[cfg(test)]
mod tests;

impl ColorStyle {
    const ALL: [Self; 10] = [
        Self::Expressive,
        Self::Tonal,
        Self::Vibrant,
        Self::Neutral,
        Self::Rainbow,
        Self::FruitSalad,
        Self::Fidelity,
        Self::Content,
        Self::Monochrome,
        Self::Cmf,
    ];

    fn variant(self) -> Variant {
        match self {
            Self::Expressive => Variant::Expressive,
            Self::Tonal => Variant::TonalSpot,
            Self::Vibrant => Variant::Vibrant,
            Self::Neutral => Variant::Neutral,
            Self::Monochrome => Variant::Monochrome,
            Self::Fidelity => Variant::Fidelity,
            Self::Content => Variant::Content,
            Self::Rainbow => Variant::Rainbow,
            Self::FruitSalad => Variant::FruitSalad,
            Self::Cmf => Variant::Cmf,
        }
    }

    fn title(self) -> &'static str {
        tr(match self {
            Self::Expressive => "Expressive",
            Self::Tonal => "Tonal Spot",
            Self::Vibrant => "Vibrant",
            Self::Neutral => "Neutral",
            Self::Monochrome => "Monochrome",
            Self::Fidelity => "Fidelity",
            Self::Content => "Content",
            Self::Rainbow => "Rainbow",
            Self::FruitSalad => "Fruit Salad",
            Self::Cmf => "CMF",
        })
    }

    fn detail(self) -> &'static str {
        tr(match self {
            Self::Expressive => "Contrasting accents on tinted surfaces.",
            Self::Tonal => "Soft accents with a subtle tint on surfaces.",
            Self::Vibrant => "A vivid primary color with contrasting accents.",
            Self::Neutral => "Subdued colors with a trace of the original hue.",
            Self::Monochrome => "Grayscale controls and surfaces. Errors keep their own color.",
            Self::Fidelity => "Pairs the original color with a complementary hue.",
            Self::Content => "Pairs the original color with a neighboring hue.",
            Self::Rainbow => "Colorful accents on gray surfaces.",
            Self::FruitSalad => {
                "Shifts the first two accents by 50° and keeps the original hue for the third."
            }
            Self::Cmf => "The third accent uses a second color or a softer version of the first.",
        })
    }
}

#[derive(Clone, Copy, PartialEq, Eq)]
pub(super) struct Palette {
    first: Color32,
    second: Option<Color32>,
    dark: bool,
    contrast: Contrast,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
struct Sample {
    primary: Color32,
    on_primary: Color32,
    secondary: Color32,
    tertiary: Color32,
}

impl From<Theme> for Sample {
    fn from(t: Theme) -> Self {
        Self {
            primary: t.primary,
            on_primary: t.on_primary,
            secondary: t.secondary,
            tertiary: t.tertiary,
        }
    }
}

type Samples = Arc<[Sample; ColorStyle::ALL.len()]>;

impl Palette {
    pub(super) fn theme(self, style: ColorStyle, motion: bool) -> Theme {
        Theme::with_sources(
            self.first,
            self.second,
            self.dark,
            motion,
            style.variant(),
            self.contrast.level(),
        )
    }

    fn samples(self, ctx: &Context) -> Samples {
        // Bound memory to one palette, even after many system accent changes.
        // Keep the expensive HCT work outside the egui data lock.
        let id = Id::new("appearance-color-samples");
        if let Some((_, samples)) = ctx
            .data(|d| d.get_temp::<(Palette, Samples)>(id))
            .filter(|(key, _)| *key == self)
        {
            return samples;
        }
        let samples = Arc::new(ColorStyle::ALL.map(|style| Sample::from(self.theme(style, false))));
        ctx.data_mut(|d| d.insert_temp(id, (self, samples.clone())));
        samples
    }
}

impl Preferences {
    pub(super) fn palette(&self, seed: Color32, system_dark: bool) -> Palette {
        Palette {
            first: self.accent.seed(seed),
            second: self.cmf_accent.map(|a| a.seed(seed)),
            dark: self.dark.unwrap_or(system_dark),
            contrast: self.contrast,
        }
    }

    pub(super) fn color_picker(
        &mut self,
        ui: &mut Ui,
        t: Theme,
        system: Color32,
        system_dark: bool,
    ) {
        let samples = self.palette(system, system_dark).samples(ui.ctx());
        ui.label(RichText::new(tr("Color style")).font(type_scale::title_small()));
        ui.push_id("color-style", |ui| {
            picker(ui, t, &samples, &mut self.color_style);
        });
        subtitle(ui, t, self.color_style.detail());
        if self.color_style == ColorStyle::Cmf {
            ui.push_id("cmf-source", |ui| {
                let mut enabled = self.cmf_accent.is_some();
                if toggle(ui, t, &mut enabled, tr("Use a second accent")) {
                    // Enabling the option should immediately change the preview.
                    self.cmf_accent = enabled.then_some(
                        if self.accent.seed(system) == Accent::Lagoon.seed(system) {
                            Accent::Rose
                        } else {
                            Accent::Lagoon
                        },
                    );
                }
                if let Some(second) = &mut self.cmf_accent {
                    accent_picker(ui, t, system, second, tr("Second accent"));
                }
            });
        }
    }
}

fn picker(ui: &mut Ui, t: Theme, samples: &Samples, selected: &mut ColorStyle) {
    let columns = if ui.available_width() >= 284. { 2 } else { 1 };
    let width = (ui.available_width() - shape::GAP * (columns - 1) as f32) / columns as f32;
    let font = type_scale::label_large();
    let labels = ColorStyle::ALL.map(|style| {
        ui.painter().layout(
            style.title().into(),
            font.clone(),
            Color32::PLACEHOLDER,
            (width - 61.).max(1.),
        )
    });
    ui.spacing_mut().item_spacing = Vec2::splat(shape::GAP);
    let mut cells = Vec::with_capacity(labels.len());
    for row in labels.chunks(columns) {
        let height = row.iter().map(|g| g.size().y + 14.).fold(48_f32, f32::max);
        ui.horizontal(|ui| {
            for _ in row {
                cells.push(ui.allocate_exact_size(vec2(width, height), Sense::click()));
            }
        });
    }
    if let Some(i) = controls::choice(ui, &cells, columns) {
        *selected = ColorStyle::ALL[i];
    }
    for (i, (rect, response)) in cells.into_iter().enumerate() {
        let style = ColorStyle::ALL[i];
        let checked = *selected == style;
        response.widget_info(|| {
            WidgetInfo::selected(
                WidgetType::RadioButton,
                response.enabled(),
                checked,
                style.title(),
            )
        });
        ui.ctx()
            .accesskit_node_builder(response.id, |node| node.set_description(style.detail()));
        if ui.is_rect_visible(rect) {
            let state = Interaction::sample(&response, t);
            let emphasis =
                Spring::FastEffects.sample(ui.ctx(), response.id.with("chosen"), checked, t.motion);
            let radius = shape::list(
                i < columns,
                i + columns >= labels.len(),
                state.hover,
                state.press.max(emphasis),
            );
            let (fill, ink, focus) = if checked {
                (t.accent, t.on_accent, t.on_accent)
            } else {
                (t.raised, t.text, t.primary)
            };
            let p = ui.painter();
            p.rect_filled(rect, radius, fill);
            state.paint(p, rect, radius, ink, focus);
            draw_sample(p, rect.left_center() + vec2(10., 0.), samples[i], checked);
            p.galley(
                rect.left_center() + vec2(51., -labels[i].size().y * 0.5),
                labels[i].clone(),
                ink,
            );
        }
        response
            .on_hover_cursor(CursorIcon::PointingHand)
            .on_hover_text(style.detail());
    }
}

fn draw_sample(p: &Painter, start: Pos2, colors: Sample, checked: bool) {
    let primary = Rect::from_center_size(start + vec2(10., 0.), vec2(20., 28.));
    p.rect_filled(primary, shape::SMALL, colors.primary);
    for (y, fill) in [(-7.5, colors.secondary), (7.5, colors.tertiary)] {
        let tile = Rect::from_center_size(start + vec2(28., y), vec2(12., 13.));
        p.rect_filled(tile, shape::XS, fill);
    }
    if checked {
        p.text(
            primary.center(),
            Align2::CENTER_CENTER,
            ic::CHECK,
            design::symbol(18.),
            colors.on_primary,
        );
    }
}
