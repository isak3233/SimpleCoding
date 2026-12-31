//! Fliken Actions: hämtar körningar i bakgrunden och plattar ut dem till rader.

use super::*;
use sc_core::actions::{Job, Problem, Reply, Request, Run, State};
use std::time::{Duration, Instant};

/// Ett svar som uteblivit så länge väntas inte på längre.
const GIVE_UP: Duration = Duration::from_secs(90);

#[derive(Default)]
pub(crate) struct ActionsUi {
    pub workdir: String,
    pub vm: Option<String>,
    pub runs: Vec<Run>,
    pub loaded: bool,
    pub jobs: HashMap<u64, Vec<Job>>,
    pub open_runs: HashSet<u64>,
    /// Jobb vars läge användaren har bytt. Misslyckade och pågående är annars öppna.
    pub toggled_jobs: HashSet<u64>,
    pub problem: String,
    /// Begäran som väntar på svar, så att en långsam inte skickas två gånger.
    pub pending: Vec<(Request, Instant)>,
    /// Jobbet vars logg visas, och dess namn.
    pub log_job: Option<(u64, u64)>,
    pub log_name: String,
    pub log: String,
    pub log_note: String,
}

impl ActionsUi {
    fn waiting_for(&self, request: Request) -> bool {
        self.pending
            .iter()
            .any(|(r, at)| *r == request && at.elapsed() < GIVE_UP)
    }

    /// Något kan ändras av sig självt, så vyn uppdateras oftare.
    pub fn active(&self) -> bool {
        self.runs
            .iter()
            .any(|r| sc_core::actions::state(&r.status, &r.conclusion).is_active())
    }

    /// En fråga om listan som aldrig fick svar, t.ex. när en VM tappade anslutningen.
    fn give_up(&mut self) {
        if self
            .pending
            .iter()
            .any(|(r, at)| *r == Request::List && at.elapsed() >= GIVE_UP)
        {
            self.loaded = true;
            self.problem = "No answer yet. Press Refresh to try again.".into();
        }
    }

    fn job_open(&self, job: &Job) -> bool {
        let state = sc_core::actions::state(&job.status, &job.conclusion);
        matches!(state, State::Failed | State::Running) != self.toggled_jobs.contains(&job.id)
    }

    /// Tar emot ett svar. Jobb som behöver hämtas om returneras.
    pub fn apply(&mut self, reply: Reply) -> Vec<Request> {
        let on_vm = self.vm.is_some();
        match reply {
            Reply::List { runs } => {
                self.pending.retain(|(r, _)| *r != Request::List);
                self.problem.clear();
                self.loaded = true;
                // Öppna körningar får nya jobb när de har ändrats eller pågår.
                let again = runs
                    .iter()
                    .filter(|run| self.open_runs.contains(&run.id))
                    .filter(|run| {
                        sc_core::actions::state(&run.status, &run.conclusion).is_active()
                            || !self.runs.contains(run)
                            || !self.jobs.contains_key(&run.id)
                    })
                    .map(|run| Request::Jobs { run_id: run.id })
                    .collect();
                self.runs = runs;
                again
            }
            Reply::Jobs { run_id, jobs } => {
                self.pending.retain(|(r, _)| *r != Request::Jobs { run_id });
                self.jobs.insert(run_id, jobs);
                Vec::new()
            }
            Reply::Log {
                run_id,
                job_id,
                text,
                truncated,
            } => {
                self.pending
                    .retain(|(r, _)| *r != Request::Log { run_id, job_id });
                if self.log_job == Some((run_id, job_id)) {
                    self.log_note = if text.is_empty() {
                        "GitHub has no log for the failed steps.".into()
                    } else if truncated {
                        "The log is long: only the end is shown.".into()
                    } else {
                        String::new()
                    };
                    self.log = text;
                }
                Vec::new()
            }
            Reply::Failed { request, problem } => {
                self.pending.retain(|(r, _)| *r != request);
                let message = problem.message(on_vm);
                match request {
                    Request::Log { run_id, job_id } => {
                        if self.log_job == Some((run_id, job_id)) {
                            self.log_note = message;
                        }
                    }
                    _ => {
                        // Gamla rader hör inte till ett repo utan körningar.
                        if matches!(problem, Problem::NoRemote | Problem::NoWorkflows) {
                            self.runs.clear();
                        }
                        self.loaded = true;
                        self.problem = message;
                    }
                }
                Vec::new()
            }
        }
    }

    pub fn rows(&self, now: i64) -> Vec<crate::ActionRow> {
        use sc_core::actions::{age, duration, is_run_url, state, state_word};
        let mut rows = Vec::new();
        for run in &self.runs {
            let state_of = state(&run.status, &run.conclusion);
            let open = self.open_runs.contains(&run.id);
            let done = run.status == "completed";
            // Det som väntar i kön har inte börjat.
            let took = if state_of == State::Waiting {
                String::new()
            } else {
                duration(
                    &run.started_at,
                    done.then_some(run.updated_at.as_str()),
                    now,
                )
            };
            rows.push(crate::ActionRow {
                kind: "run".into(),
                run_id: run.id.to_string().into(),
                state: state_of.id().into(),
                title: run.title.as_str().into(),
                detail: join(&[&run.workflow, &run.branch, &run.event]).into(),
                status: state_word(&run.status, &run.conclusion).into(),
                time: join(&[&took, &age(&run.created_at, now)]).into(),
                open,
                url: if is_run_url(&run.url) {
                    run.url.as_str().into()
                } else {
                    Default::default()
                },
                ..Default::default()
            });
            if !open {
                continue;
            }
            let Some(jobs) = self.jobs.get(&run.id) else {
                rows.push(note(
                    if self.waiting_for(Request::Jobs { run_id: run.id }) {
                        "Loading jobs…"
                    } else {
                        "The jobs could not be read. Press Refresh."
                    },
                ));
                continue;
            };
            if jobs.is_empty() {
                rows.push(note("No jobs yet."));
            }
            for job in jobs {
                let job_state = state(&job.status, &job.conclusion);
                let job_open = self.job_open(job);
                let end = (job.status == "completed").then_some(job.completed_at.as_str());
                rows.push(crate::ActionRow {
                    kind: "job".into(),
                    run_id: run.id.to_string().into(),
                    job_id: job.id.to_string().into(),
                    state: job_state.id().into(),
                    title: job.name.as_str().into(),
                    status: state_word(&job.status, &job.conclusion).into(),
                    time: if job_state == State::Waiting {
                        Default::default()
                    } else {
                        duration(&job.started_at, end, now).into()
                    },
                    open: job_open,
                    // GitHub lämnar loggen först när körningen är klar.
                    can_log: job_state == State::Failed && done,
                    ..Default::default()
                });
                if job_open {
                    rows.extend(job.steps.iter().map(|step| crate::ActionRow {
                        kind: "step".into(),
                        state: state(&step.status, &step.conclusion).id().into(),
                        title: step.name.as_str().into(),
                        ..Default::default()
                    }));
                }
            }
        }
        rows
    }
}

fn join(parts: &[&str]) -> String {
    let parts: Vec<&str> = parts.iter().copied().filter(|p| !p.is_empty()).collect();
    parts.join(" · ")
}

fn note(text: &str) -> crate::ActionRow {
    crate::ActionRow {
        kind: "note".into(),
        title: text.into(),
        ..Default::default()
    }
}

/// Loggens rader i samma vy som diffen: stegen som rubriker och fel i rött.
fn log_rows(log: &str) -> (Vec<crate::DiffLine>, i32) {
    let mut columns = 0;
    let rows = log
        .lines()
        .map(|line| {
            let line: String = line.chars().take(sc_core::diff::MAX_LINE_CHARS).collect();
            columns = columns.max(line.chars().count());
            let (kind, text) = match line.strip_prefix("── ") {
                Some(step) => ("hunk", step.trim_end_matches([' ', '─']).to_string()),
                None => match line.strip_prefix("##[error]") {
                    Some(error) => ("del", error.to_string()),
                    None if line.starts_with("error") => ("del", line),
                    None => ("ctx", line),
                },
            };
            crate::DiffLine {
                kind: kind.into(),
                text: text.into(),
                ..Default::default()
            }
        })
        .collect();
    (rows, columns as i32)
}

impl App {
    /// Repot som hör till den öppna chatten; `None` när panelen inte kan visas för den.
    fn actions_place(&self) -> Option<(String, Option<String>)> {
        let session = self.current_session()?;
        if session.parent.is_some()
            || sc_core::is_standalone_project(session.project_id, &session.target)
        {
            return None;
        }
        let vm = match &session.target {
            Target::Local => None,
            Target::Remote { name } => Some(name.clone()),
        };
        Some((session.workdir.clone(), vm))
    }

    /// Hämtar listan på nytt. Anropas av knappen, tidtagaren och när fliken visas.
    pub fn refresh_actions(&mut self) {
        let Some((workdir, vm)) = self.actions_place() else {
            self.actions = ActionsUi::default();
            self.sync_actions_ui();
            return;
        };
        if self.actions.workdir != workdir || self.actions.vm != vm {
            self.actions = ActionsUi {
                workdir,
                vm,
                ..Default::default()
            };
        }
        self.actions.give_up();
        self.request_actions(Request::List);
        self.sync_actions_ui();
    }

    fn request_actions(&mut self, request: Request) {
        if self.actions.waiting_for(request) {
            return;
        }
        self.actions.pending.retain(|(r, _)| *r != request);
        self.actions.pending.push((request, Instant::now()));
        let workdir = self.actions.workdir.clone();
        match self.actions.vm.clone() {
            None => {
                std::thread::spawn(move || {
                    let reply =
                        sc_adapters::github::handle(std::path::Path::new(&workdir), request);
                    post(move |a| a.apply_actions(None, &workdir, reply));
                });
            }
            Some(vm) => {
                let msg = sc_core::protocol::ClientMsg::GitHubActions {
                    workdir: workdir.clone(),
                    request,
                };
                if !crate::remote::send_git_request(self, &vm, msg) {
                    let problem = Problem::Other {
                        message: "The VM is not connected.".into(),
                    };
                    self.apply_actions(Some(&vm), &workdir, Reply::Failed { request, problem });
                }
            }
        }
    }

    pub(crate) fn apply_actions(&mut self, vm: Option<&str>, workdir: &str, reply: Reply) {
        if self.actions.vm.as_deref() != vm || self.actions.workdir != workdir {
            return;
        }
        for request in self.actions.apply(reply) {
            self.request_actions(request);
        }
        self.sync_actions_ui();
    }

    /// En äldre daemon känner inte till frågan.
    pub(crate) fn actions_unsupported(&mut self, vm: &str) {
        if self.actions.vm.as_deref() != Some(vm) {
            return;
        }
        self.actions.pending.clear();
        self.actions.loaded = true;
        self.actions.problem = "Update SimpleCoding on the VM to see GitHub Actions.".into();
        self.sync_actions_ui();
    }

    pub fn toggle_action_run(&mut self, run: &str) {
        let Ok(run_id) = run.parse::<u64>() else {
            return;
        };
        if !self.actions.open_runs.remove(&run_id) {
            self.actions.open_runs.insert(run_id);
            self.request_actions(Request::Jobs { run_id });
        }
        self.sync_actions_ui();
    }

    pub fn toggle_action_job(&mut self, job: &str) {
        let Ok(job) = job.parse::<u64>() else {
            return;
        };
        if !self.actions.toggled_jobs.remove(&job) {
            self.actions.toggled_jobs.insert(job);
        }
        self.sync_actions_ui();
    }

    pub fn show_action_log(&mut self, run: &str, job: &str) {
        let (Ok(run_id), Ok(job_id)) = (run.parse::<u64>(), job.parse::<u64>()) else {
            return;
        };
        self.actions.log_job = Some((run_id, job_id));
        self.actions.log.clear();
        self.actions.log_note = "Loading the log…".into();
        self.actions.log_name = self
            .actions
            .jobs
            .get(&run_id)
            .and_then(|jobs| jobs.iter().find(|j| j.id == job_id))
            .map(|j| j.name.clone())
            .unwrap_or_else(|| "job".into());
        self.request_actions(Request::Log { run_id, job_id });
        self.sync_actions_ui();
    }

    pub fn close_action_log(&mut self) {
        self.actions.log_job = None;
        self.actions.log.clear();
        self.sync_actions_ui();
    }

    pub(crate) fn sync_actions_ui(&self) {
        let w = &self.window;
        let ui = &self.actions;
        let rows = ui.rows(sc_core::now());
        // Modellen byts bara vid skillnad, så att listan inte hoppar.
        if super::git::rows_differ(&w.get_actions_rows(), &rows) {
            w.set_actions_rows(ModelRc::new(VecModel::from(rows)));
        }
        w.set_actions_loading(ui.waiting_for(Request::List));
        w.set_actions_loaded(ui.loaded);
        w.set_actions_active(ui.active());
        w.set_actions_problem(ui.problem.as_str().into());
        w.set_actions_log_job(match ui.log_job {
            Some(_) => ui.log_name.as_str().into(),
            None => Default::default(),
        });
        w.set_actions_log_note(ui.log_note.as_str().into());
        w.set_actions_log_raw(ui.log.as_str().into());
        let (lines, columns) = log_rows(&ui.log);
        if super::git::rows_differ(&w.get_actions_log_lines(), &lines) {
            w.set_actions_log_lines(ModelRc::new(VecModel::from(lines)));
        }
        w.set_actions_log_columns(columns);
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use sc_core::actions::Step;

    fn run(id: u64, status: &str, conclusion: &str) -> Run {
        Run {
            id,
            title: format!("run {id}"),
            workflow: "CI".into(),
            branch: "main".into(),
            status: status.into(),
            conclusion: conclusion.into(),
            ..Default::default()
        }
    }

    fn job(id: u64, conclusion: &str) -> Job {
        Job {
            id,
            status: "completed".into(),
            conclusion: conclusion.into(),
            steps: vec![Step {
                name: "Test".into(),
                status: "completed".into(),
                conclusion: conclusion.into(),
                ..Default::default()
            }],
            ..Default::default()
        }
    }

    fn kinds(ui: &ActionsUi) -> Vec<String> {
        ui.rows(0).iter().map(|r| r.kind.to_string()).collect()
    }

    #[test]
    fn runs_expand_to_jobs_and_failed_jobs_show_their_steps() {
        let mut ui = ActionsUi::default();
        ui.apply(Reply::List {
            runs: vec![
                run(1, "completed", "failure"),
                run(2, "completed", "success"),
            ],
        });
        assert_eq!(kinds(&ui), ["run", "run"]);
        assert!(!ui.active() && ui.loaded);

        ui.open_runs.insert(1);
        ui.apply(Reply::Jobs {
            run_id: 1,
            jobs: vec![job(10, "success"), job(11, "failure")],
        });
        assert_eq!(kinds(&ui), ["run", "job", "job", "step", "run"]);
        let rows = ui.rows(0);
        assert!(!rows[1].can_log && rows[2].can_log);
        assert_eq!(rows[3].state, "failed");
        assert_eq!(rows[0].detail, "CI · main");

        // Användaren kan öppna ett lyckat jobb och stänga ett misslyckat.
        ui.toggled_jobs.extend([10, 11]);
        assert_eq!(kinds(&ui), ["run", "job", "step", "job", "run"]);
    }

    #[test]
    fn open_runs_are_read_again_only_when_they_can_have_changed() {
        let mut ui = ActionsUi::default();
        ui.open_runs.extend([1, 2]);
        let runs = vec![run(1, "in_progress", ""), run(2, "completed", "success")];
        let wanted = ui.apply(Reply::List { runs: runs.clone() });
        assert_eq!(wanted.len(), 2);
        assert!(ui.active());
        ui.apply(Reply::Jobs {
            run_id: 1,
            jobs: Vec::new(),
        });
        ui.apply(Reply::Jobs {
            run_id: 2,
            jobs: Vec::new(),
        });
        assert_eq!(
            ui.apply(Reply::List { runs }),
            [Request::Jobs { run_id: 1 }]
        );
    }

    #[test]
    fn a_failure_keeps_old_runs_unless_there_is_no_repository() {
        let mut ui = ActionsUi::default();
        ui.apply(Reply::List {
            runs: vec![run(1, "completed", "success")],
        });
        let failed = |problem| Reply::Failed {
            request: Request::List,
            problem,
        };
        ui.apply(failed(Problem::Offline));
        assert_eq!(ui.runs.len(), 1);
        assert!(ui.problem.contains("Could not reach GitHub"));
        ui.apply(failed(Problem::NoRemote));
        assert!(ui.runs.is_empty() && ui.problem.contains("no GitHub remote"));
    }

    #[test]
    fn a_waiting_request_is_not_sent_twice() {
        let mut ui = ActionsUi::default();
        ui.pending.push((Request::List, Instant::now()));
        assert!(ui.waiting_for(Request::List));
        assert!(!ui.waiting_for(Request::Jobs { run_id: 1 }));
        ui.apply(Reply::List { runs: Vec::new() });
        assert!(!ui.waiting_for(Request::List));
    }

    #[test]
    fn an_unanswered_list_is_reported_and_bad_links_are_dropped() {
        let mut ui = ActionsUi::default();
        ui.pending.push((Request::List, Instant::now()));
        ui.give_up();
        assert!(ui.problem.is_empty() && !ui.loaded);
        if let Some(long_ago) = Instant::now().checked_sub(GIVE_UP) {
            ui.pending[0].1 = long_ago;
            ui.give_up();
            assert!(ui.loaded && ui.problem.contains("No answer"));
        }

        let mut bad = run(1, "completed", "success");
        bad.url = "file:///c:/x.exe".into();
        let mut good = run(2, "completed", "success");
        good.url = "https://github.com/o/r/actions/runs/2".into();
        ui.apply(Reply::List {
            runs: vec![bad, good],
        });
        let urls: Vec<_> = ui.rows(0).iter().map(|r| r.url.to_string()).collect();
        assert_eq!(urls, ["", "https://github.com/o/r/actions/runs/2"]);
    }

    #[test]
    fn log_lines_mark_steps_and_errors() {
        let (rows, columns) = log_rows("── Test ──\nrunning\n##[error]exit code 1\n");
        let shown: Vec<_> = rows
            .iter()
            .map(|r| (r.kind.as_str(), r.text.as_str()))
            .collect();
        assert_eq!(
            shown,
            [("hunk", "Test"), ("ctx", "running"), ("del", "exit code 1")]
        );
        assert_eq!(columns, 20);
    }
}
