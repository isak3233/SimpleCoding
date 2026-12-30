use super::Daemon;
use anyhow::{Context, Result, ensure};
use sc_core::protocol::{ServerMsg, UpdateAction, UpdateState as State, UpdateStatus};
use std::{
    fs,
    path::{Path, PathBuf},
    process::Command,
    sync::{Arc, Mutex},
    time::{Duration, Instant},
};

const VERSION: &str = env!("CARGO_PKG_VERSION");
const NAMES: [&str; 3] = [
    "simplecoding-daemon",
    "simplecoding-server",
    "simplecoding-mcp",
];
const PERIOD: Duration = Duration::from_secs(6 * 3600);
/// Longer than the health check: after this the transient unit has died or hung.
pub(super) const WATCHDOG: Duration = Duration::from_secs(180);

fn stuck() -> String {
    format!("Update failed: the restart did not finish. VM service {VERSION} is running.")
}

struct Job {
    status: UpdateStatus,
    generation: u64,
    checked: Option<Instant>,
    install: bool,
    automatic_job: bool,
}

pub(super) struct Updater {
    data: PathBuf,
    health_lock: Mutex<Option<fs::File>>,
    worker: Mutex<()>,
    job: Mutex<Job>,
}
impl Updater {
    pub fn new(data: &Path) -> Self {
        let automatic = fs::read(data.join("automatic-update")).ok().as_deref() == Some(b"on");
        let rollback = fs::read_to_string(data.join("update-rollback")).ok();
        let health_lock = fs::File::open(data.join("update-health.lock"))
            .ok()
            .filter(|f| matches!(f.try_lock(), Err(fs::TryLockError::WouldBlock)));
        let probation = health_lock.is_some();
        Self {
            data: data.into(),
            health_lock: Mutex::new(health_lock),
            worker: Mutex::new(()),
            job: Mutex::new(Job {
                status: UpdateStatus {
                    running: VERSION.into(),
                    latest: rollback.clone().unwrap_or_default(),
                    state: if probation {
                        State::Restarting
                    } else if rollback.is_some() {
                        State::Failed
                    } else {
                        State::Idle
                    },
                    message: if probation {
                        "Restarting…".into()
                    } else if rollback.is_some() {
                        format!("Update failed, went back to {VERSION}")
                    } else {
                        String::new()
                    },
                    automatic,
                    supported: probation,
                },
                generation: 0,
                checked: None,
                install: false,
                automatic_job: false,
            }),
        }
    }
    pub fn restarting(&self) -> bool {
        self.job.lock().unwrap().status.state == State::Restarting
    }
}

fn installation() -> Result<PathBuf> {
    ensure!(
        cfg!(target_os = "linux"),
        "VM updates require the Linux systemd user services."
    );
    ensure!(
        fs::read_to_string("/proc/self/cgroup")
            .unwrap_or_default()
            .lines()
            .any(|line| line.ends_with("/simplecoding-daemon.service")),
        "VM updates require simplecoding-daemon.service running under systemd --user."
    );
    let dir = sc_core::config::home_dir()
        .context("Missing home directory")?
        .join(".local/bin");
    for name in &NAMES[..2] {
        let out = Command::new("systemctl")
            .args([
                "--user",
                "show",
                "--property=MainPID",
                "--value",
                &format!("{name}.service"),
            ])
            .output()
            .context("VM updates require systemctl and the systemd user services")?;
        let pid = String::from_utf8_lossy(&out.stdout)
            .trim()
            .parse::<u32>()
            .unwrap_or(0);
        ensure!(
            out.status.success()
                && pid > 0
                && (*name != NAMES[0] || pid == std::process::id())
                && fs::read_link(format!("/proc/{pid}/exe")).ok() == Some(dir.join(name)),
            "VM updates require simplecoding-daemon.service and simplecoding-server.service running from ~/.local/bin."
        );
    }
    // Fail now rather than after the binaries have been replaced.
    require_tools(&["flock", "systemd-run", "timeout"])?;
    Ok(dir)
}
fn require_tools(tools: &[&str]) -> Result<()> {
    for tool in tools {
        Command::new(tool)
            .arg("--version")
            .output()
            .with_context(|| format!("VM updates require {tool}. Install it on the VM."))?;
    }
    Ok(())
}
fn asset() -> Result<&'static str> {
    match std::env::consts::ARCH {
        "x86_64" => Ok("simplecoding-vm-linux-x64.tar.gz"),
        "aarch64" => Ok("simplecoding-vm-linux-arm64.tar.gz"),
        _ => anyhow::bail!("Unsupported VM architecture"),
    }
}

fn extract(reader: impl std::io::Read, dir: &Path) -> Result<()> {
    let mut archive = tar::Archive::new(flate2::read::GzDecoder::new(reader));
    for entry in archive.entries()?.raw(true) {
        let mut entry = entry?;
        let name = NAMES
            .iter()
            .find(|name| name.as_bytes() == entry.path_bytes().as_ref())
            .context("Unexpected archive path")?;
        ensure!(
            entry.header().entry_type() == tar::EntryType::Regular,
            "Expected regular file {name}"
        );
        let mut out = fs::File::create_new(dir.join(name))?;
        std::io::copy(&mut entry, &mut out)?;
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            out.set_permissions(fs::Permissions::from_mode(0o700))?;
        }
    }
    for name in &NAMES[..2] {
        ensure!(dir.join(name).is_file(), "Missing {name}");
    }
    Ok(())
}

fn prepare(release: &sc_adapters::release::Release, dir: &Path) -> Result<tempfile::TempDir> {
    let stage = sc_adapters::release::staging_dir(dir)?;
    let archive = stage.path().join("release.tar.gz");
    release.download(VERSION, asset()?, &archive)?;
    extract(fs::File::open(archive)?, stage.path())?;
    ensure!(
        !dir.join(NAMES[2]).exists() || stage.path().join(NAMES[2]).is_file(),
        "Release is missing the installed MCP binary"
    );
    for name in &NAMES[..2] {
        let out = Command::new("timeout")
            .args(["-k", "1", "5"])
            .arg(stage.path().join(name))
            .arg("--version")
            .output()?;
        ensure!(
            out.status.success()
                && String::from_utf8(out.stdout)?.trim() == release.tag.trim_start_matches('v'),
            "Unexpected {name} version"
        );
    }
    fs::write(
        stage.path().join("restart.sh"),
        include_str!("restart-update.sh"),
    )?;
    Ok(stage)
}
fn launch(
    mut systemd_run: Command,
    stage: &Path,
    bin: &Path,
    data: &Path,
    version: &str,
) -> std::io::Result<std::process::Output> {
    systemd_run
        .args(["--user", "--collect", "/bin/sh"])
        .arg(stage.join("restart.sh"))
        .arg(stage)
        .arg(bin)
        .arg(data)
        .arg(version)
        .output()
}
impl Daemon {
    /// The transient unit holds this lock across the stability check and rollback.
    /// Queue incoming work until the surviving service can safely resume it.
    pub(super) fn await_health_check(self: &Arc<Self>, limit: Duration) -> bool {
        let Some(file) = self.updater.health_lock.lock().unwrap().take() else {
            return false;
        };
        let d = self.clone();
        std::thread::spawn(move || {
            let start = Instant::now();
            let mut hung = false;
            while !hung && file.try_lock().is_err() {
                std::thread::sleep(limit.min(Duration::from_millis(200)));
                hung = start.elapsed() >= limit;
            }
            drop(file);
            let mut runs = d.runs.lock().unwrap();
            {
                let mut j = d.updater.job.lock().unwrap();
                if hung {
                    j.status.state = State::Failed;
                    j.status.message = stuck();
                } else if let Ok(version) =
                    fs::read_to_string(d.updater.data.join("update-rollback"))
                {
                    j.status.state = State::Failed;
                    j.status.latest = version;
                    j.status.message = format!("Update failed, went back to {VERSION}");
                } else {
                    j.status.state = State::Idle;
                    j.status.latest = VERSION.into();
                    j.status.message.clear();
                }
                j.status.supported = true;
                j.checked = Some(Instant::now());
                d.publish_update(&j);
            }
            if let Err(e) = d.resume_update_starts(&mut runs) {
                eprintln!("VM update: {e}");
            }
            drop(runs);
            d.resume();
        });
        true
    }
    /// The old daemon survived its own restart request: take up work again, so that
    /// it does not refuse turns forever. Resuming also removes the update_resume row.
    fn watch_restart(self: &Arc<Self>, limit: Duration) {
        if !self.updater.restarting() {
            return;
        }
        std::thread::sleep(limit);
        {
            let mut j = self.updater.job.lock().unwrap();
            j.status.state = State::Failed;
            j.status.message = stuck();
            j.checked = Some(Instant::now());
            self.publish_update(&j);
        }
        self.resume();
    }
    fn publish_update(&self, job: &Job) {
        let _ = self.tx.send(ServerMsg::VmUpdate {
            status: job.status.clone(),
        });
    }
    pub fn schedule_updates(self: &Arc<Self>) {
        // This is invoked by the service entry point, never by in-process daemon fixtures.
        let support = installation().and_then(|_| asset());
        {
            let mut j = self.updater.job.lock().unwrap();
            j.status.supported = support.is_ok();
            if let Err(e) = support
                && j.status.state == State::Idle
            {
                j.status.state = State::Failed;
                j.status.message = e.to_string();
            }
        }
        let weak = Arc::downgrade(self);
        std::thread::spawn(move || {
            std::thread::sleep(Duration::from_secs(180));
            while let Some(d) = weak.upgrade() {
                if d.updater.job.lock().unwrap().status.automatic {
                    d.check_release(true, true);
                }
                drop(d);
                std::thread::sleep(PERIOD);
            }
        });
    }
    pub(super) fn update_request(self: &Arc<Self>, action: UpdateAction) {
        let mut j = self.updater.job.lock().unwrap();
        match action {
            UpdateAction::Automatic(_) if !j.status.supported => {}
            UpdateAction::Automatic(on) => {
                match sc_core::private::write(
                    &self.updater.data.join("automatic-update"),
                    if on { "on" } else { "off" },
                ) {
                    Ok(()) => j.status.automatic = on,
                    Err(e) => j.status.message = e.to_string(),
                }
                if !on
                    && j.automatic_job
                    && matches!(
                        j.status.state,
                        State::Checking | State::Waiting | State::Downloading
                    )
                {
                    j.generation += 1;
                    j.status.state = State::Idle;
                    j.status.message.clear();
                    j.checked = None;
                }
            }
            UpdateAction::Cancel if j.status.state == State::Waiting => {
                j.generation += 1;
                j.status.state = State::Available;
                j.status.message = "Update cancelled.".into();
            }
            UpdateAction::Status | UpdateAction::Install => {
                drop(j);
                self.check_release(action == UpdateAction::Install, false);
                return;
            }
            _ => {}
        }
        self.publish_update(&j);
    }
    fn check_release(self: &Arc<Self>, install: bool, automatic: bool) {
        let mut j = self.updater.job.lock().unwrap();
        if automatic && !j.status.automatic {
            return;
        }
        if matches!(
            j.status.state,
            State::Checking | State::Waiting | State::Downloading | State::Restarting
        ) || (!install
            && j.checked
                .is_some_and(|t| t.elapsed() < Duration::from_secs(300)))
        {
            if install && j.status.state == State::Checking {
                j.install = true;
                j.automatic_job = automatic;
            }
            self.publish_update(&j);
            return;
        }
        j.generation += 1;
        let generation = j.generation;
        j.install = install;
        j.automatic_job = automatic;
        j.status.state = State::Checking;
        j.status.message = "Checking for updates…".into();
        self.publish_update(&j);
        let d = self.clone();
        std::thread::spawn(move || {
            if let Err(e) = d.update_worker(generation) {
                let mut j = d.updater.job.lock().unwrap();
                if j.generation == generation {
                    j.status.state = State::Failed;
                    j.status.message = format!("{e:#}");
                    j.checked = Some(Instant::now());
                    d.publish_update(&j);
                }
            }
            d.watch_restart(WATCHDOG);
        });
    }
    fn update_worker(&self, generation: u64) -> Result<()> {
        let _worker = self.updater.worker.lock().unwrap();
        if self.updater.job.lock().unwrap().generation != generation {
            return Ok(());
        }
        let installation = installation().and_then(|dir| asset().map(|_| dir));
        self.updater.job.lock().unwrap().status.supported = installation.is_ok();
        let dir = installation?;
        let rollback = fs::read_to_string(self.updater.data.join("update-rollback")).ok();
        let mut release = sc_adapters::release::latest().map_err(|e| {
            if rollback.is_some() {
                anyhow::anyhow!(
                    "Update failed, went back to {VERSION}. Could not check releases: {e}"
                )
            } else {
                e
            }
        })?;
        let version = release.tag.trim_start_matches('v');
        {
            let mut j = self.updater.job.lock().unwrap();
            if j.generation != generation {
                return Ok(());
            }
            j.checked = Some(Instant::now());
            j.status.latest = version.into();
            let newer = sc_adapters::release::newer(version, VERSION);
            if rollback.as_deref() == Some(version) && (!j.install || j.automatic_job) {
                anyhow::bail!("Update failed, went back to {VERSION}");
            }
            if !newer || !j.install {
                j.status.state = if newer { State::Available } else { State::Idle };
                j.status.message.clear();
                self.publish_update(&j);
                return Ok(());
            }
        }
        self.install_when_idle(
            generation,
            |waited| {
                if waited {
                    // Chats can keep an update waiting across several releases.
                    release = sc_adapters::release::latest()?;
                    let version = release.tag.trim_start_matches('v');
                    let mut j = self.updater.job.lock().unwrap();
                    ensure!(
                        rollback.as_deref() != Some(version) || !j.automatic_job,
                        "Update failed, went back to {VERSION}"
                    );
                    j.status.latest = version.into();
                    self.publish_update(&j);
                }
                prepare(&release, &dir)
            },
            |stage, version| {
                let out = launch(
                    Command::new("systemd-run"),
                    stage,
                    &dir,
                    &self.updater.data,
                    version,
                )?;
                ensure!(
                    out.status.success(),
                    "Could not schedule VM restart: {}",
                    String::from_utf8_lossy(&out.stderr)
                );
                Ok(())
            },
        )
    }

    fn install_when_idle(
        &self,
        generation: u64,
        mut prepare: impl FnMut(bool) -> Result<tempfile::TempDir>,
        restart: impl Fn(&Path, &str) -> Result<()>,
    ) -> Result<()> {
        let mut staged = None;
        let mut waited = false;
        loop {
            let runs = self.runs.lock().unwrap();
            let mut j = self.updater.job.lock().unwrap();
            if j.generation != generation {
                return Ok(());
            }
            // All paths starting turns hold runs. Recheck after the download, then
            // keep the lock until the transient unit has accepted the handover.
            let idle =
                runs.is_empty() && self.helpers.lock().unwrap().is_empty() && self.update_idle()?;
            if !idle {
                if j.status.state != State::Waiting {
                    j.status.state = State::Waiting;
                    j.status.message = "Waiting for chats…".into();
                    self.publish_update(&j);
                }
                drop(j);
                drop(runs);
                staged = None;
                waited = true;
                std::thread::sleep(Duration::from_secs(1));
            } else if let Some(stage) = staged.take() {
                let stage: tempfile::TempDir = stage;
                self.log
                    .lock()
                    .unwrap()
                    .0
                    .execute("INSERT OR REPLACE INTO update_resume VALUES (1)", [])?;
                j.status.state = State::Restarting;
                j.status.message = "Restarting…".into();
                self.publish_update(&j);
                if let Err(e) = restart(stage.path(), &j.status.latest) {
                    j.status.state = State::Failed;
                    self.log
                        .lock()
                        .unwrap()
                        .0
                        .execute("DELETE FROM update_resume", [])?;
                    return Err(e);
                }
                let _ = stage.keep();
                return Ok(());
            } else {
                j.status.state = State::Downloading;
                j.status.message = "Downloading…".into();
                self.publish_update(&j);
                drop(j);
                drop(runs);
                staged = Some(prepare(waited)?);
            }
        }
    }
    fn update_idle(&self) -> Result<bool> {
        let store = sc_store::Store::open(&self.db_path)?;
        let until = sc_core::now() + 120;
        if store.has_task_requests()?
            || !store.due_wakeups(until)?.is_empty()
            || store
                .all_pending_quota_safety()?
                .iter()
                .any(|(_, q)| q.next_at <= until)
        {
            return Ok(false);
        }
        let log = self.log.lock().unwrap();
        // Pågående hjälpagenter (även när ledaren är ledig) blockerar omstart.
        if store
            .task_counts()?
            .iter()
            .any(|(&leader, &(_, running))| running > 0 && !log.is_deleted(leader))
        {
            return Ok(false);
        }
        // Levererbara hjälparrapporter blockerar omstart; kvotstoppade rapporter blockerar inte.
        for (leader, _) in store.due_task_reports(until)? {
            if matches!(
                self.auto_target(&store, &log, leader),
                super::wakeups::AutoTarget::Ready(_)
            ) && !self.is_quota_stopped(&store, leader)
            {
                return Ok(false);
            }
        }
        for id in log.queued_sessions()? {
            // A helper's leftover queue is never sent by itself, so it must not block.
            if store.task(id)?.is_none()
                && !log.is_paused(id)?
                && !log.queue(id)?.is_empty()
                && log.template(id)?.is_some()
            {
                return Ok(false);
            }
        }
        Ok(true)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use sc_core::protocol::RunSpec;
    use uuid::Uuid;

    #[test]
    fn automatic_is_opt_in_and_only_waiting_jobs_can_be_cancelled() {
        let dir = tempfile::tempdir().unwrap();
        let d = Daemon::new(dir.path(), None).unwrap();
        assert!(!d.updater.job.lock().unwrap().status.automatic);
        {
            let mut j = d.updater.job.lock().unwrap();
            j.status.supported = true;
            j.status.state = State::Waiting;
        }
        d.update_request(UpdateAction::Automatic(true));
        assert!(
            Updater::new(dir.path())
                .job
                .lock()
                .unwrap()
                .status
                .automatic
        );
        d.update_request(UpdateAction::Cancel);
        assert_eq!(d.updater.job.lock().unwrap().status.state, State::Available);
        d.update_request(UpdateAction::Automatic(false));
        assert!(
            !Updater::new(dir.path())
                .job
                .lock()
                .unwrap()
                .status
                .automatic
        );
    }

    #[test]
    fn archive_only_accepts_named_regular_files() {
        fn unpack(entries: &[(&str, tar::EntryType)]) -> Result<()> {
            let temp = tempfile::tempdir()?;
            let mut ar = tar::Builder::new(flate2::write::GzEncoder::new(
                Vec::new(),
                flate2::Compression::fast(),
            ));
            for &(path, kind) in entries {
                let mut h = tar::Header::new_gnu();
                h.set_size(1);
                h.set_entry_type(kind);
                h.as_mut_bytes()[..path.len()].copy_from_slice(path.as_bytes());
                h.set_cksum();
                ar.append(&h, &b"x"[..])?;
            }
            extract(&ar.into_inner()?.finish()?[..], temp.path())
        }
        use tar::EntryType::{Link, Regular, Symlink};
        let files = [(NAMES[0], Regular), (NAMES[1], Regular)];
        unpack(&files).unwrap();
        for entry in [
            ("../escape", Regular),
            ("/absolute", Regular),
            ("dir/file", Regular),
            ("unexpected", Regular),
            (NAMES[2], Link),
            (NAMES[2], Symlink),
            files[0],
        ] {
            let mut archive = files.to_vec();
            archive.push(entry);
            assert!(unpack(&archive).is_err(), "{entry:?}");
        }
    }

    #[test]
    fn only_queues_that_will_be_sent_delay_an_update() {
        let temp = tempfile::tempdir().unwrap();
        let d = Daemon::new(temp.path(), None).unwrap();
        let run: RunSpec = serde_json::from_value(serde_json::json!({
            "session_id": Uuid::new_v4(), "provider": "claude", "workdir": "/test",
            "prompt": "first", "delegation": false, "yolo": false
        }))
        .unwrap();
        let id = run.session_id;
        d.log.lock().unwrap().record_start(&run).unwrap();
        assert!(d.update_idle().unwrap());
        let mut queue = sc_core::queue::Queue::default();
        queue.add("next".into(), sc_core::queue::Source::User);
        d.save(id, queue).unwrap();
        assert!(!d.update_idle().unwrap());
        // The same queue on a helper is never sent by itself.
        let store = sc_store::Store::open(&d.db_path).unwrap();
        let project = sc_core::Project::new("/test", sc_core::Target::Local);
        store.upsert_project(&project).unwrap();
        let leader = sc_core::Session::new(&project, sc_core::Provider::Claude);
        store.upsert_session(&leader).unwrap();
        store
            .upsert_task(&sc_core::Task {
                id,
                session_id: leader.id,
                provider: sc_core::Provider::Claude,
                model: None,
                prompt: "helper".into(),
                workdir: "/test".into(),
                worktree: None,
                status: sc_core::RunStatus::Done,
                result: String::new(),
                log: String::new(),
                created_at: 1,
                updated_at: 1,
            })
            .unwrap();
        assert!(d.update_idle().unwrap());
    }

    #[test]
    fn a_question_is_unanswered_until_the_user_writes() {
        let temp = tempfile::tempdir().unwrap();
        let d = Daemon::new(temp.path(), None).unwrap();
        let id = Uuid::new_v4();
        let say = |event: sc_core::AgentEvent| {
            d.emit(id, sc_core::Provider::Claude, |seq| ServerMsg::Event {
                at: 100,
                session_id: id,
                seq,
                event,
            });
        };
        let since = || d.log.lock().unwrap().unanswered_since(id);
        assert_eq!(since(), None);
        say(sc_core::AgentEvent::Text {
            text: "Which one?\n```questions\n[]\n```".into(),
        });
        assert_eq!(since(), Some(100));
        say(sc_core::AgentEvent::User {
            sender: None,
            during_work: false,
            text: "The first".into(),
        });
        assert_eq!(since(), None);
        say(sc_core::AgentEvent::Text { text: "OK".into() });
        assert_eq!(since(), None);
    }

    #[test]
    fn running_helpers_and_deliverable_reports_delay_update_but_quota_stop_does_not() {
        let temp = tempfile::tempdir().unwrap();
        let d = Daemon::new(temp.path(), None).unwrap();
        let run: RunSpec = serde_json::from_value(serde_json::json!({
            "session_id": Uuid::new_v4(), "provider": "claude", "workdir": "/test",
            "prompt": "leader", "delegation": true, "yolo": false
        }))
        .unwrap();
        let leader_id = run.session_id;
        d.log.lock().unwrap().record_start(&run).unwrap();
        let store = sc_store::Store::open(&d.db_path).unwrap();
        let project = sc_core::Project::new("/test", sc_core::Target::Local);
        store.upsert_project(&project).unwrap();
        let mut session = sc_core::Session::new(&project, sc_core::Provider::Claude);
        session.id = leader_id;
        store.upsert_session(&session).unwrap();

        let mut task = sc_core::Task {
            id: Uuid::new_v4(),
            session_id: leader_id,
            provider: sc_core::Provider::Codex,
            model: None,
            prompt: "work".into(),
            workdir: "/test".into(),
            worktree: None,
            status: sc_core::RunStatus::Running,
            result: String::new(),
            log: String::new(),
            created_at: 1,
            updated_at: 1,
        };
        store.upsert_task(&task).unwrap();
        store
            .add_task_request(&sc_store::TaskRequest {
                task_id: task.id,
                spec: run.clone(),
                trusted: false,
                timeout: Duration::from_secs(60),
            })
            .unwrap();
        // Pågående hjälpagent blockerar uppdatering även om beställningen tagits bort.
        assert!(!d.update_idle().unwrap());
        store.remove_task_request(task.id).unwrap();
        assert!(!d.update_idle().unwrap());

        // Avslutad hjälpagent med levererbar rapport blockerar uppdatering.
        task.status = sc_core::RunStatus::Done;
        task.result = "ready".into();
        store.upsert_task(&task).unwrap();
        assert!(!d.update_idle().unwrap());

        // Kvotstoppad ledare kan inte ta emot rapporten och får inte blockera uppdatering.
        store
            .set_quota_stop(
                leader_id,
                &sc_store::QuotaStop {
                    provider: sc_core::Provider::Claude,
                    model: None,
                    reset_at: Some(sc_core::now() + 3600),
                },
            )
            .unwrap();
        assert!(d.update_idle().unwrap());

        // Väntande kvotsäkerhetsnät längre bort än 120 s blockerar inte heller.
        store.clear_quota_state(leader_id).unwrap();
        store
            .set_pending_quota_safety(
                leader_id,
                &sc_store::PendingQuotaSafety {
                    provider: sc_core::Provider::Claude,
                    auto_resume: false,
                    turn_limits: Vec::new(),
                    model: None,
                    attempts: 1,
                    next_at: sc_core::now() + 600,
                },
            )
            .unwrap();
        assert!(d.update_idle().unwrap());

        // När kvotläget rensas är rapporten levererbar igen, tills den slutförts.
        store.clear_quota_state(leader_id).unwrap();
        assert!(!d.update_idle().unwrap());
        store.complete_task_reports(&[task.id]).unwrap();
        assert!(d.update_idle().unwrap());
    }

    #[test]
    fn rechecks_idle_under_start_lock_and_queues_incoming_turn() {
        use std::sync::mpsc;
        let temp = tempfile::tempdir().unwrap();
        let d = Daemon::new(temp.path(), None).unwrap();
        let id = Uuid::new_v4();
        let store = sc_store::Store::open(&d.db_path).unwrap();
        let now = sc_core::now();
        store
            .set_wakeup(id, now + 600, "later", "agent", now)
            .unwrap();
        assert!(d.update_idle().unwrap());
        store
            .set_wakeup(id, now + 100, "soon", "quota", now)
            .unwrap();
        assert!(!d.update_idle().unwrap());
        let (waiting, observed) = mpsc::channel();
        let mut status = d.tx.subscribe();
        let watcher = std::thread::spawn(move || {
            while let Ok(msg) = status.blocking_recv() {
                if matches!(msg,ServerMsg::VmUpdate{status} if status.state==State::Waiting) {
                    waiting.send(()).unwrap();
                    break;
                }
            }
        });
        let (launched, launching) = mpsc::channel();
        let (release, allow) = mpsc::channel();
        let worker = d.clone();
        let thread = std::thread::spawn(move || {
            worker.install_when_idle(
                0,
                |waited| {
                    assert!(waited);
                    Ok(tempfile::tempdir_in(&worker.updater.data)?)
                },
                |_, _| {
                    assert!(worker.runs.try_lock().is_err());
                    launched.send(()).unwrap();
                    allow.recv_timeout(Duration::from_secs(5)).unwrap();
                    Ok(())
                },
            )
        });
        observed.recv_timeout(Duration::from_secs(5)).unwrap();
        watcher.join().unwrap();
        store.cancel_wakeup(id).unwrap();
        launching.recv_timeout(Duration::from_secs(5)).unwrap();
        let runner = d.clone();
        let turn = std::thread::spawn(move || {
            let run:RunSpec=serde_json::from_value(serde_json::json!({"session_id":id,"provider":"claude","workdir":"/test","prompt":"after restart","delegation":false,"yolo":false})).unwrap();
            runner.start(run)
        });
        release.send(()).unwrap();
        thread.join().unwrap().unwrap();
        turn.join().unwrap().unwrap();
        assert!(d.running().is_empty());
        let saved: String = d
            .log
            .lock()
            .unwrap()
            .0
            .query_row(
                "SELECT spec FROM update_starts WHERE session_id=?",
                [id.to_string()],
                |r| r.get(0),
            )
            .unwrap();
        assert_eq!(
            serde_json::from_str::<RunSpec>(&saved).unwrap().prompt,
            "after restart"
        );
    }

    #[test]
    fn missing_tools_stop_the_update_before_anything_is_replaced() {
        let error = require_tools(&["sc-no-such-tool"]).unwrap_err();
        assert!(error.to_string().contains("require sc-no-such-tool"));
    }

    #[test]
    fn watchdog_starts_deferred_work_when_the_restart_never_happens() {
        let temp = tempfile::tempdir().unwrap();
        let d = Daemon::new(temp.path(), None).unwrap();
        // Returns at once unless a restart is pending.
        d.watch_restart(Duration::from_secs(3600));
        d.updater.job.lock().unwrap().status.state = State::Restarting;
        d.log
            .lock()
            .unwrap()
            .0
            .execute("INSERT INTO update_resume VALUES (1)", [])
            .unwrap();
        // The missing folder makes the turn fail to start, so no agent ever runs.
        let run: RunSpec = serde_json::from_value(serde_json::json!({
            "session_id": Uuid::new_v4(), "provider": "claude",
            "workdir": temp.path().join("missing"), "prompt": "later",
            "delegation": false, "yolo": false
        }))
        .unwrap();
        d.start(run).unwrap();
        d.watch_restart(Duration::from_millis(10));
        let j = d.updater.job.lock().unwrap();
        assert_eq!(j.status.state, State::Failed);
        assert_eq!(j.status.message, stuck());
        let rows: i64 = d
            .log
            .lock()
            .unwrap()
            .0
            .query_row(
                "SELECT (SELECT count(*) FROM update_starts)+(SELECT count(*) FROM update_resume)",
                [],
                |r| r.get(0),
            )
            .unwrap();
        assert_eq!(rows, 0);
    }

    #[test]
    fn watchdog_ends_a_health_check_that_hangs() {
        let temp = tempfile::tempdir().unwrap();
        let health = fs::File::create(temp.path().join("update-health.lock")).unwrap();
        health.lock().unwrap();
        let d = Daemon::new(temp.path(), None).unwrap();
        assert!(d.await_health_check(Duration::from_millis(10)));
        let deadline = Instant::now() + Duration::from_secs(5);
        while d.updater.restarting() {
            assert!(Instant::now() < deadline);
            std::thread::sleep(Duration::from_millis(10));
        }
        assert_eq!(d.updater.job.lock().unwrap().status.message, stuck());
    }

    #[cfg(unix)]
    #[test]
    fn transient_service_restores_previous_release_on_instability() {
        use std::os::unix::fs::PermissionsExt;
        for fail in [false, true] {
            let temp = tempfile::tempdir().unwrap();
            let root = temp.path();
            let stage = root.join("stage");
            let bin = root.join("bin");
            fs::create_dir(&stage).unwrap();
            fs::create_dir(&bin).unwrap();
            for name in NAMES {
                fs::write(stage.join(name), "new").unwrap();
                fs::write(bin.join(name), "old").unwrap();
            }
            fs::write(stage.join("restart.sh"), include_str!("restart-update.sh")).unwrap();
            let fake = |name: &str, body: &str| {
                let path = bin.join(name);
                fs::write(&path, format!("#!/bin/sh\n{body}\n")).unwrap();
                fs::set_permissions(path, fs::Permissions::from_mode(0o700)).unwrap();
            };
            fake(
                "systemd-run",
                r#"[ "$1 $2" = "--user --collect" ] || exit 1
shift 2
exec "$@""#,
            );
            fake("flock", "exit 0");
            fake("sleep", "exit 0");
            fake(
                "systemctl",
                r#"[ "$1" = "--user" ] || exit 1
case "$2" in
 restart) echo restart >> "$LOG";;
 is-active) [ "$FAIL" = 0 ];;
 show) echo active-unit;;
 *) exit 1;;
esac"#,
            );
            let log = root.join("calls");
            let mut cmd = Command::new(bin.join("systemd-run"));
            cmd.env("PATH", format!("{}:/usr/bin:/bin", bin.display()))
                .env("LOG", &log)
                .env("FAIL", if fail { "1" } else { "0" });
            let result = launch(cmd, &stage, &bin, root, "1.2.3").unwrap();
            assert_eq!(
                result.status.success(),
                !fail,
                "{}",
                String::from_utf8_lossy(&result.stderr)
            );
            assert_eq!(
                fs::read_to_string(log).unwrap().lines().count(),
                if fail { 2 } else { 1 }
            );
            for name in NAMES {
                assert_eq!(
                    fs::read_to_string(bin.join(name)).unwrap(),
                    if fail { "old" } else { "new" }
                );
                if !fail {
                    assert_eq!(
                        fs::read_to_string(bin.join(format!("{name}.old"))).unwrap(),
                        "old"
                    );
                }
            }
            assert_eq!(
                fs::read_to_string(root.join("update-rollback"))
                    .ok()
                    .as_deref(),
                fail.then_some("1.2.3")
            );
        }
    }
}
