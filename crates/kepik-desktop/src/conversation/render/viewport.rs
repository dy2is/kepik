//! One measured entry per displayed row or tool group. A stable history
//! needs two range skips around the viewport, regardless of its length.
use super::{burst_summary, is_burst_eligible, Row};
use crate::conversation::DisplayOptions;
use egui::{vec2, Rect, Ui};

#[derive(Clone, Copy, Default, PartialEq, Eq)]
pub(super) enum PrevRow {
    #[default]
    None,
    User,
    Assistant,
    BurstOrActivity,
    Notice,
}

/// Restore the same spacing and queue labels after a skip as after painting.
#[derive(Clone, Copy, Default)]
pub(super) struct RowState {
    pub prev_row: PrevRow,
    pub prev_activity: bool,
    pub trailing: f32,
    /// Space to leave above the answer to the question just drawn.
    pub answer_gap: f32,
    pub busy: bool,
}

pub(super) struct Burst {
    pub count: usize,
    pub summary: String,
}

pub(super) struct CachedRow {
    pub end: usize,
    pub burst: Option<Box<Burst>>,
    pub last_activity: bool,
    bottom: f32,
    after: RowState,
}

pub(super) fn hidden(row: &Row, reasoning: bool) -> bool {
    matches!(
        row,
        Row::Error {
            superseded: true,
            ..
        }
    ) || (!reasoning && matches!(row, Row::Summary { .. }))
        || matches!(row, Row::Assistant(s) if s.is_empty())
}

fn eligible(row: &Row) -> bool {
    matches!(row, Row::Activity(item) if is_burst_eligible(item))
}

impl CachedRow {
    fn new(rows: &[Row], start: usize, options: DisplayOptions) -> Self {
        let mut end = start + 1;
        let mut burst = None;
        let mut last_activity = false;
        if matches!(rows[start], Row::Activity(_)) {
            if !options.expand_tools && eligible(&rows[start]) {
                let mut count = 1;
                while let Some(row) = rows.get(end) {
                    if eligible(row) {
                        count += 1;
                    } else if !hidden(row, options.reasoning) {
                        break;
                    }
                    end += 1;
                }
                if count > 1 {
                    burst = Some(Box::new(Burst {
                        count,
                        summary: burst_summary(&rows[start..end], count),
                    }));
                }
            }
            if burst.is_none() {
                // A following group starts a separate surface. Look ahead
                // only to its second member, without allocating an index list.
                let mut next = rows[end..]
                    .iter()
                    .filter(|row| !hidden(row, options.reasoning));
                let first = next.next();
                last_activity = !matches!(first, Some(Row::Activity(_)))
                    || (!options.expand_tools
                        && first.is_some_and(eligible)
                        && next.next().is_some_and(eligible));
            }
        }
        Self {
            end,
            burst,
            last_activity,
            bottom: 0.,
            after: RowState::default(),
        }
    }
}

#[derive(Clone, Copy, PartialEq, Eq)]
struct LayoutKey {
    width: u32,
    scale: u32,
    reasoning: bool,
    expand_tools: bool,
    french: bool,
    typeface: Option<u8>,
    body_size: Option<u32>,
}

// One additional width, with no row data, labels, or meshes. The entry
// grouping and post-row spacing state depend on the rows, not their width.
const MAX_SAVED_BOTTOMS: usize = 8192;

struct PreviousWidth {
    width: u32,
    bottoms: Box<[f32]>,
}

#[derive(Default)]
pub(in crate::conversation) struct LayoutCache {
    key: Option<LayoutKey>,
    remember_width: bool,
    previous: Option<PreviousWidth>,
    row_count: usize,
    dirty_from: Option<usize>,
    pub(super) entries: Vec<CachedRow>,
    #[cfg(test)]
    pub(super) culled_rows: usize,
    #[cfg(test)]
    pub(super) rendered_rows: usize,
    #[cfg(test)]
    pub(super) last_rendered: Option<usize>,
    #[cfg(test)]
    pub(super) skipped_ranges: usize,
    #[cfg(test)]
    pub(super) built_entries: usize,
}

impl LayoutCache {
    // Only the attached root gets a second width. A stack of child
    // conversations must not accumulate dormant height buffers.
    pub(in crate::conversation) fn for_attachment() -> Self {
        Self {
            remember_width: true,
            ..Self::default()
        }
    }

    #[cfg(test)]
    pub(super) fn height(&self) -> f32 {
        self.entries.last().map_or(0., |entry| entry.bottom)
    }

    pub(in crate::conversation) fn clear(&mut self) {
        self.previous = None;
        self.entries.clear();
        self.dirty_from = None;
        self.row_count = 0;
    }

    /// Coalesce structural mutations between frames. Text updates pin only
    /// their row and do not require a traversal or a cache invalidation.
    pub(in crate::conversation) fn invalidate_from(&mut self, from: usize) {
        self.previous = None;
        self.dirty_from = Some(self.dirty_from.map_or(from, |old| old.min(from)));
    }

    fn change_width(&mut self, old: u32, new: u32) {
        if let Some(saved) = &mut self.previous {
            if saved.width == new && saved.bottoms.len() == self.entries.len() {
                for (entry, bottom) in self.entries.iter_mut().zip(saved.bottoms.iter_mut()) {
                    std::mem::swap(&mut entry.bottom, bottom);
                }
                saved.width = old;
                return;
            }
        }
        self.previous = Some(PreviousWidth {
            width: old,
            bottoms: self.entries.iter().map(|row| row.bottom).collect(),
        });
        self.entries.clear();
    }

    pub(super) fn sync(
        &mut self,
        ui: &Ui,
        width: f32,
        options: DisplayOptions,
        len: usize,
        pinned: bool,
    ) {
        let key = LayoutKey {
            width: width.to_bits(),
            scale: ui.ctx().pixels_per_point().to_bits(),
            reasoning: options.reasoning,
            expand_tools: options.expand_tools,
            french: crate::preferences::locale::is_french(),
            typeface: crate::preferences::typeface_key(ui.ctx()),
            body_size: ui
                .style()
                .text_styles
                .get(&egui::TextStyle::Body)
                .map(|f| f.size.to_bits()),
        };
        if pinned {
            self.previous = None;
        }
        if let Some(old) = self.key.replace(key).filter(|old| *old != key) {
            if self.remember_width
                && !pinned
                && self.dirty_from.is_none()
                && self.row_count == len
                && (1..=MAX_SAVED_BOTTOMS).contains(&self.entries.len())
                && key
                    == (LayoutKey {
                        width: key.width,
                        ..old
                    })
            {
                self.change_width(old.width, key.width);
            } else {
                self.clear();
            }
        }
        if len != self.row_count {
            self.invalidate_from(self.row_count.min(len));
            self.row_count = len;
        }
        if let Some(from) = self.dirty_from.take() {
            let mut keep = self.entries.partition_point(|entry| entry.end <= from);
            // A new receipt can join its preceding tool. That can in turn
            // change the rounded end and spacing of the tool before the pair.
            for _ in 0..2 {
                if keep == 0 || self.entries[keep - 1].after.prev_row != PrevRow::BurstOrActivity {
                    break;
                }
                keep -= 1;
            }
            self.entries.truncate(keep);
        }
    }

    pub(super) fn begin(&mut self, ui: &Ui, viewport: Rect) -> LayoutPass<'_> {
        LayoutPass {
            cache: self,
            origin: ui.cursor().top(),
            viewport: viewport.expand(400.),
            slot: 0,
            old_bottom: 0.,
        }
    }
}

pub(super) struct LayoutPass<'a> {
    cache: &'a mut LayoutCache,
    origin: f32,
    viewport: Rect,
    slot: usize,
    old_bottom: f32,
}

impl LayoutPass<'_> {
    /// Positions from `slot` onward still belong to the previous frame. Only
    /// an actual height change (e.g. disclosure) requires moving that suffix.
    pub fn skip(&mut self, ui: &mut Ui, pin: usize) -> Option<(usize, RowState)> {
        let tail = &mut self.cache.entries[self.slot..];
        let first = tail.first()?;
        let top = ui.cursor().top() - self.origin;
        let shift = top - self.old_bottom;
        let count = if top > self.viewport.bottom() {
            tail.len()
        } else if first.bottom + shift < self.viewport.top() {
            tail.partition_point(|row| row.bottom + shift < self.viewport.top())
        } else {
            return None;
        };
        let count = if tail[count - 1].end > pin {
            tail[..count].partition_point(|row| row.end <= pin)
        } else {
            count
        };
        if count == 0 {
            return None;
        }
        let last = &tail[count - 1];
        let height = last.bottom - self.old_bottom;
        let result = (last.end, last.after);
        self.old_bottom = last.bottom;
        if shift != 0. {
            for row in &mut tail[..count] {
                row.bottom += shift;
            }
        }
        // Every rendered entry uses one push_id scope. Preserve the same
        // auto IDs so scrolling does not transfer focus or motion state.
        let spacing = ui.spacing().item_spacing.y;
        ui.allocate_space(vec2(ui.available_width(), (height - spacing).max(0.)));
        ui.skip_ahead_auto_ids(count - 1);
        self.slot += count;
        #[cfg(test)]
        {
            self.cache.culled_rows += count;
            self.cache.skipped_ranges += 1;
        }
        Some(result)
    }

    pub fn row(&mut self, rows: &[Row], index: usize, options: DisplayOptions) -> &CachedRow {
        #[cfg(test)]
        {
            self.cache.last_rendered = Some(index);
        }
        if self.slot == self.cache.entries.len() {
            self.cache
                .entries
                .push(CachedRow::new(rows, index, options));
            #[cfg(test)]
            {
                self.cache.built_entries += 1;
            }
        }
        &self.cache.entries[self.slot]
    }

    pub fn record(&mut self, ui: &Ui, after: RowState) {
        let row = &mut self.cache.entries[self.slot];
        self.old_bottom = row.bottom;
        row.bottom = ui.cursor().top() - self.origin;
        if self.old_bottom != 0. && row.bottom != self.old_bottom {
            self.cache.previous = None;
        }
        row.after = after;
        self.slot += 1;
        #[cfg(test)]
        {
            self.cache.rendered_rows += 1;
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn previous_width_is_bounded_and_only_for_unchanged_root_history() {
        let ctx = egui::Context::default();
        let _ = ctx.run(egui::RawInput::default(), |ctx| {
            egui::CentralPanel::default().show(ctx, |ui| {
                let options = DisplayOptions::default();
                let measure = |root, len| {
                    let mut cache = if root {
                        LayoutCache::for_attachment()
                    } else {
                        LayoutCache::default()
                    };
                    let entries = || {
                        (1..=len).map(|end| CachedRow {
                            end,
                            burst: None,
                            last_activity: false,
                            bottom: 20. * end as f32,
                            after: RowState::default(),
                        })
                    };
                    cache.sync(ui, 410., options, len, false);
                    cache.entries.extend(entries());
                    cache.sync(ui, 660., options, len, false);
                    cache.entries.extend(entries());
                    cache
                };
                assert!(measure(false, 8).previous.is_none(), "agent stack");
                assert!(measure(true, MAX_SAVED_BOTTOMS + 1).previous.is_none());
                assert_eq!(
                    measure(true, MAX_SAVED_BOTTOMS)
                        .previous
                        .unwrap()
                        .bottoms
                        .len(),
                    MAX_SAVED_BOTTOMS
                );
                let mut changed = measure(true, 8);
                changed.invalidate_from(2);
                assert!(changed.previous.is_none());
                let mut pinned = measure(true, 8);
                pinned.sync(ui, 660., options, 8, true);
                assert!(pinned.previous.is_none());
                let mut appended = measure(true, 8);
                appended.sync(ui, 660., options, 9, false);
                assert!(appended.previous.is_none());
                let mut translated = measure(true, 8);
                // Simulate the prior language without altering the global locale.
                translated.key.as_mut().unwrap().french ^= true;
                translated.sync(ui, 410., options, 8, false);
                assert!(translated.previous.is_none());
                let mut resized = measure(true, 8);
                resized.key.as_mut().unwrap().scale = 2.5_f32.to_bits();
                resized.sync(ui, 410., options, 8, false);
                assert!(resized.previous.is_none());
            });
        });
    }

    #[test]
    fn range_skips_preserve_widget_ids_and_propagate_a_pinned_height_change() {
        let ctx = egui::Context::default();
        let rows: [Row; 7] = std::array::from_fn(|_| Row::User(String::new()));
        // All rows are outside the viewport. The first frame still has to
        // measure them, then one disclosure grows between two skipped ranges.
        let viewport = Rect::from_min_size(egui::pos2(0., 1000.), vec2(200., 100.));
        let paint = |cache: &mut LayoutCache, enlarge: bool| {
            let mut end = None;
            let _ = ctx.run(egui::RawInput::default(), |ctx| {
                egui::CentralPanel::default().show(ctx, |ui| {
                    let mut pass = cache.begin(ui, viewport);
                    let mut i = 0;
                    while i < rows.len() {
                        let pin = if enlarge && i <= 3 { 3 } else { usize::MAX };
                        if let Some((next, _)) = pass.skip(ui, pin) {
                            i = next;
                            continue;
                        }
                        pass.row(&rows, i, DisplayOptions::default());
                        ui.push_id(i, |ui| {
                            let height = if enlarge && i == 3 { 37. } else { 20. };
                            ui.allocate_space(vec2(32., height));
                        });
                        pass.record(ui, RowState::default());
                        i += 1;
                    }
                    end = Some((ui.next_auto_id(), ui.cursor().top()));
                });
            });
            end.unwrap()
        };
        let mut cache = LayoutCache::default();
        let (id, y) = paint(&mut cache, false);
        let initial_height = cache.height();
        cache.rendered_rows = 0;
        assert_eq!(paint(&mut cache, true), (id, y + 17.));
        assert_eq!(cache.rendered_rows, 1);
        assert_eq!(cache.height(), initial_height + 17.);
        assert_eq!(paint(&mut cache, false), (id, y + 17.));
        assert_eq!(cache.rendered_rows, 1);
    }
}
