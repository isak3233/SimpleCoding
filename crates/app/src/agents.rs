use crate::{App, CliRow, app::post, vm_setup};
use sc_adapters::{discover, process::clean_env};
use sc_core::{
    Provider as P,
    config::{Added, RemoteTarget},
};
use slint::{Model, ModelRc, VecModel};
use std::process::Command;

const PATH: &str = r#"export PATH="$HOME/.local/bin:$HOME/.npm-global/bin:/opt/homebrew/bin:/usr/local/bin:$PATH"; "#;
const NODE: &str =
    "Node.js and npm are required. Install both from https://nodejs.org and restart SimpleCoding.";
const CHECKING: &str = "Checking agents…";

/// En rad i Settings: leverantören och det extra kontots id (`None` = den vanliga inloggningen).
type SlotKey = (P, Option<String>);

#[derive(Clone, Debug)]
struct AccountSlot {
    provider: P,
    account_id: Option<String>,
    label: String,
    removable: bool,
    can_disable: bool,
}

impl AccountSlot {
    fn key(&self) -> SlotKey {
        (self.provider, self.account_id.clone())
    }
}

/// Allt som är tillagt, i den ordning det visas. Tomt tills något har lagts till.
fn slots_for_target(app: &App, t: Option<&RemoteTarget>) -> Vec<AccountSlot> {
    if app.config.awaiting_first_provider {
        return Vec::new();
    }
    let target_name = t.map(|t| t.name.as_str());
    let enabled = app.config.enabled_providers();
    let can_disable = enabled.len() > 1;
    let mut out: Vec<AccountSlot> = enabled
        .iter()
        .copied()
        .map(|p| AccountSlot {
            provider: p,
            account_id: None,
            label: app.config.default_label(p),
            removable: false,
            can_disable,
        })
        .collect();
    for acc in &app.config.accounts {
        if acc.target.as_deref() == target_name && enabled.contains(&acc.provider) {
            out.push(AccountSlot {
                provider: acc.provider,
                account_id: Some(acc.id.clone()),
                label: format!("{} · {}", acc.provider.label(), acc.label),
                removable: true,
                can_disable: false,
            });
        }
    }
    out
}

fn local_env(p: P, account_id: Option<&str>) -> Result<Vec<(String, String)>, String> {
    let Some(id) = account_id else {
        return Ok(Vec::new());
    };
    let dir = sc_core::config::account_dir(&sc_core::data_dir(), p, id)
        .ok_or_else(|| format!("Invalid account id: {id}"))?;
    let _ = sc_core::private::create_dir(&dir);
    Ok(sc_core::config::account_env(p, &dir))
}

fn remote_env_prefix(p: P, account_id: Option<&str>) -> Result<String, String> {
    let Some(id) = account_id else {
        return Ok(String::new());
    };
    if !sc_core::config::valid_account_slug(id) {
        return Err(format!("Invalid account id: {id}"));
    }
    let dir = format!("$HOME/.local/share/simplecoding/accounts/{}/{id}", p.id());
    Ok(match p {
        P::Claude => format!("mkdir -p {dir}; CLAUDE_CONFIG_DIR={dir} "),
        P::Codex => format!("mkdir -p {dir}; CODEX_HOME={dir} "),
        P::Antigravity => format!(
            "mkdir -p {dir}/.config {dir}/.local/share; HOME={dir} XDG_CONFIG_HOME={dir}/.config XDG_DATA_HOME={dir}/.local/share "
        ),
    })
}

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
fn login_check(p: P) -> &'static str {
    match p {
        P::Claude => {
            r#"claude auth status 2>/dev/null | tr -d ' ' | grep -q '"loggedIn":true' && echo authenticated"#
        }
        P::Codex => "codex login status >/dev/null 2>&1 && echo authenticated",
        P::Antigravity => "agy login --status >/dev/null 2>&1 && echo authenticated",
    }
}

fn logout_args(p: P) -> &'static [&'static str] {
    match p {
        P::Claude => &["auth", "logout"],
        P::Codex => &["logout"],
        P::Antigravity => &["logout"],
    }
}

fn logout_cmd(p: P) -> &'static str {
    match p {
        P::Claude => "claude auth logout",
        P::Codex => "codex logout",
        P::Antigravity => "agy logout",
    }
}

fn parse_agy_email(text: &str) -> Option<String> {
    let rest = text.split("Signed in as ").nth(1)?;
    let email = rest
        .split_whitespace()
        .next()?
        .trim_matches(['.', ',', ')']);
    (!email.is_empty()).then(|| email.to_string())
}

fn logged_in_locally(
    p: P,
    program: &discover::Program,
    env: &[(String, String)],
) -> (bool, Option<String>) {
    match p {
        P::Claude => {
            let ok = discover::output_with_env(program, &["auth", "status"], env, 15)
                .is_some_and(|s| s.replace(' ', "").contains("\"loggedIn\":true"));
            (ok, None)
        }
        P::Codex => (
            discover::succeeds_with_env(program, &["login", "status"], env, 15) == Some(true),
            None,
        ),
        P::Antigravity => {
            if let Some(out) = discover::output_with_env(program, &["login", "--status"], env, 20) {
                (true, parse_agy_email(&out))
            } else {
                (false, None)
            }
        }
    }
}

type ProbeResult = Result<(Option<String>, bool, Option<String>), String>;

fn probe(p: P, account_id: Option<&str>, t: Option<&RemoteTarget>) -> ProbeResult {
    if let Some(t) = t {
        let cli = p.program();
        let env_prefix = remote_env_prefix(p, account_id)?;
        let out = vm_setup::ssh(
            t,
            &format!(
                "{PATH}command -v {cli} >/dev/null || exit 0\n{cli} --version || exit 1\n{env_prefix}{}",
                login_check(p)
            ),
        )?;
        let email = if p == P::Antigravity {
            parse_agy_email(&out)
        } else {
            None
        };
        return Ok((
            out.lines().next().map(str::to_owned),
            out.lines().last() == Some("authenticated"),
            email,
        ));
    }
    let Some(program) = discover::find(p.program()) else {
        return Ok((None, false, None));
    };
    let version = discover::version(&program).ok_or("Version check failed")?;
    let env = local_env(p, account_id)?;
    let (ok, email) = logged_in_locally(p, &program, &env);
    Ok((Some(version), ok, email))
}

fn row(
    slot: &AccountSlot,
    result: ProbeResult,
    default_agy_email: Option<&str>,
    local: bool,
) -> CliRow {
    let mut r = CliRow {
        name: slot.label.as_str().into(),
        account_id: slot.account_id.clone().unwrap_or_default().into(),
        provider_index: slot.provider.index() as i32,
        removable: slot.removable,
        can_disable: slot.can_disable,
        ..Default::default()
    };
    r.detail = match result {
        Err(e) => e,
        Ok((None, _, _)) => {
            r.missing = true;
            "Not installed".into()
        }
        Ok((Some(_), false, _)) => {
            r.login = true;
            "Not logged in".into()
        }
        Ok((Some(v), true, email)) => {
            r.ok = true;
            r.logout = true;
            let ver = v
                .trim_start_matches(|c: char| !c.is_ascii_digit())
                .split_whitespace()
                .next()
                .unwrap_or(&v);
            if local
                && slot.provider == P::Antigravity
                && slot.account_id.is_some()
                && cfg!(any(windows, target_os = "macos"))
                && email.is_some()
                && email.as_deref() == default_agy_email
            {
                format!(
                    "Shared OS keyring ({}) — use a VM target or Log out to switch",
                    email.as_deref().unwrap_or("")
                )
            } else if let Some(em) = email {
                format!("Installed v{ver} · {em}")
            } else {
                format!("Installed v{ver}")
            }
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

/// Raderna medan något kontrolleras: det som redan är känt står kvar och nya poster får
/// "Checking…". Namn och knappar tas alltid från den aktuella listan. Första träffen i
/// `known` gäller.
fn list_rows(
    slots: &[AccountSlot],
    known: &[(SlotKey, CliRow)],
    updating: Option<P>,
) -> Vec<CliRow> {
    slots
        .iter()
        .map(|slot| {
            let key = slot.key();
            let mut r = known.iter().find(|(k, _)| *k == key).map_or_else(
                || CliRow {
                    detail: "Checking…".into(),
                    busy: true,
                    ..Default::default()
                },
                |(_, r)| r.clone(),
            );
            r.name = slot.label.as_str().into();
            r.account_id = slot.account_id.clone().unwrap_or_default().into();
            r.provider_index = slot.provider.index() as i32;
            r.removable = slot.removable;
            r.can_disable = slot.can_disable;
            if updating == Some(slot.provider) {
                r.busy = true;
                r.detail = if r.missing {
                    "Installing…".into()
                } else {
                    "Updating…".into()
                };
            }
            r
        })
        .collect()
}

/// Visar en rad för varje post. Raderna töms aldrig: `fresh` är nya svar och övriga poster
/// behåller det de visade (om det gällde samma dator).
fn show_rows(
    app: &mut App,
    t: Option<&RemoteTarget>,
    slots: &[AccountSlot],
    fresh: Vec<(SlotKey, CliRow)>,
    updating: Option<P>,
) {
    let target_name = t.map(|t| t.name.clone());
    let mut known = fresh;
    if app.cli_target == target_name {
        let shown = app.window.get_cli_rows();
        known.extend(app.cli_slots.iter().cloned().zip(shown.iter()));
    }
    let rows = list_rows(slots, &known, updating);
    app.cli_slots = slots.iter().map(AccountSlot::key).collect();
    app.cli_target = target_name;
    app.window.set_cli_rows(ModelRc::new(VecModel::from(rows)));
}

/// Lägger till och tar bort rader i listan utan att kontrollera något på nytt.
pub fn sync_list(app: &mut App, updating: Option<P>) {
    let t = target(app);
    let slots = slots_for_target(app, t.as_ref());
    show_rows(app, t.as_ref(), &slots, Vec::new(), updating);
}

/// När Settings öppnas: kontrollera på nytt om listan saknas eller inte längre stämmer.
pub fn settings_opened(app: &mut App) {
    let t = target(app);
    let slots = slots_for_target(app, t.as_ref());
    if app.window.get_cli_rows().row_count() == 0
        || app.cli_target != t.map(|t| t.name)
        || !slots.iter().map(AccountSlot::key).eq(app.cli_slots.clone())
    {
        refresh(app, None);
    }
}

pub fn refresh(app: &mut App, installing: Option<P>) {
    if app.window.get_agent_busy() {
        // Listan ska ändå visa allt tillagt. Det pågående jobbet kontrollerar resten sen.
        sync_list(app, None);
        return;
    }
    let t = target(app);
    let slots = slots_for_target(app, t.as_ref());
    show_rows(app, t.as_ref(), &slots, Vec::new(), installing);
    let w = &app.window;
    w.set_needs_node(false);
    if slots.is_empty() {
        w.set_agent_message("".into());
        return;
    }
    w.set_agent_busy(true);
    w.set_agent_message(installing.map_or_else(
        || CHECKING.into(),
        |p| format!("Getting the latest {}…", p.label()).into(),
    ));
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
        let results: Vec<ProbeResult> = slots
            .iter()
            .map(|s| probe(s.provider, s.account_id.as_deref(), t.as_ref()))
            .collect();
        let default_agy_email = slots
            .iter()
            .zip(results.iter())
            .find(|(s, _)| s.provider == P::Antigravity && s.account_id.is_none())
            .and_then(|(_, r)| r.as_ref().ok().and_then(|(_, _, e)| e.clone()));
        let is_local = t.is_none();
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
            // Ett meddelande som kommit under kontrollen (t.ex. "added") får stå kvar.
            if !message.is_empty() || w.get_agent_message() == CHECKING {
                w.set_agent_message(message.into());
            }
            let done: Vec<(SlotKey, CliRow)> = slots
                .iter()
                .zip(results)
                .map(|(s, r)| (s.key(), row(s, r, default_agy_email.as_deref(), is_local)))
                .collect();
            // Något kan ha lagts till under tiden.
            let now = slots_for_target(a, t.as_ref());
            let unchecked = now.iter().any(|s| !done.iter().any(|(k, _)| *k == s.key()));
            show_rows(a, t.as_ref(), &now, done, None);
            if unchecked {
                refresh(a, None);
            }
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

fn login_cmd_for(
    p: P,
    account_id: Option<&str>,
    t: Option<&RemoteTarget>,
) -> Result<String, String> {
    let base_cmd = match p {
        P::Claude => "claude auth login",
        P::Codex => "codex login",
        P::Antigravity => "agy login",
    };
    if let Some(t) = t {
        vm_setup::command(t)?;
        let key = match &t.identity_file {
            Some(k) => format!(" -i {}", quote(k)?),
            None => String::new(),
        };
        let env_prefix = remote_env_prefix(p, account_id)?;
        return Ok(format!(
            "ssh -t{key} -- {} {}",
            quote(&t.ssh_host)?,
            quote(&format!(
                "PATH=$HOME/.local/bin:$HOME/.npm-global/bin:$PATH {env_prefix}{base_cmd}"
            ))?
        ));
    }
    let Some(id) = account_id else {
        return Ok(base_cmd.into());
    };
    let dir = sc_core::config::account_dir(&sc_core::data_dir(), p, id)
        .ok_or_else(|| format!("Invalid account id: {id}"))?;
    let _ = sc_core::private::create_dir(&dir);
    let env = sc_core::config::account_env(p, &dir);
    if cfg!(windows) {
        let sets: Vec<String> = env
            .iter()
            .map(|(k, v)| format!(r#"set "{k}={v}""#))
            .collect();
        Ok(format!("{} && {base_cmd}", sets.join(" && ")))
    } else {
        let sets: Vec<String> = env
            .iter()
            .map(|(k, v)| format!("{k}='{}'", v.replace('\'', "'\"'\"'")))
            .collect();
        Ok(format!("{} {base_cmd}", sets.join(" ")))
    }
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
    let Some((p, account_id)) = a.cli_slots.get(i.max(0) as usize).cloned() else {
        return;
    };
    let result = login_cmd_for(p, account_id.as_deref(), target(a).as_ref()).and_then(|cmd| {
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

pub fn install_row(a: &mut App, i: i32) {
    if let Some((p, _)) = a.cli_slots.get(i.max(0) as usize).cloned() {
        refresh(a, Some(p));
    }
}

fn run_logout(p: P, account_id: Option<&str>, t: Option<&RemoteTarget>) -> Result<(), String> {
    if let Some(t) = t {
        let env_prefix = remote_env_prefix(p, account_id)?;
        vm_setup::ssh(t, &format!("{PATH}{env_prefix}{}", logout_cmd(p)))?;
        return Ok(());
    }
    let Some(program) = discover::find(p.program()) else {
        return Ok(());
    };
    let env = local_env(p, account_id)?;
    let _ = discover::output_with_env(&program, logout_args(p), &env, 20);
    Ok(())
}

pub fn logout(a: &mut App, i: i32) {
    let Some((p, account_id)) = a.cli_slots.get(i.max(0) as usize).cloned() else {
        return;
    };
    let t = target(a);
    a.window.set_agent_busy(true);
    a.window.set_agent_message("Signing out…".into());
    std::thread::spawn(move || {
        let res = run_logout(p, account_id.as_deref(), t.as_ref());
        post(move |app| {
            app.window.set_agent_busy(false);
            match res {
                Ok(()) => app.window.set_agent_message("Signed out.".into()),
                Err(e) => app
                    .window
                    .set_agent_message(format!("Could not sign out: {e}").into()),
            }
            refresh(app, None);
        });
    });
}

/// Leverantörer som har chattar med innehåll.
fn providers_in_use(a: &App) -> Vec<P> {
    a.sessions()
        .iter()
        .filter(|s| a.store.messages(s.id).is_ok_and(|m| !m.is_empty()))
        .map(|s| s.leader)
        .collect()
}

/// Flyttar tomma chattar från leverantörer som inte lagts till till `p`.
fn move_empty_chats(a: &mut App, p: P) {
    let empty: Vec<uuid::Uuid> = a
        .sessions()
        .iter()
        .filter(|s| {
            !a.config.is_provider_enabled(s.leader)
                && s.conversation_id.is_none()
                && a.store.messages(s.id).is_ok_and(|m| m.is_empty())
        })
        .map(|s| s.id)
        .collect();
    for id in empty {
        a.update_session(id, |s| {
            s.leader = p;
            s.account = None;
            s.model = None;
            s.effort = None;
        });
    }
}

/// `provider_index` är platsen i `Provider::ALL`, alltså selecten i Settings.
pub fn add_account(a: &mut App, provider_index: i32, label: &str) {
    let Some(&p) = P::ALL.get(provider_index.max(0) as usize) else {
        return;
    };
    let target_name = target(a).map(|t| t.name);
    let first = a.config.awaiting_first_provider;
    let in_use = if first {
        providers_in_use(a)
    } else {
        Vec::new()
    };
    let mut c = a.config.clone();
    let added = match c.add_subscription(p, label, target_name.clone(), &in_use) {
        Ok(added) => added,
        Err(e) => {
            a.window.set_agent_message(e.into());
            return;
        }
    };
    if let Added::Extra(id) = &added
        && target_name.is_none()
        && let Some(dir) = sc_core::config::account_dir(&sc_core::data_dir(), p, id)
    {
        let _ = sc_core::private::create_dir(&dir);
    }
    if let Err(e) = sc_core::config::save(&c) {
        a.window
            .set_agent_message(format!("Could not save config: {e}").into());
        return;
    }
    a.config = c;
    a.window.set_new_account_name("".into());
    let msg = match added {
        Added::Default => {
            if first {
                move_empty_chats(a, p);
            }
            provider_added(a, p);
            format!("{} added.", p.label())
        }
        Added::Extra(_) => {
            a.refresh_provider_lists();
            a.show_toolbar();
            "Subscription added. Click Log in next to it to sign in.".into()
        }
    };
    refresh(a, None);
    a.window.set_agent_message(msg.into());
}

/// Det som behöver veta att en leverantör har kommit till.
fn provider_added(a: &mut App, p: P) {
    a.refresh_provider_lists();
    a.show_toolbar();
    crate::remote::refresh_relay(a);
    crate::usage::show(a);
    fetch_models(vec![p]);
}

pub fn remove_account(a: &mut App, i: i32) {
    let Some((p, Some(account_id))) = a.cli_slots.get(i.max(0) as usize).cloned() else {
        return;
    };
    let t = target(a);
    let target_name = t.as_ref().map(|t| t.name.as_str());
    a.config.accounts.retain(|acc| {
        !(acc.provider == p && acc.id == account_id && acc.target.as_deref() == target_name)
    });
    let _ = sc_core::config::save(&a.config);
    // Reset any sessions pointing to this removed account back to default login.
    let reset_ids: Vec<uuid::Uuid> = a
        .sessions()
        .iter()
        .filter(|s| s.leader == p && s.account.as_deref() == Some(account_id.as_str()))
        .map(|s| s.id)
        .collect();
    for sid in reset_ids {
        a.update_session(sid, |s| s.account = None);
    }
    a.refresh_account_choices();
    a.show_toolbar();
    sync_list(a, None);
    a.window.set_agent_busy(true);
    a.window.set_agent_message("Removing subscription…".into());
    std::thread::spawn(move || {
        let _ = run_logout(p, Some(&account_id), t.as_ref());
        if t.is_none()
            && let Some(dir) = sc_core::config::account_dir(&sc_core::data_dir(), p, &account_id)
        {
            let _ = std::fs::remove_dir_all(dir);
        } else if let Some(t) = t.as_ref()
            && sc_core::config::valid_account_slug(&account_id)
        {
            let dir = format!(
                "$HOME/.local/share/simplecoding/accounts/{}/{account_id}",
                p.id()
            );
            let _ = vm_setup::ssh(t, &format!(r#"rm -rf "{dir}""#));
        }
        post(move |app| {
            app.window.set_agent_busy(false);
            app.window.set_agent_message("Subscription removed.".into());
            refresh(app, None);
        });
    });
}

pub fn disable_provider(a: &mut App, provider_index: i32) {
    let Some(&p) = P::ALL.get(provider_index.max(0) as usize) else {
        return;
    };
    let enabled = a.config.enabled_providers();
    if enabled.len() <= 1 || !enabled.contains(&p) {
        a.window
            .set_agent_message("Keep at least one agent enabled.".into());
        return;
    }
    let mut c = a.config.clone();
    if !c.disabled_providers.contains(&p) {
        c.disabled_providers.push(p);
    }
    c.default_names.remove(p.id());
    let remaining = c.enabled_providers();
    if crate::app::default_leader(&c) == p
        && let Some(&first) = remaining.first()
    {
        c.default_leader = Some(first.id().into());
    }
    if let Err(e) = sc_core::config::save(&c) {
        a.window
            .set_agent_message(format!("Could not save config: {e}").into());
        return;
    }
    a.config = c;
    a.refresh_provider_lists();
    a.show_toolbar();
    crate::remote::refresh_relay(a);
    crate::usage::show(a);
    let msg = format!(
        "{} removed. You can add it back anytime here or from the agent menu.",
        p.label()
    );
    a.status(msg.clone());
    refresh(a, None);
    a.window.set_agent_message(msg.into());
}

pub fn enable_provider(a: &mut App, p: P) {
    if a.config.is_provider_enabled(p) {
        return;
    }
    let mut c = a.config.clone();
    c.disabled_providers.retain(|x| *x != p);
    if let Err(e) = sc_core::config::save(&c) {
        a.status(format!("Could not save config: {e}"));
        return;
    }
    a.config = c;
    provider_added(a, p);
    let msg = format!("{} added back.", p.label());
    a.status(msg.clone());
    if a.window.get_settings_open() {
        refresh(a, None);
    }
    a.window.set_agent_message(msg.into());
}

pub fn fetch_models(enabled: Vec<P>) {
    if enabled.is_empty() {
        return;
    }
    std::thread::spawn(move || {
        discover::search_dirs();
        if enabled.contains(&P::Codex) {
            let codex = sc_core::models::codex_models();
            post(move |a| {
                a.catalog.codex = codex;
                refresh_toolbar(a, P::Codex);
            });
        }
        if enabled.contains(&P::Antigravity) {
            let (agy, agy_efforts) = discover::agy_models_with_efforts(15);
            post(move |a| {
                a.catalog.antigravity = agy;
                a.catalog.antigravity_efforts = agy_efforts;
                refresh_toolbar(a, P::Antigravity);
            });
        }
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
        assert_eq!(
            login_cmd_for(P::Claude, None, None).unwrap(),
            "claude auth login"
        );
        for p in P::ALL {
            assert!(login_check(p).ends_with("echo authenticated"));
        }
        assert_eq!(
            parse_agy_email("Signed in as alice@example.com (Google OAuth)."),
            Some("alice@example.com".into())
        );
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
        let cmd = login_cmd_for(P::Antigravity, None, Some(&t)).unwrap();
        assert!(
            cmd.starts_with("ssh -t -i ")
                && cmd.contains("my key")
                && cmd.contains("me@vm")
                && cmd.contains("agy login")
        );
        let extra = login_cmd_for(P::Claude, Some("work"), Some(&t)).unwrap();
        assert!(extra.contains("CLAUDE_CONFIG_DIR="));
        t.ssh_host = "-V".into();
        assert!(login_cmd_for(P::Codex, None, Some(&t)).is_err());
    }
    #[test]
    fn states() {
        let slot = |p: P, id: Option<&str>| AccountSlot {
            provider: p,
            account_id: id.map(str::to_string),
            label: p.label().into(),
            removable: id.is_some(),
            can_disable: id.is_none(),
        };
        assert!(row(&slot(P::Codex, None), Ok((None, false, None)), None, true).missing);
        assert!(
            row(
                &slot(P::Claude, None),
                Ok((Some("2".into()), false, None)),
                None,
                true
            )
            .login
        );
        let ok = row(
            &slot(P::Codex, None),
            Ok((Some("codex-cli 1.2".into()), true, None)),
            None,
            true,
        );
        assert_eq!(ok.detail, "Installed v1.2");
        assert!(ok.logout);
    }
    #[test]
    fn the_list_stays_complete_while_updating() {
        let slot = |p: P, id: Option<&str>| AccountSlot {
            provider: p,
            account_id: id.map(str::to_string),
            label: p.label().into(),
            removable: id.is_some(),
            can_disable: id.is_none(),
        };
        let slots = [
            slot(P::Claude, None),
            slot(P::Codex, None),
            slot(P::Claude, Some("work")),
        ];
        let known: Vec<(SlotKey, CliRow)> = slots[..2]
            .iter()
            .map(|s| {
                let done = Ok((Some("1.0".into()), true, None));
                (s.key(), row(s, done, None, true))
            })
            .collect();
        let rows = list_rows(&slots, &known, Some(P::Codex));
        let shown: Vec<(&str, bool)> = rows.iter().map(|r| (r.detail.as_str(), r.busy)).collect();
        assert_eq!(
            shown,
            [
                ("Installed v1.0", false),
                ("Updating…", true),
                ("Checking…", true)
            ]
        );
        assert!(rows[1].ok, "the buttons stay while updating");
        // En borttagen post försvinner, resten står kvar.
        assert_eq!(list_rows(&slots[1..], &known, None).len(), 2);
    }
}
