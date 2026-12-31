//! De delade target-mapparna för worktrees. De rensas bara när användaren själv väljer det,
//! aldrig automatiskt. Projektens egna `target/` rörs aldrig.

use std::path::{Path, PathBuf};

/// Slutet på namnet på en mapp som håller på att tas bort.
const DOOMED: &str = ".deleting";

/// Mappen där worktrees lägger sina delade target-mappar.
pub fn shared_target_root() -> Option<PathBuf> {
    std::env::var_os("CARGO_HOME")
        .map(PathBuf::from)
        .or_else(|| sc_core::config::home_dir().map(|h| h.join(".cargo")))
        .map(|home| home.join("worktree-target"))
}

/// Resultatet av en rensning, i antal mappar.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct Cleared {
    pub removed: usize,
    /// Hoppades över: ett bygge pågår eller ett program i mappen körs.
    pub in_use: usize,
    /// Kunde bara tas bort delvis.
    pub failed: usize,
}

/// Tar bort de delade target-mapparna. Får bara anropas när användaren har bett om det.
/// Kan ta lång tid, så kör den inte i UI-tråden.
pub fn clear_shared_targets() -> Cleared {
    shared_target_root().map_or_else(Cleared::default, |root| clear_shared_targets_in(&root))
}

/// Hur stora target-mapparna i `root` är i byte; `None` när det inte finns någon att ta
/// bort. Går igenom alla filer, så kör den inte i UI-tråden. Länkar följs inte.
pub fn shared_targets_size(root: &Path) -> Option<u64> {
    let dirs = subdirs(root);
    if dirs.is_empty() {
        return None;
    }
    let mut left = dirs;
    let mut bytes = 0u64;
    while let Some(dir) = left.pop() {
        for entry in std::fs::read_dir(dir).into_iter().flatten().flatten() {
            match entry.file_type() {
                Ok(t) if t.is_dir() => left.push(entry.path()),
                Ok(t) if t.is_file() => {
                    bytes = bytes.saturating_add(entry.metadata().map_or(0, |m| m.len()));
                }
                _ => {}
            }
        }
    }
    Some(bytes)
}

/// Som [`clear_shared_targets`], för en given mapp.
pub fn clear_shared_targets_in(root: &Path) -> Cleared {
    let mut result = Cleared::default();
    for dir in subdirs(root) {
        if building(&dir, 2) {
            result.in_use += 1;
            continue;
        }
        // Byt namn först: en avbruten borttagning lämnar då ingen halv target-mapp, och på
        // Windows misslyckas bytet om ett program i mappen körs.
        let mut doomed = dir.clone().into_os_string();
        if !dir.to_string_lossy().ends_with(DOOMED) {
            doomed.push(DOOMED);
            if std::fs::rename(&dir, &doomed).is_err() {
                result.in_use += 1;
                continue;
            }
        }
        match std::fs::remove_dir_all(&doomed) {
            Ok(()) => result.removed += 1,
            Err(_) => result.failed += 1,
        }
    }
    result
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

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_size_counts_only_what_can_be_removed() {
        let root = tempfile::tempdir().unwrap();
        assert_eq!(shared_targets_size(&root.path().join("missing")), None);
        std::fs::write(root.path().join("loose"), "abc").unwrap();
        assert_eq!(shared_targets_size(root.path()), None);
        let deep = root.path().join("repo/debug/deps");
        std::fs::create_dir_all(&deep).unwrap();
        assert_eq!(shared_targets_size(root.path()), Some(0));
        std::fs::write(deep.join("a.rlib"), [0u8; 1000]).unwrap();
        std::fs::write(root.path().join("repo/b"), [0u8; 24]).unwrap();
        assert_eq!(shared_targets_size(root.path()), Some(1024));
    }

    #[test]
    fn clears_everything_except_running_builds() {
        let root = tempfile::tempdir().unwrap();
        for name in ["busy", "idle", "half.deleting"] {
            let profile = root.path().join(name).join("debug");
            std::fs::create_dir_all(&profile).unwrap();
            std::fs::write(profile.join(".cargo-lock"), "").unwrap();
        }
        let busy = root.path().join("busy");
        let lock = std::fs::File::open(busy.join("debug/.cargo-lock")).unwrap();
        lock.lock().unwrap();

        let result = clear_shared_targets_in(root.path());
        assert_eq!((result.removed, result.in_use, result.failed), (2, 1, 0));
        assert_eq!(subdirs(root.path()), [busy]);
    }
}
