//! List-detail navigation. The options target is separate from row activation.
use super::*;
use chrono::{DateTime, Local};
use design::{icons as ic, shape, type_scale, Interaction};
use kepik_types::search::Query;
use std::path::Path;
use std::time::Duration;

mod excerpt;
#[cfg(test)]
mod tests;

fn name(row: &Row) -> &str {
    if row.title.trim().is_empty() {
        tr("Untitled conversation")
    } else {
        row.title.trim()
    }
}

fn details(row: &Row, full: bool) -> String {
    let mut parts = Vec::new();
    if let Some(hint) = &row.time_hint {
        parts.push(hint.clone());
    }
    if full && row.snippet.is_some() {
        match row.match_role.as_deref() {
            Some("user") => parts.push(tr("You").to_owned()),
            Some("assistant") => parts.push("Kepik".to_owned()),
            _ => {}
        }
    }
    if let Some(path) = row.cwd.as_deref().filter(|_| !row.managed) {
        parts.push(
            row.project_hint
                .clone()
                .unwrap_or_else(|| scope::folder_name(path).to_owned()),
        );
    }
    if row.original {
        parts.push(tr("Before adding a folder").to_owned());
    } else if row.continued_from.is_some() && full {
        parts.push(tr("Continued here").to_owned());
    }
    if row.branched {
        parts.push(tr("Branch").to_owned());
    }
    if row.has_subagents && full {
        parts.push(tr("With subagents").to_owned());
    }
    if row.draft && row.archived {
        parts.push(tr("Draft").to_owned());
    }
    if row.archived && row.group != index::Group::Archived {
        parts.push(tr("Archived").to_owned());
    }
    if full && row.time_hint.is_none() && row.updated_at_ms > 0 {
        if let Some(time) = DateTime::from_timestamp_millis(row.updated_at_ms) {
            let time = time.with_timezone(&Local);
            let fmt = if time.date_naive() == Local::now().date_naive() {
                "%H:%M"
            } else if tr("Today") == "Today" {
                "%b %d, %Y"
            } else {
                "%d/%m/%Y"
            };
            parts.push(time.format(fmt).to_string());
        }
    }
    parts.join("  ·  ")
}

fn glyph(row: &Row) -> &'static str {
    if row.draft {
        ic::DRAFT
    } else if row.pinned {
        ic::PIN
    } else if row.archived {
        ic::ARCHIVE
    } else if row.branched {
        ic::GIT_BRANCH
    } else if row.cwd.is_some() && !row.managed {
        ic::FOLDER
    } else {
        ic::CHAT
    }
}

fn height(row: &Row, full: bool) -> f32 {
    if full && row.snippet.is_some() {
        88.
    } else if full
        || row.time_hint.is_some()
        || (row.cwd.is_some() && !row.managed)
        || row.branched
        || row.original
        || (row.draft && row.archived)
    {
        64.
    } else {
        48.
    }
}

fn tooltip(row: &Row, metadata: &str) -> String {
    let mut parts = vec![name(row).to_owned()];
    if !metadata.is_empty() {
        parts.push(metadata.to_owned())
    }
    if let Some(snippet) = &row.snippet {
        parts.push(snippet.clone());
    }
    if let Some(path) = row.cwd.as_deref().filter(|_| !row.managed) {
        parts.push(scope::display_path(Path::new(path)));
    }
    parts.join("\n")
}

fn matches_sidebar_query(row: &Row, needle: &str) -> bool {
    if name(row).to_lowercase().contains(needle) || row.title.to_lowercase().contains(needle) {
        return true;
    }
    if row
        .cwd
        .as_deref()
        .filter(|_| !row.managed)
        .is_some_and(|path| {
            row.project_hint
                .as_deref()
                .is_some_and(|h| h.to_lowercase().contains(needle))
                || scope::folder_name(path).to_lowercase().contains(needle)
        })
    {
        return true;
    }
    row.snippet
        .as_deref()
        .is_some_and(|s| s.to_lowercase().contains(needle))
}

#[derive(Clone)]
struct SidebarFilterCache {
    source: Arc<[Row]>,
    query: String,
    filtered: Arc<[Row]>,
}

impl Desktop {
    /// The sidebar only knows titles. Its words go on to the full search.
    fn search_messages(&mut self, now: f64) {
        self.library.filter = Filter {
            query: self.library.sidebar_query.trim().to_owned(),
            ..Default::default()
        };
        self.library.changed(now);
        self.open_library();
    }

    fn search_messages_button(&self, ui: &mut Ui, width: f32) -> bool {
        design::control(
            ui,
            self.theme,
            ic::SEARCH,
            tr("Search in messages"),
            design::Kind::Plain,
            vec2(width, 48.),
        )
        .clicked()
    }

    fn empty_sidebar_results(&self, ui: &mut Ui, h: f32) -> bool {
        let t = self.theme;
        ui.vertical_centered(|ui| {
            ui.add_space(((h - 80.) * 0.28).max(16.));
            ui.label(
                RichText::new(ic::NO_RESULTS)
                    .font(design::symbol(28.))
                    .color(t.muted),
            );
            ui.add_space(6.);
            ui.label(
                RichText::new(tr("No matching conversations"))
                    .font(type_scale::body_medium())
                    .color(t.muted),
            );
            ui.add_space(8.);
        });
        self.search_messages_button(ui, (ui.available_width() - 6.).max(60.))
    }

    // Replace the leading glyph instead of taking another 48 points from a
    // compact title. A child disclosure never opens the parent options menu.
    fn agent_disclosure(
        &self,
        ui: &mut Ui,
        id: Id,
        rect: Rect,
        active: bool,
        can_switch_row: bool,
        ink: Color32,
    ) -> bool {
        let t = self.theme;
        let expanded = active && self.threads.expanded;
        let tip = if expanded {
            tr("Hide sub-agents")
        } else {
            tr("Show sub-agents")
        };
        let hit = Rect::from_min_size(rect.left_top(), vec2(48., rect.height()));
        // A click still reports: the caller explains why the row is blocked.
        let enabled = active || can_switch_row;
        let r = ui.interact(hit, id.with("agents"), Sense::click());
        r.widget_info(|| {
            WidgetInfo::selected(WidgetType::Button, r.enabled() && enabled, expanded, tip)
        });
        ui.ctx().accesskit_node_builder(r.id, |node| {
            node.set_expanded(expanded);
            if !enabled {
                node.set_disabled();
            }
        });
        if ui.is_rect_visible(hit) {
            let circle = Rect::from_center_size(hit.center() + vec2(3., 0.), Vec2::splat(36.));
            let k = design::motion::Spring::FastSpatial.sample(
                ui.ctx(),
                r.id.with("disclosure"),
                expanded,
                t.motion,
            );
            if enabled {
                Interaction::sample(&r, t).paint(ui.painter(), circle, 18.into(), ink, ink);
            }
            design::motion::chevron(ui.painter(), circle.center(), k, ink);
        }
        r.on_hover_cursor(if enabled {
            CursorIcon::PointingHand
        } else {
            CursorIcon::NotAllowed
        })
        .on_hover_text(tip)
        .clicked()
    }

    pub(super) fn poll_running_library(&mut self, ctx: &Context) {
        // A metadata refresh invalidates search pages. Give even a slow
        // search time to publish before starting the next activity poll.
        if design::motion::is_window_minimized(ctx)
            || !self.online
            || self.library.metadata.is_some()
            || self.library.matches.is_some()
            || !self.library.has_background_running(&self.session)
        {
            self.library.running_poll_at = None;
            return;
        }
        const CADENCE_SECS: f64 = 4.0;
        let now = ctx.input(|i| i.time);
        match self.library.running_poll_at {
            None => {
                self.library.running_poll_at = Some(now);
                design::motion::request_repaint_if_visible(ctx, Some(Duration::from_secs(4)));
            }
            Some(last) if now - last >= CADENCE_SECS => {
                self.library.running_poll_at = Some(now);
                let snapshot = self.library.activity_snapshot.clone().filter(|_| {
                    self.panel != Some(Panel::History) && self.library.filter.query.is_empty()
                });
                self.request_sessions(snapshot);
                design::motion::request_repaint_if_visible(ctx, Some(Duration::from_secs(4)));
            }
            Some(last) => {
                design::motion::request_repaint_if_visible(
                    ctx,
                    Some(Duration::from_secs_f64(
                        (CADENCE_SECS - (now - last)).max(0.1),
                    )),
                );
            }
        }
    }

    pub(super) fn rows(&mut self, ui: &mut Ui, full: bool, max_height: f32) {
        let t = self.theme;
        let sidebar_filter = if full {
            ""
        } else {
            self.library.sidebar_query.trim()
        };
        let cache_id = Id::new("kepik.sidebar_filter_cache");
        let entries: Arc<[Row]> = if full {
            self.library.results.clone()
        } else if sidebar_filter.is_empty() {
            ui.data_mut(|d| d.remove::<SidebarFilterCache>(cache_id));
            self.library.recent.clone()
        } else if let Some(cached) = ui
            .data(|d| d.get_temp::<SidebarFilterCache>(cache_id))
            .filter(|c| Arc::ptr_eq(&c.source, &self.library.recent) && c.query == sidebar_filter)
        {
            cached.filtered
        } else {
            let needle = sidebar_filter.to_lowercase();
            let filtered: Arc<[Row]> = self
                .library
                .recent
                .iter()
                .filter(|row| matches_sidebar_query(row, &needle))
                .cloned()
                .collect::<Vec<_>>()
                .into();
            ui.data_mut(|d| {
                d.insert_temp(
                    cache_id,
                    SidebarFilterCache {
                        source: self.library.recent.clone(),
                        query: sidebar_filter.to_owned(),
                        filtered: filtered.clone(),
                    },
                );
            });
            filtered
        };
        if entries.is_empty() {
            if full {
                self.empty_results(ui, max_height);
            } else if !sidebar_filter.is_empty() && self.empty_sidebar_results(ui, max_height) {
                self.search_messages(ui.input(|i| i.time));
            }
            return;
        }
        let filtered = !sidebar_filter.is_empty();
        let mut pick = None;
        let mut messages = false;
        let mut expand = false;
        let mut child = None;
        let mut previous = None;
        let plain = Query::default();
        let plain_hash = egui::util::hash("");
        let query_str = if full {
            self.library.filter.query.trim()
        } else {
            sidebar_filter
        };
        let query_hash = egui::util::hash(query_str);
        let query = if !query_str.is_empty() {
            Query::new(query_str)
        } else {
            Query::default()
        };
        let mut scroll = ScrollArea::vertical()
            .id_salt(("conversations", full))
            .animated(t.motion)
            .max_height(max_height.max(1.))
            .auto_shrink([false, true]);
        if full && self.library.scroll_to_cursor && self.library.cursor.unwrap_or(0) == 0 {
            scroll = scroll.vertical_scroll_offset(0.);
        }
        ui.spacing_mut().scroll.dormant_handle_opacity = 0.42;
        scroll.show(ui, |ui| {
            ui.spacing_mut().item_spacing.y = shape::GAP;
            let width = (ui.available_width() - 6.).max(60.);
            for (i, row) in entries.iter().enumerate() {
                let first = previous != Some(row.group);
                let last = entries
                    .get(i + 1)
                    .is_none_or(|next| next.group != row.group);
                if first {
                    let (r, header) = ui.allocate_exact_size(
                        vec2(width, if i == 0 { 32. } else { 40. }),
                        Sense::hover(),
                    );
                    if ui.is_rect_visible(r) {
                        let group = tr(row.group.label());
                        header.widget_info(|| WidgetInfo::labeled(WidgetType::Label, true, group));
                        ui.painter().text(
                            r.left_bottom() + vec2(16., -16.),
                            Align2::LEFT_CENTER,
                            group,
                            type_scale::emphasized(type_scale::label_medium()),
                            t.muted,
                        );
                    }
                    previous = Some(row.group);
                }
                let (_, r) = ui.allocate_space(vec2(width, height(row, full)));
                let cursor = full && self.library.cursor == Some(i);
                if cursor && self.library.scroll_to_cursor && i > 0 {
                    ui.scroll_to_rect(r, None);
                }
                // Visible rows and one neighbor on each side get hit targets.
                let chosen = row.id == self.session;
                let children = if chosen {
                    !self.conversation.agents().is_empty()
                } else {
                    row.has_subagents
                };
                if !(ui.is_rect_visible(r.expand2(vec2(0., r.height() + 42.)))
                    || (chosen && children && self.threads.expanded))
                {
                    continue;
                }
                let can_open = self.can_open_row(row);
                // Quiet ink, no hover: the row must not look ready to open.
                let held = !can_open && !chosen && self.looks_unavailable(row);
                let quiet = |ink: Color32| {
                    if held {
                        t.text.gamma_multiply(0.38)
                    } else {
                        ink
                    }
                };
                let is_running = row.running || (chosen && self.conversation.busy());
                let id = ui.id().with(("row", &row.id));
                let options = !row.id.starts_with('@');
                let more_id = id.with("more");
                let popup_id = design::motion::menu_id(more_id);
                design::motion::watch_hover_rect(ui, r);
                let row_hovered = ui.rect_contains_pointer(r);
                let row_focused = ui.memory(|m| m.has_focus(id) || m.has_focus(more_id));
                let menu_open = design::motion::is_menu_open(ui.ctx(), popup_id);
                let show_more = options && (full || row_hovered || row_focused || menu_open);
                let more_presence = if options {
                    design::motion::Presence::sample(
                        ui.ctx(),
                        more_id.with("presence"),
                        show_more,
                        t.motion,
                        design::motion::PresenceSpec::FAST,
                    )
                } else {
                    design::motion::Presence::HIDDEN
                };
                let mut hit = r;
                if children {
                    hit.min.x += 48.;
                }
                if show_more {
                    hit.max.x -= 48.;
                }
                let response = ui.interact(hit, id, Sense::click());
                if response.gained_focus() && options && !show_more {
                    design::motion::request_repaint_if_visible(ui.ctx(), None);
                }
                let trigger_menu = options
                    && (response.secondary_clicked()
                        || (response.has_focus()
                            && ui.input_mut(|i| i.consume_key(Modifiers::SHIFT, Key::F10))));
                if trigger_menu {
                    design::motion::open_menu(ui.ctx(), popup_id);
                }
                let data = details(row, full);
                let mut label = tooltip(row, &data);
                if is_running {
                    label.push('\n');
                    label.push_str(tr("Running"));
                }
                if !can_open {
                    label.push('\n');
                    label.push_str(self.navigation_hint());
                }
                let selected = if full { cursor } else { chosen };
                response.widget_info(|| {
                    WidgetInfo::selected(
                        WidgetType::SelectableLabel,
                        response.enabled() && can_open,
                        selected,
                        &label,
                    )
                });
                if !can_open {
                    ui.ctx()
                        .accesskit_node_builder(id, |node| node.set_disabled());
                }
                let p = ui.painter();
                if full {
                    let mut state = Interaction::sample(&response, t);
                    if held {
                        (state.hover, state.press) = (0., 0.);
                    }
                    let radius = if selected {
                        CornerRadius::same(shape::LARGE)
                    } else {
                        state.list_radius(first, last)
                    };
                    let ink = if selected { t.on_accent } else { t.text };
                    p.rect_filled(r, radius, if selected { t.accent } else { t.container });
                    state.paint(p, r, radius, ink, if selected { ink } else { t.primary });
                } else if held {
                    Interaction {
                        hover: 0.,
                        press: 0.,
                        focused: response.has_focus(),
                    }
                    .paint(p, r, 20.into(), t.primary, t.primary);
                } else {
                    workspace::paint_history_selection(&response, r, p, t, selected);
                }
                let text = if selected { t.on_accent } else { quiet(t.text) };
                let supporting = if selected {
                    t.on_accent
                } else {
                    quiet(t.muted)
                };
                let icon = if selected {
                    design::filled_symbol(24.)
                } else {
                    design::symbol(20.)
                };
                let line = if r.height() >= 88. {
                    24.
                } else {
                    r.height() / 2.
                };
                if !children {
                    p.text(
                        r.min + vec2(28., line),
                        Align2::CENTER_CENTER,
                        glyph(row),
                        icon,
                        if selected {
                            text
                        } else if row.pinned {
                            quiet(t.primary)
                        } else {
                            quiet(t.muted)
                        },
                    );
                }
                let right_pad = if show_more { 4. } else { 12. };
                let running_pad = if is_running { 22. } else { 0. };
                let content = Rect::from_min_max(
                    r.min + vec2(50., 0.),
                    pos2(
                        (hit.max.x - right_pad - running_pad).max(r.min.x + 50.),
                        hit.max.y,
                    ),
                );
                if is_running && ui.is_rect_visible(r) {
                    let center = pos2(hit.max.x - right_pad - 7., r.top() + line);
                    let ink = if selected { t.on_accent } else { t.primary };
                    paint_running_indicator(ui, t.motion, center, ink);
                }
                let snippet = row.snippet.as_deref().filter(|_| full);
                let mut y = match (data.is_empty(), snippet) {
                    (false, Some(_)) => 22.,
                    (false, None) | (true, Some(_)) => r.height() * 0.5 - 10.,
                    _ => r.height() * 0.5,
                };
                let face = if full {
                    type_scale::title_medium()
                } else if selected || row.draft {
                    type_scale::emphasized(type_scale::title_small())
                } else {
                    type_scale::body_medium()
                };
                let draw = |y: f32,
                            raw: &str,
                            face: FontId,
                            color: Color32,
                            terms_hash: u64,
                            terms: &Query| {
                    if !ui.is_rect_visible(content) {
                        return;
                    }
                    if let Some(line) = excerpt::fit_cached(
                        p,
                        raw,
                        terms_hash,
                        terms,
                        content.width(),
                        face,
                        color,
                        t.match_colors(selected),
                    ) {
                        let at = pos2(content.left(), content.top() + y - line.size().y * 0.5);
                        p.galley(at, line, color);
                    }
                };
                draw(y, name(row), face, text, query_hash, &query);
                if let Some(snippet) = snippet {
                    y += 22.;
                    draw(
                        y,
                        snippet,
                        type_scale::body_medium(),
                        supporting,
                        query_hash,
                        &query,
                    );
                }
                draw(
                    y + 20.,
                    &data,
                    if row.cwd.is_some() && !row.managed {
                        type_scale::label_large()
                    } else {
                        type_scale::label_medium()
                    },
                    supporting,
                    plain_hash,
                    &plain,
                );
                if response.clicked() {
                    pick = Some(i);
                }
                if children && self.agent_disclosure(ui, id, r, chosen, can_open, supporting) {
                    if chosen {
                        self.threads.expanded = !self.threads.expanded;
                    } else {
                        pick = Some(i);
                        expand = can_open;
                    }
                }
                if more_presence.mounted
                    || trigger_menu
                    || design::motion::is_menu_mounted(ui.ctx(), popup_id)
                {
                    let more = Rect::from_min_max(pos2(r.right() - 48., r.top()), r.max);
                    self.more_actions(ui, row, more, &response, more_presence);
                }
                response
                    .on_hover_cursor(if can_open {
                        CursorIcon::PointingHand
                    } else {
                        CursorIcon::NotAllowed
                    })
                    .on_hover_text(label);
                if chosen && children && self.threads.expanded {
                    child = ui
                        .push_id(id.with("children"), |ui| self.agent_list(ui))
                        .inner;
                }
            }
            if filtered {
                messages = self.search_messages_button(ui, width);
            }
        });
        if full {
            self.library.scroll_to_cursor = false;
        }
        if messages {
            self.search_messages(ui.input(|i| i.time));
        } else if let Some(n) = child {
            self.open_agent(n, true);
        } else if let Some(i) = pick {
            if full {
                self.library.cursor = Some(i);
            }
            if expand {
                let row = &entries[i];
                self.threads.expand_on_attach = Some(row.id.clone());
                self.library.reveal = None;
                self.resume(ui.ctx(), &row.id, row.cwd.clone());
            } else {
                self.select_result(ui.ctx(), &entries[i]);
            }
        }
    }
}

fn paint_running_indicator(ui: &Ui, motion: bool, center: Pos2, ink: Color32) {
    let p = ui.painter();
    if !motion {
        p.circle_stroke(center, 5.5, Stroke::new(1.5_f32, ink.gamma_multiply(0.55)));
        p.circle_filled(center, 2.5, ink);
        return;
    }
    design::motion::request_repaint_if_visible(ui.ctx(), Some(Duration::from_millis(45)));
    let time = ui.input(|i| i.time);
    let spin = (time * 3.2).rem_euclid(std::f64::consts::TAU) as f32;
    let sweep_wave = 0.5 - 0.5 * (time * 2.4).cos() as f32;
    let span = egui::lerp(0.9..=4.2, sweep_wave);
    let start = spin + egui::lerp(0.0..=1.1, sweep_wave);

    p.circle_stroke(center, 5.6, Stroke::new(1.2_f32, ink.gamma_multiply(0.18)));

    const STEPS: usize = 20;
    let radius = 5.6;
    let mut points = [Pos2::ZERO; STEPS + 1];
    for (step, slot) in points.iter_mut().enumerate() {
        let angle = start + span * (step as f32 / STEPS as f32);
        *slot = center + Vec2::angled(angle) * radius;
    }
    let stroke = Stroke::new(1.9_f32, ink);
    p.add(Shape::line(points.to_vec(), stroke));
    p.circle_filled(points[0], 0.95, ink);
    p.circle_filled(points[STEPS], 0.95, ink);
    let core = 2.0 + 0.55 * (time * 4.5).sin() as f32;
    p.circle_filled(center, core, ink);
}

#[cfg(test)]
mod motion_tests {
    use super::*;

    #[test]
    fn running_activities_observe_local_and_remote_changes_without_rebuilding_unchanged_rows() {
        let ctx = Context::default();
        design::fonts(&ctx);
        let (bridge, mut peer) = bridge::fixture::pair();
        let mut app = Desktop::with_bridge(&ctx, None, bridge, Preferences::default());
        app.online = true;
        app.session = "local".into();
        app.library.set_running("local", true);
        assert!(app.library.is_running("local"));
        assert!(!app.library.has_background_running("local"));
        let page = |running| {
            json!({"snapshot":"snapshot1", "total":1, "next_offset":null,
            "sessions":[{"session_id":"remote", "title":"Remote", "cwd":null, "running":running}]})
        };
        app.refresh_sessions();
        let (id, _, _) = peer.next().unwrap();
        app.library_reply(id, Ok(page(true)));
        assert!(app.library.has_background_running("local"));
        let previous = app.library.recent.clone();
        let poll = |app: &mut Desktop, time| {
            let _ = ctx.run(
                RawInput {
                    time: Some(time),
                    ..Default::default()
                },
                |ctx| app.poll_running_library(ctx),
            );
        };
        poll(&mut app, 0.);
        assert!(peer.next().is_none());
        poll(&mut app, 4.);
        let (id, _, params) = peer.next().unwrap();
        assert_eq!(params["if_activity_snapshot"], "snapshot1");
        app.library_reply(id, Ok(json!({"activity_unchanged":true})));
        assert!(Arc::ptr_eq(&previous, &app.library.recent));
        assert!(app.library.is_running("remote"));
        poll(&mut app, 8.);
        let (id, _, _) = peer.next().unwrap();
        // A user refresh that overlaps a pending poll must still read all metadata.
        app.refresh_sessions();
        app.library_reply(id, Ok(json!({"activity_unchanged":true})));
        let (id, _, params) = peer.next().unwrap();
        assert!(params.get("if_activity_snapshot").is_none());
        app.library_reply(id, Ok(page(false)));
        assert!(!app.library.has_background_running("local"));
        assert!(app.library.is_running("local"));
        poll(&mut app, 12.);
        assert!(peer.next().is_none());
        app.library.disconnected();
        assert!(!app.library.has_running());
        assert!(app.library.activity_snapshot.is_none());
    }

    #[test]
    fn minimized_window_skips_running_poll_and_spinner_repaints() {
        let ctx = Context::default();
        design::fonts(&ctx);
        let (bridge, _peer) = bridge::fixture::pair();
        let mut app = Desktop::with_bridge(&ctx, None, bridge, Preferences::default());
        app.online = true;
        app.theme.motion = true;
        app.library.set_running("bg-1", true);

        // Warm up initial pass so viewport repaint output reflects only our minimized frame.
        let _ = ctx.run(
            RawInput {
                time: Some(0.5),
                ..Default::default()
            },
            |_| {},
        );
        let mut raw = RawInput {
            time: Some(1.0),
            ..Default::default()
        };
        raw.viewports.entry(ViewportId::ROOT).or_default().minimized = Some(true);
        let out = ctx.run(raw, |ctx| {
            app.poll_running_library(ctx);
            CentralPanel::default().show(ctx, |ui| {
                paint_running_indicator(ui, true, pos2(20., 20.), Color32::WHITE);
            });
        });
        assert!(app.library.running_poll_at.is_none());
        assert!(out
            .viewport_output
            .get(&ViewportId::ROOT)
            .is_some_and(|v| v.repaint_delay > Duration::from_secs(1)));
    }

    #[test]
    fn sidebar_filter_cache_reuses_filtered_arc_until_query_or_recent_changes() {
        let ctx = Context::default();
        design::fonts(&ctx);
        let (bridge, _peer) = bridge::fixture::pair();
        let mut app = Desktop::with_bridge(&ctx, None, bridge, Preferences::default());
        app.library.set_running("r1", true);
        app.library.sidebar_query = "r1".into();

        let ptr = |ctx: &Context, app: &mut Desktop| {
            let _ = ctx.run(Default::default(), |ctx| {
                CentralPanel::default().show(ctx, |ui| {
                    app.rows(ui, false, 300.);
                });
            });
            ctx.data(|d| {
                d.get_temp::<SidebarFilterCache>(Id::new("kepik.sidebar_filter_cache"))
                    .map(|c| Arc::as_ptr(&c.filtered) as *const () as usize)
            })
        };

        let first = ptr(&ctx, &mut app).expect("cached sidebar rows");
        let second = ptr(&ctx, &mut app).expect("reused sidebar rows");
        assert_eq!(first, second);

        app.library.sidebar_query = "other".into();
        let third = ptr(&ctx, &mut app).expect("invalidated on query change");
        assert_ne!(first, third);
    }
}
