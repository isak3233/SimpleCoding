//! En instans åt gången per datamapp. Låset tas före databasen så att en andra start inte
//! kör `reset_running` eller avbryter hjälpagenter som körs i en dold instans.

use std::fs::{File, OpenOptions, TryLockError};
use std::path::{Path, PathBuf};
use std::time::{Duration, Instant};
use uuid::Uuid;

const LOCK_FILE: &str = "app.lock";
const REQUEST_FILE: &str = "show-window";
const WAIT_TIMEOUT: Duration = Duration::from_secs(10);
const POLL_INTERVAL: Duration = Duration::from_millis(50);

/// Hålls vid liv under hela processen; när den släpps frigör OS:et fillåset.
pub struct InstanceLock {
    _file: Option<File>,
}

/// Filen som en andra start skapar för att be den körande instansen visa sitt fönster.
pub fn request_path(data_dir: &Path) -> PathBuf {
    data_dir.join(REQUEST_FILE)
}

/// Kontrollerar om en annan instans bett om att fönstret ska visas, och förbrukar begäran.
pub fn take_request(path: &Path) -> bool {
    std::fs::remove_file(path).is_ok()
}

/// Wait for the process that installed the update without asking it to show its window.
pub fn handover(data_dir: &Path) -> anyhow::Result<InstanceLock> {
    let file = open_lock_file(&data_dir.join(LOCK_FILE))?;
    file.lock()?;
    Ok(InstanceLock { _file: Some(file) })
}
/// Tar instanslåset i `data_dir`, eller ber den körande instansen visa sitt fönster.
/// Returnerar `Ok(Some(lock))` om den här processen ska starta normalt, eller `Ok(None)` om
/// den körande instansen tog emot visningsbegäran och den här processen ska avslutas tyst.
pub fn acquire(data_dir: &Path) -> anyhow::Result<Option<InstanceLock>> {
    acquire_with_timeout(data_dir, WAIT_TIMEOUT)
}

pub(crate) fn acquire_with_timeout(
    data_dir: &Path,
    timeout: Duration,
) -> anyhow::Result<Option<InstanceLock>> {
    let lock_path = data_dir.join(LOCK_FILE);
    let req_path = request_path(data_dir);
    let file = open_lock_file(&lock_path)
        .map_err(|e| anyhow::anyhow!("could not open {}: {e}", lock_path.display()))?;

    match file.try_lock() {
        Ok(()) => {
            let _ = std::fs::remove_file(&req_path);
            return Ok(Some(InstanceLock { _file: Some(file) }));
        }
        Err(TryLockError::Error(e)) => {
            warn_unsupported(&lock_path, &e);
            let _ = std::fs::remove_file(&req_path);
            return Ok(Some(InstanceLock { _file: None }));
        }
        Err(TryLockError::WouldBlock) => {}
    }

    // En annan instans håller låset: skriv en visningsbegäran och vänta på att antingen
    // begäran förbrukas (fönstret visas) eller låset släpps (t.ex. vid `update::restart`).
    let token = Uuid::new_v4().to_string();
    sc_core::private::write(&req_path, &token)
        .map_err(|e| anyhow::anyhow!("could not write {}: {e}", req_path.display()))?;

    let deadline = Instant::now() + timeout;
    loop {
        let now = Instant::now();
        let remaining = deadline.saturating_duration_since(now);
        if !remaining.is_zero() {
            std::thread::sleep(POLL_INTERVAL.min(remaining));
        }

        match file.try_lock() {
            Ok(()) => {
                // Rensa vår egen (eller kvarlämnad) begäran nu när låset är vårt.
                let _ = std::fs::remove_file(&req_path);
                return Ok(Some(InstanceLock { _file: Some(file) }));
            }
            Err(TryLockError::Error(e)) => {
                warn_unsupported(&lock_path, &e);
                let _ = std::fs::remove_file(&req_path);
                return Ok(Some(InstanceLock { _file: None }));
            }
            Err(TryLockError::WouldBlock) => {
                if !req_path.exists() {
                    return Ok(None);
                }
            }
        }

        if Instant::now() >= deadline {
            remove_if_ours(&req_path, &token);
            anyhow::bail!(
                "SimpleCoding is already running in {} and did not respond within {} s.",
                data_dir.display(),
                timeout.as_secs().max(1)
            );
        }
    }
}

/// Filsystem utan stöd för låsning ska inte hindra appen från att starta.
fn warn_unsupported(lock_path: &Path, err: &std::io::Error) {
    eprintln!(
        "Could not lock {} ({err}); continuing without single-instance lock.",
        lock_path.display()
    );
}

fn open_lock_file(path: &Path) -> std::io::Result<File> {
    let mut opts = OpenOptions::new();
    opts.read(true).write(true).create(true);
    #[cfg(unix)]
    std::os::unix::fs::OpenOptionsExt::mode(&mut opts, 0o600);
    opts.open(path)
}

fn remove_if_ours(path: &Path, token: &str) {
    if std::fs::read_to_string(path).ok().as_deref() == Some(token) {
        let _ = std::fs::remove_file(path);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn update_handover_waits_without_a_show_request() {
        let dir = tempfile::tempdir().unwrap();
        let old = acquire(dir.path()).unwrap().unwrap();
        let path = dir.path().to_owned();
        let waiter = std::thread::spawn(move || handover(&path).unwrap());
        std::thread::sleep(Duration::from_millis(100));
        assert!(!waiter.is_finished());
        assert!(!request_path(dir.path()).exists());
        drop(old);
        drop(waiter.join().unwrap());
    }

    #[test]
    fn second_attempt_fails_while_held_and_cleans_up_its_request() {
        let dir = tempfile::tempdir().unwrap();
        let lock = acquire_with_timeout(dir.path(), Duration::from_millis(200))
            .unwrap()
            .expect("first instance gets lock");

        let err = acquire_with_timeout(dir.path(), Duration::from_millis(150))
            .err()
            .expect("second attempt times out while lock is held");
        assert!(
            err.to_string().contains("already running"),
            "unexpected error: {err}"
        );
        assert!(!request_path(dir.path()).exists());
        drop(lock);
    }

    #[test]
    fn request_file_is_created_and_consumed_by_running_instance() {
        let dir = tempfile::tempdir().unwrap();
        let lock = acquire_with_timeout(dir.path(), Duration::from_millis(200))
            .unwrap()
            .expect("first instance gets lock");
        let req = request_path(dir.path());
        assert!(!req.exists());

        let dir_path = dir.path().to_path_buf();
        let waiter =
            std::thread::spawn(move || acquire_with_timeout(&dir_path, Duration::from_secs(2)));

        let deadline = Instant::now() + Duration::from_secs(2);
        while !req.exists() {
            assert!(Instant::now() < deadline, "request file was never created");
            std::thread::sleep(Duration::from_millis(10));
        }
        assert!(take_request(&req));
        assert!(!take_request(&req));

        let second = waiter.join().unwrap().unwrap();
        assert!(second.is_none(), "second process should exit after handoff");
        drop(lock);
    }

    #[test]
    fn waiting_process_gets_lock_when_released_and_removes_request() {
        let dir = tempfile::tempdir().unwrap();
        let lock = acquire_with_timeout(dir.path(), Duration::from_millis(200))
            .unwrap()
            .expect("first instance gets lock");
        let req = request_path(dir.path());

        let dir_path = dir.path().to_path_buf();
        let waiter =
            std::thread::spawn(move || acquire_with_timeout(&dir_path, Duration::from_secs(2)));

        let deadline = Instant::now() + Duration::from_secs(2);
        while !req.exists() {
            assert!(Instant::now() < deadline, "request file was never created");
            std::thread::sleep(Duration::from_millis(10));
        }
        // Simulera `update::restart`: den gamla instansen avslutas utan att förbruka begäran.
        drop(lock);

        let acquired = waiter.join().unwrap().unwrap();
        assert!(acquired.is_some(), "waiting process should acquire lock");
        assert!(
            !req.exists(),
            "new primary must remove its own request file"
        );
    }

    #[test]
    fn leftover_request_is_removed_and_data_dirs_are_independent() {
        let dir_a = tempfile::tempdir().unwrap();
        let dir_b = tempfile::tempdir().unwrap();
        let req_a = request_path(dir_a.path());
        std::fs::write(&req_a, "stale").unwrap();

        let lock_a = acquire_with_timeout(dir_a.path(), Duration::from_millis(200))
            .unwrap()
            .expect("dir A acquires lock");
        assert!(!req_a.exists());

        let lock_b = acquire_with_timeout(dir_b.path(), Duration::from_millis(200))
            .unwrap()
            .expect("dir B is independent");

        drop(lock_a);
        drop(lock_b);
    }

    #[cfg(unix)]
    #[test]
    fn child_process_does_not_inherit_lock_handle() {
        let dir = tempfile::tempdir().unwrap();
        let lock = acquire_with_timeout(dir.path(), Duration::from_millis(200))
            .unwrap()
            .expect("parent acquires lock");

        // Ett barn som lever vidare efter att föräldern släppt låset får inte blockera nästa start.
        let mut child = std::process::Command::new("/bin/sh")
            .args(["-c", "sleep 5"])
            .spawn()
            .unwrap();
        drop(lock);

        let next = acquire_with_timeout(dir.path(), Duration::from_millis(200)).unwrap();
        let _ = child.kill();
        let _ = child.wait();
        assert!(
            next.is_some(),
            "leftover child must not keep the lock file locked"
        );
    }
}
