//! Telefonens sida, mot en VM eller dator som svarar ur tillfälliga mappar.

use super::*;
use crate::{Settings, network, session};
use sc_core::protocol::{ComputerCapabilities, ComputerProject};
use sc_core::rules::{Roots, RuleFile};
use std::path::{Path, PathBuf};
use tokio::sync::mpsc::UnboundedReceiver;

struct Fixture {
    a: App,
    w: Phone,
    rx: UnboundedReceiver<ClientMsg>,
    roots: Roots,
    project: PathBuf,
    computer: Uuid,
    project_id: Uuid,
    _dir: tempfile::TempDir,
}

fn fixture() -> Fixture {
    let _ = slint::platform::set_platform(Box::new(crate::screenshot::Headless));
    let w = Phone::new().unwrap();
    w.set_online(true);
    let dir = tempfile::tempdir().unwrap();
    let project = dir.path().join("site");
    std::fs::create_dir_all(&project).unwrap();
    let roots = Roots::under(&dir.path().join("home"));
    let runtime = tokio::runtime::Runtime::new().unwrap();
    let (link, rx) = network::Link::test(&runtime);
    let mut a = App::new(
        Settings::default(),
        dir.path().join("settings.json"),
        runtime,
    );
    a.link = Some(link);
    a.daemon = vec![session(project.to_str().unwrap(), 0, "", false)];
    let (computer, project_id) = (Uuid::new_v4(), Uuid::new_v4());
    a.computers.hosts = vec![ComputerInfo {
        computer_id: computer,
        name: "Studio".into(),
        online: true,
        last_seen: 0,
        capabilities: ComputerCapabilities {
            rules: true,
            projects: vec![ComputerProject {
                project_id,
                name: "site".into(),
                path: "/pc/site".into(),
                workflows: vec![],
                standalone: false,
            }],
            ..Default::default()
        },
    }];
    Fixture {
        a,
        w,
        rx,
        roots,
        project,
        computer,
        project_id,
        _dir: dir,
    }
}

impl Fixture {
    /// Svarar på allt som skickats och ger tillbaka meddelandena.
    fn pump(&mut self) -> Vec<ClientMsg> {
        let mut seen = Vec::new();
        while let Ok(msg) = self.rx.try_recv() {
            let request = match &msg {
                ClientMsg::Rules { id, op } | ClientMsg::ComputerRules { id, op, .. } => {
                    Some((*id, op.clone()))
                }
                _ => None,
            };
            seen.push(msg);
            if let Some((id, op)) = request {
                let project = self.project.clone();
                let reply = core_rules::handle(&self.roots, op, move |_| Ok(project.clone()));
                self.a.rules_on_reply(&self.w, id, reply);
            }
        }
        seen
    }

    fn open(&mut self, file: RuleFile) {
        self.a.rules_open_page(&self.w, 4);
        self.pump();
        self.a
            .rules_select(&self.w, &Selected::File(file.into()).key());
        self.pump();
    }

    fn type_text(&mut self, text: &str) {
        self.w.global::<Rules>().set_draft(text.into());
        self.a.rules_draft_edited(&self.w);
    }
}

fn get(path: &Path) -> Option<String> {
    std::fs::read_to_string(path).ok()
}

fn copy_texts(roots: &Roots) -> Vec<String> {
    core_rules::copies(roots)
        .into_iter()
        .map(|c| core_rules::read_copy(roots, &c.name).unwrap())
        .collect()
}

// Allt i ett test: Slint tillåter bara ett huvudfönstersystem per tråd.
#[test]
fn rule_files_on_the_phone() {
    let mut f = fixture();
    let path = f.project.join("CLAUDE.md");

    // Skapa på VM:en.
    f.open(RuleFile::ClaudeProject);
    let rules = f.w.global::<Rules>();
    assert_eq!(f.w.get_page(), PAGE);
    assert!(!rules.get_exists() && rules.get_can_edit());
    f.a.rules_edit(&f.w);
    f.type_text("first\n");
    f.a.rules_save(&f.w, false);
    f.pump();
    assert_eq!(get(&path).unwrap(), "first\n");
    assert!(!f.w.global::<Rules>().get_editing());

    // Någon annan ändrar filen medan den redigeras.
    f.a.rules_edit(&f.w);
    f.type_text("mine\n");
    std::fs::write(&path, "theirs\n").unwrap();
    f.a.rules_save(&f.w, false);
    f.pump();
    let rules = f.w.global::<Rules>();
    assert!(rules.get_changed());
    assert_eq!(rules.get_draft().as_str(), "mine\n");
    assert_eq!(get(&path).unwrap(), "theirs\n");
    f.a.rules_save(&f.w, true);
    f.pump();
    assert_eq!(get(&path).unwrap(), "mine\n");
    assert_eq!(copy_texts(&f.roots), ["theirs\n"]);

    // Osparad text: tillbaka frågar först.
    f.a.rules_edit(&f.w);
    f.type_text("unsaved\n");
    f.a.rules_back(&f.w);
    assert!(f.w.global::<Rules>().get_confirm_discard());
    f.a.rules_discard(&f.w, false);
    f.pump();
    assert!(!f.w.global::<Rules>().get_editing());
    assert_eq!(get(&path).unwrap(), "mine\n");

    // Ett sent svar hamnar inte under en annan fil.
    f.a.rules_edit(&f.w);
    f.type_text("late\n");
    f.a.rules_save(&f.w, false);
    let other = Selected::File(RuleFile::AgentsProject.into()).key();
    f.a.rules_select(&f.w, &other);
    let sent = f.rx.try_recv().unwrap();
    let ClientMsg::Rules { id, op } = sent else {
        panic!("{sent:?}");
    };
    let project = f.project.clone();
    let reply = core_rules::handle(&f.roots, op, move |_| Ok(project.clone()));
    f.a.rules_on_reply(&f.w, id, reply);
    assert!(f.a.rules.shown.is_none());
    f.pump();
    assert!(!f.w.global::<Rules>().get_exists());
    let back = Selected::File(RuleFile::ClaudeProject.into()).key();
    f.a.rules_select(&f.w, &back);
    f.pump();
    assert!(f.w.global::<Rules>().get_exists());

    // Ta bort efter en fråga.
    f.a.rules_request_delete(&f.w);
    assert!(f.w.global::<Rules>().get_confirm_delete());
    assert_eq!(get(&path).unwrap(), "late\n");
    f.a.rules_delete(&f.w);
    f.pump();
    assert_eq!(get(&path), None);
    f.a.rules_back(&f.w);
    assert_eq!(f.w.global::<Rules>().get_kind().as_str(), "");
    f.a.rules_back(&f.w);
    assert_eq!(f.w.get_page(), 4);

    // En dator utan tillåtelse går bara att läsa.
    std::fs::write(&path, "pc\n").unwrap();
    f.a.rules_open_page(&f.w, 4);
    f.pump();
    f.a.rules_pick_place(&f.w, 1);
    let sent = f.pump();
    let id = f.project_id.to_string();
    assert!(
        matches!(
            &sent[..],
            [ClientMsg::ComputerRules { computer_id, op: RuleOp::List { project }, .. }]
                if *computer_id == f.computer && project.as_deref() == Some(id.as_str())
        ),
        "{sent:?}"
    );
    f.a.rules_select(&f.w, &Selected::File(RuleFile::ClaudeProject.into()).key());
    f.pump();
    let rules = f.w.global::<Rules>();
    assert!(!rules.get_can_edit());
    assert!(
        rules
            .get_edit_note()
            .contains("Allow editing agent rules from the phone")
    );
    f.a.rules_edit(&f.w);
    f.a.rules_delete(&f.w);
    assert!(!f.w.global::<Rules>().get_editing());
    assert!(f.pump().is_empty());
    assert_eq!(get(&path).unwrap(), "pc\n");

    // En äldre dator får aldrig en fråga den inte kan svara på.
    f.a.computers.hosts[0].capabilities.rules = false;
    f.a.rules_refresh(&f.w);
    assert!(f.pump().is_empty());
    assert_eq!(
        f.w.global::<Rules>().get_status().as_str(),
        core_rules::UPDATE_COMPUTER
    );

    // En äldre daemon.
    f.a.rules_pick_place(&f.w, 0);
    assert!(f.a.rules_on_error(
        &f.w,
        "invalid message: unknown variant `rules`, expected `list`"
    ));
    assert_eq!(
        f.w.global::<Rules>().get_status().as_str(),
        core_rules::UPDATE_VM
    );
    assert!(f.a.rules.pending.is_empty());
    assert!(!f.a.rules_on_error(&f.w, "unknown variant `workflow`"));
    while f.rx.try_recv().is_ok() {}

    // Inget svar.
    f.a.rules_refresh(&f.w);
    for (_, sent) in f.a.rules.pending.values_mut() {
        *sent -= TIMEOUT;
    }
    f.a.rules_poll(&f.w);
    assert_eq!(f.w.global::<Rules>().get_status().as_str(), NO_ANSWER);
    assert!(f.a.rules.pending.is_empty());
    while f.rx.try_recv().is_ok() {}

    // Datorn försvinner medan text skrivs: texten ligger kvar.
    f.a.computers.hosts[0].capabilities.rules = true;
    f.a.computers.hosts[0].capabilities.allow_rules = true;
    f.a.rules_pick_place(&f.w, 1);
    f.pump();
    f.a.rules_select(&f.w, &Selected::File(RuleFile::ClaudeProject.into()).key());
    f.pump();
    f.a.rules_edit(&f.w);
    f.type_text("keep me\n");
    f.a.computers.hosts[0].online = false;
    f.a.rules_computers_changed(&f.w);
    let rules = f.w.global::<Rules>();
    assert!(rules.get_editing() && !rules.get_can_edit());
    assert_eq!(rules.get_draft().as_str(), "keep me\n");
    f.a.rules_save(&f.w, false);
    assert!(f.pump().is_empty());

    // Frånkopplad.
    f.w.set_online(false);
    f.a.rules_offline(&f.w);
    assert_eq!(f.w.global::<Rules>().get_draft().as_str(), "keep me\n");
}

#[test]
fn vm_projects_come_from_the_chats() {
    let projects = vm_projects(
        [
            "/home/alex/code/web/",
            "/home/alex/code/web",
            "/home/alex/code/Api",
            "/home/alex/.local/share/simplecoding/standalone",
            "/home/alex/.local/share/simplecoding/worktrees/1a2b",
            "",
        ]
        .into_iter(),
    );
    assert_eq!(
        projects,
        [
            ("Api".to_string(), "/home/alex/code/Api".to_string()),
            ("web".to_string(), "/home/alex/code/web".to_string()),
        ]
    );
}
