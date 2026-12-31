//! Sidan "Agent rules" (11): agenternas regelfiler på VM:en och på datorerna. Telefonen
//! rör aldrig filerna själv; VM:en eller datorn gör det och svarar.

use crate::{App, Phone, RuleRow, Rules, render};
use sc_core::{
    Provider,
    protocol::{ClientMsg, ComputerInfo},
    rules::{
        self as core_rules, RuleCopy, RuleEntry, RuleId, RuleOp, RuleReply, RuleText,
        view::{self, Selected},
    },
};
use slint::{ComponentHandle, ModelRc, SharedString};
use std::collections::HashMap;
use std::time::{Duration, Instant};
use uuid::Uuid;

pub const PAGE: i32 = 11;
const TIMEOUT: Duration = Duration::from_secs(8);
const NO_ANSWER: &str =
    "No answer. Check the connection, or update SimpleCoding on the VM/computer.";

/// Vad ett väntat svar gäller.
#[derive(Debug)]
enum Waiting {
    List,
    Read(Selected),
    Save(RuleId),
    Delete(RuleId),
    /// Utkastet sparas som kopia innan filen läses om.
    KeptDraft,
    DeletedCopy,
}

#[derive(Default)]
pub struct RulesState {
    return_page: i32,
    /// `None` = VM:en, annars en dator.
    computer: Option<Uuid>,
    places: Vec<Option<Uuid>>,
    /// Mappen på VM:en, eller projektets id på en dator.
    project: Option<String>,
    projects: Vec<(String, String)>,
    files: Vec<RuleEntry>,
    copies: Vec<RuleCopy>,
    selected: Option<Selected>,
    /// Det valda som det senast lästes. `None` = läses in.
    shown: Option<RuleText>,
    editing: bool,
    /// Versionen som utkastet bygger på. `None` = en ny fil.
    base: Option<String>,
    base_text: String,
    pending: HashMap<Uuid, (Waiting, Instant)>,
}

impl RulesState {
    fn saving(&self) -> bool {
        self.pending
            .values()
            .any(|(w, _)| !matches!(w, Waiting::List | Waiting::Read(_)))
    }

    /// Filen har ändrats sedan utkastet påbörjades.
    fn changed(&self) -> bool {
        self.editing && self.shown.as_ref().is_some_and(|s| s.version != self.base)
    }
}

/// Kopplar sidans knappar.
pub(crate) fn bind<F>(w: &Phone, access: F)
where
    F: Fn(&mut dyn FnMut(&mut App, &Phone) -> anyhow::Result<()>) + Clone + 'static,
{
    macro_rules! on {
        ($name:ident, |$a:ident, $ui:ident $(, $arg:ident)*| $body:expr) => {{
            let access = access.clone();
            w.global::<Rules>().$name(move |$($arg),*| {
                access(&mut |$a, $ui| {
                    $body;
                    Ok(())
                })
            });
        }};
    }
    on!(on_show, |a, ui| a.rules_open_page(ui, ui.get_page()));
    on!(on_refresh, |a, ui| a.rules_refresh(ui));
    on!(on_pick_place, |a, ui, i| a.rules_pick_place(ui, i));
    on!(on_pick_project, |a, ui, i| a.rules_pick_project(ui, i));
    on!(on_toggle_show_all, |a, ui| {
        let rules = ui.global::<Rules>();
        rules.set_show_all(!rules.get_show_all());
        a.rules_sync(ui);
    });
    on!(on_select, |a, ui, key| a.rules_select(ui, &key));
    on!(on_edit, |a, ui| a.rules_edit(ui));
    on!(on_draft_edited, |a, ui, _text| a.rules_draft_edited(ui));
    on!(on_save, |a, ui| a.rules_save(ui, false));
    on!(on_overwrite, |a, ui| a.rules_save(ui, true));
    on!(on_reload, |a, ui| a.rules_reload_theirs(ui));
    on!(on_cancel, |a, ui| a.rules_cancel(ui));
    on!(on_request_delete, |a, ui| a.rules_request_delete(ui));
    on!(on_delete, |a, ui| a.rules_delete(ui));
    on!(on_discard, |a, ui, save| a.rules_discard(ui, save));
    on!(on_keep_editing, |_a, ui| ui
        .global::<Rules>()
        .set_confirm_discard(false));
}

fn vm_projects<'a>(workdirs: impl Iterator<Item = &'a str>) -> Vec<(String, String)> {
    let mut projects: Vec<(String, String)> = Vec::new();
    for dir in workdirs {
        let trimmed = dir.trim_end_matches(['/', '\\']);
        // Fristående chattar och agenternas tillfälliga worktrees är inga projekt.
        if trimmed.is_empty()
            || crate::basename(trimmed) == "General"
            || trimmed
                .replace('\\', "/")
                .contains("/simplecoding/worktrees/")
            || projects.iter().any(|(_, path)| path == trimmed)
        {
            continue;
        }
        projects.push((crate::basename(trimmed).to_string(), trimmed.to_string()));
    }
    projects.sort_by_key(|(name, path)| (name.to_lowercase(), path.clone()));
    projects
}

impl App {
    fn rules_host(&self) -> Option<&ComputerInfo> {
        let id = self.rules.computer?;
        self.computers.hosts.iter().find(|h| h.computer_id == id)
    }

    fn rules_place_label(&self, w: &Phone) -> String {
        match self.rules.computer {
            Some(_) => self
                .rules_host()
                .map_or_else(|| "Computer".into(), |h| h.name.clone()),
            None => {
                let vm = w.get_vm();
                if vm.is_empty() {
                    "VM".into()
                } else {
                    vm.into()
                }
            }
        }
    }

    pub(crate) fn rules_open_page(&mut self, w: &Phone, return_page: i32) {
        // Platsen och projektet för den öppna chatten.
        let chat = self.chat.as_ref().map(|c| c.info.workdir.clone());
        let computer = self.computers.current.filter(|_| chat.is_some());
        self.rules = RulesState {
            return_page,
            computer,
            ..Default::default()
        };
        let project = chat.and_then(|dir| match self.rules_host() {
            Some(h) => h
                .capabilities
                .projects
                .iter()
                .find(|p| p.path == dir)
                .map(|p| p.project_id.to_string()),
            None => Some(dir.trim_end_matches(['/', '\\']).to_string()),
        });
        let rules = w.global::<Rules>();
        rules.set_confirm_delete(false);
        rules.set_confirm_discard(false);
        rules.set_draft("".into());
        w.set_page(PAGE);
        self.rules_enter(w, project);
    }

    /// Visar den valda platsen från början.
    fn rules_enter(&mut self, w: &Phone, project: Option<String>) {
        let r = &mut self.rules;
        r.pending.clear();
        r.files.clear();
        r.copies.clear();
        r.selected = None;
        r.shown = None;
        r.editing = false;
        self.rules_sync_places();
        self.rules_sync_projects();
        if project
            .as_ref()
            .is_some_and(|p| self.rules.projects.iter().any(|(_, key)| key == p))
        {
            self.rules.project = project;
        }
        self.rules_message(w, "", false);
        self.rules_refresh(w);
    }

    fn rules_sync_places(&mut self) {
        let mut places = vec![None];
        places.extend(
            self.computers
                .hosts
                .iter()
                .filter(|h| h.online || Some(h.computer_id) == self.rules.computer)
                .map(|h| Some(h.computer_id)),
        );
        self.rules.places = places;
    }

    fn rules_sync_projects(&mut self) {
        let projects = match self.rules_host() {
            Some(h) => {
                let mut list: Vec<(String, String)> = h
                    .capabilities
                    .projects
                    .iter()
                    .filter(|p| !p.standalone)
                    .map(|p| (p.name.clone(), p.project_id.to_string()))
                    .collect();
                list.sort_by_key(|(name, _)| name.to_lowercase());
                list
            }
            None if self.rules.computer.is_none() => {
                vm_projects(self.daemon.iter().map(|s| s.workdir.as_str()))
            }
            None => Vec::new(),
        };
        self.rules.projects = projects;
        let known = self
            .rules
            .project
            .as_ref()
            .is_some_and(|p| self.rules.projects.iter().any(|(_, key)| key == p));
        if !known && !self.rules.editing {
            self.rules.project = self.rules.projects.first().map(|(_, key)| key.clone());
        }
    }

    pub(crate) fn rules_refresh(&mut self, w: &Phone) {
        if !w.get_online() {
            self.rules_status(w, "Connect to view the files.", false);
        } else if self.rules_host().is_some_and(|h| !h.capabilities.rules) {
            self.rules_status(w, core_rules::UPDATE_COMPUTER, true);
        } else {
            self.rules_status(w, "", false);
            let project = self.rules.project.clone();
            self.rules_send(Waiting::List, RuleOp::List { project });
        }
        self.rules_sync(w);
    }

    fn rules_status(&self, w: &Phone, text: &str, error: bool) {
        let rules = w.global::<Rules>();
        rules.set_status(text.into());
        rules.set_status_error(error);
    }

    fn rules_message(&self, w: &Phone, text: &str, error: bool) {
        let rules = w.global::<Rules>();
        rules.set_message(text.into());
        rules.set_message_error(error);
    }

    fn rules_send(&mut self, waiting: Waiting, op: RuleOp) {
        let id = Uuid::new_v4();
        self.rules.pending.insert(id, (waiting, Instant::now()));
        self.send(match self.rules.computer {
            None => ClientMsg::Rules { id, op },
            Some(computer_id) => ClientMsg::ComputerRules {
                computer_id,
                id,
                op,
            },
        });
    }

    fn rules_writable(&self, w: &Phone) -> bool {
        w.get_online()
            && match self.rules.computer {
                None => true,
                Some(_) => self
                    .rules_host()
                    .is_some_and(|h| h.online && h.capabilities.allow_rules),
            }
    }

    pub(crate) fn rules_on_reply(&mut self, w: &Phone, id: Uuid, reply: RuleReply) {
        // Ett svar på något som inte längre visas.
        let Some((waiting, _)) = self.rules.pending.remove(&id) else {
            return;
        };
        match (waiting, reply) {
            (Waiting::List, RuleReply::List { files, copies, .. }) => {
                self.rules.files = files;
                self.rules.copies = copies;
                self.rules_status(w, "", false);
                self.rules_after_list();
            }
            (Waiting::Read(selected), RuleReply::Text { text, .. }) => {
                if self.rules.selected.as_ref() == Some(&selected) {
                    self.rules.shown = Some(text);
                }
            }
            (Waiting::Read(selected), RuleReply::CopyText { content, .. }) => {
                if self.rules.selected.as_ref() == Some(&selected) {
                    self.rules.shown = Some(RuleText {
                        content,
                        version: Some(String::new()),
                    });
                }
            }
            (Waiting::Save(file), RuleReply::Text { text, .. }) => {
                if self.rules.selected == Some(Selected::File(file)) {
                    self.rules.shown = Some(text);
                    self.rules.editing = false;
                    self.rules_message(w, "Saved. Takes effect from the next message.", false);
                }
                self.rules_list_again();
            }
            (Waiting::Delete(file), RuleReply::Text { text, .. }) => {
                if self.rules.selected == Some(Selected::File(file)) {
                    self.rules.shown = Some(text);
                    self.rules.editing = false;
                    self.rules_message(w, "Deleted.", false);
                }
                self.rules_list_again();
            }
            (Waiting::KeptDraft, RuleReply::Done) => {
                self.rules.editing = false;
                self.rules_message(w, "Your text is under Kept copies.", false);
                self.rules_refresh(w);
            }
            (Waiting::DeletedCopy, RuleReply::Done) => {
                self.rules.selected = None;
                self.rules.shown = None;
                self.rules_refresh(w);
            }
            (waiting, RuleReply::Error { message, changed }) => match waiting {
                Waiting::List => self.rules_status(w, &message, true),
                // Läs om, så att skillnaden syns. Utkastet rörs inte.
                Waiting::Save(_) | Waiting::Delete(_) if changed => {
                    let text = if matches!(waiting, Waiting::Delete(_)) {
                        "The file changed on disk, so it was not deleted. Check it again."
                    } else {
                        ""
                    };
                    self.rules_message(w, text, true);
                    self.rules_read_selected();
                }
                Waiting::Read(selected) => {
                    if self.rules.selected == Some(selected) {
                        self.rules.shown = Some(RuleText::default());
                        self.rules_message(w, &message, true);
                    }
                }
                _ => self.rules_message(w, &message, true),
            },
            _ => {}
        }
        self.rules_sync(w);
    }

    fn rules_list_again(&mut self) {
        let project = self.rules.project.clone();
        self.rules_send(Waiting::List, RuleOp::List { project });
    }

    /// Behåller valet om filen finns kvar i listan.
    fn rules_after_list(&mut self) {
        let still = match &self.rules.selected {
            Some(Selected::File(id)) => self.rules.files.iter().any(|e| &e.id == id),
            Some(Selected::Copy(name)) => self.rules.copies.iter().any(|c| &c.name == name),
            None => return,
        };
        if still {
            self.rules_read_selected();
        } else if !self.rules.editing {
            self.rules.selected = None;
            self.rules.shown = None;
        }
    }

    fn rules_read_selected(&mut self) {
        let Some(selected) = self.rules.selected.clone() else {
            return;
        };
        let op = match &selected {
            Selected::File(id) => {
                // En fil som inte går att läsa har redan sin förklaring i listan.
                if self
                    .rules
                    .files
                    .iter()
                    .any(|e| &e.id == id && e.problem.is_some())
                {
                    self.rules.shown = Some(RuleText::default());
                    return;
                }
                RuleOp::Read {
                    id: id.clone(),
                    project: (!id.file.is_global())
                        .then(|| self.rules.project.clone())
                        .flatten(),
                }
            }
            Selected::Copy(name) => RuleOp::ReadCopy { name: name.clone() },
        };
        self.rules_send(Waiting::Read(selected), op);
    }

    pub(crate) fn rules_pick_place(&mut self, w: &Phone, index: i32) {
        let Some(place) = usize::try_from(index)
            .ok()
            .and_then(|i| self.rules.places.get(i).copied())
        else {
            return;
        };
        if place != self.rules.computer {
            self.rules.computer = place;
            self.rules.project = None;
        }
        self.rules_enter(w, self.rules.project.clone());
    }

    pub(crate) fn rules_pick_project(&mut self, w: &Phone, index: i32) {
        let Some((_, key)) = usize::try_from(index)
            .ok()
            .and_then(|i| self.rules.projects.get(i).cloned())
        else {
            return;
        };
        self.rules.project = Some(key);
        self.rules_refresh(w);
    }

    pub(crate) fn rules_select(&mut self, w: &Phone, key: &str) {
        self.rules.selected = Selected::parse(key);
        self.rules.shown = None;
        self.rules.editing = false;
        self.rules_message(w, "", false);
        if w.get_online() {
            self.rules_read_selected();
        }
        self.rules_sync(w);
    }

    pub(crate) fn rules_edit(&mut self, w: &Phone) {
        if !matches!(self.rules.selected, Some(Selected::File(_))) || !self.rules_writable(w) {
            return;
        }
        let Some(shown) = self.rules.shown.clone() else {
            return;
        };
        self.rules.editing = true;
        self.rules.base = shown.version;
        self.rules.base_text = shown.content.clone();
        w.global::<Rules>().set_draft(shown.content.into());
        self.rules_message(w, "", false);
        self.rules_sync(w);
    }

    fn rules_dirty(&self, w: &Phone) -> bool {
        self.rules.editing
            && core_rules::normalize(&w.global::<Rules>().get_draft()) != self.rules.base_text
    }

    pub(crate) fn rules_draft_edited(&mut self, w: &Phone) {
        if w.global::<Rules>().get_message_error() && !self.rules.changed() {
            self.rules_message(w, "", false);
        }
        self.rules_sync_editor(w);
    }

    pub(crate) fn rules_save(&mut self, w: &Phone, keep_theirs: bool) {
        let Some(Selected::File(id)) = self.rules.selected.clone() else {
            return;
        };
        if !self.rules.editing || self.rules.saving() || !self.rules_writable(w) {
            return;
        }
        let draft = w.global::<Rules>().get_draft().to_string();
        if draft.trim().is_empty() {
            self.rules_message(w, "Write something first, or use Delete.", true);
            return;
        }
        if draft.len() > core_rules::MAX_BYTES {
            self.rules_message(w, "The text is too large (max 64 KB).", true);
            return;
        }
        let op = RuleOp::Save {
            project: (!id.file.is_global())
                .then(|| self.rules.project.clone())
                .flatten(),
            id: id.clone(),
            content: draft,
            expected: self.rules.base.clone(),
            keep_theirs,
        };
        self.rules_send(Waiting::Save(id), op);
        self.rules_sync(w);
    }

    /// Filen på disk vinner; utkastet sparas som kopia.
    pub(crate) fn rules_reload_theirs(&mut self, w: &Phone) {
        let Some(Selected::File(id)) = self.rules.selected.clone() else {
            return;
        };
        let draft = w.global::<Rules>().get_draft().to_string();
        if draft.trim().is_empty() {
            self.rules.editing = false;
            self.rules_refresh(w);
            return;
        }
        if self.rules.saving() || !self.rules_writable(w) {
            return;
        }
        let op = RuleOp::KeepCopy {
            file: id.file,
            content: draft,
        };
        self.rules_send(Waiting::KeptDraft, op);
        self.rules_sync(w);
    }

    pub(crate) fn rules_cancel(&mut self, w: &Phone) {
        self.rules.editing = false;
        self.rules_message(w, "", false);
        if w.get_online() {
            self.rules_read_selected();
        }
        self.rules_sync(w);
    }

    pub(crate) fn rules_request_delete(&mut self, w: &Phone) {
        if !self.rules_writable(w) {
            return;
        }
        let Some(selected) = &self.rules.selected else {
            return;
        };
        // Globala filer på VM:en och datorn synkas med varandra.
        let note = view::delete_note(selected, &self.rules_place_label(w), true);
        let rules = w.global::<Rules>();
        rules.set_delete_note(note.into());
        rules.set_confirm_delete(true);
    }

    pub(crate) fn rules_delete(&mut self, w: &Phone) {
        w.global::<Rules>().set_confirm_delete(false);
        if !self.rules_writable(w) {
            return;
        }
        match self.rules.selected.clone() {
            Some(Selected::Copy(name)) => {
                self.rules_send(Waiting::DeletedCopy, RuleOp::DeleteCopy { name });
            }
            Some(Selected::File(id)) => {
                let Some(expected) = self.rules.shown.as_ref().and_then(|s| s.version.clone())
                else {
                    return;
                };
                let op = RuleOp::Delete {
                    project: (!id.file.is_global())
                        .then(|| self.rules.project.clone())
                        .flatten(),
                    id: id.clone(),
                    expected,
                };
                self.rules_send(Waiting::Delete(id), op);
            }
            None => {}
        }
        self.rules_sync(w);
    }

    pub(crate) fn rules_discard(&mut self, w: &Phone, save: bool) {
        w.global::<Rules>().set_confirm_discard(false);
        if save {
            self.rules_save(w, false);
        } else {
            self.rules_cancel(w);
        }
    }

    pub(crate) fn rules_back(&mut self, w: &Phone) {
        let rules = w.global::<Rules>();
        if rules.get_confirm_delete() {
            rules.set_confirm_delete(false);
        } else if rules.get_confirm_discard() {
            rules.set_confirm_discard(false);
        } else if self.rules.editing {
            if self.rules_dirty(w) {
                rules.set_confirm_discard(true);
            } else {
                self.rules_cancel(w);
            }
        } else if self.rules.selected.is_some() {
            self.rules.selected = None;
            self.rules.shown = None;
            self.rules_message(w, "", false);
            self.rules_sync(w);
        } else {
            self.rules.pending.clear();
            let back = self.rules.return_page;
            w.set_page(if back > 0 { back } else { 4 });
        }
    }

    /// Datorer har kommit, gått eller ändrat vad de tillåter.
    pub(crate) fn rules_computers_changed(&mut self, w: &Phone) {
        if w.get_page() != PAGE {
            return;
        }
        let gone = self.rules.computer.is_some() && !self.rules_host().is_some_and(|h| h.online);
        if gone && !self.rules.editing {
            self.rules.computer = None;
            self.rules.project = None;
            self.rules_enter(w, None);
            self.rules_status(w, "Computer went offline, switched to VM.", true);
            return;
        }
        self.rules_sync_places();
        self.rules_sync_projects();
        if gone {
            // Osparad text ligger kvar tills datorn är tillbaka.
            self.rules_message(w, "The computer is offline. Your text is still here.", true);
        }
        self.rules_sync(w);
    }

    pub(crate) fn rules_online(&mut self, w: &Phone) {
        if w.get_page() == PAGE {
            self.rules_sync_projects();
            self.rules_refresh(w);
        }
    }

    pub(crate) fn rules_offline(&mut self, w: &Phone) {
        self.rules.pending.clear();
        if w.get_page() == PAGE {
            self.rules_status(w, "Not connected.", true);
            self.rules_sync(w);
        }
    }

    /// En daemon som inte känner till regelfiler. `false` = felet gäller något annat.
    pub(crate) fn rules_on_error(&mut self, w: &Phone, message: &str) -> bool {
        if !message.contains("unknown variant `rules`")
            && !message.contains("unknown variant `computer_rules`")
        {
            return false;
        }
        self.rules.pending.clear();
        self.rules_status(w, core_rules::UPDATE_VM, true);
        self.rules_sync(w);
        true
    }

    pub(crate) fn rules_poll(&mut self, w: &Phone) {
        let late: Vec<Uuid> = self
            .rules
            .pending
            .iter()
            .filter(|(_, (_, sent))| sent.elapsed() >= TIMEOUT)
            .map(|(id, _)| *id)
            .collect();
        for id in late {
            self.rules_on_reply(w, id, RuleReply::error(NO_ANSWER));
        }
    }

    /// Skärmbilder och tester har ingen VM, utan svarar själva på det som väntar.
    #[cfg(not(target_os = "android"))]
    pub(crate) fn rules_waiting(&self) -> Vec<Uuid> {
        self.rules.pending.keys().copied().collect()
    }

    fn rules_sync_editor(&self, w: &Phone) {
        let rules = w.global::<Rules>();
        rules.set_dirty(self.rules_dirty(w));
        rules.set_size_label(view::size_label(rules.get_draft().len()).into());
    }

    pub(crate) fn rules_sync(&self, w: &Phone) {
        let r = &self.rules;
        let rules = w.global::<Rules>();
        let places: Vec<SharedString> = r
            .places
            .iter()
            .map(|p| match p {
                None => "VM".into(),
                Some(id) => self
                    .computers
                    .hosts
                    .iter()
                    .find(|h| h.computer_id == *id)
                    .map_or("Computer", |h| h.name.as_str())
                    .into(),
            })
            .collect();
        rules.set_places(ModelRc::from(places.as_slice()));
        rules.set_place(r.places.iter().position(|p| *p == r.computer).unwrap_or(0) as i32);
        let projects: Vec<SharedString> = r.projects.iter().map(|(n, _)| n.into()).collect();
        rules.set_projects(ModelRc::from(projects.as_slice()));
        rules.set_project(
            r.projects
                .iter()
                .position(|(_, key)| Some(key) == r.project.as_ref())
                .unwrap_or(0) as i32,
        );

        let providers: Vec<Provider> = match self.rules_host() {
            Some(h) if !h.capabilities.providers.is_empty() => Provider::ALL
                .into_iter()
                .filter(|p| h.capabilities.providers.iter().any(|c| c.provider == *p))
                .collect(),
            _ => Provider::ALL.to_vec(),
        };
        // Telefonen vet inte vad kontona heter, bara deras id.
        let account = |_: Provider, id: &str| id.to_string();
        let rows: Vec<RuleRow> = view::rows(
            &r.files,
            &r.copies,
            &providers,
            rules.get_show_all(),
            &account,
        )
        .into_iter()
        .map(|row| RuleRow {
            kind: row.kind.into(),
            key: row.key.into(),
            title: row.title.into(),
            detail: row.detail.into(),
            status: row.status.into(),
            exists: row.exists,
            selected: false,
        })
        .collect();
        rules.set_rows(ModelRc::from(rows.as_slice()));
        rules.set_busy(r.saving());

        let heading = view::heading(r.selected.as_ref(), &r.files, &r.copies, &account);
        let shown = r.shown.clone().unwrap_or_default();
        let bytes = if r.editing {
            rules.get_draft().len()
        } else {
            shown.content.len()
        };
        rules.set_warning(view::warning(r.selected.as_ref(), bytes).into());
        rules.set_kind(heading.kind.into());
        rules.set_title(heading.title.into());
        rules.set_path(heading.detail.into());
        rules.set_hint(heading.hint.into());
        rules.set_problem(heading.problem.into());
        rules.set_loaded(r.shown.is_some());
        rules.set_exists(shown.version.is_some());
        rules.set_editing(r.editing);
        rules.set_creating(r.editing && r.base.is_none());
        rules.set_changed(r.changed());

        rules.set_can_edit(self.rules_writable(w));
        let note = match self.rules_host() {
            Some(h) if h.capabilities.rules && !h.capabilities.allow_rules => format!(
                "Read-only: turn on 'Allow editing agent rules from the phone' in Settings on {}.",
                h.name
            ),
            _ => String::new(),
        };
        rules.set_edit_note(note.into());
        let blocks = if r.editing {
            Vec::new()
        } else {
            render::blocks(&shown.content)
        };
        w.set_rules_blocks(ModelRc::from(blocks.as_slice()));
        self.rules_sync_editor(w);
    }
}

#[cfg(test)]
mod tests;
