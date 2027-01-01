//! Only the default for new chats is persistent. No grant survives the daemon.
use super::*;
use crate::elevation::Request;
use std::{fs, io, path::Path};

/// Release the lock at the end of the write even if a concurrent process
/// launch briefly shares the open file description.
struct PreferenceLock(fs::File);

impl Drop for PreferenceLock {
    fn drop(&mut self) {
        let _ = self.0.unlock();
    }
}

impl Preferences {
    /// A regular settings save keeps the current admin default on disk.
    /// Explicit default changes preserve all other fields, including newer ones.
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
        let _guard = PreferenceLock(lock);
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
            fields.insert("admin_for_new_chats".into(), Value::Bool(enabled));
            Self::write_json(path, &fields)?;
            enabled
        } else {
            // Recover invalid preferences like Desktop::open, with elevation off.
            let enabled = current.unwrap_or_default().admin_for_new_chats;
            Self {
                admin_for_new_chats: enabled,
                ..*self
            }
            .write(path)?;
            enabled
        };
        self.admin_for_new_chats = enabled;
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
                                        RichText::new(tr("Windows administrator access is active for this chat"))
                                            .font(type_scale::emphasized(type_scale::title_small()))
                                            .color(t.on_error_container),
                                    )
                                    .wrap(),
                                );
                            }
                            ui.add(
                                Label::new(
                                    RichText::new(tr("Admin can change protected files and system settings for all users. Only use it in trusted chats."))
                                        .font(type_scale::body_medium())
                                        .color(t.on_error_container),
                                )
                                .wrap(),
                            );
                            ui.add(
                                Label::new(
                                    RichText::new(tr(crate::elevation::ADMIN_COMMANDS))
                                        .font(type_scale::body_medium())
                                        .color(t.on_error_container),
                                )
                                .wrap(),
                            );
                        });
                    });
                });
            if !elevated
                && self.admin_available()
                && !self.admin_selected()
                && action(ui, t, ic::ARROW_SQUARE_OUT, tr("Admin for this chat…"))
            {
                self.select_admin(ui.ctx());
                self.panel = None;
            }

            let mut default_admin = self.prefs.admin_for_new_chats;
            if toggle(ui, t, &mut default_admin, tr("Offer Admin for new chats")) {
                if default_admin {
                    // The preferences panel auto-saves changes after this frame.
                    // Only the warning dialog can commit a new opt-in.
                    self.elevation.request(Request::DefaultForNewChats);
                } else {
                    self.prefs.admin_for_new_chats = false;
                }
            }
            subtitle(
                ui,
                t,
                tr("Windows asks for consent on the first send in a new chat. Switching chats ends administrator access. Desktop starts normally."),
            );
        });
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn admin_default_is_opt_in_and_does_not_change_daemon_access() {
        let legacy: Preferences =
            serde_json::from_str(r#"{"machine_scope":true,"request_admin_on_start":true}"#)
                .unwrap();
        assert!(!legacy.admin_for_new_chats);
        assert!(!Preferences::default().admin_for_new_chats);
        let enabled = Preferences {
            admin_for_new_chats: true,
            ..legacy
        };
        let bytes = serde_json::to_vec(&enabled).unwrap();
        let restored: Preferences = serde_json::from_slice(&bytes).unwrap();
        assert_eq!(restored, enabled);
        assert!(!restored.launch_differs(&legacy));
        assert!(!restored.permissions_differ(&legacy));
    }

    #[test]
    fn admin_default_merges_across_standard_and_elevated_windows() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("config/desktop.json");
        let mut first = Preferences::default();
        let mut second = first;
        let read = || serde_json::from_slice::<Preferences>(&fs::read(&path).unwrap()).unwrap();

        first.write_windows(&path, Some(true)).unwrap();
        assert!(read().admin_for_new_chats);
        second.compact = true;
        second.write_windows(&path, None).unwrap();
        assert!(read().admin_for_new_chats);
        assert!(second.admin_for_new_chats);
        first.write_windows(&path, Some(false)).unwrap();
        assert!(read().compact);
        assert!(!read().admin_for_new_chats);
        second.write_windows(&path, None).unwrap();
        assert!(!second.admin_for_new_chats);
        assert!(!read().admin_for_new_chats);

        fs::write(&path, br#"{"compact":true,"future_key":11}"#).unwrap();
        first.write_windows(&path, Some(true)).unwrap();
        let saved: Value = serde_json::from_slice(&fs::read(&path).unwrap()).unwrap();
        assert_eq!(saved["future_key"], 11);
        assert_eq!(saved["compact"], true);
        assert_eq!(saved["admin_for_new_chats"], true);
    }

    #[cfg(unix)]
    #[test]
    fn admin_default_releases_the_lock_before_inherited_handles_close() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("desktop.lock");
        let file = fs::File::create(&path).unwrap();
        file.try_lock().unwrap();
        let inherited = file.try_clone().unwrap();
        let guard = PreferenceLock(file);
        let another = fs::File::open(&path).unwrap();
        assert!(matches!(
            another.try_lock(),
            Err(fs::TryLockError::WouldBlock)
        ));
        drop(guard);
        another.try_lock().unwrap();
        another.unlock().unwrap();
        drop(inherited);
    }

    #[test]
    fn admin_default_failed_writes_keep_the_previous_choice() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("desktop.json");
        let mut prefs = Preferences::default();
        let invalid = br#"{"admin_for_new_chats":"yes"}"#;
        fs::write(&path, invalid).unwrap();
        assert!(prefs.write_windows(&path, Some(true)).is_err());
        assert!(!prefs.admin_for_new_chats);
        assert_eq!(fs::read(&path).unwrap(), invalid);
        prefs.write_windows(&path, None).unwrap();
        assert!(!prefs.admin_for_new_chats);
        let lock = fs::OpenOptions::new()
            .read(true)
            .write(true)
            .open(path.with_extension("lock"))
            .unwrap();
        lock.try_lock().unwrap();
        assert!(prefs.write_windows(&path, Some(true)).is_err());
        assert!(!prefs.admin_for_new_chats);
        lock.unlock().unwrap();
        drop(lock);
        prefs.write_windows(&path, Some(true)).unwrap();
        assert!(prefs.admin_for_new_chats);
        let unwritable = dir.path().join("directory.json");
        fs::create_dir(&unwritable).unwrap();
        assert!(prefs.write_windows(&unwritable, Some(false)).is_err());
        assert!(prefs.admin_for_new_chats);
    }

    #[test]
    fn admin_default_switch_waits_for_confirmation_but_allows_immediate_opt_out() {
        use egui::accesskit::{Action, ActionRequest};
        for enabled in [false, true] {
            let (bridge, _peer) = bridge::fixture::pair();
            let ctx = Context::default();
            ctx.enable_accesskit();
            design::fonts(&ctx);
            let prefs = Preferences {
                admin_for_new_chats: enabled,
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
                .find(|(_, n)| n.label() == Some(tr("Offer Admin for new chats")))
                .expect("administrator default switch");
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
                (!enabled).then_some(Request::DefaultForNewChats)
            );
        }
    }
}
