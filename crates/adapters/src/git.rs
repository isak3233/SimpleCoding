//! Safe git inspection and branch switching shared by desktop and daemon.

use crate::process::{clean_env, hide_console};
use sc_core::protocol::GitChangedFile;
use std::collections::HashMap;
use std::path::Path;
use std::process::Command;

const MAX_DIFF_BYTES: usize = 200_000;
const MAX_DIFF_LINES: usize = 3_000;

#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct GitBranchInfo {
    pub is_repo: bool,
    pub current: String,
    pub branches: Vec<String>,
    pub error: Option<String>,
}

#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct GitChangesInfo {
    pub is_repo: bool,
    pub branch: String,
    pub base_ref: String,
    pub files: Vec<GitChangedFile>,
    pub error: Option<String>,
}

#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct GitFileDiffInfo {
    pub path: String,
    pub diff: String,
    pub truncated: bool,
    pub error: Option<String>,
}

fn git_cmd(dir: &Path) -> Command {
    let mut cmd = Command::new("git");
    clean_env(&mut cmd);
    hide_console(&mut cmd);
    let nul = if cfg!(windows) { "NUL" } else { "/dev/null" };
    cmd.args([
        "-c",
        &format!("core.hooksPath={nul}"),
        "-c",
        "safe.bareRepository=explicit",
        "-c",
        "core.fsmonitor=false",
    ])
    .arg("-C")
    .arg(dir)
    .env("GIT_NO_LAZY_FETCH", "1");
    cmd
}

fn run_git(dir: &Path, args: &[&str]) -> Result<String, String> {
    let out = git_cmd(dir)
        .args(args)
        .output()
        .map_err(|e| format!("Could not run git: {e}"))?;
    if out.status.success() {
        Ok(String::from_utf8_lossy(&out.stdout).into_owned())
    } else {
        let stderr = String::from_utf8_lossy(&out.stderr).trim().to_string();
        let stdout = String::from_utf8_lossy(&out.stdout).trim().to_string();
        Err(if !stderr.is_empty() { stderr } else { stdout })
    }
}

fn is_repo(dir: &Path) -> bool {
    dir.is_dir()
        && run_git(dir, &["rev-parse", "--is-inside-work-tree"]).is_ok_and(|s| s.trim() == "true")
}

fn valid_branch_name(branch: &str) -> bool {
    !branch.is_empty()
        && branch.len() <= 255
        && !branch.starts_with('-')
        && !branch.chars().any(|c| c.is_control())
        && !branch.contains("..")
}

fn valid_rel_path(path: &str) -> bool {
    if path.is_empty() || path.contains('\0') {
        return false;
    }
    let p = Path::new(path);
    !p.is_absolute()
        && !p
            .components()
            .any(|c| matches!(c, std::path::Component::ParentDir))
}

/// Returns whether `dir` is a git repo, its current branch, and local branches.
pub fn branch_info(dir: &Path) -> GitBranchInfo {
    if !is_repo(dir) {
        return GitBranchInfo::default();
    }
    let current = run_git(dir, &["symbolic-ref", "--short", "HEAD"])
        .map(|s| s.trim().to_string())
        .or_else(|_| {
            run_git(dir, &["rev-parse", "--short", "HEAD"]).map(|s| format!("HEAD ({})", s.trim()))
        })
        .unwrap_or_default();
    let branches = run_git(
        dir,
        &[
            "for-each-ref",
            "--sort=-committerdate",
            "--format=%(refname:short)",
            "refs/heads",
        ],
    )
    .map(|out| {
        out.lines()
            .map(str::trim)
            .filter(|l| !l.is_empty())
            .map(str::to_string)
            .collect()
    })
    .unwrap_or_default();
    GitBranchInfo {
        is_repo: true,
        current,
        branches,
        error: None,
    }
}

/// Switches `dir` to an existing local branch and returns the updated branch info.
pub fn switch_branch(dir: &Path, branch: &str) -> GitBranchInfo {
    let branch = branch.trim();
    if !is_repo(dir) {
        return GitBranchInfo::default();
    }
    if !valid_branch_name(branch) {
        let mut info = branch_info(dir);
        info.error = Some("Invalid branch name.".into());
        return info;
    }
    let mut info = branch_info(dir);
    if !info.branches.iter().any(|b| b == branch) {
        info.error = Some(format!("Branch '{branch}' does not exist locally."));
        return info;
    }
    if info.current == branch {
        return info;
    }
    let switch_res = run_git(dir, &["switch", "--", branch])
        .or_else(|_| run_git(dir, &["checkout", "--", branch]));
    match switch_res {
        Ok(_) => branch_info(dir),
        Err(e) => {
            info.error = Some(format!("Could not switch branch: {e}"));
            info
        }
    }
}

/// Resolves the comparison base ref (`main`, `origin/main`, `master`, `origin/master`, or `HEAD`)
/// and the effective merge-base commit SHA for diffing.
pub fn resolve_base_ref(dir: &Path) -> (String, String) {
    for candidate in ["main", "origin/main", "master", "origin/master", "HEAD"] {
        if run_git(dir, &["rev-parse", "--verify", "--quiet", candidate]).is_ok() {
            if candidate == "HEAD" {
                return ("HEAD".into(), "HEAD".into());
            }
            let base_commit = run_git(dir, &["merge-base", candidate, "HEAD"])
                .map(|s| s.trim().to_string())
                .ok()
                .filter(|s| !s.is_empty())
                .unwrap_or_else(|| candidate.to_string());
            return (candidate.to_string(), base_commit);
        }
    }
    ("HEAD".into(), String::new())
}

/// Lists files changed on the current branch relative to `main` (or fallback base) plus untracked files.
pub fn changed_files(dir: &Path) -> GitChangesInfo {
    if !is_repo(dir) {
        return GitChangesInfo::default();
    }
    let info = branch_info(dir);
    let (base_label, base_commit) = resolve_base_ref(dir);
    let mut files: Vec<GitChangedFile> = Vec::new();
    let mut stats: HashMap<String, (u32, u32)> = HashMap::new();

    if !base_commit.is_empty() {
        if let Ok(numstat) = run_git(dir, &["diff", "--numstat", &base_commit]) {
            for line in numstat.lines() {
                let mut parts = line.splitn(3, '\t');
                let (Some(add_s), Some(del_s), Some(path)) =
                    (parts.next(), parts.next(), parts.next())
                else {
                    continue;
                };
                let add = add_s.parse::<u32>().unwrap_or(0);
                let del = del_s.parse::<u32>().unwrap_or(0);
                stats.insert(path.trim().to_string(), (add, del));
            }
        }
        if let Ok(names) = run_git(dir, &["diff", "--name-status", &base_commit]) {
            for line in names.lines() {
                let mut parts = line.split('\t');
                let Some(code_raw) = parts.next() else {
                    continue;
                };
                let code = code_raw
                    .chars()
                    .next()
                    .map(|c| c.to_string())
                    .unwrap_or_else(|| "M".into());
                let Some(path) = parts.next_back().map(str::trim).filter(|p| !p.is_empty()) else {
                    continue;
                };
                let (additions, deletions) = stats.get(path).copied().unwrap_or((0, 0));
                files.push(GitChangedFile {
                    path: path.to_string(),
                    status: code,
                    additions,
                    deletions,
                });
            }
        }
    }

    if let Ok(untracked) = run_git(dir, &["ls-files", "--others", "--exclude-standard"]) {
        for line in untracked.lines() {
            let path = line.trim();
            if path.is_empty() || files.iter().any(|f| f.path == path) {
                continue;
            }
            let additions = std::fs::read(dir.join(path))
                .ok()
                .filter(|b| !b.contains(&0))
                .map(|b| String::from_utf8_lossy(&b).lines().count() as u32)
                .unwrap_or(0);
            files.push(GitChangedFile {
                path: path.to_string(),
                status: "?".into(),
                additions,
                deletions: 0,
            });
        }
    }

    files.sort_by(|a, b| a.path.cmp(&b.path));
    GitChangesInfo {
        is_repo: true,
        branch: info.current,
        base_ref: base_label,
        files,
        error: None,
    }
}

fn cap_diff(raw: String) -> (String, bool) {
    let mut out = String::new();
    let mut truncated = false;
    for (idx, line) in raw.lines().enumerate() {
        if idx >= MAX_DIFF_LINES || out.len() + line.len() + 1 > MAX_DIFF_BYTES {
            truncated = true;
            break;
        }
        if idx > 0 {
            out.push('\n');
        }
        out.push_str(line);
    }
    (out, truncated)
}

/// Returns the unified diff for `path` against `main` (or fallback base).
/// Untracked files are formatted as added lines safely in Rust without spawning `--no-index`.
pub fn file_diff(dir: &Path, path: &str) -> GitFileDiffInfo {
    let path = path.trim();
    if !is_repo(dir) {
        return GitFileDiffInfo {
            path: path.to_string(),
            error: Some("Not a git repository.".into()),
            ..Default::default()
        };
    }
    if !valid_rel_path(path) {
        return GitFileDiffInfo {
            path: path.to_string(),
            error: Some("Invalid file path.".into()),
            ..Default::default()
        };
    }
    let (_, base_commit) = resolve_base_ref(dir);
    let tracked = !base_commit.is_empty()
        && run_git(dir, &["ls-files", "--error-unmatch", "--", path]).is_ok();
    let raw = if tracked {
        match run_git(
            dir,
            &[
                "diff",
                "--no-color",
                "--no-ext-diff",
                &base_commit,
                "--",
                path,
            ],
        ) {
            Ok(d) => d,
            Err(e) => {
                return GitFileDiffInfo {
                    path: path.to_string(),
                    error: Some(e),
                    ..Default::default()
                };
            }
        }
    } else {
        let full = dir.join(path);
        match std::fs::read(&full) {
            Ok(bytes) if bytes.contains(&0) => {
                return GitFileDiffInfo {
                    path: path.to_string(),
                    diff: "Binary file (preview unavailable)".into(),
                    truncated: false,
                    error: None,
                };
            }
            Ok(bytes) => {
                let text = String::from_utf8_lossy(&bytes);
                let mut d = format!(
                    "--- /dev/null\n+++ b/{path}\n@@ -0,0 +1,{} @@\n",
                    text.lines().count()
                );
                for line in text.lines() {
                    d.push('+');
                    d.push_str(line);
                    d.push('\n');
                }
                d
            }
            Err(e) => {
                return GitFileDiffInfo {
                    path: path.to_string(),
                    error: Some(format!("Could not read file: {e}")),
                    ..Default::default()
                };
            }
        }
    };
    let (diff, truncated) = cap_diff(raw);
    GitFileDiffInfo {
        path: path.to_string(),
        diff,
        truncated,
        error: None,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn init_repo() -> std::path::PathBuf {
        let dir = std::env::temp_dir().join(format!("sc-git-test-{}", uuid::Uuid::new_v4()));
        std::fs::create_dir_all(&dir).unwrap();
        let run = |args: &[&str]| {
            let status = Command::new("git")
                .args(args)
                .current_dir(&dir)
                .status()
                .unwrap();
            assert!(status.success(), "git {args:?} failed");
        };
        run(&["init", "-b", "main"]);
        run(&["config", "user.email", "test@example.com"]);
        run(&["config", "user.name", "Test"]);
        std::fs::write(dir.join("a.txt"), "one\ntwo\n").unwrap();
        run(&["add", "a.txt"]);
        run(&["commit", "-m", "init"]);
        dir
    }

    #[test]
    fn branches_switch_changes_and_diff() {
        let dir = init_repo();
        let info = branch_info(&dir);
        assert!(info.is_repo);
        assert_eq!(info.current, "main");
        assert_eq!(info.branches, vec!["main"]);

        // Invalid branch and traversal rejected.
        assert!(switch_branch(&dir, "-bad").error.is_some());
        assert!(file_diff(&dir, "../secret").error.is_some());

        let status = Command::new("git")
            .args(["checkout", "-b", "feat"])
            .current_dir(&dir)
            .status()
            .unwrap();
        assert!(status.success());
        std::fs::write(dir.join("a.txt"), "one\nTWO\nthree\n").unwrap();
        std::fs::write(dir.join("new.txt"), "hello\n").unwrap();

        let changes = changed_files(&dir);
        assert!(changes.is_repo);
        assert_eq!(changes.branch, "feat");
        assert_eq!(changes.base_ref, "main");
        assert!(
            changes
                .files
                .iter()
                .any(|f| f.path == "a.txt" && f.status == "M")
        );
        assert!(
            changes
                .files
                .iter()
                .any(|f| f.path == "new.txt" && f.status == "?")
        );

        let d = file_diff(&dir, "a.txt");
        assert!(d.error.is_none());
        assert!(d.diff.contains("-two") && d.diff.contains("+TWO"));

        let u = file_diff(&dir, "new.txt");
        assert!(u.error.is_none());
        assert!(u.diff.contains("+hello"));

        let switched = switch_branch(&dir, "main");
        assert!(switched.error.is_none());
        assert_eq!(switched.current, "main");

        let _ = std::fs::remove_dir_all(&dir);
    }
}
