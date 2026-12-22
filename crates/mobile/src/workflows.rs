use crate::{App, Phone, WorkflowChoice, WorkflowRow, WorkflowSource, new_chat, render};
use sc_core::{
    Provider, RunStatus,
    protocol::{ClientMsg, ServerMsg, WorkflowOp, WorkflowSummary},
    workflows as core_wf,
};
use slint::{ModelRc, SharedString};
use std::collections::HashMap;
use std::time::{Duration, Instant};
use uuid::Uuid;

pub const UPDATE_TOAST: &str = "Update SimpleCoding on the VM/computer";

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum WfOpKind {
    List,
    Read,
    Save,
    Delete,
}

pub struct PendingWf {
    pub source: Option<Uuid>,
    pub kind: WfOpKind,
    pub started: Instant,
}

pub struct AiRun {
    pub id: Uuid,
    pub provider: Provider,
    pub text: String,
    pub error: Option<String>,
}

#[derive(Default)]
pub struct WorkflowState {
    pub source: Option<Uuid>,
    pub return_page: i32,
    pub lists: HashMap<Option<Uuid>, Vec<WorkflowSummary>>,
    pub vm_loaded: bool,
    pub selected_id: Option<String>,
    pub saved_text: String,
    pub is_new: bool,
    pub pending: Option<PendingWf>,
    pub ai_run: Option<AiRun>,
}

impl WorkflowState {
    pub fn is_ai_run(&self, id: Uuid) -> bool {
        self.ai_run.as_ref().is_some_and(|r| r.id == id)
    }
}

pub fn format_size_label(bytes: usize) -> String {
    let max_kb = core_wf::MAX_BYTES / 1024;
    if bytes >= 1024 {
        format!("{:.1} / {max_kb} KB", bytes as f64 / 1024.0)
    } else {
        format!("{bytes} B / {max_kb} KB")
    }
}

fn workflow_msg(source: Option<Uuid>, op: WorkflowOp) -> ClientMsg {
    match source {
        None => ClientMsg::Workflow { op },
        Some(computer_id) => ClientMsg::ComputerWorkflow { computer_id, op },
    }
}

impl App {
    pub(crate) fn effective_vm_workflows(&self) -> Vec<WorkflowSummary> {
        if self.wf.vm_loaded {
            return self.wf.lists.get(&None).cloned().unwrap_or_default();
        }
        if !self.settings.vm_workflows.is_empty() {
            return self.settings.vm_workflows.clone();
        }
        vec![WorkflowSummary {
            id: "leader".into(),
            name: "Leader".into(),
            builtin: true,
        }]
    }

    pub(crate) fn wf_name_for(&self, id: Option<&str>) -> String {
        let Some(id) = id else {
            return "No workflow".into();
        };
        let list = self.effective_vm_workflows();
        if let Some(wf) = list.iter().find(|w| w.id == id) {
            return wf.name.clone();
        }
        if let Some(text) = self.settings.workflow_text(Some(id))
            && let Some(title) = core_wf::title(&text)
        {
            return title;
        }
        id.to_string()
    }

    pub(crate) fn wf_sync_chat_picker(&self, w: &Phone) {
        if self.computers.current.is_some() {
            w.set_chat_workflow_name("".into());
            w.set_chat_wf_options(Default::default());
            return;
        }
        let Some(c) = &self.chat else {
            w.set_chat_workflow_name("".into());
            w.set_chat_wf_options(Default::default());
            return;
        };
        let current = c.workflow.as_deref();
        w.set_chat_workflow_name(self.wf_name_for(current).into());
        let list = self.effective_vm_workflows();
        let mut options = Vec::with_capacity(list.len() + 1);
        options.push(WorkflowChoice {
            id: "".into(),
            name: "No workflow".into(),
            selected: current.is_none(),
        });
        for item in &list {
            options.push(WorkflowChoice {
                id: item.id.as_str().into(),
                name: item.name.as_str().into(),
                selected: current == Some(item.id.as_str()),
            });
        }
        if let Some(id) = current
            && !list.iter().any(|w| w.id == id)
        {
            options.push(WorkflowChoice {
                id: id.into(),
                name: self.wf_name_for(Some(id)).into(),
                selected: true,
            });
        }
        w.set_chat_wf_options(ModelRc::from(options.as_slice()));
    }

    pub(crate) fn wf_select_chat_workflow(&mut self, w: &Phone, id: &str) {
        w.set_chat_wf_sheet_open(false);
        if self.computers.current.is_some() {
            return;
        }
        let next = (!id.is_empty()).then(|| id.to_string());
        let Some(session_id) = self.chat.as_ref().map(|c| c.info.session_id) else {
            return;
        };
        self.settings
            .session_workflows
            .insert(session_id, next.clone());
        self.settings
            .leaders
            .insert(session_id, next.as_deref() == Some("leader"));
        let _ = self.settings.save(&self.path);
        let text = self.settings.workflow_text(next.as_deref());
        if let Some(c) = &mut self.chat {
            c.workflow = next.clone();
            c.workflow_text = text;
        }
        if let Some(ref wf_id) = next
            && w.get_online()
        {
            self.send(ClientMsg::Workflow {
                op: WorkflowOp::Read { id: wf_id.clone() },
            });
        }
        self.wf_sync_chat_picker(w);
        self.show_toast(
            w,
            "Workflow updated (next message)",
            "",
            false,
            Duration::from_millis(2500),
            None,
        );
    }

    pub(crate) fn wf_sync_sources(&mut self, w: &Phone) {
        let mut sources = vec![WorkflowSource {
            id: "".into(),
            label: "VM".into(),
        }];
        for h in &self.computers.hosts {
            if h.online {
                sources.push(WorkflowSource {
                    id: h.computer_id.to_string().into(),
                    label: h.name.as_str().into(),
                });
            }
        }
        if let Some(cid) = self.wf.source
            && !self
                .computers
                .hosts
                .iter()
                .any(|h| h.computer_id == cid && h.online)
        {
            self.wf.source = None;
            self.wf.selected_id = None;
            self.wf.is_new = false;
            self.wf_cancel_ai(w);
            if w.get_page() == 10 {
                w.set_wf_mode(0);
                self.show_toast(
                    w,
                    "Computer went offline, switched to VM",
                    "",
                    false,
                    Duration::from_secs(3),
                    None,
                );
            }
        }
        w.set_wf_sources(ModelRc::from(sources.as_slice()));
        w.set_wf_source_id(
            self.wf
                .source
                .map(|id| id.to_string())
                .unwrap_or_default()
                .into(),
        );
        self.wf_sync_permissions(w);
    }

    pub(crate) fn wf_sync_permissions(&self, w: &Phone) {
        match self.wf.source {
            None => {
                let vm_name = w.get_vm().to_string();
                w.set_wf_source_label(if vm_name.is_empty() {
                    "VM".into()
                } else {
                    vm_name.into()
                });
                w.set_wf_can_edit(true);
                w.set_wf_edit_note("".into());
            }
            Some(cid) => {
                let host = self.computers.hosts.iter().find(|h| h.computer_id == cid);
                let name = host.map_or("Computer", |h| h.name.as_str());
                let allowed = host.is_some_and(|h| h.online && h.capabilities.allow_workflows);
                w.set_wf_source_label(name.into());
                w.set_wf_can_edit(allowed);
                w.set_wf_edit_note(if allowed {
                    "".into()
                } else {
                    format!(
                        "Read-only: turn on 'Allow editing workflows from the phone' in Settings on {name}."
                    )
                    .into()
                });
            }
        }
    }

    fn wf_sync_list(&self, w: &Phone) {
        let rows: Vec<WorkflowRow> = self
            .wf
            .lists
            .get(&self.wf.source)
            .map(|list| {
                list.iter()
                    .map(|wf| WorkflowRow {
                        id: wf.id.as_str().into(),
                        name: wf.name.as_str().into(),
                        builtin: wf.builtin,
                    })
                    .collect()
            })
            .unwrap_or_default();
        w.set_wf_rows(ModelRc::from(rows.as_slice()));
    }

    pub(crate) fn wf_sync_size(&self, w: &Phone) {
        let bytes = w.get_wf_draft().len();
        w.set_wf_size_label(format_size_label(bytes).into());
    }

    pub(crate) fn wf_open_page(&mut self, w: &Phone, return_page: i32) {
        self.wf.return_page = return_page;
        self.wf.selected_id = None;
        self.wf.is_new = false;
        self.wf_cancel_ai(w);
        w.set_wf_confirm_delete(false);
        w.set_wf_mode(0);
        w.set_wf_saving(false);
        w.set_wf_ai_status("".into());
        w.set_wf_ai_error("".into());
        w.set_wf_ai_prompt("".into());
        self.wf_sync_sources(w);
        self.wf_sync_list(w);
        w.set_page(10);
        self.wf_request_list(w, self.wf.source, true);
    }

    pub(crate) fn wf_select_source(&mut self, w: &Phone, source_id: &str) {
        let next = if source_id.is_empty() {
            None
        } else {
            let Ok(id) = Uuid::parse_str(source_id) else {
                return;
            };
            Some(id)
        };
        if next == self.wf.source && w.get_wf_mode() == 0 {
            self.wf_request_list(w, next, true);
            return;
        }
        self.wf_cancel_ai(w);
        self.wf.source = next;
        self.wf.selected_id = None;
        self.wf.is_new = false;
        w.set_wf_confirm_delete(false);
        w.set_wf_mode(0);
        self.wf_sync_sources(w);
        self.wf_sync_list(w);
        self.wf_request_list(w, next, true);
    }

    pub(crate) fn wf_request_list(&mut self, w: &Phone, source: Option<Uuid>, explicit: bool) {
        if !w.get_online() {
            return;
        }
        if explicit {
            self.wf.pending = Some(PendingWf {
                source,
                kind: WfOpKind::List,
                started: Instant::now(),
            });
            w.set_wf_loading(true);
        }
        self.send(workflow_msg(source, WorkflowOp::List));
    }

    pub(crate) fn wf_open_item(&mut self, w: &Phone, id: &str) {
        self.wf_cancel_ai(w);
        self.wf.selected_id = Some(id.to_string());
        self.wf.is_new = false;
        let meta = self
            .wf
            .lists
            .get(&self.wf.source)
            .and_then(|list| list.iter().find(|item| item.id == id));
        let name = meta.map_or(id, |m| m.name.as_str());
        let builtin = meta.is_some_and(|m| m.builtin);
        w.set_wf_selected_id(id.into());
        w.set_wf_selected_name(name.into());
        w.set_wf_selected_builtin(builtin);
        w.set_wf_confirm_delete(false);
        w.set_wf_mode(1);

        // Show cached text for VM while fetching fresh text from daemon.
        if self.wf.source.is_none()
            && let Some(cached) = self.settings.vm_workflow_texts.get(id)
        {
            self.wf.saved_text = cached.clone();
            w.set_wf_blocks(ModelRc::from(render::blocks(cached).as_slice()));
        } else {
            self.wf.saved_text.clear();
            w.set_wf_blocks(Default::default());
        }

        if w.get_online() {
            self.wf.pending = Some(PendingWf {
                source: self.wf.source,
                kind: WfOpKind::Read,
                started: Instant::now(),
            });
            w.set_wf_loading(true);
            self.send(workflow_msg(
                self.wf.source,
                WorkflowOp::Read { id: id.to_string() },
            ));
        }
    }

    pub(crate) fn wf_start_new(&mut self, w: &Phone) {
        if !w.get_wf_can_edit() {
            return;
        }
        self.wf_cancel_ai(w);
        self.wf.selected_id = None;
        self.wf.is_new = true;
        self.wf.saved_text.clear();
        w.set_wf_is_new(true);
        w.set_wf_selected_id("".into());
        w.set_wf_selected_name("New workflow".into());
        w.set_wf_selected_builtin(false);
        w.set_wf_new_name("".into());
        w.set_wf_draft("".into());
        w.set_wf_ai_prompt("".into());
        w.set_wf_ai_status("".into());
        w.set_wf_ai_error("".into());
        w.set_wf_confirm_delete(false);
        self.wf_sync_size(w);
        w.set_wf_mode(2);
    }

    pub(crate) fn wf_start_edit(&mut self, w: &Phone) {
        if !w.get_wf_can_edit() || self.wf.selected_id.is_none() {
            return;
        }
        self.wf_cancel_ai(w);
        self.wf.is_new = false;
        w.set_wf_is_new(false);
        w.set_wf_draft(self.wf.saved_text.as_str().into());
        w.set_wf_ai_prompt("".into());
        w.set_wf_ai_status("".into());
        w.set_wf_ai_error("".into());
        w.set_wf_confirm_delete(false);
        self.wf_sync_size(w);
        w.set_wf_mode(2);
    }

    pub(crate) fn wf_cancel_edit(&mut self, w: &Phone) {
        self.wf_cancel_ai(w);
        w.set_wf_ai_status("".into());
        w.set_wf_ai_error("".into());
        w.set_wf_confirm_delete(false);
        if self.wf.is_new {
            self.wf.is_new = false;
            w.set_wf_is_new(false);
            w.set_wf_mode(0);
        } else {
            w.set_wf_draft(self.wf.saved_text.as_str().into());
            w.set_wf_mode(1);
        }
    }

    pub(crate) fn wf_save(&mut self, w: &Phone) {
        if !w.get_online() || !w.get_wf_can_edit() || self.wf.ai_run.is_some() {
            return;
        }
        let draft = w.get_wf_draft().to_string();
        if draft.trim().is_empty() {
            self.show_toast(
                w,
                "Write some instructions before saving",
                "",
                true,
                Duration::from_secs(3),
                None,
            );
            return;
        }
        if draft.len() > core_wf::MAX_BYTES {
            self.show_toast(
                w,
                "Workflow is too large (max 64 KB)",
                "",
                true,
                Duration::from_secs(3),
                None,
            );
            return;
        }
        let (id, name) = if self.wf.is_new {
            let entered = w.get_wf_new_name().trim().to_string();
            let derived = if entered.is_empty() {
                core_wf::title(&draft).unwrap_or_default()
            } else {
                entered
            };
            if derived.is_empty() {
                self.show_toast(
                    w,
                    "Enter a workflow name",
                    "",
                    true,
                    Duration::from_secs(3),
                    None,
                );
                return;
            }
            (None, derived)
        } else {
            let Some(id) = self.wf.selected_id.clone() else {
                return;
            };
            let name = core_wf::title(&draft).unwrap_or_else(|| id.clone());
            (Some(id), name)
        };

        self.wf.saved_text = draft.clone();
        self.wf.pending = Some(PendingWf {
            source: self.wf.source,
            kind: WfOpKind::Save,
            started: Instant::now(),
        });
        w.set_wf_saving(true);
        self.send(workflow_msg(
            self.wf.source,
            WorkflowOp::Save {
                id,
                name,
                content: draft,
            },
        ));
    }

    pub(crate) fn wf_delete_confirm(&mut self, w: &Phone) {
        w.set_wf_confirm_delete(false);
        if !w.get_online() || !w.get_wf_can_edit() || self.wf.ai_run.is_some() {
            return;
        }
        let Some(id) = self.wf.selected_id.clone() else {
            return;
        };
        self.wf.pending = Some(PendingWf {
            source: self.wf.source,
            kind: WfOpKind::Delete,
            started: Instant::now(),
        });
        w.set_wf_saving(true);
        self.send(workflow_msg(self.wf.source, WorkflowOp::Delete { id }));
    }

    fn wf_cancel_ai(&mut self, w: &Phone) {
        if let Some(run) = self.wf.ai_run.take() {
            self.send(ClientMsg::Cancel { session_id: run.id });
        }
        w.set_wf_ai_busy(false);
    }

    pub(crate) fn wf_ai_generate(&mut self, w: &Phone) {
        if !w.get_online() || self.wf.ai_run.is_some() || w.get_wf_saving() {
            return;
        }
        let description = w.get_wf_ai_prompt().to_string();
        let draft = w.get_wf_draft().to_string();
        let current = (!draft.trim().is_empty()).then_some(draft.as_str());
        let provider = self
            .daemon
            .first()
            .map(|s| s.provider)
            .unwrap_or(Provider::Claude);
        let workdir = self
            .daemon
            .first()
            .map(|s| s.workdir.as_str())
            .filter(|s| !s.is_empty())
            .unwrap_or(".");
        let run_id = Uuid::new_v4();
        let spec = match core_wf::ai_run(run_id, provider, workdir, &description, current) {
            Ok(spec) => spec,
            Err(e) => {
                w.set_wf_ai_error(e.into());
                return;
            }
        };
        self.wf.ai_run = Some(AiRun {
            id: run_id,
            provider,
            text: String::new(),
            error: None,
        });
        w.set_wf_ai_busy(true);
        w.set_wf_ai_error("".into());
        w.set_wf_ai_status(
            format!(
                "Writing with {} on VM… Result will appear as an unsaved draft.",
                provider.label()
            )
            .into(),
        );
        self.send(ClientMsg::Start { run: spec });
    }

    pub(crate) fn wf_ai_stop(&mut self, w: &Phone) {
        if self.wf.ai_run.is_none() {
            return;
        }
        self.wf_cancel_ai(w);
        w.set_wf_ai_status("Stopped.".into());
        w.set_wf_ai_error("".into());
    }

    pub(crate) fn wf_ai_event(&mut self, w: &Phone, msg: ServerMsg) {
        match msg {
            ServerMsg::Event { event, .. } => {
                if let Some(run) = self.wf.ai_run.as_mut() {
                    core_wf::apply_ai_event(&mut run.text, &mut run.error, &event);
                }
            }
            ServerMsg::Done { status, .. } => {
                let Some(run) = self.wf.ai_run.take() else {
                    return;
                };
                w.set_wf_ai_busy(false);
                if status == RunStatus::Cancelled {
                    w.set_wf_ai_status("Stopped.".into());
                    return;
                }
                let extracted = core_wf::extract_markdown(&run.text);
                if let Some(err) = run.error {
                    w.set_wf_ai_error(err.into());
                    w.set_wf_ai_status("".into());
                } else if extracted.is_empty() {
                    let msg = if status == RunStatus::Error {
                        format!(
                            "{} failed to write the workflow on the VM.",
                            run.provider.label()
                        )
                    } else {
                        "The agent did not return any workflow text.".into()
                    };
                    w.set_wf_ai_error(msg.into());
                    w.set_wf_ai_status("".into());
                } else {
                    if self.wf.is_new
                        && w.get_wf_new_name().trim().is_empty()
                        && let Some(title) = core_wf::title(&extracted)
                    {
                        w.set_wf_new_name(title.into());
                    }
                    w.set_wf_draft(extracted.into());
                    self.wf_sync_size(w);
                    w.set_wf_ai_error("".into());
                    w.set_wf_ai_status(
                        format!(
                            "Draft generated by {}. Review below and tap Save.",
                            run.provider.label()
                        )
                        .into(),
                    );
                }
            }
            _ => {}
        }
    }

    pub(crate) fn wf_on_list(
        &mut self,
        w: &Phone,
        computer_id: Option<Uuid>,
        workflows: Vec<WorkflowSummary>,
    ) {
        let prev_ids: Vec<String> = self
            .wf
            .lists
            .get(&computer_id)
            .map(|v| v.iter().map(|w| w.id.clone()).collect())
            .unwrap_or_default();
        self.wf.lists.insert(computer_id, workflows.clone());

        if computer_id.is_none() {
            self.wf.vm_loaded = true;
            self.settings.vm_workflows = workflows.clone();
            self.settings
                .vm_workflow_texts
                .retain(|id, _| workflows.iter().any(|w| w.id == *id));
            let _ = self.settings.save(&self.path);

            // Refresh cached texts for VM workflows so Chat::start always has fresh content.
            if w.get_online() {
                for item in &workflows {
                    self.send(ClientMsg::Workflow {
                        op: WorkflowOp::Read {
                            id: item.id.clone(),
                        },
                    });
                }
            }

            if w.get_host_id().is_empty() && matches!(w.get_page(), 2 | 5 | 6) {
                new_chat::vm_workflows(w, &self.effective_vm_workflows(), true);
            }
            if w.get_page() == 3 && self.computers.current.is_none() {
                self.wf_sync_chat_picker(w);
            }
        }

        let completed = self
            .wf
            .pending
            .as_ref()
            .filter(|p| p.source == computer_id && p.kind != WfOpKind::Read)
            .map(|p| p.kind);
        if completed.is_some() {
            self.wf.pending = None;
            w.set_wf_loading(false);
            w.set_wf_saving(false);
        }

        if self.wf.source == computer_id {
            self.wf_sync_list(w);
            match completed {
                Some(WfOpKind::Save) => {
                    let saved_text = self.wf.saved_text.clone();
                    let next_id = if self.wf.is_new {
                        workflows
                            .iter()
                            .find(|item| !prev_ids.contains(&item.id))
                            .map(|item| item.id.clone())
                    } else {
                        self.wf.selected_id.clone()
                    };
                    self.wf.is_new = false;
                    w.set_wf_is_new(false);
                    if let Some(id) = next_id {
                        if computer_id.is_none() {
                            self.settings
                                .vm_workflow_texts
                                .insert(id.clone(), saved_text.clone());
                            let _ = self.settings.save(&self.path);
                            if self.computers.current.is_none()
                                && let Some(c) = &mut self.chat
                                && c.workflow.as_deref() == Some(id.as_str())
                            {
                                c.workflow_text = Some(saved_text.clone());
                            }
                        }
                        self.wf.selected_id = Some(id.clone());
                        let meta = workflows.iter().find(|item| item.id == id);
                        w.set_wf_selected_id(id.as_str().into());
                        w.set_wf_selected_name(
                            meta.map_or(id.as_str(), |m| m.name.as_str()).into(),
                        );
                        w.set_wf_selected_builtin(meta.is_some_and(|m| m.builtin));
                        w.set_wf_blocks(ModelRc::from(render::blocks(&saved_text).as_slice()));
                        w.set_wf_mode(1);
                    } else {
                        w.set_wf_mode(0);
                    }
                    self.show_toast(w, "Workflow saved", "", false, Duration::from_secs(3), None);
                }
                Some(WfOpKind::Delete) => {
                    self.wf.selected_id = None;
                    self.wf.is_new = false;
                    self.wf.saved_text.clear();
                    w.set_wf_is_new(false);
                    w.set_wf_blocks(Default::default());
                    w.set_wf_mode(0);
                    self.show_toast(
                        w,
                        "Workflow deleted",
                        "",
                        false,
                        Duration::from_secs(3),
                        None,
                    );
                }
                _ => {}
            }
        }
    }

    pub(crate) fn wf_on_text(
        &mut self,
        w: &Phone,
        computer_id: Option<Uuid>,
        id: String,
        content: String,
    ) {
        if computer_id.is_none() {
            self.settings
                .vm_workflow_texts
                .insert(id.clone(), content.clone());
            let _ = self.settings.save(&self.path);
            if self.computers.current.is_none()
                && let Some(c) = &mut self.chat
                && c.workflow.as_deref() == Some(id.as_str())
            {
                c.workflow_text = Some(content.clone());
            }
        }

        if self.wf.source == computer_id && self.wf.selected_id.as_deref() == Some(id.as_str()) {
            if self
                .wf
                .pending
                .as_ref()
                .is_some_and(|p| p.source == computer_id && p.kind == WfOpKind::Read)
            {
                self.wf.pending = None;
                w.set_wf_loading(false);
            }
            self.wf.saved_text = content.clone();
            w.set_wf_blocks(ModelRc::from(render::blocks(&content).as_slice()));
            if let Some(title) = core_wf::title(&content) {
                w.set_wf_selected_name(title.into());
            }
        }
    }

    pub(crate) fn wf_on_error(&mut self, w: &Phone, message: &str) -> bool {
        let unknown_wf = (message.contains("unknown variant")
            || message.contains("invalid message"))
            && (message.contains("workflow") || self.wf.pending.is_some());
        let is_wf_msg = unknown_wf
            || message.contains("Editing workflows from the phone")
            || (self.wf.pending.is_some()
                && (message.contains("Workflow")
                    || message.contains("workflow")
                    || message.contains("instructions before saving")
                    || message == "Computer offline"
                    || message == "Phone access is disabled"));
        if !is_wf_msg {
            return false;
        }
        let had_pending = self.wf.pending.take().is_some();
        w.set_wf_loading(false);
        w.set_wf_saving(false);

        // Background VM workflow fetches on connect should fail silently against old daemons.
        if !had_pending && w.get_page() != 10 {
            return true;
        }
        let toast = if unknown_wf { UPDATE_TOAST } else { message };
        self.show_toast(w, toast, "", true, Duration::from_secs(4), None);
        true
    }

    pub(crate) fn wf_poll(&mut self, w: &Phone) {
        if self
            .wf
            .pending
            .as_ref()
            .is_some_and(|p| p.started.elapsed() >= Duration::from_secs(8))
        {
            self.wf.pending = None;
            w.set_wf_loading(false);
            w.set_wf_saving(false);
            self.show_toast(w, UPDATE_TOAST, "", true, Duration::from_secs(4), None);
        }
    }

    pub(crate) fn wf_offline(&mut self, w: &Phone) {
        self.wf.pending = None;
        self.wf.ai_run = None;
        w.set_wf_loading(false);
        w.set_wf_saving(false);
        w.set_wf_ai_busy(false);
    }

    pub(crate) fn wf_back(&mut self, w: &Phone) {
        if w.get_wf_confirm_delete() {
            w.set_wf_confirm_delete(false);
            return;
        }
        match w.get_wf_mode() {
            2 => self.wf_cancel_edit(w),
            1 => {
                self.wf.selected_id = None;
                w.set_wf_mode(0);
            }
            _ => {
                self.wf.pending = None;
                w.set_wf_loading(false);
                w.set_wf_saving(false);
                let target = if self.wf.return_page > 0 {
                    self.wf.return_page
                } else {
                    4
                };
                w.set_page(target);
            }
        }
    }
}

pub fn build_list_rows(list: &[WorkflowSummary]) -> Vec<WorkflowRow> {
    list.iter()
        .map(|w| WorkflowRow {
            id: SharedString::from(w.id.as_str()),
            name: SharedString::from(w.name.as_str()),
            builtin: w.builtin,
        })
        .collect()
}
