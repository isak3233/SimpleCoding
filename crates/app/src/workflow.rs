//! Workflows: små Markdown-filer som säger hur ledaren ska arbeta (t.ex. "planera själv,
//! låt Codex skriva koden"). Filerna ligger i `~/.config/simplecoding/workflows/` och, för
//! lokala projekt, i `<projekt>/.simplecoding/workflows/`. Innehållet skickas som extra
//! instruktioner (Claude: systemprompt, Codex: developer_instructions, agy: före prompten).

use std::path::{Path, PathBuf};

/// Skickas alltid: hur agenten ställer frågor så att appen kan visa ett frågeflöde.
pub const QUESTION_PROTOCOL: &str = r#"You are running inside SimpleCoding. The user cannot answer interactive prompts.
When you need decisions from the user, finish your reply with a fenced block in exactly this format (valid JSON, max 6 questions):

```questions
[{"question": "Which database should we use?", "header": "Database", "options": [{"label": "SQLite", "description": "Recommended: simple, no server"}, {"label": "PostgreSQL", "description": "More setup"}], "multi": false}]
```

Put the recommended option first and say so in its description. The app shows the questions one at a time with buttons and sends the answers back as the next message. Only ask when the answer really matters; otherwise pick the recommended option yourself and continue."#;

const LEADER: &str = r#"# Leader

You are the project leader. Plan, review and decide; let helpers write most of the code.

- Break the work into small, well-described tasks.
- Delegate coding tasks with the `delegate_to_codex` tool (fast and cheap for code).
  Use `delegate_to_claude` with model `sonnet` for tasks that need careful reasoning,
  and `delegate_to_antigravity` for UI review or a second opinion.
- Give each helper all the context it needs: files, goal, constraints, how to test.
- Review every result yourself (read the diff, run the tests) before moving on.
- Keep a short plan in your replies so the user can follow along.
"#;

const SOLO: &str = r#"# Solo

Do the work yourself without delegating to other agents.

- Read the relevant code before changing it.
- Make small, focused changes and run the tests after each one.
- Finish with a short summary of what changed and what is not verified.
"#;

const REVIEWER: &str = r#"# Second opinion

Do the work yourself, but before you finish, ask another agent to review it:
call `delegate_to_codex` (or `delegate_to_claude` if you are Codex) with the diff and
the goal, and fix the issues it finds that you agree with.
"#;

/// En workflow-fil.
#[derive(Debug, Clone, PartialEq)]
pub struct Workflow {
    /// Filnamnet utan `.md`. Sparas i sessionen.
    pub id: String,
    /// Första `# Rubrik`, annars id.
    pub name: String,
    pub path: PathBuf,
}

/// Den globala workflow-mappen (bredvid config.toml).
pub fn global_dir() -> Option<PathBuf> {
    Some(sc_core::config::path()?.parent()?.join("workflows"))
}

fn project_dir(project: &Path) -> PathBuf {
    project.join(".simplecoding").join("workflows")
}

/// Skapar exempelfilerna första gången.
pub fn ensure_defaults(dir: &Path) {
    if dir.exists() {
        return;
    }
    if std::fs::create_dir_all(dir).is_err() {
        return;
    }
    for (name, text) in [
        ("leader.md", LEADER),
        ("solo.md", SOLO),
        ("second-opinion.md", REVIEWER),
    ] {
        let _ = std::fs::write(dir.join(name), text);
    }
}

fn title(text: &str) -> Option<String> {
    text.lines()
        .map(str::trim)
        .find(|l| !l.is_empty())
        .and_then(|l| l.strip_prefix("# "))
        .map(|t| t.trim().to_string())
        .filter(|t| !t.is_empty())
}

fn scan(dir: &Path, out: &mut Vec<Workflow>) {
    let mut entries: Vec<PathBuf> = std::fs::read_dir(dir)
        .into_iter()
        .flatten()
        .flatten()
        .map(|e| e.path())
        .filter(|p| p.extension().is_some_and(|e| e == "md"))
        .collect();
    entries.sort();
    for path in entries {
        let Some(id) = path.file_stem().map(|s| s.to_string_lossy().to_string()) else {
            continue;
        };
        let name = std::fs::read_to_string(&path)
            .ok()
            .and_then(|t| title(&t))
            .unwrap_or_else(|| id.clone());
        // Projektets fil går före en global med samma namn.
        if let Some(existing) = out.iter_mut().find(|w| w.id == id) {
            *existing = Workflow { id, name, path };
        } else {
            out.push(Workflow { id, name, path });
        }
    }
}

/// Alla workflows: globala först, sedan projektets egna (som ersätter globala med samma id).
pub fn list(global: Option<&Path>, project: Option<&Path>) -> Vec<Workflow> {
    let mut out = Vec::new();
    if let Some(dir) = global {
        scan(dir, &mut out);
    }
    if let Some(p) = project {
        scan(&project_dir(p), &mut out);
    }
    out
}

/// Instruktionerna för en tur: frågeformatet plus workflow-filen, om vald.
pub fn instructions(workflow: Option<&Workflow>) -> String {
    let mut text = QUESTION_PROTOCOL.to_string();
    if let Some(w) = workflow
        && let Ok(body) = std::fs::read_to_string(&w.path)
        && !body.trim().is_empty()
    {
        text.push_str("\n\nFollow this workflow chosen by the user:\n\n");
        text.push_str(body.trim());
    }
    text
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn defaults_are_listed_and_project_files_override() {
        let root = tempfile::tempdir().unwrap();
        let global = root.path().join("global");
        ensure_defaults(&global);
        let project = root.path().join("repo");
        std::fs::create_dir_all(project_dir(&project)).unwrap();
        std::fs::write(project_dir(&project).join("solo.md"), "# My solo\nx").unwrap();
        std::fs::write(project_dir(&project).join("ui.md"), "no title").unwrap();
        let list = list(Some(&global), Some(&project));
        let names: Vec<_> = list
            .iter()
            .map(|w| (w.id.as_str(), w.name.as_str()))
            .collect();
        assert_eq!(
            names,
            [
                ("leader", "Leader"),
                ("second-opinion", "Second opinion"),
                ("solo", "My solo"),
                ("ui", "ui")
            ]
        );
        let text = instructions(list.iter().find(|w| w.id == "leader"));
        assert!(text.starts_with("You are running inside SimpleCoding"));
        assert!(text.contains("delegate_to_codex"));
        assert!(!instructions(None).contains("Follow this workflow"));
    }
}
