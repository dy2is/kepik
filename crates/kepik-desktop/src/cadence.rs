//! Bound native redraws to what the display can show, coalesce high-rate pointer
//! streams, and skip redundant OpenGL redraws when pointer movement cannot alter
//! any visible hover state, cursor icon, tooltip, or animation.
//!
//! There is no periodic timer: eframe owns all wakeups and sleeps indefinitely
//! on a quiet window.
use crate::design::motion::{is_any_menu_open, with_hover_registry, MascotWatch};
use egui::{Context, LayerId, Pos2};
use std::f32::consts::{PI, TAU};
use std::time::{Duration, Instant};

struct Cadence {
    interval: Duration,
    next: Option<Instant>,
}

impl Cadence {
    fn new(millihertz: Option<u32>) -> Self {
        // Windows also reports 1 Hz to mean the hardware default.
        let rate = millihertz.filter(|rate| *rate > 1_000).unwrap_or(60_000);
        Self {
            interval: Duration::from_secs_f64(1000. / f64::from(rate)),
            next: None,
        }
    }

    /// Early redraws share one deadline, even during an uninterrupted burst.
    /// Never push the deadline out on every event or the last frame can starve.
    fn defer_until(&mut self, now: Instant) -> Option<Instant> {
        if let Some(next) = self.next.filter(|next| *next > now) {
            return Some(next);
        }
        // Timer resolution is finite. Carry small scheduling errors forward
        // to avoid gradually losing frames, but never catch up after a stall.
        let base = self
            .next
            .filter(|last| now.duration_since(*last) < self.interval / 2);
        self.next = Some(base.unwrap_or(now) + self.interval);
        None
    }
}

fn mascot_state(
    ctx: &Context,
    top_layer: Option<LayerId>,
    watch: MascotWatch,
    pos: Pos2,
) -> (bool, bool, u8) {
    let local_pos = ctx
        .layer_transform_from_global(watch.layer_id)
        .map_or(pos, |t| t * pos);
    let inside_scene = top_layer == Some(watch.layer_id) && watch.scene_rect.contains(local_pos);
    if !inside_scene {
        return (false, false, 255);
    }
    let quills = local_pos.distance(watch.center) < 100. * watch.scale;
    let star = local_pos.distance(watch.center) < 96. * watch.scale;
    let delta = local_pos - watch.eye;
    let sector = if delta.length_sq() < 1e-4 {
        254
    } else {
        // 16 directional steps (~22.5 deg, ~0.38 px on the 1 px eye glint orbit)
        // keeps gaze tracking smooth while avoiding redundant OpenGL presents on
        // sub-pixel pointer jitter across empty canvas.
        let norm = (delta.y.atan2(delta.x) + PI) / TAU;
        ((norm * 16.0).floor() as i32).rem_euclid(16) as u8
    };
    (quills, star, sector)
}

/// Decision for a single `CursorMoved` event when no mouse button is held.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum PointerGateDecision {
    /// Visual state cannot change: defer cursor position without scheduling a redraw.
    Defer,
    /// Visual state may change: deliver at display cadence.
    Repaint,
}

/// Track membership of the painted hit regions. These are frozen until
/// the next paint. Checking a new position needs no widget IDs or hashing.
#[derive(Default)]
struct HoverGate {
    last_painted_pos: Option<Pos2>,
    pointer_down: bool,
    bypass: bool,
    screen: Option<egui::Rect>,
    top_layer: Option<LayerId>,
    mascot: Option<(MascotWatch, (bool, bool, u8))>,
    regions: Vec<(egui::Rect, bool)>,
    continuous: Vec<egui::Rect>,
    layers: Vec<LayerId>,
}

impl HoverGate {
    fn on_cursor_moved(&mut self, ctx: &Context, pos: Pos2) -> PointerGateDecision {
        let (Some(previous), Some(screen)) = (self.last_painted_pos, self.screen) else {
            return PointerGateDecision::Repaint;
        };
        if self.pointer_down
            || self.bypass
            || self.continuous.iter().any(|r| r.contains(pos))
            || crate::chrome::edge_cursor(screen, pos)
                != crate::chrome::edge_cursor(screen, previous)
            || ctx.layer_id_at(pos) != self.top_layer
            || self
                .regions
                .iter()
                .any(|(rect, inside)| rect.contains(pos) != *inside)
            || self.mascot.is_some_and(|(watch, state)| {
                mascot_state(ctx, self.top_layer, watch, pos) != state
            })
        {
            PointerGateDecision::Repaint
        } else {
            PointerGateDecision::Defer
        }
    }

    fn after_paint(&mut self, ctx: &Context) {
        // The newest OS position can still be deferred. Compare future moves
        // against the position actually used to draw the controls.
        self.last_painted_pos = ctx.input(|i| i.pointer.hover_pos());
        let Some(pos) = self.last_painted_pos else {
            return;
        };
        self.bypass = ctx.is_using_pointer()
            || ctx.dragged_id().is_some()
            || ctx.is_popup_open()
            || is_any_menu_open(ctx)
            || ctx.viewport(|v| !v.prev_pass.tooltips.widget_tooltips.is_empty());
        if self.bypass {
            return;
        }
        self.screen = Some(ctx.screen_rect());
        self.top_layer = ctx.layer_id_at(pos);
        self.regions.clear();
        self.continuous.clear();
        self.layers.clear();
        let radius = ctx.style().interaction.interact_radius;
        ctx.viewport(|v| self.layers.extend(v.prev_pass.widgets.layer_ids()));
        for &layer in &self.layers {
            // Resolve transforms before entering viewport's context lock.
            let transform = ctx.layer_transform_to_global(layer);
            ctx.viewport(|v| {
                for widget in v.prev_pass.widgets.get_layer(layer) {
                    if !widget.interact_rect.is_positive() {
                        continue;
                    }
                    for rect in [widget.interact_rect, widget.interact_rect.expand(radius)] {
                        let rect = transform.map_or(rect, |t| t * rect);
                        self.regions.push((rect, rect.contains(pos)));
                    }
                }
            });
        }
        with_hover_registry(ctx, |reg| {
            let global = |layer, rect| {
                ctx.layer_transform_to_global(layer)
                    .map_or(rect, |t| t * rect)
            };
            for &(layer, rect) in &reg.watch_rects {
                if self.top_layer == Some(layer) {
                    let rect = global(layer, rect);
                    self.regions.push((rect, rect.contains(pos)));
                }
            }
            for &(layer, rect) in &reg.continuous_rects {
                let rect = global(layer, rect);
                self.bypass |= rect.contains(pos);
                self.continuous.push(rect);
            }
            self.mascot = reg
                .mascot
                .map(|watch| (watch, mascot_state(ctx, self.top_layer, watch, pos)));
        });
    }

    fn clear_pointer(&mut self) {
        self.last_painted_pos = None;
    }

    fn finish_frame(&mut self, ctx: &Context, deferred: Option<Pos2>) -> bool {
        self.after_paint(ctx);
        // A button may have appeared under the parked cursor during layout.
        deferred.is_some_and(|p| self.on_cursor_moved(ctx, p) == PointerGateDecision::Repaint)
    }
}
#[cfg(any(windows, target_os = "linux", target_os = "macos"))]
fn push_coalesced_pointer(
    pending: &mut Vec<(winit::window::WindowId, winit::event::WindowEvent)>,
    id: winit::window::WindowId,
    event: winit::event::WindowEvent,
    pointer_down: bool,
) {
    use winit::event::{MouseScrollDelta, WindowEvent};
    if !pointer_down {
        // A leave immediately followed by re-entry between frames does not
        // change hover state. Never merge across a wheel or button event.
        if let WindowEvent::CursorEntered { device_id } = &event {
            if matches!(pending.last(), Some((window, WindowEvent::CursorLeft { device_id: last })) if *window == id && last == device_id)
            {
                pending.pop();
                return;
            }
        }
        if let WindowEvent::CursorMoved { .. } = event {
            if let Some((last_id, last_ev)) = pending.last_mut() {
                if *last_id == id && matches!(last_ev, WindowEvent::CursorMoved { .. }) {
                    *last_ev = event;
                    return;
                }
            }
        }
    }
    if let WindowEvent::MouseWheel {
        device_id,
        delta,
        phase,
    } = event
    {
        if let Some((
            last_id,
            WindowEvent::MouseWheel {
                device_id: last_dev,
                delta: last_delta,
                phase: last_phase,
            },
        )) = pending.last_mut()
        {
            if *last_id == id && *last_dev == device_id && *last_phase == phase {
                match (last_delta, delta) {
                    (MouseScrollDelta::LineDelta(lx, ly), MouseScrollDelta::LineDelta(dx, dy)) => {
                        *lx += dx;
                        *ly += dy;
                        return;
                    }
                    (MouseScrollDelta::PixelDelta(lp), MouseScrollDelta::PixelDelta(dp)) => {
                        lp.x += dp.x;
                        lp.y += dp.y;
                        return;
                    }
                    _ => {}
                }
            }
        }
        pending.push((
            id,
            WindowEvent::MouseWheel {
                device_id,
                delta,
                phase,
            },
        ));
        return;
    }
    pending.push((id, event));
}

#[cfg(any(windows, target_os = "linux", target_os = "macos"))]
pub(super) fn run(
    name: &str,
    options: eframe::NativeOptions,
    create: eframe::AppCreator<'_>,
) -> eframe::Result {
    use eframe::UserEvent;
    use std::cell::OnceCell;
    #[cfg(windows)]
    use windows::Win32::{
        Foundation::HWND,
        Graphics::Gdi::{MonitorFromWindow, HMONITOR, MONITOR_DEFAULTTONEAREST},
    };
    use winit::{
        application::ApplicationHandler,
        event::{ElementState, StartCause, WindowEvent},
        event_loop::{ActiveEventLoop, DeviceEvents, EventLoop},
        window::WindowId,
    };
    #[cfg(windows)]
    use winit::{
        platform::windows::MonitorHandleExtWindows,
        raw_window_handle::{HasWindowHandle, RawWindowHandle},
    };

    struct Surface {
        ctx: egui::Context,
        #[cfg(windows)]
        hwnd: Option<HWND>,
    }

    struct Window<'a> {
        app: eframe::EframeWinitApplication<'a>,
        surface: &'a OnceCell<Surface>,
        #[cfg(windows)]
        monitor: Option<HMONITOR>,
        pending: Vec<(WindowId, WindowEvent)>,
        deferred_cursor: Option<(WindowId, WindowEvent)>,
        cursor_in_flight: bool,
        hover_gate: HoverGate,
        cadence: Cadence,
    }

    impl Window<'_> {
        #[cfg(windows)]
        fn update_display(&mut self, el: &ActiveEventLoop, force: bool) {
            // SAFETY: Eframe owns the root window on this event loop thread.
            // The handle is used only while processing live window events.
            let current = self
                .surface
                .get()
                .and_then(|s| s.hwnd)
                .map(|hwnd| unsafe { MonitorFromWindow(hwnd, MONITOR_DEFAULTTONEAREST) });
            if !force && self.monitor == current {
                return;
            }
            self.monitor = current;
            let screen = current
                .and_then(|id| {
                    el.available_monitors()
                        .find(|m| m.hmonitor() == id.0 as isize)
                })
                .or_else(|| el.primary_monitor());
            self.cadence = Cadence::new(screen.and_then(|m| m.refresh_rate_millihertz()));
        }

        fn wake_at(&mut self, el: &ActiveEventLoop, when: Instant) {
            if let Some(surface) = self.surface.get() {
                self.app.user_event(
                    el,
                    UserEvent::RequestRepaint {
                        viewport_id: egui::ViewportId::ROOT,
                        when,
                        cumulative_pass_nr: surface.ctx.cumulative_pass_nr(),
                    },
                );
            }
        }

        fn flush_queued_inputs(&mut self, el: &ActiveEventLoop) {
            for (window, input) in self.pending.drain(..) {
                self.app.window_event(el, window, input);
            }
            if let Some((window, cursor)) = self.deferred_cursor.take() {
                self.cursor_in_flight = true;
                self.app.window_event(el, window, cursor);
            }
        }
    }

    impl ApplicationHandler<UserEvent> for Window<'_> {
        fn resumed(&mut self, el: &ActiveEventLoop) {
            self.app.resumed(el);
            #[cfg(windows)]
            self.update_display(el, true);
        }

        fn window_event(&mut self, el: &ActiveEventLoop, id: WindowId, event: WindowEvent) {
            // X11 sends raw axes alongside CursorMoved. egui-winit ignores
            // these, but flushing a deferred cursor here would wake every frame.
            #[cfg(target_os = "linux")]
            if matches!(event, WindowEvent::AxisMotion { .. }) {
                return;
            }

            if let WindowEvent::MouseInput { state, .. } = &event {
                self.hover_gate.pointer_down = *state == ElementState::Pressed;
            }

            if let WindowEvent::CursorMoved { position, .. } = &event {
                if let Some(surface) = self.surface.get() {
                    let ppp = surface.ctx.pixels_per_point().max(0.1);
                    let logical = egui::pos2(position.x as f32 / ppp, position.y as f32 / ppp);
                    if self.hover_gate.on_cursor_moved(&surface.ctx, logical)
                        == PointerGateDecision::Defer
                        && self.pending.is_empty()
                        && !self.cursor_in_flight
                    {
                        self.deferred_cursor = Some((id, event));
                        return;
                    }
                    // A fresher CursorMoved supersedes any previously deferred cursor.
                    self.deferred_cursor = None;
                    self.cursor_in_flight = true;
                }
            }

            // Preserve event order across scrolls, exits and clicks. A
            // queued leave must invalidate the signature even if painted later.
            if matches!(event, WindowEvent::CursorLeft { .. }) {
                self.deferred_cursor = None;
                self.hover_gate.clear_pointer();
            }
            if matches!(event, WindowEvent::MouseWheel { .. }) {
                if let Some(cursor) = self.deferred_cursor.take() {
                    self.pending.push(cursor);
                }
            }
            let pointer = matches!(
                event,
                WindowEvent::CursorMoved { .. }
                    | WindowEvent::CursorEntered { .. }
                    | WindowEvent::CursorLeft { .. }
                    | WindowEvent::MouseWheel { .. }
            );
            // Eframe asks the OS for a separate paint on each pointer event.
            // Coalesce high-rate moves/scrolls and deliver them together in order,
            // before any click or other input.
            if pointer && self.pending.len() < 256 && self.surface.get().is_some() {
                if let Some(when) = self.cadence.next.filter(|t| *t > Instant::now()) {
                    if self.pending.is_empty() {
                        self.wake_at(el, when);
                    }
                    push_coalesced_pointer(
                        &mut self.pending,
                        id,
                        event,
                        self.hover_gate.pointer_down,
                    );
                    return;
                }
            }

            if matches!(event, WindowEvent::RedrawRequested) {
                // Other platforms already pace frames through native vsync.
                if cfg!(windows) {
                    if let (Some(when), Some(_)) =
                        (self.cadence.defer_until(Instant::now()), self.surface.get())
                    {
                        self.wake_at(el, when);
                        return;
                    }
                }
                // Feeding an unchanged position back into egui here requests
                // another paint. At high polling rates this can self-sustain
                // indefinitely, even across a completely blank surface.
                for (window, input) in self.pending.drain(..) {
                    self.app.window_event(el, window, input);
                }
                self.app.window_event(el, id, event);
                self.cursor_in_flight = false;
                if let Some(surface) = self.surface.get() {
                    let deferred = match &self.deferred_cursor {
                        Some((_, WindowEvent::CursorMoved { position, .. })) => {
                            let ppp = surface.ctx.pixels_per_point().max(0.1);
                            Some(egui::pos2(position.x as f32 / ppp, position.y as f32 / ppp))
                        }
                        _ => None,
                    };
                    if self.hover_gate.finish_frame(&surface.ctx, deferred) {
                        self.flush_queued_inputs(el);
                    }
                }
                return;
            }

            // Flush any deferred cursor before clicks, wheel, focus, or other events
            // so egui sees the exact latest pointer coordinates first.
            if !matches!(
                event,
                WindowEvent::CursorMoved { .. } | WindowEvent::CursorLeft { .. }
            ) {
                self.flush_queued_inputs(el);
            } else {
                for (window, input) in self.pending.drain(..) {
                    self.app.window_event(el, window, input);
                }
            }

            match &event {
                #[cfg(windows)]
                WindowEvent::Moved(_) => self.update_display(el, false),
                #[cfg(windows)]
                WindowEvent::Focused(true) | WindowEvent::ScaleFactorChanged { .. } => {
                    self.update_display(el, true);
                }
                WindowEvent::Focused(false) => {
                    self.deferred_cursor = None;
                    self.hover_gate.clear_pointer();
                    self.hover_gate.pointer_down = false;
                    self.cadence.next = None;
                }
                _ if pointer => {}
                // Resizes require synchronous presentation on Windows. Do
                // not defer clicks, focus changes, keyboard input or close.
                _ => self.cadence.next = None,
            }
            self.app.window_event(el, id, event);
        }

        fn user_event(&mut self, el: &ActiveEventLoop, mut event: UserEvent) {
            if let UserEvent::RequestRepaint { when, .. } = &mut event {
                if let Some(next) = self.cadence.next {
                    *when = (*when).max(next);
                }
            }
            self.app.user_event(el, event);
        }

        fn new_events(&mut self, el: &ActiveEventLoop, cause: StartCause) {
            self.app.new_events(el, cause);
        }

        fn about_to_wait(&mut self, el: &ActiveEventLoop) {
            self.app.about_to_wait(el);
        }

        fn suspended(&mut self, el: &ActiveEventLoop) {
            self.app.suspended(el);
        }

        fn exiting(&mut self, el: &ActiveEventLoop) {
            self.app.exiting(el);
        }

        fn memory_warning(&mut self, el: &ActiveEventLoop) {
            self.app.memory_warning(el);
        }
    }

    let event_loop = EventLoop::<UserEvent>::with_user_event().build()?;
    // Kepik uses absolute window coordinates. Relative device motion would
    // also schedule frames outside a focused window, even over another app.
    event_loop.listen_device_events(DeviceEvents::Never);
    // Let the event loop wait for the next frame instead of blocking the
    // UI thread in the driver's buffer swap. Keep input dispatch responsive.
    #[cfg(windows)]
    let options = eframe::NativeOptions {
        vsync: false,
        ..options
    };
    let surface = OnceCell::new();
    let app = eframe::create_native(
        name,
        options,
        Box::new(|cc| {
            let app = create(cc)?;
            #[cfg(windows)]
            let hwnd = cc.window_handle().ok().and_then(|h| match h.as_raw() {
                RawWindowHandle::Win32(w) => Some(HWND(w.hwnd.get() as _)),
                _ => None,
            });
            let _ = surface.set(Surface {
                ctx: cc.egui_ctx.clone(),
                #[cfg(windows)]
                hwnd,
            });
            Ok(app)
        }),
        &event_loop,
    );
    let mut window = Window {
        app,
        surface: &surface,
        #[cfg(windows)]
        monitor: None,
        pending: Vec::new(),
        deferred_cursor: None,
        cursor_in_flight: false,
        hover_gate: HoverGate::default(),
        cadence: Cadence::new(None),
    };
    event_loop.run_app(&mut window)?;
    if surface.get().is_none() {
        return Err(eframe::Error::AppCreation(Box::new(std::io::Error::other(
            "Could not initialize the desktop window.",
        ))));
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::design::motion::{
        begin_hover_frame, watch_continuous_hover_rect, watch_hover_rect, watch_mascot,
    };
    use egui::{pos2, vec2, CentralPanel, Event, RawInput, Rect, Sense};

    #[test]
    fn fast_pointer_bursts_schedule_one_frame_per_refresh_without_starvation() {
        for rate in [
            None,
            Some(0),
            Some(1000),
            Some(59_940),
            Some(60_000),
            Some(75_000),
            Some(120_000),
            Some(144_000),
            Some(240_000),
            Some(360_000),
            Some(480_000),
        ] {
            let start = Instant::now();
            let mut cadence = Cadence::new(rate);
            let mut frames = 0;
            let mut deadline = None;
            for step in 0..1000 {
                let now = start + Duration::from_millis(step);
                if let Some(when) = cadence.defer_until(now) {
                    assert_eq!(Some(when), deadline);
                    assert!(when > now);
                } else {
                    deadline = cadence.next;
                    frames += 1;
                }
            }
            let hz = rate.filter(|v| *v > 1000).unwrap_or(60_000).div_ceil(1000);
            assert_eq!(frames, hz);
            let next = cadence.next.unwrap();
            assert!(cadence.defer_until(next).is_none());
            let resume = start + Duration::from_secs(10);
            assert!(cadence.defer_until(resume).is_none());
            assert_eq!(cadence.next, Some(resume + cadence.interval));
        }
    }

    #[test]
    fn hover_gate_skips_unchanged_canvas_and_wakes_on_widgets_edges_and_drag() {
        let ctx = Context::default();
        let screen = Rect::from_min_size(Pos2::ZERO, vec2(800., 600.));
        let button_rect = Rect::from_min_size(pos2(100., 100.), vec2(120., 40.));
        let watch_rect = Rect::from_min_size(pos2(300., 200.), vec2(140., 60.));
        let link_rect = Rect::from_min_size(pos2(500., 200.), vec2(140., 40.));

        let paint = |pointer: Option<Pos2>| {
            let events = pointer.map_or_else(Vec::new, |p| vec![Event::PointerMoved(p)]);
            let _ = ctx.run(
                RawInput {
                    screen_rect: Some(screen),
                    events,
                    ..Default::default()
                },
                |ctx| {
                    begin_hover_frame(ctx);
                    CentralPanel::default().show(ctx, |ui| {
                        let _ = ui.allocate_rect(button_rect, Sense::click());
                        watch_hover_rect(ui, watch_rect);
                        watch_continuous_hover_rect(ui, link_rect);
                    });
                },
            );
        };

        let mut gate = HoverGate::default();
        paint(Some(pos2(40., 40.)));
        gate.after_paint(&ctx);

        // Moving across empty background skips redundant OpenGL redraws.
        assert_eq!(
            gate.on_cursor_moved(&ctx, pos2(60., 60.)),
            PointerGateDecision::Defer
        );
        // Entering the 5px window resize border triggers an immediate cursor update.
        assert_eq!(
            gate.on_cursor_moved(&ctx, pos2(2., 200.)),
            PointerGateDecision::Repaint
        );
        // Crossing into the interactive button wakes immediately.
        assert_eq!(
            gate.on_cursor_moved(&ctx, pos2(150., 120.)),
            PointerGateDecision::Repaint
        );
        paint(Some(pos2(150., 120.)));
        gate.after_paint(&ctx);
        // Moving slightly inside the exact same already-hovered button stays quiet.
        assert_eq!(
            gate.on_cursor_moved(&ctx, pos2(160., 122.)),
            PointerGateDecision::Defer
        );
        // Leaving the button wakes immediately.
        assert_eq!(
            gate.on_cursor_moved(&ctx, pos2(40., 40.)),
            PointerGateDecision::Repaint
        );
        paint(Some(pos2(40., 40.)));
        gate.after_paint(&ctx);
        // Crossing into an explicit non-WidgetRect hover zone wakes immediately.
        assert_eq!(
            gate.on_cursor_moved(&ctx, pos2(350., 230.)),
            PointerGateDecision::Repaint
        );
        // Hovering inside a link-bearing paragraph always repaints for cursor/tooltip tracking.
        assert_eq!(
            gate.on_cursor_moved(&ctx, pos2(550., 220.)),
            PointerGateDecision::Repaint
        );
        paint(Some(pos2(550., 220.)));
        gate.after_paint(&ctx);
        assert_eq!(
            gate.on_cursor_moved(&ctx, pos2(555., 220.)),
            PointerGateDecision::Repaint
        );
        // Holding any mouse button bypasses hover gating for silky drag/selection.
        paint(Some(pos2(40., 40.)));
        gate.after_paint(&ctx);
        gate.pointer_down = true;
        assert_eq!(
            gate.on_cursor_moved(&ctx, pos2(45., 45.)),
            PointerGateDecision::Repaint
        );
        // Leaving the window clears pointer state so re-entry always repaints.
        gate.clear_pointer();
        assert_eq!(
            gate.on_cursor_moved(&ctx, pos2(45., 45.)),
            PointerGateDecision::Repaint
        );
    }

    #[test]
    fn settling_frame_keeps_redundant_moves_parked_until_layout_changes() {
        let ctx = Context::default();
        let mut gate = HoverGate::default();
        let origin = pos2(50., 50.);
        let parked = pos2(180., 180.);
        for frame in 0..5 {
            let _ = ctx.run(
                RawInput {
                    screen_rect: Some(Rect::from_min_size(Pos2::ZERO, vec2(640., 480.))),
                    events: if frame == 0 {
                        vec![Event::PointerMoved(origin)]
                    } else {
                        vec![]
                    },
                    ..Default::default()
                },
                |ctx| {
                    begin_hover_frame(ctx);
                    CentralPanel::default().show(ctx, |ui| {
                        if frame == 4 {
                            watch_hover_rect(ui, Rect::from_center_size(parked, vec2(60., 40.)));
                        }
                    });
                },
            );
            let forward = gate.finish_frame(&ctx, Some(parked));
            assert_eq!(gate.last_painted_pos, Some(origin));
            assert_eq!(forward, frame == 4);
        }
    }

    #[test]
    fn hover_gate_tracks_mascot_hover_circles_and_quantized_gaze_sectors() {
        let ctx = Context::default();
        let screen = Rect::from_min_size(Pos2::ZERO, vec2(800., 600.));
        let center = pos2(600., 300.);
        let eye = pos2(634., 303.);

        let paint = |pointer: Pos2| {
            let _ = ctx.run(
                RawInput {
                    screen_rect: Some(screen),
                    events: vec![Event::PointerMoved(pointer)],
                    ..Default::default()
                },
                |ctx| {
                    begin_hover_frame(ctx);
                    CentralPanel::default().show(ctx, |ui| {
                        watch_mascot(
                            ui,
                            MascotWatch {
                                layer_id: ui.layer_id(),
                                scene_rect: screen,
                                center,
                                eye,
                                scale: 1.0,
                            },
                        );
                    });
                },
            );
        };

        let mut gate = HoverGate::default();
        let start = pos2(200., 303.);
        paint(start);
        gate.after_paint(&ctx);

        // Tiny radial move along the exact same gaze ray skips redundant repaints.
        assert_eq!(
            gate.on_cursor_moved(&ctx, pos2(210., 303.)),
            PointerGateDecision::Defer
        );
        // Large angular sweep updates gaze sector smoothly.
        assert_eq!(
            gate.on_cursor_moved(&ctx, pos2(200., 120.)),
            PointerGateDecision::Repaint
        );
        // Entering the quills hover radius (100px) triggers spring immediately.
        assert_eq!(
            gate.on_cursor_moved(&ctx, pos2(505., 303.)),
            PointerGateDecision::Repaint
        );
    }
}
