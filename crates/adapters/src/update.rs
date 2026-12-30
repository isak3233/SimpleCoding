//! Håller `claude`, `codex` och `agy` uppdaterade med deras eget `update`-kommando. En gammal
//! CLI känner inte till nya modeller: "Opus (latest)" blir då en äldre Opus.

use crate::discover::{self, Program};
use sc_core::Provider;
use std::path::PathBuf;
use std::process::{Command, Stdio};
use std::time::{Duration, Instant};

const START_DELAY: Duration = Duration::from_secs(60);
const INTERVAL: Duration = Duration::from_secs(6 * 3600);
const RETRY: Duration = Duration::from_secs(60);
const TIME_LIMIT: Duration = Duration::from_secs(15 * 60);

/// Kör `program update` och väntar tills det är klart.
pub fn update(program: &Program) -> Result<(), String> {
    run(program, discover::search_dirs(), TIME_LIMIT)
}

fn run(program: &Program, dirs: Vec<PathBuf>, limit: Duration) -> Result<(), String> {
    // En fil i stället för rör: ett fullt rör skulle stoppa kommandot.
    let log = tempfile::NamedTempFile::new().map_err(|e| e.to_string())?;
    let file = || log.reopen().map(Stdio::from).map_err(|e| e.to_string());
    let mut cmd = Command::new(&program.path);
    crate::process::clean_env(&mut cmd)
        .args(&program.prefix_args)
        .arg("update")
        .env(
            "PATH",
            std::env::join_paths(dirs).map_err(|e| e.to_string())?,
        )
        .stdin(Stdio::null())
        .stdout(file()?)
        .stderr(file()?);
    crate::process::hide_console(&mut cmd);
    crate::process::own_process_group(&mut cmd);
    let mut child = cmd.spawn().map_err(|e| e.to_string())?;
    let start = Instant::now();
    loop {
        match child.try_wait().map_err(|e| e.to_string())? {
            Some(status) if status.success() => return Ok(()),
            Some(status) => {
                let text = std::fs::read(log.path()).unwrap_or_default();
                let text = String::from_utf8_lossy(&text);
                return Err(format!("{status} {}", text.trim()));
            }
            None if start.elapsed() < limit => std::thread::sleep(Duration::from_millis(100)),
            None => {
                crate::process::kill_tree(child.id());
                let _ = child.wait();
                return Err("The update took too long and was stopped.".into());
            }
        }
    }
}

/// Windows kan inte byta ut ett program som körs, inte heller i användarens egen terminal.
fn in_use(name: &str) -> bool {
    if !cfg!(windows) {
        return false;
    }
    let mut cmd = Command::new("tasklist");
    cmd.args(["/NH", "/FO", "CSV", "/FI"])
        .arg(format!("IMAGENAME eq {name}.exe"));
    crate::process::hide_console(&mut cmd);
    cmd.output()
        .is_ok_and(|out| String::from_utf8_lossy(&out.stdout).contains(&format!("{name}.exe")))
}

/// Uppdaterar strax efter start och sedan var sjätte timme, men aldrig medan en agent kör.
/// `done` anropas efter varje varv. Stängs av med `SIMPLECODING_NO_CLI_UPDATE=1`.
pub fn keep_current(done: impl Fn() + Send + 'static) {
    keep_current_filtered(|| Provider::ALL.to_vec(), done);
}

/// Som [`keep_current`], men hoppar över leverantörer som `enabled` inte returnerar.
pub fn keep_current_filtered(
    enabled: impl Fn() -> Vec<Provider> + Send + 'static,
    done: impl Fn() + Send + 'static,
) {
    if std::env::var_os("SIMPLECODING_NO_CLI_UPDATE").is_some() {
        return;
    }
    std::thread::spawn(move || {
        std::thread::sleep(START_DELAY);
        loop {
            for name in enabled().into_iter().map(|p| p.program()) {
                // En utpekad fil väljer användaren själv version på.
                if std::env::var_os(format!("SIMPLECODING_{}_PATH", name.to_uppercase())).is_some()
                {
                    continue;
                }
                let Some(program) = discover::find(name) else {
                    continue;
                };
                while crate::process::any_running() || in_use(name) {
                    std::thread::sleep(RETRY);
                }
                if let Err(e) = update(&program) {
                    eprintln!("could not update {name}: {e}");
                }
            }
            done();
            std::thread::sleep(INTERVAL);
        }
    });
}

#[cfg(all(test, unix))]
mod tests {
    use super::*;

    fn cli(script: &str) -> Program {
        Program {
            path: "/bin/sh".into(),
            prefix_args: vec!["-c".into(), script.into()],
        }
    }

    fn run_cli(script: &str, limit: Duration) -> Result<(), String> {
        run(&cli(script), vec!["/usr/bin".into(), "/bin".into()], limit)
    }

    #[test]
    fn update_reports_the_clis_own_error() {
        let long = Duration::from_secs(20);
        // Med `sh -c` hamnar `update` i $0.
        assert_eq!(run_cli(r#"[ "$0" = update ]"#, long), Ok(()));
        let failed = run_cli("echo no write access >&2; exit 3", long).unwrap_err();
        assert!(failed.contains("no write access"), "{failed}");
    }

    #[test]
    fn a_stuck_update_is_stopped() {
        let start = Instant::now();
        let stuck = run_cli("sleep 30", Duration::from_millis(300)).unwrap_err();
        assert!(stuck.contains("too long"), "{stuck}");
        assert!(start.elapsed() < Duration::from_secs(20));
    }
}
