use crate::{App, CliRow, app::post, vm_setup};
use sc_adapters::{discover, process::clean_env};
use sc_core::{Provider as P, config::RemoteTarget};
use slint::{ModelRc, VecModel};
use std::process::Command;

const PATH: &str = r#"export PATH="$HOME/.local/bin:$HOME/.npm-global/bin:/opt/homebrew/bin:/usr/local/bin:$PATH"; "#;
const NODE: &str =
    "Node.js and npm are required. Install both from https://nodejs.org and restart SimpleCoding.";

fn installer(p: P, windows: bool) -> String {
    let base = match p {
        P::Claude => "https://claude.ai/install",
        P::Antigravity => "https://antigravity.google/cli/install",
        P::Codex => return "npm i -g @openai/codex".into(),
    };
    if windows {
        format!("irm {base}.ps1 | iex")
    } else {
        format!("curl -fsSL {base}.sh | bash")
    }
}

/// Installerar, eller uppdaterar om CLI:t redan finns.
fn install(p: P, t: Option<&RemoteTarget>) -> Result<String, String> {
    let script = installer(p, t.is_none() && cfg!(windows));
    if let Some(t) = t {
        let cli = p.program();
        let check = if p == P::Codex {
            format!("command -v node && command -v npm || {{ echo '{NODE}' >&2; exit 1; }}; ")
        } else {
            String::new()
        };
        return vm_setup::ssh(
            t,
            &format!(
                "{PATH}if command -v {cli} >/dev/null; then {cli} update; else {check}bash -o pipefail -c '{script}'; fi"
            ),
        );
    }
    if let Some(program) = discover::find(p.program()) {
        return sc_adapters::update::update(&program).map(|()| String::new());
    }
    let mut cmd = if cfg!(windows) {
        let mut c = Command::new("powershell");
        c.args([
            "-NoProfile",
            "-Command",
            &format!("$ErrorActionPreference='Stop'; {script}; exit $LASTEXITCODE"),
        ]);
        c
    } else {
        let mut c = Command::new("bash");
        c.args(["-o", "pipefail", "-c", &script]);
        c
    };
    let dirs = discover::search_dirs();
    if p == P::Codex
        && ["npm", "node"]
            .iter()
            .any(|n| discover::find_in(n, &dirs).is_none())
    {
        return Err(NODE.into());
    }
    clean_env(&mut cmd).env(
        "PATH",
        std::env::join_paths(dirs).map_err(|e| e.to_string())?,
    );
    sc_adapters::process::hide_console(&mut cmd);
    let out = cmd.output().map_err(|e| e.to_string())?;
    if !out.status.success() {
        return Err(format!(
            "{} {} {}",
            out.status,
            String::from_utf8_lossy(&out.stderr),
            String::from_utf8_lossy(&out.stdout)
        ));
    }
    Ok(String::new())
}

/// Skalrad som skriver `authenticated` om CLI:t själv säger att man är inloggad.
/// Filkontroller räcker inte: agy sparar token i nyckelringen på Windows/macOS, och en
/// gammal credentials-fil kan finnas kvar efter utloggning.
fn login_check(p: P) -> &'static str {
    match p {
        P::Claude => {
            r#"claude auth status 2>/dev/null | tr -d ' ' | grep -q '"loggedIn":true' && echo authenticated"#
        }
        P::Codex => "codex login status >/dev/null 2>&1 && echo authenticated",
        P::Antigravity => "agy login --status >/dev/null 2>&1 && echo authenticated",
    }
}

fn logged_in_locally(p: P, program: &discover::Program) -> bool {
    match p {
        P::Claude => discover::output(program, &["auth", "status"], 15)
            .is_some_and(|s| s.replace(' ', "").contains("\"loggedIn\":true")),
        P::Codex => discover::succeeds(program, &["login", "status"], 15) == Some(true),
        P::Antigravity => discover::succeeds(program, &["login", "--status"], 20) == Some(true),
    }
}

fn probe(p: P, t: Option<&RemoteTarget>) -> Result<(Option<String>, bool), String> {
    if let Some(t) = t {
        let cli = p.program();
        let out = vm_setup::ssh(
            t,
            &format!(
                "{PATH}command -v {cli} >/dev/null || exit 0\n{cli} --version || exit 1\n{}",
                login_check(p)
            ),
        )?;
        return Ok((
            out.lines().next().map(str::to_owned),
            out.lines().last() == Some("authenticated"),
        ));
    }
    let Some(program) = discover::find(p.program()) else {
        return Ok((None, false));
    };
    let version = discover::version(&program).ok_or("Version check failed")?;
    Ok((Some(version), logged_in_locally(p, &program)))
}

fn row(p: P, result: Result<(Option<String>, bool), String>) -> CliRow {
    let mut r = CliRow {
        name: p.label().into(),
        ..Default::default()
    };
    r.detail = match result {
        Err(e) => e,
        Ok((None, _)) => {
            r.missing = true;
            "Not installed".into()
        }
        Ok((Some(_), false)) => {
            r.login = true;
            "Not logged in".into()
        }
        Ok((Some(v), true)) => {
            r.ok = true;
            format!(
                "Installed v{}",
                v.trim_start_matches(|c: char| !c.is_ascii_digit())
                    .split_whitespace()
                    .next()
                    .unwrap_or(&v)
            )
        }
    }
    .into();
    r
}

fn target(app: &App) -> Option<RemoteTarget> {
    app.config
        .targets
        .get((app.window.get_agent_target() - 1) as usize)
        .cloned()
}

pub fn refresh(app: &App, installing: Option<P>) {
    let w = &app.window;
    if w.get_agent_busy() {
        return;
    }
    let t = target(app);
    w.set_agent_busy(true);
    w.set_needs_node(false);
    w.set_agent_message(installing.map_or_else(
        || "Checking agents…".into(),
        |p| format!("Getting the latest {}…", p.label()).into(),
    ));
    w.set_cli_rows(Default::default());
    std::thread::spawn(move || {
        let message = installing
            .map(|p| match install(p, t.as_ref()) {
                Ok(_) => format!(
                    "{} is up to date. Restart your terminal if PATH changed.",
                    p.label()
                ),
                Err(e) => format!(
                    "Could not install or update: {}",
                    e.chars().take(700).collect::<String>()
                ),
            })
            .unwrap_or_default();
        let results = P::ALL.map(|p| probe(p, t.as_ref()));
        post(move |a| {
            let w = &a.window;
            w.set_agent_busy(false);
            if target(a)
                .as_ref()
                .map(|t| (&t.name, &t.ssh_host, &t.identity_file))
                != t.as_ref().map(|t| (&t.name, &t.ssh_host, &t.identity_file))
            {
                refresh(a, None);
                return;
            }
            w.set_needs_node(message.contains("https://nodejs.org"));
            w.set_agent_message(message.into());
            w.set_cli_rows(ModelRc::new(VecModel::from(
                P::ALL
                    .into_iter()
                    .zip(results)
                    .map(|(p, r)| row(p, r))
                    .collect::<Vec<_>>(),
            )));
        });
    });
}

fn quote(s: &str) -> Result<String, String> {
    if cfg!(windows) {
        if s.contains(['"', '%', '!', '&', '|', '<', '>', '^', '\n', '\r']) {
            return Err("Unsupported character in SSH command".into());
        }
        Ok(format!("\"{s}\""))
    } else {
        Ok(format!("'{}'", s.replace('\'', "'\"'\"'")))
    }
}
fn login(p: P, t: Option<&RemoteTarget>) -> Result<String, String> {
    let cmd = match p {
        P::Claude => "claude auth login",
        P::Codex => "codex login",
        P::Antigravity => "agy login",
    };
    let Some(t) = t else { return Ok(cmd.into()) };
    vm_setup::command(t)?;
    let key = match &t.identity_file {
        Some(k) => format!(" -i {}", quote(k)?),
        None => String::new(),
    };
    Ok(format!(
        "ssh -t{key} -- {} {}",
        quote(&t.ssh_host)?,
        quote(&format!(
            "PATH=$HOME/.local/bin:$HOME/.npm-global/bin:$PATH {cmd}"
        ))?
    ))
}
// Keep the Linux selection alive until another application pastes.
thread_local! {
    static CLIPBOARD: std::cell::RefCell<Option<arboard::Clipboard>> = const {std::cell::RefCell::new(None)};
}

fn terminal(cmd: &str) -> Result<(), String> {
    #[cfg(windows)]
    let child = {
        use std::os::windows::process::CommandExt;
        clean_env(&mut Command::new("cmd"))
            .raw_arg(format!(r#"/c start "" cmd /k {cmd}"#))
            .spawn()
    };
    #[cfg(not(windows))]
    let child = if cfg!(target_os = "macos") {
        clean_env(&mut Command::new("osascript"))
            .args([
                "-e",
                &format!("tell application \"Terminal\" to do script {:?}", cmd),
            ])
            .spawn()
    } else {
        ["x-terminal-emulator", "gnome-terminal", "konsole", "xterm"]
            .into_iter()
            .find_map(|term| {
                clean_env(&mut Command::new(term))
                    .args([
                        if term == "gnome-terminal" { "--" } else { "-e" },
                        "sh",
                        "-lc",
                        cmd,
                    ])
                    .spawn()
                    .ok()
            })
            .ok_or("No terminal found. Copy the command instead.")
            .map(Ok)?
    };
    let mut child = child.map_err(|e| e.to_string())?;
    std::thread::spawn(move || {
        let _ = child.wait();
    });
    Ok(())
}

pub fn copy_text(text: String) -> Result<(), String> {
    CLIPBOARD
        .with_borrow_mut(|slot| {
            let mut clipboard = arboard::Clipboard::new()?;
            clipboard.set_text(text)?;
            *slot = Some(clipboard);
            Ok::<_, arboard::Error>(())
        })
        .map_err(|e| e.to_string())
}

pub fn action(a: &App, i: i32, copy: bool) {
    let p = P::ALL[i as usize];
    let result = login(p, target(a).as_ref()).and_then(|cmd| {
        if copy {
            copy_text(cmd)?;
            Ok(String::from("Command copied. Paste it in a terminal."))
        } else {
            terminal(&cmd)?;
            Ok(String::from("After signing in, click Check again."))
        }
    });
    a.window
        .set_agent_message(result.unwrap_or_else(|e| e).into());
}

pub fn fetch_models() {
    std::thread::spawn(|| {
        // Warm the login shell PATH for is_installed, which never waits for it.
        discover::search_dirs();
        let codex = sc_core::models::codex_models();
        post(move |a| {
            a.catalog.codex = codex;
            refresh_toolbar(a, P::Codex);
        });
        let (agy, agy_efforts) = discover::agy_models_with_efforts(15);
        post(move |a| {
            a.catalog.antigravity = agy;
            a.catalog.antigravity_efforts = agy_efforts;
            refresh_toolbar(a, P::Antigravity);
        });
    });
}

fn refresh_toolbar(a: &App, p: P) {
    if let Some(session) = a.current_session()
        && session.leader == p
    {
        let id = session.model.as_deref().unwrap_or_default();
        let editing_empty = a.window.get_custom_model() && id.is_empty();
        toolbar(a, p, id);
        if editing_empty {
            a.window.set_custom_model(true);
            a.window.set_model_index(a.catalog.get(p).len() as i32 + 1);
        }
        a.show_effort(p, session.model.as_deref(), session.effort.as_deref());
    }
}

pub fn toolbar(a: &App, p: P, id: &str) {
    let list = a.catalog.get(p);
    let w = &a.window;
    let i = sc_core::models::index(list, id);
    let names: Vec<String> = std::iter::once(a.default_model_label(p))
        .chain(list.iter().map(|(_, n)| n.clone()))
        .chain(["Custom…".into()])
        .collect();
    if crate::app::view::differs(&w.get_model_names(), &names) {
        w.set_model_names(crate::settings::model(names));
    }
    w.set_model_index(i as i32);
    w.set_custom_model(i > list.len());
    w.set_model_text(id.into());
}
#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn commands() {
        assert_eq!(installer(P::Codex, false), "npm i -g @openai/codex");
        assert!(installer(P::Antigravity, true).ends_with("install.ps1 | iex"));
        assert_eq!(login(P::Claude, None).unwrap(), "claude auth login");
        for p in P::ALL {
            assert!(login_check(p).ends_with("echo authenticated"));
        }
    }
    #[test]
    fn remote_login_preserves_identity() {
        let mut t = RemoteTarget {
            name: "Build".into(),
            ssh_host: "me@vm".into(),
            identity_file: Some("my key".into()),
            daemon_port: 7879,
            sync: false,
            sync_port: 7878,
            local_port: 0,
            token: None,
        };
        let cmd = login(P::Antigravity, Some(&t)).unwrap();
        assert!(
            cmd.starts_with("ssh -t -i ")
                && cmd.contains("my key")
                && cmd.contains("me@vm")
                && cmd.contains("agy login")
        );
        t.ssh_host = "-V".into();
        assert!(login(P::Codex, Some(&t)).is_err());
    }
    #[test]
    fn states() {
        assert!(row(P::Codex, Ok((None, false))).missing);
        assert!(row(P::Claude, Ok((Some("2".into()), false))).login);
        assert_eq!(
            row(P::Codex, Ok((Some("codex-cli 1.2".into()), true))).detail,
            "Installed v1.2"
        );
    }
}
