//! Dialogen "Agent rules": agenternas regelfiler på den här datorn och på VM:arna, och
//! telefonens begäran om datorns filer. Vilka filer som finns bestäms av `sc_core::rules`.

use super::*;
use crate::remote::{self, rules_sync};
use crate::{MainWindow, RuleRow, Rules, ui};
use sc_core::protocol::ClientMsg;
pub(crate) use sc_core::rules::view::{self, Selected};
use sc_core::rules::{
    self as core_rules, Roots, RuleCopy, RuleEntry, RuleId, RuleOp, RuleReply, RuleText,
};
use slint::{ComponentHandle, ModelRc, VecModel};
use std::path::PathBuf;
use std::time::Duration;

/// Så länge väntar dialogen på en VM.
const TIMEOUT: Duration = Duration::from_secs(15);
const NO_HOME: &str = "Could not find the home folder.";

/// Vad som ska hända efter frågan om osparade ändringar.
#[derive(Clone, Debug, PartialEq)]
pub(crate) enum Next {
    Select(Selected),
    Place(usize),
    Project(usize),
    Close,
}

/// Vad ett väntat svar gäller.
#[derive(Clone, Debug)]
pub(crate) enum Waiting {
    List,
    Read(Selected),
    Save(RuleId),
    Delete(RuleId),
    /// Utkastet sparas som kopia innan filen läses om.
    KeptDraft,
    DeletedCopy,
}

#[derive(Default)]
pub(crate) struct RulesUi {
    /// Tester och skärmbilder pekar om mapparna, så att användarens filer aldrig rörs.
    pub(crate) roots_override: Option<Roots>,
    /// `None` = den här datorn, annars en VM.
    pub(crate) place: Option<String>,
    places: Vec<Option<String>>,
    /// Valt projekt på platsen, som mapp.
    pub(crate) project: Option<String>,
    projects: Vec<(String, String)>,
    pub(crate) files: Vec<RuleEntry>,
    pub(crate) copies: Vec<RuleCopy>,
    pub(crate) selected: Option<Selected>,
    /// Det valda som det senast lästes. `None` = läses in.
    pub(crate) shown: Option<RuleText>,
    pub(crate) draft: String,
    pub(crate) editing: bool,
    /// Versionen som utkastet bygger på. `None` = en ny fil.
    base: Option<String>,
    base_text: String,
    pub(crate) pending: HashMap<Uuid, Waiting>,
    after: Option<Next>,
}

impl RulesUi {
    pub(crate) fn dirty(&self) -> bool {
        self.editing && core_rules::normalize(&self.draft) != self.base_text
    }

    fn saving(&self) -> bool {
        self.pending
            .values()
            .any(|w| !matches!(w, Waiting::List | Waiting::Read(_)))
    }

    /// Filen har ändrats sedan utkastet påbörjades.
    fn changed(&self) -> bool {
        self.editing && self.shown.as_ref().is_some_and(|s| s.version != self.base)
    }
}

/// Kopplar dialogens knappar.
pub(crate) fn bind(window: &MainWindow) {
    let rules = window.global::<Rules>();
    rules.on_show(|| {
        with_app(App::rules_show);
    });
    rules.on_close(|| {
        with_app(|a| a.rules_go(Next::Close));
    });
    rules.on_refresh(|| {
        with_app(App::rules_refresh);
    });
    rules.on_open_folder(|| {
        with_app(|a| a.rules_open_folder());
    });
    rules.on_pick_place(|i| {
        with_app(|a| a.rules_go(Next::Place(i.max(0) as usize)));
    });
    rules.on_pick_project(|i| {
        with_app(|a| a.rules_go(Next::Project(i.max(0) as usize)));
    });
    rules.on_toggle_show_all(|| {
        with_app(|a| {
            let rules = a.window.global::<Rules>();
            rules.set_show_all(!rules.get_show_all());
            a.rules_sync_ui();
        });
    });
    rules.on_select(|key| {
        if let Some(selected) = Selected::parse(&key) {
            with_app(|a| a.rules_go(Next::Select(selected)));
        }
    });
    rules.on_edit(|| {
        with_app(App::rules_edit);
    });
    rules.on_draft_edited(|text| {
        with_app(|a| a.rules_draft_edited(&text));
    });
    rules.on_save(|| {
        with_app(|a| a.rules_save(false));
    });
    rules.on_overwrite(|| {
        with_app(|a| a.rules_save(true));
    });
    rules.on_reload(|| {
        with_app(App::rules_reload_theirs);
    });
    rules.on_cancel(|| {
        with_app(App::rules_cancel);
    });
    rules.on_request_delete(|| {
        with_app(App::rules_request_delete);
    });
    rules.on_delete(|| {
        with_app(App::rules_delete);
    });
    rules.on_discard(|save| {
        with_app(|a| a.rules_discard(save));
    });
    rules.on_keep_editing(|| {
        with_app(App::rules_keep_editing);
    });
}

impl App {
    /// Agenternas mappar på den här datorn. Tester får aldrig de riktiga.
    pub(crate) fn rules_roots(&self) -> Option<Roots> {
        self.rules.roots_override.clone().or_else(
            || {
                if cfg!(test) { None } else { Roots::from_env() }
            },
        )
    }

    fn rules_places(&self) -> Vec<Option<String>> {
        std::iter::once(None)
            .chain(self.config.targets.iter().map(|t| Some(t.name.clone())))
            .collect()
    }

    /// Platsen och mappen för den visade chatten eller det valda projektet.
    fn rules_context(&self) -> (Option<String>, Option<String>) {
        let of = |target: &Target, path: &str, project: Uuid| {
            let place = match target {
                Target::Local => None,
                Target::Remote { name } => Some(name.clone()),
            };
            let path = (!sc_core::is_standalone_project(project, target)).then(|| path.to_string());
            (place, path)
        };
        if let Some(s) = self.current_session() {
            return of(&s.target, &s.workdir, s.project_id);
        }
        self.selected_project
            .and_then(|id| self.projects.iter().find(|p| p.id == id))
            .map(|p| of(&p.target, &p.path, p.id))
            .unwrap_or_default()
    }

    fn rules_projects(&self, place: Option<&str>) -> Vec<(String, String)> {
        let mut projects: Vec<(String, String)> = self
            .projects
            .iter()
            .filter(|p| match &p.target {
                Target::Local => place.is_none(),
                Target::Remote { name } => place == Some(name),
            })
            .filter(|p| !sc_core::is_standalone_project(p.id, &p.target))
            .map(|p| (p.name.clone(), p.path.clone()))
            .collect();
        projects.sort_by_key(|(name, _)| name.to_lowercase());
        projects
    }

    pub fn rules_show(&mut self) {
        let (place, project) = self.rules_context();
        let rules = self.window.global::<Rules>();
        rules.set_message("".into());
        rules.set_message_error(false);
        rules.set_confirm_delete(false);
        rules.set_confirm_discard(false);
        rules.set_open(true);
        self.rules.selected = None;
        self.rules_enter(place, project);
        // Ett eventuellt byte på VM:en syns innan användaren börjar redigera.
        rules_sync::sync_all(self);
    }

    /// Visar en plats från början.
    fn rules_enter(&mut self, place: Option<String>, project: Option<String>) {
        let r = &mut self.rules;
        r.pending.clear();
        r.after = None;
        r.editing = false;
        r.shown = None;
        r.files.clear();
        r.copies.clear();
        self.rules.places = self.rules_places();
        self.rules.projects = self.rules_projects(place.as_deref());
        let project = project
            .filter(|p| self.rules.projects.iter().any(|(_, path)| path == p))
            .or_else(|| self.rules.projects.first().map(|(_, path)| path.clone()));
        self.rules.project = project;
        self.rules.place = place;
        self.rules_refresh();
    }

    pub fn rules_refresh(&mut self) {
        self.rules_status("", false);
        if let Some(vm) = self.rules.place.clone()
            && !self.remote.is_connected(&vm)
        {
            if let Some(target) = self.config.target(&vm).cloned() {
                self.rules_status(&format!("Connecting to {vm}…"), false);
                remote::ensure_connected(self, target);
            }
            self.rules_sync_ui();
            return;
        }
        let project = self.rules.project.clone();
        self.rules_send(Waiting::List, RuleOp::List { project });
        self.rules_sync_ui();
    }

    fn rules_status(&self, text: &str, error: bool) {
        let rules = self.window.global::<Rules>();
        rules.set_status(text.into());
        rules.set_status_error(error);
    }

    fn rules_message(&self, text: &str, error: bool) {
        let rules = self.window.global::<Rules>();
        rules.set_message(text.into());
        rules.set_message_error(error);
    }

    /// Utför på den här datorn direkt, eller skickar till VM:en och väntar.
    fn rules_send(&mut self, waiting: Waiting, op: RuleOp) {
        let id = Uuid::new_v4();
        self.rules.pending.insert(id, waiting);
        let Some(vm) = self.rules.place.clone() else {
            let reply = match self.rules_roots() {
                Some(roots) => core_rules::handle(&roots, op, |p| Ok(PathBuf::from(p))),
                None => RuleReply::error(NO_HOME),
            };
            self.rules_reply(id, reply);
            return;
        };
        if rules_sync::is_unsupported(self, &vm) {
            self.rules_reply(id, RuleReply::error(core_rules::UPDATE_VM));
            return;
        }
        if !self.remote.send(&vm, ClientMsg::Rules { id, op }) {
            let message = format!("Not connected to {vm}. Press Refresh to try again.");
            self.rules_reply(id, RuleReply::error(message));
            return;
        }
        slint::Timer::single_shot(TIMEOUT, move || {
            with_app(|a| a.rules_timeout(id));
        });
    }

    pub(crate) fn rules_timeout(&mut self, id: Uuid) {
        if self.rules.pending.contains_key(&id) {
            let vm = self.rules.place.clone().unwrap_or_default();
            let message = format!("No answer from {vm}. Check the connection and try again.");
            self.rules_reply(id, RuleReply::error(message));
        }
    }

    /// Daemonen på `vm` kan inte regelfiler.
    pub(crate) fn rules_unsupported(&mut self, vm: &str) {
        if self.rules.place.as_deref() != Some(vm) {
            return;
        }
        self.rules.pending.clear();
        if self.window.global::<Rules>().get_open() {
            self.rules_status(core_rules::UPDATE_VM, true);
            self.rules_sync_ui();
        }
    }

    pub(crate) fn rules_connected(&mut self, vm: &str) {
        if self.window.global::<Rules>().get_open() && self.rules.place.as_deref() == Some(vm) {
            self.rules_refresh();
        }
    }

    /// Synken har ändrat datorns filer.
    pub(crate) fn rules_changed_locally(&mut self) {
        if self.window.global::<Rules>().get_open() && self.rules.place.is_none() {
            self.rules_refresh();
        }
    }

    pub(crate) fn rules_reply(&mut self, id: Uuid, reply: RuleReply) {
        // Ett svar på något som inte längre visas.
        let Some(waiting) = self.rules.pending.remove(&id) else {
            return;
        };
        match (waiting, reply) {
            (Waiting::List, RuleReply::List { files, copies, .. }) => {
                self.rules.files = files;
                self.rules.copies = copies;
                self.rules_status("", false);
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
                if self.rules.selected == Some(Selected::File(file.clone())) {
                    self.rules.shown = Some(text);
                    self.rules.editing = false;
                    self.rules_message("Saved. Takes effect from the next message.", false);
                }
                self.rules_after_write(&file);
                if let Some(next) = self.rules.after.take() {
                    self.rules_go(next);
                }
            }
            (Waiting::Delete(file), RuleReply::Text { text, .. }) => {
                if self.rules.selected == Some(Selected::File(file.clone())) {
                    self.rules.shown = Some(text);
                    self.rules.editing = false;
                    self.rules_message("Deleted.", false);
                }
                self.rules_after_write(&file);
            }
            (Waiting::KeptDraft, RuleReply::Done) => {
                self.rules.editing = false;
                self.rules_message("Your text is under Kept copies.", false);
                self.rules_refresh();
            }
            (Waiting::DeletedCopy, RuleReply::Done) => {
                self.rules.selected = None;
                self.rules.shown = None;
                self.rules_refresh();
            }
            (waiting, RuleReply::Error { message, changed }) => {
                self.rules.after = None;
                match waiting {
                    Waiting::List => self.rules_status(&message, true),
                    // Läs om, så att skillnaden syns. Utkastet rörs inte.
                    Waiting::Save(_) | Waiting::Delete(_) if changed => {
                        let text = if matches!(waiting, Waiting::Delete(_)) {
                            "The file changed on disk, so it was not deleted. Check it again."
                        } else {
                            ""
                        };
                        self.rules_message(text, true);
                        self.rules_read_selected();
                    }
                    Waiting::Read(selected) => {
                        if self.rules.selected == Some(selected) {
                            self.rules.shown = Some(RuleText::default());
                            self.rules_message(&message, true);
                        }
                    }
                    _ => self.rules_message(&message, true),
                }
            }
            _ => {}
        }
        self.rules_sync_ui();
    }

    fn rules_after_write(&mut self, file: &RuleId) {
        if file.file.is_global() && file.account.is_none() {
            rules_sync::sync_all(self);
        }
        let project = self.rules.project.clone();
        self.rules_send(Waiting::List, RuleOp::List { project });
    }

    fn rules_entry(&self, id: &RuleId) -> Option<&RuleEntry> {
        self.rules.files.iter().find(|e| &e.id == id)
    }

    /// Behåller valet, eller väljer den första filen.
    fn rules_after_list(&mut self) {
        let still = match &self.rules.selected {
            Some(Selected::File(id)) => self.rules_entry(id).is_some(),
            Some(Selected::Copy(name)) => self.rules.copies.iter().any(|c| &c.name == name),
            None => false,
        };
        if !still && !self.rules.editing {
            self.rules.selected = self
                .rules
                .files
                .iter()
                .find(|e| e.exists)
                .or_else(|| self.rules.files.first())
                .map(|e| Selected::File(e.id.clone()));
            self.rules.shown = None;
        }
        self.rules_read_selected();
    }

    fn rules_read_selected(&mut self) {
        let Some(selected) = self.rules.selected.clone() else {
            return;
        };
        let op = match &selected {
            Selected::File(id) => {
                // En fil som inte går att läsa har redan sin förklaring i listan.
                if self.rules_entry(id).is_some_and(|e| e.problem.is_some()) {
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

    /// Byter val, plats eller projekt, eller stänger. Osparad text frågas om först.
    pub(crate) fn rules_go(&mut self, next: Next) {
        if matches!(&next, Next::Select(s) if self.rules.selected.as_ref() == Some(s)) {
            return;
        }
        if self.rules.dirty() {
            self.rules.after = Some(next);
            self.window.global::<Rules>().set_confirm_discard(true);
            return;
        }
        self.rules.editing = false;
        match next {
            Next::Select(selected) => {
                self.rules.selected = Some(selected);
                self.rules.shown = None;
                self.rules_message("", false);
                self.rules_read_selected();
                self.rules_sync_ui();
            }
            Next::Place(i) => {
                let Some(place) = self.rules.places.get(i).cloned() else {
                    return;
                };
                if place == self.rules.place {
                    return;
                }
                let (here, project) = self.rules_context();
                let project = project.filter(|_| here == place);
                self.rules.selected = None;
                self.rules_message("", false);
                self.rules_enter(place, project);
            }
            Next::Project(i) => {
                let Some((_, path)) = self.rules.projects.get(i).cloned() else {
                    return;
                };
                self.rules.project = Some(path);
                self.rules.shown = None;
                self.rules_message("", false);
                self.rules_refresh();
            }
            Next::Close => {
                self.rules.pending.clear();
                self.rules.after = None;
                let rules = self.window.global::<Rules>();
                rules.set_confirm_delete(false);
                rules.set_confirm_discard(false);
                rules.set_open(false);
            }
        }
    }

    pub fn rules_edit(&mut self) {
        let Some(Selected::File(_)) = self.rules.selected else {
            return;
        };
        let Some(shown) = self.rules.shown.clone() else {
            return;
        };
        self.rules.editing = true;
        self.rules.base = shown.version;
        self.rules.base_text = shown.content.clone();
        self.rules.draft = shown.content;
        self.rules_message("", false);
        self.rules_sync_ui();
        self.window
            .global::<Rules>()
            .set_draft(self.rules.draft.as_str().into());
    }

    pub fn rules_draft_edited(&mut self, text: &str) {
        self.rules.draft = text.to_string();
        if self.window.global::<Rules>().get_message_error() && !self.rules.changed() {
            self.rules_message("", false);
        }
        self.rules_sync_editor();
    }

    pub fn rules_save(&mut self, keep_theirs: bool) {
        let Some(Selected::File(id)) = self.rules.selected.clone() else {
            return;
        };
        if !self.rules.editing || self.rules.saving() {
            return;
        }
        if self.rules.draft.trim().is_empty() {
            self.rules_message("Write something first, or use Delete.", true);
            return;
        }
        let op = RuleOp::Save {
            project: (!id.file.is_global())
                .then(|| self.rules.project.clone())
                .flatten(),
            id: id.clone(),
            content: self.rules.draft.clone(),
            expected: self.rules.base.clone(),
            keep_theirs,
        };
        self.rules_send(Waiting::Save(id), op);
        self.rules_sync_ui();
    }

    /// Filen på disk vinner; utkastet sparas som kopia.
    pub fn rules_reload_theirs(&mut self) {
        let Some(Selected::File(id)) = self.rules.selected.clone() else {
            return;
        };
        if self.rules.draft.trim().is_empty() {
            self.rules.editing = false;
            self.rules_refresh();
            return;
        }
        let op = RuleOp::KeepCopy {
            file: id.file,
            content: self.rules.draft.clone(),
        };
        self.rules_send(Waiting::KeptDraft, op);
        self.rules_sync_ui();
    }

    pub fn rules_cancel(&mut self) {
        self.rules.editing = false;
        self.rules.after = None;
        self.rules_message("", false);
        self.rules_read_selected();
        self.rules_sync_ui();
    }

    pub fn rules_request_delete(&mut self) {
        let Some(selected) = &self.rules.selected else {
            return;
        };
        let place = self.rules.place.as_deref().unwrap_or("this computer");
        let note = view::delete_note(selected, place, !self.config.targets.is_empty());
        let rules = self.window.global::<Rules>();
        rules.set_delete_note(note.into());
        rules.set_confirm_delete(true);
    }

    pub fn rules_delete(&mut self) {
        self.window.global::<Rules>().set_confirm_delete(false);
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
        self.rules_sync_ui();
    }

    pub fn rules_discard(&mut self, save: bool) {
        self.window.global::<Rules>().set_confirm_discard(false);
        if save {
            // `after` utförs när sparandet har lyckats.
            self.rules_save(false);
            if self.rules.editing && !self.rules.saving() {
                self.rules.after = None;
            }
        } else if let Some(next) = self.rules.after.take() {
            self.rules.editing = false;
            self.rules_go(next);
        }
    }

    pub fn rules_keep_editing(&mut self) {
        self.rules.after = None;
        self.window.global::<Rules>().set_confirm_discard(false);
    }

    pub fn rules_open_folder(&mut self) {
        if self.rules.place.is_some() {
            return;
        }
        let Some(dir) = self.rules_selected_path().and_then(|p| {
            p.ancestors()
                .skip(1)
                .find(|d| d.is_dir())
                .map(PathBuf::from)
        }) else {
            return;
        };
        let opener = if cfg!(windows) {
            "explorer"
        } else if cfg!(target_os = "macos") {
            "open"
        } else {
            "xdg-open"
        };
        let message = match std::process::Command::new(opener).arg(&dir).spawn() {
            Ok(_) => format!("Opened {}", dir.display()),
            Err(_) => format!("Folder: {}", dir.display()),
        };
        self.rules_message(&message, false);
    }

    /// Den valda filens sökväg på den här datorn.
    fn rules_selected_path(&self) -> Option<PathBuf> {
        let roots = self.rules_roots()?;
        match self.rules.selected.as_ref()? {
            Selected::File(id) => {
                let project = self.rules.project.as_deref().map(std::path::Path::new);
                core_rules::path_for(&roots, id, project).ok()
            }
            Selected::Copy(name) => Some(roots.copies.join(name)),
        }
    }

    fn rules_account_label(&self, provider: Provider, id: &str) -> String {
        self.config
            .accounts
            .iter()
            .find(|a| {
                a.provider == provider
                    && a.id == id
                    && a.target.as_deref() == self.rules.place.as_deref()
            })
            .map_or_else(|| id.to_string(), |a| a.label.clone())
    }

    fn rules_rows(&self) -> Vec<RuleRow> {
        let selected = self.rules.selected.as_ref().map(Selected::key);
        view::rows(
            &self.rules.files,
            &self.rules.copies,
            &self.config.enabled_providers(),
            self.window.global::<Rules>().get_show_all(),
            &|provider, id| self.rules_account_label(provider, id),
        )
        .into_iter()
        .map(|row| RuleRow {
            selected: selected.as_ref() == Some(&row.key),
            kind: row.kind.into(),
            key: row.key.into(),
            title: row.title.into(),
            detail: row.detail.into(),
            status: row.status.into(),
            exists: row.exists,
        })
        .collect()
    }

    fn rules_sync_editor(&self) {
        let rules = self.window.global::<Rules>();
        rules.set_dirty(self.rules.dirty());
        rules.set_size_label(view::size_label(self.rules.draft.len()).into());
    }

    pub(crate) fn rules_sync_ui(&self) {
        let r = &self.rules;
        let rules = self.window.global::<Rules>();
        let places: Vec<SharedString> = r
            .places
            .iter()
            .map(|p| p.clone().unwrap_or_else(|| "This computer".into()).into())
            .collect();
        rules.set_places(ModelRc::new(VecModel::from(places)));
        rules.set_place(r.places.iter().position(|p| *p == r.place).unwrap_or(0) as i32);
        let projects: Vec<SharedString> = r.projects.iter().map(|(n, _)| n.into()).collect();
        rules.set_projects(ModelRc::new(VecModel::from(projects)));
        rules.set_project(
            r.projects
                .iter()
                .position(|(_, p)| Some(p) == r.project.as_ref())
                .unwrap_or(0) as i32,
        );
        rules.set_rows(ModelRc::new(VecModel::from(self.rules_rows())));
        rules.set_busy(r.saving());

        let shown = r.shown.clone().unwrap_or_default();
        let heading = view::heading(r.selected.as_ref(), &r.files, &r.copies, &|provider, id| {
            self.rules_account_label(provider, id)
        });
        // På den här datorn visas hela sökvägen.
        let path = match &r.selected {
            Some(Selected::File(_)) if heading.kind == "file" && r.place.is_none() => self
                .rules_selected_path()
                .map_or_else(|| heading.detail.clone(), |p| p.display().to_string()),
            _ => heading.detail.clone(),
        };
        let bytes = if r.editing {
            r.draft.len()
        } else {
            shown.content.len()
        };
        let kind = heading.kind;
        let warning = view::warning(r.selected.as_ref(), bytes);
        rules.set_kind(kind.into());
        rules.set_title(heading.title.into());
        rules.set_path(path.into());
        rules.set_hint(heading.hint.into());
        rules.set_warning(warning.into());
        rules.set_problem(heading.problem.into());
        rules.set_loaded(r.shown.is_some());
        rules.set_exists(shown.version.is_some());
        rules.set_can_open_folder(r.place.is_none() && !kind.is_empty());
        rules.set_editing(r.editing);
        rules.set_creating(r.editing && r.base.is_none());
        rules.set_changed(r.changed());
        let preview = if r.editing {
            Vec::new()
        } else {
            ui::message_blocks(&shown.content)
        };
        self.window.set_rules_blocks(preview.as_slice().into());
        self.rules_sync_editor();
    }

    /// Telefonens begäran om den här datorns filer. Projektet anges med sitt id, så att
    /// telefonen aldrig väljer mapp själv.
    pub(crate) fn rules_for_phone(&mut self, op: RuleOp) -> RuleReply {
        if op.writes() && !self.config.allow_phone_rules {
            return RuleReply::error(core_rules::PHONE_OFF);
        }
        let Some(roots) = self.rules_roots() else {
            return RuleReply::error(NO_HOME);
        };
        let Ok(projects) = crate::relay::own_projects(&self.store) else {
            return RuleReply::error("Cannot read projects.");
        };
        let global = match &op {
            RuleOp::Save { id, .. } | RuleOp::Delete { id, .. } => {
                id.file.is_global() && id.account.is_none()
            }
            _ => false,
        };
        let writes = op.writes();
        let reply = core_rules::handle(&roots, op, |project| {
            projects
                .iter()
                .find(|p| p.id.to_string() == project)
                .map(|p| PathBuf::from(&p.path))
                .ok_or_else(|| "Unknown project on this computer.".to_string())
        });
        if writes && !matches!(reply, RuleReply::Error { .. }) {
            if global {
                rules_sync::sync_all(self);
            }
            self.rules_changed_locally();
        }
        reply
    }
}

#[cfg(test)]
mod tests;
