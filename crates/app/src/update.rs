//! Automatisk uppdatering: kollar senaste GitHub-release vid start och var sjätte timme.
//! **Update** laddar ner rätt fil för plattformen, byter ut programfilen och **Restart**
//! startar den nya versionen. Använder `curl` och `tar`, som finns i Windows 10+, macOS och
//! Linux, så att appen inte behöver ett eget TLS-bibliotek.

use crate::app::{App, post};
use std::path::{Path, PathBuf};
use std::process::Command;

pub const REPO: &str = "isak3233/SimpleCoding";
pub const VERSION: &str = env!("CARGO_PKG_VERSION");

/// Release-filen för den här plattformen.
pub fn asset() -> Option<&'static str> {
    if cfg!(all(windows, target_arch = "x86_64")) {
        Some("simplecoding-windows-x64.exe")
    } else if cfg!(all(target_os = "macos", target_arch = "aarch64")) {
        Some("simplecoding-macos-arm64.tar.gz")
    } else if cfg!(all(target_os = "macos", target_arch = "x86_64")) {
        Some("simplecoding-macos-x64.tar.gz")
    } else if cfg!(all(target_os = "linux", target_arch = "x86_64")) {
        Some("simplecoding-linux-x64.tar.gz")
    } else {
        None
    }
}

/// `v1.2.3` → (1, 2, 3).
fn parse(v: &str) -> Option<(u64, u64, u64)> {
    let mut p = v.trim().trim_start_matches('v').split(['.', '-']);
    Some((
        p.next()?.parse().ok()?,
        p.next()?.parse().ok()?,
        p.next().unwrap_or("0").parse().ok()?,
    ))
}

pub fn newer(latest: &str, current: &str) -> bool {
    matches!((parse(latest), parse(current)), (Some(l), Some(c)) if l > c)
}

fn curl() -> Command {
    let mut c = Command::new(if cfg!(windows) { "curl.exe" } else { "curl" });
    c.args(["-fsSL", "--retry", "2", "--connect-timeout", "15"]);
    sc_adapters::process::hide_console(&mut c);
    c
}

fn run(mut cmd: Command) -> Result<Vec<u8>, String> {
    let out = cmd
        .output()
        .map_err(|e| format!("Could not run {cmd:?}: {e}"))?;
    if !out.status.success() {
        return Err(String::from_utf8_lossy(&out.stderr).trim().to_string());
    }
    Ok(out.stdout)
}

/// Senaste release-taggen, t.ex. `v0.5.0`.
pub fn latest() -> Result<String, String> {
    let mut c = curl();
    c.args([
        "--max-time",
        "30",
        "-H",
        "Accept: application/vnd.github+json",
        &format!("https://api.github.com/repos/{REPO}/releases/latest"),
    ]);
    let body = run(c)?;
    let v: serde_json::Value =
        serde_json::from_slice(&body).map_err(|e| format!("Unexpected response: {e}"))?;
    v["tag_name"]
        .as_str()
        .map(str::to_string)
        .ok_or_else(|| "No release found.".into())
}

fn old_path(exe: &Path) -> PathBuf {
    exe.with_extension("old.exe")
}

/// Tar bort filen som blev kvar efter en uppdatering på Windows.
pub fn cleanup() {
    if cfg!(windows)
        && let Ok(exe) = std::env::current_exe()
    {
        let _ = std::fs::remove_file(old_path(&exe));
    }
}

/// Laddar ner `tag` och ersätter programfilen. Den nya versionen startar vid omstart.
pub fn install(tag: &str) -> Result<(), String> {
    let asset = asset().ok_or("Automatic updates are not available for this platform.")?;
    let exe = std::env::current_exe().map_err(|e| e.to_string())?;
    let exe = exe.canonicalize().unwrap_or(exe);
    let dir = exe.parent().ok_or("Cannot find the program folder.")?;
    let tmp = tempfile::Builder::new()
        .prefix(".simplecoding-update")
        .tempdir_in(dir)
        .map_err(|e| {
            format!(
                "Cannot write to {} ({e}). Move SimpleCoding to a folder you own, or update manually.",
                dir.display()
            )
        })?;
    let file = tmp.path().join(asset);
    let mut c = curl();
    c.args(["--max-time", "600", "-o"]).arg(&file).arg(format!(
        "https://github.com/{REPO}/releases/download/{tag}/{asset}"
    ));
    run(c)?;
    replace(&exe, &file, tmp.path())
}

/// Packar upp (om det behövs) och ersätter `exe` med den nedladdade filen.
fn replace(exe: &Path, file: &Path, tmp: &Path) -> Result<(), String> {
    let name = file.to_string_lossy();
    let new = if name.ends_with(".tar.gz") {
        let mut t = Command::new("tar");
        t.arg("-xzf")
            .arg(file)
            .arg("-C")
            .arg(tmp)
            .arg("simplecoding");
        run(t)?;
        tmp.join("simplecoding")
    } else {
        file.to_path_buf()
    };
    if std::fs::metadata(&new).map(|m| m.len()).unwrap_or(0) < 1_000_000 {
        return Err("The downloaded file looks broken.".into());
    }
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        std::fs::set_permissions(&new, std::fs::Permissions::from_mode(0o755))
            .map_err(|e| e.to_string())?;
    }
    if cfg!(windows) {
        // Ett körande program kan byta namn men inte skrivas över.
        let old = old_path(exe);
        let _ = std::fs::remove_file(&old);
        std::fs::rename(exe, &old).map_err(|e| e.to_string())?;
        if let Err(e) = std::fs::rename(&new, exe) {
            let _ = std::fs::rename(&old, exe);
            return Err(e.to_string());
        }
    } else {
        std::fs::rename(&new, exe).map_err(|e| e.to_string())?;
    }
    Ok(())
}

// ---- UI ----

/// Kollar efter en ny version i bakgrunden. `manual` visar även "senaste versionen".
pub fn check(app: &App, manual: bool) {
    if app.window.get_update_state() == "downloading" || app.window.get_update_state() == "ready" {
        return;
    }
    if manual {
        app.window
            .set_update_message("Checking for updates…".into());
    }
    std::thread::spawn(move || {
        let result = latest();
        post(move |a| {
            let w = &a.window;
            match result {
                Ok(tag) if newer(&tag, VERSION) => {
                    w.set_update_version(tag.trim_start_matches('v').into());
                    w.set_update_state("available".into());
                    w.set_update_message(
                        format!("Version {} is available.", tag.trim_start_matches('v')).into(),
                    );
                }
                Ok(_) => {
                    if manual {
                        w.set_update_message(
                            format!("You have the latest version ({VERSION}).").into(),
                        );
                    }
                }
                Err(e) => {
                    if manual {
                        w.set_update_message(format!("Could not check for updates: {e}").into());
                    }
                }
            }
        });
    });
}

pub fn download(app: &App) {
    let w = &app.window;
    let tag = format!("v{}", w.get_update_version());
    w.set_update_state("downloading".into());
    w.set_update_message(format!("Downloading {tag}…").into());
    std::thread::spawn(move || {
        let result = install(&tag);
        post(move |a| {
            let w = &a.window;
            match result {
                Ok(()) => {
                    w.set_update_state("ready".into());
                    w.set_update_message(
                        format!("{tag} is installed. Restart SimpleCoding to use it.").into(),
                    );
                }
                Err(e) => {
                    w.set_update_state("available".into());
                    w.set_update_message(format!("Update failed: {e}").into());
                }
            }
        });
    });
}

/// Startar den nya versionen och avslutar. Körningar på VM:ar fortsätter i daemonen.
pub fn restart(app: &mut App) {
    if app.has_local_runs() {
        app.window
            .set_update_message("A local agent is running. Stop it or wait, then restart.".into());
        return;
    }
    match std::env::current_exe().and_then(|exe| Command::new(exe).spawn()) {
        Ok(_) => {
            app.stop_all();
            let _ = slint::quit_event_loop();
        }
        Err(e) => app
            .window
            .set_update_message(format!("Could not restart: {e}").into()),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[cfg(unix)]
    #[test]
    fn downloaded_archive_replaces_the_program() {
        let dir = tempfile::tempdir().unwrap();
        let exe = dir.path().join("simplecoding");
        std::fs::write(&exe, "old").unwrap();
        let build = dir.path().join("build");
        std::fs::create_dir(&build).unwrap();
        std::fs::write(build.join("simplecoding"), vec![7u8; 1_200_000]).unwrap();
        let tmp = dir.path().join("tmp");
        std::fs::create_dir(&tmp).unwrap();
        let archive = tmp.join("simplecoding-linux-x64.tar.gz");
        let ok = Command::new("tar")
            .arg("-czf")
            .arg(&archive)
            .arg("-C")
            .arg(&build)
            .arg("simplecoding")
            .status()
            .unwrap();
        assert!(ok.success());
        replace(&exe, &archive, &tmp).unwrap();
        assert_eq!(std::fs::metadata(&exe).unwrap().len(), 1_200_000);
        use std::os::unix::fs::PermissionsExt;
        assert_eq!(
            std::fs::metadata(&exe).unwrap().permissions().mode() & 0o777,
            0o755
        );
        // En för liten fil (t.ex. en felsida) ersätter inget.
        std::fs::write(tmp.join("bad.exe"), "404").unwrap();
        assert!(replace(&exe, &tmp.join("bad.exe"), &tmp).is_err());
    }

    #[test]
    fn versions_compare_numerically() {
        assert!(newer("v0.10.0", "0.4.0"));
        assert!(newer("v0.4.1", "0.4.0"));
        assert!(!newer("v0.4.0", "0.4.0"));
        assert!(!newer("v0.3.9", "0.4.0"));
        assert!(!newer("garbage", "0.4.0"));
        assert!(asset().is_some() || cfg!(target_arch = "aarch64"));
    }
}
