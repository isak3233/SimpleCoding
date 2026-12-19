//! Appens tillstånd på UI-tråden: projekt, chattar, körningar.

use crate::chat::{self, Transcript};
use crate::{CliRow, MainWindow, ui};
use sc_adapters::process::{RunHandle, RunOutput};
use sc_core::config::Config;
use sc_core::protocol::RunSpec;
use sc_core::{AgentEvent, Message, Project, Provider, Role, RunStatus, Session, Target};
use sc_store::Store;
use slint::{ComponentHandle, Model, ModelRc, SharedString, VecModel};
use std::cell::RefCell;
use std::collections::HashMap;
use std::rc::Rc;
use std::time::Instant;
use uuid::Uuid;

thread_local! {
    static APP: RefCell<Option<App>> = const { RefCell::new(None) };
}

/// Kör `f` med appen. Ignoreras om appen redan är lånad (återinträde från ett callback).
pub fn with_app<R>(f: impl FnOnce(&mut App) -> R) -> Option<R> {
    APP.with(|a| a.try_borrow_mut().ok()?.as_mut().map(f))
}

pub fn install(app: App) {
    APP.with(|a| *a.borrow_mut() = Some(app));
}

/// Skickar ett anrop till UI-tråden från vilken tråd som helst.
pub fn post(f: impl FnOnce(&mut App) + Send + 'static) {
    let _ = slint::invoke_from_event_loop(move || {
        with_app(f);
    });
}

pub enum RunCtl {
    Local(RunHandle),
    Remote(crate::remote::RemoteRun),
}

impl RunCtl {
    fn cancel(&self) {
        match self {
            RunCtl::Local(h) => h.cancel(),
            RunCtl::Remote(r) => r.cancel(),
        }
    }
}

struct Running {
    ctl: RunCtl,
    started: Instant,
}

pub struct App {
    pub window: MainWindow,
    pub store: Store,
    pub config: Config,
    projects: Vec<Project>,
    sessions: Vec<Session>,
    current: Option<Uuid>,
    selected_project: Option<Uuid>,
    transcripts: HashMap<Uuid, Transcript>,
    runs: HashMap<Uuid, Running>,
    chat_model: Rc<VecModel<crate::ChatItem>>,
    task_model: Rc<VecModel<crate::TaskCard>>,
    expanded_tasks: Vec<Uuid>,
    search_hits: Option<Vec<Uuid>>,
    pub remote: crate::remote::Remotes,
    pub desktop: crate::desktop::Desktop,
    pub controls: crate::remote_control::Controls,
}

fn target_choices(config: &Config) -> Vec<Target> {
    let mut v = vec![Target::Local];
    v.extend(config.targets.iter().map(|t| Target::Remote {
        name: t.name.clone(),
    }));
    v
}

pub fn default_leader(config: &Config) -> Provider {
    config
        .default_leader
        .as_deref()
        .and_then(Provider::from_id)
        .unwrap_or(Provider::Claude)
}

impl App {
    pub fn new(window: MainWindow, store: Store, config: Config) -> App {
        let chat_model = Rc::new(VecModel::default());
        let task_model = Rc::new(VecModel::default());
        window.set_messages(ModelRc::from(chat_model.clone()));
        window.set_tasks(ModelRc::from(task_model.clone()));
        window.set_providers(ModelRc::new(VecModel::from(
            Provider::ALL
                .iter()
                .map(|p| SharedString::from(p.label()))
                .collect::<Vec<_>>(),
        )));
        let mut app = App {
            window,
            store,
            config,
            projects: Vec::new(),
            sessions: Vec::new(),
            current: None,
            selected_project: None,
            transcripts: HashMap::new(),
            runs: HashMap::new(),
            chat_model,
            task_model,
            expanded_tasks: Vec::new(),
            search_hits: None,
            remote: Default::default(),
            desktop: Default::default(),
            controls: Default::default(),
        };
        app.refresh_targets();
        app.reload();
        if let Some(first) = app.sessions.first().map(|s| s.id) {
            app.select_chat(first);
        } else {
            app.show_toolbar();
        }
        app
    }

    pub fn status(&self, text: impl Into<SharedString>) {
        self.window.set_status_text(text.into());
    }

    fn refresh_targets(&self) {
        let labels: Vec<SharedString> = target_choices(&self.config)
            .iter()
            .map(|t| t.label().into())
            .collect();
        self.window
            .set_targets(ModelRc::new(VecModel::from(labels)));
    }

    /// Läser om projekt och sessioner från databasen.
    pub fn reload(&mut self) {
        match (self.store.projects(), self.store.sessions()) {
            (Ok(p), Ok(s)) => {
                self.projects = p;
                self.controls.reconcile(&s);
                self.sessions = s;
            }
            (Err(e), _) | (_, Err(e)) => self.status(format!("Database error: {e}")),
        }
        if self
            .current
            .is_some_and(|id| !self.sessions.iter().any(|s| s.id == id))
        {
            self.current = None;
            self.show_chat();
        }
        self.refresh_sidebar();
    }

    pub fn refresh_sidebar(&self) {
        let rows = ui::sidebar(
            &self.projects,
            &self.sessions,
            self.current,
            self.search_hits.as_deref(),
        );
        self.window
            .set_side_rows(ModelRc::new(VecModel::from(rows)));
    }

    fn session(&self, id: Uuid) -> Option<&Session> {
        self.sessions.iter().find(|s| s.id == id)
    }

    pub fn current_session(&self) -> Option<&Session> {
        self.current.and_then(|id| self.session(id))
    }

    /// Sparar en ändring av sessionen och flyttar den överst.
    fn update_session(&mut self, id: Uuid, change: impl FnOnce(&mut Session)) -> Option<Session> {
        match self.store.update_session(id, change) {
            Ok(s) => {
                self.sessions.retain(|x| x.id != id);
                self.sessions.insert(0, s.clone());
                self.sessions
                    .sort_by_key(|s| std::cmp::Reverse(s.updated_at));
                Some(s)
            }
            Err(e) => {
                self.status(format!("Could not save: {e}"));
                None
            }
        }
    }

    fn persist(&self, messages: &[Message]) {
        for m in messages {
            if let Err(e) = self.store.add_message(m) {
                self.status(format!("Could not save message: {e}"));
            }
        }
    }

    // ---- Sidopanel ----

    pub fn search(&mut self, text: &str) {
        let text = text.trim();
        self.search_hits = if text.is_empty() {
            None
        } else {
            self.store.search(text).ok()
        };
        self.refresh_sidebar();
    }

    pub fn switcher_query(&self, text: &str) {
        let hits = if text.trim().is_empty() {
            None
        } else {
            self.store.search(text.trim()).ok()
        };
        let rows: Vec<_> = self
            .sessions
            .iter()
            .filter(|s| hits.as_ref().is_none_or(|h| h.contains(&s.id)))
            .take(50)
            .map(|s| {
                let project = self
                    .projects
                    .iter()
                    .find(|p| p.id == s.project_id)
                    .map(|p| p.name.as_str());
                ui::chat_row(s, Some(s.id) == self.current, project)
            })
            .collect();
        self.window
            .set_switcher_rows(ModelRc::new(VecModel::from(rows)));
    }

    pub fn add_project(&mut self, path: &str, target_index: usize) {
        let path = path.trim();
        if path.is_empty() {
            self.window.set_add_project_error("Enter a path.".into());
            return;
        }
        let target = target_choices(&self.config)
            .get(target_index)
            .cloned()
            .unwrap_or_default();
        let path = if target == Target::Local {
            let expanded = expand_home(path);
            if !std::path::Path::new(&expanded).is_dir() {
                self.window
                    .set_add_project_error(format!("Folder does not exist: {expanded}").into());
                return;
            }
            expanded
        } else {
            path.to_string()
        };
        let project = Project::new(&path, target);
        if let Err(e) = self.store.upsert_project(&project) {
            self.window
                .set_add_project_error(format!("Could not save: {e}").into());
            return;
        }
        self.window.set_add_project_error("".into());
        self.projects.push(project.clone());
        self.new_chat(Some(project.id));
    }

    pub fn select_project(&mut self, id: Uuid) {
        self.selected_project = Some(id);
        // Öppna projektets senaste chat, eller skapa en.
        match self.sessions.iter().find(|s| s.project_id == id) {
            Some(s) => {
                let id = s.id;
                self.select_chat(id);
            }
            None => self.new_chat(Some(id)),
        }
    }

    pub fn new_chat(&mut self, project: Option<Uuid>) {
        let project_id = project
            .or_else(|| self.current_session().map(|s| s.project_id))
            .or(self.selected_project)
            .or_else(|| self.projects.first().map(|p| p.id));
        let Some(project) = project_id.and_then(|id| self.projects.iter().find(|p| p.id == id))
        else {
            self.status("Add a project first using the button at the bottom left.");
            return;
        };
        // Återanvänd en tom chat i samma projekt i stället för att skapa många.
        let empty = self.sessions.iter().find(|s| {
            s.project_id == project.id
                && s.conversation_id.is_none()
                && !self.runs.contains_key(&s.id)
                && self.store.messages(s.id).is_ok_and(|m| m.is_empty())
        });
        if let Some(s) = empty {
            let id = s.id;
            self.select_chat(id);
            return;
        }
        let mut session = Session::new(project, default_leader(&self.config));
        if let Some(cur) = self.current_session() {
            // Behåll valen från chatten man kom ifrån.
            session.leader = cur.leader;
            session.model = cur.model.clone();
        }
        if let Err(e) = self.store.upsert_session(&session) {
            self.status(format!("Could not create chat: {e}"));
            return;
        }
        self.sessions.insert(0, session.clone());
        self.select_chat(session.id);
    }

    pub fn delete_chat(&mut self, id: Uuid) {
        if let Some(run) = self.runs.remove(&id) {
            run.ctl.cancel();
        }
        if let Err(e) = self.store.delete_session(id) {
            self.status(format!("Could not delete: {e}"));
            return;
        }
        self.controls.stop(id);
        self.transcripts.remove(&id);
        self.sessions.retain(|s| s.id != id);
        if self.current == Some(id) {
            self.current = None;
            if let Some(next) = self.sessions.first().map(|s| s.id) {
                self.select_chat(next);
                return;
            }
            self.show_chat();
        }
        self.refresh_sidebar();
    }

    // ---- Chat ----

    fn transcript(&mut self, id: Uuid) -> &mut Transcript {
        if !self.transcripts.contains_key(&id) {
            let messages = self.store.messages(id).unwrap_or_default();
            self.transcripts
                .insert(id, Transcript::from_messages(id, messages));
        }
        self.transcripts.get_mut(&id).unwrap()
    }

    pub fn select_chat(&mut self, id: Uuid) {
        if self.session(id).is_none() {
            return;
        }
        self.current = Some(id);
        self.selected_project = self.session(id).map(|s| s.project_id);
        self.transcript(id).dirty_from = 0;
        self.chat_model.set_vec(Vec::new());
        self.show_chat();
        self.refresh_sidebar();
    }

    pub(crate) fn show_toolbar(&self) {
        let w = &self.window;
        match self.current_session() {
            Some(s) => {
                w.set_leader_index(s.leader.index() as i32);
                w.set_model_text(s.model.clone().unwrap_or_default().into());
                w.set_yolo(s.yolo);
                w.set_remote_control(self.controls.active(s));
                let project = self
                    .projects
                    .iter()
                    .find(|p| p.id == s.project_id)
                    .map(|p| p.path.clone())
                    .unwrap_or_default();
                w.set_target_label(format!("{} · {project}", s.target.label()).into());
            }
            None => {
                w.set_leader_index(default_leader(&self.config).index() as i32);
                w.set_yolo(false);
                w.set_remote_control(false);
                w.set_target_label("".into());
            }
        }
    }

    /// Synkar chattens Slint-modell med transkriptet (bara ändrade rader).
    pub fn show_chat(&mut self) {
        self.show_toolbar();
        let Some(id) = self.current else {
            self.window.set_has_chat(false);
            self.window.set_running(false);
            self.window.set_chat_title("".into());
            self.chat_model.set_vec(Vec::new());
            self.task_model.set_vec(Vec::new());
            return;
        };
        let running = self.runs.contains_key(&id);
        let title = self
            .session(id)
            .map(|s| s.title.clone())
            .unwrap_or_default();
        self.window.set_has_chat(true);
        self.window.set_running(running);
        self.window.set_chat_title(title.into());
        let model = self.chat_model.clone();
        let t = self.transcript(id);
        let from = t.dirty_from.min(model.row_count());
        let grew = t.items.len() > model.row_count() || t.items.last().is_some_and(|i| i.open);
        for (i, item) in t.items.iter().enumerate().skip(from) {
            let row = ui::chat_item(item);
            if i < model.row_count() {
                model.set_row_data(i, row);
            } else {
                model.push(row);
            }
        }
        while model.row_count() > t.items.len() {
            model.remove(model.row_count() - 1);
        }
        t.clean();
        self.show_tasks();
        if grew {
            let weak = self.window.as_weak();
            slint::Timer::single_shot(std::time::Duration::from_millis(40), move || {
                if let Some(w) = weak.upgrade() {
                    w.invoke_scroll_to_bottom();
                }
            });
        }
    }

    pub fn show_tasks(&mut self) {
        let Some(id) = self.current else { return };
        let tasks = self.store.tasks(id).unwrap_or_default();
        let cards: Vec<_> = tasks
            .iter()
            .map(|t| ui::task_card(t, self.expanded_tasks.contains(&t.id)))
            .collect();
        self.task_model.set_vec(cards);
    }

    pub fn toggle_item(&mut self, index: usize) {
        if let Some(id) = self.current {
            self.transcript(id).toggle(index);
            self.show_chat();
        }
    }

    pub fn toggle_task(&mut self, index: usize) {
        let Some(id) = self.current else { return };
        if let Some(t) = self.store.tasks(id).unwrap_or_default().get(index) {
            if let Some(pos) = self.expanded_tasks.iter().position(|x| *x == t.id) {
                self.expanded_tasks.remove(pos);
            } else {
                self.expanded_tasks.push(t.id);
            }
        }
        self.show_tasks();
    }

    pub(crate) fn info(&mut self, id: Uuid, text: &str) {
        let m = self.transcript(id).add(Role::Info, "", text);
        self.persist(&[m]);
        if self.current == Some(id) {
            self.show_chat();
        }
    }

    // ---- Toppfält ----

    pub fn leader_changed(&mut self, index: usize) {
        let leader = Provider::ALL[index.min(2)];
        let Some(id) = self.current else { return };
        if self.session(id).is_some_and(|s| s.leader == leader) {
            return;
        }
        if self.runs.contains_key(&id) {
            self.status("Stop the run before changing leaders.");
            self.show_toolbar();
            return;
        }
        self.controls.stop(id);
        let had_conversation = self
            .session(id)
            .is_some_and(|s| s.conversation_id.is_some());
        self.update_session(id, |s| {
            s.leader = leader;
            s.conversation_id = None;
            s.model = None;
        });
        if had_conversation {
            self.info(
                id,
                &format!(
                    "Leader: {}. The new leader will receive the chat history as text with your next message.",
                    leader.label()
                ),
            );
        }
        self.show_toolbar();
        self.refresh_sidebar();
    }

    pub fn model_edited(&mut self, text: &str) {
        let Some(id) = self.current else { return };
        let model = Some(text.trim().to_string()).filter(|m| !m.is_empty());
        if let Ok(s) = self.store.update_session(id, |s| s.model = model)
            && let Some(x) = self.sessions.iter_mut().find(|x| x.id == id)
        {
            *x = s;
        }
    }

    pub fn yolo_toggled(&mut self, on: bool) {
        let Some(id) = self.current else { return };
        self.update_session(id, |s| s.yolo = on);
        self.info(
            id,
            if on {
                "Full access (YOLO) starts with your next message. The agent can edit files, run commands and push without approval."
            } else {
                "Full access (YOLO) will be off from your next message."
            },
        );
        self.refresh_sidebar();
    }

    pub fn remote_control_toggled(&mut self, on: bool) {
        let Some(id) = self.current else { return };
        let Some(s) = self.session(id).cloned() else {
            return;
        };
        let message = crate::remote_control::toggle(self, &s, on);
        self.show_toolbar();
        self.info(id, &message);
    }

    // ---- Körning ----

    pub fn send(&mut self, text: &str) {
        let text = text.trim().to_string();
        if text.is_empty() {
            return;
        }
        if self.current.is_none() {
            self.new_chat(None);
        }
        let Some(id) = self.current else { return };
        if self.runs.contains_key(&id) {
            self.status("Wait for the run to finish or stop it.");
            return;
        }
        let session = self.session(id).cloned().unwrap();
        // Ny ledare mitt i en chat: skicka historiken som text.
        let prompt = if session.conversation_id.is_none() {
            chat::with_history(&self.transcript(id).items, &text, 12_000)
        } else {
            text.clone()
        };
        let m = self.transcript(id).add(Role::User, "", &text);
        self.persist(&[m]);
        let title = if session.title == "New chat" {
            title_from(&text)
        } else {
            session.title.clone()
        };
        let Some(session) = self.update_session(id, |s| {
            s.title = title;
            s.status = RunStatus::Running;
        }) else {
            return;
        };
        let spec = RunSpec {
            session_id: id,
            provider: session.leader,
            model: session.model.clone(),
            workdir: session.workdir.clone(),
            prompt,
            resume: session.conversation_id.clone(),
            yolo: session.yolo,
            delegation: true,
        };
        self.status("");
        let started = match &session.target {
            Target::Local => self.start_local(spec),
            Target::Remote { name } => {
                let name = name.clone();
                crate::remote::start(self, &name, spec).map(RunCtl::Remote)
            }
        };
        match started {
            Ok(ctl) => {
                self.runs.insert(
                    id,
                    Running {
                        ctl,
                        started: Instant::now(),
                    },
                );
            }
            Err(e) => {
                let msgs = self.transcript(id).apply(&AgentEvent::Error {
                    quota: false,
                    message: e,
                });
                self.persist(&msgs);
                self.update_session(id, |s| s.status = RunStatus::Error);
            }
        }
        self.show_chat();
        self.refresh_sidebar();
    }

    fn start_local(&mut self, spec: RunSpec) -> Result<RunCtl, String> {
        let mcp = if spec.delegation {
            crate::delegation::mcp_server(&spec).ok()
        } else {
            None
        };
        let (cmd, parser) = sc_adapters::prepare(&spec, mcp)?;
        let id = spec.session_id;
        let handle = sc_adapters::process::spawn(cmd, parser, move |out| {
            post(move |app| app.on_output(id, out));
        })
        .map_err(|e| format!("Could not start {}: {e}", spec.provider.program()))?;
        Ok(RunCtl::Local(handle))
    }

    pub fn on_output(&mut self, id: Uuid, out: RunOutput) {
        match out {
            RunOutput::Event(AgentEvent::Started { conversation_id }) => {
                if !conversation_id.is_empty() {
                    self.update_session(id, |s| s.conversation_id = Some(conversation_id));
                }
            }
            RunOutput::Event(e) => {
                let msgs = self.transcript(id).apply(&e);
                self.persist(&msgs);
            }
            RunOutput::Exit(status) => {
                let msgs = self.transcript(id).finish(status);
                self.persist(&msgs);
                let _ = self.store.fail_running_tasks(id, "Leader exited");
                let run = self.runs.remove(&id);
                self.update_session(id, |s| s.status = status);
                let long = run.is_some_and(|r| r.started.elapsed().as_secs() >= 30);
                let focused = crate::desktop::window_focused(self);
                if long && !focused {
                    let title = self
                        .session(id)
                        .map(|s| s.title.clone())
                        .unwrap_or_default();
                    crate::desktop::notify(&title, status);
                }
                self.refresh_sidebar();
                crate::sync::start_with(self, true);
            }
        }
        if self.current == Some(id) {
            self.show_chat();
        }
    }

    /// Stoppar ledaren. Hjälpagenterna ligger i samma processgrupp och dör med den.
    pub fn stop(&mut self) {
        if let Some(id) = self.current
            && let Some(run) = self.runs.get(&id)
        {
            run.ctl.cancel();
            self.status("Stopping...");
        }
    }

    pub fn stop_all(&mut self) {
        self.controls.stop_all();
        for run in self.runs.values() {
            run.ctl.cancel();
        }
    }

    // ---- Inställningar ----

    pub fn open_settings(&mut self) {
        let c = &self.config;
        let w = &self.window;
        w.set_server_url(c.server_url.clone().unwrap_or_default().into());
        w.set_token(c.token.clone().unwrap_or_default().into());
        w.set_hotkey(c.hotkey.clone().unwrap_or_default().into());
        w.set_default_leader_index(default_leader(c).index() as i32);
        w.set_targets_text(crate::settings::targets_to_text(&c.targets).into());
        w.set_settings_message("".into());
        w.set_settings_open(true);
        if w.get_cli_rows().row_count() == 0 {
            self.refresh_cli();
        }
    }

    pub fn save_settings(&mut self) {
        let w = &self.window;
        let targets = match crate::settings::targets_from_text(&w.get_targets_text()) {
            Ok(t) => t,
            Err(e) => {
                w.set_settings_message(e.into());
                return;
            }
        };
        let mut c = self.config.clone();
        c.server_url = Some(w.get_server_url().trim().to_string()).filter(|s| !s.is_empty());
        c.token = Some(w.get_token().trim().to_string()).filter(|s| !s.is_empty());
        c.hotkey = Some(w.get_hotkey().trim().to_string()).filter(|s| !s.is_empty());
        c.default_leader = Some(
            Provider::ALL[(w.get_default_leader_index().max(0) as usize).min(2)]
                .id()
                .into(),
        );
        c.targets = targets;
        match sc_core::config::save(&c) {
            Ok(()) => {
                self.config = c;
                self.refresh_targets();
                let path = sc_core::config::path()
                    .map(|p| p.display().to_string())
                    .unwrap_or_default();
                self.window
                    .set_settings_message(format!("Saved to {path}").into());
                crate::desktop::apply_hotkey(self);
            }
            Err(e) => w.set_settings_message(format!("Could not save: {e}").into()),
        }
    }

    pub fn refresh_cli(&self) {
        self.window.set_cli_rows(ModelRc::new(VecModel::from(
            Provider::ALL
                .iter()
                .map(|p| CliRow {
                    name: p.label().into(),
                    detail: "checking...".into(),
                    ok: true,
                })
                .collect::<Vec<_>>(),
        )));
        for (i, p) in Provider::ALL.into_iter().enumerate() {
            std::thread::spawn(move || {
                let (ok, detail) = sc_adapters::discover::status(p);
                post(move |app| {
                    let rows = app.window.get_cli_rows();
                    if i < rows.row_count() {
                        rows.set_row_data(
                            i,
                            CliRow {
                                name: p.label().into(),
                                detail: detail.into(),
                                ok,
                            },
                        );
                    }
                });
            });
        }
    }

    pub fn sync_now(&mut self) {
        crate::sync::start(self);
    }

    /// Uppdaterar uppgiftskorten medan den aktuella chatten kör (anropas varje sekund).
    pub fn poll_tasks(&mut self) {
        if self.current.is_some_and(|id| self.runs.contains_key(&id)) {
            self.show_tasks();
        }
    }

    pub fn store_reloaded(&mut self) {
        let current = self.current;
        self.reload();
        if let Some(id) = current {
            // Nya meddelanden från en annan dator: läs om transkriptet om inget körs.
            if !self.runs.contains_key(&id) {
                self.transcripts.remove(&id);
                if self.session(id).is_some() {
                    self.select_chat(id);
                }
            }
        }
    }

    pub fn remote_event(&mut self, id: Uuid, out: RunOutput) {
        self.on_output(id, out);
    }

    pub fn has_run(&self, id: Uuid) -> bool {
        self.runs.contains_key(&id)
    }

    pub fn attach_remote(&mut self, id: Uuid, run: crate::remote::RemoteRun) {
        self.runs.insert(
            id,
            Running {
                ctl: RunCtl::Remote(run),
                started: Instant::now(),
            },
        );
        if self.current == Some(id) {
            self.show_chat();
        }
    }

    pub fn sessions(&self) -> &[Session] {
        &self.sessions
    }
}

fn expand_home(path: &str) -> String {
    if let Some(rest) = path.strip_prefix("~/").or_else(|| path.strip_prefix("~\\"))
        && let Some(home) = sc_core::config::home_dir()
    {
        return home.join(rest).display().to_string();
    }
    path.to_string()
}

/// Första raden av prompten, högst 60 tecken.
pub fn title_from(text: &str) -> String {
    let line = text
        .lines()
        .find(|l| !l.trim().is_empty())
        .unwrap_or("")
        .trim();
    let mut title: String = line.chars().take(60).collect();
    if line.chars().count() > 60 {
        title.push('…');
    }
    if title.is_empty() {
        "New chat".into()
    } else {
        title
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn title_is_first_line_shortened() {
        assert_eq!(title_from("\n  Fixa buggen\nmer"), "Fixa buggen");
        assert_eq!(title_from(&"å".repeat(70)).chars().count(), 61);
        assert_eq!(title_from("   "), "New chat");
    }

    #[test]
    fn home_is_expanded() {
        if let Some(home) = sc_core::config::home_dir() {
            assert_eq!(expand_home("~/x"), home.join("x").display().to_string());
        }
        assert_eq!(expand_home("/abs"), "/abs");
    }
}
