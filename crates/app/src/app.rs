//! Appens tillstånd på UI-tråden: projekt, chattar, körningar.

use crate::chat::{self, Transcript};
use crate::{MainWindow, ui};
use sc_adapters::process::{RunHandle, RunOutput};
use sc_core::composer::{CONTINUE_PROMPT, ContinueState};
use sc_core::config::{Config, VoiceLanguage};
use sc_core::protocol::RunSpec;
use sc_core::{
    AgentEvent, Message, Project, Provider, Role, RunMode, RunStatus, Sender, Session, Target,
};
use sc_store::Store;
use slint::{Model, ModelRc, SharedString, VecModel};
use std::cell::RefCell;
use std::collections::{HashMap, HashSet};
use std::rc::Rc;
use uuid::Uuid;

mod actions;
mod background;
#[cfg(all(test, unix))]
mod background_tests;
mod build_cache;
pub(crate) mod chat_select;
#[cfg(test)]
mod create_chat_tests;
mod features;
mod git;
#[cfg(test)]
mod helper_report_tests;
pub(crate) mod helpers;
#[cfg(all(test, unix))]
mod phone_tests;
#[cfg(test)]
mod providers_tests;
pub(crate) mod rules;
#[cfg(test)]
mod sidebar_tests;
pub(crate) mod view;
#[cfg(all(test, unix))]
mod wakeup_tests;
mod wakeups;
mod workflows;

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

pub fn uninstall() {
    APP.with(|a| {
        let _ = a.borrow_mut().take();
    });
}

/// Testfönstret har ingen händelseslinga, så testet tar emot anropen själv.
#[cfg(test)]
pub(crate) type Posted = Box<dyn FnOnce(&mut App) + Send>;
#[cfg(test)]
pub(crate) type TestQuotaProbe =
    std::sync::Arc<dyn Fn(Provider) -> Option<Vec<sc_core::LimitWindow>> + Send + Sync>;
#[cfg(test)]
pub(crate) static TEST_POSTS: std::sync::OnceLock<std::sync::mpsc::Sender<Posted>> =
    std::sync::OnceLock::new();

/// Skickar ett anrop till UI-tråden från vilken tråd som helst.
pub fn post(f: impl FnOnce(&mut App) + Send + 'static) {
    #[cfg(test)]
    if let Some(tx) = TEST_POSTS.get() {
        let _ = tx.send(Box::new(f));
        return;
    }
    let _ = slint::invoke_from_event_loop(move || {
        with_app(f);
    });
}

pub enum RunCtl {
    Local(RunHandle),
    Remote(crate::remote::RemoteRun),
}

impl RunCtl {
    pub(crate) fn cancel(&self) {
        match self {
            RunCtl::Local(h) => h.cancel(),
            RunCtl::Remote(r) => r.cancel(),
        }
    }
}

struct Running {
    ctl: RunCtl,
    /// Startad med Full access, även om det stängts av sedan dess.
    yolo: bool,
    /// Läget turen körs i. `Plan` blir `Manual` när planen godkänts.
    mode: RunMode,
    /// (modell, nivå) valdes inte i en ny konversation, så turen visar vad standard är.
    learns: (bool, bool),
    /// Startades turen automatiskt av en schemalagd väckning?
    auto_resume: bool,
    /// Generationen när turen först fick kvotfel, så att ett senare stopp avbryter säkerhetsnätet.
    quota_gen: Option<u64>,
    /// Revokes the per-turn chat-to-chat bridge token automatically when dropped.
    _bridge_lease: Option<crate::chat_link::BridgeLease>,
}

/// Entries shown in the chat top-bar provider dropdown.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum LeaderChoice {
    Active(Provider, Option<String>),
    Reenable(Provider),
}

/// En pågående sidoagentkörning för en chat.
pub(crate) struct SideRun {
    ctl: RunCtl,
    /// Senaste textblocket (svaret).
    text: String,
    /// Fick inte skriva FIXES.md/ROADMAP.md (t.ex. en gammal daemon utan skrivläge).
    denied: bool,
    /// Senaste verktyget var ett kommando. Ett nekat sådant gäller inte filerna.
    command: bool,
}

pub struct App {
    pub catalog: sc_core::models::Catalog,
    pub window: MainWindow,
    pub store: Store,
    pub config: Config,
    pub(crate) updated_program: Option<std::path::PathBuf>,
    pub(crate) projects: Vec<Project>,
    sessions: Vec<Session>,
    current: Option<Uuid>,
    selected_project: Option<Uuid>,
    folded_projects: HashSet<Uuid>,
    new_chats: HashSet<Uuid>,
    transcripts: HashMap<Uuid, Transcript>,
    runs: HashMap<Uuid, Running>,
    chat_model: Rc<VecModel<crate::ChatItem>>,
    chat_rows: Vec<sc_core::tools::Row>,
    chat_window_start: Option<usize>,
    chat_item_count: usize,
    /// What is selected in the chat.
    selection: chat_select::ChatSelection,
    search_hits: Option<Vec<Uuid>>,
    pub remote: crate::remote::Remotes,
    pub sync: crate::sync::State,
    pub desktop: crate::desktop::Desktop,
    pub controls: crate::remote_control::Controls,
    show_archived: bool,
    /// Pågående frågeflöden per chat.
    flows: HashMap<Uuid, crate::questions::Flow>,
    /// Svaret som varje frågeflöde kom från.
    flow_message: HashMap<Uuid, Uuid>,
    /// Svar med frågor som användaren stängt (meddelande-id).
    dismissed: HashSet<Uuid>,
    /// Meddelanden som skickas när chattens körning är klar.
    pub(crate) queued: HashMap<Uuid, sc_core::queue::Queue>,
    /// Lokala chattar vars kö är pausad (efter stopp, kvotfel eller omstart).
    paused_queues: HashSet<Uuid>,
    restart: HashMap<Uuid, Uuid>,
    /// Sidoagenter per chat, och anteckningar som väntar på dem.
    side_runs: HashMap<Uuid, SideRun>,
    side_notes: HashMap<Uuid, Vec<String>>,
    /// Varning om andra agenter i projektmappen.
    presence: HashMap<Uuid, String>,
    /// Chattar vars pågående tur är en /compact.
    compacting: HashSet<Uuid>,
    /// Workflows för den visade chattens projekt.
    workflows: Vec<crate::workflow::Workflow>,
    /// Uppgifter per chat: (antal, kör).
    task_counts: HashMap<Uuid, (usize, usize)>,
    /// Antal orapporterade körande hjälpagenter som ledaren väntar på, per chat.
    waiting_counts: HashMap<Uuid, usize>,
    /// Chattar som användaren fällt ut eller ihop i sidopanelen.
    chat_helpers: helpers::ChatHelperExpansion,
    /// Grupptillstånd ("In progress" / "Done") per chat i sidopanelen.
    sidebar_groups: helpers::GroupOpenState,
    /// Hjälpagenternas chattar. De finns inte i `sessions` och visas inte i några listor.
    helper_sessions: HashMap<Uuid, Session>,
    /// Pågående turer i lokala hjälpagenter, som håller uppgiftsraden aktuell.
    helper_turns: HashMap<Uuid, sc_mcp::host::HelperTurn>,
    /// Hjälpagenter vars pågående tur användaren startat.
    user_turns: HashSet<Uuid>,
    /// Hjälpagenter på en VM med en för gammal agenttjänst.
    pub(crate) read_only_helpers: HashSet<Uuid>,
    /// Senaste sammanfattning per chat: (text, tid) och pågående sammanfattningar.
    /// Visade projektanteckningar (ROADMAP.md / FIXES.md).
    notes: helpers::ProjectNotes,
    /// Cached `ROADMAP.md` and `FIXES.md` per project for the overview start page.
    project_notes: HashMap<Uuid, helpers::ProjectNoteCache>,
    /// Project currently open inline on the start page (`None` = all-projects grid).
    home_project: Option<Uuid>,
    /// Git branch and changed-files diff panel state.
    pub(crate) git: git::GitUi,
    pub(crate) actions: actions::ActionsUi,
    pub(crate) build_cache: build_cache::BuildCacheUi,
    /// Rows currently displayed in Settings → Agents.
    pub(crate) cli_slots: Vec<(Provider, Option<String>)>,
    /// VM-namnet som `cli_slots` och raderna i Settings gäller (`None` = den här datorn).
    pub(crate) cli_target: Option<String>,
    /// Account choices currently displayed in the chat toolbar provider dropdown.
    pub(crate) account_slots: Vec<LeaderChoice>,
    /// Räknare för pågående förfrågningar i "Paired phones…".
    pub(crate) phones_gen: u64,
    /// Tillstånd för Workflows-dialogen och AI-skrivaren.
    pub(crate) wf: workflows::WorkflowUi,
    /// Tillstånd för dialogen "Agent rules".
    pub(crate) rules: rules::RulesUi,
    /// Senaste borttagningen av en chat; strax efter frågar vi inte igen.
    delete_guard: sc_core::DeleteGuard,
    /// Chattar med en färdig plan som inte har något eget godkännande (Antigravity).
    plan_done: HashSet<Uuid>,
    /// Godkännandet vars plan visas i plankortet.
    shown_plan: String,
    /// Kvotfönster från den pågående lokala turen, för kvotsäkerhetsnätet.
    turn_limits: HashMap<Uuid, Vec<sc_core::LimitWindow>>,
    /// Modellen den pågående lokala turen kör på, för kvotfönstren per modell.
    turn_models: HashMap<Uuid, String>,
    /// Ökas vid användaringripande/stopp så att en pågående kvotläsning inte skriver över det.
    wakeup_gen: HashMap<Uuid, u64>,
    /// Antal misslyckade startförsök per ledare för väntande hjälparrapporter.
    report_attempts: HashMap<Uuid, u32>,
    /// Antal pågående bakgrundstrådar som läser kvot för lokala chattars säkerhetsnät.
    pub(crate) quota_probes: std::sync::Arc<std::sync::atomic::AtomicUsize>,
    /// Tillstånd för gömt fönster medan lokala agenter arbetar.
    pub(crate) background: background::Background,
    /// `true` när appen håller på att avslutas; visningsbegäran från ny start ska då inte förbrukas.
    pub(crate) quitting: bool,
    #[cfg(test)]
    pub(crate) quota_probe: Option<TestQuotaProbe>,
    /// Loopback TCP-brygga för chat-till-chat-kommunikation.
    pub(crate) chat_bridge: Option<std::sync::Arc<crate::chat_link::ChatBridge>>,
    /// Bakgrundstrådar som väntar på att en lokal chattur ska bli klar.
    pub(crate) chat_waiters: HashMap<Uuid, Vec<crate::chat_link::ChatWaiter>>,
    /// Pending image attachments for the next message in the active chat.
    pending_images: Vec<sc_core::protocol::ImageAttachment>,
    /// Cached Slint thumbnails matching `pending_images`.
    pending_thumbs: Vec<Option<slint::Image>>,
    /// Cached thumbnails for sent attachment files on disk (path -> Slint Image).
    thumb_cache: HashMap<std::path::PathBuf, slint::Image>,
    /// Active local streaming speech-to-text recording.
    voice_rec: Option<crate::voice::Recording>,
    /// Input text captured when live voice recording started.
    voice_prefix: String,
    /// Generation counter to ignore stale callbacks from prior recordings.
    voice_gen: u64,
    /// Inspelningen är stoppad men den sista texten har inte kommit än.
    voice_finishing: bool,
}

fn target_choices(config: &Config) -> Vec<Target> {
    let mut v = vec![Target::Local];
    v.extend(config.targets.iter().map(|t| Target::Remote {
        name: t.name.clone(),
    }));
    v
}

/// 0 = system, 1 = ljust, 2 = mörkt.
/// The order of the languages in Settings → Voice.
const VOICE_LANGUAGES: [VoiceLanguage; 3] = [
    VoiceLanguage::Swedish,
    VoiceLanguage::English,
    VoiceLanguage::Auto,
];

fn voice_language(index: i32) -> VoiceLanguage {
    *VOICE_LANGUAGES
        .get(index.max(0) as usize)
        .unwrap_or(&VoiceLanguage::Auto)
}

fn voice_language_index(language: VoiceLanguage) -> i32 {
    VOICE_LANGUAGES
        .iter()
        .position(|l| *l == language)
        .unwrap_or(2) as i32
}

pub fn theme_index(config: &Config) -> i32 {
    match config.theme.as_deref() {
        Some("light") => 1,
        Some("dark") => 2,
        _ => 0,
    }
}

pub fn default_leader(config: &Config) -> Provider {
    let enabled = config.enabled_providers();
    config
        .default_leader
        .as_deref()
        .and_then(Provider::from_id)
        .filter(|p| enabled.contains(p))
        .unwrap_or_else(|| enabled[0])
}

impl App {
    pub fn new(window: MainWindow, store: Store, config: Config) -> App {
        ui::set_mono_font(&window);
        let chat_model = Rc::new(VecModel::default());
        window.set_messages(ModelRc::from(chat_model.clone()));
        let all_providers = ModelRc::new(VecModel::from(
            Provider::ALL
                .iter()
                .map(|p| SharedString::from(p.label()))
                .collect::<Vec<_>>(),
        ));
        window.set_providers(all_providers.clone());
        window.set_all_provider_names(all_providers);
        let initial_slots = config
            .enabled_providers()
            .into_iter()
            .map(|p| LeaderChoice::Active(p, None))
            .collect();
        let mut app = App {
            folded_projects: store
                .meta("folded-projects")
                .ok()
                .flatten()
                .and_then(|json| serde_json::from_str(&json).ok())
                .unwrap_or_default(),
            new_chats: HashSet::new(),
            window,
            store,
            config,
            updated_program: None,
            catalog: Default::default(),
            projects: Vec::new(),
            sessions: Vec::new(),
            current: None,
            selected_project: None,
            transcripts: HashMap::new(),
            runs: HashMap::new(),
            chat_model,
            chat_rows: Vec::new(),
            chat_window_start: None,
            chat_item_count: 0,
            selection: Default::default(),
            search_hits: None,
            remote: Default::default(),
            sync: Default::default(),
            desktop: Default::default(),
            controls: Default::default(),
            show_archived: false,
            flows: HashMap::new(),
            flow_message: HashMap::new(),
            dismissed: HashSet::new(),
            queued: HashMap::new(),
            paused_queues: HashSet::new(),
            restart: HashMap::new(),
            side_runs: HashMap::new(),
            side_notes: HashMap::new(),
            presence: HashMap::new(),
            compacting: HashSet::new(),
            workflows: Vec::new(),
            task_counts: HashMap::new(),
            waiting_counts: HashMap::new(),
            chat_helpers: Default::default(),
            sidebar_groups: Default::default(),
            helper_sessions: HashMap::new(),
            helper_turns: HashMap::new(),
            user_turns: HashSet::new(),
            read_only_helpers: HashSet::new(),
            notes: Default::default(),
            project_notes: HashMap::new(),
            home_project: None,
            git: Default::default(),
            actions: Default::default(),
            build_cache: Default::default(),
            cli_slots: Vec::new(),
            cli_target: None,
            account_slots: initial_slots,
            phones_gen: 0,
            wf: Default::default(),
            rules: Default::default(),
            delete_guard: Default::default(),
            plan_done: HashSet::new(),
            shown_plan: String::new(),
            turn_limits: HashMap::new(),
            turn_models: HashMap::new(),
            wakeup_gen: HashMap::new(),
            report_attempts: HashMap::new(),
            quota_probes: std::sync::Arc::new(std::sync::atomic::AtomicUsize::new(0)),
            background: Default::default(),
            quitting: false,
            #[cfg(test)]
            quota_probe: None,
            chat_bridge: crate::chat_link::ChatBridge::start().ok(),
            chat_waiters: HashMap::new(),
            pending_images: Vec::new(),
            pending_thumbs: Vec::new(),
            thumb_cache: HashMap::new(),
            voice_rec: None,
            voice_prefix: String::new(),
            voice_gen: 0,
            voice_finishing: false,
        };
        let _ = app.store.release_claimed_wakeups(wakeups::HOST);
        app.restore_zoom();
        app.window
            .on_grid_columns(|width| crate::overview::grid_columns(width) as i32);
        app.task_counts = app.store.task_counts().unwrap_or_default();
        app.waiting_counts = app.store.waiting_helper_counts().unwrap_or_default();
        if let Some(dir) = crate::workflow::global_dir() {
            crate::workflow::ensure_defaults(&dir);
        }
        app.refresh_provider_lists();
        app.refresh_targets();
        app.reload();
        app.load_queues();
        app.show_toolbar();
        app.refresh_project_overview();
        app
    }

    pub fn status(&self, text: impl Into<SharedString>) {
        self.window.set_status_text(text.into());
    }

    pub(crate) fn refresh_targets(&self) {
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
                let count = self.folded_projects.len();
                self.folded_projects
                    .retain(|id| p.iter().any(|project| project.id == *id));
                if count != self.folded_projects.len() {
                    self.save_folded_projects();
                }
                self.new_chats
                    .retain(|id| s.iter().any(|session| session.id == *id));
                self.projects = p;
                self.controls.reconcile(&s);
                self.sessions = s;
            }
            (Err(e), _) | (_, Err(e)) => self.status(format!("Database error: {e}")),
        }
        match self.store.helper_sessions() {
            Ok(helpers) => {
                self.helper_sessions = helpers
                    .into_iter()
                    .filter(|h| self.sessions.iter().any(|s| Some(s.id) == h.parent))
                    .map(|h| (h.id, h))
                    .collect();
            }
            Err(e) => self.status(format!("Database error: {e}")),
        }
        if self.current.is_some_and(|id| self.session(id).is_none()) {
            self.current = None;
            self.refresh_permissions();
            self.show_chat();
        }
        self.sync_task_counts();
        self.refresh_sidebar();
    }

    pub fn refresh_sidebar(&self) {
        self.window.set_has_projects(!self.projects.is_empty());
        self.window
            .set_has_chats(self.sessions.iter().any(|s| !s.archived));
        self.window
            .set_archived_count(self.sessions.iter().filter(|s| s.archived).count() as i32);
        self.window.set_show_archived(self.show_archived);
        self.window.set_filtering(self.search_hits.is_some());
        let rows = ui::sidebar(
            &self.projects,
            &self.sessions,
            self.current.map(|id| self.parent_of(id).unwrap_or(id)),
            self.search_hits.as_deref(),
            self.show_archived,
            &self.folded_projects,
            &ui::Helpers {
                counts: &self.task_counts,
                waiting: &self.waiting_counts,
                expanded: &self.expanded_tasks(),
                groups: &self.sidebar_groups,
                selected: self.current.filter(|id| self.parent_of(*id).is_some()),
            },
        );
        self.window
            .set_side_rows(ModelRc::new(VecModel::from(rows)));
    }

    /// Även hjälpagenternas chattar.
    pub(crate) fn session(&self, id: Uuid) -> Option<&Session> {
        self.sessions
            .iter()
            .find(|s| s.id == id)
            .or_else(|| self.helper_sessions.get(&id))
    }

    pub(crate) fn project_name(&self, project_id: Uuid) -> Option<&str> {
        self.projects
            .iter()
            .find(|p| p.id == project_id)
            .map(|p| p.name.as_str())
    }

    pub(crate) fn is_chat_running(&self, id: Uuid) -> bool {
        self.runs.contains_key(&id)
    }

    pub fn current_session(&self) -> Option<&Session> {
        self.current.and_then(|id| self.session(id))
    }

    pub(crate) fn task_counts_for(&self, id: Uuid) -> (usize, usize) {
        self.task_counts.get(&id).copied().unwrap_or((0, 0))
    }

    pub(crate) fn waiting_count_for(&self, id: Uuid) -> usize {
        self.waiting_counts.get(&id).copied().unwrap_or(0)
    }

    /// Antal orapporterade körande hjälpagenter för en chat som inte själv kör (vänteläge).
    pub(crate) fn waiting_helper_count(&self, id: Uuid) -> usize {
        if self.runs.contains_key(&id)
            || self
                .session(id)
                .is_none_or(|s| s.parent.is_some() || s.status == RunStatus::Running)
        {
            return 0;
        }
        self.waiting_count_for(id)
    }

    pub(crate) fn is_waiting_for_helpers(&self, id: Uuid) -> bool {
        self.waiting_helper_count(id) > 0
    }

    /// Ska en "Done"-notis hållas tillbaka för att ledaren väntar på körande hjälpagenter?
    pub(crate) fn suppresses_done_notice(&self, id: Uuid, local_leader: bool) -> bool {
        !self.plan_ready(id)
            && !self.flows.contains_key(&id)
            && (self.is_waiting_for_helpers(id)
                || (local_leader && self.store.active_task_requests(id).unwrap_or(0) > 0))
    }

    /// Sparar en ändring av sessionen och flyttar den överst.
    pub(crate) fn update_session(
        &mut self,
        id: Uuid,
        change: impl FnOnce(&mut Session),
    ) -> Option<Session> {
        match self.store.update_session(id, change) {
            Ok(s) if s.parent.is_some() => {
                self.helper_sessions.insert(id, s.clone());
                Some(s)
            }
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

    fn persist(&mut self, messages: &[Message]) {
        for m in messages {
            if m.role != Role::Info {
                self.new_chats.remove(&m.session_id);
            }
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
            Some(self.store.search(text).unwrap_or_default())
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
                ui::chat_row(
                    s,
                    Some(s.id) == self.current,
                    project,
                    self.task_counts_for(s.id).1,
                    self.waiting_count_for(s.id),
                )
            })
            .collect();
        self.window
            .set_switcher_rows(ModelRc::new(VecModel::from(rows)));
    }

    pub fn add_project(&mut self, path: &str, target_index: usize) {
        let path = path.trim();
        if path.is_empty() {
            self.window
                .set_add_project_error("Choose a folder first.".into());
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
            sc_core::notes::ensure_project_files(std::path::Path::new(&expanded));
            expanded
        } else {
            path.to_string()
        };
        let project = Project::new(&path, target.clone());
        if let Err(e) = self.store.upsert_project(&project) {
            self.window
                .set_add_project_error(format!("Could not save: {e}").into());
            return;
        }
        self.window.set_add_project_error("".into());
        self.projects.push(project.clone());
        self.refresh_project_overview();
        if let Target::Remote { name } = target {
            crate::remote::sync_project_notes(self, Some(&name));
        } else {
            crate::remote::sync_project_notes(self, None);
        }
        self.new_chat(Some(project.id));
    }

    pub fn new_standalone_chat(&mut self) {
        let dir = match sc_core::ensure_standalone_dir() {
            Ok(d) => d.display().to_string(),
            Err(e) => {
                self.status(format!("Could not create standalone chat folder: {e}"));
                return;
            }
        };
        let standalone_id = sc_core::standalone_project_id(&Target::Local);
        if !self.projects.iter().any(|p| p.id == standalone_id) {
            let project = sc_core::standalone_project(Target::Local, dir);
            if let Err(e) = self.store.upsert_project(&project) {
                self.status(format!("Could not save: {e}"));
                return;
            }
            self.projects.push(project);
        }
        self.new_chat(Some(standalone_id));
    }

    fn save_folded_projects(&self) {
        let json = serde_json::to_string(&self.folded_projects).unwrap();
        if let Err(e) = self.store.set_meta("folded-projects", &json) {
            self.status(format!("Could not save sidebar: {e}"));
        }
    }

    pub fn toggle_project(&mut self, id: Uuid) {
        if self.search_hits.is_some() {
            return;
        }
        if !self.folded_projects.remove(&id) {
            self.folded_projects.insert(id);
        }
        self.save_folded_projects();
        self.refresh_sidebar();
    }

    fn unfold_project(&mut self, id: Uuid) {
        if self.search_hits.is_none() && self.folded_projects.remove(&id) {
            self.save_folded_projects();
        }
    }

    pub fn select_project(&mut self, id: Uuid) {
        self.unfold_project(id);
        self.selected_project = Some(id);
        // Öppna projektets senaste chat, eller skapa en.
        match self
            .sessions
            .iter()
            .find(|s| s.project_id == id && !s.archived)
        {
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
        if let Some(id) = project_id {
            self.unfold_project(id);
        }
        let Some(project) = project_id.and_then(|id| self.projects.iter().find(|p| p.id == id))
        else {
            self.status("Add a project first using the button at the bottom left.");
            return;
        };
        if let Err(e) = self.store.adopt_project(project.id) {
            self.status(e.to_string());
        }
        // Återanvänd en tom chat i samma projekt i stället för att skapa många.
        let empty = self.sessions.iter().find(|s| {
            s.project_id == project.id
                && !s.archived
                && s.conversation_id.is_none()
                && !self.runs.contains_key(&s.id)
                && self.store.messages(s.id).is_ok_and(|m| m.is_empty())
        });
        if let Some(s) = empty {
            let id = s.id;
            self.select_chat(id);
            return;
        }
        let session = self.chat_defaults(project, self.current_session());
        let id = session.id;
        match self.insert_chat(session) {
            Ok(()) => {
                self.new_chats.insert(id);
                self.select_chat(id);
            }
            Err(e) => self.status(format!("Could not create chat: {e}")),
        }
    }

    pub(crate) fn chat_defaults(&self, project: &Project, previous: Option<&Session>) -> Session {
        let mut session = Session::new(project, default_leader(&self.config));
        if let Some(cur) = previous {
            // Behåll valen från chatten man kom ifrån.
            session.leader = cur.leader;
            session.model = cur.model.clone();
            session.effort = cur.effort.clone();
            session.workflow = cur.workflow.clone();
        }
        session.continue_on_reset = self.store.continue_default();
        session
    }
    pub(crate) fn insert_chat(&mut self, session: Session) -> sc_store::Result<()> {
        self.store.upsert_session(&session)?;
        self.sessions.insert(0, session);
        self.refresh_sidebar();
        Ok(())
    }

    pub fn delete_chat(&mut self, id: Uuid) {
        let vm = self.vm_of(id);
        self.remove_chat(id);
        match vm {
            Some(name) => crate::remote::delete_sessions(self, &name, &[id]),
            None => crate::remote::refresh_relay(self),
        }
    }

    /// Tar bort chatten på den här datorn, utan att säga något till VM:en.
    pub(crate) fn remove_chat(&mut self, id: Uuid) {
        if let Some(run) = self.runs.remove(&id) {
            run.ctl.cancel();
        }
        if let Some(run) = self.side_runs.remove(&id) {
            run.ctl.cancel();
        }
        self.restart.remove(&id);
        self.side_notes.remove(&id);
        self.turn_limits.remove(&id);
        self.turn_models.remove(&id);
        self.report_attempts.remove(&id);
        self.bump_wakeup_gen(id);
        if let Err(e) = crate::remote::outbox::clear(&self.store, id) {
            self.status(e.to_string());
        }
        self.queued.remove(&id);
        self.paused_queues.remove(&id);
        self.save_queue(id);
        self.flows.remove(&id);
        self.chat_waiters.remove(&id);
        let was_current = self.current.is_some();
        self.forget_helpers(id);
        // Var en av hjälpagenterna öppen visas en annan chat.
        let helper_was_open = was_current && self.current.is_none();
        if let Err(e) = self.store.delete_session(id) {
            self.status(format!("Could not delete: {e}"));
            return;
        }
        self.new_chats.remove(&id);
        self.controls.stop(id);
        self.transcripts.remove(&id);
        self.task_counts.remove(&id);
        self.waiting_counts.remove(&id);
        self.chat_helpers.remove_chat(id);
        self.sidebar_groups.remove_chat(id);
        self.sessions.retain(|s| s.id != id);
        self.show_creator();
        self.helper_sessions.remove(&id);
        if self.current == Some(id) || helper_was_open {
            self.current = None;
            if let Some(next) = self.next_visible(None) {
                self.select_chat(next);
                return;
            }
            self.refresh_permissions();
            self.show_chat();
        }
        self.refresh_sidebar();
    }

    /// Första synliga chatten, helst i samma projekt.
    fn next_visible(&self, project: Option<Uuid>) -> Option<Uuid> {
        let visible = |s: &&Session| !s.archived || self.show_archived;
        self.sessions
            .iter()
            .filter(visible)
            .find(|s| Some(s.project_id) == project)
            .or_else(|| self.sessions.iter().find(visible))
            .map(|s| s.id)
    }

    // ---- Chat ----

    pub(crate) fn transcript(&mut self, id: Uuid) -> &mut Transcript {
        if !self.transcripts.contains_key(&id) {
            let messages = self.store.messages(id).unwrap_or_default();
            let mut t = Transcript::from_messages(id, messages);
            t.approvals = self.store.approval_card(id).unwrap_or_default();
            if !self.runs.contains_key(&id)
                && self.session(id).is_some_and(|s| s.target == Target::Local)
            {
                t.approvals.pending.clear();
            }
            self.transcripts.insert(id, t);
        }
        self.transcripts.get_mut(&id).unwrap()
    }

    fn unused_new_chat(&self, id: Uuid) -> bool {
        self.new_chats.contains(&id)
            && self.window.invoke_input_text().trim().is_empty()
            && self.window.invoke_side_input_text().trim().is_empty()
            && !self.runs.contains_key(&id)
            && !self.side_runs.contains_key(&id)
            && self.queued.get(&id).is_none_or(|q| q.is_empty())
            && !self.restart.contains_key(&id)
            && !self.flows.contains_key(&id)
            && !self.helper_sessions.values().any(|s| s.parent == Some(id))
            && self.store.session(id).is_ok_and(|s| {
                s.is_some_and(|s| {
                    !s.archived
                        && s.parent.is_none()
                        && s.conversation_id.is_none()
                        && s.status == RunStatus::Idle
                        && s.title == "New chat"
                })
            })
            && self.store.wakeup(id).is_ok_and(|w| w.is_none())
            && self.store.tasks(id).is_ok_and(|tasks| tasks.is_empty())
            && self
                .store
                .messages(id)
                .is_ok_and(|messages| messages.iter().all(|m| m.role == Role::Info))
    }

    pub fn select_chat(&mut self, id: Uuid) {
        if self.session(id).is_none() {
            return;
        }
        let previous = self.current.replace(id);
        self.home_project = None;
        self.window.set_home_project_id("".into());
        if let Some(previous) = previous.filter(|&prev| prev != id && self.unused_new_chat(prev)) {
            self.delete_chat(previous);
        }
        crate::remote::follow_current(self);
        self.ask_chat_permissions(id);
        self.refresh_permissions();
        self.selected_project = self.session(id).map(|s| s.project_id);
        self.transcript(id).dirty_from = 0;
        self.chat_model.set_vec(Vec::new());
        self.chat_rows.clear();
        self.chat_window_start = None;
        self.chat_item_count = 0;
        self.window.set_hidden_messages(0);
        self.refresh_workflows();
        self.detect_questions(id);
        self.pending_images.clear();
        self.pending_thumbs.clear();
        self.sync_pending_images();
        self.refresh_note_counts();
        self.refresh_git();
        self.refresh_account_choices();
        self.show_chat();
        self.window.invoke_scroll_to_bottom();
        self.refresh_sidebar();
        if let Some(s) = self.session(id).cloned()
            && s.parent.is_none()
        {
            crate::presence::check(self, &s);
        }
    }

    pub(crate) fn show_toolbar(&self) {
        let w = &self.window;
        match self.current_session() {
            Some(s) => {
                let s_id = s.id;
                let s_archived = s.archived;
                let s_leader = s.leader;
                let s_account = s.account.clone();
                let s_model = s.model.clone();
                let s_effort = s.effort.clone();
                let s_wf = s.workflow.clone();
                let s_yolo = s.yolo;
                let s_target_label = s.target.label().to_string();
                let s_model_label = self.model_in_use(s);
                let s_rc = self.controls.active(s);
                let s_parent = s.parent;
                let s_project_id = s.project_id;
                let s_mode_snap = s.clone();
                let (names, slots) = self.account_choices_for(&s.target);
                let slot_idx = slots
                    .iter()
                    .position(|c| {
                        matches!(c, LeaderChoice::Active(p, a) if *p == s_leader && *a == s_account)
                    })
                    .unwrap_or(0);
                if view::differs(&w.get_providers(), &names) {
                    w.set_providers(crate::settings::model(names));
                }
                w.set_leader_index(slot_idx as i32);
                crate::agents::toolbar(self, s_leader, s_model.as_deref().unwrap_or_default());
                self.show_effort(s_leader, s_model.as_deref(), s_effort.as_deref());
                self.show_workflow(s_wf.as_deref());
                self.show_mode(&s_mode_snap);
                w.set_model_label(s_model_label.into());
                w.set_chat_id(s_id.to_string().into());
                w.set_chat_archived(s_archived);
                w.set_yolo(s_yolo);
                w.set_remote_control(s_rc);
                let parent = s_parent.and_then(|p| self.session(p));
                let title = parent.map(|p| {
                    let mut t: String = p.title.chars().take(24).collect();
                    if t.len() < p.title.len() {
                        t.push('…');
                    }
                    t
                });
                w.set_helper_parent(title.unwrap_or_default().into());
                let project = self
                    .projects
                    .iter()
                    .find(|p| p.id == s_project_id)
                    .map(|p| p.path.clone())
                    .unwrap_or_default();
                w.set_target_label(format!("{s_target_label} · {project}").into());
            }
            None => {
                let (names, slots) = self.account_choices_for(&Target::Local);
                let def = default_leader(&self.config);
                let slot_idx = slots
                    .iter()
                    .position(|c| matches!(c, LeaderChoice::Active(p, None) if *p == def))
                    .unwrap_or(0);
                if view::differs(&w.get_providers(), &names) {
                    w.set_providers(crate::settings::model(names));
                }
                w.set_leader_index(slot_idx as i32);
                crate::agents::toolbar(self, def, "");
                self.show_effort(def, None, None);
                w.set_model_label("".into());
                w.set_chat_id("".into());
                w.set_chat_archived(false);
                w.set_yolo(false);
                w.set_remote_control(false);
                w.set_helper_parent("".into());
                w.set_target_label("".into());
            }
        }
    }

    pub fn show_earlier(&mut self) {
        if self.chat_window_start.unwrap_or(0) == 0 {
            return;
        }
        self.window.invoke_prepare_prepend();
        self.sync_chat(true);
    }

    /// Synkar chattens Slint-modell med transkriptet (bara ändrade rader).
    pub fn show_chat(&mut self) {
        self.sync_chat(false);
    }

    fn show_creator(&self) {
        let creator = self.current_session().and_then(|s| s.created_by);
        let source = creator.and_then(|id| self.session(id));
        let label = match (creator, source) {
            (_, Some(s)) => format!("Created by {}", s.title),
            (Some(_), None) => "Created by another chat".into(),
            _ => String::new(),
        };
        self.window.set_creator_label(label.into());
        self.window
            .set_creator_id(source.map(|s| s.id.to_string()).unwrap_or_default().into());
    }

    fn sync_chat(&mut self, reveal_earlier: bool) {
        self.show_toolbar();
        self.drop_selection_of_other_chat();
        let Some(id) = self.current else {
            self.window.set_has_chat(false);
            self.window.set_running(false);
            self.window.set_waiting_helpers(0);
            self.window.set_can_continue(false);
            self.window.set_chat_title("".into());
            self.show_creator();
            self.chat_model.set_vec(Vec::new());
            self.chat_rows.clear();
            self.chat_window_start = None;
            self.chat_item_count = 0;
            self.window.set_hidden_messages(0);
            return;
        };
        let running = self.runs.contains_key(&id);
        let title = self
            .session(id)
            .map(|s| s.title.clone())
            .unwrap_or_default();
        self.window.set_has_chat(true);
        self.window.set_running(running);
        self.window
            .set_waiting_helpers(self.waiting_helper_count(id) as i32);
        self.window.set_chat_title(title.into());
        self.show_creator();
        let approval = self
            .transcript(id)
            .approvals
            .card()
            .map(|r| {
                let shown = r.shown();
                crate::ApprovalView {
                    key: r.id.as_str().into(),
                    tool: shown.tool.into(),
                    summary: shown.summary.into(),
                    input: shown.input.into(),
                    cut: shown.cut,
                }
            })
            .unwrap_or_default();
        self.window.set_approval(approval);
        self.show_plan(id);
        let model = self.chat_model.clone();
        if model.row_count() == 0 {
            self.chat_rows.clear();
            self.chat_window_start = None;
            self.chat_item_count = 0;
        }
        let prev_item_count = self.chat_item_count;
        let prev_window_start = self.chat_window_start;
        let mut prev_rows = std::mem::take(&mut self.chat_rows);
        let following = self.window.get_chat_following();
        let link_ctx = self
            .session(id)
            .map(|s| (s.workdir.clone(), s.target == Target::Local));
        let _ = self.transcript(id);
        let store = &self.store;
        let thumb_cache = &mut self.thumb_cache;
        let t = self.transcripts.get_mut(&id).unwrap();
        let dirty_item = t.dirty_from;
        let user_sent = !reveal_earlier
            && t.items
                .iter()
                .skip(prev_item_count)
                .any(|i| i.msg.role == Role::User);
        let grouped = sc_core::tools::group(&t.tool_entries(), running);
        let window = sc_core::tools::visible_window(
            prev_window_start,
            grouped.len(),
            following || user_sent,
            reveal_earlier,
        );
        let new_start = window.start;
        let visible = &grouped[window];
        let prev_start = prev_window_start.unwrap_or(new_start);
        let mut build_row = |row: &sc_core::tools::Row| match row {
            sc_core::tools::Row::Single(i) => {
                let item = &t.items[*i];
                let mut chat_row = match &link_ctx {
                    Some((wd, can_open)) => {
                        ui::chat_item_for(item, Some(std::path::Path::new(wd)), *can_open)
                    }
                    None => ui::chat_item(item),
                };
                if matches!(item.msg.role, Role::User | Role::Assistant)
                    && let Ok(Some(json)) = store.meta(&format!("msg_images:{}", item.msg.id))
                    && let Ok(paths) = serde_json::from_str::<Vec<String>>(&json)
                {
                    let max_px = if item.msg.role == Role::Assistant {
                        960
                    } else {
                        192
                    };
                    let mut imgs: Vec<slint::Image> = Vec::new();
                    let mut img_paths: Vec<SharedString> = Vec::new();
                    for p in paths {
                        let pb = std::path::PathBuf::from(&p);
                        let img = if let Some(cached) = thumb_cache.get(&pb) {
                            Some(cached.clone())
                        } else if let Some(decoded) = ui::thumbnail_from_path(&pb, max_px) {
                            thumb_cache.insert(pb, decoded.clone());
                            Some(decoded)
                        } else {
                            None
                        };
                        if let Some(img) = img {
                            imgs.push(img);
                            img_paths.push(p.into());
                        }
                    }
                    if !imgs.is_empty() {
                        chat_row.images = ModelRc::new(VecModel::from(imgs));
                        chat_row.image_paths = ModelRc::new(VecModel::from(img_paths));
                    }
                }
                chat_row
            }
            sc_core::tools::Row::ToolRun(run) => {
                ui::tool_run_item(run, &t.items, t.expanded_runs.contains(&run.range.start))
            }
        };
        let mut any_updated = false;
        let mut skip_fresh = 0usize;
        if model.row_count() == prev_rows.len() && !prev_rows.is_empty() && prev_start != new_start
        {
            if new_start < prev_start && prev_start <= grouped.len() {
                let added = prev_start - new_start;
                for (i, row) in visible.iter().take(added).enumerate() {
                    model.insert(i, build_row(row));
                }
                let mut shifted = Vec::with_capacity(added + prev_rows.len());
                shifted.extend_from_slice(&visible[..added]);
                shifted.append(&mut prev_rows);
                prev_rows = shifted;
                skip_fresh = added;
                any_updated = true;
            } else if new_start > prev_start {
                let removed = (new_start - prev_start).min(model.row_count());
                for _ in 0..removed {
                    model.remove(0);
                }
                prev_rows.drain(..removed);
                any_updated = true;
            }
        }
        for (row_idx, row) in visible.iter().enumerate().skip(skip_fresh) {
            let row_end = match row {
                sc_core::tools::Row::Single(i) => i + 1,
                sc_core::tools::Row::ToolRun(r) => r.range.end,
            };
            let changed = row_idx >= model.row_count()
                || prev_rows.get(row_idx) != Some(row)
                || row_end > dirty_item;
            if !changed {
                continue;
            }
            any_updated = true;
            let chat_row = build_row(row);
            if row_idx < model.row_count() {
                if !ui::update_chat_item_in_place(&model, row_idx, &chat_row) {
                    model.set_row_data(row_idx, chat_row);
                }
            } else {
                model.push(chat_row);
            }
        }
        while model.row_count() > visible.len() {
            model.remove(model.row_count() - 1);
            any_updated = true;
        }
        let item_count = t.items.len();
        t.clean();
        self.chat_item_count = item_count;
        self.chat_rows = visible.to_vec();
        self.chat_window_start = (!grouped.is_empty()).then_some(new_start);
        self.window.set_hidden_messages(new_start as i32);
        self.selection_changed_rows();
        self.show_extras();
        if reveal_earlier {
            // Scroll position is anchored by prepare_prepend(); do not jump.
        } else if user_sent {
            self.window.invoke_scroll_to_bottom();
        } else if any_updated {
            self.window.invoke_follow_if_pinned();
        }
    }

    pub fn toggle_run(&mut self, start: usize) {
        let Some(id) = self.current else { return };
        self.window.invoke_suppress_next_scroll();
        self.transcript(id).toggle_run(start);
        self.refresh_tool_row(id, start);
    }

    pub fn toggle_item(&mut self, index: usize) {
        let Some(id) = self.current else { return };
        self.window.invoke_suppress_next_scroll();
        self.transcript(id).toggle(index);
        self.refresh_tool_row(id, index);
    }

    fn refresh_tool_row(&mut self, id: Uuid, item_index: usize) {
        if let Some(row_idx) = self.chat_rows.iter().position(|row| match row {
            sc_core::tools::Row::ToolRun(run) => run.range.contains(&item_index),
            sc_core::tools::Row::Single(_) => false,
        }) {
            let sc_core::tools::Row::ToolRun(run) = self.chat_rows[row_idx].clone() else {
                return;
            };
            let model = self.chat_model.clone();
            let t = self.transcript(id);
            let expanded = t.expanded_runs.contains(&run.range.start);
            let row = ui::tool_run_item(&run, &t.items, expanded);
            if row_idx < model.row_count() {
                model.set_row_data(row_idx, row);
            }
            t.clean();
            self.selection_changed_rows();
        }
    }

    pub(crate) fn info(&mut self, id: Uuid, text: &str) {
        let m = self.transcript(id).add(Role::Info, "", text);
        self.persist(&[m]);
        if self.current == Some(id) {
            self.show_chat();
        }
    }

    // ---- Toppfält ----

    pub(crate) fn refresh_provider_lists(&mut self) {
        let enabled = self.config.enabled_providers();
        let enabled_names: Vec<String> = enabled.iter().map(|p| p.label().to_string()).collect();
        self.window
            .set_enabled_provider_names(crate::settings::model(enabled_names));
        let added: Vec<bool> = Provider::ALL
            .into_iter()
            .map(|p| self.config.is_provider_added(p))
            .collect();
        self.window
            .set_provider_added(ModelRc::new(VecModel::from(added)));
        self.window
            .set_first_provider(self.config.awaiting_first_provider);
        let def = default_leader(&self.config);
        let def_idx = enabled.iter().position(|p| *p == def).unwrap_or(0) as i32;
        self.window.set_default_leader_index(def_idx);
        self.refresh_account_choices();
    }

    pub(crate) fn account_choices_for(&self, target: &Target) -> (Vec<String>, Vec<LeaderChoice>) {
        let target_name = match target {
            Target::Local => None,
            Target::Remote { name } => Some(name.as_str()),
        };
        let enabled = self.config.enabled_providers();
        let mut names = Vec::new();
        let mut slots = Vec::new();
        for &p in &enabled {
            names.push(self.config.default_label(p));
            slots.push(LeaderChoice::Active(p, None));
        }
        for acc in &self.config.accounts {
            if acc.target.as_deref() == target_name && enabled.contains(&acc.provider) {
                names.push(format!("{} · {}", acc.provider.label(), acc.label));
                slots.push(LeaderChoice::Active(acc.provider, Some(acc.id.clone())));
            }
        }
        // Keep the current session's selection visible even if that provider was removed.
        if let Some(s) = self.current_session()
            && !enabled.contains(&s.leader)
        {
            let label = match &s.account {
                Some(acc) => format!("{} · {acc} (removed)", s.leader.label()),
                None => format!("{} (removed)", s.leader.label()),
            };
            names.push(label);
            slots.push(LeaderChoice::Active(s.leader, s.account.clone()));
        }
        for p in Provider::ALL {
            if !enabled.contains(&p) {
                names.push(format!("+ Add {}", p.label()));
                slots.push(LeaderChoice::Reenable(p));
            }
        }
        (names, slots)
    }

    pub(crate) fn refresh_account_choices(&mut self) {
        let target = self
            .current_session()
            .map(|s| s.target.clone())
            .unwrap_or(Target::Local);
        let (names, slots) = self.account_choices_for(&target);
        self.account_slots = slots;
        if view::differs(&self.window.get_providers(), &names) {
            self.window.set_providers(crate::settings::model(names));
        }
    }

    pub(crate) fn provider_for_slot(&self, index: usize) -> Provider {
        match self.account_slots.get(index) {
            Some(LeaderChoice::Active(p, _)) | Some(LeaderChoice::Reenable(p)) => *p,
            None => default_leader(&self.config),
        }
    }

    pub fn leader_changed(&mut self, index: usize) {
        self.refresh_account_choices();
        let (leader, account) = match self.account_slots.get(index).cloned() {
            Some(LeaderChoice::Reenable(p)) => {
                crate::agents::enable_provider(self, p);
                if let Some(id) = self.current
                    && self.parent_of(id).is_none()
                    && !self.runs.contains_key(&id)
                {
                    (p, None)
                } else {
                    self.show_toolbar();
                    return;
                }
            }
            Some(LeaderChoice::Active(p, a)) => (p, a),
            None => (default_leader(&self.config), None),
        };
        let Some(id) = self.current else { return };
        if self
            .session(id)
            .is_some_and(|s| s.leader == leader && s.account == account)
        {
            return;
        }
        if self.parent_of(id).is_some() {
            self.status("A helper keeps its agent.");
            self.show_toolbar();
            return;
        }
        if self.runs.contains_key(&id) {
            self.status("Stop the run before changing leaders.");
            self.show_toolbar();
            return;
        }
        self.cancel_wakeup_for_chat(id);
        self.controls.stop(id);
        self.plan_done.remove(&id);
        let had_conversation = self
            .session(id)
            .is_some_and(|s| s.conversation_id.is_some());
        let lost_mode = self
            .session(id)
            .is_some_and(|s| !leader.modes().contains(&s.mode));
        self.update_session(id, |s| {
            s.leader = leader;
            s.account = account;
            s.conversation_id = None;
            s.model = None;
            s.effort = None;
            if lost_mode {
                s.mode = RunMode::Manual;
            }
        });
        if lost_mode {
            self.send_mode(id);
        }
        if had_conversation {
            self.info(
                id,
                &format!(
                    "Agent: {}. The new agent will receive the chat history as text with your next message.",
                    leader.label()
                ),
            );
        }
        self.show_toolbar();
        self.show_footer();
        self.ask_chat_permissions(id);
        self.refresh_permissions();
        self.refresh_sidebar();
    }

    pub fn model_edited(&mut self, text: &str) {
        let Some(id) = self.current else { return };
        let model = Some(text.trim().to_string()).filter(|m| !m.is_empty());
        let Some((leader, cur_model, cur_effort)) = self
            .session(id)
            .map(|s| (s.leader, s.model.clone(), s.effort.clone()))
        else {
            return;
        };
        if cur_model == model {
            return;
        }
        let clear_effort = cur_effort.as_deref().is_some_and(|e| {
            !self
                .catalog
                .efforts_for(leader, model.as_deref())
                .iter()
                .any(|l| l == e)
        });
        if let Ok(s) = self.store.update_session(id, |s| {
            s.model = model;
            if clear_effort {
                s.effort = None;
            }
        }) && let Some(x) = self
            .sessions
            .iter_mut()
            .find(|x| x.id == id)
            .or_else(|| self.helper_sessions.get_mut(&id))
        {
            *x = s;
            self.show_in_use();
            self.send_settings(id, false);
        }
    }

    /// VM:en behöver bytet för meddelanden som står i kö.
    pub(crate) fn send_settings(&mut self, id: Uuid, workflow: bool) {
        if let Some(vm) = self.vm_of(id) {
            crate::remote::settings_changed(self, &vm, id, workflow);
        }
    }

    /// Chattens läge, gäller från nästa meddelande. Ett läge agenten saknar ignoreras.
    pub fn set_mode(&mut self, id: Uuid, mode: RunMode) {
        if !self
            .session(id)
            .is_some_and(|s| s.mode != mode && s.leader.modes().contains(&mode))
        {
            return;
        }
        self.update_session(id, |s| s.mode = mode);
        self.send_mode(id);
        // Ett meddelande som väntat på plan-läget kan nu få gå in i turen.
        self.hand_over(id);
    }

    /// VM:en behöver läget för meddelanden som redan står i kö.
    fn send_mode(&mut self, id: Uuid) {
        if let Some(vm) = self.vm_of(id)
            && let Some(mode) = self.session(id).map(|s| s.mode)
        {
            let session_id = id;
            let msg = sc_core::protocol::ClientMsg::SetMode { session_id, mode };
            crate::remote::queue_request(self, &vm, msg);
        }
    }

    pub fn yolo_toggled(&mut self, on: bool) {
        let Some(id) = self.current else { return };
        self.update_session(id, |s| s.yolo = on);
        self.send_settings(id, false);
        self.info(
            id,
            if on {
                "Full access starts with your next message. The agent can edit files, run commands and push without approval."
            } else {
                "Full access will be off from your next message."
            },
        );
        crate::remote::refresh_relay(self);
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

    pub(crate) fn sync_pending_images(&self) {
        let items: Vec<crate::PendingImage> = self
            .pending_images
            .iter()
            .enumerate()
            .map(|(i, a)| crate::PendingImage {
                name: SharedString::from(a.name.as_str()),
                preview: self
                    .pending_thumbs
                    .get(i)
                    .and_then(Clone::clone)
                    .unwrap_or_default(),
            })
            .collect();
        self.window
            .set_pending_images(ModelRc::new(VecModel::from(items)));
    }

    pub fn add_pending_image(&mut self, att: sc_core::protocol::ImageAttachment) {
        if self.pending_images.len() >= sc_core::attachments::MAX_IMAGES_PER_MESSAGE {
            self.status(format!(
                "Max {} images per message.",
                sc_core::attachments::MAX_IMAGES_PER_MESSAGE
            ));
            return;
        }
        let thumb = sc_core::attachments::decode_base64(&att.data_base64)
            .ok()
            .and_then(|bytes| ui::decode_thumbnail(&bytes, 128));
        self.pending_images.push(att);
        self.pending_thumbs.push(thumb);
        self.sync_pending_images();
    }

    pub fn remove_pending_image(&mut self, index: usize) {
        if index < self.pending_images.len() {
            self.pending_images.remove(index);
            if index < self.pending_thumbs.len() {
                self.pending_thumbs.remove(index);
            }
            self.sync_pending_images();
        }
    }

    pub fn pick_image(&mut self) {
        std::thread::spawn(|| {
            let Some(files) = rfd::FileDialog::new()
                .add_filter("Images", &["png", "jpg", "jpeg", "webp", "gif"])
                .pick_files()
            else {
                return;
            };
            let loaded: Vec<Result<sc_core::protocol::ImageAttachment, String>> = files
                .into_iter()
                .take(sc_core::attachments::MAX_IMAGES_PER_MESSAGE)
                .map(|p| sc_core::attachments::read_image_file(&p))
                .collect();
            post(move |a| {
                for item in loaded {
                    match item {
                        Ok(att) => a.add_pending_image(att),
                        Err(e) => a.status(e),
                    }
                }
            });
        });
    }

    /// Ctrl+V in the message field. Attaches the clipboard's image and returns true;
    /// returns false when there is text (or nothing), which the field pastes itself.
    /// With `image_only` (Ctrl+Shift+V) the text is left alone and true is always returned.
    pub fn paste_clipboard(&mut self, image_only: bool) -> bool {
        let Ok(mut clipboard) = arboard::Clipboard::new() else {
            return false;
        };
        if !image_only && clipboard.get_text().is_ok_and(|text| !text.is_empty()) {
            return false;
        }
        let Ok(image) = clipboard.get_image() else {
            if image_only {
                self.status("The clipboard holds no image.");
            }
            return image_only;
        };
        self.attach_clipboard_image(image);
        true
    }

    fn attach_clipboard_image(&mut self, img: arboard::ImageData) {
        let mut png = Vec::new();
        let encoder = image::codecs::png::PngEncoder::new(&mut png);
        let result = image::ImageEncoder::write_image(
            encoder,
            &img.bytes,
            img.width as u32,
            img.height as u32,
            image::ExtendedColorType::Rgba8,
        )
        .map_err(|e| format!("Could not encode clipboard image: {e}"))
        .and_then(|()| sc_core::attachments::encode_png_attachment("clipboard.png", &png));
        match result {
            Ok(att) => {
                self.add_pending_image(att);
                self.status("Image attached from clipboard.");
            }
            Err(e) => self.status(e),
        }
    }

    pub fn apply_voice_event(&mut self, voice_gen: u64, event: crate::voice::VoiceEvent) {
        if voice_gen != self.voice_gen {
            return;
        }
        match event {
            crate::voice::VoiceEvent::Status(msg) => {
                self.status(msg);
            }
            crate::voice::VoiceEvent::Partial(live) => {
                let next = crate::voice::join_voice_text(&self.voice_prefix, &live);
                self.window.invoke_set_input_text(next.into());
            }
            crate::voice::VoiceEvent::Error(msg) => {
                self.status(msg);
            }
            crate::voice::VoiceEvent::Stopped(final_text) => {
                self.voice_rec = None;
                self.voice_finishing = false;
                self.window.set_voice_recording(false);
                if !final_text.trim().is_empty() {
                    let next = crate::voice::join_voice_text(&self.voice_prefix, &final_text);
                    self.window.invoke_set_input_text(next.into());
                    self.status("Voice input stopped. Edit or send when ready.");
                }
                self.show_continue();
            }
        }
    }

    /// Saves and applies the voice input language.
    pub fn set_voice_language(&mut self, language: VoiceLanguage) {
        let mut c = self.config.clone();
        c.voice_language = language;
        match sc_core::config::save(&c) {
            Ok(()) => {
                self.config = c;
                crate::voice::set_language(language);
            }
            Err(e) => self.status(format!("Could not save the voice language: {e:#}")),
        }
    }

    pub fn toggle_voice(&mut self) {
        if let Some(rec) = self.voice_rec.take() {
            let voice_gen = self.voice_gen;
            self.window.set_voice_recording(false);
            self.status("Finishing transcription…");
            self.voice_finishing = true;
            self.show_continue();
            rec.request_stop();
            std::thread::spawn(move || {
                rec.join();
                post(move |a| {
                    if a.voice_gen == voice_gen {
                        a.voice_finishing = false;
                        a.window.set_voice_recording(false);
                        a.show_continue();
                    }
                });
            });
            return;
        }
        self.voice_prefix = self.window.invoke_input_text().to_string();
        self.voice_gen = self.voice_gen.wrapping_add(1);
        self.voice_finishing = false;
        let voice_gen = self.voice_gen;
        self.window.set_voice_recording(true);
        self.status("Starting live voice input…");
        let rec = crate::voice::start_streaming(move |event| {
            post(move |a| a.apply_voice_event(voice_gen, event));
        });
        self.voice_rec = Some(rec);
    }

    pub fn send(&mut self, text: &str) {
        let text = text.trim().to_string();
        if text.is_empty() && self.pending_images.is_empty() {
            return;
        }
        if self.pending_images.is_empty()
            && let Some(cmd) = crate::commands::parse(&text)
            && crate::commands::is_known(&cmd.name)
        {
            self.command(cmd);
            return;
        }
        if self.current.is_none() {
            self.new_standalone_chat();
        }
        let Some(id) = self.current else { return };
        let attachments = std::mem::take(&mut self.pending_images);
        self.pending_thumbs.clear();
        self.sync_pending_images();
        if attachments.is_empty() {
            self.send_text(id, text);
        } else {
            self.send_text_with_attachments(id, text, attachments);
        }
    }
    /// Vad som avgör om Send får bli Continue. Fältet, bilderna och mikrofonen ser UI:t själv.
    pub(crate) fn continue_state(&self, id: Uuid) -> ContinueState {
        let session = self.session(id);
        let transcript = self.transcripts.get(&id);
        ContinueState {
            // Efter /compact finns bara sammanfattningen att fortsätta från.
            has_history: transcript.is_some_and(|t| {
                t.items.iter().any(|i| {
                    matches!(i.msg.role, Role::User | Role::Assistant)
                        || i.msg.title == chat::SUMMARY_TITLE
                })
            }),
            working: self.runs.contains_key(&id)
                || self.restart.contains_key(&id)
                || self.waiting_helper_count(id) > 0
                || session.is_none_or(|s| s.status == RunStatus::Running),
            awaiting_answer: transcript.is_some_and(|t| t.approvals.card().is_some())
                || self.flows.contains_key(&id)
                || self.plan_done.contains(&id),
            blocked: self.voice_finishing
                || self.read_only_helpers.contains(&id)
                || session.is_some_and(|s| match &s.target {
                    Target::Local => false,
                    // En VM som inte går att nå just nu. En som inte provats ansluts vid sändning.
                    Target::Remote { name } => {
                        self.config
                            .target(name)
                            .is_none_or(|t| t.token.is_none() && self.config.token.is_none())
                            || self.remote.is_unreachable(name)
                    }
                }),
        }
    }

    pub(crate) fn show_continue(&self) {
        let offer = self
            .current
            .is_some_and(|id| self.continue_state(id).offers_continue());
        self.window.set_can_continue(offer);
    }

    /// Continue-knappen: en kort uppmaning, skickad den vanliga vägen.
    pub fn continue_chat(&mut self) {
        let offered = self
            .current
            .is_some_and(|id| self.continue_state(id).offers_continue());
        if offered && self.pending_images.is_empty() && self.window.invoke_input_text().is_empty() {
            self.send(CONTINUE_PROMPT);
        }
    }

    pub(crate) fn send_text(&mut self, id: Uuid, text: String) {
        if self.runs.contains_key(&id) {
            self.queue(id, text);
            if self.current == Some(id) {
                self.window.invoke_scroll_to_bottom();
            }
            return;
        }
        self.start_turn(id, &text, &text);
    }

    pub(crate) fn send_text_with_attachments(
        &mut self,
        id: Uuid,
        text: String,
        attachments: Vec<sc_core::protocol::ImageAttachment>,
    ) {
        let names = attachments
            .iter()
            .map(|a| a.name.as_str())
            .collect::<Vec<_>>()
            .join(", ");
        let shown = if text.is_empty() {
            format!("[Image: {names}]")
        } else {
            format!("[Image: {names}]\n\n{text}")
        };
        let prompt = if text.is_empty() {
            "Please inspect the attached image(s).".to_string()
        } else {
            text
        };
        if self.runs.contains_key(&id) {
            self.enqueue_from_with_attachments(
                id,
                prompt,
                sc_core::queue::Source::User,
                false,
                attachments,
            );
            if self.current == Some(id) {
                self.window.invoke_scroll_to_bottom();
            }
            return;
        }
        self.start_turn_from_with_attachments(id, &prompt, &shown, false, true, attachments);
    }

    /// Startar en tur. `shown` visas i chatten, `text` skickas (oftast samma).
    pub(crate) fn start_turn(&mut self, id: Uuid, text: &str, shown: &str) {
        self.start_turn_from(id, text, shown, false, true);
    }

    /// `phone`: turen kommer från telefonen och får inte ärva *Always allow* utan lov.
    /// `from_user`: bara användarens egna meddelanden (app eller telefon) avbokar väckningar.
    pub(crate) fn start_turn_from(
        &mut self,
        id: Uuid,
        text: &str,
        shown: &str,
        phone: bool,
        from_user: bool,
    ) {
        self.start_turn_from_with_attachments(id, text, shown, phone, from_user, Vec::new());
    }

    /// En tur med en känd avsändare: en annan chat eller ett köat meddelande. Bara
    /// användarens egna avbokar väckningar.
    pub(crate) fn start_turn_as(&mut self, id: Uuid, text: &str, phone: bool, sender: Sender) {
        let from_user = sender.is_user();
        self.start_turn_sent_by(id, text, text, phone, from_user, Vec::new(), sender);
    }

    pub(crate) fn start_turn_from_with_attachments(
        &mut self,
        id: Uuid,
        text: &str,
        shown: &str,
        phone: bool,
        from_user: bool,
        attachments: Vec<sc_core::protocol::ImageAttachment>,
    ) {
        self.start_turn_sent_by(id, text, shown, phone, from_user, attachments, Sender::User);
    }

    #[allow(clippy::too_many_arguments)]
    fn start_turn_sent_by(
        &mut self,
        id: Uuid,
        text: &str,
        shown: &str,
        phone: bool,
        from_user: bool,
        attachments: Vec<sc_core::protocol::ImageAttachment>,
        sender: Sender,
    ) {
        let Some(session) = self.session(id).cloned() else {
            return;
        };
        if self.read_only_helpers.contains(&id) {
            self.status(helpers::OLD_AGENT_SERVICE);
            return;
        }
        let helper = session.parent.is_some();
        if session.target == Target::Local && !helper && from_user {
            self.user_intervened_local(id);
            let _ = self.store.set_last_turn_from_phone(id, phone);
        } else if session.target == Target::Local && !helper {
            // En ny tur avslutar kvotstoppet, men väckningen är användarens att avboka.
            let _ = self.store.clear_quota_state(id);
        }
        if !phone && let Err(e) = self.store.adopt_session(id) {
            self.status(e.to_string());
            return;
        }
        self.flows.remove(&id);
        self.plan_done.remove(&id);
        // Ny ledare, /clear eller /compact: skicka historiken (och sammanfattningen) som text.
        let prompt = if session.conversation_id.is_none() {
            chat::with_history(&self.transcript(id).items, text, 12_000)
        } else {
            text.to_string()
        };
        let seq = if matches!(session.target, Target::Remote { .. }) {
            crate::remote::stored_seq(&self.store, id)
                .ok()
                .and_then(|n| n.checked_add(1))
        } else {
            None
        };
        self.transcript(id).quota_hit = false;
        let clear = self.transcript(id).approvals.card().is_some();
        let m = self.transcript(id).prompt_from(seq, shown, sender.clone());
        let msg_id = m.id;
        if clear {
            self.save_card(id);
        }
        self.persist(&[m]);
        let title = if session.title == "New chat" && session.created_by.is_none() {
            title_from(shown)
        } else {
            session.title.clone()
        };
        let Some(session) = self.update_session(id, |s| {
            s.title = title;
            s.status = RunStatus::Running;
            s.archived = false;
        }) else {
            return;
        };
        let workflow = session
            .workflow
            .as_deref()
            .and_then(|w| self.workflow_for(&session, w));
        let mut spec = crate::relay::turn(
            &session,
            prompt,
            crate::workflow::instructions(workflow.as_ref()),
        );
        if helper {
            spec.delegation = false;
            spec.instructions = None;
        }
        if !attachments.is_empty() {
            let saved_paths = sc_core::attachments::save_attachments(id, &attachments);
            match saved_paths {
                Ok(paths) => {
                    let path_strings: Vec<String> =
                        paths.iter().map(|p| p.display().to_string()).collect();
                    if let Ok(json) = serde_json::to_string(&path_strings) {
                        let _ = self.store.set_meta(&format!("msg_images:{msg_id}"), &json);
                    }
                    for p in &paths {
                        if let Some(img) = ui::thumbnail_from_path(p, 192) {
                            self.thumb_cache.insert(p.clone(), img);
                        }
                    }
                    if session.target == Target::Local {
                        spec.images = path_strings;
                    } else {
                        spec.attachments = attachments;
                    }
                }
                Err(e) => {
                    if session.target == Target::Local {
                        self.status(e);
                        return;
                    }
                    spec.attachments = attachments;
                }
            }
        }
        // Auto kör verktyg utan att fråga, så den räknas som *Always allow*.
        if phone && !self.config.allow_phone_approvals && spec.mode == RunMode::Auto {
            spec.mode = RunMode::Manual;
        }
        let mode = spec.mode;
        // En återupptagen konversation kan ha kvar en tidigare vald modell.
        let fresh = spec.resume.is_none();
        let learns = (
            fresh && spec.model.is_none(),
            fresh && spec.effort.is_none(),
        );
        if session.target == Target::Local {
            crate::remote::publish(
                self,
                id,
                &RunOutput::Event(AgentEvent::User {
                    sender: Some(sender),
                    during_work: false,
                    text: shown.into(),
                }),
            );
        }
        self.status("");
        self.presence.remove(&id);
        if helper {
            self.user_turns.insert(id);
            if session.target == Target::Local {
                match sc_mcp::host::HelperTurn::follow_up(&self.store, id) {
                    Ok(Some(turn)) => {
                        self.helper_turns.insert(id, turn);
                        self.sync_task_counts();
                    }
                    Ok(None) => {}
                    Err(e) => self.status(e.to_string()),
                }
            }
        }
        let started = self.start_spec_with_lease(&session.target, spec, phone);
        match started {
            Ok((ctl, bridge_lease)) => {
                self.runs.insert(
                    id,
                    Running {
                        ctl,
                        yolo: session.yolo,
                        mode,
                        learns,
                        auto_resume: false,
                        quota_gen: None,
                        _bridge_lease: bridge_lease,
                    },
                );
                self.paused_queues.remove(&id);
                self.hand_over(id);
            }
            Err(e) => {
                let event = AgentEvent::Error {
                    quota: false,
                    message: e,
                };
                crate::remote::publish(self, id, &RunOutput::Event(event.clone()));
                crate::remote::publish(self, id, &RunOutput::Exit(RunStatus::Error));
                self.record_helper(id, &RunOutput::Event(event.clone()));
                self.record_helper(id, &RunOutput::Exit(RunStatus::Error));
                self.user_turns.remove(&id);
                self.sync_task_counts();
                let msgs = self.transcript(id).apply(&event);
                self.persist(&msgs);
                self.update_session(id, |s| s.status = RunStatus::Error);
            }
        }
        self.show_chat();
        self.refresh_sidebar();
    }

    /// Startar en körning lokalt eller på VM:en.
    pub(crate) fn start_spec(
        &mut self,
        target: &Target,
        spec: RunSpec,
        phone: bool,
    ) -> Result<RunCtl, String> {
        debug_assert!(
            !spec.delegation,
            "start_spec drops local BridgeLease; use start_turn for delegation"
        );
        self.start_spec_with_lease(target, spec, phone)
            .map(|(ctl, _lease)| ctl)
    }

    fn start_spec_with_lease(
        &mut self,
        target: &Target,
        spec: RunSpec,
        phone: bool,
    ) -> Result<(RunCtl, Option<crate::chat_link::BridgeLease>), String> {
        match target {
            Target::Local => self.start_local(spec, phone),
            Target::Remote { name } => {
                let name = name.clone();
                crate::remote::start(self, &name, spec).map(|r| (RunCtl::Remote(r), None))
            }
        }
    }

    pub(crate) fn bridge_turn(&self, id: Uuid, token: &str) -> Result<(RunMode, bool), String> {
        let run = self.runs.get(&id).ok_or("The caller turn has ended.")?;
        let lease = run
            ._bridge_lease
            .as_ref()
            .filter(|l| l.token() == token)
            .ok_or("The caller turn has ended.")?;
        Ok((
            run.mode,
            lease.phone || self.store.last_turn_from_phone(id).unwrap_or(true),
        ))
    }

    fn start_local(
        &mut self,
        spec: RunSpec,
        phone: bool,
    ) -> Result<(RunCtl, Option<crate::chat_link::BridgeLease>), String> {
        // En hjälpagent ärver förtroendet för mappen som uppgiften gavs i.
        let trusted = self.store.folder_trusted(&spec.workdir)
            || (self.parent_of(spec.session_id).is_some()
                && matches!(self.store.task(spec.session_id), Ok(Some(t))
                    if self.store.folder_trusted(&t.workdir)));
        let mut bridge_lease = None;
        let mcp = if spec.delegation {
            let lease = self
                .chat_bridge
                .as_ref()
                .map(|b| b.mint_lease(spec.session_id, spec.yolo, phone));
            let bridge = match (&self.chat_bridge, &lease) {
                (Some(b), Some(l)) => Some((b.addr(), l.token())),
                _ => None,
            };
            let server = crate::delegation::mcp_server(
                &spec,
                trusted,
                bridge,
                &self.config.disabled_providers,
            )
            .ok();
            if server.is_some() {
                bridge_lease = lease;
            }
            server
        } else {
            None
        };
        let id = spec.session_id;
        let permissions = sc_adapters::process::Permissions {
            allowed: if phone && !self.config.allow_phone_approvals {
                Vec::new()
            } else {
                self.store.allowed_tools(id)
            },
            trusted,
            ..Default::default()
        };
        let handle = sc_adapters::spawn_turn(permissions, &spec, mcp, move |out| {
            post(move |app| app.on_output(id, out))
        })?;
        Ok((RunCtl::Local(handle), bridge_lease))
    }

    /// VM:en som chatten kör på. `None` för lokala chattar.
    pub fn vm_of(&self, id: Uuid) -> Option<String> {
        match &self.session(id)?.target {
            Target::Remote { name } => Some(name.clone()),
            Target::Local => None,
        }
    }

    /// Glömmer *Always allow* i en pågående lokal tur.
    pub(crate) fn reset_running_approvals(&self, id: Uuid) {
        if let Some(run) = self.runs.get(&id)
            && let RunCtl::Local(handle) = &run.ctl
        {
            handle.reset_allowed();
        }
    }

    fn save_card(&self, id: Uuid) {
        if let Some(t) = self.transcripts.get(&id)
            && let Err(e) = self.store.save_approval_card(id, &t.approvals)
        {
            self.status(e.to_string());
        }
    }

    pub fn needs_approval(&self, id: Uuid) -> bool {
        self.transcripts
            .get(&id)
            .is_some_and(|t| !t.approvals.pending.is_empty())
    }
    pub fn answer_approval(&mut self, id: Uuid, answer: sc_core::ApprovalAnswer, by: &'static str) {
        if let Some(Target::Remote { name }) = self.session(id).map(|s| s.target.clone()) {
            let always = answer.always_for_chat;
            crate::remote::queue_request(
                self,
                &name,
                sc_core::protocol::ClientMsg::ApprovalAnswer {
                    session_id: id,
                    answer,
                },
            );
            if always {
                self.ask_chat_permissions(id);
            }
        } else if let Some(run) = self.runs.get(&id)
            && let RunCtl::Local(handle) = &run.ctl
        {
            handle.answer(answer, by);
        }
    }
    pub fn on_output(&mut self, id: Uuid, out: RunOutput) {
        self.output_at(id, None, out);
    }

    pub fn output_at(&mut self, id: Uuid, seq: Option<u64>, out: RunOutput) {
        if let RunOutput::Delivered(key) = out {
            self.delivered(id, key);
            return;
        }
        if self.wf.ai_run.as_ref().is_some_and(|r| r.id == id) {
            self.on_wf_ai_output(out);
            return;
        }
        let main = crate::side::side_id(id);
        if self.side_runs.contains_key(&main) && !self.runs.contains_key(&id) {
            self.on_side_output(main, out);
            return;
        }
        // Det sista från en körning i en chat som just tagits bort.
        if self.session(id).is_none() && self.store.session_deleted(id).unwrap_or(false) {
            return;
        }
        if seq.is_none() {
            if self.parent_of(id).is_some() && !self.record_helper(id, &out) {
                return;
            }
            crate::remote::publish(self, id, &out);
        }
        match out {
            RunOutput::Delivered(_) => {}
            RunOutput::Event(AgentEvent::Started { conversation_id }) => {
                if !conversation_id.is_empty() {
                    self.update_session(id, |s| s.conversation_id = Some(conversation_id));
                }
            }
            RunOutput::Event(AgentEvent::Context { used, window }) => {
                crate::usage::save_context(&self.store, id, used, window);
                if self.current == Some(id) {
                    self.show_footer();
                }
            }
            RunOutput::Event(AgentEvent::Limits { windows }) => {
                if seq.is_none() && !windows.is_empty() {
                    self.turn_limits.insert(id, windows.clone());
                }
                if let Some(s) = self.session(id) {
                    crate::usage::save_limits(
                        self,
                        s.leader,
                        &s.target,
                        s.account.as_deref(),
                        windows,
                    );
                }
                if self.current == Some(id) {
                    self.show_footer();
                }
            }
            RunOutput::Event(AgentEvent::Model { model, effort }) => {
                if seq.is_none() {
                    self.turn_models.insert(id, model.clone());
                }
                self.save_model(id, &model, effort.as_deref());
            }
            RunOutput::Event(e) => {
                if seq.is_none()
                    && matches!(e, AgentEvent::Error { quota: true, .. })
                    && let Some(run) = self.runs.get_mut(&id)
                {
                    let epoch = self.wakeup_gen.get(&id).copied().unwrap_or(0);
                    run.quota_gen.get_or_insert(epoch);
                }
                if let AgentEvent::ApprovalRequested { request } = &e
                    && !self.remote.replayed(id, seq)
                    && self.may_notify(id)
                {
                    if seq.is_none() && self.session(id).is_some_and(|s| s.target == Target::Local)
                    {
                        let kind = if request.is_plan() {
                            sc_core::protocol::PushKind::Plan
                        } else {
                            sc_core::protocol::PushKind::Approval
                        };
                        crate::remote::push_computer(self, id, kind, Some(request.id.clone()));
                    }
                    crate::desktop::notify_approval(self, id, request);
                }
                if let AgentEvent::ApprovalResolved { request, .. } = &e
                    && seq.is_none()
                    && self.session(id).is_some_and(|s| s.target == Target::Local)
                {
                    crate::remote::push_computer_resolved(self, id, Some(request.id.clone()));
                }
                if let AgentEvent::ApprovalResolved {
                    answer, request, ..
                } = &e
                    && answer.allow
                    && request.is_plan()
                {
                    self.leave_plan_mode(id);
                }
                // En nollställning kan ha kommit medan händelsen var på väg hit.
                let reset = matches!(&e, AgentEvent::ApprovalResolved { request, .. }
                    if self.runs.get(&id).is_some_and(|r| matches!(&r.ctl,
                        RunCtl::Local(h) if !h.allows(&request.tool))));
                if seq.is_none()
                    && !reset
                    && let Err(e) = self.store.remember_approval(&e)
                {
                    self.status(e.to_string());
                }
                if let AgentEvent::ApprovalResolved { answer, .. } = &e {
                    if seq.is_none() {
                        if self.current == Some(id) {
                            self.refresh_permissions();
                        }
                    } else if answer.always_for_chat {
                        self.ask_chat_permissions(id);
                    }
                }
                if let AgentEvent::Usage {
                    input_tokens,
                    output_tokens,
                    cost_usd,
                } = &e
                    && let Some(s) = self.session(id)
                {
                    let _ = self.store.add_usage(
                        id,
                        s.leader,
                        s.model.as_deref().unwrap_or_default(),
                        *input_tokens,
                        *output_tokens,
                        *cost_usd,
                    );
                }
                let msgs = self.transcript(id).apply_at(seq, &e);
                if let AgentEvent::Image { image, .. } = &e
                    && let Some(msg) = msgs.last()
                    && let Ok(paths) =
                        sc_core::attachments::save_attachments(id, std::slice::from_ref(image))
                    && !paths.is_empty()
                {
                    let path_strings: Vec<String> =
                        paths.iter().map(|p| p.display().to_string()).collect();
                    if let Ok(json) = serde_json::to_string(&path_strings) {
                        let _ = self
                            .store
                            .set_meta(&format!("msg_images:{}", msg.id), &json);
                    }
                }
                if seq.is_none()
                    && let AgentEvent::Text { text } = &e
                    && let Some(session) = self.session(id).filter(|s| s.target == Target::Local)
                {
                    let workdir = std::path::PathBuf::from(&session.workdir);
                    let found = sc_core::attachments::extract_markdown_image_paths(text, &workdir);
                    for (alt, path) in found {
                        if let Ok(image) = sc_core::attachments::read_image_file(&path) {
                            let img_event = AgentEvent::Image {
                                caption: alt,
                                image: image.clone(),
                            };
                            crate::remote::publish(self, id, &RunOutput::Event(img_event.clone()));
                            let img_msgs = self.transcript(id).apply_at(None, &img_event);
                            if let Some(im) = img_msgs.last() {
                                let path_strings = vec![path.display().to_string()];
                                if let Ok(json) = serde_json::to_string(&path_strings) {
                                    let _ = self
                                        .store
                                        .set_meta(&format!("msg_images:{}", im.id), &json);
                                }
                            }
                            self.persist(&img_msgs);
                        }
                    }
                }
                if matches!(
                    e,
                    AgentEvent::ApprovalResolved { .. }
                        | AgentEvent::ApprovalRequested { .. }
                        | AgentEvent::User {
                            during_work: false,
                            ..
                        }
                ) {
                    self.save_card(id);
                }
                self.persist(&msgs);
                if matches!(e, AgentEvent::ApprovalRequested { .. }) {
                    crate::chat_link::notify_approval_requested(self, id);
                }
            }
            RunOutput::Exit(status) => {
                let msgs = self.transcript(id).finish_at(seq, status);
                self.persist(&msgs);
                let local_leader = seq.is_none()
                    && self
                        .session(id)
                        .is_some_and(|s| s.target == Target::Local && s.parent.is_none());
                if seq.is_none() && self.session(id).is_some_and(|s| s.target == Target::Local) {
                    crate::remote::push_computer_resolved(self, id, None);
                }
                if local_leader && status == RunStatus::Cancelled && !self.restart.contains_key(&id)
                {
                    self.end_helpers(id);
                }
                self.sync_task_counts();
                // Före `after_run`, där ett köat meddelande kan starta nästa tur.
                let notify = self.may_notify(id);
                let helper_parent = self.parent_of(id);
                self.user_turns.remove(&id);
                self.note_plan_done(id, status);
                let removed = self.runs.remove(&id);
                let auto_resume = removed.as_ref().is_some_and(|r| r.auto_resume);
                let quota_gen = removed.and_then(|r| r.quota_gen);
                let turn_limits = self.turn_limits.remove(&id).unwrap_or_default();
                let turn_model = self.turn_models.remove(&id);
                self.unsend(id);
                self.update_session(id, |s| s.status = status);
                crate::chat_link::notify_turn_done(self, id, status);
                if local_leader {
                    if self.transcript(id).quota_hit && status != RunStatus::Cancelled {
                        let epoch = quota_gen.unwrap_or_else(|| self.wakeup_gen_of(id));
                        if self.wakeup_gen_of(id) == epoch {
                            self.handle_local_quota_exit(
                                id,
                                epoch,
                                turn_limits,
                                turn_model,
                                auto_resume,
                            );
                        }
                    } else if !self.transcript(id).quota_hit && status == RunStatus::Done {
                        let _ = self.store.set_auto_quota_streak(id, 0);
                    }
                }
                self.refresh_sidebar();
                if self.current == Some(id) {
                    self.refresh_note_counts();
                }
                if !self.remote.replayed(id, seq) {
                    crate::remote::sync_project_notes(self, None);
                }
                self.after_run(id, status);
                // Tar kön vid, här eller på VM:en (`seq`), är arbetet inte klart än.
                let vm_continues = seq.is_some()
                    && !self.transcript(id).quota_hit
                    && self.queued.get(&id).is_some_and(|q| !q.is_empty());
                let waiting_helpers =
                    status == RunStatus::Done && self.suppresses_done_notice(id, local_leader);
                if notify
                    && !self.runs.contains_key(&id)
                    && !vm_continues
                    && !waiting_helpers
                    && !self.remote.replayed(id, seq)
                {
                    if seq.is_none()
                        && self.session(id).is_some_and(|s| s.target == Target::Local)
                        && matches!(status, RunStatus::Done | RunStatus::Error)
                    {
                        let stuck = !self.transcript(id).quota_hit
                            && self.queued.get(&id).is_some_and(|q| !q.is_empty());
                        let kind = if stuck || status == RunStatus::Error {
                            sc_core::protocol::PushKind::Failed
                        } else if self.plan_ready(id) {
                            sc_core::protocol::PushKind::Plan
                        } else {
                            sc_core::protocol::PushKind::Done
                        };
                        crate::remote::push_computer(self, id, kind, None);
                    }
                    crate::desktop::notify_run(self, id, status);
                }
                self.ask_chat_permissions(id);
                if self.current == Some(id) {
                    self.refresh_permissions();
                    self.refresh_git();
                } else if let Some(parent) = helper_parent
                    && self.current == Some(parent)
                {
                    self.show_chat();
                }
                crate::sync::start_with(self, true);
            }
        }
        if self.current == Some(id) {
            self.show_chat();
        }
    }

    /// Planen godkändes: chatten och den pågående turen är inte längre i plan-läge.
    fn leave_plan_mode(&mut self, id: Uuid) {
        if let Some(run) = self.runs.get_mut(&id)
            && run.mode == RunMode::Plan
        {
            run.mode = RunMode::Manual;
        }
        if self.session(id).is_some_and(|s| s.mode == RunMode::Plan) {
            self.update_session(id, |s| s.mode = RunMode::Manual);
        }
    }

    /// Sparar vad turen faktiskt kör på, och vad "Default" visade sig vara.
    fn save_model(&mut self, id: Uuid, model: &str, effort: Option<&str>) {
        if let Err(e) = self.store.set_used_model(id, model, effort) {
            self.status(e.to_string());
        }
        let Some((new_model, new_effort)) = self.runs.get(&id).map(|r| r.learns) else {
            return;
        };
        if (new_model || new_effort)
            && let Some(s) = self.session(id)
            && let Err(e) = self.store.set_default_model(
                &s.target,
                s.leader,
                new_model.then_some(model),
                effort.filter(|_| new_effort),
            )
        {
            self.status(e.to_string());
        }
    }

    /// Väntar chattens agent på att en plan godkänns med svaret `answer_id`?
    pub(crate) fn answers_plan(&self, id: Uuid, answer_id: &str) -> bool {
        self.runs
            .get(&id)
            .is_some_and(|r| matches!(&r.ctl, RunCtl::Local(h) if h.asks_plan(answer_id)))
    }

    /// Stoppar körningen, eller väntande hjälpagenter om ledaren är ledig.
    pub fn stop(&mut self) {
        if let Some(id) = self.current {
            self.stop_chat(id)
        }
    }
    pub(crate) fn stop_chat(&mut self, id: Uuid) {
        self.restart.remove(&id);
        if let Some(vm) = self.vm_of(id) {
            if let Some(run) = self.runs.get(&id) {
                run.ctl.cancel();
                self.status("Stopping...");
            } else if self.is_waiting_for_helpers(id) {
                crate::remote::queue_request(
                    self,
                    &vm,
                    sc_core::protocol::ClientMsg::Cancel {
                        session_id: id,
                        wakeup_only: false,
                    },
                );
                self.status("Stopping...");
            }
            return;
        }
        self.cancel_local_wakeup(id);
        let mut stopping = false;
        if let Some(run) = self.runs.get(&id) {
            run.ctl.cancel();
            stopping = true;
        }
        if self.parent_of(id).is_none() && self.end_helpers(id) {
            stopping = true;
            self.sync_task_counts();
            self.refresh_sidebar();
            if self.current == Some(id) {
                self.show_chat();
            }
            crate::remote::refresh_relay(self);
        }
        if stopping {
            self.status("Stopping...");
        }
    }

    /// Stoppar det som körs på den här datorn innan appen avslutas. Körningar och köer på
    /// VM:ar fortsätter i daemonen.
    pub fn stop_all(&mut self) {
        self.restart.clear();
        self.controls.stop_all();
        let ai = self.wf.ai_run.take();
        for ctl in self
            .runs
            .values()
            .map(|r| &r.ctl)
            .chain(self.side_runs.values().map(|r| &r.ctl))
            .chain(ai.iter().map(|r| &r.ctl))
        {
            if let RunCtl::Local(handle) = ctl {
                handle.cancel();
            }
        }
    }

    // ---- Inställningar ----

    fn show_shortcut(&self) {
        let shortcut = self
            .config
            .hotkey
            .as_deref()
            .unwrap_or(crate::desktop::DEFAULT);
        self.window.set_hotkey(shortcut.into());
        self.window.set_shortcut_keys(crate::settings::model(
            shortcut.split('+').take(5).map(str::to_owned),
        ));
    }

    pub fn open_settings(&mut self) {
        let c = &self.config;
        let w = &self.window;
        w.set_phone_yolo(c.allow_phone_yolo);
        w.set_phone_approvals(c.allow_phone_approvals);
        w.set_phone_workflows(c.allow_phone_workflows);
        w.set_phone_rules(c.allow_phone_rules);
        w.set_update_automatically(c.update_automatically);
        w.set_notify_enabled(!c.disable_notifications);
        w.set_notify_approval(!c.disable_approval_notifications);
        w.set_notify_plan(!c.disable_plan_notifications);
        w.set_notify_run(!c.disable_run_notifications);
        w.set_computer_relay(!c.disable_computer_relay);
        w.set_server_url(c.server_url.clone().unwrap_or_default().into());
        w.set_token(c.token.clone().unwrap_or_default().into());
        self.show_shortcut();
        let enabled = c.enabled_providers();
        let def = default_leader(c);
        w.set_default_leader_index(enabled.iter().position(|p| *p == def).unwrap_or(0) as i32);
        w.set_theme_index(theme_index(c));
        w.invoke_set_theme(theme_index(c));
        w.set_voice_language_index(voice_language_index(c.voice_language));
        w.set_settings_tab(0);
        crate::settings::refresh(self);
        self.window.set_settings_message("".into());
        self.window.set_settings_open(true);
        self.measure_build_cache();
        crate::agents::settings_opened(self);
        self.refresh_provider_lists();
    }

    /// Shows the theme picked in Settings; Save keeps it.
    pub fn theme_changed(&mut self, index: i32) {
        self.window.invoke_set_theme(index);
    }

    /// Settings was closed: whatever was only previewed goes back to the saved choice.
    pub fn settings_closed(&mut self) {
        self.window.invoke_set_theme(theme_index(&self.config));
    }

    /// Updates Settings → Voice for the language picked there.
    pub fn poll_voice(&mut self) {
        let selected = voice_language(self.window.get_voice_language_index());
        let view = crate::voice::model_view(
            crate::voice::model_state(selected),
            selected,
            self.config.voice_language,
        );
        let w = &self.window;
        w.set_voice_size(view.size.into());
        w.set_voice_state(view.state.into());
        w.set_voice_note(view.note.into());
        w.set_voice_progress(view.progress);
        w.set_voice_failed(view.failed);
        w.set_voice_can_retry(view.can_retry);
    }

    pub fn retry_voice_download(&mut self) {
        crate::voice::retry_model_download();
        self.poll_voice();
    }

    pub fn save_settings(&mut self) {
        let w = &self.window;
        let mut c = self.config.clone();
        c.allow_phone_yolo = w.get_phone_yolo();
        c.allow_phone_approvals = w.get_phone_approvals();
        c.allow_phone_workflows = w.get_phone_workflows();
        c.allow_phone_rules = w.get_phone_rules();
        c.update_automatically = w.get_update_automatically();
        c.disable_notifications = !w.get_notify_enabled();
        c.disable_approval_notifications = !w.get_notify_approval();
        c.disable_plan_notifications = !w.get_notify_plan();
        c.disable_run_notifications = !w.get_notify_run();
        c.disable_computer_relay = !w.get_computer_relay();
        c.server_url = Some(w.get_server_url().trim().to_string()).filter(|s| !s.is_empty());
        c.token = Some(w.get_token().trim().to_string()).filter(|s| !s.is_empty());
        c.hotkey = Some(w.get_hotkey().trim().to_string()).filter(|s| !s.is_empty());
        c.theme = match w.get_theme_index() {
            1 => Some("light".into()),
            2 => Some("dark".into()),
            _ => None,
        };
        let language = voice_language(w.get_voice_language_index());
        let enabled = c.enabled_providers();
        let def_idx = w.get_default_leader_index().max(0) as usize;
        c.default_leader = Some(
            enabled
                .get(def_idx)
                .copied()
                .unwrap_or(enabled[0])
                .id()
                .into(),
        );
        match sc_core::config::save(&c) {
            Ok(()) => {
                let start_update = c.update_automatically
                    && !self.config.update_automatically
                    && self.window.get_update_state() == "available";
                self.config = c;
                if start_update {
                    crate::update::download(self);
                }
                crate::remote::refresh_relay(self);
                self.refresh_targets();
                let path = sc_core::config::path()
                    .map(|p| p.display().to_string())
                    .unwrap_or_default();
                self.window
                    .set_settings_message(format!("Saved to {path}").into());
                self.show_shortcut();
                crate::desktop::apply_hotkey(self);
                if language != self.config.voice_language {
                    self.set_voice_language(language);
                }
            }
            Err(e) => w.set_settings_message(format!("Could not save: {e}").into()),
        }
    }

    pub fn refresh_cli(&mut self) {
        crate::agents::refresh(self, None)
    }
    pub fn sync_now(&mut self) {
        crate::sync::start(self);
    }

    /// Polls helper counts, local wake-ups, helper reports, and relayed computer tasks.
    pub fn poll_tasks(&mut self) {
        self.poll_helpers();
        self.poll_wakeups();
        self.poll_helper_reports();
        crate::remote::poll_helpers(self);
    }

    pub fn store_reloaded(&mut self) {
        let current = self.current;
        self.transcripts.retain(|id, _| self.runs.contains_key(id));
        self.reload();
        if let Some(id) = current {
            // Nya meddelanden från en annan dator: läs om transkriptet om inget körs.
            if !self.runs.contains_key(&id) && self.session(id).is_some() {
                self.select_chat(id);
            }
        }
    }

    pub fn has_run(&self, id: Uuid) -> bool {
        self.runs.contains_key(&id)
            || self.side_runs.contains_key(&crate::side::side_id(id))
            || self.wf.ai_run.as_ref().is_some_and(|r| r.id == id)
    }

    /// Kör chatten med Full access just nu, oavsett vad som gäller nästa tur?
    pub fn runs_with_full_access(&self, id: Uuid) -> bool {
        self.runs.get(&id).is_some_and(|r| r.yolo)
    }

    /// Chatten som en sidoagents körning `id` hör till.
    pub fn helper_run_owner(&self, id: Uuid) -> Option<Uuid> {
        let side = crate::side::side_id(id);
        self.side_runs.contains_key(&side).then_some(side)
    }

    pub fn attach_remote(&mut self, id: Uuid, run: crate::remote::RemoteRun) {
        self.plan_done.remove(&id);
        let mode = self.session(id).map_or(RunMode::Manual, |s| s.mode);
        self.update_session(id, |s| s.status = RunStatus::Running);
        self.runs.insert(
            id,
            Running {
                ctl: RunCtl::Remote(run),
                yolo: false,
                mode,
                learns: (false, false),
                auto_resume: false,
                quota_gen: None,
                _bridge_lease: None,
            },
        );
        if self.current == Some(id) {
            self.show_chat();
        }
    }

    /// Markerar att appen avslutas och stoppar händelseslingan direkt.
    pub fn quit_now(&mut self) {
        if let Some(id) = self.current.filter(|&id| self.unused_new_chat(id)) {
            self.current = None;
            self.delete_chat(id);
        }
        self.exit_event_loop();
    }

    pub(crate) fn exit_event_loop(&mut self) {
        self.quitting = true;
        let _ = slint::quit_event_loop();
    }

    /// Kör någon agent på den här datorn (som dör om appen startas om)?
    pub fn has_local_runs(&self) -> bool {
        self.runs
            .values()
            .map(|r| &r.ctl)
            .chain(self.side_runs.values().map(|r| &r.ctl))
            .chain(self.wf.ai_run.iter().map(|r| &r.ctl))
            .any(|c| matches!(c, RunCtl::Local(_)))
    }

    /// Kör någon chat på VM:en `name`?
    pub fn has_runs_on(&self, name: &str) -> bool {
        self.runs.keys().any(|id| {
            self.session(*id)
                .is_some_and(|s| s.target == Target::Remote { name: name.into() })
        })
    }

    pub fn sessions(&self) -> &[Session] {
        &self.sessions
    }

    /// Även hjälpagenternas, för sådant som gäller alla körningar.
    pub(crate) fn sessions_and_helpers(&self) -> impl Iterator<Item = &Session> {
        self.sessions.iter().chain(self.helper_sessions.values())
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

pub use sc_core::chat_link::title_from;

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
