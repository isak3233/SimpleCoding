//! Automatisk uppdatering: kollar senaste GitHub-release vid start och var sjätte timme.
//! **Update** laddar ner rätt fil för plattformen, byter ut programfilen och **Restart**
//! startar den nya versionen. Använder `curl` och `tar`, som finns i Windows 10+, macOS och
//! Linux, så att appen inte behöver ett eget TLS-bibliotek.

use crate::app::{App, post};
use std::path::{Path, PathBuf};
use std::process::Command;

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

pub use sc_adapters::release::newer;

fn run(mut cmd: Command) -> Result<Vec<u8>, String> {
    let out = cmd
        .output()
        .map_err(|e| format!("Could not run {cmd:?}: {e}"))?;
    if !out.status.success() {
        return Err(String::from_utf8_lossy(&out.stderr).trim().to_string());
    }
    Ok(out.stdout)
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
fn install(tag: &str) -> Result<PathBuf, String> {
    let asset = asset().ok_or("Automatic updates are not available for this platform.")?;
    let exe = std::env::current_exe().map_err(|e| e.to_string())?;
    let exe = exe.canonicalize().unwrap_or(exe);
    let dir = exe.parent().ok_or("Cannot find the program folder.")?;
    let tmp = sc_adapters::release::staging_dir(dir).map_err(|e| {
        format!(
            "Cannot write to {} ({e}). Move SimpleCoding to a folder you own, or update manually.",
            dir.display()
        )
    })?;
    let file = tmp.path().join(asset);
    let release = sc_adapters::release::latest().map_err(|e| e.to_string())?;
    if release.tag != tag {
        return Err("The latest release changed. Check again.".into());
    }
    release
        .download(VERSION, asset, &file)
        .map_err(|e| e.to_string())?;
    replace(&exe, &file, tmp.path())?;
    // On Linux current_exe now refers to the unlinked, old executable.
    Ok(exe)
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
    use std::sync::atomic::{AtomicBool, Ordering};
    static CHECKING: AtomicBool = AtomicBool::new(false);
    if app.window.get_update_state() == "restart-failed" {
        app.window.set_update_state("ready".into());
        return;
    }
    if app.window.get_update_state() == "downloading" || app.window.get_update_state() == "ready" {
        return;
    }
    if CHECKING.swap(true, Ordering::AcqRel) {
        return;
    }
    if manual {
        app.window
            .set_update_message("Checking for updates…".into());
    }
    std::thread::spawn(move || {
        let result = sc_adapters::release::latest().map(|r| r.tag);
        post(move |a| {
            CHECKING.store(false, Ordering::Release);
            let w = &a.window;
            if matches!(w.get_update_state().as_str(), "downloading" | "ready") {
                return;
            }
            match result {
                Ok(tag) if newer(&tag, VERSION) => {
                    w.set_update_version(tag.trim_start_matches('v').into());
                    w.set_update_state("available".into());
                    w.set_update_message(
                        format!("Version {} is available.", tag.trim_start_matches('v')).into(),
                    );
                    if a.config.update_automatically {
                        download(a);
                    }
                }
                Ok(_) => {
                    w.set_update_state("".into());
                    if manual {
                        w.set_update_message(
                            format!("You have the latest version ({VERSION}).").into(),
                        );
                    }
                }
                Err(e) => {
                    if manual || a.config.update_automatically {
                        w.set_update_message(format!("Could not check for updates: {e}").into());
                    }
                }
            }
        });
    });
}

pub fn download(app: &App) {
    let w = &app.window;
    if w.get_update_state() != "available" {
        return;
    }
    let tag = format!("v{}", w.get_update_version());
    w.set_update_state("downloading".into());
    w.set_update_message(format!("Downloading {tag}…").into());
    std::thread::spawn(move || {
        let result = install(&tag);
        post(move |a| {
            let w = &a.window;
            match result {
                Ok(program) => {
                    a.updated_program = Some(program);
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

#[derive(serde::Serialize, serde::Deserialize)]
pub(crate) struct Handover {
    pub hidden: bool,
    pub chat: Option<uuid::Uuid>,
    position: (i32, i32),
    size: (u32, u32),
    maximized: bool,
    minimized: bool,
}
impl Handover {
    pub fn restore_window(&self, w: &slint::Window) {
        w.set_position(slint::PhysicalPosition::new(
            self.position.0,
            self.position.1,
        ));
        if self.size.0 > 0 && self.size.1 > 0 {
            w.set_size(slint::PhysicalSize::new(self.size.0, self.size.1));
        }
        w.set_maximized(self.maximized);
        w.set_minimized(self.minimized);
    }
}
/// Startar den nya versionen och avslutar. Körningar på VM:ar fortsätter i daemonen.
pub fn restart(app: &mut App) {
    if app.has_local_runs() {
        app.window
            .set_update_message("A local agent is running. Stop it or wait, then restart.".into());
        return;
    }
    use slint::ComponentHandle;
    let Some(program) = app.updated_program.as_ref() else {
        return;
    };
    let window = app.window.window();
    let position = window.position();
    let size = window.size();
    let state = Handover {
        hidden: app.background.is_active(),
        chat: app.current_session().map(|s| s.id),
        position: (position.x, position.y),
        size: (size.width, size.height),
        maximized: window.is_maximized(),
        minimized: window.is_minimized(),
    };
    let result = serde_json::to_string(&state)
        .map_err(std::io::Error::other)
        .and_then(|state| {
            Command::new(program)
                .arg("--after-update")
                .arg(state)
                .spawn()
        });
    match result {
        Ok(_) => {
            app.stop_all();
            app.exit_event_loop();
        }
        Err(e) => {
            app.window.set_update_state("restart-failed".into());
            app.window
                .set_update_message(format!("Could not restart: {e}").into());
        }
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
