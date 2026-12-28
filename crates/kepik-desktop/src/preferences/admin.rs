//! Windows elevation is a window-level choice, separate from chat permissions.
use super::*;
use crate::elevation::Request;
use std::{fs, io, path::Path};

impl Preferences {
    /// A regular settings save keeps the current startup choice on disk.
    /// Explicit startup changes preserve all other fields, including newer ones.
    pub(super) fn write_windows(&mut self, path: &Path, choice: Option<bool>) -> io::Result<()> {
        fs::create_dir_all(path.parent().expect("preferences directory"))?;
        // The JSON is atomically replaced, so lock a stable sibling. A leftover
        // file holds no OS lock once the writer has exited.
        let lock = fs::OpenOptions::new()
            .create(true)
            .truncate(false)
            .read(true)
            .write(true)
            .open(path.with_extension("lock"))?;
        lock.try_lock().map_err(io::Error::other)?;
        let bytes = match fs::read(path) {
            Ok(bytes) => bytes,
            Err(error) if error.kind() == io::ErrorKind::NotFound => b"{}".to_vec(),
            Err(error) => return Err(error),
        };
        let current = serde_json::from_slice::<Self>(&bytes);
        let enabled = if let Some(enabled) = choice {
            // Never enable an unreadable configuration with unknown grants.
            current?;
            let mut fields: serde_json::Map<String, Value> = serde_json::from_slice(&bytes)?;
            fields.insert("request_admin_on_start".into(), Value::Bool(enabled));
            Self::write_json(path, &fields)?;
            enabled
        } else {
            // Recover invalid preferences like Desktop::open, with elevation off.
            let enabled = current.unwrap_or_default().request_admin_on_start;
            Self {
                request_admin_on_start: enabled,
                ..*self
            }
            .write(path)?;
            enabled
        };
        self.request_admin_on_start = enabled;
        Ok(())
    }
}

impl Desktop {
    pub(super) fn admin_preferences(&mut self, ui: &mut Ui) {
        let t = self.theme;
        let elevated = self.elevation.is_elevated();
        group(ui, t, |ui| {
            heading(ui, t, ic::WINDOWS_LOGO, tr("Windows administrator"));
            Frame::NONE
                .fill(t.error_container)
                .corner_radius(shape::MEDIUM)
                .inner_margin(12)
                .show(ui, |ui| {
                    ui.set_width(ui.available_width());
                    ui.horizontal_top(|ui| {
                        let (icon, _) = ui.allocate_exact_size(Vec2::splat(22.), Sense::hover());
                        ui.painter().text(
                            icon.center(),
                            Align2::CENTER_CENTER,
                            ic::WARNING,
                            design::filled_symbol(20.),
                            t.on_error_container,
                        );
                        ui.vertical(|ui| {
                            if elevated {
                                ui.add(
                                    Label::new(
                                        RichText::new(tr("Administrator access is active in this window. Close it to end access."))
                                            .font(type_scale::emphasized(type_scale::title_small()))
                                            .color(t.on_error_container),
                                    )
                                    .wrap(),
                                );
                            }
                            ui.add(
                                Label::new(
                                    RichText::new(tr("An administrator window can change protected files and system settings for all users. Only open trusted projects."))
                                        .font(type_scale::body_medium())
                                        .color(t.on_error_container),
                                )
                                .wrap(),
                            );
                        });
                    });
                });
            if !elevated
                && action(
                    ui,
                    t,
                    ic::ARROW_SQUARE_OUT,
                    tr("Open administrator window…"),
                )
            {
                self.elevation.request(Request::OpenWindow);
            }

            let mut startup = self.prefs.request_admin_on_start;
            if toggle(
                ui,
                t,
                &mut startup,
                tr("Request administrator access at startup"),
            ) {
                if startup {
                    // The preferences panel auto-saves changes after this frame.
                    // Only the warning dialog can commit a new opt-in.
                    self.elevation.request(Request::EnableStartup);
                } else {
                    self.prefs.request_admin_on_start = false;
                }
            }
            subtitle(
                ui,
                t,
                tr("Kepik asks Windows for permission once per launch. Windows controls the UAC prompt. Chat permissions stay separate."),
            );
        });
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn admin_startup_is_opt_in_and_does_not_change_daemon_access() {
        let legacy: Preferences = serde_json::from_str(r#"{"machine_scope":true}"#).unwrap();
        assert!(!legacy.request_admin_on_start);
        assert!(!Preferences::default().request_admin_on_start);
        let enabled = Preferences {
            request_admin_on_start: true,
            ..legacy
        };
        let bytes = serde_json::to_vec(&enabled).unwrap();
        let restored: Preferences = serde_json::from_slice(&bytes).unwrap();
        assert_eq!(restored, enabled);
        assert!(!restored.launch_differs(&legacy));
        assert!(!restored.permissions_differ(&legacy));
    }

    #[test]
    fn admin_startup_merges_across_standard_and_elevated_windows() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("config/desktop.json");
        let mut first = Preferences::default();
        let mut second = first;
        let read = || serde_json::from_slice::<Preferences>(&fs::read(&path).unwrap()).unwrap();

        first.write_windows(&path, Some(true)).unwrap();
        assert!(read().request_admin_on_start);
        second.compact = true;
        second.write_windows(&path, None).unwrap();
        assert!(read().request_admin_on_start);
        assert!(second.request_admin_on_start);
        first.write_windows(&path, Some(false)).unwrap();
        assert!(read().compact);
        assert!(!read().request_admin_on_start);
        second.write_windows(&path, None).unwrap();
        assert!(!second.request_admin_on_start);
        assert!(!read().request_admin_on_start);

        fs::write(&path, br#"{"compact":true,"future_key":11}"#).unwrap();
        first.write_windows(&path, Some(true)).unwrap();
        let saved: Value = serde_json::from_slice(&fs::read(&path).unwrap()).unwrap();
        assert_eq!(saved["future_key"], 11);
        assert_eq!(saved["compact"], true);
        assert_eq!(saved["request_admin_on_start"], true);
    }

    #[test]
    fn admin_startup_failed_writes_keep_the_previous_choice() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("desktop.json");
        let mut prefs = Preferences::default();
        let invalid = br#"{"request_admin_on_start":"yes"}"#;
        fs::write(&path, invalid).unwrap();
        assert!(prefs.write_windows(&path, Some(true)).is_err());
        assert!(!prefs.request_admin_on_start);
        assert_eq!(fs::read(&path).unwrap(), invalid);
        prefs.write_windows(&path, None).unwrap();
        assert!(!prefs.request_admin_on_start);
        let lock = fs::OpenOptions::new()
            .read(true)
            .write(true)
            .open(path.with_extension("lock"))
            .unwrap();
        lock.try_lock().unwrap();
        assert!(prefs.write_windows(&path, Some(true)).is_err());
        assert!(!prefs.request_admin_on_start);
        drop(lock);
        prefs.write_windows(&path, Some(true)).unwrap();
        assert!(prefs.request_admin_on_start);
        let unwritable = dir.path().join("directory.json");
        fs::create_dir(&unwritable).unwrap();
        assert!(prefs.write_windows(&unwritable, Some(false)).is_err());
        assert!(prefs.request_admin_on_start);
    }

    #[test]
    fn admin_startup_switch_waits_for_confirmation_but_allows_immediate_opt_out() {
        use egui::accesskit::{Action, ActionRequest};
        for enabled in [false, true] {
            let (bridge, _peer) = bridge::fixture::pair();
            let ctx = Context::default();
            ctx.enable_accesskit();
            design::fonts(&ctx);
            let prefs = Preferences {
                request_admin_on_start: enabled,
                ..Preferences::default()
            };
            let mut app = Desktop::with_bridge(&ctx, None, bridge, prefs);
            let frame = |app: &mut Desktop, input| {
                ctx.run(input, |ctx| {
                    CentralPanel::default().show(ctx, |ui| app.admin_preferences(ui));
                })
            };
            let tree = frame(&mut app, RawInput::default())
                .platform_output
                .accesskit_update
                .unwrap();
            assert_eq!(app.prefs, prefs);
            let (target, _) = tree
                .nodes
                .iter()
                .find(|(_, n)| n.label() == Some(tr("Request administrator access at startup")))
                .expect("administrator startup switch");
            let mut click = RawInput::default();
            click
                .events
                .push(Event::AccessKitActionRequest(ActionRequest {
                    action: Action::Click,
                    target: *target,
                    data: None,
                }));
            let _ = frame(&mut app, click);
            assert_eq!(app.prefs, Preferences::default());
            assert_eq!(
                app.elevation.pending(),
                (!enabled).then_some(Request::EnableStartup)
            );
        }
    }
}
