//! Hittar `claude`, `codex` och `agy` även när appen startas från Finder/Explorer,
//! där PATH ofta saknar användarens installationsmappar.

use std::path::{Path, PathBuf};
use std::sync::OnceLock;

/// Ett körbart program, ev. via en tolk (t.ex. `node cli.js` för npm-shims på Windows).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Program {
    pub path: PathBuf,
    /// Argument före kommandots egna, t.ex. skriptet som `node` ska köra.
    pub prefix_args: Vec<String>,
}

static PATH: OnceLock<Option<String>> = OnceLock::new();

/// PATH från användarens inloggningsskal (macOS/Linux), hämtas en gång.
fn login_shell_path() -> Option<&'static str> {
    PATH.get_or_init(|| {
        if cfg!(windows) || std::env::var_os("SIMPLECODING_NO_SHELL_PATH").is_some() {
            return None;
        }
        let shell = std::env::var("SHELL").unwrap_or_else(|_| "/bin/sh".into());
        let output = run_with_timeout(
            crate::process::clean_env(&mut std::process::Command::new(shell))
                .args(["-lic", "printf '\\n__SC_PATH__%s\\n' \"$PATH\""]),
            std::time::Duration::from_secs(5),
        )?;
        output
            .lines()
            .find_map(|l| l.strip_prefix("__SC_PATH__"))
            .map(str::to_string)
    })
    .as_deref()
}

pub(crate) fn run_with_timeout(
    cmd: &mut std::process::Command,
    timeout: std::time::Duration,
) -> Option<String> {
    use std::process::Stdio;
    let mut child = cmd
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::null())
        .spawn()
        .ok()?;
    let start = std::time::Instant::now();
    loop {
        match child.try_wait() {
            Ok(Some(_)) => break,
            Ok(None) if start.elapsed() < timeout => {
                std::thread::sleep(std::time::Duration::from_millis(20))
            }
            _ => {
                let _ = child.kill();
                let _ = child.wait();
                return None;
            }
        }
    }
    let mut out = String::new();
    std::io::Read::read_to_string(&mut child.stdout.take()?, &mut out).ok()?;
    Some(out)
}

/// Kataloger där CLI:erna brukar installeras, utöver PATH.
pub fn extra_dirs(home: Option<&Path>) -> Vec<PathBuf> {
    let mut dirs = Vec::new();
    if let Some(h) = home {
        for d in [
            ".local/bin",
            ".claude/local",
            ".npm-global/bin",
            ".bun/bin",
            ".volta/bin",
            ".cargo/bin",
            "bin",
            "AppData/Roaming/npm",
            "AppData/Local/Programs/claude",
            "AppData/Local/Programs/agy",
            "AppData/Local/agy/bin",
            "scoop/shims",
        ] {
            dirs.push(h.join(d));
        }
    }
    if let Some(appdata) = std::env::var_os("APPDATA") {
        dirs.push(PathBuf::from(appdata).join("npm"));
    }
    for d in ["/opt/homebrew/bin", "/usr/local/bin", "/usr/bin"] {
        dirs.push(PathBuf::from(d));
    }
    dirs
}

/// Alla kataloger som söks, i ordning.
pub fn search_dirs() -> Vec<PathBuf> {
    dirs_with_path(login_shell_path())
}

// Capability refresh runs on the UI thread. Use the background probe's PATH
// if available, without starting or waiting for the login shell.
pub fn is_installed(name: &str) -> bool {
    std::env::var_os(format!("SIMPLECODING_{}_PATH", name.to_uppercase())).is_some()
        || find_in(name, &dirs_with_path(PATH.get().and_then(|p| p.as_deref()))).is_some()
}

fn dirs_with_path(login: Option<&str>) -> Vec<PathBuf> {
    let mut dirs: Vec<PathBuf> = std::env::var_os("PATH")
        .map(|p| std::env::split_paths(&p).collect())
        .unwrap_or_default();
    if let Some(p) = login {
        dirs.extend(std::env::split_paths(p));
    }
    dirs.extend(extra_dirs(sc_core::config::home_dir().as_deref()));
    let mut seen = std::collections::HashSet::new();
    dirs.retain(|d| seen.insert(d.clone()));
    dirs
}

/// Hittar ett program. `SIMPLECODING_<NAMN>_PATH` (t.ex. `SIMPLECODING_CLAUDE_PATH`) går före.
pub fn find(name: &str) -> Option<Program> {
    if let Some(p) = std::env::var_os(format!("SIMPLECODING_{}_PATH", name.to_uppercase())) {
        return Some(resolve(PathBuf::from(p)));
    }
    find_in(name, &search_dirs()).map(resolve)
}

pub fn find_in(name: &str, dirs: &[PathBuf]) -> Option<PathBuf> {
    let names: Vec<String> = if cfg!(windows) {
        ["exe", "cmd", "bat"]
            .iter()
            .map(|ext| format!("{name}.{ext}"))
            .collect()
    } else {
        vec![name.to_string()]
    };
    dirs.iter()
        .flat_map(|d| names.iter().map(move |n| d.join(n)))
        .find(|p| is_executable(p))
}

fn is_executable(p: &Path) -> bool {
    let Ok(meta) = std::fs::metadata(p) else {
        return false;
    };
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        meta.is_file() && meta.permissions().mode() & 0o111 != 0
    }
    #[cfg(not(unix))]
    {
        meta.is_file()
    }
}

/// `.cmd`/`.bat` kan inte köras utan `cmd.exe`, och `cmd.exe` tolkar om argumenten
/// (en prompt med `&` eller `"` skulle bli ett skalkommando). npm-shims pekar på ett
/// node-skript eller en exe; vi kör det direkt i stället.
pub fn resolve(path: PathBuf) -> Program {
    let is_shim = path
        .extension()
        .and_then(|e| e.to_str())
        .is_some_and(|e| e.eq_ignore_ascii_case("cmd") || e.eq_ignore_ascii_case("bat"));
    if is_shim
        && let Ok(text) = std::fs::read_to_string(&path)
        && let Some(dir) = path.parent()
        && let Some(target) = shim_target(&text)
    {
        let target = dir.join(target.replace('\\', std::path::MAIN_SEPARATOR_STR));
        if target
            .extension()
            .is_some_and(|e| e.eq_ignore_ascii_case("exe"))
        {
            return Program {
                path: target,
                prefix_args: Vec::new(),
            };
        }
        let node = dir.join("node.exe");
        let node = if node.exists() {
            node
        } else {
            find_in("node", &search_dirs()).unwrap_or_else(|| PathBuf::from("node"))
        };
        return Program {
            path: node,
            prefix_args: vec![target.display().to_string()],
        };
    }
    Program {
        path,
        prefix_args: Vec::new(),
    }
}

/// Plockar ut `node_modules\...\cli.js` (eller `.exe`) ur en npm-shim.
pub fn shim_target(text: &str) -> Option<String> {
    for raw in text.split('"') {
        let candidate = raw
            .trim()
            .trim_start_matches("%dp0%")
            .trim_start_matches("%~dp0")
            .trim_start_matches(['\\', '/']);
        let lower = candidate.to_ascii_lowercase();
        if lower.contains("node_modules")
            && (lower.ends_with(".js") || lower.ends_with(".mjs") || lower.ends_with(".exe"))
        {
            return Some(candidate.to_string());
        }
    }
    None
}

/// Version från `<program> --version`, eller `None` om programmet inte går att köra.
pub fn version(program: &Program) -> Option<String> {
    let mut cmd = std::process::Command::new(&program.path);
    crate::process::clean_env(&mut cmd)
        .args(&program.prefix_args)
        .arg("--version");
    crate::process::hide_console(&mut cmd);
    let out = run_with_timeout(&mut cmd, std::time::Duration::from_secs(15))?;
    out.lines()
        .map(str::trim)
        .find(|l| !l.is_empty())
        .map(str::to_string)
}

/// Kör `program args…` och returnerar stdout+stderr, eller `None` vid fel/timeout.
pub fn output(program: &Program, args: &[&str], timeout_secs: u64) -> Option<String> {
    let mut cmd = std::process::Command::new(&program.path);
    crate::process::clean_env(&mut cmd)
        .args(&program.prefix_args)
        .args(args);
    crate::process::hide_console(&mut cmd);
    cmd.stderr(std::process::Stdio::null());
    run_with_timeout(&mut cmd, std::time::Duration::from_secs(timeout_secs))
}

/// Run off the UI or async thread. Keep the static list if the CLI is unavailable.
pub fn agy_models_with_efforts(
    timeout_secs: u64,
) -> (sc_core::models::Models, sc_core::models::ModelEfforts) {
    find("agy")
        .and_then(|p| output(&p, &["models"], timeout_secs))
        .map(|out| sc_core::models::parse_agy_models(&out))
        .filter(|(list, _)| !list.is_empty())
        .unwrap_or_else(|| {
            (
                sc_core::models::defaults(sc_core::Provider::Antigravity),
                sc_core::models::default_agy_efforts(),
            )
        })
}

/// Run off the UI or async thread. Keep the static list if the CLI is unavailable.
pub fn agy_models(timeout_secs: u64) -> sc_core::models::Models {
    agy_models_with_efforts(timeout_secs).0
}

/// Kör `program args…` med extra miljövariabler och returnerar stdout (slutkod 0). `None` vid timeout/fel.
pub fn output_with_env(
    program: &Program,
    args: &[&str],
    env: &[(String, String)],
    timeout_secs: u64,
) -> Option<String> {
    use std::io::Read;
    use std::process::Stdio;
    let mut cmd = std::process::Command::new(&program.path);
    crate::process::clean_env(&mut cmd)
        .args(&program.prefix_args)
        .args(args)
        .envs(env.iter().map(|(k, v)| (k, v)))
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::null());
    crate::process::hide_console(&mut cmd);
    let mut child = cmd.spawn().ok()?;
    let start = std::time::Instant::now();
    loop {
        match child.try_wait() {
            Ok(Some(status)) => {
                if !status.success() {
                    return None;
                }
                let mut buf = String::new();
                child.stdout.take()?.read_to_string(&mut buf).ok()?;
                return Some(buf);
            }
            Ok(None) if start.elapsed() < std::time::Duration::from_secs(timeout_secs) => {
                std::thread::sleep(std::time::Duration::from_millis(20))
            }
            _ => {
                let _ = child.kill();
                let _ = child.wait();
                return None;
            }
        }
    }
}

/// Kör `program args…` med extra miljövariabler och returnerar om det lyckades (slutkod 0). `None` vid timeout.
pub fn succeeds_with_env(
    program: &Program,
    args: &[&str],
    env: &[(String, String)],
    timeout_secs: u64,
) -> Option<bool> {
    use std::process::Stdio;
    let mut cmd = std::process::Command::new(&program.path);
    crate::process::clean_env(&mut cmd)
        .args(&program.prefix_args)
        .args(args)
        .envs(env.iter().map(|(k, v)| (k, v)))
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::null());
    crate::process::hide_console(&mut cmd);
    let mut child = cmd.spawn().ok()?;
    let start = std::time::Instant::now();
    loop {
        match child.try_wait() {
            Ok(Some(status)) => return Some(status.success()),
            Ok(None) if start.elapsed() < std::time::Duration::from_secs(timeout_secs) => {
                std::thread::sleep(std::time::Duration::from_millis(20))
            }
            _ => {
                let _ = child.kill();
                let _ = child.wait();
                return None;
            }
        }
    }
}

/// Kör `program args…` och returnerar om det lyckades (slutkod 0). `None` vid timeout.
pub fn succeeds(program: &Program, args: &[&str], timeout_secs: u64) -> Option<bool> {
    succeeds_with_env(program, args, &[], timeout_secs)
}

/// Status för en leverantörs CLI på den här datorn: (fungerar, beskrivning).
pub fn status(provider: sc_core::Provider) -> (bool, String) {
    use sc_core::Provider;
    let Some(program) = find(provider.program()) else {
        return (false, "not installed (not found in PATH)".into());
    };
    let version = version(&program).unwrap_or_else(|| "unknown version".into());
    let (ok, login) = match provider {
        Provider::Claude => match output(&program, &["auth", "status"], 20) {
            Some(out)
                if out.contains("\"loggedIn\": true") || out.contains("\"loggedIn\":true") =>
            {
                (true, "signed in".to_string())
            }
            Some(_) => (false, "not signed in (run `claude auth login`)".into()),
            None => (true, "sign-in status unknown".into()),
        },
        Provider::Codex => match output(&program, &["login", "status"], 20) {
            Some(out) if out.to_lowercase().contains("not logged in") => {
                (false, "not signed in (run `codex login`)".into())
            }
            Some(out) if out.to_lowercase().contains("logged in") => (true, "signed in".into()),
            _ => (true, "sign-in status unknown".into()),
        },
        Provider::Antigravity => match output(&program, &["usage"], 30) {
            Some(out) => {
                let quota: Vec<String> = out
                    .lines()
                    .filter(|l| l.contains("Remaining"))
                    .map(|l| l.split('\t').take(3).collect::<Vec<_>>().join(" "))
                    .collect();
                (true, format!("quota: {}", quota.join("; ")))
            }
            None => (true, "quota unknown".into()),
        },
    };
    (
        ok,
        format!("{version} · {login} · {}", program.path.display()),
    )
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn npm_shim_points_at_the_node_script() {
        let shim = r#"@ECHO off
GOTO start
:find_dp0
SET dp0=%~dp0
EXIT /b
:start
SETLOCAL
CALL :find_dp0
IF EXIST "%dp0%\node.exe" (
  SET "_prog=%dp0%\node.exe"
) ELSE (
  SET "_prog=node"
  SET PATHEXT=%PATHEXT:;.JS;=;%
)
endLocal & goto #_undefined_# 2>NUL || title %COMSPEC% & "%_prog%"  "%dp0%\node_modules\@openai\codex\bin\codex.js" %*
"#;
        assert_eq!(
            shim_target(shim).as_deref(),
            Some(r"node_modules\@openai\codex\bin\codex.js")
        );
        assert_eq!(shim_target("@echo off\r\necho hej"), None);
    }

    #[cfg(unix)]
    #[test]
    fn finds_executables_in_extra_dirs_only() {
        use std::os::unix::fs::PermissionsExt;
        let dir = std::env::temp_dir().join(format!("sc-find-{}", uuid::Uuid::new_v4()));
        std::fs::create_dir_all(&dir).unwrap();
        let file = dir.join("agy");
        std::fs::write(&file, "#!/bin/sh\necho 1.0\n").unwrap();
        assert_eq!(find_in("agy", std::slice::from_ref(&dir)), None);
        std::fs::set_permissions(&file, std::fs::Permissions::from_mode(0o755)).unwrap();
        assert_eq!(
            find_in("agy", std::slice::from_ref(&dir)),
            Some(file.clone())
        );
        let program = resolve(file);
        assert_eq!(version(&program).as_deref(), Some("1.0"));
        std::fs::remove_dir_all(dir).unwrap();
    }
}
