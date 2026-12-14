//! Local setup remains available independently of GitHub release checks.
mod poster;
#[cfg(test)]
mod tests;

use crate::{
    design::{bold, control, elide, symbol, toggle, Kind},
    Action, Online, Stage, View,
};
use egui::*;
use egui_phosphor::regular as ic;

fn tr(fr: bool, english: &'static str, french: &'static str) -> &'static str {
    if fr {
        french
    } else {
        english
    }
}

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
                        nw: 40,
                        sw: 40,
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
                        .show(ui, |ui| body(ui, v, rect.height()))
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

// Both the language and release channel use the same keyboard-accessible selector.
fn segments(
    ui: &Ui,
    t: crate::design::Theme,
    track: Rect,
    labels: [(&str, &str); 2],
    selected: &mut bool,
) -> bool {
    let p = ui.painter();
    let radius = (track.height() * 0.5) as u8;
    let width = track.width() * 0.5;
    let id = ui.id().with(labels[0].0);
    p.rect_filled(track, radius, t.container);
    let offset = ui.ctx().animate_bool(id, *selected);
    let size = vec2(width, track.height());
    let active = Rect::from_min_size(track.min + vec2(offset * width, 0.), size).shrink(2.);
    p.rect_filled(active, radius - 2, t.accent);
    let prior = *selected;
    for (index, (label, tip)) in labels.into_iter().enumerate() {
        let r = Rect::from_min_size(track.min + vec2(index as f32 * width, 0.), size);
        let b = ui
            .interact(r, id.with(index), Sense::click())
            .on_hover_text(tip)
            .on_hover_cursor(CursorIcon::PointingHand);
        let on = prior == (index == 1);
        b.widget_info(|| WidgetInfo::selected(WidgetType::RadioButton, true, on, tip));
        if b.has_focus() || b.hovered() {
            p.rect_stroke(
                r,
                radius,
                Stroke::new(1.5f32, t.primary),
                StrokeKind::Inside,
            );
        }
        let font = bold(if width > 50. { 14. } else { 13. });
        p.text(
            r.center(),
            Align2::CENTER_CENTER,
            label,
            font,
            if on { t.on_accent } else { t.muted },
        );
        if b.clicked() {
            *selected = index == 1;
        }
    }
    prior != *selected
}

fn toolbar(ui: &mut Ui, bounds: Rect, v: &mut View) -> bool {
    let t = v.theme;
    let bar = Rect::from_min_size(bounds.min, vec2(bounds.width(), 56.));
    let drag = Rect::from_min_max(bar.min, bar.right_bottom() - vec2(218., 0.));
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
    let track = Rect::from_center_size(bar.right_center() - vec2(162., 0.), vec2(90., 34.));
    segments(
        ui,
        t,
        track,
        [("EN", "English"), ("FR", "Français")],
        &mut v.fr,
    );
    let busy = matches!(v.stage, Stage::Working(_) | Stage::Downloading(_));
    let controls = Rect::from_center_size(bar.right_center() - vec2(54., 0.), vec2(88., 40.));
    ui.scope_builder(
        UiBuilder::new()
            .max_rect(controls)
            .layout(Layout::left_to_right(Align::Center)),
        |ui| {
            if crate::design::icon(ui, t, ic::MINUS, tr(v.fr, "Minimize", "Réduire")).clicked() {
                ui.ctx().send_viewport_cmd(ViewportCommand::Minimized(true));
            }
            ui.add_enabled_ui(!busy, |ui| {
                crate::design::icon(ui, t, ic::X, tr(v.fr, "Close", "Fermer")).clicked()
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
            tr(fr, "Install the desktop app and command-line tools for this Windows account.",
                "Installez l’application et les outils en ligne de commande pour ce compte Windows."),
        ),
        Update => (
            tr(fr, "Update Kepik", "Mettre à jour Kepik"),
            tr(fr, "Close Kepik before updating. Your settings and conversations will stay in place.",
                "Fermez Kepik avant la mise à jour. Vos réglages et conversations seront conservés."),
        ),
        Repair => (
            tr(fr, "Repair Kepik", "Réparer Kepik"),
            tr(fr, "Close Kepik to restore missing or changed files. Your settings and conversations will stay in place.",
                "Fermez Kepik pour restaurer les fichiers manquants ou modifiés. Vos réglages et conversations seront conservés."),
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
        Error => (
            tr(fr, "Setup interrupted", "Installation interrompue"),
            &v.info,
        ),
    };
    let t = v.theme;
    let (glyph, ink) = match v.stage {
        Current | Finished if v.info.is_empty() => (ic::CHECK_CIRCLE, t.success),
        Incomplete | Error | Finished => (ic::WARNING_CIRCLE, t.error),
        _ => (ic::WINDOWS_LOGO, t.primary),
    };
    ui.horizontal(|ui| {
        ui.label(RichText::new(glyph).font(symbol(19.)).color(ink));
        let local = tr(fr, "Local package", "Version locale");
        let version = env!("CARGO_PKG_VERSION");
        let units = tr(fr, "MB", "Mo");
        let summary = if matches!(v.stage, Downloading(_)) {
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
            let from = tr(fr, "Installed", "Installée");
            format!("{from} {installed}    →    {local} v{version}")
        } else {
            format!("{local} v{version}    ·    {:.0} {units}", v.size_mb)
        };
        let shown = elide(ui.painter(), &summary, bold(14.), ui.available_width());
        ui.label(RichText::new(shown).font(bold(14.)).color(ink))
            .on_hover_text(summary);
    });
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
    let editable = !matches!(
        v.stage,
        Stage::Working(_) | Stage::Downloading(_) | Stage::Finished | Stage::Checking
    );
    let label = tr(v.fr, "Installation folder", "Dossier d’installation");
    let (r, response) = ui.allocate_exact_size(
        vec2(ui.available_width(), 68.),
        if editable {
            Sense::click()
        } else {
            Sense::hover()
        },
    );
    let browse = tr(v.fr, "Choose a folder", "Choisir un dossier");
    let b = if editable {
        response.widget_info(|| WidgetInfo::labeled(WidgetType::Button, true, browse));
        response.on_hover_cursor(CursorIcon::PointingHand)
    } else {
        response
    };
    let p = ui.painter();
    let hot = editable && (b.hovered() || b.has_focus());
    let amount = ui.ctx().animate_bool(b.id, hot);
    p.rect_filled(r, (20. - 6. * amount) as u8, t.container);
    p.rect_filled(
        r,
        (20. - 6. * amount) as u8,
        t.primary.gamma_multiply(0.06 * amount),
    );
    if b.has_focus() {
        p.rect_stroke(r, 14, Stroke::new(2.0f32, t.primary), StrokeKind::Inside);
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
    let (r, _) = ui.allocate_exact_size(vec2(ui.available_width(), 48.), Sense::hover());
    let width = r.width() - 64.;
    let start = r.left_center() + vec2(5., 0.);
    let progress = ui.ctx().animate_value_with_time(
        ui.id().with("progress"),
        fraction.clamp(0., 1.),
        if t.motion { 0.15 } else { 0. },
    );
    let p = ui.painter();
    let end = start + vec2(width, 0.);
    let done = start + vec2(width * progress, 0.);
    p.line_segment([start, end], Stroke::new(9.0f32, t.accent));
    p.circle_filled(end, 2., t.primary);
    if progress > 0. {
        p.line_segment([start, done], Stroke::new(9.0f32, t.primary));
    }
    p.text(
        r.right_center(),
        Align2::RIGHT_CENTER,
        format!("{:.0}%", fraction * 100.),
        bold(15.),
        t.primary,
    );
}

fn releases(ui: &mut Ui, v: &mut View) -> bool {
    let fr = v.fr;
    let t = v.theme;
    let (row, _) = ui.allocate_exact_size(vec2(ui.available_width(), 40.), Sense::hover());
    let channel = tr(fr, "GitHub releases", "Versions GitHub");
    ui.painter().text(
        row.left_center(),
        Align2::LEFT_CENTER,
        channel,
        bold(16.),
        t.text,
    );
    let track = Rect::from_center_size(row.right_center() - vec2(88., 0.), vec2(176., 40.));
    let changed = segments(
        ui,
        t,
        track,
        [
            ("Stable", tr(fr, "Stable releases", "Versions stables")),
            (
                "Nightly",
                tr(fr, "Nightly builds", "Versions de développement"),
            ),
        ],
        &mut v.nightly,
    );
    ui.add_space(6.);
    // The parent starts the new query after this frame. Never offer the previous
    // channel's download against a newly selected channel.
    let online = if changed {
        &Online::Checking
    } else {
        &v.online
    };
    let (glyph, status, ink) = match online {
        Online::Checking => (
            ic::CLOCK,
            tr(fr, "Checking GitHub…", "Recherche sur GitHub…").to_owned(),
            t.muted,
        ),
        Online::Offline => (
            ic::CLOUD_SLASH,
            tr(
                fr,
                "Offline. GitHub is unavailable.",
                "Hors ligne. GitHub est inaccessible.",
            )
            .to_owned(),
            t.muted,
        ),
        Online::Unknown => (
            ic::INFO,
            tr(
                fr,
                "Couldn’t check the online version.",
                "Impossible de vérifier la version en ligne.",
            )
            .to_owned(),
            t.muted,
        ),
        Online::Missing => (
            ic::INFO,
            tr(
                fr,
                "No releases in this channel yet.",
                "Aucune version publiée pour ce canal.",
            )
            .to_owned(),
            t.muted,
        ),
        Online::Latest(version) => (
            ic::CLOUD_CHECK,
            format!("{} {version}", tr(fr, "Latest release", "Dernière version")),
            t.success,
        ),
        Online::Ahead(version) if v.nightly => (
            ic::INFO,
            format!(
                "{} {version}",
                tr(
                    fr,
                    "Local package is newer than",
                    "Version locale plus récente que"
                )
            ),
            t.muted,
        ),
        Online::Newer(version) | Online::Ahead(version) => {
            let label = if matches!(online, Online::Ahead(_)) {
                format!(
                    "{} {version}",
                    tr(
                        fr,
                        "Get older stable",
                        "Obtenir la version stable antérieure"
                    )
                )
            } else {
                format!("{} {version}", tr(fr, "Get", "Obtenir"))
            };
            let tip = if matches!(online, Online::Ahead(_)) {
                tr(
                    fr,
                    "Open this older stable release on GitHub",
                    "Voir cette ancienne version stable sur GitHub",
                )
            } else {
                tr(
                    fr,
                    "Get this release on GitHub",
                    "Obtenir cette version sur GitHub",
                )
            };
            return control(
                ui,
                t,
                ic::ARROW_SQUARE_OUT,
                &label,
                Kind::Tonal,
                vec2(ui.available_width(), 42.),
            )
            .on_hover_text(format!("{tip}\n{version}"))
            .clicked();
        }
    };
    let (row, response) = ui.allocate_exact_size(vec2(ui.available_width(), 42.), Sense::hover());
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
    response.on_hover_text(status);
    false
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
    ui.add_space(12.);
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
            toggle(
                ui,
                t,
                &mut v.desktop,
                tr(
                    fr,
                    "Create a desktop shortcut",
                    "Créer un raccourci sur le Bureau",
                ),
            );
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
        Incomplete | Checking | Working(_) | Downloading(_) => unreachable!(),
    };
    let label = if matches!(v.stage, Install | Update | Repair) {
        format!("{label} v{}", env!("CARGO_PKG_VERSION"))
    } else {
        label.to_owned()
    };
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
