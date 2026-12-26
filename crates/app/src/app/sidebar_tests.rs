//! Tester för hopfällda projekt och borttagning av oanvända nya chattar.
//! Körs i en egen process (Slints plattform och miljövariablerna) utan CLI:er.

use super::*;
use slint::platform::software_renderer::{MinimalSoftwareWindow, RepaintBufferType};

struct Hidden;
impl slint::platform::Platform for Hidden {
    fn create_window_adapter(
        &self,
    ) -> Result<Rc<dyn slint::platform::WindowAdapter>, slint::PlatformError> {
        Ok(MinimalSoftwareWindow::new(RepaintBufferType::NewBuffer))
    }
}

fn in_child(name: &str) -> bool {
    if std::env::var_os("SC_TEST_SIDEBAR_CHILD").is_some() {
        slint::platform::set_platform(Box::new(Hidden)).unwrap();
        return true;
    }
    let dir = tempfile::tempdir().unwrap();
    let none = dir.path().join("no-cli");
    let status = std::process::Command::new(std::env::current_exe().unwrap())
        .args(["--exact", &format!("app::sidebar_tests::{name}")])
        .env("SC_TEST_SIDEBAR_CHILD", "1")
        .env("SIMPLECODING_CLAUDE_PATH", &none)
        .env("SIMPLECODING_CODEX_PATH", &none)
        .env("SIMPLECODING_AGY_PATH", &none)
        .env("SIMPLECODING_NO_SHELL_PATH", "1")
        .env("SIMPLECODING_CONFIG", dir.path().join("config.toml"))
        .env("SIMPLECODING_DATA_DIR", dir.path().join("data"))
        .status()
        .unwrap();
    assert!(status.success());
    false
}

fn app(store: Store) -> App {
    App::new(MainWindow::new().unwrap(), store, Default::default())
}

/// En app med två projekt utan chattar.
fn two_projects() -> (App, Uuid, Uuid) {
    let store = Store::in_memory().unwrap();
    let a = Project::new("/demo/a", Target::Local);
    let b = Project::new("/demo/b", Target::Local);
    store.upsert_project(&a).unwrap();
    store.upsert_project(&b).unwrap();
    (app(store), a.id, b.id)
}

fn new_chat(app: &mut App, project: Uuid) -> Uuid {
    app.new_chat(Some(project));
    app.current.unwrap()
}

fn exists(app: &App, id: Uuid) -> bool {
    let stored = app.store.session(id).unwrap().is_some();
    assert_eq!(app.session(id).is_some(), stored);
    stored
}

#[test]
fn folded_projects_are_saved_and_unfolded_when_used() {
    if !in_child("folded_projects_are_saved_and_unfolded_when_used") {
        return;
    }
    let dir = tempfile::tempdir().unwrap();
    let db = dir.path().join("db.sqlite");
    let store = Store::open(&db).unwrap();
    let project = Project::new("/demo/a", Target::Local);
    let id = project.id;
    store.upsert_project(&project).unwrap();
    let mut first = app(store);
    first.toggle_project(id);
    assert!(first.folded_projects.contains(&id));
    drop(first);

    let mut app = app(Store::open(&db).unwrap());
    assert!(app.folded_projects.contains(&id));
    let saved = |app: &App| app.store.meta("folded-projects").unwrap().unwrap();
    assert!(saved(&app).contains(&id.to_string()));

    app.select_project(id);
    assert!(!app.folded_projects.contains(&id));
    assert_eq!(saved(&app), "[]");

    app.toggle_project(id);
    app.new_chat(Some(id));
    assert!(!app.folded_projects.contains(&id));
    assert_eq!(saved(&app), "[]");
}

#[test]
fn an_unused_new_chat_is_removed_when_left() {
    if !in_child("an_unused_new_chat_is_removed_when_left") {
        return;
    }
    let (mut app, a, b) = two_projects();
    let older = Session::new(&app.projects[0].clone(), Provider::Claude);
    let older_id = older.id;
    app.insert_chat(older).unwrap();
    app.store
        .add_message(&Message::new(older_id, Role::User, "", "hi"))
        .unwrap();
    let new = new_chat(&mut app, a);
    assert_ne!(new, older_id);
    app.select_chat(older_id);
    assert!(!exists(&app, new));

    // Utkast, meddelanden och kö håller kvar chatten.
    let draft = new_chat(&mut app, b);
    app.window.invoke_set_input_text("draft".into());
    app.select_chat(older_id);
    assert!(exists(&app, draft));
    app.window.invoke_set_input_text("".into());

    let used = new_chat(&mut app, a);
    app.store
        .add_message(&Message::new(used, Role::User, "", "hello"))
        .unwrap();
    app.select_chat(older_id);
    assert!(exists(&app, used));

    let queued = new_chat(&mut app, a);
    app.queued
        .entry(queued)
        .or_default()
        .add("later".into(), sc_core::queue::Source::User);
    app.select_chat(older_id);
    assert!(exists(&app, queued));
}

#[test]
fn a_chat_from_an_earlier_process_is_never_removed() {
    if !in_child("a_chat_from_an_earlier_process_is_never_removed") {
        return;
    }
    let store = Store::in_memory().unwrap();
    let project = Project::new("/demo/a", Target::Local);
    store.upsert_project(&project).unwrap();
    let empty = Session::new(&project, Provider::Claude);
    let mut other = Session::new(&project, Provider::Claude);
    other.title = "Other".into();
    store.upsert_session(&empty).unwrap();
    store.upsert_session(&other).unwrap();
    let mut app = app(store);
    app.select_chat(empty.id);
    app.select_chat(other.id);
    assert!(exists(&app, empty.id));
}

#[test]
fn a_new_chat_in_another_project_replaces_the_unused_one() {
    if !in_child("a_new_chat_in_another_project_replaces_the_unused_one") {
        return;
    }
    let (mut app, a, b) = two_projects();
    let first = new_chat(&mut app, a);
    app.update_session(first, |s| {
        s.leader = Provider::Codex;
        s.model = Some("some-model".into());
        s.effort = Some("high".into());
    });
    let second = new_chat(&mut app, b);
    assert!(!exists(&app, first));
    assert!(exists(&app, second));
    assert_eq!(app.current, Some(second));
    let s = app.current_session().unwrap();
    assert_eq!(s.project_id, b);
    assert_eq!(s.leader, Provider::Codex);
    assert_eq!(s.model.as_deref(), Some("some-model"));
    assert_eq!(s.effort.as_deref(), Some("high"));
}
