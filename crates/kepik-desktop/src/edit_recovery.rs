//! An edit may have already removed turns before its reply reaches the window.
//! Keep the selected prompt locally and reconcile the same session before sending.
use super::*;

pub(super) struct PendingEdit {
    pub turn: String,
    pub text: String,
    pub attachments: Vec<attachments::Attachment>,
}

const UNCONFIRMED: &str = "Edit unconfirmed. Your message is still available as a draft.";

impl Desktop {
    pub(super) fn finish_edit(&mut self, result: Result<Value, String>) {
        let Some(PendingEdit {
            turn,
            text,
            attachments,
        }) = self.edit_draft.take()
        else {
            return;
        };
        let warning = match result {
            Ok(reply)
                if reply["session_id"] == self.session
                    && reply["turn_id"] == turn
                    && reply["removed_turns"].as_u64().is_some_and(|n| n > 0) =>
            {
                None
            }
            Ok(_) => Some(tr(UNCONFIRMED).to_owned()),
            Err(reason) => Some(format!("{} {reason}", tr(UNCONFIRMED))),
        };
        if self.draft.is_empty() && self.attachments.is_empty() {
            self.draft = text;
            self.attachments = attachments;
            self.editor = editor::Editor::for_edit();
        } else if self.draft != text || self.attachments != attachments {
            // The editor is normally disabled until the reply. Never overwrite
            // another draft if one arrived while the operation was pending.
            let id = scope::scratch_id();
            self.draft_scopes.insert(id.clone(), self.project.clone());
            if !attachments.is_empty() {
                self.draft_details.insert(
                    id.clone(),
                    DraftDetails {
                        attachments,
                        ..Default::default()
                    },
                );
            }
            self.drafts.insert(id, text);
            self.sync_library_drafts();
        }
        self.pending_override = None;
        self.focus = true;
        self.send_on_attach = false;
        self.carry_draft = false;
        self.edit_warning = warning.map(|message| (self.session.clone(), message));
        if let Some((_, message)) = &self.edit_warning {
            self.error.clone_from(message);
        }
        // A transport error or incomplete response cannot prove which turns
        // remain. Only load a fresh replay. Never repeat the edit or a send.
        self.conversation.offline();
        if self.online {
            self.attach(&self.session.clone());
        }
    }
}

#[cfg(test)]
mod tests;
