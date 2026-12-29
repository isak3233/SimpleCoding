//! Workflows page/dialog logic: list, read, create, edit, delete, reset to default,
//! unsaved-changes guard, and "Write with AI" / "Improve with AI" hidden runs.

use super::*;
use crate::remote::workflow_sync::{self, Step};
use crate::{WorkflowRow, ui, workflow};
use sc_core::workflows::{self as core_wf, Scope};
use std::path::PathBuf;

#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) enum PendingWfAction {
    Select { id: String, scope: Scope },
    New,
    Close,
}

pub(crate) struct WorkflowAiRun {
    pub(crate) id: Uuid,
    pub(crate) ctl: RunCtl,
    pub(crate) provider: Provider,
    pub(crate) text: String,
    pub(crate) error: Option<String>,
}

#[derive(Default)]
pub(crate) struct WorkflowUi {
    /// Optional override for tests and screenshots so user files are never touched.
    pub(crate) global_dir_override: Option<PathBuf>,
    pub(crate) list: Vec<workflow::Workflow>,
    pub(crate) selected: Option<(String, Scope)>,
    pub(crate) saved_text: String,
    pub(crate) draft: String,
    pub(crate) editing: bool,
    pub(crate) is_new: bool,
    pub(crate) new_display_name: String,
    pub(crate) pending: Option<PendingWfAction>,
    pub(crate) ai_run: Option<WorkflowAiRun>,
    /// Vilken VM varje synkad ändring kom från.
    pub(crate) pulled_from: HashMap<String, String>,
}

impl App {
    pub(crate) fn wf_global_dir(&self) -> Option<PathBuf> {
        self.wf
            .global_dir_override
            .clone()
            .or_else(workflow::global_dir)
    }

    /// Current local project `(name, path)` for project-scoped workflows, if any.
    fn wf_project(&self) -> Option<(String, PathBuf)> {
        if let Some(s) = self.current_session()
            && s.target == Target::Local
        {
            let name = self
                .projects
                .iter()
                .find(|p| p.id == s.project_id)
                .map(|p| p.name.clone())
                .unwrap_or_else(|| Project::new(&s.workdir, Target::Local).name);
            return Some((name, PathBuf::from(&s.workdir)));
        }
        if let Some(pid) = self.selected_project
            && let Some(p) = self.projects.iter().find(|p| p.id == pid)
            && p.target == Target::Local
        {
            return Some((p.name.clone(), PathBuf::from(&p.path)));
        }
        None
    }

    fn wf_dir_for(&self, scope: Scope) -> Option<PathBuf> {
        match scope {
            Scope::Global => self.wf_global_dir(),
            Scope::Project => self.wf_project().map(|(_, p)| workflow::project_dir(&p)),
        }
    }

    fn wf_is_dirty(&self) -> bool {
        if !self.wf.editing {
            return false;
        }
        if self.wf.ai_run.is_some() {
            return true;
        }
        if self.wf.is_new {
            !self.wf.draft.trim().is_empty()
        } else {
            self.wf.draft != self.wf.saved_text
        }
    }

    fn wf_reload_list(&mut self) {
        let global = self.wf_global_dir();
        if let Some(dir) = global.as_deref() {
            workflow::ensure_defaults(dir);
        }
        let project = self.wf_project().map(|(_, p)| p);
        self.wf.list = workflow::list(global.as_deref(), project.as_deref());
    }

    fn wf_load_selected(&mut self) {
        self.wf.saved_text.clear();
        self.wf.draft.clear();
        let Some((id, scope)) = self.wf.selected.clone() else {
            return;
        };
        let Some(dir) = self.wf_dir_for(scope) else {
            return;
        };
        match core_wf::read(&dir, &id) {
            Ok(text) => {
                self.wf.saved_text = text.clone();
                self.wf.draft = text;
            }
            Err(e) => {
                self.window.set_wf_message(e.into());
                self.window.set_wf_message_error(true);
            }
        }
    }

    fn wf_cancel_ai(&mut self) {
        if let Some(run) = self.wf.ai_run.take() {
            run.ctl.cancel();
        }
        self.window.set_wf_ai_busy(false);
    }

    pub(crate) fn wf_sync_ui(&self) {
        let w = &self.window;
        let global = self.wf_global_dir();
        let project = self.wf_project();
        w.set_wf_has_project(project.is_some());
        w.set_wf_project_name(project.as_ref().map_or("", |(n, _)| n.as_str()).into());

        let selected = self.wf.selected.as_ref();
        let mut rows: Vec<WorkflowRow> = self
            .wf
            .list
            .iter()
            .map(|wf| {
                let overrides_global = wf.scope == Scope::Project
                    && global
                        .as_deref()
                        .is_some_and(|g| core_wf::exists(g, &wf.id));
                let is_selected = !self.wf.is_new
                    && selected.is_some_and(|(id, sc)| id == &wf.id && *sc == wf.scope);
                WorkflowRow {
                    id: wf.id.as_str().into(),
                    name: wf.name.as_str().into(),
                    scope: wf.scope.id().into(),
                    overrides_global,
                    is_default: core_wf::is_default(&wf.id),
                    selected: is_selected,
                }
            })
            .collect();
        if self.wf.is_new
            && let Some((id, scope)) = selected
        {
            let name = core_wf::title(&self.wf.draft)
                .or_else(|| {
                    (!self.wf.new_display_name.is_empty()).then(|| self.wf.new_display_name.clone())
                })
                .unwrap_or_else(|| id.clone());
            let overrides_global = *scope == Scope::Project
                && global.as_deref().is_some_and(|g| core_wf::exists(g, id));
            rows.push(WorkflowRow {
                id: id.as_str().into(),
                name: name.into(),
                scope: scope.id().into(),
                overrides_global,
                is_default: core_wf::is_default(id),
                selected: true,
            });
        }
        w.set_wf_rows(ModelRc::new(VecModel::from(rows)));

        if let Some((id, scope)) = selected {
            let name = if self.wf.is_new {
                core_wf::title(&self.wf.draft)
                    .or_else(|| {
                        (!self.wf.new_display_name.is_empty())
                            .then(|| self.wf.new_display_name.clone())
                    })
                    .unwrap_or_else(|| id.clone())
            } else {
                self.wf
                    .list
                    .iter()
                    .find(|wf| &wf.id == id && wf.scope == *scope)
                    .map(|wf| wf.name.clone())
                    .unwrap_or_else(|| id.clone())
            };
            let overrides_global = *scope == Scope::Project
                && global.as_deref().is_some_and(|g| core_wf::exists(g, id));
            let default_text = core_wf::default_content(id);
            let current_text = if self.wf.editing {
                &self.wf.draft
            } else {
                &self.wf.saved_text
            };
            let modified_default = default_text.is_some_and(|d| {
                current_text.replace("\r\n", "\n").trim() != d.replace("\r\n", "\n").trim()
            });
            w.set_wf_selected_id(id.as_str().into());
            w.set_wf_selected_name(name.into());
            w.set_wf_selected_scope(scope.id().into());
            w.set_wf_selected_overrides(overrides_global);
            w.set_wf_selected_default(default_text.is_some());
            w.set_wf_selected_modified_default(modified_default);
            w.set_wf_preview_blocks(ui::message_blocks(&self.wf.saved_text).as_slice().into());
        } else {
            w.set_wf_selected_id("".into());
            w.set_wf_selected_name("".into());
            w.set_wf_selected_scope("".into());
            w.set_wf_selected_overrides(false);
            w.set_wf_selected_default(false);
            w.set_wf_selected_modified_default(false);
            w.set_wf_preview_blocks(Default::default());
        }

        w.set_wf_editing(self.wf.editing);
        w.set_wf_is_new(self.wf.is_new);
        w.set_wf_draft(self.wf.draft.as_str().into());
        w.set_wf_ai_busy(self.wf.ai_run.is_some());
        w.set_wf_ai_agent(default_leader(&self.config).label().into());
        self.wf_sync_editor_flags();
    }

    fn wf_sync_editor_flags(&self) {
        let w = &self.window;
        w.set_wf_dirty(self.wf_is_dirty());
        w.set_wf_has_draft_text(!self.wf.draft.trim().is_empty());
        let bytes = self.wf.draft.len();
        let max_kb = core_wf::MAX_BYTES / 1024;
        let label = if bytes >= 1024 {
            format!("{:.1} / {max_kb} KB", bytes as f64 / 1024.0)
        } else {
            format!("{bytes} B / {max_kb} KB")
        };
        w.set_wf_size_label(label.into());
        if let Some((id, _)) = self.wf.selected.as_ref()
            && let Some(default_text) = core_wf::default_content(id)
        {
            let text = if self.wf.editing {
                &self.wf.draft
            } else {
                &self.wf.saved_text
            };
            w.set_wf_selected_modified_default(
                text.replace("\r\n", "\n").trim() != default_text.replace("\r\n", "\n").trim(),
            );
        }
    }

    pub fn open_workflows(&mut self) {
        self.wf_cancel_ai();
        self.wf.editing = false;
        self.wf.is_new = false;
        self.wf.pending = None;
        self.wf_reload_list();
        let active_id = self
            .current_session()
            .and_then(|s| s.workflow.as_deref())
            .map(str::to_owned);
        self.wf.selected = active_id
            .and_then(|id| {
                self.wf
                    .list
                    .iter()
                    .find(|wf| wf.id == id)
                    .map(|wf| (wf.id.clone(), wf.scope))
            })
            .or_else(|| self.wf.list.first().map(|wf| (wf.id.clone(), wf.scope)));
        self.wf_load_selected();
        let w = &self.window;
        w.set_wf_message("".into());
        w.set_wf_message_error(false);
        w.set_wf_ai_prompt("".into());
        w.set_wf_ai_status("".into());
        w.set_wf_ai_error("".into());
        w.set_wf_new_open(false);
        w.set_wf_confirm_delete(false);
        w.set_wf_confirm_discard(false);
        self.wf_sync_ui();
        w.set_wf_open(true);
        workflow_sync::sync_all(self);
    }

    /// Synken har ändrat globala workflows. En text som redigeras lämnas orörd.
    pub(crate) fn wf_pulled(&mut self, from: &str, ids: Vec<String>) {
        for id in ids {
            self.wf.pulled_from.insert(id, from.into());
        }
        if !self.window.get_wf_open() {
            return;
        }
        self.wf_reload_list();
        if !self.wf.editing {
            let found = self.wf.selected.as_ref().is_some_and(|(id, scope)| {
                self.wf
                    .list
                    .iter()
                    .any(|w| &w.id == id && w.scope == *scope)
            });
            if !found {
                self.wf.selected = self.wf.list.first().map(|w| (w.id.clone(), w.scope));
            }
            self.wf_load_selected();
        }
        self.wf_sync_ui();
    }

    /// Filens text om den ändrats sedan den visades.
    fn wf_changed_on_disk(&self, dir: &std::path::Path, id: &str) -> Option<String> {
        let disk = core_wf::read(dir, id).ok()?;
        (workflow_sync::normalize(&disk) != workflow_sync::normalize(&self.wf.saved_text))
            .then_some(disk)
    }

    pub fn wf_close_request(&mut self) {
        if self.wf_is_dirty() {
            self.wf.pending = Some(PendingWfAction::Close);
            self.window.set_wf_confirm_discard(true);
            return;
        }
        self.wf_cancel_ai();
        self.wf.editing = false;
        self.wf.is_new = false;
        self.wf.pending = None;
        let w = &self.window;
        w.set_wf_new_open(false);
        w.set_wf_confirm_delete(false);
        w.set_wf_confirm_discard(false);
        w.set_wf_open(false);
    }

    pub fn wf_select(&mut self, id: &str, scope_str: &str) {
        let scope = Scope::from_id(scope_str).unwrap_or(Scope::Global);
        if !self.wf.is_new
            && self
                .wf
                .selected
                .as_ref()
                .is_some_and(|(sid, sc)| sid == id && *sc == scope)
        {
            return;
        }
        if self.wf_is_dirty() {
            self.wf.pending = Some(PendingWfAction::Select {
                id: id.to_string(),
                scope,
            });
            self.window.set_wf_confirm_discard(true);
            return;
        }
        self.wf_cancel_ai();
        self.wf.editing = false;
        self.wf.is_new = false;
        self.wf.selected = Some((id.to_string(), scope));
        self.window.set_wf_message("".into());
        self.window.set_wf_message_error(false);
        self.wf_load_selected();
        self.wf_sync_ui();
    }

    pub fn wf_start_edit(&mut self) {
        if self.wf.selected.is_none() {
            return;
        }
        self.wf.editing = true;
        self.wf.is_new = false;
        self.wf.draft = self.wf.saved_text.clone();
        self.window.set_wf_message("".into());
        self.window.set_wf_message_error(false);
        self.window.set_wf_ai_status("".into());
        self.window.set_wf_ai_error("".into());
        self.wf_sync_ui();
    }

    pub fn wf_draft_edited(&mut self, text: &str) {
        self.wf.draft = text.to_string();
        if self.window.get_wf_message_error() {
            self.window.set_wf_message("".into());
            self.window.set_wf_message_error(false);
        }
        self.wf_sync_editor_flags();
    }

    pub fn wf_save(&mut self) -> bool {
        if self.wf.ai_run.is_some() {
            return false;
        }
        let Some((id, scope)) = self.wf.selected.clone() else {
            return false;
        };
        if self.wf.draft.trim().is_empty() {
            self.window
                .set_wf_message("Write some instructions before saving.".into());
            self.window.set_wf_message_error(true);
            return false;
        }
        let Some(dir) = self.wf_dir_for(scope) else {
            self.window
                .set_wf_message("Could not locate the workflows folder.".into());
            self.window.set_wf_message_error(true);
            return false;
        };
        // Har en synk ändrat filen sedan den öppnades gäller samma regler som där.
        let mut content = self.wf.draft.clone();
        if scope == Scope::Global
            && let Some(disk) = self.wf_changed_on_disk(&dir, &id)
        {
            let step = workflow_sync::decide(
                Some(&workflow_sync::normalize(&content)),
                Some(&workflow_sync::normalize(&disk)),
                Some(&workflow_sync::normalize(&self.wf.saved_text)),
                None,
            );
            match step {
                Step::Pull => content = disk,
                Step::Conflict => {
                    let from = self.wf.pulled_from.get(&id).map_or("copy", String::as_str);
                    if workflow_sync::keep_copy(&dir, &id, &disk, from, &Default::default())
                        .is_none()
                    {
                        self.window
                            .set_wf_message("Could not keep the other version.".into());
                        self.window.set_wf_message_error(true);
                        return false;
                    }
                }
                _ => {}
            }
        }
        match core_wf::save(&dir, &id, &content, scope) {
            Ok(saved) => {
                self.wf.saved_text = content;
                self.wf.editing = false;
                self.wf.is_new = false;
                self.wf.selected = Some((saved.id, saved.scope));
                self.wf_reload_list();
                self.wf_load_selected();
                self.refresh_workflows();
                self.show_toolbar();
                self.window
                    .set_wf_message("Saved. Takes effect from the next message.".into());
                self.window.set_wf_message_error(false);
                self.window.set_wf_ai_status("".into());
                self.window.set_wf_ai_error("".into());
                self.wf_sync_ui();
                workflow_sync::sync_all(self);
                true
            }
            Err(e) => {
                self.window.set_wf_message(e.into());
                self.window.set_wf_message_error(true);
                false
            }
        }
    }

    pub fn wf_cancel_edit(&mut self) {
        self.wf_cancel_ai();
        let was_new = self.wf.is_new;
        self.wf.editing = false;
        self.wf.is_new = false;
        if was_new {
            self.wf.selected = self.wf.list.first().map(|wf| (wf.id.clone(), wf.scope));
            self.wf_load_selected();
        } else {
            self.wf.draft = self.wf.saved_text.clone();
        }
        self.window.set_wf_message("".into());
        self.window.set_wf_message_error(false);
        self.window.set_wf_ai_status("".into());
        self.window.set_wf_ai_error("".into());
        self.wf_sync_ui();
    }

    pub fn wf_reset_default(&mut self) {
        if self.wf.ai_run.is_some() {
            return;
        }
        let Some((id, _)) = self.wf.selected.as_ref() else {
            return;
        };
        let Some(default_md) = core_wf::default_content(id) else {
            return;
        };
        self.wf.editing = true;
        self.wf.draft = default_md.to_string();
        self.window
            .set_wf_message("Loaded built-in default. Click Save to apply.".into());
        self.window.set_wf_message_error(false);
        self.window.set_wf_ai_status("".into());
        self.window.set_wf_ai_error("".into());
        self.wf_sync_ui();
    }

    pub fn wf_request_delete(&mut self) {
        if self.wf.selected.is_some() && !self.wf.is_new && self.wf.ai_run.is_none() {
            self.window.set_wf_confirm_delete(true);
        }
    }

    pub fn wf_delete_confirm(&mut self) {
        self.window.set_wf_confirm_delete(false);
        let Some((id, scope)) = self.wf.selected.clone() else {
            return;
        };
        let Some(dir) = self.wf_dir_for(scope) else {
            return;
        };
        // En ändring som användaren inte har sett vinner över raderingen.
        if scope == Scope::Global && self.wf_changed_on_disk(&dir, &id).is_some() {
            self.wf.editing = false;
            self.wf_load_selected();
            self.wf_sync_ui();
            return;
        }
        match core_wf::delete(&dir, &id) {
            Ok(()) => {
                self.wf_cancel_ai();
                self.wf.editing = false;
                self.wf.is_new = false;
                self.wf_reload_list();
                self.wf.selected = self
                    .wf
                    .list
                    .iter()
                    .find(|wf| wf.id == id)
                    .or_else(|| self.wf.list.first())
                    .map(|wf| (wf.id.clone(), wf.scope));
                self.wf_load_selected();
                self.refresh_workflows();
                self.show_toolbar();
                self.window.set_wf_message("Workflow deleted.".into());
                self.window.set_wf_message_error(false);
                self.wf_sync_ui();
                workflow_sync::sync_all(self);
            }
            Err(e) => {
                self.window.set_wf_message(e.into());
                self.window.set_wf_message_error(true);
            }
        }
    }

    pub fn wf_open_new(&mut self) {
        if self.wf_is_dirty() {
            self.wf.pending = Some(PendingWfAction::New);
            self.window.set_wf_confirm_discard(true);
            return;
        }
        self.wf_show_new_dialog();
    }

    fn wf_show_new_dialog(&mut self) {
        let w = &self.window;
        w.set_wf_new_name("".into());
        w.set_wf_new_scope(0);
        w.set_wf_new_preview_id("".into());
        w.set_wf_new_error("".into());
        w.set_wf_new_open(true);
    }

    fn wf_new_scope_value(&self) -> Scope {
        if self.window.get_wf_new_scope() == 1 && self.wf_project().is_some() {
            Scope::Project
        } else {
            Scope::Global
        }
    }

    fn wf_update_new_preview(&self, name: &str) {
        let w = &self.window;
        if name.trim().is_empty() {
            w.set_wf_new_preview_id("".into());
            w.set_wf_new_error("".into());
            return;
        }
        let scope = self.wf_new_scope_value();
        let Some(dir) = self.wf_dir_for(scope) else {
            w.set_wf_new_preview_id("".into());
            w.set_wf_new_error("Could not locate the workflows folder.".into());
            return;
        };
        match core_wf::unique_id(&dir, name) {
            Ok(id) => {
                w.set_wf_new_preview_id(format!("{id}.md").into());
                w.set_wf_new_error("".into());
            }
            Err(e) => {
                w.set_wf_new_preview_id("".into());
                w.set_wf_new_error(e.into());
            }
        }
    }

    pub fn wf_new_name_edited(&mut self, name: &str) {
        self.wf_update_new_preview(name);
    }

    pub fn wf_new_scope_changed(&mut self, _scope: i32) {
        let name = self.window.get_wf_new_name().to_string();
        self.wf_update_new_preview(&name);
    }

    pub fn wf_create_new(&mut self) {
        let name = self.window.get_wf_new_name().to_string();
        let scope = self.wf_new_scope_value();
        let Some(dir) = self.wf_dir_for(scope) else {
            self.window
                .set_wf_new_error("Could not locate the workflows folder.".into());
            return;
        };
        let id = match core_wf::unique_id(&dir, &name) {
            Ok(id) => id,
            Err(e) => {
                self.window.set_wf_new_error(e.into());
                return;
            }
        };
        self.wf_cancel_ai();
        self.window.set_wf_new_open(false);
        self.wf.selected = Some((id, scope));
        self.wf.is_new = true;
        self.wf.editing = true;
        self.wf.new_display_name = name.trim().to_string();
        self.wf.saved_text.clear();
        self.wf.draft.clear();
        self.window.set_wf_ai_prompt("".into());
        self.window.set_wf_ai_status("".into());
        self.window.set_wf_ai_error("".into());
        self.window.set_wf_message("".into());
        self.window.set_wf_message_error(false);
        self.wf_sync_ui();
    }

    pub fn wf_discard_cancel(&mut self) {
        self.wf.pending = None;
        self.window.set_wf_confirm_discard(false);
    }

    pub fn wf_discard_confirm(&mut self, save_first: bool) {
        self.window.set_wf_confirm_discard(false);
        let Some(action) = self.wf.pending.take() else {
            return;
        };
        if save_first {
            if !self.wf_save() {
                return;
            }
        } else {
            self.wf_cancel_ai();
            self.wf.editing = false;
            self.wf.is_new = false;
            self.wf.draft = self.wf.saved_text.clone();
        }
        match action {
            PendingWfAction::Select { id, scope } => {
                self.wf.selected = Some((id, scope));
                self.window.set_wf_message("".into());
                self.window.set_wf_message_error(false);
                self.wf_load_selected();
                self.wf_sync_ui();
            }
            PendingWfAction::New => {
                self.wf_sync_ui();
                self.wf_show_new_dialog();
            }
            PendingWfAction::Close => {
                self.window.set_wf_open(false);
            }
        }
    }

    pub fn wf_open_folder(&self) {
        let dir = match self.wf.selected.as_ref().map(|(_, s)| *s) {
            Some(Scope::Project) => self
                .wf_dir_for(Scope::Project)
                .filter(|d| d.exists())
                .or_else(|| self.wf_global_dir()),
            _ => self.wf_global_dir(),
        };
        let Some(dir) = dir else {
            return;
        };
        if self.wf_global_dir().as_deref() == Some(dir.as_path()) {
            workflow::ensure_defaults(&dir);
        } else {
            let _ = std::fs::create_dir_all(&dir);
        }
        let opener = if cfg!(windows) {
            "explorer"
        } else if cfg!(target_os = "macos") {
            "open"
        } else {
            "xdg-open"
        };
        let result = std::process::Command::new(opener).arg(&dir).spawn();
        let msg = match result {
            Ok(_) => format!("Opened {}", dir.display()),
            Err(_) => format!("Workflows folder: {}", dir.display()),
        };
        self.window.set_wf_message(msg.into());
        self.window.set_wf_message_error(false);
    }

    // ---- Write / Improve with AI ----

    pub fn wf_ai_generate(&mut self) {
        if self.wf.ai_run.is_some() || !self.wf.editing {
            return;
        }
        let description = self.window.get_wf_ai_prompt().to_string();
        let provider = default_leader(&self.config);
        let workdir = self
            .wf_project()
            .map(|(_, p)| p)
            .filter(|p| p.is_dir())
            .or_else(|| {
                let dir = self.wf_global_dir()?;
                workflow::ensure_defaults(&dir);
                let _ = std::fs::create_dir_all(&dir);
                Some(dir)
            })
            .unwrap_or_else(|| PathBuf::from("."));
        let current = (!self.wf.draft.trim().is_empty()).then_some(self.wf.draft.as_str());
        let run_id = Uuid::new_v4();
        let spec = match core_wf::ai_run(
            run_id,
            provider,
            &workdir.to_string_lossy(),
            &description,
            current,
        ) {
            Ok(spec) => spec,
            Err(e) => {
                self.window.set_wf_ai_error(e.into());
                return;
            }
        };
        match self.start_spec(&Target::Local, spec, false) {
            Ok(ctl) => {
                self.wf.ai_run = Some(WorkflowAiRun {
                    id: run_id,
                    ctl,
                    provider,
                    text: String::new(),
                    error: None,
                });
                self.window.set_wf_ai_busy(true);
                self.window.set_wf_ai_agent(provider.label().into());
                self.window.set_wf_ai_error("".into());
                self.window.set_wf_ai_status("".into());
                self.wf_sync_editor_flags();
            }
            Err(e) => {
                let msg = format!("Could not start {}: {e}", provider.label());
                self.window.set_wf_ai_busy(false);
                self.window.set_wf_ai_error(msg.into());
            }
        }
    }

    pub fn wf_ai_stop(&mut self) {
        if self.wf.ai_run.is_none() {
            return;
        }
        self.wf_cancel_ai();
        self.window.set_wf_ai_status("Stopped.".into());
        self.window.set_wf_ai_error("".into());
        self.wf_sync_editor_flags();
    }

    pub(crate) fn on_wf_ai_output(&mut self, out: RunOutput) {
        match out {
            RunOutput::Event(AgentEvent::Usage {
                input_tokens,
                output_tokens,
                cost_usd,
            }) => {
                if let Some(run) = &self.wf.ai_run
                    && let Some(chat_id) = self.current
                {
                    let _ = self.store.add_usage(
                        chat_id,
                        run.provider,
                        "workflow-ai",
                        input_tokens,
                        output_tokens,
                        cost_usd,
                    );
                }
            }
            RunOutput::Event(event) => {
                if let Some(run) = self.wf.ai_run.as_mut() {
                    core_wf::apply_ai_event(&mut run.text, &mut run.error, &event);
                }
            }
            RunOutput::Delivered(_) => {}
            RunOutput::Exit(status) => {
                let Some(run) = self.wf.ai_run.take() else {
                    return;
                };
                self.window.set_wf_ai_busy(false);
                if status == RunStatus::Cancelled {
                    self.window.set_wf_ai_status("Stopped.".into());
                    self.wf_sync_editor_flags();
                    return;
                }
                let extracted = core_wf::extract_markdown(&run.text);
                if let Some(err) = run.error {
                    self.window.set_wf_ai_error(err.into());
                    self.window.set_wf_ai_status("".into());
                } else if extracted.is_empty() {
                    let msg = if status == RunStatus::Error {
                        format!(
                            "{} failed to write the workflow. Check that it is installed and logged in.",
                            run.provider.label()
                        )
                    } else {
                        "The agent did not return any workflow text.".into()
                    };
                    self.window.set_wf_ai_error(msg.into());
                    self.window.set_wf_ai_status("".into());
                } else {
                    let status_msg = format!(
                        "Draft generated by {}. Review below and click Save.",
                        run.provider.label()
                    );
                    self.wf.draft = extracted;
                    self.window.set_wf_draft(self.wf.draft.as_str().into());
                    self.window.set_wf_ai_error("".into());
                    self.window.set_wf_ai_status(status_msg.into());
                }
                self.wf_sync_editor_flags();
            }
        }
    }
}
