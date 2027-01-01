//! Daemon-protokollet (WebSocket, JSON, en meddelanderad per ram). Se SPEC avsnitt 9.

use crate::rules::{RuleOp, RuleReply};
use crate::{AgentEvent, LimitWindow, Provider, RunMode, RunStatus, Task};
use serde::{Deserialize, Serialize};
use uuid::Uuid;

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct ComputerCapabilities {
    pub projects: Vec<ComputerProject>,
    pub providers: Vec<ComputerProvider>,
    pub workflows: Vec<ComputerWorkflow>,
    pub allow_yolo: bool,
    /// May the phone approve tools? Older desktops do not send this and accept.
    pub allow_approvals: bool,
    /// May the phone create, edit, and delete global workflows on this computer?
    pub allow_workflows: bool,
    /// Does it understand `ComputerRules`? Older desktops and daemons drop the field.
    pub rules: bool,
    /// May the phone create, edit, and delete agent rule files on this computer?
    pub allow_rules: bool,
    /// Does it understand `ComputerDelete`? Older desktops ignore it silently.
    pub can_delete: bool,
    /// `ComputerSettings`, lägen i nya chattar och vilken modell en chat kör på.
    pub can_configure: bool,
    /// May remote chats send/read messages to/from chats on this computer?
    #[serde(default)]
    pub allow_chat_link: bool,
}
impl Default for ComputerCapabilities {
    fn default() -> Self {
        Self {
            projects: vec![],
            providers: vec![],
            workflows: vec![],
            allow_yolo: false,
            allow_approvals: true,
            allow_workflows: false,
            rules: false,
            allow_rules: false,
            can_delete: false,
            can_configure: false,
            allow_chat_link: false,
        }
    }
}
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct ComputerProject {
    pub project_id: Uuid,
    pub name: String,
    pub path: String,
    // Project workflows override global entries with the same id.
    #[serde(default)]
    pub workflows: Vec<ComputerWorkflow>,
    #[serde(default)]
    pub standalone: bool,
}
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct ComputerWorkflow {
    pub id: String,
    pub name: String,
}
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct ComputerProvider {
    pub provider: Provider,
    #[serde(default)]
    pub installed: bool,
    #[serde(default)]
    pub models: Vec<String>,
    /// Labels in the same order as `models`. Older desktops send only IDs.
    #[serde(default)]
    pub model_names: Vec<String>,
    /// Vad "Default" betydde senast på datorn.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub default_model: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub default_effort: Option<String>,
    /// Supported reasoning efforts per model ID (Antigravity).
    #[serde(default, skip_serializing_if = "std::collections::BTreeMap::is_empty")]
    pub model_efforts: crate::models::ModelEfforts,
}
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct NewComputerChat {
    pub project_id: Uuid,
    pub provider: Provider,
    pub model: Option<String>,
    pub workflow: Option<String>,
    pub effort: Option<String>,
    #[serde(default)]
    pub yolo: bool,
    #[serde(default)]
    pub mode: RunMode,
    pub text: String,
}

/// Resolved by the authenticated desktop before forwarding to a VM.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct VmChatCreation {
    pub workdir: String,
    pub chat: NewComputerChat,
    pub title: String,
    pub caller_id: Uuid,
    pub caller_title: String,
    pub caller_location: String,
    /// Agenten som ber om chatten, för avsändarnamnet. Saknas från äldre appar.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub caller_agent: Option<crate::Provider>,
    pub restrict_approvals: bool,
    pub wait_seconds: u64,
}

/// Ändringar i en chat på en dator. Bara det som ändras skickas; `""` betyder standard
/// (modell och nivå) eller inget workflow.
#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct ChatSettings {
    #[serde(skip_serializing_if = "Option::is_none")]
    pub model: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub effort: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub mode: Option<RunMode>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub workflow: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub yolo: Option<bool>,
    /// "Continue when usage resets". Får alltid ändras från telefonen.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub continue_on_reset: Option<bool>,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct ComputerInfo {
    #[serde(default)]
    pub capabilities: ComputerCapabilities,
    pub computer_id: Uuid,
    pub name: String,
    #[serde(default)]
    pub online: bool,
    #[serde(default)]
    pub last_seen: i64,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct HistoryItem {
    pub role: crate::Role,
    pub label: String,
    /// Vem som skrev ett `User`-inlägg. Saknas från äldre datorer.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub sender: Option<crate::Sender>,
    pub text: String,
    #[serde(default)]
    pub at: i64,
    #[serde(default)]
    pub streaming: bool,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub images: Vec<ImageAttachment>,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct ImageAttachment {
    pub name: String,
    pub mime: String,
    pub data_base64: String,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct RunSpec {
    pub session_id: Uuid,
    pub provider: Provider,
    pub model: Option<String>,
    pub workdir: String,
    pub prompt: String,
    pub resume: Option<String>,
    pub yolo: bool,
    /// Koppla på `simplecoding-mcp` så att ledaren kan delegera.
    pub delegation: bool,
    #[serde(default)]
    pub effort: Option<String>,
    /// Workflow och frågeformat. Se `RunRequest::instructions`.
    #[serde(default)]
    pub instructions: Option<String>,
    /// Sidoagenten: får ändra filer men inte köra kommandon.
    #[serde(default)]
    pub edits_only: bool,
    /// Intern körning utan chattpost eller användarmeddelande.
    #[serde(default)]
    pub hidden: bool,
    #[serde(default)]
    pub mode: RunMode,
    /// "Continue when usage resets" för chatten. `None` = behåll det daemonen har sparat.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub continue_on_reset: Option<bool>,
    /// Local image file paths already stored on the host running the CLI.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub images: Vec<String>,
    /// Base64 image attachments transferred over WebSocket and saved on the target host.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub attachments: Vec<ImageAttachment>,
    /// Optional isolated account slug (`sc_core::config::account_dir`).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub account: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct WorkflowSummary {
    pub id: String,
    pub name: String,
    #[serde(default)]
    pub builtin: bool,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "op", rename_all = "snake_case")]
pub enum WorkflowOp {
    List,
    Read {
        id: String,
    },
    Save {
        #[serde(default)]
        id: Option<String>,
        #[serde(default)]
        name: String,
        content: String,
    },
    Delete {
        id: String,
    },
}

/// Clients can request an action but cannot select the source or release.
#[derive(Debug, Clone, Copy, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum UpdateAction {
    Status,
    Install,
    Cancel,
    Automatic(bool),
}

#[derive(Debug, Clone, Copy, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct UpdateRequest {
    pub action: UpdateAction,
}

#[derive(Debug, Clone, Copy, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum UpdateState {
    Idle,
    Checking,
    Available,
    Waiting,
    Downloading,
    Restarting,
    Failed,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct UpdateStatus {
    pub running: String,
    pub latest: String,
    pub state: UpdateState,
    pub message: String,
    pub automatic: bool,
    pub supported: bool,
}
impl UpdateStatus {
    pub fn label(&self) -> String {
        if self.message.is_empty() {
            format!("VM service {}", self.running)
        } else {
            format!("VM service {} · {}", self.running, self.message)
        }
    }
    pub fn actionable(&self) -> bool {
        self.supported
            && matches!(
                self.state,
                UpdateState::Waiting | UpdateState::Available | UpdateState::Failed
            )
    }
    pub fn button(&self) -> String {
        match self.state {
            UpdateState::Waiting => "Cancel".into(),
            UpdateState::Available => format!("Update VM to {}", self.latest),
            UpdateState::Failed if self.supported => "Retry update".into(),
            UpdateState::Checking => "Checking…".into(),
            UpdateState::Downloading => "Downloading…".into(),
            UpdateState::Restarting => "Restarting…".into(),
            _ => "Up to date".into(),
        }
    }
}
pub const OLD_VM_UPDATE: &str =
    "Update once from the desktop app: Settings → Sync & VMs → Edit VM → Install or update on VM.";

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(tag = "type", rename_all = "snake_case")]
pub enum ClientMsg {
    VmUpdate(UpdateRequest),
    ApprovalAnswer {
        session_id: Uuid,
        answer: crate::ApprovalAnswer,
    },
    ComputerApprovalAnswer {
        computer_id: Uuid,
        session_id: Uuid,
        answer: crate::ApprovalAnswer,
    },
    QueueAdd {
        session_id: Uuid,
        text: String,
        #[serde(default)]
        source: crate::queue::Source,
        /// Klientens id. Samma id läggs bara till en gång, så att den kan skicka igen.
        #[serde(default, skip_serializing_if = "Option::is_none")]
        id: Option<Uuid>,
        #[serde(default, skip_serializing_if = "Vec::is_empty")]
        attachments: Vec<ImageAttachment>,
    },
    QueueRemove {
        session_id: Uuid,
        id: Uuid,
    },
    QueueSendNow {
        session_id: Uuid,
        id: Uuid,
    },
    ComputerQueueAdd {
        computer_id: Uuid,
        session_id: Uuid,
        text: String,
        #[serde(default)]
        source: crate::queue::Source,
        #[serde(default, skip_serializing_if = "Vec::is_empty")]
        attachments: Vec<ImageAttachment>,
    },
    ComputerQueueRemove {
        computer_id: Uuid,
        session_id: Uuid,
        id: Uuid,
    },
    ComputerQueueSendNow {
        computer_id: Uuid,
        session_id: Uuid,
        id: Uuid,
    },
    ComputerQueue {
        session_id: Uuid,
        #[serde(default)]
        items: Vec<crate::queue::QueuedMessage>,
    },
    ComputerNewChat {
        computer_id: Uuid,
        #[serde(flatten)]
        chat: NewComputerChat,
    },
    ComputerChatCreated {
        request_id: Uuid,
        session: SessionInfo,
    },
    RegisterComputer {
        #[serde(default)]
        capabilities: ComputerCapabilities,
        computer_id: Uuid,
        name: String,
    },
    UnregisterComputer,
    ListComputers,
    ComputerSessionsRequest {
        computer_id: Uuid,
    },
    ComputerError {
        request_id: Uuid,
        message: String,
    },

    ComputerSessions {
        #[serde(default)]
        sessions: Vec<SessionInfo>,
    },
    ComputerClose {
        computer_id: Uuid,
        session_id: Uuid,
    },
    ComputerOpen {
        computer_id: Uuid,
        session_id: Uuid,
    },
    ComputerSend {
        computer_id: Uuid,
        session_id: Uuid,
        text: String,
        #[serde(default, skip_serializing_if = "Vec::is_empty")]
        attachments: Vec<ImageAttachment>,
    },
    ComputerCancel {
        computer_id: Uuid,
        session_id: Uuid,
    },
    ComputerArchive {
        computer_id: Uuid,
        session_id: Uuid,
        archived: bool,
    },
    ComputerDelete {
        computer_id: Uuid,
        session_id: Uuid,
    },
    ComputerSettings {
        computer_id: Uuid,
        session_id: Uuid,
        settings: ChatSettings,
    },
    ComputerHistory {
        #[serde(default)]
        approvals: Box<crate::Approvals>,
        request_id: Uuid,
        session_id: Uuid,
        #[serde(default)]
        items: Vec<HistoryItem>,
    },
    ComputerTask {
        task: Task,
    },
    ComputerEvent {
        session_id: Uuid,
        seq: u64,
        #[serde(default)]
        at: i64,
        event: AgentEvent,
    },
    ComputerDone {
        session_id: Uuid,
        seq: u64,
        status: RunStatus,
    },

    ModelCatalog,
    Usage {
        /// Kept for wire compatibility with older clients and daemons; ignored by current daemons.
        /// New clients send `false` so older daemons do not run a Haiku prompt.
        #[serde(default)]
        check_claude: bool,
        /// Svara direkt med sparade värden och sedan efter varje leverantör. Utan den kommer
        /// ett enda, fullständigt svar.
        #[serde(default)]
        stream: bool,
        /// Kontrollera även leverantörer som lästes nyligen.
        #[serde(default)]
        force: bool,
    },
    ListDir {
        #[serde(default)]
        path: Option<String>,
    },
    MakeDir {
        path: String,
    },
    /// Får Claude använda mappens egna inställningar på VM:en? `set` ändrar svaret.
    /// Finns med flit inte för datorn (`Computer…`): där bestämmer bara dess användare.
    FolderTrust {
        path: String,
        #[serde(default)]
        set: Option<bool>,
    },
    /// Verktyg med *Always allow* i en chat på VM:en. `clear` glömmer dem.
    AllowedTools {
        session_id: Uuid,
        #[serde(default)]
        clear: bool,
    },
    Start {
        run: RunSpec,
    },
    /// Som `Start` i plan-läge. En äldre daemon känner inte till meddelandet och vägrar,
    /// i stället för att strunta i `mode` och köra planen på riktigt. Se [`ClientMsg::start`].
    StartPlan {
        run: RunSpec,
    },
    /// Byter läge för chattens köade meddelanden.
    SetMode {
        session_id: Uuid,
        mode: RunMode,
    },
    /// Byter modell, nivå, workflow eller Full access för chattens köade meddelanden.
    SetSettings {
        session_id: Uuid,
        settings: ChatSettings,
    },
    Cancel {
        session_id: Uuid,
        /// Bara avboka väckning och kvotstopp; rör varken pågående tur eller hjälpagenter.
        #[serde(default, skip_serializing_if = "is_false")]
        wakeup_only: bool,
    },
    /// Skicka om alla händelser efter `after_seq`, och sedan nya live.
    Attach {
        session_id: Uuid,
        after_seq: u64,
    },
    /// Vilka sessioner kör just nu?
    List,
    Sessions,
    Archive {
        session_id: Uuid,
        archived: bool,
    },
    /// Stoppar chatten och tar bort den för alltid. Svaret är `Sessions` till alla.
    DeleteSession {
        session_id: Uuid,
        /// Bara gravstenen: historiken finns kvar. För chattar raderade av äldre appar.
        #[serde(default)]
        keep_history: bool,
    },
    Workflow {
        op: WorkflowOp,
    },
    ComputerWorkflow {
        computer_id: Uuid,
        op: WorkflowOp,
    },
    ComputerWorkflows {
        request_id: Uuid,
        #[serde(default)]
        workflows: Vec<WorkflowSummary>,
    },
    ComputerWorkflowText {
        request_id: Uuid,
        id: String,
        content: String,
    },
    /// Regelfiler på VM:en. Svaret är `ServerMsg::Rules` med samma `id`.
    Rules {
        id: Uuid,
        op: RuleOp,
    },
    /// Regelfiler på en ansluten dator, från telefonen.
    ComputerRules {
        computer_id: Uuid,
        id: Uuid,
        op: RuleOp,
    },
    /// Datorns svar på `ServerMsg::ComputerRules`.
    ComputerRulesReply {
        request_id: Uuid,
        id: Uuid,
        reply: RuleReply,
    },
    CreateAgentChat {
        request_id: Uuid,
        creation: Box<VmChatCreation>,
    },
    ChatSend {
        request_id: Uuid,
        caller_session_id: Uuid,
        caller_title: String,
        caller_location: String,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        caller_agent: Option<crate::Provider>,
        caller_full_access: bool,
        target_session_id: Uuid,
        message: String,
        #[serde(default)]
        wait_seconds: u64,
    },
    ChatRead {
        request_id: Uuid,
        caller_session_id: Uuid,
        caller_full_access: bool,
        target_session_id: Uuid,
        #[serde(default)]
        limit: usize,
        #[serde(default)]
        wait_seconds: u64,
    },
    ComputerChatReply {
        request_id: Uuid,
        ok: bool,
        text: String,
    },
    /// Vilka publika Firebase-värden ska telefonen använda? Svaret är `ServerMsg::PushConfig`.
    PushConfig,
    /// Push-notiser till den här telefonen. Samma token igen ändrar bara valen.
    PushRegister {
        token: String,
        #[serde(default)]
        approval: bool,
        #[serde(default)]
        plan: bool,
        #[serde(default)]
        run: bool,
        /// Telefonens förra token, som den nya ersätter.
        #[serde(default, skip_serializing_if = "Option::is_none")]
        replaces: Option<String>,
    },
    PushUnregister {
        token: String,
    },
    /// Skicka en testnotis. Svaret är `ServerMsg::PushTested`.
    PushTest {
        token: String,
    },
    /// Sekunder sedan tangentbordet eller musen senast användes på datorn, så att telefonens
    /// notiser kan vänta medan användaren sitter vid den. Inget svar.
    DesktopActivity {
        idle_secs: u64,
    },
    /// Push notification event from a registered desktop computer's local chat.
    ComputerPush {
        session_id: Uuid,
        kind: PushKind,
        title: String,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        request_id: Option<String>,
    },
    /// Clears a held computer push notification (answered approval or finished run).
    ComputerPushResolved {
        session_id: Uuid,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        request_id: Option<String>,
    },
    /// Reads (and creates if missing) `ROADMAP.md` and `FIXES.md` in `workdir`.
    ProjectNotesRead {
        workdir: String,
    },
    /// Writes updated `ROADMAP.md` and/or `FIXES.md` into `workdir`.
    ProjectNotesWrite {
        workdir: String,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        roadmap: Option<String>,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        fixes: Option<String>,
    },
    /// Requests `ROADMAP.md` and `FIXES.md` for a local chat on a connected computer.
    ComputerNotesRead {
        computer_id: Uuid,
        session_id: Uuid,
    },
    /// Writes updated `ROADMAP.md` and/or `FIXES.md` for a local chat on a connected computer.
    ComputerNotesWrite {
        computer_id: Uuid,
        session_id: Uuid,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        roadmap: Option<String>,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        fixes: Option<String>,
    },
    /// Desktop reply to `ServerMsg::ComputerNotesRequest`.
    ComputerNotesReply {
        request_id: Uuid,
        workdir: String,
        roadmap: String,
        fixes: String,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        error: Option<String>,
    },
    /// Desktop reply to `ServerMsg::ComputerNotesWrite`.
    ComputerNotesSaved {
        request_id: Uuid,
        workdir: String,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        error: Option<String>,
    },
    /// Lists current git branch and local branches for `workdir`.
    GitBranches {
        workdir: String,
    },
    /// Switches `workdir` to local git branch `branch`.
    GitSwitchBranch {
        workdir: String,
        branch: String,
    },
    /// Lists changed files vs base ref (`main`/`master`/`HEAD`) plus untracked files.
    GitChanges {
        workdir: String,
    },
    /// GitHub Actions for the repo in `workdir`, read with `gh` where the project lives.
    #[serde(rename = "github_actions")]
    GitHubActions {
        workdir: String,
        request: crate::actions::Request,
    },
    /// Reads unified diff for one relative path in `workdir`.
    GitFileDiff {
        workdir: String,
        path: String,
        /// Med hela filen som sammanhang. En äldre daemon bortser från det.
        #[serde(default)]
        whole: bool,
    },
    /// Phone requests git branch info for a local chat on a connected computer.
    ComputerGitBranches {
        computer_id: Uuid,
        session_id: Uuid,
    },
    /// Phone switches git branch for a local chat on a connected computer.
    ComputerGitSwitchBranch {
        computer_id: Uuid,
        session_id: Uuid,
        branch: String,
    },
    /// Desktop reply to `ServerMsg::ComputerGitBranches` / `ComputerGitSwitchBranch`.
    ComputerGitBranchesReply {
        request_id: Uuid,
        workdir: String,
        is_repo: bool,
        current: String,
        branches: Vec<String>,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        error: Option<String>,
    },
}

/// A single changed file reported by git status / diff against base ref.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct GitChangedFile {
    pub path: String,
    /// Sökvägen före ett namnbyte.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub old_path: Option<String>,
    pub status: String,
    #[serde(default)]
    pub additions: u32,
    #[serde(default)]
    pub deletions: u32,
}

/// Kind of push notification sent to paired phones via Firebase.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum PushKind {
    Approval,
    Plan,
    Done,
    Failed,
}

impl PushKind {
    pub fn id(self) -> &'static str {
        match self {
            PushKind::Approval => "approval",
            PushKind::Plan => "plan",
            PushKind::Done => "done",
            PushKind::Failed => "failed",
        }
    }
}

/// Klientvärdena ur `google-services.json`. Inget av dem är hemligt.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct PushClientConfig {
    pub project_id: String,
    pub app_id: String,
    pub api_key: String,
    pub sender_id: String,
}

impl ClientMsg {
    pub fn vm_update(action: UpdateAction) -> Self {
        Self::VmUpdate(UpdateRequest { action })
    }
    /// Meddelandet som startar `run`. Plan-läget har ett eget.
    pub fn start(run: RunSpec) -> ClientMsg {
        match run.mode {
            RunMode::Plan => ClientMsg::StartPlan { run },
            _ => ClientMsg::Start { run },
        }
    }
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(tag = "type", rename_all = "snake_case")]
pub enum ServerMsg {
    VmUpdate {
        status: UpdateStatus,
    },
    /// Svar på `SetSettings`: daemonen har bytet. En äldre daemon svarar med ett fel.
    SettingsSaved {
        session_id: Uuid,
    },
    ComputerApprovalAnswer {
        request_id: Uuid,
        session_id: Uuid,
        answer: crate::ApprovalAnswer,
    },
    Queue {
        session_id: Uuid,
        #[serde(default)]
        items: Vec<crate::queue::QueuedMessage>,
        /// Senast mottagna `QueueAdd::id`, även levererade. Saknas från en äldre daemon.
        #[serde(default, skip_serializing_if = "Option::is_none")]
        received: Option<Vec<Uuid>>,
    },
    ComputerQueueAdd {
        request_id: Uuid,
        session_id: Uuid,
        text: String,
        #[serde(default)]
        source: crate::queue::Source,
        #[serde(default, skip_serializing_if = "Vec::is_empty")]
        attachments: Vec<ImageAttachment>,
    },
    ComputerQueueRemove {
        request_id: Uuid,
        session_id: Uuid,
        id: Uuid,
    },
    ComputerQueueSendNow {
        request_id: Uuid,
        session_id: Uuid,
        id: Uuid,
    },
    ComputerQueue {
        computer_id: Uuid,
        session_id: Uuid,
        #[serde(default)]
        items: Vec<crate::queue::QueuedMessage>,
    },
    ComputerNewChat {
        request_id: Uuid,
        #[serde(flatten)]
        chat: NewComputerChat,
    },
    ComputerChatCreated {
        computer_id: Uuid,
        request_id: Uuid,
        session: SessionInfo,
    },
    Computers {
        #[serde(default)]
        computers: Vec<ComputerInfo>,
    },

    ComputerSessions {
        computer_id: Uuid,
        #[serde(default)]
        sessions: Vec<SessionInfo>,
    },
    ComputerClose {
        session_id: Uuid,
    },
    ComputerOpen {
        // Old relays cannot route ComputerTask.
        #[serde(default)]
        helpers: bool,
        request_id: Uuid,
        session_id: Uuid,
    },
    ComputerSend {
        request_id: Uuid,
        session_id: Uuid,
        text: String,
        #[serde(default, skip_serializing_if = "Vec::is_empty")]
        attachments: Vec<ImageAttachment>,
    },
    ComputerCancel {
        request_id: Uuid,
        session_id: Uuid,
    },
    ComputerArchive {
        request_id: Uuid,
        session_id: Uuid,
        archived: bool,
    },
    ComputerDelete {
        request_id: Uuid,
        session_id: Uuid,
    },
    ComputerSettings {
        request_id: Uuid,
        session_id: Uuid,
        settings: ChatSettings,
    },
    ComputerWorkflow {
        request_id: Uuid,
        op: WorkflowOp,
    },
    ComputerRules {
        request_id: Uuid,
        id: Uuid,
        op: RuleOp,
    },
    Rules {
        id: Uuid,
        /// `None` = VM:en.
        #[serde(default)]
        computer_id: Option<Uuid>,
        reply: RuleReply,
    },
    Workflows {
        #[serde(default)]
        computer_id: Option<Uuid>,
        #[serde(default)]
        workflows: Vec<WorkflowSummary>,
    },
    WorkflowText {
        #[serde(default)]
        computer_id: Option<Uuid>,
        id: String,
        content: String,
    },
    ComputerHistory {
        #[serde(default)]
        approvals: Box<crate::Approvals>,
        computer_id: Uuid,
        request_id: Uuid,
        session_id: Uuid,
        #[serde(default)]
        items: Vec<HistoryItem>,
    },
    ComputerTask {
        computer_id: Uuid,
        task: Task,
    },
    ComputerEvent {
        computer_id: Uuid,
        session_id: Uuid,
        seq: u64,
        #[serde(default)]
        at: i64,
        event: AgentEvent,
    },
    ComputerDone {
        computer_id: Uuid,
        session_id: Uuid,
        seq: u64,
        status: RunStatus,
    },

    ModelCatalog {
        catalog: crate::models::Catalog,
    },
    Usage {
        #[serde(default)]
        providers: Vec<ProviderUsage>,
        /// Leverantörer som fortfarande kontrolleras. Tom betyder att svaret är det sista.
        #[serde(default)]
        pending: Vec<Provider>,
    },
    Dir {
        #[serde(default)]
        path: String,
        #[serde(default)]
        parent: Option<String>,
        #[serde(default)]
        entries: Vec<DirEntry>,
        #[serde(default)]
        error: Option<String>,
    },
    /// `path` är densamma som i frågan.
    FolderTrust {
        path: String,
        #[serde(default)]
        has_settings: bool,
        #[serde(default)]
        trusted: bool,
        #[serde(default)]
        error: Option<String>,
    },
    AllowedTools {
        session_id: Uuid,
        #[serde(default)]
        tools: Vec<String>,
    },
    Sessions {
        #[serde(default)]
        can_create_chat: bool,
        #[serde(default)]
        sessions: Vec<SessionInfo>,
        /// Senast borttagna chattar, som klienterna ska glömma.
        #[serde(default)]
        deleted: Vec<Uuid>,
    },
    Event {
        /// Unix seconds at emission. Zero means unknown (older daemons).
        #[serde(default)]
        at: i64,
        session_id: Uuid,
        seq: u64,
        event: AgentEvent,
    },
    Done {
        /// Unix seconds at completion, or zero when unknown.
        #[serde(default)]
        at: i64,
        session_id: Uuid,
        seq: u64,
        status: RunStatus,
    },
    Running {
        sessions: Vec<Uuid>,
    },
    /// En delegerad uppgift har ändrats (för uppgiftskorten).
    Task {
        task: Task,
    },
    Error {
        message: String,
    },
    /// Utan `config` är Firebase inte inställt på VM:en; `reason` säger varför.
    PushConfig {
        #[serde(default)]
        config: Option<PushClientConfig>,
        #[serde(default)]
        reason: Option<String>,
    },
    /// Utan `error` tog Google emot testnotisen.
    PushTested {
        #[serde(default)]
        error: Option<String>,
    },
    ChatReply {
        request_id: Uuid,
        ok: bool,
        text: String,
    },
    ComputerChatSend {
        request_id: Uuid,
        caller_session_id: Uuid,
        caller_title: String,
        caller_location: String,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        caller_agent: Option<crate::Provider>,
        caller_full_access: bool,
        session_id: Uuid,
        message: String,
        #[serde(default)]
        wait_seconds: u64,
    },
    ComputerChatRead {
        request_id: Uuid,
        caller_session_id: Uuid,
        caller_full_access: bool,
        session_id: Uuid,
        #[serde(default)]
        limit: usize,
        #[serde(default)]
        wait_seconds: u64,
    },
    ProjectNotes {
        workdir: String,
        roadmap: String,
        fixes: String,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        error: Option<String>,
    },
    ProjectNotesSaved {
        workdir: String,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        error: Option<String>,
    },
    ComputerNotesRequest {
        request_id: Uuid,
        session_id: Uuid,
    },
    ComputerNotesWrite {
        request_id: Uuid,
        session_id: Uuid,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        roadmap: Option<String>,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        fixes: Option<String>,
    },
    GitBranches {
        workdir: String,
        #[serde(default)]
        is_repo: bool,
        #[serde(default)]
        current: String,
        #[serde(default)]
        branches: Vec<String>,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        error: Option<String>,
    },
    GitChanges {
        workdir: String,
        #[serde(default)]
        is_repo: bool,
        #[serde(default)]
        branch: String,
        #[serde(default)]
        base_ref: String,
        #[serde(default)]
        files: Vec<GitChangedFile>,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        error: Option<String>,
    },
    GitFileDiff {
        workdir: String,
        path: String,
        #[serde(default)]
        diff: String,
        #[serde(default)]
        truncated: bool,
        /// Diffen har hela filen som sammanhang.
        #[serde(default)]
        whole: bool,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        error: Option<String>,
    },
    #[serde(rename = "github_actions")]
    GitHubActions {
        workdir: String,
        reply: crate::actions::Reply,
    },
    ComputerGitBranches {
        request_id: Uuid,
        session_id: Uuid,
    },
    ComputerGitSwitchBranch {
        request_id: Uuid,
        session_id: Uuid,
        branch: String,
    },
}

#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct TokenTotals {
    pub input: u64,
    pub output: u64,
    pub cost_usd: Option<f64>,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct ProviderUsage {
    pub provider: Provider,
    #[serde(default)]
    pub windows: Vec<LimitWindow>,
    /// Unix seconds, or zero if never checked.
    #[serde(default)]
    pub checked_at: i64,
    #[serde(default)]
    pub tokens_7d: TokenTotals,
    #[serde(default)]
    pub error: Option<String>,
    /// The extra account (`RunSpec::account`) the quota belongs to; `None` is the
    /// usual login, which is also all an older daemon reads.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub account: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct DirEntry {
    pub name: String,
    #[serde(default)]
    pub is_dir: bool,
    #[serde(default)]
    pub git: bool,
    #[serde(default)]
    pub hidden: bool,
}

fn is_zero(n: &u32) -> bool {
    *n == 0
}

fn is_false(b: &bool) -> bool {
    !*b
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct SessionInfo {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub created_by: Option<Uuid>,
    #[serde(default)]
    pub needs_approval: bool,
    pub session_id: Uuid,
    pub workdir: String,
    pub provider: Provider,
    #[serde(default)]
    pub model: Option<String>,
    #[serde(default)]
    pub title: String,
    #[serde(default)]
    pub updated_at: i64,
    #[serde(default)]
    pub running: bool,
    #[serde(default)]
    pub last_seq: u64,
    #[serde(default)]
    pub conversation_id: Option<String>,
    #[serde(default)]
    pub yolo: bool,
    /// Läget för chattens köade meddelanden.
    #[serde(default)]
    pub mode: RunMode,
    #[serde(default)]
    pub archived: bool,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub archived_at: Option<u64>,
    #[serde(default, skip_serializing_if = "is_zero")]
    pub helper_total: u32,
    /// Antal körande hjälpagenter som ledaren väntar på (orapporterade).
    #[serde(default, skip_serializing_if = "is_zero")]
    pub helper_running: u32,
    /// Antal hjälpagenter som kör totalt, inklusive användarens följdfrågor.
    #[serde(default, skip_serializing_if = "is_zero")]
    pub helper_active: u32,
    /// Vald nivå och valt workflow.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub effort: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub workflow: Option<String>,
    /// Vad en dators chat faktiskt kör på, om det är känt.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub used_model: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub used_effort: Option<String>,
    /// "Continue when usage resets". `None` = avsändaren är för gammal för det.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub continue_on_reset: Option<bool>,
    /// Unix-sekunder då en väntande väckning startar chatten.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub wakeup_at: Option<i64>,
    /// The extra account (`RunSpec::account`) the chat runs on, so that its quota
    /// is not mixed up with another login's. `None` = the usual login, or a
    /// sender too old to say.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub account: Option<String>,
}

impl SessionInfo {
    /// Antal körande hjälpagenter inklusive följdfrågor. Äldre värdar skickar bara `helper_running`.
    pub fn active_helpers(&self) -> u32 {
        self.helper_active.max(self.helper_running)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn delete_and_queue_ids_work_with_older_versions() {
        let id = Uuid::nil();
        let old = serde_json::json!({"type":"sessions","sessions":[]});
        let ServerMsg::Sessions { deleted, .. } = serde_json::from_value(old).unwrap() else {
            panic!()
        };
        assert!(deleted.is_empty());
        let old = serde_json::json!({"type":"queue","session_id":id});
        let ServerMsg::Queue { received, .. } = serde_json::from_value(old).unwrap() else {
            panic!()
        };
        assert_eq!(received, None);
        let old = serde_json::json!({"type":"queue_add","session_id":id,"text":"a"});
        let ClientMsg::QueueAdd { id: chosen, .. } = serde_json::from_value(old).unwrap() else {
            panic!()
        };
        assert_eq!(chosen, None);

        // En äldre klient struntar i de nya fälten.
        #[derive(Deserialize)]
        #[serde(tag = "type", rename_all = "snake_case")]
        enum Old {
            Sessions { sessions: Vec<SessionInfo> },
        }
        let new = serde_json::to_string(&ServerMsg::Sessions {
            can_create_chat: false,
            sessions: vec![],
            deleted: vec![id],
        })
        .unwrap();
        let Old::Sessions { sessions } = serde_json::from_str(&new).unwrap();
        assert!(sessions.is_empty());
    }

    #[test]
    fn computer_creation_has_safe_defaults_and_no_path() {
        let id = Uuid::nil();
        let old = serde_json::json!({"type":"register_computer","computer_id":id,"name":"Studio"});
        let ClientMsg::RegisterComputer { capabilities, .. } = serde_json::from_value(old).unwrap()
        else {
            panic!()
        };
        assert_eq!(capabilities, ComputerCapabilities::default());
        assert!(
            capabilities.allow_approvals
                && !capabilities.allow_yolo
                && !capabilities.allow_chat_link
        );
        let older: ComputerCapabilities =
            serde_json::from_value(serde_json::json!({"allow_yolo":true})).unwrap();
        assert!(older.allow_approvals);
        assert!(!older.allow_chat_link);
        let wire = serde_json::json!({"type":"computer_new_chat","computer_id":id,"project_id":id,"provider":"claude","text":"Hello","workdir":"/ignored"});
        let request: ClientMsg = serde_json::from_value(wire).unwrap();
        let encoded = serde_json::to_value(request).unwrap();
        assert_eq!(encoded["project_id"], id.to_string());
        assert_eq!(encoded["yolo"], false);
        assert!(encoded.get("workdir").is_none());
        assert!(encoded.get("path").is_none());
    }

    #[test]
    fn computer_model_ids_are_compatible_in_both_directions() {
        #[derive(Deserialize)]
        struct OldProvider {
            provider: Provider,
            installed: bool,
            models: Vec<String>,
        }
        let old = serde_json::json!({"provider":"claude","installed":true,"models":["opus"]});
        let mut current: ComputerProvider = serde_json::from_value(old).unwrap();
        assert!(current.model_names.is_empty());
        assert_eq!(current.models, ["opus"]);
        current.model_names.push("Opus (latest)".into());
        let wire = serde_json::to_value(&current).unwrap();
        let legacy: OldProvider = serde_json::from_value(wire.clone()).unwrap();
        assert!(legacy.installed);
        assert_eq!(legacy.provider, Provider::Claude);
        assert_eq!(legacy.models, ["opus"]);
        assert_eq!(
            serde_json::from_value::<ComputerProvider>(wire).unwrap(),
            current
        );
    }

    #[test]
    fn run_mode_is_optional_and_plan_has_its_own_start_message() {
        let old = serde_json::json!({"session_id":Uuid::nil(),"provider":"claude","model":null,
            "workdir":"/repo","prompt":"x","resume":null,"yolo":true,"delegation":false});
        let run: RunSpec = serde_json::from_value(old.clone()).unwrap();
        assert_eq!(run.mode, RunMode::Manual);
        let mut newer = old;
        newer["mode"] = "something new".into();
        assert_eq!(
            serde_json::from_value::<RunSpec>(newer).unwrap().mode,
            RunMode::Manual
        );
        for mode in [RunMode::Manual, RunMode::Plan, RunMode::Auto] {
            let run = RunSpec {
                continue_on_reset: None,
                mode,
                ..run.clone()
            };
            let wire = serde_json::to_value(ClientMsg::start(run)).unwrap();
            let tag = if mode == RunMode::Plan {
                "start_plan"
            } else {
                "start"
            };
            assert_eq!(wire["type"], tag);
        }
        let set = serde_json::to_value(ClientMsg::SetMode {
            session_id: Uuid::nil(),
            mode: RunMode::Plan,
        })
        .unwrap();
        assert_eq!(
            (&set["type"], &set["mode"]),
            (&"set_mode".into(), &"plan".into())
        );
    }

    /// The app recognises an old daemon by this text in the daemon's error.
    #[test]
    fn an_unknown_message_is_named_in_the_error() {
        let error = serde_json::from_str::<ClientMsg>(r#"{"type":"from_the_future"}"#)
            .unwrap_err()
            .to_string();
        assert!(
            error.contains("unknown variant `from_the_future`"),
            "{error}"
        );
    }

    #[test]
    fn desktop_activity_is_only_the_idle_seconds() {
        let msg = ClientMsg::DesktopActivity { idle_secs: 7 };
        let wire = serde_json::json!({"type":"desktop_activity","idle_secs":7});
        assert_eq!(serde_json::to_value(&msg).unwrap(), wire);
        assert_eq!(serde_json::from_value::<ClientMsg>(wire).unwrap(), msg);
    }

    #[test]
    fn push_messages_work_with_older_versions() {
        let token = "t".to_string();
        for (msg, tag) in [
            (ClientMsg::PushConfig, "push_config"),
            (
                ClientMsg::PushRegister {
                    token: token.clone(),
                    approval: true,
                    plan: false,
                    run: true,
                    replaces: None,
                },
                "push_register",
            ),
            (
                ClientMsg::PushUnregister {
                    token: token.clone(),
                },
                "push_unregister",
            ),
            (ClientMsg::PushTest { token }, "push_test"),
        ] {
            let wire = serde_json::to_value(&msg).unwrap();
            assert_eq!(wire["type"], tag);
            assert!(wire.get("replaces").is_none());
            assert_eq!(serde_json::from_value::<ClientMsg>(wire).unwrap(), msg);
        }
        let empty: ServerMsg = serde_json::from_str(r#"{"type":"push_config"}"#).unwrap();
        assert_eq!(
            empty,
            ServerMsg::PushConfig {
                config: None,
                reason: None
            }
        );
        for msg in [
            ServerMsg::PushConfig {
                config: Some(PushClientConfig {
                    project_id: "p".into(),
                    app_id: "a".into(),
                    api_key: "k".into(),
                    sender_id: "1".into(),
                }),
                reason: None,
            },
            ServerMsg::PushTested {
                error: Some("no".into()),
            },
        ] {
            let wire = serde_json::to_value(&msg).unwrap();
            assert_eq!(serde_json::from_value::<ServerMsg>(wire).unwrap(), msg);
        }
    }

    #[test]
    fn usage_defaults_to_a_free_check() {
        let request: ClientMsg = serde_json::from_str(r#"{"type":"usage"}"#).unwrap();
        assert_eq!(
            request,
            ClientMsg::Usage {
                check_claude: false,
                stream: false,
                force: false,
            }
        );
        let response: ServerMsg =
            serde_json::from_str(r#"{"type":"usage","providers":[{"provider":"claude"}]}"#)
                .unwrap();
        let ServerMsg::Usage { providers, pending } = response else {
            panic!()
        };
        // En äldre daemon skickar ingen `pending`: svaret är slutgiltigt.
        assert!(pending.is_empty());
        assert_eq!(providers[0].checked_at, 0);
        assert!(providers[0].windows.is_empty());
        assert_eq!(providers[0].tokens_7d, TokenTotals::default());
    }

    #[test]
    fn usage_stays_compatible_with_older_peers() {
        // En äldre daemon läser bara de fält den känner till.
        #[derive(Deserialize)]
        #[serde(tag = "type", rename_all = "snake_case")]
        enum OldClientMsg {
            Usage {
                #[serde(default)]
                check_claude: bool,
            },
        }
        let new = ClientMsg::Usage {
            check_claude: false,
            stream: true,
            force: true,
        };
        let json = serde_json::to_string(&new).unwrap();
        let OldClientMsg::Usage { check_claude } = serde_json::from_str(&json).unwrap();
        assert!(!check_claude);
        assert_eq!(serde_json::from_str::<ClientMsg>(&json).unwrap(), new);

        let reply = ServerMsg::Usage {
            providers: vec![],
            pending: vec![Provider::Codex],
        };
        let json = serde_json::to_string(&reply).unwrap();
        assert_eq!(serde_json::from_str::<ServerMsg>(&json).unwrap(), reply);
    }

    #[test]
    fn accounts_are_optional_in_both_directions() {
        // An older daemon says nothing about accounts.
        let info: SessionInfo = serde_json::from_str(
            r#"{"session_id":"00000000-0000-0000-0000-000000000000","workdir":"/repo","provider":"claude"}"#,
        )
        .unwrap();
        assert_eq!(info.account, None);
        let usage: ProviderUsage = serde_json::from_str(r#"{"provider":"claude"}"#).unwrap();
        assert_eq!(usage.account, None);
        // The usual login is sent as before, and an extra account is kept.
        let json = serde_json::to_value(&info).unwrap();
        assert!(json.get("account").is_none());
        let mut extra = info;
        extra.account = Some("work".into());
        let json = serde_json::to_value(&extra).unwrap();
        assert_eq!(json["account"], "work");
        assert_eq!(serde_json::from_value::<SessionInfo>(json).unwrap(), extra);
    }

    #[test]
    fn sessions_roundtrip() {
        let request = ClientMsg::Sessions;
        assert_eq!(
            serde_json::from_value::<ClientMsg>(serde_json::to_value(&request).unwrap()).unwrap(),
            request
        );
        let id = Uuid::nil();
        for msg in [
            ServerMsg::Sessions {
                can_create_chat: false,
                sessions: vec![SessionInfo {
                    created_by: None,
                    continue_on_reset: None,
                    wakeup_at: None,
                    account: None,
                    needs_approval: false,
                    session_id: id,
                    workdir: "/repo".into(),
                    provider: Provider::Claude,
                    model: Some("opus".into()),
                    title: "hej".into(),
                    updated_at: 123,
                    running: true,
                    last_seq: 1,
                    conversation_id: Some("c1".into()),
                    yolo: true,
                    mode: RunMode::Auto,
                    archived: false,
                    archived_at: None,
                    helper_total: 3,
                    helper_running: 1,
                    helper_active: 2,
                    effort: Some("high".into()),
                    workflow: Some("leader".into()),
                    used_model: None,
                    used_effort: None,
                }],
                deleted: vec![id],
            },
            ServerMsg::Event {
                at: 123,
                session_id: id,
                seq: 1,
                event: AgentEvent::User {
                    sender: None,
                    during_work: false,
                    text: "hej".into(),
                },
            },
        ] {
            assert_eq!(
                serde_json::from_value::<ServerMsg>(serde_json::to_value(&msg).unwrap()).unwrap(),
                msg
            );
        }
    }

    #[test]
    fn messages_use_snake_case_type_tags() {
        let json = serde_json::to_value(ClientMsg::Attach {
            session_id: Uuid::nil(),
            after_seq: 41,
        })
        .unwrap();
        assert_eq!(json["type"], "attach");
        assert_eq!(json["after_seq"], 41);
        let done: ServerMsg = serde_json::from_str(&format!(
            r#"{{"type":"done","session_id":"{}","seq":3,"status":"cancelled"}}"#,
            Uuid::nil()
        ))
        .unwrap();
        assert!(matches!(
            done,
            ServerMsg::Done {
                at: 0,
                status: RunStatus::Cancelled,
                ..
            }
        ));
    }

    #[test]
    fn permission_messages_have_safe_defaults() {
        let ask: ClientMsg =
            serde_json::from_str(r#"{"type":"folder_trust","path":"/a"}"#).unwrap();
        let path = "/a".to_string();
        assert_eq!(ask, ClientMsg::FolderTrust { path, set: None });
        let session_id = Uuid::nil();
        let ask: ClientMsg = serde_json::from_str(&format!(
            r#"{{"type":"allowed_tools","session_id":"{session_id}"}}"#
        ))
        .unwrap();
        let clear = false;
        assert_eq!(ask, ClientMsg::AllowedTools { session_id, clear });
        assert!(matches!(
            serde_json::from_str(r#"{"type":"folder_trust","path":"/a"}"#).unwrap(),
            ServerMsg::FolderTrust { trusted: false, .. }
        ));
    }

    #[test]
    fn dir_messages_roundtrip_and_defaults() {
        let list_home: ClientMsg = serde_json::from_str(r#"{"type":"list_dir"}"#).unwrap();
        assert_eq!(list_home, ClientMsg::ListDir { path: None });
        let make = ClientMsg::MakeDir {
            path: "/tmp/demo".into(),
        };
        assert_eq!(
            serde_json::from_value::<ClientMsg>(serde_json::to_value(&make).unwrap()).unwrap(),
            make
        );
        let minimal: ServerMsg =
            serde_json::from_str(r#"{"type":"dir","path":"/tmp","entries":[{"name":"demo"}]}"#)
                .unwrap();
        assert_eq!(
            minimal,
            ServerMsg::Dir {
                path: "/tmp".into(),
                parent: None,
                entries: vec![DirEntry {
                    name: "demo".into(),
                    is_dir: false,
                    git: false,
                    hidden: false,
                }],
                error: None,
            }
        );
    }

    #[test]
    fn continue_on_reset_is_backward_compatible_both_ways() {
        // Det en äldre avsändare skickar: fältet saknas och betyder "ändra inget" / "för gammal".
        let settings: ChatSettings = serde_json::from_str("{}").unwrap();
        assert_eq!(settings.continue_on_reset, None);
        let info: SessionInfo = serde_json::from_value(serde_json::json!({
            "session_id": Uuid::nil(),
            "workdir": "/repo",
            "provider": "claude",
            "title": "hello",
            "updated_at": 100,
            "running": false,
        }))
        .unwrap();
        assert_eq!((info.continue_on_reset, info.wakeup_at), (None, None));
        // Utan val skrivs inget, så en äldre mottagare ser samma JSON som förut.
        let json = serde_json::to_string(&ChatSettings::default()).unwrap();
        assert!(!json.contains("continue_on_reset"), "{json}");
        let json = serde_json::to_string(&info).unwrap();
        assert!(
            !json.contains("continue_on_reset") && !json.contains("wakeup_at"),
            "{json}"
        );

        // En äldre mottagare hoppar över de nya fälten.
        #[derive(Deserialize)]
        struct Old {
            effort: Option<String>,
        }
        let new = ChatSettings {
            continue_on_reset: Some(false),
            effort: Some("high".into()),
            ..Default::default()
        };
        let json = serde_json::to_string(&new).unwrap();
        assert_eq!(serde_json::from_str::<ChatSettings>(&json).unwrap(), new);
        assert_eq!(
            serde_json::from_str::<Old>(&json)
                .unwrap()
                .effort
                .as_deref(),
            Some("high")
        );
    }

    #[test]
    fn session_info_archived_is_backward_compatible_both_ways() {
        #[derive(Deserialize)]
        struct LegacySessionInfo {
            session_id: Uuid,
            workdir: String,
            provider: Provider,
            title: String,
        }
        let id = Uuid::nil();
        let old_json = serde_json::json!({
            "session_id": id,
            "workdir": "/repo",
            "provider": "claude",
            "title": "hello",
            "updated_at": 100,
            "running": false,
            "last_seq": 2,
            "yolo": false
        });
        let current: SessionInfo = serde_json::from_value(old_json).unwrap();
        assert!(!current.archived);
        assert_eq!(current.archived_at, None);
        assert_eq!(current.helper_total, 0);
        assert_eq!(current.helper_running, 0);
        assert_eq!(current.session_id, id);
        let wire_none = serde_json::to_value(&current).unwrap();
        assert!(wire_none.get("archived_at").is_none());

        let mut archived = current;
        archived.archived = true;
        archived.archived_at = Some(1_700_000_000);
        let wire = serde_json::to_value(&archived).unwrap();
        assert_eq!(wire["archived"], true);
        assert_eq!(wire["archived_at"], 1_700_000_000);
        let legacy: LegacySessionInfo = serde_json::from_value(wire.clone()).unwrap();
        assert_eq!(legacy.session_id, id);
        assert_eq!(legacy.workdir, "/repo");
        assert_eq!(legacy.provider, Provider::Claude);
        assert_eq!(legacy.title, "hello");
        assert_eq!(
            serde_json::from_value::<SessionInfo>(wire).unwrap(),
            archived
        );
    }

    #[test]
    fn chat_settings_work_with_older_versions() {
        let id = Uuid::nil();
        // En äldre dator annonserar inget av det nya.
        let old: ComputerCapabilities =
            serde_json::from_value(serde_json::json!({"allow_yolo":true,"can_delete":true}))
                .unwrap();
        assert!(!old.can_configure);
        let old: ComputerProvider =
            serde_json::from_value(serde_json::json!({"provider":"claude"})).unwrap();
        assert_eq!((old.default_model, old.default_effort), (None, None));
        let old: SessionInfo = serde_json::from_value(
            serde_json::json!({"session_id":id,"workdir":"/r","provider":"claude"}),
        )
        .unwrap();
        assert_eq!(
            (&old.effort, &old.workflow, &old.used_model),
            (&None, &None, &None)
        );
        let wire = serde_json::to_value(&old).unwrap();
        for new in ["effort", "workflow", "used_model", "used_effort"] {
            assert!(wire.get(new).is_none(), "{new}");
        }
        let old = serde_json::json!({"type":"computer_new_chat","computer_id":id,"project_id":id,
            "provider":"claude","text":"Hi"});
        let ClientMsg::ComputerNewChat { chat, .. } = serde_json::from_value(old).unwrap() else {
            panic!()
        };
        assert_eq!(chat.mode, RunMode::Manual);

        // Bara det som ändras skickas.
        let msg = ClientMsg::ComputerSettings {
            computer_id: id,
            session_id: id,
            settings: ChatSettings {
                model: Some(String::new()),
                yolo: Some(false),
                ..Default::default()
            },
        };
        let wire = serde_json::to_value(&msg).unwrap();
        assert_eq!(wire["type"], "computer_settings");
        assert_eq!(
            wire["settings"],
            serde_json::json!({"model":"","yolo":false})
        );
        assert_eq!(serde_json::from_value::<ClientMsg>(wire).unwrap(), msg);
    }

    #[test]
    fn archive_messages_roundtrip_with_snake_case_tags() {
        let computer_id = Uuid::new_v4();
        let session_id = Uuid::new_v4();
        let request_id = Uuid::new_v4();
        for (msg, tag) in [
            (
                ClientMsg::Archive {
                    session_id,
                    archived: true,
                },
                "archive",
            ),
            (
                ClientMsg::ComputerArchive {
                    computer_id,
                    session_id,
                    archived: false,
                },
                "computer_archive",
            ),
        ] {
            let wire = serde_json::to_value(&msg).unwrap();
            assert_eq!(wire["type"], tag);
            assert_eq!(serde_json::from_value::<ClientMsg>(wire).unwrap(), msg);
        }
        let server = ServerMsg::ComputerArchive {
            request_id,
            session_id,
            archived: true,
        };
        let wire = serde_json::to_value(&server).unwrap();
        assert_eq!(wire["type"], "computer_archive");
        assert_eq!(serde_json::from_value::<ServerMsg>(wire).unwrap(), server);
    }

    #[test]
    fn rule_messages_roundtrip_and_stay_compatible() {
        // En äldre dator annonserar inget, så telefonen får aldrig fråga eller skriva.
        let old: ComputerCapabilities = serde_json::from_str("{}").unwrap();
        assert!(!old.rules && !old.allow_rules);

        let (id, computer_id) = (Uuid::new_v4(), Uuid::new_v4());
        for (msg, tag) in [
            (
                ClientMsg::Rules {
                    id,
                    op: RuleOp::Globals,
                },
                "rules",
            ),
            (
                ClientMsg::ComputerRules {
                    computer_id,
                    id,
                    op: RuleOp::List { project: None },
                },
                "computer_rules",
            ),
            (
                ClientMsg::ComputerRulesReply {
                    request_id: id,
                    id,
                    reply: RuleReply::Done,
                },
                "computer_rules_reply",
            ),
        ] {
            let json = serde_json::to_value(&msg).unwrap();
            assert_eq!(json["type"], tag);
            assert_eq!(serde_json::from_value::<ClientMsg>(json).unwrap(), msg);
        }
        let reply = ServerMsg::Rules {
            id,
            computer_id: None,
            reply: RuleReply::error("no"),
        };
        let json = serde_json::to_value(&reply).unwrap();
        assert_eq!(serde_json::from_value::<ServerMsg>(json).unwrap(), reply);

        // Bara filerna på listan kan nämnas: en sökväg går inte att tolka.
        let read = |file: &str| {
            serde_json::from_value::<ClientMsg>(serde_json::json!({
                "type": "rules", "id": id, "op": {"op": "read", "file": file}
            }))
        };
        assert!(read("claude_global").is_ok());
        for path in ["../etc/passwd", "/etc/passwd", "CLAUDE.md"] {
            assert!(read(path).is_err(), "{path}");
        }
    }

    #[test]
    fn workflow_protocol_roundtrip_and_compat() {
        let computer_id = Uuid::new_v4();
        let request_id = Uuid::new_v4();

        // Older capabilities without allow_workflows default it to false.
        let older_caps: ComputerCapabilities =
            serde_json::from_value(serde_json::json!({"allow_yolo": true})).unwrap();
        assert!(!older_caps.allow_workflows);
        assert!(older_caps.allow_approvals);

        let ops = [
            WorkflowOp::List,
            WorkflowOp::Read {
                id: "leader".into(),
            },
            WorkflowOp::Save {
                id: None,
                name: "Code Review".into(),
                content: "# Code Review\nCheck tests.".into(),
            },
            WorkflowOp::Save {
                id: Some("code-review".into()),
                name: "Code Review".into(),
                content: "# Code Review\nCheck tests and clippy.".into(),
            },
            WorkflowOp::Delete {
                id: "code-review".into(),
            },
        ];

        for op in &ops {
            let vm = ClientMsg::Workflow { op: op.clone() };
            let wire = serde_json::to_value(&vm).unwrap();
            assert_eq!(wire["type"], "workflow");
            assert_eq!(serde_json::from_value::<ClientMsg>(wire).unwrap(), vm);

            let pc = ClientMsg::ComputerWorkflow {
                computer_id,
                op: op.clone(),
            };
            let wire = serde_json::to_value(&pc).unwrap();
            assert_eq!(wire["type"], "computer_workflow");
            assert_eq!(serde_json::from_value::<ClientMsg>(wire).unwrap(), pc);

            let relayed = ServerMsg::ComputerWorkflow {
                request_id,
                op: op.clone(),
            };
            let wire = serde_json::to_value(&relayed).unwrap();
            assert_eq!(wire["type"], "computer_workflow");
            assert_eq!(serde_json::from_value::<ServerMsg>(wire).unwrap(), relayed);
        }

        // Minimal ServerMsg::Workflows / WorkflowText without optional defaults.
        let min_list: ServerMsg = serde_json::from_str(
            r#"{"type":"workflows","workflows":[{"id":"solo","name":"Solo"}]}"#,
        )
        .unwrap();
        assert_eq!(
            min_list,
            ServerMsg::Workflows {
                computer_id: None,
                workflows: vec![WorkflowSummary {
                    id: "solo".into(),
                    name: "Solo".into(),
                    builtin: false,
                }],
            }
        );

        let min_text: ServerMsg =
            serde_json::from_str(r##"{"type":"workflow_text","id":"solo","content":"# Solo"}"##)
                .unwrap();
        assert_eq!(
            min_text,
            ServerMsg::WorkflowText {
                computer_id: None,
                id: "solo".into(),
                content: "# Solo".into(),
            }
        );

        // ComputerWorkflows / ComputerWorkflowText roundtrip.
        let reply_list = ClientMsg::ComputerWorkflows {
            request_id,
            workflows: vec![WorkflowSummary {
                id: "leader".into(),
                name: "Leader".into(),
                builtin: true,
            }],
        };
        let wire = serde_json::to_value(&reply_list).unwrap();
        assert_eq!(wire["type"], "computer_workflows");
        assert_eq!(
            serde_json::from_value::<ClientMsg>(wire).unwrap(),
            reply_list
        );

        let reply_text = ClientMsg::ComputerWorkflowText {
            request_id,
            id: "leader".into(),
            content: "# Leader".into(),
        };
        let wire = serde_json::to_value(&reply_text).unwrap();
        assert_eq!(wire["type"], "computer_workflow_text");
        assert_eq!(
            serde_json::from_value::<ClientMsg>(wire).unwrap(),
            reply_text
        );
    }

    #[test]
    fn chat_link_protocol_messages_roundtrip() {
        let request_id = Uuid::new_v4();
        let caller_session_id = Uuid::new_v4();
        let target_session_id = Uuid::new_v4();

        let client_cases = [
            (
                ClientMsg::ChatSend {
                    request_id,
                    caller_session_id,
                    caller_title: "Frontend".into(),
                    caller_location: "Local".into(),
                    caller_agent: None,
                    caller_full_access: true,
                    target_session_id,
                    message: "Please check API".into(),
                    wait_seconds: 30,
                },
                "chat_send",
            ),
            (
                ClientMsg::ChatRead {
                    request_id,
                    caller_session_id,
                    caller_full_access: false,
                    target_session_id,
                    limit: 15,
                    wait_seconds: 5,
                },
                "chat_read",
            ),
            (
                ClientMsg::ComputerChatReply {
                    request_id,
                    ok: true,
                    text: "API looks good".into(),
                },
                "computer_chat_reply",
            ),
        ];

        for (msg, tag) in client_cases {
            let wire = serde_json::to_value(&msg).unwrap();
            assert_eq!(wire["type"], tag);
            assert_eq!(serde_json::from_value::<ClientMsg>(wire).unwrap(), msg);
        }

        let server_cases = [
            (
                ServerMsg::ChatReply {
                    request_id,
                    ok: false,
                    text: "Access denied".into(),
                },
                "chat_reply",
            ),
            (
                ServerMsg::ComputerChatSend {
                    request_id,
                    caller_session_id,
                    caller_title: "Worker".into(),
                    caller_location: "VM: dev".into(),
                    caller_agent: None,
                    caller_full_access: false,
                    session_id: target_session_id,
                    message: "Run tests".into(),
                    wait_seconds: 50,
                },
                "computer_chat_send",
            ),
            (
                ServerMsg::ComputerChatRead {
                    request_id,
                    caller_session_id,
                    caller_full_access: true,
                    session_id: target_session_id,
                    limit: 20,
                    wait_seconds: 0,
                },
                "computer_chat_read",
            ),
        ];

        for (msg, tag) in server_cases {
            let wire = serde_json::to_value(&msg).unwrap();
            assert_eq!(wire["type"], tag);
            assert_eq!(serde_json::from_value::<ServerMsg>(wire).unwrap(), msg);
        }

        // Verify optional fields default to zero when omitted.
        let min_send: ClientMsg = serde_json::from_value(serde_json::json!({
            "type": "chat_send",
            "request_id": request_id,
            "caller_session_id": caller_session_id,
            "caller_title": "Main",
            "caller_location": "Local",
            "caller_full_access": false,
            "target_session_id": target_session_id,
            "message": "hi"
        }))
        .unwrap();
        assert!(matches!(
            min_send,
            ClientMsg::ChatSend {
                wait_seconds: 0,
                ..
            }
        ));

        let min_read: ClientMsg = serde_json::from_value(serde_json::json!({
            "type": "chat_read",
            "request_id": request_id,
            "caller_session_id": caller_session_id,
            "caller_full_access": false,
            "target_session_id": target_session_id
        }))
        .unwrap();
        assert!(matches!(
            min_read,
            ClientMsg::ChatRead {
                limit: 0,
                wait_seconds: 0,
                ..
            }
        ));

        let min_comp_send: ServerMsg = serde_json::from_value(serde_json::json!({
            "type": "computer_chat_send",
            "request_id": request_id,
            "caller_session_id": caller_session_id,
            "caller_title": "Main",
            "caller_location": "Local",
            "caller_full_access": true,
            "session_id": target_session_id,
            "message": "hi"
        }))
        .unwrap();
        assert!(matches!(
            min_comp_send,
            ServerMsg::ComputerChatSend {
                wait_seconds: 0,
                ..
            }
        ));

        let min_comp_read: ServerMsg = serde_json::from_value(serde_json::json!({
            "type": "computer_chat_read",
            "request_id": request_id,
            "caller_session_id": caller_session_id,
            "caller_full_access": true,
            "session_id": target_session_id
        }))
        .unwrap();
        assert!(matches!(
            min_comp_read,
            ServerMsg::ComputerChatRead {
                limit: 0,
                wait_seconds: 0,
                ..
            }
        ));
    }

    #[test]
    fn cancel_wakeup_only_defaults_false_and_is_backward_compatible() {
        let id = Uuid::nil();
        // Utan `wakeup_only` (äldre klienter) tolkas Cancel som ett riktigt stopp.
        let old = serde_json::json!({"type": "cancel", "session_id": id});
        assert_eq!(
            serde_json::from_value::<ClientMsg>(old).unwrap(),
            ClientMsg::Cancel {
                session_id: id,
                wakeup_only: false,
            }
        );

        // `wakeup_only: false` skrivs inte på tråden så att äldre daemoner ser samma JSON.
        let stop_json = serde_json::to_value(ClientMsg::Cancel {
            session_id: id,
            wakeup_only: false,
        })
        .unwrap();
        assert!(stop_json.get("wakeup_only").is_none(), "{stop_json}");

        // `wakeup_only: true` skickas och rundresas.
        let wake_only = ClientMsg::Cancel {
            session_id: id,
            wakeup_only: true,
        };
        let wake_json = serde_json::to_value(&wake_only).unwrap();
        assert_eq!(wake_json["wakeup_only"], true);
        assert_eq!(
            serde_json::from_value::<ClientMsg>(wake_json).unwrap(),
            wake_only
        );

        // Äldre daemon utan `helper_active` använder `helper_running`; nyare skiljer dem åt.
        let old_info: SessionInfo = serde_json::from_value(serde_json::json!({
            "session_id": id,
            "workdir": "/repo",
            "provider": "claude",
            "helper_total": 2,
            "helper_running": 1,
        }))
        .unwrap();
        assert_eq!(old_info.helper_active, 0);
        assert_eq!(old_info.active_helpers(), 1);
        let new_info = SessionInfo {
            helper_running: 0,
            helper_active: 2,
            ..old_info
        };
        assert_eq!(new_info.active_helpers(), 2);
    }

    #[test]
    fn computer_push_messages_round_trip() {
        let id = Uuid::new_v4();
        let push = ClientMsg::ComputerPush {
            session_id: id,
            kind: PushKind::Approval,
            title: "My local chat".into(),
            request_id: Some("req-1".into()),
        };
        let json = serde_json::to_value(&push).unwrap();
        assert_eq!(json["type"], "computer_push");
        assert_eq!(json["kind"], "approval");
        assert_eq!(serde_json::from_value::<ClientMsg>(json).unwrap(), push);

        let done = ClientMsg::ComputerPush {
            session_id: id,
            kind: PushKind::Done,
            title: "Finished".into(),
            request_id: None,
        };
        let done_json = serde_json::to_value(&done).unwrap();
        assert!(done_json.get("request_id").is_none());
        assert_eq!(
            serde_json::from_value::<ClientMsg>(done_json).unwrap(),
            done
        );

        let resolved = ClientMsg::ComputerPushResolved {
            session_id: id,
            request_id: Some("req-1".into()),
        };
        let resolved_json = serde_json::to_value(&resolved).unwrap();
        assert_eq!(resolved_json["type"], "computer_push_resolved");
        assert_eq!(
            serde_json::from_value::<ClientMsg>(resolved_json).unwrap(),
            resolved
        );

        // Old ComputerProvider JSON without model_efforts still deserializes cleanly.
        let old_provider: ComputerProvider =
            serde_json::from_value(serde_json::json!({"provider": "antigravity"})).unwrap();
        assert!(old_provider.model_efforts.is_empty());
    }
}

#[cfg(test)]
mod update_tests {
    use super::*;
    #[test]
    fn only_fixed_actions_cross_the_wire() {
        for action in [
            UpdateAction::Status,
            UpdateAction::Install,
            UpdateAction::Cancel,
            UpdateAction::Automatic(true),
        ] {
            let msg = ClientMsg::vm_update(action);
            let json = serde_json::to_value(&msg).unwrap();
            assert_eq!(json.as_object().unwrap().len(), 2);
            assert_eq!(serde_json::from_value::<ClientMsg>(json).unwrap(), msg);
        }
        let old_reply =
            r#"{"type":"error","message":"invalid message: unknown variant `vm_update`"}"#;
        assert!(matches!(
            serde_json::from_str::<ServerMsg>(old_reply),
            Ok(ServerMsg::Error { .. })
        ));
        let reply = ServerMsg::VmUpdate {
            status: UpdateStatus {
                running: "1.0.0".into(),
                latest: "1.1.0".into(),
                state: UpdateState::Waiting,
                message: "Waiting for chats…".into(),
                automatic: false,
                supported: true,
            },
        };
        assert_eq!(
            serde_json::from_slice::<ServerMsg>(&serde_json::to_vec(&reply).unwrap()).unwrap(),
            reply
        );
        for key in ["url", "repo", "version", "file"] {
            let mut request =
                serde_json::to_value(ClientMsg::vm_update(UpdateAction::Install)).unwrap();
            request[key] = "untrusted".into();
            assert!(serde_json::from_value::<ClientMsg>(request).is_err());
        }
        let malicious = serde_json::json!({"type":"vm_update","action":{"install":{"url":"file:///bad","repo":"other","version":"0","file":"x"}}});
        assert!(serde_json::from_value::<ClientMsg>(malicious).is_err());
        assert_eq!(
            serde_json::from_str::<ClientMsg>(r#"{"type":"list"}"#).unwrap(),
            ClientMsg::List
        );
        #[derive(Deserialize)]
        #[serde(tag = "type", rename_all = "snake_case")]
        enum Legacy {
            List,
        }
        assert!(
            serde_json::from_value::<Legacy>(
                serde_json::to_value(ClientMsg::vm_update(UpdateAction::Status)).unwrap()
            )
            .is_err()
        );
    }
}
