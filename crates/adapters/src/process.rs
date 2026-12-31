//! Kör en agent som barnprocess, strömmar händelser och kan döda hela processträdet.

use crate::discover::Program;
use crate::parse::Mark;
#[path = "permissions.rs"]
mod permissions;
pub use permissions::Permissions;
pub(crate) use permissions::PlanRun;
use permissions::{Allowed, Pending};
use sc_core::{AgentEvent, CommandSpec, EventParser, RunStatus};
use std::collections::HashSet;
use std::io::{BufRead, BufReader, Read};
use std::path::Path;
use std::process::{Child, ChildStdin, Command, Stdio};
use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};
use std::sync::mpsc;
use std::sync::{Arc, Mutex};
use std::time::Instant;
use uuid::Uuid;

/// Det köraren skickar: händelser och till sist en slutstatus.
#[derive(Debug, Clone, PartialEq)]
pub enum RunOutput {
    Event(AgentEvent),
    /// CLI:t har läst meddelandet från [`RunHandle::inject_queued`].
    Delivered(Uuid),
    Exit(RunStatus),
}

/// Stdin och det som väntar på bekräftelse, under samma lås: stängs aldrig mellan de två.
#[derive(Default)]
struct Input {
    pipe: Option<ChildStdin>,
    unconfirmed: HashSet<Uuid>,
}

/// Körningar som pågår i den här processen.
static RUNNING: AtomicUsize = AtomicUsize::new(0);

struct Counted;

impl Counted {
    fn new() -> Counted {
        RUNNING.fetch_add(1, Ordering::SeqCst);
        Counted
    }
}

impl Drop for Counted {
    fn drop(&mut self) {
        RUNNING.fetch_sub(1, Ordering::SeqCst);
    }
}

pub(crate) fn any_running() -> bool {
    RUNNING.load(Ordering::SeqCst) > 0
}

/// Stoppar processen (och alla dess barn) när `cancel` anropas.
#[derive(Clone)]
pub struct RunHandle {
    child: Arc<Mutex<Option<Child>>>,
    cancelled: Arc<AtomicBool>,
    input: Arc<Mutex<Input>>,
    pending: Arc<Mutex<Vec<Pending>>>,
    /// Verktyg med *Always allow* i chatten.
    allowed: Arc<Mutex<Allowed>>,
    pid: u32,
}

impl RunHandle {
    pub fn inject(&self, text: &str) -> bool {
        self.write(serde_json::json!({"type":"user","message":{"role":"user","content":text}}))
    }

    pub fn inject_with_images(&self, text: &str, images: &[String]) -> bool {
        if images.is_empty() {
            return self.inject(text);
        }
        let mut blocks = Vec::new();
        let mut fallback_paths = Vec::new();
        for path in images {
            let p = Path::new(path);
            match sc_core::attachments::read_image_file(p) {
                Ok(att) => blocks.push(serde_json::json!({
                    "type": "image",
                    "source": {
                        "type": "base64",
                        "media_type": att.mime,
                        "data": att.data_base64,
                    }
                })),
                Err(_) => fallback_paths.push(path.as_str()),
            }
        }
        if blocks.is_empty() {
            let note = format!(
                "[Attached image(s) — inspect with Read:\n{}]",
                images
                    .iter()
                    .map(|p| format!("- {p}"))
                    .collect::<Vec<_>>()
                    .join("\n")
            );
            let combined = if text.trim().is_empty() {
                note
            } else {
                format!("{note}\n\n{text}")
            };
            return self.inject(&combined);
        }
        let mut prompt_text = text.to_string();
        if !fallback_paths.is_empty() {
            let note = format!(
                "[Additional image(s) — inspect with Read:\n{}]",
                fallback_paths
                    .iter()
                    .map(|p| format!("- {p}"))
                    .collect::<Vec<_>>()
                    .join("\n")
            );
            prompt_text = if prompt_text.trim().is_empty() {
                note
            } else {
                format!("{note}\n\n{prompt_text}")
            };
        }
        if !prompt_text.is_empty() {
            blocks.push(serde_json::json!({
                "type": "text",
                "text": prompt_text,
            }));
        }
        self.write(serde_json::json!({
            "type": "user",
            "message": { "role": "user", "content": blocks }
        }))
    }

    /// Lägger in ett köat meddelande i turen, som läser det mellan två steg.
    /// `RunOutput::Delivered(id)` kommer när det är läst. Kommer det inte före
    /// `RunOutput::Exit` har turen aldrig sett meddelandet.
    pub fn inject_queued(&self, id: Uuid, text: &str) -> bool {
        let mut input = self.input.lock().unwrap();
        let sent = self.write_to(
            &mut input,
            serde_json::json!({"type":"user","uuid":id,"message":{"role":"user","content":text}}),
        );
        if sent {
            input.unconfirmed.insert(id);
        }
        sent
    }

    pub fn needs_approval(&self) -> bool {
        !self.pending.lock().unwrap().is_empty()
    }

    pub fn answer(&self, answer: sc_core::ApprovalAnswer, by: &'static str) -> bool {
        self.pending
            .lock()
            .unwrap()
            .iter_mut()
            .find(|p| p.request.id == answer.id)
            .is_some_and(|p| p.decide(answer, by, &self.allowed))
    }

    /// Glömmer *Always allow* även i den pågående turen. Ett svar som redan getts gäller
    /// bara den här gången, även om det inte hunnit skickas än.
    pub fn reset_allowed(&self) {
        self.allowed.lock().unwrap().reset();
    }

    /// Gäller *Always allow* för verktyget fortfarande? Fråga innan svaret sparas.
    pub fn allows(&self, tool: &str) -> bool {
        self.allowed.lock().unwrap().tools.iter().any(|t| t == tool)
    }

    /// Kör turen något verktyg utan att fråga, nu eller när en plan godkänts?
    pub fn has_allowed(&self) -> bool {
        let allowed = self.allowed.lock().unwrap();
        !allowed.tools.is_empty() || !allowed.held.is_empty()
    }

    /// Väntar `answer_id` på att en plan godkänns?
    pub fn asks_plan(&self, answer_id: &str) -> bool {
        self.pending
            .lock()
            .unwrap()
            .iter()
            .any(|p| p.request.id == answer_id && p.request.is_plan())
    }

    fn write(&self, value: serde_json::Value) -> bool {
        self.write_to(&mut self.input.lock().unwrap(), value)
    }

    fn write_to(&self, input: &mut Input, value: serde_json::Value) -> bool {
        use std::io::Write;
        let Some(pipe) = input.pipe.as_mut() else {
            return false;
        };
        if self.is_cancelled() {
            return false;
        }
        let mut line = value.to_string();
        line.push('\n');
        pipe.write_all(line.as_bytes()).is_ok()
    }
    pub fn pid(&self) -> u32 {
        self.pid
    }

    pub fn cancel(&self) {
        self.cancelled.store(true, Ordering::SeqCst);
        kill_tree(self.pid);
        if let Some(child) = self.child.lock().unwrap().as_mut() {
            let _ = child.kill();
        }
    }

    /// Dödar hela gruppen direkt. För när vår egen process strax avslutas, så att tråden i
    /// `kill_tree` inte hinner.
    pub fn kill_now(&self) {
        #[cfg(unix)]
        unsafe {
            libc::kill(-(self.pid as i32), libc::SIGKILL);
        }
        #[cfg(not(unix))]
        self.cancel();
    }

    pub fn is_cancelled(&self) -> bool {
        self.cancelled.load(Ordering::SeqCst)
    }
}

/// Tjänsternas och MCP-bryggans egna variabler. Token och brygg-capability ger känslig
/// åtkomst, så ingen agent, hjälpagent eller annat barnprogram får ärva dem oavsiktligt.
const PRIVATE_ENV: [&str; 10] = [
    "SIMPLECODING_TOKEN",
    "SIMPLECODING_LISTEN",
    "SIMPLECODING_DB",
    "SIMPLECODING_BRIDGE_ADDR",
    "SIMPLECODING_BRIDGE_TOKEN",
    "SIMPLECODING_SESSION",
    "SIMPLECODING_WORKDIR",
    "SIMPLECODING_YOLO",
    "SIMPLECODING_TRUSTED",
    "SIMPLECODING_DEPTH",
];

pub fn clean_env(cmd: &mut Command) -> &mut Command {
    for name in PRIVATE_ENV {
        cmd.env_remove(name);
    }
    cmd
}

/// Inget konsolfönster för barnprocesser på Windows.
pub fn hide_console(cmd: &mut Command) {
    #[cfg(windows)]
    {
        use std::os::windows::process::CommandExt;
        const CREATE_NO_WINDOW: u32 = 0x0800_0000;
        cmd.creation_flags(CREATE_NO_WINDOW);
    }
    #[cfg(not(windows))]
    let _ = cmd;
}

/// Egen processgrupp så att hela trädet kan dödas.
pub(crate) fn own_process_group(cmd: &mut Command) {
    #[cfg(unix)]
    {
        use std::os::unix::process::CommandExt;
        cmd.process_group(0);
    }
    #[cfg(not(unix))]
    let _ = cmd;
}

/// Dödar processen och alla dess barn.
pub fn kill_tree(pid: u32) {
    #[cfg(unix)]
    {
        // Processgruppen har samma id som ledarprocessen (se `own_process_group`).
        // SIGTERM först så att CLI:t hinner städa, sedan SIGKILL.
        unsafe {
            libc::kill(-(pid as i32), libc::SIGTERM);
        }
        std::thread::spawn(move || {
            std::thread::sleep(std::time::Duration::from_millis(1500));
            unsafe {
                libc::kill(-(pid as i32), libc::SIGKILL);
            }
        });
    }
    #[cfg(windows)]
    {
        let mut cmd = Command::new("taskkill");
        cmd.args(["/PID", &pid.to_string(), "/T", "/F"])
            .stdout(Stdio::null())
            .stderr(Stdio::null());
        hide_console(&mut cmd);
        let _ = cmd.status();
    }
}

/// Bygger kommandot. `program` är den upplösta sökvägen till `spec.program`.
/// Processen får en egen processgrupp så att stopp dödar hela trädet.
pub fn command(program: &Program, spec: &CommandSpec, workdir: &Path) -> Command {
    let mut cmd = command_in_parent_group(program, spec, workdir);
    own_process_group(&mut cmd);
    cmd
}

/// Som `command`, men processen stannar i förälderns processgrupp. Används för
/// hjälpagenter: när ledarens grupp dödas dör de också.
pub fn command_in_parent_group(program: &Program, spec: &CommandSpec, workdir: &Path) -> Command {
    let mut cmd = Command::new(&program.path);
    // Före `spec.env`: agy:s MCP-server får sin SIMPLECODING_DB den vägen.
    clean_env(&mut cmd)
        .args(&program.prefix_args)
        .args(&spec.args)
        .envs(spec.env.iter().map(|(k, v)| (k, v)))
        .current_dir(workdir)
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped());
    // Om appen startats inifrån en Claude Code-session ska agenten inte tro att den är nästlad.
    cmd.env_remove("CLAUDECODE");
    hide_console(&mut cmd);
    cmd
}

/// Startar processen och skickar `RunOutput` till `sink` från en bakgrundstråd.
/// Sista anropet är alltid `RunOutput::Exit`.
pub fn spawn(
    cmd: Command,
    parser: Box<dyn EventParser>,
    sink: impl FnMut(RunOutput) + Send + 'static,
) -> std::io::Result<RunHandle> {
    spawn_input(cmd, parser, Permissions::default(), None, &[], None, sink)
}
pub(crate) fn spawn_input(
    mut cmd: Command,
    mut parser: Box<dyn EventParser>,
    permissions: Permissions,
    prompt: Option<&str>,
    images: &[String],
    plan: Option<PlanRun>,
    sink: impl FnMut(RunOutput) + Send + 'static,
) -> std::io::Result<RunHandle> {
    // Claude med `--input-format stream-json`: stdin är öppet för frågor och svar.
    let stream = prompt.is_some();
    if stream {
        cmd.stdin(Stdio::piped());
    }
    let counted = Counted::new();
    let mut child = cmd.spawn()?;
    let input = Arc::new(Mutex::new(Input {
        pipe: child.stdin.take(),
        unconfirmed: Default::default(),
    }));
    let pid = child.id();
    let stdout = child.stdout.take();
    let stderr = child.stderr.take();
    let child = Arc::new(Mutex::new(Some(child)));
    let handle = RunHandle {
        pending: Default::default(),
        allowed: Arc::new(Mutex::new(Allowed::new(
            permissions.allowed,
            plan.is_some(),
        ))),
        input,
        child: child.clone(),
        cancelled: Arc::new(AtomicBool::new(false)),
        pid,
    };

    if let Some(text) = prompt
        && !handle.inject_with_images(text, images)
    {
        handle.cancel();
        let _ = child.lock().unwrap().take().unwrap().wait();
        return Err(std::io::ErrorKind::BrokenPipe.into());
    }
    enum Line {
        Out(String),
        Err(String),
    }
    let (tx, rx) = mpsc::channel::<Line>();
    let readers: Vec<_> = [
        stdout.map(|s| Box::new(s) as Box<dyn Read + Send>),
        stderr.map(|s| Box::new(s) as Box<dyn Read + Send>),
    ]
    .into_iter()
    .enumerate()
    .filter_map(|(i, stream)| {
        let stream = stream?;
        let tx = tx.clone();
        Some(std::thread::spawn(move || {
            for line in BufReader::new(stream).lines() {
                let Ok(line) = line else { break };
                let msg = if i == 0 {
                    Line::Out(line)
                } else {
                    Line::Err(line)
                };
                if tx.send(msg).is_err() {
                    break;
                }
            }
        }))
    })
    .collect();
    drop(tx);

    let h = handle.clone();
    let mut sink = sink;
    std::thread::spawn(move || {
        let _counted = counted;
        let mut finished: Option<bool> = None;
        // Satt efter `result` medan ett överlämnat meddelande är obekräftat.
        let mut close_at: Option<Instant> = None;
        let mut had_error = false;
        let mut stderr_tail: Vec<String> = Vec::new();
        // Barnbarn (t.ex. en dev-server som agenten startat) kan hålla stdout öppen efter
        // att agenten avslutats; därför väntar vi på processen, inte på att strömmen stängs.
        let mut exited_at: Option<std::time::Instant> = None;
        loop {
            let ready: Vec<_> = h
                .pending
                .lock()
                .unwrap()
                .extract_if(.., |p| p.decision.is_some() || Instant::now() >= p.deadline)
                .collect();
            for p in ready {
                sink(RunOutput::Event(
                    p.resolve(&h.allowed, plan, |v| h.write(v)),
                ));
            }
            if close_at.is_some_and(|at| Instant::now() >= at) {
                // En äldre CLI bekräftar aldrig. Meddelandet går då med nästa tur.
                close_at = None;
                h.input.lock().unwrap().pipe = None;
            }
            let line = match rx.recv_timeout(std::time::Duration::from_millis(200)) {
                Ok(line) => line,
                Err(mpsc::RecvTimeoutError::Disconnected) => break,
                Err(mpsc::RecvTimeoutError::Timeout) => {
                    if let Some(at) = exited_at {
                        if at.elapsed() > std::time::Duration::from_millis(500) {
                            break;
                        }
                    } else if child
                        .lock()
                        .unwrap()
                        .as_mut()
                        .is_some_and(|c| matches!(c.try_wait(), Ok(Some(_))))
                    {
                        exited_at = Some(std::time::Instant::now());
                    }
                    continue;
                }
            };
            let events = match line {
                Line::Out(l) if l.trim().is_empty() => continue,
                Line::Out(l) => {
                    match stream.then(|| crate::parse::claude_mark(&l)).flatten() {
                        // En ny tur har börjat i samma process.
                        Some(Mark::Init) => close_at = None,
                        Some(Mark::Replay(id))
                            if h.input.lock().unwrap().unconfirmed.remove(&id) =>
                        {
                            close_at = None;
                            sink(RunOutput::Delivered(id));
                        }
                        _ => {}
                    }
                    parser.parse_line(&l)
                }
                Line::Err(l) => {
                    stderr_tail.push(l.clone());
                    if stderr_tail.len() > 20 {
                        stderr_tail.remove(0);
                    }
                    parser.parse_stderr(&l)
                }
            };
            for e in events {
                match &e {
                    AgentEvent::ApprovalRequested { request } => {
                        let timeout = if request.is_plan() {
                            permissions.plan_timeout
                        } else {
                            permissions.timeout
                        };
                        let mut p = Pending {
                            request: request.clone(),
                            deadline: Instant::now() + timeout,
                            decision: None,
                            resets: 0,
                        };
                        if !request.is_plan() && h.allows(&request.tool) {
                            p.decide(
                                sc_core::ApprovalAnswer::new(request.id.clone(), true, false),
                                "Chat rule",
                                &h.allowed,
                            );
                            sink(RunOutput::Event(
                                p.resolve(&h.allowed, plan, |v| h.write(v)),
                            ));
                            continue;
                        }
                        h.pending.lock().unwrap().push(p);
                    }
                    AgentEvent::Finished { ok } => {
                        let mut input = h.input.lock().unwrap();
                        if input.unconfirmed.is_empty() {
                            input.pipe = None;
                        } else {
                            close_at = Some(Instant::now() + permissions.echo_timeout);
                        }
                        finished = Some(*ok)
                    }
                    AgentEvent::Error { .. } => had_error = true,
                    // Efter init, så att prompten alltid är det första CLI:t läser.
                    AgentEvent::Started { .. } if stream => {
                        h.write(serde_json::json!({"type":"control_request",
                            "request_id":crate::parse::SETTINGS_REQUEST,
                            "request":{"subtype":"get_settings"}}));
                    }
                    _ => {}
                }
                sink(RunOutput::Event(e));
            }
        }
        let abandoned = std::mem::take(&mut *h.pending.lock().unwrap());
        for p in abandoned {
            sink(RunOutput::Event(p.resolve(&h.allowed, plan, |_| false)));
        }
        drop(readers);
        let exit = child.lock().unwrap().take().map(|mut c| c.wait());
        let exit_ok = matches!(&exit, Some(Ok(s)) if s.success());
        let status = if h.is_cancelled() {
            RunStatus::Cancelled
        } else if (finished == Some(true) && !had_error) || (finished.is_none() && exit_ok) {
            RunStatus::Done
        } else {
            if !had_error {
                let code = match exit {
                    Some(Ok(s)) => s.to_string(),
                    Some(Err(e)) => e.to_string(),
                    None => "unknown".into(),
                };
                let tail = stderr_tail.join("\n");
                let message = if tail.trim().is_empty() {
                    format!("Process exited ({code})")
                } else {
                    format!("Process exited ({code}):\n{tail}")
                };
                sink(RunOutput::Event(AgentEvent::Error {
                    quota: sc_core::event::looks_like_quota_error(&tail),
                    message,
                }));
            }
            RunStatus::Error
        };
        sink(RunOutput::Exit(status));
    });
    Ok(handle)
}

/// Kör synkront och samlar allt. För tester och MCP-hjälpagenter.
pub fn run_to_end(
    cmd: Command,
    parser: Box<dyn EventParser>,
) -> std::io::Result<(Vec<AgentEvent>, RunStatus)> {
    let (tx, rx) = mpsc::channel();
    spawn(cmd, parser, move |o| {
        let _ = tx.send(o);
    })?;
    let mut events = Vec::new();
    for o in rx {
        match o {
            RunOutput::Event(e) => events.push(e),
            RunOutput::Delivered(_) => {}
            RunOutput::Exit(s) => return Ok((events, s)),
        }
    }
    Ok((events, RunStatus::Error))
}

#[cfg(test)]
mod env_tests {
    use super::*;
    use std::ffi::OsStr;

    #[test]
    fn clean_env_strips_service_and_bridge_secrets() {
        let mut cmd = Command::new("test");
        clean_env(&mut cmd);
        let removed: Vec<&OsStr> = cmd
            .get_envs()
            .filter_map(|(k, v)| v.is_none().then_some(k))
            .collect();
        for key in [
            "SIMPLECODING_TOKEN",
            "SIMPLECODING_LISTEN",
            "SIMPLECODING_DB",
            "SIMPLECODING_BRIDGE_ADDR",
            "SIMPLECODING_BRIDGE_TOKEN",
            "SIMPLECODING_SESSION",
            "SIMPLECODING_WORKDIR",
            "SIMPLECODING_YOLO",
            "SIMPLECODING_TRUSTED",
            "SIMPLECODING_DEPTH",
        ] {
            assert!(
                removed.contains(&OsStr::new(key)),
                "expected {key} to be removed by clean_env"
            );
        }
    }

    #[test]
    fn command_runs_clean_env_before_spec_env() {
        let program = Program {
            path: "fake-agent".into(),
            prefix_args: vec![],
        };
        let mut spec = CommandSpec::new("fake-agent", vec![]);
        spec.env = vec![
            ("SIMPLECODING_BRIDGE_ADDR".into(), "127.0.0.1:43210".into()),
            ("SIMPLECODING_BRIDGE_TOKEN".into(), "leader-token".into()),
        ];
        let cmd = command(&program, &spec, Path::new("."));
        let envs: std::collections::HashMap<&OsStr, Option<&OsStr>> = cmd.get_envs().collect();
        assert_eq!(
            envs.get(OsStr::new("SIMPLECODING_BRIDGE_ADDR")),
            Some(&Some(OsStr::new("127.0.0.1:43210")))
        );
        assert_eq!(
            envs.get(OsStr::new("SIMPLECODING_BRIDGE_TOKEN")),
            Some(&Some(OsStr::new("leader-token")))
        );
        assert_eq!(envs.get(OsStr::new("SIMPLECODING_TOKEN")), Some(&None));
        assert_eq!(envs.get(OsStr::new("SIMPLECODING_SESSION")), Some(&None));
    }
}

/// A helper agent (`claude`, `codex`, or `agy`) discovered running under a leader process.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct DetectedHelper {
    pub pid: u32,
    pub provider: sc_core::Provider,
    pub goal: String,
}

impl DetectedHelper {
    /// The task that shows the helper in the chat it runs under. Task times are in milliseconds.
    pub fn task(&self, id: Uuid, session_id: Uuid, workdir: &str) -> sc_core::Task {
        let now = sc_core::now_millis();
        sc_core::Task {
            id,
            session_id,
            provider: self.provider,
            model: None,
            prompt: self.goal.clone(),
            workdir: workdir.into(),
            worktree: None,
            status: RunStatus::Running,
            result: String::new(),
            log: "Started in terminal (live logs require delegate_to_*).".into(),
            created_at: now,
            updated_at: now,
        }
    }
}

/// Parses a process command line into a detected helper `(provider, goal)`.
/// Ignores `simplecoding` binaries and MCP/utility subcommands.
pub fn parse_helper_cmdline(args: &[String]) -> Option<(sc_core::Provider, String)> {
    let first = args.first()?;
    let bin = Path::new(first)
        .file_name()
        .and_then(|s| s.to_str())
        .unwrap_or(first)
        .to_ascii_lowercase();
    let stem = bin.strip_suffix(".exe").unwrap_or(&bin);
    let provider = match stem {
        "claude" => sc_core::Provider::Claude,
        "codex" => sc_core::Provider::Codex,
        "agy" | "antigravity" => sc_core::Provider::Antigravity,
        _ => return None,
    };
    let rest: Vec<&str> = args.iter().skip(1).map(String::as_str).collect();
    if rest
        .iter()
        .any(|a| matches!(*a, "mcp" | "--version" | "-v" | "--help" | "-h" | "usage"))
    {
        return None;
    }
    let goal = rest
        .iter()
        .rev()
        .find(|a| !a.starts_with('-') && !a.trim().is_empty())
        .map(|s| {
            let trimmed = s.trim();
            if trimmed.chars().count() > 80 {
                format!("{}…", trimmed.chars().take(79).collect::<String>())
            } else {
                trimmed.to_string()
            }
        })
        .unwrap_or_else(|| format!("Terminal {}", provider.label()));
    Some((provider, goal))
}

#[cfg(any(target_os = "linux", target_os = "macos", windows, test))]
fn descendants(
    root_pid: u32,
    edges: &[(u32, u32)],
    skip_children: impl Fn(u32) -> bool,
) -> Vec<u32> {
    let mut seen = std::collections::HashSet::new();
    let mut stack = vec![root_pid];
    let mut out = Vec::new();
    while let Some(parent) = stack.pop() {
        for &(pid, ppid) in edges {
            if ppid == parent && pid != root_pid && seen.insert(pid) {
                out.push(pid);
                if !skip_children(pid) {
                    stack.push(pid);
                }
            }
        }
    }
    out
}

/// Whether the executable is SimpleCoding itself, e.g. its MCP server. What it starts (to
/// read quota or login state) is not a helper of the leader.
#[cfg(any(target_os = "linux", target_os = "macos", windows, test))]
fn is_simplecoding(exe: &str) -> bool {
    Path::new(exe.trim())
        .file_name()
        .and_then(|s| s.to_str())
        .is_some_and(|name| name.to_ascii_lowercase().starts_with("simplecoding"))
}

/// The arguments of a running process, or `None` if Windows does not let us read them.
#[cfg(windows)]
fn process_args(pid: u32) -> Option<Vec<String>> {
    #[repr(C)]
    struct UnicodeString {
        length: u16,
        maximum_length: u16,
        buffer: *const u16,
    }
    #[link(name = "kernel32")]
    unsafe extern "system" {
        fn OpenProcess(access: u32, inherit_handle: i32, pid: u32) -> isize;
        fn CloseHandle(h_object: isize) -> i32;
        fn LocalFree(mem: *mut *mut u16) -> isize;
    }
    #[link(name = "ntdll")]
    unsafe extern "system" {
        fn NtQueryInformationProcess(
            process: isize,
            class: u32,
            info: *mut u64,
            len: u32,
            return_len: *mut u32,
        ) -> i32;
    }
    #[link(name = "shell32")]
    unsafe extern "system" {
        fn CommandLineToArgvW(cmd_line: *const u16, num_args: *mut i32) -> *mut *mut u16;
    }
    const PROCESS_QUERY_LIMITED_INFORMATION: u32 = 0x1000;
    const PROCESS_COMMAND_LINE_INFORMATION: u32 = 60;

    // The result is a UNICODE_STRING followed by its text, in one buffer.
    let buf = unsafe {
        let process = OpenProcess(PROCESS_QUERY_LIMITED_INFORMATION, 0, pid);
        if process == 0 {
            return None;
        }
        let mut len = 0u32;
        NtQueryInformationProcess(
            process,
            PROCESS_COMMAND_LINE_INFORMATION,
            std::ptr::null_mut(),
            0,
            &mut len,
        );
        let mut buf = vec![0u64; (len as usize).div_ceil(8)];
        let status = NtQueryInformationProcess(
            process,
            PROCESS_COMMAND_LINE_INFORMATION,
            buf.as_mut_ptr(),
            len,
            &mut len,
        );
        CloseHandle(process);
        if status < 0 || buf.len() * 8 < std::mem::size_of::<UnicodeString>() {
            return None;
        }
        buf
    };
    unsafe {
        let text = &*buf.as_ptr().cast::<UnicodeString>();
        if text.length == 0 {
            return None;
        }
        let mut line = std::slice::from_raw_parts(text.buffer, text.length as usize / 2).to_vec();
        line.push(0);
        let mut count = 0;
        let argv = CommandLineToArgvW(line.as_ptr(), &mut count);
        if argv.is_null() {
            return None;
        }
        let args = std::slice::from_raw_parts(argv, count as usize)
            .iter()
            .map(|&arg| {
                let len = (0..).take_while(|&i| *arg.add(i) != 0).count();
                String::from_utf16_lossy(std::slice::from_raw_parts(arg, len))
            })
            .collect();
        LocalFree(argv);
        Some(args)
    }
}

/// Lists any `claude`, `codex`, or `agy` processes running as descendants of `root_pid`.
pub fn child_helpers(root_pid: u32) -> Vec<DetectedHelper> {
    if root_pid == 0 {
        return Vec::new();
    }
    #[cfg(target_os = "linux")]
    {
        let Ok(rd) = std::fs::read_dir("/proc") else {
            return Vec::new();
        };
        let mut edges = Vec::new();
        for entry in rd.flatten() {
            let Some(pid) = entry
                .file_name()
                .to_str()
                .and_then(|s| s.parse::<u32>().ok())
            else {
                continue;
            };
            let Ok(stat) = std::fs::read_to_string(entry.path().join("stat")) else {
                continue;
            };
            if let Some((_, after)) = stat.rsplit_once(')') {
                let mut parts = after.split_whitespace();
                let _state = parts.next();
                if let Some(ppid) = parts.next().and_then(|s| s.parse::<u32>().ok()) {
                    edges.push((pid, ppid));
                }
            }
        }
        let mut out = Vec::new();
        let own = |pid: u32| {
            std::fs::read_to_string(format!("/proc/{pid}/comm"))
                .is_ok_and(|name| is_simplecoding(&name))
        };
        for pid in descendants(root_pid, &edges, own) {
            let Ok(bytes) = std::fs::read(format!("/proc/{pid}/cmdline")) else {
                continue;
            };
            let args: Vec<String> = bytes
                .split(|&b| b == 0)
                .filter(|s| !s.is_empty())
                .map(|s| String::from_utf8_lossy(s).into_owned())
                .collect();
            if let Some((provider, goal)) = parse_helper_cmdline(&args) {
                out.push(DetectedHelper {
                    pid,
                    provider,
                    goal,
                });
            }
        }
        out
    }
    #[cfg(target_os = "macos")]
    {
        let Ok(output) = Command::new("ps")
            .args(["-eo", "pid=,ppid=,args="])
            .output()
        else {
            return Vec::new();
        };
        if !output.status.success() {
            return Vec::new();
        }
        let text = String::from_utf8_lossy(&output.stdout);
        let mut edges = Vec::new();
        let mut cmdlines = std::collections::HashMap::new();
        for line in text.lines() {
            let mut it = line.split_whitespace();
            let (Some(pid), Some(ppid)) = (
                it.next().and_then(|s| s.parse::<u32>().ok()),
                it.next().and_then(|s| s.parse::<u32>().ok()),
            ) else {
                continue;
            };
            let args: Vec<String> = it.map(str::to_owned).collect();
            edges.push((pid, ppid));
            cmdlines.insert(pid, args);
        }
        // `args` is split on spaces, which paths may contain; `comm` alone is the whole path.
        let own: std::collections::HashSet<u32> = Command::new("ps")
            .args(["-eo", "pid=,comm="])
            .output()
            .map(|o| {
                String::from_utf8_lossy(&o.stdout)
                    .lines()
                    .filter_map(|line| {
                        let (pid, exe) = line.trim_start().split_once(' ')?;
                        is_simplecoding(exe).then(|| pid.parse().ok())?
                    })
                    .collect()
            })
            .unwrap_or_default();
        descendants(root_pid, &edges, |pid| own.contains(&pid))
            .into_iter()
            .filter_map(|pid| {
                let args = cmdlines.get(&pid)?;
                let (provider, goal) = parse_helper_cmdline(args)?;
                Some(DetectedHelper {
                    pid,
                    provider,
                    goal,
                })
            })
            .collect()
    }
    #[cfg(windows)]
    {
        #[repr(C)]
        struct ProcessEntry32W {
            dw_size: u32,
            cnt_usage: u32,
            th32_process_id: u32,
            th32_default_heap_id: usize,
            th32_module_id: u32,
            cnt_threads: u32,
            th32_parent_process_id: u32,
            pc_pri_class_base: i32,
            dw_flags: u32,
            sz_exe_file: [u16; 260],
        }
        #[link(name = "kernel32")]
        unsafe extern "system" {
            fn CreateToolhelp32Snapshot(dw_flags: u32, th32_process_id: u32) -> isize;
            fn Process32FirstW(h_snapshot: isize, lppe: *mut ProcessEntry32W) -> i32;
            fn Process32NextW(h_snapshot: isize, lppe: *mut ProcessEntry32W) -> i32;
            fn CloseHandle(h_object: isize) -> i32;
        }
        const TH32CS_SNAPPROCESS: u32 = 0x0000_0002;
        const INVALID_HANDLE_VALUE: isize = -1;
        let mut edges = Vec::new();
        let mut names = std::collections::HashMap::new();
        unsafe {
            let snap = CreateToolhelp32Snapshot(TH32CS_SNAPPROCESS, 0);
            if snap == INVALID_HANDLE_VALUE || snap == 0 {
                return Vec::new();
            }
            let mut entry: ProcessEntry32W = std::mem::zeroed();
            entry.dw_size = std::mem::size_of::<ProcessEntry32W>() as u32;
            if Process32FirstW(snap, &mut entry) != 0 {
                loop {
                    let len = entry
                        .sz_exe_file
                        .iter()
                        .position(|&c| c == 0)
                        .unwrap_or(entry.sz_exe_file.len());
                    let name = String::from_utf16_lossy(&entry.sz_exe_file[..len]);
                    edges.push((entry.th32_process_id, entry.th32_parent_process_id));
                    names.insert(entry.th32_process_id, name);
                    if Process32NextW(snap, &mut entry) == 0 {
                        break;
                    }
                }
            }
            CloseHandle(snap);
        }
        let own = |pid| names.get(&pid).is_some_and(|exe| is_simplecoding(exe));
        descendants(root_pid, &edges, own)
            .into_iter()
            .filter_map(|pid| {
                let exe = names.get(&pid)?;
                // The exe name alone tells whether it is worth reading the arguments.
                let by_name = parse_helper_cmdline(std::slice::from_ref(exe))?;
                let (provider, goal) = match process_args(pid) {
                    Some(mut args) if !args.is_empty() => {
                        args[0].clone_from(exe);
                        parse_helper_cmdline(&args)?
                    }
                    _ => by_name,
                };
                Some(DetectedHelper {
                    pid,
                    provider,
                    goal,
                })
            })
            .collect()
    }
    #[cfg(not(any(target_os = "linux", target_os = "macos", windows)))]
    {
        Vec::new()
    }
}

#[cfg(test)]
mod helper_detect_tests {
    use super::*;

    #[test]
    fn parses_helper_cmdlines_and_ignores_mcp() {
        let args = vec![
            "/usr/local/bin/codex".into(),
            "exec".into(),
            "--full-auto".into(),
            "/tmp/sc5/A.md".into(),
        ];
        assert_eq!(
            parse_helper_cmdline(&args),
            Some((sc_core::Provider::Codex, "/tmp/sc5/A.md".into()))
        );
        let agy = vec!["agy.exe".into(), "-p".into(), "review".into()];
        assert_eq!(
            parse_helper_cmdline(&agy),
            Some((sc_core::Provider::Antigravity, "review".into()))
        );
        let mcp = vec!["claude".into(), "mcp".into(), "list".into()];
        assert_eq!(parse_helper_cmdline(&mcp), None);
        let edges = vec![(10, 1), (20, 10), (30, 20), (40, 2)];
        let mut d = descendants(10, &edges, |_| false);
        d.sort_unstable();
        assert_eq!(d, vec![20, 30]);
    }

    #[test]
    fn does_not_walk_below_simplecoding() {
        // 1: leader, 2: its MCP server, 3: quota probe, 4: shell, 5: helper.
        let edges = [(2, 1), (3, 2), (4, 1), (5, 4)];
        let names = ["claude", "simplecoding-mcp", "agy", "bash", "codex"];
        let walk = |root| {
            let mut d = descendants(root, &edges, |pid| is_simplecoding(names[pid as usize - 1]));
            d.sort_unstable();
            d
        };
        assert_eq!(walk(1), [2, 4, 5]);
        // The root is walked even when it is SimpleCoding.
        assert_eq!(walk(2), [3]);
        assert!(is_simplecoding("/opt/Simple Coding/SimpleCoding"));
        assert!(is_simplecoding("simplecoding.exe"));
        assert!(!is_simplecoding("/home/me/simplecoding/bin/claude"));
    }

    #[cfg(windows)]
    #[test]
    fn reads_the_arguments_of_a_child_process() {
        // `pause` waits for stdin, so the child lives until it is killed.
        let mut cmd = Command::new("cmd");
        cmd.args(["/d", "/c", "pause", "two words", "åäö"])
            .stdin(Stdio::piped())
            .stdout(Stdio::null());
        hide_console(&mut cmd);
        let mut child = cmd.spawn().unwrap();
        let args = process_args(child.id());
        let _ = child.kill();
        let _ = child.wait();
        let args = args.expect("command line");
        assert_eq!(args[1..], ["/d", "/c", "pause", "two words", "åäö"]);
    }
}

#[cfg(all(test, unix))]
mod tests {
    use super::*;
    use crate::parse::ClaudeParser;
    use std::time::{Duration, Instant};

    fn sh(script: &str) -> Command {
        let program = Program {
            path: "/bin/sh".into(),
            prefix_args: vec![],
        };
        let spec = CommandSpec::new("sh", vec!["-c".into(), script.into()]);
        command(&program, &spec, Path::new("/"))
    }

    #[test]
    fn a_detected_helpers_task_is_timed_in_milliseconds() {
        let helper = DetectedHelper {
            pid: 7,
            provider: sc_core::Provider::Codex,
            goal: "look around".into(),
        };
        let before = sc_core::now_millis();
        let task = helper.task(Uuid::nil(), Uuid::nil(), "/repo");
        assert!((before..=sc_core::now_millis()).contains(&task.created_at));
        assert_eq!(task.updated_at, task.created_at);
    }

    #[test]
    fn claude_json_lines_and_eof_after_result() {
        let dir = tempfile::tempdir().unwrap();
        let mut cmd = sh(r#"
            IFS= read -r first
            IFS= read -r second
            printf '%s\n' "$first" "$second" > prompts
            echo '{"type":"result","is_error":false,"usage":{}}'
            if read -r extra; then exit 1; fi
        "#);
        cmd.current_dir(dir.path());
        let (tx, rx) = mpsc::channel();
        let handle = spawn_input(
            cmd,
            Box::new(ClaudeParser::default()),
            Permissions::default(),
            Some("first\nline"),
            &[],
            None,
            move |out| {
                if let RunOutput::Exit(status) = out {
                    tx.send(status).unwrap();
                }
            },
        )
        .unwrap();
        assert!(handle.inject("Also say \"BANANA\""));
        assert_eq!(
            rx.recv_timeout(Duration::from_secs(5)).unwrap(),
            RunStatus::Done
        );
        assert!(!handle.inject("too late"));
        let lines: Vec<serde_json::Value> = std::fs::read_to_string(dir.path().join("prompts"))
            .unwrap()
            .lines()
            .map(|s| serde_json::from_str(s).unwrap())
            .collect();
        assert_eq!(
            lines,
            ["first\nline", "Also say \"BANANA\""].map(
                |text| serde_json::json!({"type":"user","message":{"role":"user","content":text}})
            )
        );
    }

    /// Kör `script` med ett inlagt meddelande och samlar det köraren rapporterar.
    fn queued_run(script: &str) -> (Vec<String>, Uuid) {
        let (tx, rx) = mpsc::channel();
        let permissions = Permissions {
            echo_timeout: Duration::from_millis(500),
            ..Default::default()
        };
        let id = Uuid::new_v4();
        let handle = spawn_input(
            sh(&script.replace("ID", &id.to_string())),
            Box::new(ClaudeParser::default()),
            permissions,
            Some("go"),
            &[],
            None,
            move |out| {
                let _ = tx.send(out);
            },
        )
        .unwrap();
        assert!(handle.inject_queued(id, "more"));
        let mut seen = Vec::new();
        loop {
            match rx.recv_timeout(Duration::from_secs(5)).unwrap() {
                RunOutput::Delivered(got) => {
                    assert_eq!(got, id);
                    seen.push("delivered".into());
                }
                RunOutput::Event(AgentEvent::Finished { .. }) => seen.push("result".into()),
                RunOutput::Exit(status) => {
                    seen.push(format!("{status:?}"));
                    break;
                }
                _ => {}
            }
        }
        assert!(!handle.inject_queued(Uuid::new_v4(), "too late"));
        (seen, id)
    }

    const RESULT: &str = r#"echo '{"type":"result","is_error":false,"usage":{}}'"#;
    const ECHO: &str = r#"echo '{"type":"user","isReplay":true,"uuid":"ID","message":{"role":"user","content":"more"}}'"#;

    #[test]
    fn stdin_stays_open_until_the_queued_message_is_read() {
        // Skrivet precis före `result`: CLI:t börjar en ny tur i samma process. Tystnaden
        // efter `init` är längre än väntan på ekot.
        let script = format!(
            r#"read -r prompt; read -r more
            case "$more" in *'"uuid":"ID"'*) ;; *) exit 1;; esac
            {RESULT}
            echo '{{"type":"system","subtype":"init","session_id":"s"}}'
            read -r settings
            sleep 1
            {ECHO}
            {RESULT}
            if read -r extra; then exit 1; fi"#
        );
        let (seen, _) = queued_run(&script);
        assert_eq!(seen, ["result", "delivered", "result", "Done"]);
    }

    #[test]
    fn a_cli_that_never_echoes_gets_stdin_closed() {
        let script = format!("read -r a; read -r b; {RESULT}; cat > /dev/null");
        let (seen, _) = queued_run(&script);
        assert_eq!(seen, ["result", "Done"]);
    }

    #[test]
    fn reset_makes_a_running_turn_ask_again() {
        let ask = |id: &str| {
            serde_json::json!({"type":"control_request","request_id":id,
                "request":{"subtype":"can_use_tool","tool_name":"Bash","input":{"command":"ls"}}})
        };
        let script = format!(
            "read -r a; echo '{}'; read -r b; read -r c; echo '{}'; read -r d; echo '{}'",
            ask("one"),
            ask("two"),
            r#"{"type":"result","is_error":false,"usage":{}}"#
        );
        let (tx, rx) = mpsc::channel();
        let permissions = Permissions {
            allowed: vec!["Bash".into()],
            ..Default::default()
        };
        let handle = spawn_input(
            sh(&script),
            Box::new(ClaudeParser::default()),
            permissions,
            Some("go"),
            &[],
            None,
            move |out| {
                let _ = tx.send(out);
            },
        )
        .unwrap();
        let next = || loop {
            match rx.recv_timeout(Duration::from_secs(5)).unwrap() {
                RunOutput::Event(AgentEvent::ApprovalResolved { by, .. }) => break by,
                RunOutput::Event(AgentEvent::ApprovalRequested { .. }) => break "asked".into(),
                RunOutput::Exit(s) => panic!("{s:?}"),
                _ => {}
            }
        };
        assert_eq!(next(), "Chat rule");
        assert!(handle.has_allowed() && handle.allows("Bash"));
        handle.reset_allowed();
        assert!(!handle.has_allowed() && !handle.allows("Bash"));
        assert!(handle.inject("continue"));
        assert_eq!(next(), "asked");
        assert!(handle.answer(
            sc_core::ApprovalAnswer::new("two".into(), true, false),
            "User"
        ));
        assert_eq!(next(), "User");
    }

    #[test]
    fn a_plan_waits_for_the_user_despite_rules_and_then_uses_them() {
        let ask = |id: &str, tool: &str, input: &str| {
            format!(
                r#"echo '{{"type":"control_request","request_id":"{id}","request":{{"subtype":"can_use_tool","tool_name":"{tool}","input":{input}}}}}'"#
            )
        };
        let dir = tempfile::tempdir().unwrap();
        // The settings question comes after init; the answers are kept for the asserts.
        let script = format!(
            r#"read -r prompt
echo '{{"type":"system","subtype":"init","session_id":"s"}}'
read -r settings; echo "$settings" >> in
{}
read -r a; echo "$a" >> in
{}
read -r b; echo "$b" >> in
{}
read -r c; echo "$c" >> in
echo '{{"type":"result","is_error":false,"usage":{{}}}}'"#,
            ask("bash", "Bash", r#"{"command":"ls"}"#),
            ask("plan", "ExitPlanMode", r##"{"plan":"# P"}"##),
            ask("again", "Bash", r#"{"command":"ls"}"#),
        );
        let mut cmd = sh(&script);
        cmd.current_dir(dir.path());
        let (tx, rx) = mpsc::channel();
        let handle = spawn_input(
            cmd,
            Box::new(ClaudeParser::default()),
            Permissions {
                allowed: vec!["Bash".into(), "ExitPlanMode".into()],
                ..Default::default()
            },
            Some("go"),
            &[],
            Some(PlanRun {
                full_access: true,
                delegation: false,
            }),
            move |out| {
                let _ = tx.send(out);
            },
        )
        .unwrap();
        let mut asked = Vec::new();
        let mut answered = Vec::new();
        loop {
            match rx.recv_timeout(Duration::from_secs(5)).unwrap() {
                RunOutput::Event(AgentEvent::ApprovalRequested { request }) => {
                    assert_eq!(handle.asks_plan(&request.id), request.is_plan());
                    asked.push(request.id.clone());
                    assert!(handle.has_allowed());
                    assert!(handle.answer(
                        sc_core::ApprovalAnswer::new(request.id, true, false),
                        "User"
                    ));
                }
                RunOutput::Event(AgentEvent::ApprovalResolved { by, .. }) => answered.push(by),
                RunOutput::Exit(status) => {
                    assert_eq!(status, RunStatus::Done);
                    break;
                }
                _ => {}
            }
        }
        assert_eq!(asked, ["bash", "plan"]);
        assert_eq!(answered, ["User", "User", "Chat rule"]);
        let input = std::fs::read_to_string(dir.path().join("in")).unwrap();
        assert!(
            input.lines().next().unwrap().contains("get_settings"),
            "{input}"
        );
        assert!(input.lines().nth(2).unwrap().contains("bypassPermissions"));
        assert!(!input.lines().nth(3).unwrap().contains("updatedPermissions"));
    }

    #[test]
    fn streams_events_and_reports_done() {
        let (events, status) = run_to_end(
            sh(r#"echo '{"type":"system","subtype":"init","session_id":"s1"}'; echo '{"type":"result","is_error":false,"usage":{}}'"#),
            Box::new(ClaudeParser::default()),
        )
        .unwrap();
        assert_eq!(status, RunStatus::Done);
        assert_eq!(
            events[0],
            AgentEvent::Started {
                conversation_id: "s1".into()
            }
        );
    }

    #[test]
    fn failing_process_reports_stderr() {
        let (events, status) = run_to_end(
            sh("echo 'trasigt' >&2; exit 3"),
            Box::new(ClaudeParser::default()),
        )
        .unwrap();
        assert_eq!(status, RunStatus::Error);
        assert!(events.iter().any(
            |e| matches!(e, AgentEvent::Error { message, .. } if message.contains("trasigt"))
        ));
    }

    #[test]
    fn cancel_kills_the_whole_process_tree() {
        let marker = std::env::temp_dir().join(format!("sc-kill-{}", uuid::Uuid::new_v4()));
        // Barnprocessen skulle skriva markören efter 3 s om den överlevde.
        let script = format!("(sleep 3; touch {}) & sleep 30", marker.display());
        let (tx, rx) = mpsc::channel();
        let handle = spawn(sh(&script), Box::new(ClaudeParser::default()), move |o| {
            let _ = tx.send(o);
        })
        .unwrap();
        std::thread::sleep(Duration::from_millis(200));
        let start = Instant::now();
        handle.cancel();
        let status = loop {
            if let RunOutput::Exit(s) = rx.recv_timeout(Duration::from_secs(10)).unwrap() {
                break s;
            }
        };
        assert_eq!(status, RunStatus::Cancelled);
        assert!(start.elapsed() < Duration::from_secs(5));
        std::thread::sleep(Duration::from_secs(4));
        assert!(!marker.exists(), "barnprocessen överlevde stopp");
    }
}
