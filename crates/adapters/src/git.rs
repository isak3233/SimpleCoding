//! Safe git inspection and branch switching shared by desktop and daemon.

use crate::process::{clean_env, hide_console};
use sc_core::protocol::GitChangedFile;
use std::collections::HashMap;
use std::io::Read;
use std::path::{Path, PathBuf};
use std::process::Command;

const MAX_DIFF_BYTES: usize = 200_000;
const MAX_DIFF_LINES: usize = 3_000;
const MAX_WHOLE_BYTES: usize = 1_500_000;
const MAX_WHOLE_LINES: usize = 20_000;
/// A larger new file only gets the line count of its first part.
const MAX_COUNTED_BYTES: usize = 2_000_000;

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
    pub whole: bool,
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
    Path::new(path).components().all(|c| {
        matches!(
            c,
            std::path::Component::Normal(_) | std::path::Component::CurDir
        )
    })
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

/// The top folder of the work tree. Git reports paths relative to it, also when the chat's
/// folder is a subfolder.
fn toplevel(dir: &Path) -> Option<PathBuf> {
    let out = run_git(dir, &["rev-parse", "--show-toplevel"]).ok()?;
    let top = out.trim_end_matches(['\r', '\n']);
    (!top.is_empty()).then(|| PathBuf::from(top))
}

/// The commit (or, before the first commit, the empty tree) that changes are compared with.
fn diff_base(dir: &Path) -> (String, String) {
    let (label, commit) = resolve_base_ref(dir);
    if commit.is_empty() {
        (label, "4b825dc642cb6eb9a060e54bf8d69288fbee4904".into())
    } else {
        (label, commit)
    }
}

/// `git diff` without anything from the repo's config that could run a program.
const DIFF: [&str; 6] = [
    "--literal-pathspecs",
    "diff",
    "--no-color",
    "--no-ext-diff",
    "--no-textconv",
    "-M",
];

fn run_diff(dir: &Path, extra: &[&str], base: &str, paths: &[&str]) -> Result<String, String> {
    let mut args = DIFF.to_vec();
    args.extend_from_slice(extra);
    args.extend([base, "--"]);
    args.extend_from_slice(paths);
    run_git(dir, &args)
}

/// Tracked files that differ from `base`, including staged and unstaged changes.
fn tracked_changes(dir: &Path, base: &str) -> Vec<GitChangedFile> {
    let mut files = Vec::new();
    let names = run_diff(dir, &["--name-status", "-z"], base, &[]).unwrap_or_default();
    let mut parts = names.split('\0');
    while let (Some(code), Some(first)) = (parts.next(), parts.next()) {
        let status: String = code.chars().take(1).collect();
        // A rename or copy lists the old path first.
        let (old_path, path) = if status == "R" || status == "C" {
            match parts.next() {
                Some(new) => (Some(first.to_string()), new),
                None => break,
            }
        } else {
            (None, first)
        };
        files.push(GitChangedFile {
            path: path.to_string(),
            old_path,
            status,
            additions: 0,
            deletions: 0,
        });
    }
    let stats = run_diff(dir, &["--numstat", "-z"], base, &[]).unwrap_or_default();
    let mut counts: HashMap<&str, (u32, u32)> = HashMap::new();
    let mut parts = stats.split('\0');
    while let Some(entry) = parts.next() {
        let mut fields = entry.splitn(3, '\t');
        let (Some(add), Some(del), Some(path)) = (fields.next(), fields.next(), fields.next())
        else {
            continue;
        };
        // An empty path means a rename: the old and the new path follow.
        let path = if path.is_empty() {
            let (_, Some(new)) = (parts.next(), parts.next()) else {
                break;
            };
            new
        } else {
            path
        };
        // Binary files have "-".
        counts.insert(path, (add.parse().unwrap_or(0), del.parse().unwrap_or(0)));
    }
    for f in &mut files {
        (f.additions, f.deletions) = counts.get(f.path.as_str()).copied().unwrap_or((0, 0));
    }
    files
}

fn untracked_files(dir: &Path, paths: &[&str]) -> Vec<String> {
    let mut args = vec![
        "--literal-pathspecs",
        "ls-files",
        "-z",
        "--others",
        "--exclude-standard",
        "--",
    ];
    args.extend_from_slice(paths);
    run_git(dir, &args)
        .map(|out| {
            out.split('\0')
                .filter(|p| !p.is_empty())
                .map(str::to_string)
                .collect()
        })
        .unwrap_or_default()
}

enum Content {
    Text(String, bool),
    Binary,
    Link(String),
}

/// A file in the work tree, at most `max` bytes. A symbolic link is never followed.
fn read_work_file(path: &Path, max: usize) -> std::io::Result<Content> {
    let meta = std::fs::symlink_metadata(path)?;
    if meta.file_type().is_symlink() {
        let target = std::fs::read_link(path)?;
        return Ok(Content::Link(target.display().to_string()));
    }
    if !meta.is_file() {
        return Err(std::io::Error::other("Not a regular file"));
    }
    let mut bytes = Vec::new();
    std::fs::File::open(path)?
        .take(max as u64 + 1)
        .read_to_end(&mut bytes)?;
    let cut = bytes.len() > max;
    bytes.truncate(max);
    if bytes.contains(&0) {
        return Ok(Content::Binary);
    }
    Ok(Content::Text(
        String::from_utf8_lossy(&bytes).into_owned(),
        cut,
    ))
}

/// Lists files changed on the current branch relative to `main` (or fallback base) plus untracked files.
pub fn changed_files(dir: &Path) -> GitChangesInfo {
    if !is_repo(dir) {
        return GitChangesInfo::default();
    }
    let info = branch_info(dir);
    let top = toplevel(dir).unwrap_or_else(|| dir.to_path_buf());
    let (base_label, base_commit) = diff_base(&top);
    let mut files = tracked_changes(&top, &base_commit);
    for path in untracked_files(&top, &[]) {
        if files.iter().any(|f| f.path == path) {
            continue;
        }
        let additions = match read_work_file(&top.join(&path), MAX_COUNTED_BYTES) {
            Ok(Content::Text(text, _)) => text.lines().count() as u32,
            _ => 0,
        };
        files.push(GitChangedFile {
            path,
            old_path: None,
            status: "?".into(),
            additions,
            deletions: 0,
        });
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

fn cap_diff(raw: String, max_lines: usize, max_bytes: usize) -> (String, bool) {
    let mut out = String::new();
    let mut truncated = false;
    for (idx, line) in raw.split_terminator('\n').enumerate() {
        if idx >= max_lines || out.len() + line.len() + 1 > max_bytes {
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

/// The whole text as a hunk: added lines for a new file, context for an unchanged one.
fn as_hunk(text: &str, added: bool) -> String {
    let count = text.lines().count();
    if count == 0 {
        return String::new();
    }
    let (sign, old) = if added {
        ('+', "0,0".to_string())
    } else {
        (' ', format!("1,{count}"))
    };
    let mut out = format!("@@ -{old} +1,{count} @@\n");
    for line in text.lines() {
        out.push(sign);
        out.push_str(line);
        out.push('\n');
    }
    out
}

fn diff_of(
    top: &Path,
    path: &str,
    whole: bool,
    max_bytes: usize,
) -> Result<(String, bool), String> {
    let (_, base) = diff_base(top);
    let change = tracked_changes(top, &base)
        .into_iter()
        .find(|f| f.path == path);
    let file = top.join(path);
    let read = |added: bool| -> Result<(String, bool), String> {
        Ok(match read_work_file(&file, max_bytes) {
            Ok(Content::Text(text, cut)) => (as_hunk(&text, added), cut),
            Ok(Content::Binary) => ("Binary files differ".into(), false),
            Ok(Content::Link(target)) => (format!("Symbolic link to {target}"), false),
            Err(e) => return Err(format!("Could not read file: {e}")),
        })
    };
    let Some(change) = change else {
        // Not among the changes: a new file that git does not track, or one without changes.
        let new = untracked_files(top, &[path]).iter().any(|p| p == path);
        return if new || whole {
            read(new)
        } else {
            Ok((String::new(), false))
        };
    };
    let mut paths = vec![path];
    paths.extend(change.old_path.as_deref());
    let context = if whole { "-U1000000" } else { "-U3" };
    let mut diff = run_diff(top, &[context], &base, &paths)?;
    // A rename or mode change alone has no hunk, but the whole file should still show.
    let mut cut = false;
    if whole && change.status != "D" && !diff.contains("\n@@ ") && !diff.contains("\nBinary ") {
        let (text, truncated) = read(false)?;
        diff.push_str(&text);
        cut = truncated;
    }
    Ok((diff, cut))
}

/// Returns the unified diff for `path` against `main` (or fallback base), with the whole file
/// as context when `whole`. Untracked files are formatted as added lines in Rust without
/// spawning `--no-index`.
pub fn file_diff(dir: &Path, path: &str, whole: bool) -> GitFileDiffInfo {
    let info = GitFileDiffInfo {
        path: path.to_string(),
        whole,
        ..Default::default()
    };
    let fail = |error: String| GitFileDiffInfo {
        error: Some(error),
        ..info.clone()
    };
    let Some(top) = toplevel(dir).filter(|_| is_repo(dir)) else {
        return fail("Not a git repository.".into());
    };
    if !valid_rel_path(path) || escapes(&top, path) {
        return fail("Invalid file path.".into());
    }
    let (max_lines, max_bytes) = if whole {
        (MAX_WHOLE_LINES, MAX_WHOLE_BYTES)
    } else {
        (MAX_DIFF_LINES, MAX_DIFF_BYTES)
    };
    match diff_of(&top, path, whole, max_bytes) {
        Ok((raw, cut)) => {
            let (diff, truncated) = cap_diff(raw, max_lines, max_bytes);
            GitFileDiffInfo {
                diff,
                truncated: truncated || cut,
                ..info
            }
        }
        Err(e) => fail(e),
    }
}

/// Whether an existing folder on the way to `path` leads out of the repo through a link.
fn escapes(top: &Path, path: &str) -> bool {
    let full = top.join(path);
    let Some(parent) = full.ancestors().skip(1).find(|p| p.exists()) else {
        return false;
    };
    match (parent.canonicalize(), top.canonicalize()) {
        (Ok(parent), Ok(top)) => !parent.starts_with(top),
        _ => true,
    }
}

/// The existing file a repo-relative `path` names, links resolved. It must be inside the repo.
pub fn repo_file(dir: &Path, path: &str) -> Result<PathBuf, String> {
    let top = toplevel(dir).ok_or("Not a git repository.")?;
    if !valid_rel_path(path) {
        return Err("Invalid file path.".into());
    }
    let gone = || "The file does not exist any more.".to_string();
    let file = top.join(path).canonicalize().map_err(|_| gone())?;
    let top = top.canonicalize().map_err(|_| gone())?;
    if !file.starts_with(&top) {
        return Err("The file points outside the repository.".into());
    }
    if !file.is_file() {
        return Err("Not a file.".into());
    }
    Ok(file)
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
        assert!(file_diff(&dir, "../secret", false).error.is_some());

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

        let d = file_diff(&dir, "a.txt", false);
        assert!(d.error.is_none());
        assert!(d.diff.contains("-two") && d.diff.contains("+TWO"));

        let u = file_diff(&dir, "new.txt", false);
        assert!(u.error.is_none());
        assert!(u.diff.contains("+hello"));

        let switched = switch_branch(&dir, "main");
        assert!(switched.error.is_none());
        assert_eq!(switched.current, "main");

        let _ = std::fs::remove_dir_all(&dir);
    }

    fn git(dir: &Path, args: &[&str]) {
        let status = Command::new("git")
            .args(args)
            .current_dir(dir)
            .status()
            .unwrap();
        assert!(status.success(), "git {args:?} failed");
    }

    fn of<'a>(changes: &'a GitChangesInfo, path: &str) -> &'a GitChangedFile {
        changes
            .files
            .iter()
            .find(|f| f.path == path)
            .unwrap_or_else(|| panic!("{path} not listed: {:?}", changes.files))
    }

    #[test]
    fn renames_deletions_binaries_crlf_and_the_whole_file() {
        let dir = init_repo();
        let long: String = (1..=40).map(|i| format!("line {i}\r\n")).collect();
        std::fs::write(dir.join("långt namn.txt"), &long).unwrap();
        std::fs::write(dir.join("gone.txt"), "bye\n").unwrap();
        git(&dir, &["config", "core.autocrlf", "false"]);
        git(&dir, &["add", "."]);
        git(&dir, &["commit", "-m", "more"]);

        git(&dir, &["mv", "a.txt", "b.txt"]);
        git(&dir, &["rm", "-q", "gone.txt"]);
        std::fs::write(
            dir.join("långt namn.txt"),
            long.replace("line 20\r\n", "line twenty\r\n"),
        )
        .unwrap();
        std::fs::write(dir.join("data.bin"), [1u8, 0, 2]).unwrap();
        std::fs::write(dir.join("latin1.txt"), [b'c', b'a', b'f', 0xE9, b'\n']).unwrap();
        std::fs::create_dir(dir.join("sub")).unwrap();
        std::fs::write(dir.join("sub/new.rs"), "fn a() {}\n").unwrap();

        // Also from a subfolder, paths are relative to the top.
        let changes = changed_files(&dir.join("sub"));
        assert_eq!(of(&changes, "b.txt").status, "R");
        assert_eq!(of(&changes, "b.txt").old_path.as_deref(), Some("a.txt"));
        assert_eq!(of(&changes, "gone.txt").status, "D");
        assert_eq!(of(&changes, "gone.txt").deletions, 1);
        let edited = of(&changes, "långt namn.txt");
        assert_eq!((edited.additions, edited.deletions), (1, 1));
        assert_eq!(of(&changes, "sub/new.rs").additions, 1);
        assert_eq!(of(&changes, "data.bin").additions, 0);

        let part = file_diff(&dir, "långt namn.txt", false);
        assert!(part.diff.contains("+line twenty"), "{}", part.diff);
        assert!(!part.diff.contains(" line 1\r\n") && !part.whole);
        let whole = file_diff(&dir.join("sub"), "långt namn.txt", true);
        assert!(whole.whole && !whole.truncated);
        assert!(whole.diff.contains(" line 1\r") && whole.diff.contains(" line 40"));

        // A pure rename has no hunk; the whole file is still shown.
        assert!(
            file_diff(&dir, "b.txt", false)
                .diff
                .contains("rename from a.txt")
        );
        assert!(file_diff(&dir, "b.txt", true).diff.contains(" two"));
        assert!(file_diff(&dir, "gone.txt", false).diff.contains("-bye"));
        assert!(file_diff(&dir, "gone.txt", true).error.is_none());
        assert!(file_diff(&dir, "data.bin", false).diff.contains("Binary"));
        assert!(
            file_diff(&dir, "latin1.txt", false)
                .diff
                .contains("+caf\u{FFFD}")
        );

        // Only files inside the repo, and never a pathspec pattern.
        // `C:secret` is an ordinary file name outside Windows.
        let drive = if cfg!(windows) { "C:secret" } else { ".." };
        for bad in ["../secret", "/etc/passwd", drive, ""] {
            assert!(file_diff(&dir, bad, false).error.is_some(), "{bad}");
            assert!(repo_file(&dir, bad).is_err(), "{bad}");
        }
        assert!(file_diff(&dir, ":(glob)**", false).diff.is_empty());
        assert!(repo_file(&dir, "gone.txt").is_err());
        assert!(repo_file(&dir, "sub").is_err());
        assert!(repo_file(&dir.join("sub"), "b.txt").unwrap().is_file());

        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn a_very_large_file_is_cut() {
        let dir = init_repo();
        let many: String = (0..MAX_WHOLE_LINES + 10)
            .map(|i| format!("{i}\n"))
            .collect();
        std::fs::write(dir.join("big.txt"), many).unwrap();
        let part = file_diff(&dir, "big.txt", false);
        assert!(part.truncated);
        assert_eq!(part.diff.lines().count(), MAX_DIFF_LINES);
        assert!(file_diff(&dir, "big.txt", true).truncated);
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn a_repo_without_commits_lists_staged_files() {
        let dir = std::env::temp_dir().join(format!("sc-git-test-{}", uuid::Uuid::new_v4()));
        std::fs::create_dir_all(&dir).unwrap();
        git(&dir, &["init", "-q"]);
        std::fs::write(dir.join("first.txt"), "one\n").unwrap();
        git(&dir, &["add", "first.txt"]);
        let changes = changed_files(&dir);
        assert_eq!(of(&changes, "first.txt").status, "A");
        assert!(file_diff(&dir, "first.txt", false).diff.contains("+one"));
        let _ = std::fs::remove_dir_all(&dir);
    }
}
