//! Regelfiler på VM:en. Telefonen och datorn får läsa och skriva dem, som workflows; vilka
//! filer det gäller bestäms av `sc_core::rules`.

use sc_core::protocol::ServerMsg;
use sc_core::rules::{self, Roots, RuleOp, RuleReply};
use std::path::PathBuf;
use uuid::Uuid;

pub(super) fn request(id: Uuid, op: RuleOp) -> ServerMsg {
    answer(Roots::from_env(), id, op)
}

/// Projektet är en mapp på VM:en. Bara regelfilerna i den går att nå.
fn answer(roots: Option<Roots>, id: Uuid, op: RuleOp) -> ServerMsg {
    let reply = match roots {
        Some(roots) => rules::handle(&roots, op, |project| Ok(PathBuf::from(project))),
        None => RuleReply::error("Could not find the home folder on the VM."),
    };
    ServerMsg::Rules {
        id,
        computer_id: None,
        reply,
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use sc_core::rules::RuleFile;

    #[test]
    fn requests_work_in_their_own_folders_and_keep_the_id() {
        let dir = std::env::temp_dir().join(format!("sc-daemon-rules-{}", Uuid::new_v4()));
        let project = dir.join("project");
        std::fs::create_dir_all(&project).unwrap();
        let roots = Roots::under(&dir.join("home"));
        let tag = Uuid::new_v4();
        let ask = |op| {
            let ServerMsg::Rules {
                id,
                computer_id: None,
                reply,
            } = answer(Some(roots.clone()), tag, op)
            else {
                panic!("expected a rules reply");
            };
            assert_eq!(id, tag);
            reply
        };
        let workdir = Some(project.display().to_string());
        let save = |file: RuleFile, project: Option<String>, expected| RuleOp::Save {
            id: file.into(),
            project,
            content: "# Rules\n".into(),
            expected,
            keep_theirs: false,
        };
        assert!(matches!(
            ask(save(RuleFile::ClaudeGlobal, None, None)),
            RuleReply::Text { .. }
        ));
        assert!(matches!(
            ask(save(RuleFile::AgentsProject, workdir.clone(), None)),
            RuleReply::Text { .. }
        ));
        assert!(matches!(
            ask(save(RuleFile::AgentsProject, workdir, None)),
            RuleReply::Error { changed: true, .. }
        ));
        for bad in ["relative", "/does/not/exist"] {
            assert!(matches!(
                ask(save(RuleFile::AgentsProject, Some(bad.into()), None)),
                RuleReply::Error { .. }
            ));
        }
        let RuleReply::Globals { files } = ask(RuleOp::Globals) else {
            panic!("expected the global files");
        };
        assert!(files.iter().any(|f| f.file == RuleFile::ClaudeGlobal
            && f.text.content == "# Rules\n"
            && f.text.version.is_some()));
        std::fs::remove_dir_all(dir).unwrap();
    }
}
