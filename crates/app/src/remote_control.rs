//! Aktiv fjärrstyrning hör till den lokala processen, aldrig till synkad historik.
use crate::app::{App, post};
use sc_adapters::{
    adapter, discover,
    process::{self, RunHandle, RunOutput},
};
use sc_core::{AgentEvent, EventParser, Provider, Session, Target};
use std::collections::{HashMap, HashSet};
use uuid::Uuid;

#[derive(Default)]
pub struct Controls {
    claude: HashMap<Uuid, (Uuid, RunHandle)>,
    started: HashSet<Provider>,
    enabled: HashMap<Uuid, Provider>,
}

impl Controls {
    // Synk kan ta bort en chatt eller ändra dess ledare på en annan dator.
    pub fn reconcile(&mut self, sessions: &[Session]) {
        let local = |id: &Uuid, provider| {
            sessions
                .iter()
                .any(|s| s.id == *id && s.target == Target::Local && s.leader == provider)
        };
        self.enabled.retain(|id, p| local(id, *p));
        self.claude.retain(|id, (_, handle)| {
            let keep = local(id, Provider::Claude);
            if !keep {
                handle.cancel();
            }
            keep
        });
    }

    pub fn active(&self, s: &Session) -> bool {
        self.claude.contains_key(&s.id) || self.enabled.get(&s.id) == Some(&s.leader)
    }
    pub fn stop(&mut self, id: Uuid) {
        self.enabled.remove(&id);
        if let Some((_, handle)) = self.claude.remove(&id) {
            handle.cancel();
        }
    }
    pub fn stop_all(&mut self) {
        for (_, (_, handle)) in self.claude.drain() {
            handle.cancel();
        }
    }
}

struct Lines;
impl EventParser for Lines {
    fn parse_line(&mut self, line: &str) -> Vec<AgentEvent> {
        vec![AgentEvent::Log { line: line.into() }]
    }
    fn parse_stderr(&mut self, line: &str) -> Vec<AgentEvent> {
        self.parse_line(line)
    }
}

#[derive(Default)]
struct FirstUrl(bool);
impl FirstUrl {
    fn take(&mut self, line: &str) -> bool {
        if self.0 || !line.contains("http") {
            return false;
        }
        self.0 = true;
        true
    }
}

/// Förklarar varför Remote Control slutade. Claude kräver ett engångsgodkännande i
/// terminalen och att mappen är betrodd (testat med Claude Code 2.1.329).
fn exit_message(status: sc_core::RunStatus, last_line: &str, error: Option<String>) -> String {
    let mut message = format!("Remote Control exited ({}).", status.id());
    let reason = if last_line.is_empty() {
        error.unwrap_or_default()
    } else {
        last_line.to_string()
    };
    if !reason.is_empty() {
        message.push(' ');
        message.push_str(&reason);
    }
    let lower = reason.to_lowercase();
    if lower.contains("no answer") || lower.contains("not trusted") {
        message.push_str(
            "\n\nRun `claude remote-control` once in a terminal in the project folder and answer y. \
             Then enable Remote Control again.",
        );
    }
    message
}

pub fn toggle(app: &mut App, s: &Session, on: bool) -> String {
    let id = s.id;
    let provider = s.leader;
    let controls = &mut app.controls;
    if s.target != Target::Local {
        return "Remote Control is unavailable for VM projects.".into();
    }
    if !on {
        controls.stop(id);
        return if provider == Provider::Claude {
            "Remote Control off."
        } else {
            "Remote Control disabled for this chat. The machine service continues running."
        }
        .into();
    }
    if controls.active(s) {
        return "Remote Control is already active.".into();
    }
    if controls.started.contains(&provider) {
        controls.enabled.insert(id, provider);
        return format!(
            "Remote Control for {} was already requested on this machine.",
            provider.label()
        );
    }
    let Some(spec) = adapter(provider).remote_control_command(&s.title, s.yolo) else {
        return "Remote Control is unsupported.".into();
    };
    let Some(program) = discover::find(spec.program) else {
        return format!("Cannot find {}.", spec.program);
    };
    let mut cmd = process::command(&program, &spec, s.workdir.as_ref());
    if provider != Provider::Claude {
        controls.started.insert(provider);
        controls.enabled.insert(id, provider);
        std::thread::spawn(move || {
            let (ok, message) = match cmd.output() {
                Ok(out) => (
                    out.status.success(),
                    format!(
                        "Remote Control ({}): {}\n{}",
                        out.status,
                        String::from_utf8_lossy(&out.stdout),
                        String::from_utf8_lossy(&out.stderr)
                    ),
                ),
                Err(e) => (false, format!("Could not start Remote Control: {e}")),
            };
            post(move |app| {
                if !ok {
                    app.controls.started.remove(&provider);
                    app.controls.enabled.retain(|_, p| *p != provider);
                    app.show_toolbar();
                }
                if app.sessions().iter().any(|s| s.id == id) {
                    app.info(id, message.trim());
                }
            });
        });
        return format!(
            "Starting Remote Control for {} on this machine.",
            provider.label()
        );
    }
    // Ignorera köade händelser efter stopp och snabb omstart.
    let generation = Uuid::new_v4();
    let mut url = FirstUrl::default();
    let mut error = None;
    let mut last_line = String::new();
    match process::spawn(cmd, Box::new(Lines), move |out| {
        if let RunOutput::Event(AgentEvent::Log { line }) = &out
            && !line.trim().is_empty()
        {
            last_line = line.trim().to_string();
        }
        let (exit, message) = match out {
            RunOutput::Event(AgentEvent::Log { line }) if url.take(&line) => (false, line),
            RunOutput::Event(AgentEvent::Error { message, .. }) => {
                // process::spawn bifogar stderr, där länken kan förekomma igen.
                error = message.lines().next().map(str::to_owned);
                return;
            }
            RunOutput::Exit(status) => (true, exit_message(status, &last_line, error.take())),
            _ => return,
        };
        post(move |app| {
            if app.controls.claude.get(&id).map(|p| p.0) != Some(generation) {
                return;
            }
            if exit {
                app.controls.claude.remove(&id);
                app.show_toolbar();
            }
            app.info(id, &message);
        });
    }) {
        Ok(handle) => {
            controls.claude.insert(id, (generation, handle));
            "Started separate Remote Control for Claude.".into()
        }
        Err(e) => format!("Could not start Remote Control: {e}"),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn exit_message_explains_missing_consent() {
        let m = exit_message(
            sc_core::RunStatus::Error,
            "Remote Control did not start: \"Enable Remote Control?\" got no answer.",
            None,
        );
        assert!(m.contains("answer y"), "{m}");
        assert_eq!(
            exit_message(sc_core::RunStatus::Done, "", None),
            "Remote Control exited (done)."
        );
    }

    #[test]
    fn only_first_url() {
        let mut url = FirstUrl::default();
        assert!(!url.take("ready"));
        assert!(url.take("Open https://example.org"));
        assert!(!url.take("http://example.org"));
    }
    #[cfg(unix)]
    #[test]
    fn stop_local_process_after_stderr_url() {
        use std::{sync::mpsc, time::Duration};
        let program = discover::Program {
            path: "/bin/sh".into(),
            prefix_args: vec![],
        };
        let spec = sc_core::CommandSpec::new(
            "sh",
            vec![
                "-c".into(),
                "echo https://example.org >&2; exec sleep 10".into(),
            ],
        );
        let cmd = process::command(&program, &spec, std::path::Path::new("."));
        let (tx, rx) = mpsc::channel();
        let handle = process::spawn(cmd, Box::new(Lines), move |out| {
            let _ = tx.send(out);
        })
        .unwrap();
        let mut controls = Controls::default();
        let id = Uuid::new_v4();
        controls.claude.insert(id, (Uuid::new_v4(), handle));
        let timeout = Duration::from_secs(3);
        let first = rx.recv_timeout(timeout);
        controls.stop(id);
        assert!(
            matches!(first, Ok(RunOutput::Event(AgentEvent::Log { line })) if line == "https://example.org")
        );
        assert_eq!(
            rx.recv_timeout(timeout).unwrap(),
            RunOutput::Exit(sc_core::RunStatus::Cancelled)
        );
    }

    #[test]
    fn commands() {
        for p in Provider::ALL {
            for yolo in [false, true] {
                let spec = adapter(p).remote_control_command("Min chat", yolo).unwrap();
                assert_eq!(spec.program, p.program());
                let expected = match (p, yolo) {
                    (Provider::Claude, true) => vec![
                        "remote-control",
                        "--name",
                        "Min chat",
                        "--permission-mode",
                        "bypassPermissions",
                    ],
                    (Provider::Claude, false) => vec!["remote-control", "--name", "Min chat"],
                    _ => vec!["remote-control", "start"],
                };
                assert_eq!(spec.args, expected);
            }
        }
    }
}
