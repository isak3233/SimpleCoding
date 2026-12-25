//! Workflows: små Markdown-filer som säger hur ledaren ska arbeta (t.ex. "planera själv,
//! låt Codex skriva koden"). Filerna ligger i `~/.config/simplecoding/workflows/` och, för
//! lokala projekt, i `<projekt>/.simplecoding/workflows/`. Innehållet skickas som extra
//! instruktioner (Claude: systemprompt, Codex: developer_instructions, agy: före prompten).

use std::path::Path;

pub use sc_core::workflows::{Workflow, ensure_defaults, global_dir, project_dir};

/// Alla workflows: globala först, sedan projektets egna (som ersätter globala med samma id).
pub fn list(global: Option<&Path>, project: Option<&Path>) -> Vec<Workflow> {
    let project_wf = project.map(project_dir);
    sc_core::workflows::list_merged(global, project_wf.as_deref())
}

/// Instruktionerna för en tur: frågeformatet plus workflow-filen, om vald.
pub fn instructions(workflow: Option<&Workflow>) -> String {
    let body = workflow.and_then(|w| std::fs::read_to_string(&w.path).ok());
    sc_core::workflows::format_instructions(body.as_deref())
}

#[cfg(test)]
mod tests {
    use super::*;
    use sc_core::workflow_text::{LEADER, OLD_LEADERS};

    #[test]
    fn unchanged_old_leader_is_upgraded_but_edited_is_kept() {
        let root = tempfile::tempdir().unwrap();
        let dir = root.path().join("wf");
        std::fs::create_dir_all(&dir).unwrap();
        for old in OLD_LEADERS {
            std::fs::write(dir.join("leader.md"), old.replace('\n', "\r\n")).unwrap();
            ensure_defaults(&dir);
            assert_eq!(
                std::fs::read_to_string(dir.join("leader.md")).unwrap(),
                LEADER
            );
        }
        std::fs::write(dir.join("leader.md"), "# Leader\nmine").unwrap();
        ensure_defaults(&dir);
        assert_eq!(
            std::fs::read_to_string(dir.join("leader.md")).unwrap(),
            "# Leader\nmine"
        );
    }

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
