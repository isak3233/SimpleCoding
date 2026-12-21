//! Vad en chat får göra utan att fråga: betrodd mapp och *Always allow*. Lokala chattar
//! ändras direkt i databasen, VM-chattar genom daemonen. Telefonen når inget av detta.

use crate::app::App;
use crate::remote::{self, FolderTrust};
use sc_core::protocol::ClientMsg;
use sc_store::Store;
use uuid::Uuid;

fn local_folder(store: &Store, path: &str) -> FolderTrust {
    FolderTrust {
        has_settings: sc_adapters::has_claude_settings(path.as_ref()),
        trusted: store.folder_trusted(path),
    }
}

impl App {
    fn workdir_of(&self, id: Uuid) -> Option<String> {
        self.sessions()
            .iter()
            .find(|s| s.id == id)
            .map(|s| s.workdir.clone())
    }

    /// Hämtar läget för en VM-chat. Svaret kommer senare; `chat_folder_trust` och
    /// `chat_allowed_tools` ger `None` tills dess, och alltid för äldre daemoner.
    pub fn ask_chat_permissions(&self, id: Uuid) {
        if let (Some(vm), Some(path)) = (self.vm_of(id), self.workdir_of(id)) {
            remote::ask(self, &vm, ClientMsg::FolderTrust { path, set: None });
            let clear = false;
            let session_id = id;
            remote::ask(self, &vm, ClientMsg::AllowedTools { session_id, clear });
        }
    }

    pub fn chat_folder_trust(&self, id: Uuid) -> Option<FolderTrust> {
        let path = self.workdir_of(id)?;
        match self.vm_of(id) {
            Some(vm) => self.remote.folder_trust.get(&(vm, path)).copied(),
            None => Some(local_folder(&self.store, &path)),
        }
    }

    /// Mappen har egna Claude-inställningar som hoppas över.
    pub fn has_untrusted_settings(&self, id: Uuid) -> bool {
        self.chat_folder_trust(id)
            .is_some_and(|f| f.has_settings && !f.trusted)
    }

    /// Gäller från nästa meddelande, för alla chattar i mappen på samma maskin.
    pub fn trust_chat_folder(&mut self, id: Uuid, trusted: bool) {
        let Some(path) = self.workdir_of(id) else {
            return;
        };
        if let Some(vm) = self.vm_of(id) {
            let set = Some(trusted);
            remote::queue_request(self, &vm, ClientMsg::FolderTrust { path, set });
        } else if let Err(e) = self.store.set_folder_trusted(&path, trusted) {
            self.status(e.to_string());
        } else {
            self.refresh_permissions();
        }
    }

    pub fn chat_allowed_tools(&self, id: Uuid) -> Option<Vec<String>> {
        match self.vm_of(id) {
            Some(_) => self.remote.allowed_tools.get(&id).cloned(),
            None => Some(self.store.allowed_tools(id)),
        }
    }

    /// Glömmer *Always allow* i chatten, även i en pågående tur.
    pub fn reset_allowed_tools(&mut self, id: Uuid) {
        if let Some(vm) = self.vm_of(id) {
            let clear = true;
            let session_id = id;
            remote::queue_request(self, &vm, ClientMsg::AllowedTools { session_id, clear });
            return;
        }
        self.reset_running_approvals(id);
        if let Err(e) = self.store.clear_allowed_tools(id) {
            self.status(e.to_string());
        } else {
            self.refresh_permissions();
        }
    }

    /// Uppdaterar betrodd mapp och *Always allow* i UI:t för den valda chatten.
    /// Anropas vid byte av chat, avslutad tur, godkännande eller knapptryck — aldrig per token.
    pub fn refresh_permissions(&self) {
        let w = &self.window;
        let Some(s) = self.current_session() else {
            w.set_folder_untrusted_notice(false);
            w.set_folder_trusted_settings(false);
            w.set_allowed_tools("".into());
            return;
        };
        let is_claude = s.leader == sc_core::Provider::Claude;
        let untrusted = is_claude && self.has_untrusted_settings(s.id);
        let trusted = is_claude
            && !untrusted
            && self
                .chat_folder_trust(s.id)
                .is_some_and(|f| f.has_settings && f.trusted);
        w.set_folder_untrusted_notice(untrusted);
        w.set_folder_trusted_settings(trusted);
        let tools = self
            .chat_allowed_tools(s.id)
            .filter(|t| !t.is_empty())
            .map(|t| t.join(", "))
            .unwrap_or_default();
        w.set_allowed_tools(tools.into());
    }

    pub fn open_trust_confirmation(&self) {
        let Some(s) = self.current_session() else {
            return;
        };
        self.window.set_trusting_folder_id(s.id.to_string().into());
        self.window
            .set_trusting_folder_path(s.workdir.as_str().into());
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn local_folder_reports_settings_and_trust() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().to_str().unwrap();
        let store = Store::in_memory().unwrap();
        assert!(!local_folder(&store, path).has_settings);
        std::fs::create_dir(dir.path().join(".claude")).unwrap();
        std::fs::write(dir.path().join(".claude/settings.json"), "{}").unwrap();
        let state = local_folder(&store, path);
        assert!(state.has_settings && !state.trusted);
        store.set_folder_trusted(path, true).unwrap();
        assert!(local_folder(&store, path).trusted);
    }
}
