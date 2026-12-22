use sc_core::protocol::{ServerMsg, WorkflowOp, WorkflowSummary};
use sc_core::workflows::{self, Scope};
use std::path::Path;

pub(super) fn request(op: WorkflowOp) -> ServerMsg {
    let Some(dir) = workflows::global_dir() else {
        return ServerMsg::Error {
            message: "Could not locate the workflows folder.".into(),
        };
    };
    handle_in(&dir, op)
}

fn list_summaries(dir: &Path) -> Vec<WorkflowSummary> {
    workflows::list_dir(dir, Scope::Global)
        .into_iter()
        .map(|w| WorkflowSummary {
            builtin: workflows::is_default(&w.id),
            id: w.id,
            name: w.name,
        })
        .collect()
}

pub(crate) fn handle_in(dir: &Path, op: WorkflowOp) -> ServerMsg {
    workflows::ensure_defaults(dir);
    match op {
        WorkflowOp::List => ServerMsg::Workflows {
            computer_id: None,
            workflows: list_summaries(dir),
        },
        WorkflowOp::Read { id } => match workflows::read(dir, &id) {
            Ok(content) => ServerMsg::WorkflowText {
                computer_id: None,
                id,
                content,
            },
            Err(message) => ServerMsg::Error { message },
        },
        WorkflowOp::Save { id, name, content } => {
            if content.trim().is_empty() {
                return ServerMsg::Error {
                    message: "Write some instructions before saving.".into(),
                };
            }
            let target_id = match id {
                Some(existing) => existing,
                None => {
                    let seed = if name.trim().is_empty() {
                        workflows::title(&content).unwrap_or_default()
                    } else {
                        name
                    };
                    match workflows::unique_id(dir, &seed) {
                        Ok(id) => id,
                        Err(message) => return ServerMsg::Error { message },
                    }
                }
            };
            match workflows::save(dir, &target_id, &content, Scope::Global) {
                Ok(_) => ServerMsg::Workflows {
                    computer_id: None,
                    workflows: list_summaries(dir),
                },
                Err(message) => ServerMsg::Error { message },
            }
        }
        WorkflowOp::Delete { id } => match workflows::delete(dir, &id) {
            Ok(()) => ServerMsg::Workflows {
                computer_id: None,
                workflows: list_summaries(dir),
            },
            Err(message) => ServerMsg::Error { message },
        },
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::path::PathBuf;
    use uuid::Uuid;

    struct TempDir(PathBuf);
    impl TempDir {
        fn new() -> Self {
            let p = std::env::temp_dir().join(format!("sc-daemon-wf-{}", Uuid::new_v4()));
            std::fs::create_dir_all(&p).unwrap();
            Self(p)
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
    fn crud_traversal_and_size_limit() {
        let dir = TempDir::new();
        let wf_dir = dir.path().join("workflows");

        // First list creates defaults.
        let ServerMsg::Workflows {
            computer_id,
            workflows,
        } = handle_in(&wf_dir, WorkflowOp::List)
        else {
            panic!("expected workflows list");
        };
        assert_eq!(computer_id, None);
        assert!(workflows.iter().any(|w| w.id == "leader" && w.builtin));
        assert!(workflows.iter().any(|w| w.id == "solo" && w.builtin));

        // Read builtin workflow.
        let ServerMsg::WorkflowText {
            computer_id,
            id,
            content,
        } = handle_in(
            &wf_dir,
            WorkflowOp::Read {
                id: "leader".into(),
            },
        )
        else {
            panic!("expected workflow text");
        };
        assert_eq!(computer_id, None);
        assert_eq!(id, "leader");
        assert!(content.starts_with("# Leader"));

        // Create new workflow (id = None derives via unique_id) and returns updated list.
        let ServerMsg::Workflows { workflows, .. } = handle_in(
            &wf_dir,
            WorkflowOp::Save {
                id: None,
                name: "Code Review".into(),
                content: "# Code Review\nCheck tests.".into(),
            },
        ) else {
            panic!("expected workflows list after create");
        };
        assert!(
            workflows
                .iter()
                .any(|w| w.id == "code-review" && w.name == "Code Review" && !w.builtin)
        );

        // Collision creates code-review-2.
        let ServerMsg::Workflows { workflows, .. } = handle_in(
            &wf_dir,
            WorkflowOp::Save {
                id: None,
                name: "Code Review".into(),
                content: "# Code Review 2\nMore checks.".into(),
            },
        ) else {
            panic!("expected workflows list after second create");
        };
        assert!(workflows.iter().any(|w| w.id == "code-review-2"));

        // Update existing workflow.
        let ServerMsg::Workflows { workflows, .. } = handle_in(
            &wf_dir,
            WorkflowOp::Save {
                id: Some("code-review".into()),
                name: "Deep Review".into(),
                content: "# Deep Review\nCheck edge cases.".into(),
            },
        ) else {
            panic!("expected workflows list after update");
        };
        assert!(
            workflows
                .iter()
                .any(|w| w.id == "code-review" && w.name == "Deep Review")
        );

        // Path traversal rejected on read, save, and delete.
        for op in [
            WorkflowOp::Read {
                id: "../secret".into(),
            },
            WorkflowOp::Save {
                id: Some("../evil".into()),
                name: "Evil".into(),
                content: "# Evil".into(),
            },
            WorkflowOp::Save {
                id: None,
                name: "../evil".into(),
                content: "# Evil".into(),
            },
            WorkflowOp::Delete {
                id: "../secret".into(),
            },
        ] {
            assert!(
                matches!(handle_in(&wf_dir, op), ServerMsg::Error { .. }),
                "traversal must fail"
            );
        }

        // Size limit (64 KB) rejected.
        let huge = format!("# Huge\n{}", "x".repeat(workflows::MAX_BYTES));
        assert!(matches!(
            handle_in(
                &wf_dir,
                WorkflowOp::Save {
                    id: Some("huge".into()),
                    name: "Huge".into(),
                    content: huge,
                },
            ),
            ServerMsg::Error { .. }
        ));

        // Delete removes workflow and returns updated list.
        let ServerMsg::Workflows { workflows, .. } = handle_in(
            &wf_dir,
            WorkflowOp::Delete {
                id: "code-review".into(),
            },
        ) else {
            panic!("expected workflows list after delete");
        };
        assert!(!workflows.iter().any(|w| w.id == "code-review"));
    }
}
