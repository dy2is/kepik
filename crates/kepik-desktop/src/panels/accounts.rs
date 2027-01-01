//! Provider and account controls use only the paired daemon's public snapshot.
//! Labels are for display. Only opaque account IDs identify a mutation.
use super::*;
use crate::design::type_scale as ty;

impl Accounts {
    pub(super) fn managing(&self) -> bool {
        !matches!(self.provider.as_str(), "" | "zai")
            && (self.provider != "compatible" || self.info["can_import"] == true)
    }

    pub(super) fn saving_key(&self) -> bool {
        matches!(self.entry, Some(Entry::Key(_)))
            && matches!(&self.request, Some((_, op)) if op == "save_key")
    }

    pub(super) fn current_provider(&self) -> Option<Provider> {
        providers(&self.info)
            .into_iter()
            .find(|p| p.id == self.provider)
    }
}

pub(super) fn provider_detail(p: &Provider, info: &Value) -> String {
    let rows = profiles(info, &p.id);
    if let Some(active) = rows
        .iter()
        .find(|a| a["active"] == true && a["connected"] == true)
    {
        let state = if active["exhausted"] == true && p.id == "chatgpt" {
            tr("Usage limit reached")
        } else if active["exhausted"] == true {
            tr("Credit exhausted")
        } else {
            tr("Active")
        };
        return format!("{state} · {}", active["label"].as_str().unwrap_or_default());
    }
    if !rows.is_empty() {
        return if connected(info, &p.id) {
            tr("Select an account")
        } else {
            tr("Disconnected")
        }
        .into();
    }
    if connected(info, &p.id) {
        return tr("Connected   ·   View models").into();
    }
    if p.key {
        return format!("{}   ·   {}", tr("Add key"), p.detail);
    }
    p.detail.clone()
}

impl Desktop {
    pub(super) fn manage_provider(&mut self, ui: &mut Ui) {
        let Some(p) = self.accounts.current_provider() else {
            subtitle(ui, self.theme, tr("Provider unavailable."));
            return;
        };
        let t = self.theme;
        let info = &self.accounts.info;
        let rows = profiles(info, &p.id);
        let connected = rows.iter().filter(|a| a["connected"] == true).count();
        let ready = can_choose_models(info, &p.id);
        let definition = custom::definition(info, &p.id);
        let mut request = None;
        let mut entry = None;

        group(ui, t, |ui| {
            if connected > 0 && !ready {
                subtitle(ui, t, tr("Select an account to see its models."));
            } else if rows.is_empty() && !ready && definition.is_none() {
                subtitle(ui, t, &p.detail);
            }
            if ready {
                if action(ui, t, ic::CPU, tr("Choose a model")) {
                    request = Some(json!({"op":"connect","provider":p.id}));
                }
                if p.manual && action(ui, t, ic::PENCIL, tr("Enter a model ID")) {
                    entry = Some(Entry::Model(String::new()));
                }
            }
            if p.id == "chatgpt" && action(ui, t, ic::GAUGE, tr("Manage ChatGPT usage")) {
                request = Some(json!({"op":"connect","provider":"usage"}));
            }
            if p.id == "compatible" {
                if action(ui, t, ic::PLUS, tr("Set up saved accounts")) {
                    entry = Some(Entry::Provider(Box::default()));
                    request = Some(json!({"op":"compatible_template"}));
                }
            } else if p.key {
                if action(ui, t, ic::KEY, tr("Add key")) {
                    entry = Some(Entry::Key(String::new()));
                }
            } else if action(ui, t, ic::PLUS, tr("Add account")) {
                request = Some(json!({"op":"add_account","provider":p.id}));
            }
        });

        if let Some(custom) = definition {
            group(ui, t, |ui| {
                subtitle(ui, t, &p.detail);
                if action(ui, t, ic::PENCIL, tr("Edit provider")) {
                    entry = Some(Entry::Provider(Box::new(ProviderDraft::edit(custom))));
                }
                if action(ui, t, ic::TRASH, tr("Remove provider")) {
                    entry = Some(Entry::Confirm {
                        op: "remove_provider",
                        account_id: None,
                        label: p.label.clone(),
                    });
                }
            });
        }

        if !rows.is_empty() {
            group(ui, t, |ui| {
                let mut enabled = info["profiles"][&p.id]["auto_switch"] == true;
                let can_change = enabled
                    || (connected >= 2
                        && rows
                            .iter()
                            .any(|a| a["active"] == true && a["connected"] == true));
                if ui
                    .add_enabled_ui(can_change, |ui| {
                        design::toggle(ui, t, &mut enabled, tr("Switch accounts automatically"))
                    })
                    .inner
                {
                    request = Some(json!({"op":"auto_switch","provider":p.id,"enabled":enabled}));
                }
                subtitle(
                    ui,
                    t,
                    if can_change && p.id == "chatgpt" {
                        tr("If ChatGPT reaches its usage limit before a reply, send this conversation to another connected ChatGPT account using the same model.")
                    } else if can_change {
                        tr("If credit runs out before a reply, send this conversation to another account with the same provider and model.")
                    } else if connected == 1 {
                        tr("Add a second account to enable switching.")
                    } else if connected < 2 {
                        tr("Connect at least two accounts to switch automatically.")
                    } else {
                        tr("Choose an active account first.")
                    },
                );
            });
        }

        // Keep the active grant visible even in a long list. The local
        // profile numbers and the fallback order never depend on row order.
        for account in rows
            .iter()
            .filter(|a| a["active"] == true)
            .chain(rows.iter().filter(|a| a["active"] != true))
        {
            let Some(id) = account["id"].as_str().filter(|id| !id.is_empty()) else {
                continue;
            };
            let Some(label) = account["label"].as_str().filter(|s| !s.is_empty()) else {
                continue;
            };
            let signed_in = account["connected"] == true;
            let active = signed_in && account["active"] == true;
            let paused = signed_in && account["exhausted"] == true;
            let chatgpt = p.id == "chatgpt";
            ui.push_id(id, |ui| {
                group(ui, t, |ui| {
                    let display = if chatgpt {
                        label.to_owned()
                    } else {
                        format!(
                            "{} {label}",
                            if p.key { tr("API key") } else { tr("Account") }
                        )
                    };
                    // Keep the entire single-account menu visible at 460 × 530.
                    // Longer labels can still wrap and the list can scroll.
                    let compact = active && !paused;
                    let available = (ui.available_width() - ui.spacing().item_spacing.x).max(0.);
                    let action_width = (available * 0.43).clamp(122., 154.).min(available);
                    let label_width = available - action_width;
                    let stacked = compact && ui.painter()
                        .layout_no_wrap(display.clone(), ty::emphasized(ty::title_medium()), t.text).size().x > label_width;
                    if !compact || stacked {
                        ui.label(RichText::new(&display).font(ty::emphasized(ty::title_medium())));
                        if paused {
                            subtitle(
                                ui,
                                t,
                                if chatgpt {
                                    tr("Paused · Check ChatGPT usage before using this account again.")
                                } else if active {
                                    tr("Active · Credit exhausted. Use again after renewal.")
                                } else {
                                    tr("Paused · Credit exhausted. Use again after renewal.")
                                },
                            );
                        } else if !signed_in {
                            subtitle(ui, t, tr("Disconnected"));
                        }
                    }
                    let select = if !signed_in && chatgpt {
                        Some(("add_account", tr("Reconnect")))
                    } else if paused {
                        Some(("select_account", tr("Use again")))
                    } else if signed_in && !active {
                        Some(("select_account", tr("Set active")))
                    } else {
                        None
                    };
                    ui.horizontal(|ui| {
                        let width = if compact {
                            ui.allocate_ui_with_layout(
                                vec2(label_width, 44.),
                                Layout::top_down(Align::Min),
                                |ui| {
                                    ui.set_min_width(label_width);
                                    if !stacked {
                                        ui.label(RichText::new(&display).font(ty::emphasized(ty::title_medium())));
                                    } else {
                                        ui.add_space(6.);
                                    }
                                    ui.horizontal(|ui| {
                                        ui.spacing_mut().item_spacing.x=4.;
                                        ui.label(RichText::new(ic::CHECK_CIRCLE).font(design::symbol(17.)).color(t.primary));
                                        ui.label(RichText::new(tr("Active")).color(t.primary).font(ty::emphasized(ty::label_large())));
                                    });
                                },
                            );
                            action_width
                        } else if select.is_some() {
                            (ui.available_width() - ui.spacing().item_spacing.x) * 0.5
                        } else {
                            ui.available_width()
                        };
                        let size = vec2(width, 48.);
                        if let Some((op, text)) = select {
                            let glyph = if width < 147. { "" } else if signed_in { ic::USER_SWITCH } else { ic::SIGN_IN };
                            let choose = control(ui, t, glyph, text, Kind::Tonal, size);
                            ui.ctx().accesskit_node_builder(choose.id, |node|node.set_label(format!("{text} · {display}")));
                            if choose.clicked() {
                                request = Some(json!({"op":op,"provider":p.id,"account_id":id}));
                            }
                        }
                        let (op, text) = if signed_in && chatgpt {
                            ("sign_out", tr("Sign out"))
                        } else {
                            ("remove_account", tr("Remove"))
                        };
                        let glyph = if width < 143. { "" } else if signed_in && chatgpt { ic::SIGN_OUT } else { ic::TRASH };
                        let size = vec2(width.min(action_width),48.);
                        if ui.with_layout(Layout::right_to_left(Align::Center), |ui|
                            {let remove = control(ui, t, glyph, text, Kind::Plain, size);
                            ui.ctx().accesskit_node_builder(remove.id, |node|node.set_label(format!("{text} · {display}")));
                            remove.clicked()}
                        ).inner {
                            entry = Some(Entry::Confirm {
                                op,
                                account_id: Some(id.to_owned()),
                                label: format!("{} · {display}", p.label),
                            });
                        }
                    });
                })
            });
        }
        if matches!(
            &entry,
            Some(Entry::Key(_) | Entry::Model(_) | Entry::Provider(_))
        ) {
            ui.data_mut(|d| d.insert_temp(Id::new("account-entry-focus"), true));
        }
        if entry.is_some() {
            self.accounts.message.clear();
        }
        self.accounts.entry = entry;
        if let Some(request) = request {
            self.settings(request);
        }
    }

    pub(super) fn confirm_removal(&mut self, ui: &mut Ui) {
        let Some(Entry::Confirm {
            op,
            account_id,
            label,
        }) = &self.accounts.entry
        else {
            return;
        };
        let t = self.theme;
        let provider = &self.accounts.provider;
        let (button, explanation) = match (*op, provider.as_str()) {
            ("remove_provider", _) => (tr("Remove"),tr("Remove this provider and its saved keys? Its conversations will need a new connection.")),
            ("sign_out", _) => (
                tr("Sign out"),
                tr("Sign out on this device? The account will stay in the list for reconnection."),
            ),
            (_, "chatgpt") => (
                tr("Remove"),
                tr("Remove this disconnected account from this device?"),
            ),
            (_, "openrouter") => (
                tr("Remove"),
                tr("Forget local access. Revoke the key in OpenRouter."),
            ),
            _ => (
                tr("Remove"),
                tr("Remove this saved key from this device? Environment keys are unchanged."),
            ),
        };
        let mut confirm = false;
        let mut cancel = false;
        group(ui, t, |ui| {
            ui.label(RichText::new(label).font(ty::emphasized(ty::title_medium())));
            subtitle(ui, t, explanation);
            ui.add_space(8.);
            ui.allocate_ui_with_layout(
                vec2(ui.available_width(), 48.),
                Layout::right_to_left(Align::Center),
                |ui| {
                    let confirm_w = button_width(ui, button, 104.);
                    let cancel_w = button_width(ui, tr("Cancel"), 96.);
                    confirm = destructive_button(ui, t, button, vec2(confirm_w, 48.)).clicked();
                    cancel =
                        control(ui, t, "", tr("Cancel"), Kind::Soft, vec2(cancel_w, 48.)).clicked();
                },
            );
        });
        if confirm {
            let mut params = json!({"op":op,"provider":provider});
            if *op == "remove_provider" {
                if let Some(definition) = custom::definition(&self.accounts.info, provider) {
                    params["revision"] = definition["revision"].clone();
                }
            }
            if let Some(id) = account_id {
                params["account_id"] = json!(id);
            }
            self.accounts.entry = None;
            self.settings(params);
        } else if cancel {
            self.back();
        }
    }
}
