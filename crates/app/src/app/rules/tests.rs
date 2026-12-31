//! Tester för dialogen och synken. Varje test körs i en egen process, och alla regelfiler
//! ligger i tillfälliga mappar.

use super::*;
use crate::{MainWindow, Rules};
use sc_core::protocol::ServerMsg;
use sc_core::rules::RuleFile;
use slint::platform::software_renderer::{MinimalSoftwareWindow, RepaintBufferType};
use std::path::Path;
use std::rc::Rc;
use std::sync::mpsc::Receiver;

struct Hidden;
impl slint::platform::Platform for Hidden {
    fn create_window_adapter(
        &self,
    ) -> Result<Rc<dyn slint::platform::WindowAdapter>, slint::PlatformError> {
        Ok(MinimalSoftwareWindow::new(RepaintBufferType::NewBuffer))
    }
}

fn in_child(name: &str) -> bool {
    if std::env::var_os("SC_TEST_RULES_CHILD").is_some() {
        slint::platform::set_platform(Box::new(Hidden)).unwrap();
        return true;
    }
    let dir = tempfile::tempdir().unwrap();
    // Inga riktiga CLI:er körs: sökvägarna pekar på en fil som inte finns.
    let missing = dir.path().join("missing-cli");
    let status = std::process::Command::new(std::env::current_exe().unwrap())
        .args(["--exact", &format!("app::rules::tests::{name}")])
        .arg("--nocapture")
        .env("SC_TEST_RULES_CHILD", "1")
        .env("SIMPLECODING_CLAUDE_PATH", &missing)
        .env("SIMPLECODING_CODEX_PATH", &missing)
        .env("SIMPLECODING_AGY_PATH", &missing)
        .env("SIMPLECODING_NO_SHELL_PATH", "1")
        .env("SIMPLECODING_CONFIG", dir.path().join("config.toml"))
        .env("SIMPLECODING_DATA_DIR", dir.path().join("data"))
        .env("HOME", dir.path())
        .env("USERPROFILE", dir.path())
        .status()
        .unwrap();
    assert!(status.success());
    false
}

struct Fixture {
    app: App,
    here: Roots,
    /// VM:ens mappar.
    there: Roots,
    project: std::path::PathBuf,
    project_id: Uuid,
    dir: tempfile::TempDir,
}

fn fixture() -> Fixture {
    let dir = tempfile::tempdir().unwrap();
    let here = Roots::under(&dir.path().join("here"));
    let there = Roots::under(&dir.path().join("there"));
    let project = dir.path().join("site");
    std::fs::create_dir_all(&project).unwrap();
    let store = Store::in_memory().unwrap();
    let record = Project::new(project.to_str().unwrap(), Target::Local);
    store.upsert_project(&record).unwrap();
    let config = Config {
        targets: sc_core::config::targets_from_text("vm -").unwrap(),
        ..Default::default()
    };
    let mut app = App::new(MainWindow::new().unwrap(), store, config);
    app.quota_probe = Some(std::sync::Arc::new(|_| None));
    app.rules.roots_override = Some(here.clone());
    app.selected_project = Some(record.id);
    Fixture {
        app,
        here,
        there,
        project,
        project_id: record.id,
        dir,
    }
}

fn put(path: &Path, text: &str) {
    std::fs::create_dir_all(path.parent().unwrap()).unwrap();
    std::fs::write(path, text).unwrap();
}

fn get(path: &Path) -> Option<String> {
    std::fs::read_to_string(path).ok()
}

/// Spelar daemonen: svarar på allt som skickats, även det svaren leder till.
fn pump(app: &mut App, rx: &Receiver<ClientMsg>, vm: &Roots) -> usize {
    let mut handled = 0;
    while let Ok(msg) = rx.try_recv() {
        if let ClientMsg::Rules { id, op } = msg {
            handled += 1;
            answer(app, vm, id, op);
        }
    }
    handled
}

fn answer(app: &mut App, vm: &Roots, id: Uuid, op: RuleOp) {
    let reply = core_rules::handle(vm, op, |p| Ok(PathBuf::from(p)));
    remote::handle_for_test(
        app,
        "vm",
        ServerMsg::Rules {
            id,
            computer_id: None,
            reply,
        },
    );
}

fn copy_texts(roots: &Roots) -> Vec<(String, String)> {
    let mut out: Vec<(String, String)> = core_rules::copies(roots)
        .into_iter()
        .map(|c| {
            let text = core_rules::read_copy(roots, &c.name).unwrap();
            (c.from, text)
        })
        .collect();
    out.sort();
    out
}

fn select(app: &mut App, file: RuleFile) {
    app.rules_go(Next::Select(Selected::File(file.into())));
}

fn type_text(app: &mut App, text: &str) {
    app.window.global::<Rules>().set_draft(text.into());
    app.rules_draft_edited(text);
}

#[test]
fn first_sync_keeps_both_versions_and_never_deletes() {
    if !in_child("first_sync_keeps_both_versions_and_never_deletes") {
        return;
    }
    let mut f = fixture();
    put(&f.here.claude.join("CLAUDE.md"), "here\n");
    put(&f.there.claude.join("CLAUDE.md"), "there\n");
    put(&f.here.codex.join("AGENTS.md"), "only here\n");
    put(&f.there.gemini.join("GEMINI.md"), "only there\n");

    let rx = remote::connect_for_test(&mut f.app, "vm");
    pump(&mut f.app, &rx, &f.there);

    // Olika text: datorns ligger kvar på båda, VM:ens finns bland kopiorna.
    assert_eq!(get(&f.here.claude.join("CLAUDE.md")).unwrap(), "here\n");
    assert_eq!(get(&f.there.claude.join("CLAUDE.md")).unwrap(), "here\n");
    assert_eq!(
        copy_texts(&f.here),
        vec![("vm".to_string(), "there\n".to_string())]
    );
    // En fil som bara finns på ena sidan kopieras över, den tas aldrig bort.
    assert_eq!(
        get(&f.there.codex.join("AGENTS.md")).unwrap(),
        "only here\n"
    );
    assert_eq!(
        get(&f.here.gemini.join("GEMINI.md")).unwrap(),
        "only there\n"
    );

    // Ett varv till ändrar ingenting.
    rules_sync::sync_all(&mut f.app);
    assert_eq!(pump(&mut f.app, &rx, &f.there), 1);
    assert_eq!(copy_texts(&f.here).len(), 1);
}

#[test]
fn deletions_follow_only_after_both_sides_had_the_file() {
    if !in_child("deletions_follow_only_after_both_sides_had_the_file") {
        return;
    }
    let mut f = fixture();
    put(&f.here.claude.join("CLAUDE.md"), "claude\n");
    put(&f.here.codex.join("AGENTS.md"), "codex\n");
    put(&f.here.gemini.join("GEMINI.md"), "gemini\n");
    let rx = remote::connect_for_test(&mut f.app, "vm");
    pump(&mut f.app, &rx, &f.there);

    std::fs::remove_file(f.here.claude.join("CLAUDE.md")).unwrap();
    std::fs::remove_file(f.there.codex.join("AGENTS.md")).unwrap();
    rules_sync::sync_all(&mut f.app);
    pump(&mut f.app, &rx, &f.there);

    assert_eq!(get(&f.there.claude.join("CLAUDE.md")), None);
    assert_eq!(get(&f.here.codex.join("AGENTS.md")), None);
    assert_eq!(
        copy_texts(&f.here),
        vec![
            ("deleted-here".to_string(), "claude\n".to_string()),
            ("deleted-on-vm".to_string(), "codex\n".to_string()),
        ]
    );
    assert_eq!(get(&f.there.gemini.join("GEMINI.md")).unwrap(), "gemini\n");
}

#[test]
fn a_reinstalled_vm_gets_the_files_back() {
    if !in_child("a_reinstalled_vm_gets_the_files_back") {
        return;
    }
    let mut f = fixture();
    put(&f.here.claude.join("CLAUDE.md"), "claude\n");
    put(&f.here.codex.join("AGENTS.md"), "codex\n");
    let rx = remote::connect_for_test(&mut f.app, "vm");
    pump(&mut f.app, &rx, &f.there);

    std::fs::remove_dir_all(f.dir.path().join("there")).unwrap();
    rules_sync::sync_all(&mut f.app);
    pump(&mut f.app, &rx, &f.there);

    assert_eq!(get(&f.here.claude.join("CLAUDE.md")).unwrap(), "claude\n");
    assert_eq!(get(&f.here.codex.join("AGENTS.md")).unwrap(), "codex\n");
    assert_eq!(get(&f.there.claude.join("CLAUDE.md")).unwrap(), "claude\n");
    assert_eq!(get(&f.there.codex.join("AGENTS.md")).unwrap(), "codex\n");
}

#[test]
fn a_change_during_the_sync_is_compared_again() {
    if !in_child("a_change_during_the_sync_is_compared_again") {
        return;
    }
    let mut f = fixture();
    put(&f.here.claude.join("CLAUDE.md"), "one\n");
    let rx = remote::connect_for_test(&mut f.app, "vm");
    pump(&mut f.app, &rx, &f.there);

    put(&f.here.claude.join("CLAUDE.md"), "two\n");
    rules_sync::sync_all(&mut f.app);
    let globals = std::iter::from_fn(|| rx.try_recv().ok())
        .find_map(|m| match m {
            ClientMsg::Rules { id, op } => Some((id, op)),
            _ => None,
        })
        .unwrap();
    answer(&mut f.app, &f.there, globals.0, globals.1);
    // VM:ens fil ändras efter att den lästes men före skrivningen.
    put(&f.there.claude.join("CLAUDE.md"), "theirs\n");
    pump(&mut f.app, &rx, &f.there);

    assert_eq!(get(&f.there.claude.join("CLAUDE.md")).unwrap(), "two\n");
    assert_eq!(
        copy_texts(&f.here),
        vec![("vm".to_string(), "theirs\n".to_string())]
    );
}

#[test]
fn an_old_daemon_gives_an_update_message() {
    if !in_child("an_old_daemon_gives_an_update_message") {
        return;
    }
    let mut f = fixture();
    let rx = remote::connect_for_test(&mut f.app, "vm");
    f.app.rules_show();
    f.app.rules_go(Next::Place(1));
    assert_eq!(f.app.rules.place.as_deref(), Some("vm"));
    while rx.try_recv().is_ok() {}

    remote::handle_for_test(
        &mut f.app,
        "vm",
        ServerMsg::Error {
            message: "invalid message: unknown variant `rules`, expected one of".into(),
        },
    );
    let rules = f.app.window.global::<Rules>();
    assert_eq!(rules.get_status().as_str(), core_rules::UPDATE_VM);
    assert!(rules.get_status_error());
    assert!(f.app.rules.pending.is_empty());

    f.app.rules_refresh();
    rules_sync::sync_all(&mut f.app);
    assert_eq!(pump(&mut f.app, &rx, &f.there), 0);
    let rules = f.app.window.global::<Rules>();
    assert_eq!(rules.get_status().as_str(), core_rules::UPDATE_VM);
}

#[test]
fn a_silent_vm_times_out() {
    if !in_child("a_silent_vm_times_out") {
        return;
    }
    let mut f = fixture();
    let _rx = remote::connect_for_test(&mut f.app, "vm");
    f.app.rules_show();
    f.app.rules_go(Next::Place(1));
    let id = *f.app.rules.pending.keys().next().unwrap();
    f.app.rules_timeout(id);
    assert!(f.app.rules.pending.is_empty());
    let status = f.app.window.global::<Rules>().get_status();
    assert!(status.starts_with("No answer from vm"), "{status}");
}

#[test]
fn saving_over_a_changed_file_loses_nothing() {
    if !in_child("saving_over_a_changed_file_loses_nothing") {
        return;
    }
    let mut f = fixture();
    let path = f.project.join("CLAUDE.md");
    put(&path, "start\r\n");
    f.app.rules_show();
    select(&mut f.app, RuleFile::ClaudeProject);
    f.app.rules_edit();
    type_text(&mut f.app, "mine\n");

    put(&path, "theirs\r\n");
    f.app.rules_save(false);
    let rules = f.app.window.global::<Rules>();
    assert!(rules.get_changed());
    assert!(rules.get_editing());
    assert_eq!(rules.get_draft().as_str(), "mine\n");
    assert_eq!(get(&path).unwrap(), "theirs\r\n");

    // Spara ändå: diskens text blir en kopia, och radsluten behålls.
    f.app.rules_save(true);
    assert_eq!(get(&path).unwrap(), "mine\r\n");
    assert!(!f.app.window.global::<Rules>().get_editing());
    assert_eq!(
        copy_texts(&f.here),
        vec![("on-disk".to_string(), "theirs\n".to_string())]
    );

    // Eller läs in diskens text: utkastet blir en kopia.
    f.app.rules_edit();
    type_text(&mut f.app, "second draft\n");
    put(&path, "theirs again\r\n");
    f.app.rules_save(false);
    f.app.rules_reload_theirs();
    assert_eq!(get(&path).unwrap(), "theirs again\r\n");
    assert!(!f.app.window.global::<Rules>().get_editing());
    assert!(
        copy_texts(&f.here)
            .iter()
            .any(|(_, text)| text == "second draft\n")
    );
}

#[test]
fn unsaved_text_is_asked_about_and_delete_checks_the_version() {
    if !in_child("unsaved_text_is_asked_about_and_delete_checks_the_version") {
        return;
    }
    let mut f = fixture();
    let path = f.project.join("CLAUDE.md");
    f.app.rules_show();
    select(&mut f.app, RuleFile::ClaudeProject);
    assert!(!f.app.window.global::<Rules>().get_exists());

    // Skapa.
    f.app.rules_edit();
    assert!(f.app.window.global::<Rules>().get_creating());
    type_text(&mut f.app, "new\n");
    f.app.rules_go(Next::Close);
    let rules = f.app.window.global::<Rules>();
    assert!(rules.get_confirm_discard() && rules.get_open());
    f.app.rules_keep_editing();
    f.app.rules_save(false);
    assert_eq!(get(&path).unwrap(), "new\n");

    // Ta bort: en ändring på disken stoppar borttagningen.
    f.app.rules_request_delete();
    assert!(f.app.window.global::<Rules>().get_confirm_delete());
    put(&path, "changed\n");
    f.app.rules_delete();
    assert_eq!(get(&path).unwrap(), "changed\n");
    assert!(f.app.window.global::<Rules>().get_message_error());

    f.app.rules_delete();
    assert_eq!(get(&path), None);
}

#[test]
fn a_read_only_file_is_left_alone() {
    if !in_child("a_read_only_file_is_left_alone") {
        return;
    }
    let mut f = fixture();
    let path = f.project.join("CLAUDE.md");
    put(&path, "locked\n");
    f.app.rules_show();
    select(&mut f.app, RuleFile::ClaudeProject);
    f.app.rules_edit();
    type_text(&mut f.app, "mine\n");
    let mut permissions = std::fs::metadata(&path).unwrap().permissions();
    let writable = permissions.clone();
    permissions.set_readonly(true);
    std::fs::set_permissions(&path, permissions).unwrap();

    f.app.rules_save(false);
    let rules = f.app.window.global::<Rules>();
    assert!(rules.get_message_error());
    assert!(rules.get_editing());
    assert_eq!(rules.get_draft().as_str(), "mine\n");
    assert_eq!(get(&path).unwrap(), "locked\n");
    std::fs::set_permissions(&path, writable).unwrap();
}

#[cfg(unix)]
#[test]
fn a_linked_file_is_neither_synced_nor_replaced() {
    if !in_child("a_linked_file_is_neither_synced_nor_replaced") {
        return;
    }
    let mut f = fixture();
    let secret = f.dir.path().join("secret");
    put(&secret, "secret\n");
    std::fs::create_dir_all(&f.here.claude).unwrap();
    std::os::unix::fs::symlink(&secret, f.here.claude.join("CLAUDE.md")).unwrap();
    put(&f.there.claude.join("CLAUDE.md"), "there\n");

    let rx = remote::connect_for_test(&mut f.app, "vm");
    pump(&mut f.app, &rx, &f.there);

    assert_eq!(get(&secret).unwrap(), "secret\n");
    assert_eq!(get(&f.there.claude.join("CLAUDE.md")).unwrap(), "there\n");
    assert!(copy_texts(&f.here).is_empty());
}

#[test]
fn the_phone_needs_the_setting_to_change_files() {
    if !in_child("the_phone_needs_the_setting_to_change_files") {
        return;
    }
    let mut f = fixture();
    let path = f.project.join("AGENTS.md");
    put(&path, "rules\n");
    f.app.store.adopt_project(f.project_id).unwrap();
    // Tillåtelsen för workflows räcker inte.
    f.app.config.allow_phone_workflows = true;
    let id = RuleId::from(RuleFile::AgentsProject);
    let project = Some(f.project_id.to_string());

    let read = f.app.rules_for_phone(RuleOp::Read {
        id: id.clone(),
        project: project.clone(),
    });
    let RuleReply::Text { text, .. } = read else {
        panic!("{read:?}");
    };
    assert_eq!(text.content, "rules\n");
    let save = |expected: Option<String>| RuleOp::Save {
        id: id.clone(),
        project: project.clone(),
        content: "from the phone\n".into(),
        expected,
        keep_theirs: false,
    };
    let delete = RuleOp::Delete {
        id: id.clone(),
        project: project.clone(),
        expected: text.version.clone().unwrap(),
    };
    for op in [save(text.version.clone()), delete] {
        assert_eq!(
            f.app.rules_for_phone(op),
            RuleReply::error(core_rules::PHONE_OFF)
        );
    }
    assert_eq!(get(&path).unwrap(), "rules\n");

    f.app.config.allow_phone_rules = true;
    // Telefonen anger projektets id, aldrig en mapp.
    let by_path = f.app.rules_for_phone(RuleOp::Read {
        id: id.clone(),
        project: Some(f.project.display().to_string()),
    });
    assert_eq!(
        by_path,
        RuleReply::error("Unknown project on this computer.")
    );
    let saved = f.app.rules_for_phone(save(text.version.clone()));
    assert!(matches!(saved, RuleReply::Text { .. }), "{saved:?}");
    assert_eq!(get(&path).unwrap(), "from the phone\n");
    // En gammal version skriver inte över.
    let stale = f.app.rules_for_phone(save(text.version));
    assert!(
        matches!(stale, RuleReply::Error { changed: true, .. }),
        "{stale:?}"
    );
}
