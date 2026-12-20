//! Upptäcker andra agentprocesser (Claude Code, Codex, Antigravity) som redan kör i
//! projektmappen, t.ex. en interaktiv `claude` i en terminal eller tmux på VM:en. Två
//! agenter som ändrar samma filer krockar lätt, så appen varnar.
//!
//! Linux (lokalt och VM): `/proc/<pid>/cwd`. macOS: `ps` + `lsof`. Windows: inte stöd
//! (ingen enkel väg till en annan process arbetsmapp).

use crate::app::{App, post};
use crate::vm_setup;
use sc_core::{Session, Target};

/// Skalskript som skriver `pid<TAB>cwd<TAB>kommandorad` för kandidater.
const SCRIPT: &str = r#"for d in /proc/[0-9]*; do c=$(tr '\0' ' ' < "$d/cmdline" 2>/dev/null) || continue; case "$c" in *claude*|*codex*|*agy*) printf '%s\t%s\t%s\n' "${d#/proc/}" "$(readlink "$d/cwd" 2>/dev/null)" "$c";; esac; done"#;

#[derive(Debug, Clone, PartialEq)]
pub struct Found {
    pub pid: u32,
    pub program: &'static str,
    pub interactive: bool,
}

fn program(cmd: &str) -> Option<&'static str> {
    let mut words = cmd.split_whitespace();
    let first = words.next()?;
    let base = first.rsplit(['/', '\\']).next().unwrap_or(first);
    let base = base.trim_end_matches(".exe");
    match base {
        "claude" => Some("Claude Code"),
        "codex" => Some("Codex"),
        "agy" => Some("Antigravity"),
        "node" | "bun" => {
            let script = words.next().unwrap_or_default();
            if script.contains("codex") {
                Some("Codex")
            } else if script.contains("claude") {
                Some("Claude Code")
            } else {
                None
            }
        }
        _ => None,
    }
}

fn same_folder(cwd: &str, workdir: &str) -> bool {
    let w = workdir.trim_end_matches(['/', '\\']);
    !w.is_empty() && (cwd == w || cwd.starts_with(&format!("{w}/")))
}

/// Tolkar skriptets utdata och behåller agenter i `workdir`.
pub fn parse(text: &str, workdir: &str) -> Vec<Found> {
    let mut out: Vec<Found> = Vec::new();
    for line in text.lines() {
        let mut parts = line.splitn(3, '\t');
        let (Some(pid), Some(cwd), Some(cmd)) = (parts.next(), parts.next(), parts.next()) else {
            continue;
        };
        let Ok(pid) = pid.trim().parse() else {
            continue;
        };
        let Some(name) = program(cmd) else { continue };
        if !same_folder(cwd.trim(), workdir) {
            continue;
        }
        // Hjälpprocesser: MCP-servrar, fjärrstyrning och appens egna inloggningskontroller.
        if [
            " mcp",
            "remote-control",
            "auth status",
            "login status",
            "app-server",
        ]
        .iter()
        .any(|x| cmd.contains(x))
        {
            continue;
        }
        let headless = cmd.contains("stream-json") || cmd.contains("exec --json");
        // Codex körs som node + en inbyggd binär; visa samma agent en gång.
        if out
            .iter()
            .any(|f| f.program == name && f.interactive == !headless)
        {
            continue;
        }
        out.push(Found {
            pid,
            program: name,
            interactive: !headless,
        });
    }
    out
}

pub fn describe(found: &[Found]) -> String {
    let Some(first) = found.first() else {
        return String::new();
    };
    let kind = if first.interactive {
        "an interactive session (terminal or tmux)"
    } else {
        "another headless run (another chat or script)"
    };
    let more = if found.len() > 1 {
        format!(" and {} more", found.len() - 1)
    } else {
        String::new()
    };
    format!(
        "{} is already running in this folder: {kind}, pid {}{more}. Two agents editing the same files can conflict.",
        first.program, first.pid
    )
}

#[cfg(target_os = "linux")]
fn local_listing() -> String {
    let mut out = String::new();
    for entry in std::fs::read_dir("/proc").into_iter().flatten().flatten() {
        let name = entry.file_name().to_string_lossy().to_string();
        if !name.chars().all(|c| c.is_ascii_digit()) {
            continue;
        }
        let Ok(raw) = std::fs::read(entry.path().join("cmdline")) else {
            continue;
        };
        let cmd = String::from_utf8_lossy(&raw).replace('\0', " ");
        if !["claude", "codex", "agy"].iter().any(|n| cmd.contains(n)) {
            continue;
        }
        let cwd = std::fs::read_link(entry.path().join("cwd"))
            .map(|p| p.display().to_string())
            .unwrap_or_default();
        out.push_str(&format!("{name}\t{cwd}\t{}\n", cmd.trim()));
    }
    out
}

#[cfg(target_os = "macos")]
fn local_listing() -> String {
    let Ok(ps) = std::process::Command::new("ps")
        .args(["-axo", "pid=,command="])
        .output()
    else {
        return String::new();
    };
    let mut out = String::new();
    for line in String::from_utf8_lossy(&ps.stdout).lines() {
        let line = line.trim();
        let Some((pid, cmd)) = line.split_once(' ') else {
            continue;
        };
        if program(cmd.trim()).is_none() {
            continue;
        }
        let cwd = std::process::Command::new("lsof")
            .args(["-a", "-d", "cwd", "-p", pid, "-Fn"])
            .output()
            .ok()
            .and_then(|o| {
                String::from_utf8_lossy(&o.stdout)
                    .lines()
                    .find_map(|l| l.strip_prefix('n').map(str::to_owned))
            })
            .unwrap_or_default();
        out.push_str(&format!("{pid}\t{cwd}\t{}\n", cmd.trim()));
    }
    out
}

#[cfg(not(any(target_os = "linux", target_os = "macos")))]
fn local_listing() -> String {
    String::new()
}

/// Kontrollerar chatten i bakgrunden och visar en varning om något hittas.
pub fn check(app: &App, session: &Session) {
    if app.has_run(session.id) {
        return;
    }
    let id = session.id;
    let workdir = session.workdir.clone();
    let remote = match &session.target {
        Target::Local => None,
        Target::Remote { name } => match app.config.target(name) {
            Some(t) => Some(t.clone()),
            None => return,
        },
    };
    std::thread::spawn(move || {
        let listing = match &remote {
            None => local_listing(),
            Some(t) => vm_setup::ssh(t, SCRIPT).unwrap_or_default(),
        };
        let text = describe(&parse(&listing, &workdir));
        post(move |a| a.set_presence(id, text));
    });
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn finds_agents_in_the_project_folder_only() {
        let listing = "\
10\t/home/opc/SimpleCoding\tclaude --model opus --dangerously-skip-permissions Läs filen
11\t/home/opc/SimpleCoding\t/home/opc/.local/bin/simplecoding-daemon mcp
12\t/home/opc/other\tclaude
13\t/home/opc/SimpleCoding/crates\tnode /usr/lib/node_modules/@openai/codex/bin/codex.js exec --json -- hi
14\t/home/opc/SimpleCoding\t/x/codex exec --json -- hi
15\t/home/opc/SimpleCoding\tclaude remote-control --name x
16\t/home/opc/SimpleCodingX\tclaude
17\t/home/opc/SimpleCoding\tvim claude.md
";
        let found = parse(listing, "/home/opc/SimpleCoding/");
        assert_eq!(
            found,
            [
                Found {
                    pid: 10,
                    program: "Claude Code",
                    interactive: true
                },
                Found {
                    pid: 13,
                    program: "Codex",
                    interactive: false
                }
            ]
        );
        assert!(describe(&found).starts_with("Claude Code is already running"));
        assert!(describe(&found).contains("and 1 more"));
        assert_eq!(describe(&[]), "");
    }
}
