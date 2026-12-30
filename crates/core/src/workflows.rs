//! Pure, file-based workflow management shared across desktop, daemon, and mobile.
//!
//! A workflow is a Markdown file (`<id>.md`) in either the global workflows directory
//! (`~/.config/simplecoding/workflows/`) or a local project's `.simplecoding/workflows/`
//! directory. The first `# Heading` line becomes the display name; otherwise the file stem
//! (`id`) is used.

use crate::protocol::RunSpec;
use crate::workflow_text::{LEADER, OLD_LEADERS, QUESTION_PROTOCOL};
use crate::{AgentEvent, Provider};
use serde::{Deserialize, Serialize};
use std::path::{Path, PathBuf};
use uuid::Uuid;

/// Maximum workflow file size in bytes (64 KB).
pub const MAX_BYTES: usize = 64 * 1024;

/// Maximum length of a workflow file id (without `.md`).
pub const MAX_ID_LEN: usize = 64;

/// Built-in `solo.md` workflow text.
pub const SOLO: &str = r#"# Solo

Do the work yourself without delegating to other agents.

- Read the relevant code before changing it.
- Make small, focused changes and run the tests after each one.
- Finish with a short summary of what changed and what is not verified.
"#;

/// Built-in `second-opinion.md` workflow text.
pub const SECOND_OPINION: &str = r#"# Second opinion

Do the work yourself, but before you finish, ask another agent to review it:
call `delegate_to_codex` (or `delegate_to_claude` if you are Codex) with the diff and
the goal, and fix the issues it finds that you agree with.
"#;

/// Built-in default workflows as `(id, markdown)` pairs.
pub const DEFAULTS: [(&str, &str); 3] = [
    ("leader", LEADER),
    ("solo", SOLO),
    ("second-opinion", SECOND_OPINION),
];

/// Returns the built-in default Markdown content for `leader`, `solo`, or `second-opinion`.
pub fn default_content(id: &str) -> Option<&'static str> {
    DEFAULTS
        .iter()
        .find_map(|(name, text)| (*name == id).then_some(*text))
}

/// Returns true if `id` is one of the built-in default workflows.
pub fn is_default(id: &str) -> bool {
    default_content(id).is_some()
}

/// Where a workflow file lives.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum Scope {
    Global,
    Project,
}

impl Scope {
    pub fn id(self) -> &'static str {
        match self {
            Scope::Global => "global",
            Scope::Project => "project",
        }
    }

    pub fn from_id(id: &str) -> Option<Scope> {
        match id {
            "global" => Some(Scope::Global),
            "project" => Some(Scope::Project),
            _ => None,
        }
    }
}

/// Metadata for a workflow file on disk.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Workflow {
    /// Filename without `.md`. Stored in `Session.workflow`.
    pub id: String,
    /// First `# Heading` line, or `id` if missing.
    pub name: String,
    pub path: PathBuf,
    pub scope: Scope,
}

/// Default global workflows directory (next to `config.toml`).
pub fn global_dir() -> Option<PathBuf> {
    Some(crate::config::path()?.parent()?.join("workflows"))
}

/// Project-local workflows directory (`<project>/.simplecoding/workflows`).
pub fn project_dir(project: &Path) -> PathBuf {
    project.join(".simplecoding").join("workflows")
}

/// Parses the first non-empty line starting with `# ` as the workflow title.
pub fn title(text: &str) -> Option<String> {
    text.lines()
        .map(str::trim)
        .find(|l| !l.is_empty())
        .and_then(|l| l.strip_prefix("# "))
        .map(|t| t.trim().to_string())
        .filter(|t| !t.is_empty())
}

/// Validates a workflow file id (stem without `.md`).
///
/// Allows only lowercase ASCII letters, digits, and `-`, rejecting empty strings,
/// path traversal (`..`), slashes, null bytes, leading/trailing dashes, and overly long ids.
pub fn validate_id(id: &str) -> Result<(), String> {
    if id.is_empty() {
        return Err("Workflow id cannot be empty.".into());
    }
    if id == "."
        || id == ".."
        || id.contains("..")
        || id.contains('/')
        || id.contains('\\')
        || id.contains('\0')
    {
        return Err("Workflow id cannot contain path separators or '..'.".into());
    }
    if id.len() > MAX_ID_LEN {
        return Err(format!(
            "Workflow id is too long (max {MAX_ID_LEN} characters)."
        ));
    }
    if id.starts_with('-') || id.ends_with('-') {
        return Err("Workflow id cannot start or end with '-'.".into());
    }
    if !id
        .chars()
        .all(|c| c.is_ascii_lowercase() || c.is_ascii_digit() || c == '-')
    {
        return Err("Workflow id may only contain lowercase letters, digits, and '-'.".into());
    }
    Ok(())
}

/// Converts a human-readable workflow name into a safe file id (`a-z0-9-`).
///
/// Rejects empty names, names containing `..` or slashes (`/` or `\`), and names that
/// yield no letters or digits after sanitizing.
pub fn sanitize_id(name: &str) -> Result<String, String> {
    let trimmed = name.trim();
    if trimmed.is_empty() {
        return Err("Enter a workflow name.".into());
    }
    if trimmed.contains("..") || trimmed.contains('/') || trimmed.contains('\\') {
        return Err("Workflow name cannot contain '..' or slashes.".into());
    }
    let lower = trimmed.to_lowercase();
    let mut out = String::with_capacity(lower.len().min(MAX_ID_LEN));
    let mut prev_dash = false;
    for ch in lower.chars() {
        let mapped = match ch {
            c if c.is_ascii_lowercase() || c.is_ascii_digit() => Some(c),
            'å' | 'ä' | 'á' | 'à' | 'â' | 'ã' => Some('a'),
            'ö' | 'ø' | 'ó' | 'ò' | 'ô' | 'õ' => Some('o'),
            'é' | 'è' | 'ê' | 'ë' => Some('e'),
            'ü' | 'ú' | 'ù' | 'û' => Some('u'),
            'í' | 'ì' | 'î' | 'ï' => Some('i'),
            'ñ' => Some('n'),
            'ç' => Some('c'),
            _ => None,
        };
        if let Some(c) = mapped {
            if out.len() >= MAX_ID_LEN {
                break;
            }
            out.push(c);
            prev_dash = false;
        } else if !out.is_empty() && !prev_dash && out.len() < MAX_ID_LEN {
            out.push('-');
            prev_dash = true;
        }
    }
    while out.ends_with('-') {
        out.pop();
    }
    validate_id(&out).map_err(|_| "Workflow name must contain letters or digits.".to_string())?;
    Ok(out)
}

/// Builds a safe file id from `name` that does not collide with any existing `.md` file in `dir`.
pub fn unique_id(dir: &Path, name: &str) -> Result<String, String> {
    let base = sanitize_id(name)?;
    if !dir.join(format!("{base}.md")).exists() {
        return Ok(base);
    }
    for n in 2u32..10_000 {
        let suffix = format!("-{n}");
        let max_base = MAX_ID_LEN.saturating_sub(suffix.len());
        let prefix = base[..base.len().min(max_base)].trim_end_matches('-');
        let candidate = format!("{prefix}{suffix}");
        if !dir.join(format!("{candidate}.md")).exists() {
            return Ok(candidate);
        }
    }
    Err("Too many workflows with a similar name.".into())
}

/// Resolves `<dir>/<id>.md` after strictly validating `id`.
pub fn path_for(dir: &Path, id: &str) -> Result<PathBuf, String> {
    validate_id(id)?;
    Ok(dir.join(format!("{id}.md")))
}

/// Returns true if `<dir>/<id>.md` exists (and `id` is valid).
pub fn exists(dir: &Path, id: &str) -> bool {
    path_for(dir, id).is_ok_and(|p| p.is_file())
}

/// Creates the default workflow files on first run and upgrades an unmodified legacy `leader.md`.
pub fn ensure_defaults(dir: &Path) {
    if dir.exists() {
        let leader = dir.join("leader.md");
        if std::fs::read_to_string(&leader).is_ok_and(|t| {
            let normalized = t.replace("\r\n", "\n");
            OLD_LEADERS.contains(&normalized.as_str())
        }) {
            let _ = std::fs::write(&leader, LEADER);
        }
        return;
    }
    if std::fs::create_dir_all(dir).is_err() {
        return;
    }
    for (id, text) in DEFAULTS {
        let _ = std::fs::write(dir.join(format!("{id}.md")), text);
    }
}

/// Lists all `.md` workflow files in a single directory, sorted by filename.
pub fn list_dir(dir: &Path, scope: Scope) -> Vec<Workflow> {
    let mut entries: Vec<PathBuf> = std::fs::read_dir(dir)
        .into_iter()
        .flatten()
        .flatten()
        .map(|e| e.path())
        .filter(|p| p.is_file() && p.extension().is_some_and(|e| e == "md"))
        .collect();
    entries.sort();
    let mut out = Vec::new();
    for path in entries {
        let Some(id) = path.file_stem().map(|s| s.to_string_lossy().to_string()) else {
            continue;
        };
        if validate_id(&id).is_err() {
            continue;
        }
        let name = read_limited(&path)
            .ok()
            .and_then(|t| title(&t))
            .unwrap_or_else(|| id.clone());
        out.push(Workflow {
            id,
            name,
            path,
            scope,
        });
    }
    out
}

/// Lists global workflows merged with project workflows (project entries override global ones
/// with the same id in place).
pub fn list_merged(global: Option<&Path>, project: Option<&Path>) -> Vec<Workflow> {
    let mut out = Vec::new();
    if let Some(dir) = global {
        out.extend(list_dir(dir, Scope::Global));
    }
    if let Some(dir) = project {
        for wf in list_dir(dir, Scope::Project) {
            if let Some(existing) = out.iter_mut().find(|w| w.id == wf.id) {
                *existing = wf;
            } else {
                out.push(wf);
            }
        }
    }
    out
}

fn read_limited(path: &Path) -> Result<String, String> {
    let meta = std::fs::metadata(path).map_err(|e| format!("Could not read workflow: {e}"))?;
    if meta.len() > MAX_BYTES as u64 {
        return Err(format!(
            "Workflow file is too large (max {} KB).",
            MAX_BYTES / 1024
        ));
    }
    std::fs::read_to_string(path).map_err(|e| format!("Could not read workflow: {e}"))
}

/// Reads the Markdown contents of `<dir>/<id>.md`, enforcing id validation and `MAX_BYTES`.
pub fn read(dir: &Path, id: &str) -> Result<String, String> {
    let path = path_for(dir, id)?;
    read_limited(&path)
}

/// Saves (creates or overwrites) `<dir>/<id>.md`, enforcing id validation and `MAX_BYTES`.
pub fn save(dir: &Path, id: &str, content: &str, scope: Scope) -> Result<Workflow, String> {
    let path = path_for(dir, id)?;
    if content.len() > MAX_BYTES {
        return Err(format!(
            "Workflow is too large ({} bytes; max {} KB).",
            content.len(),
            MAX_BYTES / 1024
        ));
    }
    std::fs::create_dir_all(dir).map_err(|e| format!("Could not create workflows folder: {e}"))?;
    std::fs::write(&path, content).map_err(|e| format!("Could not save workflow: {e}"))?;
    let name = title(content).unwrap_or_else(|| id.to_string());
    Ok(Workflow {
        id: id.to_string(),
        name,
        path,
        scope,
    })
}

/// Deletes `<dir>/<id>.md` after validating `id`.
pub fn delete(dir: &Path, id: &str) -> Result<(), String> {
    let path = path_for(dir, id)?;
    if !path.is_file() {
        return Err("Workflow file does not exist.".into());
    }
    std::fs::remove_file(&path).map_err(|e| format!("Could not delete workflow: {e}"))
}

/// Builds the full turn instructions string: question protocol plus the optional workflow body.
pub fn format_instructions(body: Option<&str>) -> String {
    let mut text = QUESTION_PROTOCOL.to_string();
    text.push_str(
        "\n\nTo show a screenshot or image directly in the chat, call the `send_image` MCP tool with the image path (or include Markdown `![caption](path/to/image.png)`).",
    );
    if let Some(body) = body
        && !body.trim().is_empty()
    {
        text.push_str("\n\nFollow this workflow chosen by the user:\n\n");
        text.push_str(body.trim());
    }
    text
}

/// Builds the prompt for the AI workflow writer ("Write with AI" / "Improve with AI").
///
/// Shared so desktop and mobile produce identical prompts.
pub fn ai_prompt(description: &str, current: Option<&str>) -> String {
    let description = description.trim();
    let current = current.map(str::trim).filter(|s| !s.is_empty());
    let mut p = String::from(
        "Write a SimpleCoding workflow file in Markdown.\n\n\
         What a SimpleCoding workflow is:\n\
         - A short, clear Markdown document that instructs the leader AI agent how to work in a chat.\n\
         - The first non-empty line MUST be `# <Name>` (this becomes the workflow's display name).\n\
         - The rest is concise, actionable instructions for the leader agent.\n\
         - Available delegation tools (use only if relevant to the requested workflow): \
           `delegate_to_codex`, `delegate_to_antigravity`, `delegate_to_claude` (each takes optional `model` and `effort`), \
           `list_agents`, `get_task_result`, and `resume_later`.\n\n\
         Example (the built-in Leader workflow):\n\
         ---\n",
    );
    p.push_str(LEADER.trim());
    p.push_str(
        "\n---\n\n\
         Rules for your reply:\n\
         - Reply with ONLY the raw Markdown of the workflow.\n\
         - Do not include any preamble, explanation, or surrounding ``` code fences.\n\
         - Do not use any tools or modify any files.\n\
         - Keep it concise and easy for both humans and AI agents to follow.\n\n",
    );
    if let Some(existing) = current {
        p.push_str("Current workflow to improve:\n---\n");
        p.push_str(existing);
        p.push_str("\n---\n\nRequested changes:\n");
        p.push_str(description);
        p.push('\n');
    } else {
        p.push_str("Describe what the workflow should do:\n");
        p.push_str(description);
        p.push('\n');
    }
    p
}

/// Builds a hidden, read-only one-shot `RunSpec` for writing or improving a workflow with AI.
pub fn ai_run(
    session_id: Uuid,
    provider: Provider,
    workdir: &str,
    description: &str,
    current: Option<&str>,
) -> Result<RunSpec, String> {
    if description.trim().is_empty() {
        return Err("Describe what the workflow should do first.".into());
    }
    Ok(RunSpec {
        continue_on_reset: None,
        session_id,
        provider,
        model: None,
        workdir: workdir.into(),
        prompt: ai_prompt(description, current),
        resume: None,
        yolo: false,
        delegation: false,
        effort: None,
        instructions: None,
        edits_only: false,
        hidden: true,
        mode: Default::default(),
        images: Vec::new(),
        attachments: Vec::new(),
        account: None,
    })
}

/// Applies a streamed `AgentEvent` from an AI workflow writer run into `(output, error)`.
pub fn apply_ai_event(output: &mut String, error: &mut Option<String>, event: &AgentEvent) {
    match event {
        AgentEvent::TextDelta { text } => output.push_str(text),
        AgentEvent::Text { text } => output.clone_from(text),
        AgentEvent::ToolCall { .. } => output.clear(),
        AgentEvent::Error { message, quota } => {
            let msg = message.trim();
            *error = Some(if *quota {
                format!("{msg} Change the default agent in Settings to use another quota.")
            } else {
                msg.to_string()
            });
        }
        _ => {}
    }
}

fn fence_ticks(line: &str) -> Option<(usize, &str)> {
    let trimmed = line.trim();
    let ticks = trimmed.bytes().take_while(|&b| b == b'`').count();
    if ticks >= 3 {
        Some((ticks, trimmed[ticks..].trim()))
    } else {
        None
    }
}

fn is_markdown_fence_info(info: &str) -> bool {
    let tag = info.split_whitespace().next().unwrap_or("");
    tag.is_empty()
        || tag.eq_ignore_ascii_case("md")
        || tag.eq_ignore_ascii_case("markdown")
        || tag.eq_ignore_ascii_case("text")
        || tag.eq_ignore_ascii_case("txt")
}

/// Extracts clean workflow Markdown from an AI reply, stripping surrounding ``` fences
/// and leading/trailing conversational chatter while preserving inner code blocks.
pub fn extract_markdown(reply: &str) -> String {
    let normalized = reply.replace("\r\n", "\n");
    let trimmed = normalized.trim();
    if trimmed.is_empty() {
        return String::new();
    }
    let lines: Vec<&str> = trimmed.lines().collect();

    // Case 1: The reply already starts with an H1 workflow heading — keep as-is.
    if lines[0].trim_start().starts_with("# ") {
        return trimmed.to_string();
    }

    // Case 2: Look for an outer fenced block (either at line 0 or after leading chatter).
    let mut opener: Option<(usize, usize)> = None;
    for (i, line) in lines.iter().enumerate() {
        if let Some((ticks, info)) = fence_ticks(line)
            && (i == 0 || is_markdown_fence_info(info))
        {
            opener = Some((i, ticks));
            break;
        }
    }
    if let Some((start_idx, outer_ticks)) = opener {
        let mut depth = 0usize;
        let mut close_idx: Option<usize> = None;
        for (j, line) in lines.iter().enumerate().skip(start_idx + 1) {
            if let Some((ticks, info)) = fence_ticks(line) {
                if !info.is_empty() {
                    depth += 1;
                } else if depth > 0 {
                    depth -= 1;
                } else if ticks >= outer_ticks {
                    close_idx = Some(j);
                    break;
                }
            }
        }
        let body = match close_idx {
            Some(end) => &lines[start_idx + 1..end],
            None => &lines[start_idx + 1..],
        };
        let extracted = body.join("\n").trim().to_string();
        if !extracted.is_empty() {
            return extracted;
        }
    }

    // Case 3: No outer fence, but conversational chatter precedes the `# Heading`.
    if let Some(h_idx) = lines.iter().position(|l| l.trim_start().starts_with("# ")) {
        return lines[h_idx..].join("\n").trim().to_string();
    }

    trimmed.to_string()
}

#[cfg(test)]
mod tests {
    use super::*;

    struct TempDir(PathBuf);
    impl TempDir {
        fn new(label: &str) -> Self {
            let p = std::env::temp_dir().join(format!("sc-wf-{label}-{}", Uuid::new_v4()));
            std::fs::create_dir_all(&p).unwrap();
            TempDir(p)
        }
        fn path(&self) -> &Path {
            &self.0
        }
    }
    impl Drop for TempDir {
        fn drop(&mut self) {
            let _ = std::fs::remove_dir_all(&self.0);
        }
    }

    #[test]
    fn sanitize_and_validate_ids() {
        assert_eq!(sanitize_id("Code Review").unwrap(), "code-review");
        assert_eq!(
            sanitize_id("  Rust & Slint 2.0!  ").unwrap(),
            "rust-slint-2-0"
        );
        assert_eq!(
            sanitize_id("Översikt & Granskning").unwrap(),
            "oversikt-granskning"
        );
        assert_eq!(sanitize_id("a---b").unwrap(), "a-b");
        assert!(sanitize_id("").is_err());
        assert!(sanitize_id("   ").is_err());
        assert!(sanitize_id("!!!").is_err());

        // Traversal and slashes must be rejected in both sanitize_id and validate_id.
        for bad in [
            "",
            ".",
            "..",
            "../secret",
            "a/../b",
            "a/b",
            r"a\b",
            "foo\0bar",
            "-leading",
            "trailing-",
            "UPPER",
            "with space",
            "under_score",
        ] {
            assert!(
                validate_id(bad).is_err(),
                "validate_id should reject {bad:?}"
            );
        }
        for bad in ["..", "../evil", "foo/bar", r"foo\bar", "", "   "] {
            assert!(
                sanitize_id(bad).is_err(),
                "sanitize_id should reject {bad:?}"
            );
        }
    }

    #[test]
    fn unique_id_appends_counter_on_collision() {
        let dir = TempDir::new("unique");
        assert_eq!(unique_id(dir.path(), "Code Review").unwrap(), "code-review");
        save(dir.path(), "code-review", "# Code Review\n", Scope::Global).unwrap();
        assert_eq!(
            unique_id(dir.path(), "Code Review").unwrap(),
            "code-review-2"
        );
        save(
            dir.path(),
            "code-review-2",
            "# Code Review 2\n",
            Scope::Global,
        )
        .unwrap();
        assert_eq!(
            unique_id(dir.path(), "Code Review").unwrap(),
            "code-review-3"
        );
    }

    #[test]
    fn traversal_rejected_by_read_save_delete() {
        let dir = TempDir::new("traversal");
        assert!(read(dir.path(), "../outside").is_err());
        assert!(save(dir.path(), "../outside", "# X", Scope::Global).is_err());
        assert!(delete(dir.path(), "../outside").is_err());
        assert!(save(dir.path(), "a/b", "# X", Scope::Global).is_err());
        assert!(save(dir.path(), r"a\b", "# X", Scope::Global).is_err());
        assert!(save(dir.path(), "", "# X", Scope::Global).is_err());
    }

    #[test]
    fn save_read_list_delete_and_size_limit() {
        let dir = TempDir::new("crud");
        let wf = save(
            dir.path(),
            "review",
            "# PR Review\nCheck tests.",
            Scope::Global,
        )
        .unwrap();
        assert_eq!(wf.id, "review");
        assert_eq!(wf.name, "PR Review");
        assert_eq!(wf.scope, Scope::Global);
        assert!(exists(dir.path(), "review"));

        let body = read(dir.path(), "review").unwrap();
        assert_eq!(body, "# PR Review\nCheck tests.");

        let listed = list_dir(dir.path(), Scope::Global);
        assert_eq!(listed.len(), 1);
        assert_eq!(listed[0].id, "review");
        assert_eq!(listed[0].name, "PR Review");

        // Overwrite updates title.
        let updated = save(dir.path(), "review", "# Deep Review\nMore.", Scope::Global).unwrap();
        assert_eq!(updated.name, "Deep Review");
        assert_eq!(read(dir.path(), "review").unwrap(), "# Deep Review\nMore.");

        // Size limit enforced on save and read.
        let huge = "a".repeat(MAX_BYTES + 1);
        assert!(save(dir.path(), "huge", &huge, Scope::Global).is_err());
        std::fs::write(dir.path().join("huge.md"), &huge).unwrap();
        assert!(read(dir.path(), "huge").is_err());

        // Delete removes file; deleting again errors.
        delete(dir.path(), "review").unwrap();
        assert!(!exists(dir.path(), "review"));
        assert!(delete(dir.path(), "review").is_err());
    }

    #[test]
    fn project_workflows_override_global_by_id() {
        let root = TempDir::new("override");
        let global = root.path().join("global");
        let project = root.path().join("project");
        ensure_defaults(&global);
        save(
            &project,
            "solo",
            "# Project Solo\nLocal rules.",
            Scope::Project,
        )
        .unwrap();
        save(&project, "ui", "No heading here", Scope::Project).unwrap();

        let merged = list_merged(Some(&global), Some(&project));
        let summary: Vec<_> = merged
            .iter()
            .map(|w| (w.id.as_str(), w.name.as_str(), w.scope))
            .collect();
        assert_eq!(
            summary,
            [
                ("leader", "Leader", Scope::Global),
                ("second-opinion", "Second opinion", Scope::Global),
                ("solo", "Project Solo", Scope::Project),
                ("ui", "ui", Scope::Project),
            ]
        );
    }

    #[test]
    fn default_content_lookup() {
        assert_eq!(default_content("leader"), Some(LEADER));
        assert_eq!(default_content("solo"), Some(SOLO));
        assert_eq!(default_content("second-opinion"), Some(SECOND_OPINION));
        assert_eq!(default_content("custom"), None);
        assert!(is_default("leader"));
        assert!(!is_default("custom"));
    }

    #[test]
    fn ensure_defaults_upgrades_all_unmodified_old_leaders_and_keeps_edited() {
        assert!(OLD_LEADERS.len() >= 3);
        assert!(LEADER.contains("keep running after your turn ends"));
        assert!(!LEADER.contains("let running tasks finish, collect them"));
        let root = TempDir::new("leader-upgrade");
        let dir = root.path();
        for old in OLD_LEADERS {
            std::fs::write(dir.join("leader.md"), old.replace('\n', "\r\n")).unwrap();
            ensure_defaults(dir);
            assert_eq!(
                std::fs::read_to_string(dir.join("leader.md")).unwrap(),
                LEADER
            );
        }
        let edited = format!("{}\n- Custom note\n", OLD_LEADERS[OLD_LEADERS.len() - 1]);
        std::fs::write(dir.join("leader.md"), &edited).unwrap();
        ensure_defaults(dir);
        assert_eq!(
            std::fs::read_to_string(dir.join("leader.md")).unwrap(),
            edited
        );
    }

    #[test]
    fn extract_markdown_strips_fences_and_chatter() {
        // Plain markdown starting with heading is preserved verbatim (including inner fences).
        let raw = "# Test Runner\n\nRun:\n```sh\ncargo test\n```\n";
        assert_eq!(extract_markdown(raw), raw.trim());

        // Outer ```markdown fence stripped.
        let fenced = "```markdown\n# Reviewer\n\nCheck diffs.\n```";
        assert_eq!(extract_markdown(fenced), "# Reviewer\n\nCheck diffs.");

        // Chatter + outer fence + inner code block preserved.
        let chatty = "Sure! Here is your workflow:\n\n```markdown\n# Rust QA\n\nRun:\n```bash\ncargo clippy\n```\n\nReport failures.\n```\n\nHope that helps!";
        assert_eq!(
            extract_markdown(chatty),
            "# Rust QA\n\nRun:\n```bash\ncargo clippy\n```\n\nReport failures."
        );

        // Chatter before heading without fences.
        let pre = "Here is a concise workflow:\n\n# Docs Only\n\nUpdate README.md.";
        assert_eq!(extract_markdown(pre), "# Docs Only\n\nUpdate README.md.");

        // Bare fence without language tag.
        let bare = "```\n# Bare\n\nStep 1.\n```";
        assert_eq!(extract_markdown(bare), "# Bare\n\nStep 1.");

        // Empty input.
        assert_eq!(extract_markdown("   \n  "), "");
    }

    #[test]
    fn ai_prompt_and_run_spec_include_description_current_and_tools() {
        let fresh = ai_prompt("Write unit tests first, then implement.", None);
        assert!(fresh.contains("Write unit tests first, then implement."));
        assert!(fresh.contains("delegate_to_codex"));
        assert!(fresh.contains("delegate_to_antigravity"));
        assert!(fresh.contains("delegate_to_claude"));
        assert!(fresh.contains("list_agents"));
        assert!(fresh.contains("get_task_result"));
        assert!(fresh.contains("# Leader"));
        assert!(!fresh.contains("Current workflow to improve"));

        let improve = ai_prompt(
            "Also require running clippy",
            Some("# TDD\n\nWrite failing tests first."),
        );
        assert!(improve.contains("Also require running clippy"));
        assert!(improve.contains("# TDD\n\nWrite failing tests first."));
        assert!(improve.contains("Current workflow to improve"));

        assert!(ai_run(Uuid::nil(), Provider::Claude, "/repo", "   ", None).is_err());
        let spec = ai_run(
            Uuid::nil(),
            Provider::Claude,
            "/repo",
            "Review security",
            None,
        )
        .unwrap();
        assert!(spec.hidden);
        assert!(!spec.yolo);
        assert!(!spec.delegation);
        assert!(!spec.edits_only);
        assert_eq!(spec.workdir, "/repo");
        assert!(spec.prompt.contains("Review security"));
    }
}
