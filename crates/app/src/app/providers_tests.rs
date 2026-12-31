//! Tester för leverantörslistan i Settings och för Continue.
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
    if std::env::var_os("SC_TEST_PROVIDERS_CHILD").is_some() {
        slint::platform::set_platform(Box::new(Hidden)).unwrap();
        return true;
    }
    let dir = tempfile::tempdir().unwrap();
    let none = dir.path().join("no-cli");
    let status = std::process::Command::new(std::env::current_exe().unwrap())
        .args(["--exact", &format!("app::providers_tests::{name}")])
        .env("SC_TEST_PROVIDERS_CHILD", "1")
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

/// En app med ett projekt och en tom chatt.
fn app_with_chat(config: Config) -> (App, Uuid) {
    let store = Store::in_memory().unwrap();
    let project = Project::new("/demo/a", Target::Local);
    store.upsert_project(&project).unwrap();
    let chat = Session::new(&project, Provider::Claude);
    store.upsert_session(&chat).unwrap();
    let mut app = App::new(MainWindow::new().unwrap(), store, config);
    app.select_chat(chat.id);
    (app, chat.id)
}

fn rows(app: &App) -> Vec<(String, bool)> {
    app.window
        .get_cli_rows()
        .iter()
        .map(|r| (r.name.to_string(), r.removable))
        .collect()
}

#[test]
fn first_start_shows_only_the_add_form_and_adds_the_default_login() {
    if !in_child("first_start_shows_only_the_add_form_and_adds_the_default_login") {
        return;
    }
    let (mut app, chat) = app_with_chat(Config {
        awaiting_first_provider: true,
        ..Default::default()
    });
    app.open_settings();
    assert!(app.window.get_first_provider());
    assert!(rows(&app).is_empty());
    assert!(!app.window.get_agent_busy(), "nothing to check yet");
    assert_eq!(app.window.get_agent_message(), "");

    // Codex utan namn: CLI:ts egen inloggning, ingen extra mapp.
    crate::agents::add_account(&mut app, Provider::Codex.index() as i32, "");
    assert!(!app.window.get_first_provider());
    assert_eq!(rows(&app), [("Codex".to_string(), false)]);
    assert!(app.config.accounts.is_empty());
    assert_eq!(app.config.enabled_providers(), [Provider::Codex]);
    // Den tomma chatten följer med, så att den inte står på en borttagen leverantör.
    assert_eq!(app.session(chat).unwrap().leader, Provider::Codex);
    let added: Vec<bool> = app.window.get_provider_added().iter().collect();
    assert_eq!(added, [false, true, false]);
    // De andra går att lägga till från chattens select.
    let names: Vec<SharedString> = app.window.get_providers().iter().collect();
    assert_eq!(names, ["Codex", "+ Add Claude Code", "+ Add Antigravity"]);
    let saved = sc_core::config::load().unwrap();
    assert!(!saved.awaiting_first_provider);
    assert_eq!(saved.enabled_providers(), [Provider::Codex]);
}

#[test]
fn the_list_stays_complete_while_checking_and_adding() {
    if !in_child("the_list_stays_complete_while_checking_and_adding") {
        return;
    }
    // En uppgraderad installation: alla leverantörer står kvar.
    let (mut app, _) = app_with_chat(Default::default());
    app.open_settings();
    assert!(!app.window.get_first_provider());
    let all = ["Claude Code", "Codex", "Antigravity"].map(|n| (n.to_string(), false));
    assert_eq!(rows(&app), all);
    // Som när kontrollen är klar.
    let model = app.window.get_cli_rows();
    for i in 0..model.row_count() {
        let mut row = model.row_data(i).unwrap();
        row.busy = false;
        row.detail = "Installed v1".into();
        model.set_row_data(i, row);
    }
    app.window.set_agent_busy(false);
    // En ny kontroll (samma väg som Update) tömmer inte listan.
    app.refresh_cli();
    assert_eq!(rows(&app), all);
    assert!(
        app.window
            .get_cli_rows()
            .iter()
            .all(|r| r.detail == "Installed v1")
    );
    // Något som läggs till medan appen kontrollerar syns direkt.
    assert!(app.window.get_agent_busy());
    crate::agents::add_account(&mut app, Provider::Claude.index() as i32, "Work");
    assert_eq!(rows(&app).len(), 4);
    assert_eq!(rows(&app)[3], ("Claude Code · Work".to_string(), true));
    // En borttagen leverantör kommer tillbaka från selecten i Settings.
    crate::agents::disable_provider(&mut app, Provider::Codex.index() as i32);
    assert_eq!(rows(&app).len(), 3);
    crate::agents::add_account(&mut app, Provider::Codex.index() as i32, "");
    assert_eq!(rows(&app).len(), 4);
    assert_eq!(app.config.accounts.len(), 1);
}

#[test]
fn continue_is_offered_only_for_an_idle_chat_with_history() {
    if !in_child("continue_is_offered_only_for_an_idle_chat_with_history") {
        return;
    }
    let (mut app, chat) = app_with_chat(Default::default());
    let sent = |app: &mut App| {
        app.transcript(chat)
            .items
            .iter()
            .filter(|i| i.msg.role == Role::User && i.msg.body == CONTINUE_PROMPT)
            .count()
    };
    assert!(!app.window.get_can_continue(), "a new chat");
    app.continue_chat();
    assert_eq!(sent(&mut app), 0);

    app.transcript(chat).add(Role::User, "", "Fix it");
    app.show_chat();
    assert!(app.window.get_can_continue());

    app.plan_done.insert(chat);
    app.show_chat();
    assert!(!app.window.get_can_continue(), "a plan is waiting");
    app.dismiss_plan();
    assert!(app.window.get_can_continue());

    let reply = "```questions\n[{\"question\":\"Which one?\",\"options\":[\"A\",\"B\"]}]\n```";
    app.transcript(chat).add(Role::Assistant, "", reply);
    app.detect_questions(chat);
    app.show_chat();
    assert!(!app.window.get_can_continue(), "a question is waiting");
    app.question_dismiss();
    assert!(app.window.get_can_continue());

    app.window.invoke_set_input_text("typed".into());
    app.continue_chat();
    assert_eq!(sent(&mut app), 0, "the field is not empty");
    app.window.invoke_set_input_text("".into());
    app.continue_chat();
    assert_eq!(sent(&mut app), 1);
}
