//! Local setup remains available independently of GitHub release checks.
mod poster;
#[cfg(test)]
mod tests;

use crate::{
    design::{
        bold, control, elide, icons as ic, motion::Spring, shape, symbol, toggle, type_scale,
        Interaction, Kind, Theme,
    },
    text::{self, tr},
    Action, Online, Stage, View,
};
use egui::*;
use kepik_updates::ReleaseChannel;

pub fn show(ctx: &Context, v: &mut View) -> Option<Action> {
    CentralPanel::default()
        .frame(Frame::NONE.fill(v.theme.surface))
        .show(ctx, |ui| {
            let outer = ui.max_rect();
            let art_width = (outer.width() - 500.).clamp(0., outer.width() * 0.44);
            let mut content = outer;
            if art_width >= 220. {
                let frame = Rect::from_min_size(outer.min, vec2(art_width, outer.height()));
                poster::paint(ui, frame, v.theme);
                content.min.x = frame.right();
                ui.painter().rect_filled(
                    content,
                    CornerRadius {
                        nw: shape::XXL,
                        sw: shape::XXL,
                        ne: 0,
                        se: 0,
                    },
                    v.theme.surface,
                );
            }
            let close = toolbar(ui, outer, v);
            let padding = (content.width() * 0.09).clamp(20., 48.);
            let width = (content.width() - 2. * padding).min(450.);
            let rect = Rect::from_center_size(
                content.center() + vec2(0., 24.),
                vec2(width, (content.height() - 56.).max(0.)),
            );
            let command = ui
                .scope_builder(UiBuilder::new().max_rect(rect), |ui| {
                    ScrollArea::vertical()
                        .auto_shrink([false, true])
                        .show(ui, |ui| {
                            let t = v.theme;
                            let action = body(ui, v, rect.height());
                            crate::design::notices(ui, t, text::fonts_and_icons(v.fr), false);
                            action
                        })
                        .inner
                })
                .inner;
            if close {
                Some(Action::Close)
            } else {
                command
            }
        })
        .inner
}

// All choices always reserve space for a check, including inactive ones.
fn group_width<const N: usize>(ui: &Ui, labels: [(&str, &str); N], pad: f32, min_seg: f32) -> f32 {
    let font = type_scale::emphasized(type_scale::label_large());
    let widest = labels
        .into_iter()
        .map(|(label, _)| {
            ui.painter()
                .layout_no_wrap(label.to_owned(), font.clone(), Color32::WHITE)
                .size()
                .x
        })
        .fold(0., f32::max);
    N as f32 * (widest.ceil() + pad).max(min_seg) + shape::GAP * (N.saturating_sub(1) as f32)
}

fn segments<const N: usize>(
    ui: &Ui,
    t: Theme,
    track: Rect,
    labels: [(&str, &str); N],
    selected: &mut usize,
) -> bool {
    let gaps = N.saturating_sub(1) as f32;
    let width = (track.width() - shape::GAP * gaps) / N as f32;
    let id = ui.id().with(labels[0].0);
    let buttons = std::array::from_fn::<_, N, _>(|i| {
        let start = track.min + vec2(i as f32 * (width + shape::GAP), 0.);
        let rect = Rect::from_min_size(start, vec2(width, track.height()));
        ui.interact(rect, id.with(i), Sense::click())
    });
    // Resolve the group before painting any choice or sending its state to AccessKit.
    let prior = *selected;
    if let Some(i) = buttons.iter().position(Response::clicked) {
        *selected = i;
    } else if let Some(i) = buttons.iter().position(Response::has_focus) {
        ui.memory_mut(|m| {
            m.set_focus_lock_filter(
                buttons[i].id,
                EventFilter {
                    horizontal_arrows: true,
                    vertical_arrows: true,
                    ..Default::default()
                },
            )
        });
        let next = ui.input_mut(|input| {
            input.consume_key(Modifiers::NONE, Key::ArrowRight)
                || input.consume_key(Modifiers::NONE, Key::ArrowDown)
        });
        let prev = ui.input_mut(|input| {
            input.consume_key(Modifiers::NONE, Key::ArrowLeft)
                || input.consume_key(Modifiers::NONE, Key::ArrowUp)
        });
        if next || prev {
            let target = if next { (i + 1) % N } else { (i + N - 1) % N };
            *selected = target;
            buttons[target].request_focus();
        }
    }

    let p = ui.painter();
    let font = type_scale::emphasized(type_scale::label_large());
    let group_ids: Vec<_> = buttons.iter().map(|b| b.id.value().into()).collect();
    for (i, b) in buttons.iter().enumerate() {
        let (label, tip) = labels[i];
        let on = *selected == i;
        b.widget_info(|| WidgetInfo::selected(WidgetType::RadioButton, b.enabled(), on, label));
        ui.ctx().accesskit_node_builder(b.id, |node| {
            node.set_description(tip);
            node.set_radio_group(group_ids.clone());
        });
        if b.gained_focus() {
            b.scroll_to_me(None);
        }
        let state = Interaction::sample(b, t);
        let k = Spring::FastEffects.sample(ui.ctx(), b.id.with("checked"), on, t.motion);
        let radius = shape::connected(i == 0, i + 1 == N, track.height(), k, state.press);
        let (fill, ink, focus) = if on {
            (t.accent, t.on_accent, t.on_accent)
        } else {
            (t.container, t.text, t.primary)
        };
        p.rect_filled(b.rect, radius, fill);
        state.paint(p, b.rect, radius, ink, focus);
        let galley = p.layout_no_wrap(label.into(), font.clone(), ink);
        let start = b.rect.center() - galley.size() * 0.5;
        if on {
            p.text(
                pos2(start.x - 7., b.rect.center().y),
                Align2::CENTER_CENTER,
                ic::CHECK,
                symbol(13.),
                ink.gamma_multiply(k),
            );
        }
        p.galley(start + vec2(7. * k, 0.), galley, ink);
        b.clone()
            .on_hover_text(tip)
            .on_hover_cursor(CursorIcon::PointingHand);
    }
    prior != *selected
}

fn toolbar(ui: &mut Ui, bounds: Rect, v: &mut View) -> bool {
    let t = v.theme;
    let bar = Rect::from_min_size(bounds.min, vec2(bounds.width(), 56.));
    let languages = [("EN", "English"), ("FR", "Français")];
    let width = group_width(ui, languages, 40., 60.).max(110.);
    let track = Rect::from_center_size(
        bar.right_center() - vec2(116. + width * 0.5, 0.),
        vec2(width, 48.),
    );
    let drag = Rect::from_min_max(bar.min, pos2(track.left() - 12., bar.bottom()));
    let title = ui.interact(drag, ui.id().with("drag"), Sense::drag());
    if title.dragged_by(PointerButton::Primary) {
        // Only consume new motion events. A redraw after moving the window
        // still holds the old pointer position relative to the window.
        let command = ui.input(|input| {
            let Some(frame) = input.viewport().outer_rect else {
                return title.drag_started().then_some(ViewportCommand::StartDrag);
            };
            let origin = input.pointer.press_origin()?;
            let point = input.events.iter().rev().find_map(|event| match event {
                Event::PointerMoved(p) => Some(*p),
                _ => None,
            })?;
            let delta = point - origin;
            (delta != Vec2::ZERO).then_some(ViewportCommand::OuterPosition(frame.min + delta))
        });
        if let Some(command) = command {
            ui.ctx().send_viewport_cmd(command);
        }
    }
    let mut lang_idx = usize::from(v.fr);
    segments(ui, t, track, languages, &mut lang_idx);
    v.fr = lang_idx == 1;
    let busy = matches!(
        v.stage,
        Stage::Working(_) | Stage::Downloading(_) | Stage::Uninstalling(_)
    );
    let controls = Rect::from_center_size(bar.right_center() - vec2(54., 0.), vec2(100., 48.));
    ui.scope_builder(
        UiBuilder::new()
            .max_rect(controls)
            .layout(Layout::left_to_right(Align::Center)),
        |ui| {
            ui.spacing_mut().item_spacing.x = 4.;
            if crate::design::icon_button(
                ui,
                t,
                ic::MINUS,
                text::window_minimize(v.fr),
                Kind::Plain,
                Vec2::splat(48.),
            )
            .clicked()
            {
                ui.ctx().send_viewport_cmd(ViewportCommand::Minimized(true));
            }
            ui.add_enabled_ui(!busy, |ui| {
                crate::design::icon_button(
                    ui,
                    t,
                    ic::X,
                    text::window_close(v.fr),
                    Kind::Plain,
                    Vec2::splat(48.),
                )
                .clicked()
            })
            .inner
        },
    )
    .inner
}

fn heading(ui: &mut Ui, v: &View) {
    use Stage::*;
    let fr = v.fr;
    let (title, details): (&str, &str) = match v.stage {
        Checking => (
            tr(fr, "Checking files", "Vérification en cours"),
            tr(fr, "Checking Kepik’s files and installation folder.", "Vérification des fichiers et du dossier d’installation de Kepik."),
        ),
        Install => (
            tr(fr, "Install Kepik", "Installer Kepik"),
            tr(fr, "Add the desktop app and command-line tools to your Windows account.",
                "Ajoutez l’application et les outils en ligne de commande à votre compte Windows."),
        ),
        Update => (
            tr(fr, "Update Kepik", "Mettre à jour Kepik"),
            tr(fr, "Close Kepik before updating. Your settings and conversations will stay in place.",
                "Fermez Kepik avant la mise à jour. Vous garderez vos réglages et conversations."),
        ),
        Repair => (
            tr(fr, "Repair Kepik", "Réparer Kepik"),
            tr(fr, "Close Kepik to restore missing or changed files. Your settings and conversations will stay in place.",
                "Fermez Kepik pour restaurer les fichiers. Vos réglages et conversations seront conservés."),
        ),
        Current => (
            tr(fr, "Kepik is installed", "Kepik installé"),
            tr(fr, "You can open Kepik or create shortcuts for this installation.",
                "Vous pouvez ouvrir Kepik ou créer des raccourcis pour cette installation."),
        ),
        Downloading(_) => (
            tr(fr,"Downloading Kepik","Téléchargement de Kepik"),
            tr(fr,"Keep this window open while setup downloads and checks the new installer.","Gardez cette fenêtre ouverte pendant le téléchargement et la vérification du programme d’installation."),
        ),
        Working(_) => (
            tr(fr, "Setting up Kepik", "Installation en cours"),
            tr(fr, "Keep this window open until setup finishes.",
                "Gardez cette fenêtre ouverte jusqu’à la fin de l’installation."),
        ),
        Closing => unreachable!("setup exits before rendering"),
        Finished => (
            tr(fr, "Kepik is ready", "Kepik est prêt"),
            if v.info.is_empty() {
                tr(fr, "Open Kepik now or find it later in the Start menu.",
                    "Ouvrez Kepik maintenant ou retrouvez-le dans le menu Démarrer.")
            } else {
                &v.info
            },
        ),
        Incomplete => (tr(fr,"Check the installation files","Vérifiez les fichiers"), &v.info),
        Error if v.uninstalling => (
            tr(fr, "Uninstall interrupted", "Désinstallation interrompue"),
            &v.info,
        ),
        Error => (
            tr(fr, "Setup interrupted", "Installation interrompue"),
            &v.info,
        ),
        UninstallConfirm => text::uninstall_confirm_heading(fr),
        Uninstalling(_) => text::uninstall_working_heading(fr),
        Uninstalled => {
            let (done_title, done_details) = text::uninstall_done_heading(fr);
            (
                done_title,
                if v.info.is_empty() {
                    done_details
                } else {
                    &v.info
                },
            )
        }
    };
    let t = v.theme;
    let (glyph, ink) = match v.stage {
        Current | Finished | Uninstalled if v.info.is_empty() => (ic::CHECK_CIRCLE, t.success),
        Incomplete | Error | Finished | Uninstalled => (ic::WARNING_CIRCLE, t.error),
        UninstallConfirm | Uninstalling(_) => (ic::TRASH, t.error),
        _ => (ic::WINDOWS_LOGO, t.primary),
    };
    ui.horizontal(|ui| {
        let (badge, _) = ui.allocate_exact_size(Vec2::splat(32.), Sense::hover());
        let (fill, foreground) = if ink == t.error {
            (t.error_container, t.on_error_container)
        } else {
            (t.primary_container, t.on_primary_container)
        };
        ui.painter().rect_filled(
            badge,
            CornerRadius {
                nw: 13,
                ne: 13,
                sw: 13,
                se: 4,
            },
            fill,
        );
        ui.painter().text(
            badge.center(),
            Align2::CENTER_CENTER,
            glyph,
            symbol(20.),
            foreground,
        );
        let local = tr(fr, "Local package", "Version locale");
        let version = kepik_updates::build_version();
        let units = tr(fr, "MB", "Mo");
        let summary = if matches!(v.stage, Incomplete) {
            tr(fr, "Incomplete package", "Installation incomplète").to_owned()
        } else if v.uninstalling
            || matches!(v.stage, UninstallConfirm | Uninstalling(_) | Uninstalled)
        {
            if let Some(installed) = &v.installed {
                format!("{}    ·    {installed}", text::uninstall_badge(fr))
            } else {
                text::uninstall_badge(fr).to_owned()
            }
        } else if matches!(v.stage, Downloading(_)) {
            match &v.online {
                Online::Ahead(version) | Online::Newer(version) => {
                    format!("GitHub    ·    {version}")
                }
                _ => "GitHub".to_owned(),
            }
        } else if let Some(installed) = v
            .installed
            .as_ref()
            .filter(|_| matches!(v.stage, Update | Repair))
        {
            format!("{installed}  →  v{version}")
        } else {
            format!("{local} v{version}    ·    {:.0} {units}", v.size_mb)
        };
        let shown = elide(ui.painter(), &summary, bold(14.), ui.available_width());
        ui.label(RichText::new(shown).font(bold(14.)).color(ink))
            .on_hover_text(summary);
    });
    ui.add_space(6.);
    let natural = ui
        .painter()
        .layout_no_wrap(title.into(), bold(39.), t.text)
        .size()
        .x;
    let size = (39. * ui.available_width() / natural).clamp(28., 39.);
    ui.label(RichText::new(title).font(bold(size)).color(t.text));
    ui.add_space(8.);
    ui.label(RichText::new(details).size(16.).color(t.muted));
}

// Keep the drive and as many trailing folder names as will fit.
// The tooltip and the path passed to the installer retain the full location.
fn folder_text(p: &Painter, path: &str, font: &FontId, width: f32) -> String {
    let fits = |text: &str| {
        text.len() <= 512
            && p.layout_no_wrap(text.into(), font.clone(), Color32::WHITE)
                .size()
                .x
                <= width
    };
    if fits(path) {
        return path.to_owned();
    }
    let mut parts = path.match_indices('\\');
    let Some((first, _)) = parts.next() else {
        return elide(p, path, font.clone(), width);
    };
    let start = &path[..=first];
    let mut result = None;
    for (split, _) in parts.rev() {
        let text = format!("{start}…{}", &path[split..]);
        if !fits(&text) {
            break;
        }
        result = Some(text);
    }
    result.unwrap_or_else(|| {
        let last = path.rsplit('\\').next().unwrap_or_default();
        elide(p, &format!("{start}…\\{last}"), font.clone(), width)
    })
}

fn folder(ui: &mut Ui, v: &View) -> bool {
    let path = v.path.to_string_lossy().replace('/', r"\");
    let t = v.theme;
    let editable = !v.uninstalling
        && !matches!(
            v.stage,
            Stage::Working(_)
                | Stage::Downloading(_)
                | Stage::Finished
                | Stage::Checking
                | Stage::UninstallConfirm
                | Stage::Uninstalling(_)
                | Stage::Uninstalled
        );
    let label = text::folder_dialog_title(v.fr);
    let (r, response) = ui.allocate_exact_size(
        vec2(ui.available_width(), 68.),
        if editable {
            Sense::click()
        } else {
            Sense::hover()
        },
    );
    let browse = text::folder_choose(v.fr);
    let b = if editable {
        response.widget_info(|| WidgetInfo::labeled(WidgetType::Button, true, browse));
        response.on_hover_cursor(CursorIcon::PointingHand)
    } else {
        response
    };
    let p = ui.painter();
    let state = Interaction::sample(&b, t);
    let joined = has_shortcut(v.stage) || v.stage == Stage::UninstallConfirm;
    let radius = shape::list(true, !joined, state.hover, state.press);
    p.rect_filled(r, radius, t.container);
    ui.ctx().accesskit_node_builder(b.id, |node| {
        node.set_description(format!("{label} · {path}"));
    });
    if editable {
        state.paint(p, r, radius, t.text, t.primary);
        if b.gained_focus() {
            b.scroll_to_me(None);
        }
    }
    let left = r.left_center();
    p.text(
        left + vec2(29., 0.),
        Align2::CENTER_CENTER,
        ic::FOLDER_OPEN,
        symbol(24.),
        t.primary,
    );
    p.text(
        left + vec2(52., -11.),
        Align2::LEFT_CENTER,
        label,
        bold(13.),
        t.muted,
    );
    let w = r.width() - if editable { 106. } else { 72. };
    let font = FontId::proportional(15.);
    let shown = folder_text(p, &path, &font, w);
    p.text(
        left + vec2(52., 10.),
        Align2::LEFT_CENTER,
        shown,
        font,
        t.text,
    );
    if editable {
        p.text(
            r.right_center() - vec2(26., 0.),
            Align2::CENTER_CENTER,
            ic::PENCIL_SIMPLE,
            symbol(19.),
            t.primary,
        );
    }
    b.on_hover_text(path).clicked()
}

fn progress(ui: &mut Ui, v: &View, fraction: f32) {
    let t = v.theme;
    let (r, response) = ui.allocate_exact_size(vec2(ui.available_width(), 48.), Sense::hover());
    // The transfer or install worker already reports progress. Never trail its
    // latest value with an animation or round an unfinished operation to 100%.
    let value = if fraction.is_finite() {
        fraction.clamp(0., 1.)
    } else {
        0.
    };
    let percent = value * 100.;
    let text = format!("{}%", percent.floor() as u32);
    let label = match v.stage {
        Stage::Downloading(_) => tr(v.fr, "Download progress", "Progression du téléchargement"),
        Stage::Uninstalling(_) => text::uninstall_progress(v.fr),
        _ => tr(
            v.fr,
            "Installation progress",
            "Progression de l’installation",
        ),
    };
    response.widget_info(|| {
        let mut info =
            WidgetInfo::labeled(WidgetType::ProgressIndicator, response.enabled(), label);
        info.value = Some(f64::from(percent));
        info
    });
    ui.ctx().accesskit_node_builder(response.id, |node| {
        node.set_min_numeric_value(0.);
        node.set_max_numeric_value(100.);
        node.set_value(text.as_str());
    });

    let p = ui.painter();
    let font = type_scale::emphasized(type_scale::title_medium());
    let reserved = p
        .layout_no_wrap("100%".into(), font.clone(), t.primary)
        .size()
        .x
        .ceil()
        + 16.;
    let width = (r.width() - reserved).max(0.);
    let active = width * value;
    let gap = active.min(4.);
    let segment = |start: f32, end: f32, color| {
        if end > start {
            let rect =
                Rect::from_min_size(r.left_center() + vec2(start, -2.), vec2(end - start, 4.));
            p.rect_filled(rect, 2, color);
        }
    };
    segment(0., active, t.primary);
    segment(active + gap, width, t.accent);
    if width - active - gap >= 4. {
        p.circle_filled(r.left_center() + vec2(width - 2., 0.), 2., t.primary);
    }
    p.text(
        r.right_center(),
        Align2::RIGHT_CENTER,
        text,
        font,
        t.primary,
    );
}

fn releases(ui: &mut Ui, v: &mut View) -> bool {
    let fr = v.fr;
    let t = v.theme;
    let channel = text::github_releases(fr);
    let options = text::channel_options(fr);
    let labels = [
        (options[0].1, options[0].2),
        (options[1].1, options[1].2),
        (options[2].1, options[2].2),
    ];
    let width = ui.available_width();
    let group = group_width(ui, labels, 28., 50.);
    let title = ui
        .painter()
        .layout(channel.into(), type_scale::title_medium(), t.text, width);
    let stacked = title.size().x + 16. + group > width;
    let extra = if stacked { title.size().y + 8. } else { 0. };
    let (row, response) = ui.allocate_exact_size(vec2(width, 48. + extra), Sense::hover());
    response.widget_info(|| WidgetInfo::labeled(WidgetType::Label, true, channel));
    let start = if stacked {
        row.min
    } else {
        row.left_center() - vec2(0., title.size().y * 0.5)
    };
    ui.painter().galley(start, title, t.text);
    let track = Rect::from_min_max(
        pos2(
            if stacked {
                row.left()
            } else {
                row.right() - group
            },
            row.top() + extra,
        ),
        row.max,
    );
    let mut selected = options
        .iter()
        .position(|(ch, _, _)| *ch == v.channel)
        .unwrap_or(0);
    let changed = segments(ui, t, track, labels, &mut selected);
    v.channel = options[selected].0;
    ui.add_space(shape::GAP);
    // The parent starts the new query after this frame. Never offer the previous
    // channel's download against a newly selected channel.
    let online = if changed {
        &Online::Checking
    } else {
        &v.online
    };
    let (glyph, status, ink) = match online {
        Online::Checking => (ic::CLOCK, text::checking_github(fr).to_owned(), t.muted),
        Online::Offline => (
            ic::CLOUD_SLASH,
            text::offline_github(fr).to_owned(),
            t.muted,
        ),
        Online::Unknown => (ic::INFO, text::unknown_online(fr).to_owned(), t.muted),
        Online::Missing => (ic::INFO, text::missing_release(fr).to_owned(), t.muted),
        Online::Latest(version) => (
            ic::CLOUD_CHECK,
            format!("{} {version}", text::latest_release(fr)),
            t.success,
        ),
        Online::Ahead(version) if v.channel != ReleaseChannel::Stable => (
            ic::INFO,
            format!("{} {version}", text::local_newer_than(fr)),
            t.muted,
        ),
        Online::Newer(version) | Online::Ahead(version) => {
            let label = if matches!(online, Online::Ahead(_)) {
                format!("{} {version}", text::get_older_stable(fr))
            } else {
                format!("{} {version}", text::get_release(fr))
            };
            let tip = if matches!(online, Online::Ahead(_)) {
                text::open_older_stable_tip(fr)
            } else {
                text::get_release_tip(fr)
            };
            return control(
                ui,
                t,
                ic::ARROW_SQUARE_OUT,
                &label,
                Kind::Tonal,
                vec2(ui.available_width(), 48.),
            )
            .on_hover_text(format!("{tip}\n{version}"))
            .clicked();
        }
    };
    let (row, response) = ui.allocate_exact_size(vec2(ui.available_width(), 48.), Sense::hover());
    let p = ui.painter();
    p.text(
        row.left_center() + vec2(10., 0.),
        Align2::CENTER_CENTER,
        glyph,
        symbol(20.),
        ink,
    );
    let font = FontId::proportional(14.5);
    let shown = elide(p, &status, font.clone(), row.width() - 30.);
    p.text(
        row.left_center() + vec2(28., 0.),
        Align2::LEFT_CENTER,
        shown,
        font,
        ink,
    );
    response.widget_info(|| WidgetInfo::labeled(WidgetType::Label, true, &status));
    response.on_hover_text(status);
    false
}

fn has_shortcut(stage: Stage) -> bool {
    matches!(
        stage,
        Stage::Install | Stage::Repair | Stage::Update | Stage::Current
    )
}

fn preserved_notice(ui: &mut Ui, v: &View) {
    let t = v.theme;
    let note = text::preserved_user_data(v.fr);
    Frame::NONE
        .fill(t.container)
        .corner_radius(shape::list(false, true, 0., 0.))
        .inner_margin(Margin::symmetric(16, 12))
        .show(ui, |ui| {
            ui.set_width(ui.available_width());
            ui.horizontal(|ui| {
                ui.spacing_mut().item_spacing.x = 12.;
                ui.label(
                    RichText::new(ic::CHECK_CIRCLE)
                        .font(symbol(20.))
                        .color(t.success),
                );
                ui.add(Label::new(RichText::new(note).size(14.).color(t.text)).wrap());
            });
        });
}

fn uninstall_body(ui: &mut Ui, v: &View, height: f32, top: f32) -> Option<Action> {
    use Stage::*;
    let fr = v.fr;
    let t = v.theme;
    let gap = |ui: &mut Ui, y: f32| {
        ui.add_space((top + y - ui.cursor().top()).max(12.));
    };
    let busy = matches!(v.stage, Uninstalling(_));
    ui.add_space(if busy { height * 0.15 } else { 6. });
    heading(ui, v);
    gap(ui, if busy { height * 0.56 } else { height * 0.36 });
    folder(ui, v);
    match v.stage {
        UninstallConfirm => {
            ui.add_space(shape::GAP);
            preserved_notice(ui, v);
            gap(ui, height - 92.);
            if ui.available_width() < 360. {
                if control(
                    ui,
                    t,
                    "",
                    text::cancel(fr),
                    Kind::Tonal,
                    vec2(ui.available_width(), 48.),
                )
                .clicked()
                {
                    return Some(Action::Close);
                }
                ui.add_space(8.);
                return control(
                    ui,
                    t,
                    ic::TRASH,
                    text::uninstall_button(fr),
                    Kind::Primary,
                    vec2(ui.available_width(), 56.),
                )
                .clicked()
                .then_some(Action::Uninstall);
            }
            ui.horizontal(|ui| {
                let w = ui.available_width() * 0.42;
                if control(ui, t, "", text::cancel(fr), Kind::Tonal, vec2(w, 56.)).clicked() {
                    return Some(Action::Close);
                }
                control(
                    ui,
                    t,
                    ic::TRASH,
                    text::uninstall_button(fr),
                    Kind::Primary,
                    vec2(ui.available_width(), 56.),
                )
                .clicked()
                .then_some(Action::Uninstall)
            })
            .inner
        }
        Uninstalling(fraction) => {
            ui.add_space(12.);
            progress(ui, v, fraction);
            None
        }
        Uninstalled => {
            gap(ui, height - 92.);
            control(
                ui,
                t,
                "",
                text::window_close(fr),
                Kind::Primary,
                vec2(ui.available_width(), 56.),
            )
            .clicked()
            .then_some(Action::Close)
        }
        Error => {
            gap(ui, height - 92.);
            control(
                ui,
                t,
                ic::ARROW_CLOCKWISE,
                tr(fr, "Try again", "Réessayer"),
                Kind::Primary,
                vec2(ui.available_width(), 56.),
            )
            .clicked()
            .then_some(Action::Retry)
        }
        _ => None,
    }
}

fn body(ui: &mut Ui, v: &mut View, height: f32) -> Option<Action> {
    use Stage::*;
    let fr = v.fr;
    let t = v.theme;
    let top = ui.cursor().top();
    let gap = |ui: &mut Ui, y: f32| {
        ui.add_space((top + y - ui.cursor().top()).max(12.));
    };
    ui.spacing_mut().item_spacing.y = 0.;
    if v.uninstalling || matches!(v.stage, UninstallConfirm | Uninstalling(_) | Uninstalled) {
        return uninstall_body(ui, v, height, top);
    }
    let busy = matches!(v.stage, Checking | Working(_) | Downloading(_));
    ui.add_space(if busy { height * 0.15 } else { 6. });
    heading(ui, v);
    if v.stage == Incomplete {
        // Changing the destination cannot repair missing or modified inputs.
        gap(ui, height * 0.39);
        if control(
            ui,
            t,
            ic::ARROW_SQUARE_OUT,
            tr(fr, "Find the ZIP on GitHub", "Voir le ZIP sur GitHub"),
            Kind::Tonal,
            vec2(ui.available_width(), 48.),
        )
        .clicked()
        {
            ui.ctx()
                .open_url(OpenUrl::new_tab("https://github.com/dy2is/kepik/releases"));
        }
        gap(ui, height - 92.);
        return control(
            ui,
            t,
            ic::ARROW_CLOCKWISE,
            tr(fr, "Check files again", "Revérifier les fichiers"),
            Kind::Primary,
            vec2(ui.available_width(), 56.),
        )
        .clicked()
        .then_some(Action::Retry);
    }
    if busy {
        gap(ui, height * 0.56);
    } else {
        gap(ui, height * 0.315);
        if releases(ui, v) {
            return Some(Action::Download);
        }
        gap(ui, height * 0.515);
    }
    if folder(ui, v) {
        return Some(Action::Browse);
    }
    ui.add_space(if has_shortcut(v.stage) {
        shape::GAP
    } else {
        12.
    });
    match v.stage {
        Checking => {
            if t.motion {
                ui.vertical_centered(|ui| {
                    ui.add(Spinner::new().size(30.).color(t.primary));
                });
            }
            return None;
        }
        Working(fraction) | Downloading(fraction) => {
            progress(ui, v, fraction);
            return None;
        }
        Incomplete | Error | Finished => {}
        _ => {
            Frame::NONE
                .fill(t.container)
                .corner_radius(shape::list(false, true, 0., 0.))
                .inner_margin(Margin::symmetric(16, 4))
                .show(ui, |ui| {
                    toggle(ui, t, &mut v.desktop, text::desktop_shortcut(fr));
                });
        }
    }
    gap(ui, height - 92.);
    let (glyph, label, action) = match v.stage {
        Install => (
            ic::DOWNLOAD_SIMPLE,
            tr(fr, "Install", "Installer"),
            Action::Apply,
        ),
        Update => (
            ic::ARROWS_CLOCKWISE,
            tr(fr, "Update", "Mettre à jour"),
            Action::Apply,
        ),
        Repair => (ic::WRENCH, tr(fr, "Repair", "Réparer"), Action::Apply),
        Finished | Current => (
            ic::ARROW_UP_RIGHT,
            tr(fr, "Open Kepik", "Ouvrir Kepik"),
            Action::Launch,
        ),
        Error => (
            ic::ARROW_CLOCKWISE,
            tr(fr, "Try again", "Réessayer"),
            Action::Retry,
        ),
        Closing | Incomplete | Checking | Working(_) | Downloading(_) | UninstallConfirm
        | Uninstalling(_) | Uninstalled => unreachable!(),
    };
    let label = if matches!(v.stage, Install | Update | Repair) {
        format!("{label} v{}", kepik_updates::build_version())
    } else {
        label.to_owned()
    };
    if v.stage == Current && ui.available_width() < 390. {
        let secondary = tr(fr, "Create shortcuts", "Créer les raccourcis");
        if control(
            ui,
            t,
            "",
            secondary,
            Kind::Tonal,
            vec2(ui.available_width(), 48.),
        )
        .clicked()
        {
            return Some(Action::Apply);
        }
        ui.add_space(8.);
        return control(
            ui,
            t,
            glyph,
            &label,
            Kind::Primary,
            vec2(ui.available_width(), 56.),
        )
        .clicked()
        .then_some(action);
    }
    ui.horizontal(|ui| {
        if v.stage == Current {
            let secondary = tr(fr, "Create shortcuts", "Créer les raccourcis");
            let w = ui.available_width() * 0.52;
            if control(ui, t, "", secondary, Kind::Tonal, vec2(w, 56.)).clicked() {
                return Some(Action::Apply);
            }
        }
        control(
            ui,
            t,
            glyph,
            &label,
            Kind::Primary,
            vec2(ui.available_width(), 56.),
        )
        .clicked()
        .then_some(action)
    })
    .inner
}
