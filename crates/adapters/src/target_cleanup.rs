//! Rensar de delade target-mapparna för worktrees när disken är nästan full. Allt i dem går
//! att bygga om. Projektens egna `target/` rörs aldrig.

use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, Ordering};
use std::time::SystemTime;

/// Under så här mycket ledigt utrymme räknas disken som nästan full.
const MIN_FREE: u64 = 10 * 1024 * 1024 * 1024;

/// Slutet på namnet på en mapp som håller på att tas bort.
const DOOMED: &str = ".deleting";

/// Mappen där worktrees lägger sina delade target-mappar.
pub fn shared_target_root() -> Option<PathBuf> {
    std::env::var_os("CARGO_HOME")
        .map(PathBuf::from)
        .or_else(|| sc_core::config::home_dir().map(|h| h.join(".cargo")))
        .map(|home| home.join("worktree-target"))
}

/// Rensar i bakgrunden, så att en tur aldrig väntar på det.
pub(crate) fn start() {
    static RUNNING: AtomicBool = AtomicBool::new(false);
    let Some(root) = shared_target_root().filter(|r| r.is_dir()) else {
        return;
    };
    if free_space(&root).is_none_or(|free| free >= MIN_FREE) || RUNNING.swap(true, Ordering::SeqCst)
    {
        return;
    }
    std::thread::spawn(move || {
        prune(&root, || {
            free_space(&root).is_none_or(|free| free >= MIN_FREE)
        });
        RUNNING.store(false, Ordering::SeqCst);
    });
}

/// Tar bort en mapp i taget, den som byggdes längst sedan först, tills `enough`.
fn prune(root: &Path, enough: impl Fn() -> bool) {
    let mut dirs: Vec<(SystemTime, PathBuf)> = subdirs(root)
        .into_iter()
        .map(|dir| (last_built(&dir), dir))
        .collect();
    dirs.sort();
    for (_, dir) in dirs {
        if enough() {
            break;
        }
        if building(&dir, 2) {
            continue;
        }
        // Byt namn först: en avbruten borttagning lämnar då ingen halv target-mapp, och på
        // Windows misslyckas bytet om ett program i mappen körs.
        let mut doomed = dir.clone().into_os_string();
        if !dir.to_string_lossy().ends_with(DOOMED) {
            doomed.push(DOOMED);
            if std::fs::rename(&dir, &doomed).is_err() {
                continue;
            }
        }
        eprintln!("Low disk space: removing build cache {}", dir.display());
        if let Err(e) = std::fs::remove_dir_all(&doomed) {
            eprintln!("Could not remove {}: {e}", dir.display());
        }
    }
}

/// Riktiga undermappar; länkar följs inte.
fn subdirs(dir: &Path) -> Vec<PathBuf> {
    std::fs::read_dir(dir)
        .into_iter()
        .flatten()
        .flatten()
        .filter(|e| e.file_type().is_ok_and(|t| t.is_dir()))
        .map(|e| e.path())
        .collect()
}

/// Har cargo ett lås i mappen? Låsfilerna ligger i `<profil>/` eller `<triple>/<profil>/`.
fn building(dir: &Path, depth: u8) -> bool {
    let locked = [".cargo-lock", ".cargo-build-lock", ".cargo-artifact-lock"]
        .iter()
        .filter_map(|name| std::fs::File::open(dir.join(name)).ok())
        .any(|file| matches!(file.try_lock(), Err(std::fs::TryLockError::WouldBlock)));
    locked || depth > 0 && subdirs(dir).iter().any(|d| building(d, depth - 1))
}

/// Senaste ändringen i de översta nivåerna, dit cargo skriver vid varje bygge.
fn last_built(dir: &Path) -> SystemTime {
    fn newest(dir: &Path, depth: u8) -> SystemTime {
        let own = std::fs::metadata(dir)
            .and_then(|m| m.modified())
            .unwrap_or(SystemTime::UNIX_EPOCH);
        if depth == 0 {
            return own;
        }
        subdirs(dir)
            .iter()
            .map(|d| newest(d, depth - 1))
            .fold(own, SystemTime::max)
    }
    newest(dir, 2)
}

#[cfg(unix)]
fn free_space(path: &Path) -> Option<u64> {
    use std::os::unix::ffi::OsStrExt;
    let path = std::ffi::CString::new(path.as_os_str().as_bytes()).ok()?;
    let mut stat = std::mem::MaybeUninit::<libc::statvfs>::uninit();
    // SAFETY: `path` är nollterminerad och `stat` fylls i när anropet lyckas.
    unsafe {
        if libc::statvfs(path.as_ptr(), stat.as_mut_ptr()) != 0 {
            return None;
        }
        let stat = stat.assume_init();
        #[allow(clippy::unnecessary_cast)] // Typerna skiljer sig mellan plattformar.
        Some(stat.f_bavail as u64 * stat.f_frsize as u64)
    }
}

#[cfg(windows)]
fn free_space(path: &Path) -> Option<u64> {
    use std::os::windows::ffi::OsStrExt;
    #[link(name = "kernel32")]
    unsafe extern "system" {
        fn GetDiskFreeSpaceExW(
            directory: *const u16,
            free_to_caller: *mut u64,
            total: *mut u64,
            total_free: *mut u64,
        ) -> i32;
    }
    let path: Vec<u16> = path.as_os_str().encode_wide().chain([0]).collect();
    let mut free = 0;
    // SAFETY: `path` är nollterminerad; de två sista pekarna får vara null.
    let ok = unsafe {
        GetDiskFreeSpaceExW(
            path.as_ptr(),
            &mut free,
            std::ptr::null_mut(),
            std::ptr::null_mut(),
        )
    };
    (ok != 0).then_some(free)
}

#[cfg(not(any(unix, windows)))]
fn free_space(_: &Path) -> Option<u64> {
    None
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn removes_the_oldest_until_enough_and_skips_running_builds() {
        let root = tempfile::tempdir().unwrap();
        let make = |name: &str| {
            let profile = root.path().join(name).join("debug");
            std::fs::create_dir_all(&profile).unwrap();
            std::fs::write(profile.join(".cargo-lock"), "").unwrap();
            std::thread::sleep(std::time::Duration::from_millis(50));
            root.path().join(name)
        };
        let (busy, old, new) = (make("busy"), make("old"), make("new"));
        let lock = std::fs::File::open(busy.join("debug/.cargo-lock")).unwrap();
        lock.lock().unwrap();

        assert!(free_space(root.path()).unwrap() > 0);
        prune(root.path(), || !old.exists());
        assert!(busy.exists() && !old.exists() && new.exists());

        prune(root.path(), || false);
        assert!(busy.exists() && !new.exists());
    }
}
