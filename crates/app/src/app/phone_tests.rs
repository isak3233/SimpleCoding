//! Appen med en falsk `claude` och ett fönster som aldrig visas. Körs i en egen process,
//! så att miljön inte påverkar andra tester eller användarens filer.
use super::*;
use sc_core::queue::Source;
use slint::platform::software_renderer::{MinimalSoftwareWindow, RepaintBufferType};

struct Hidden;
impl slint::platform::Platform for Hidden {
    fn create_window_adapter(
        &self,
    ) -> Result<Rc<dyn slint::platform::WindowAdapter>, slint::PlatformError> {
        Ok(MinimalSoftwareWindow::new(RepaintBufferType::NewBuffer))
    }
}

impl App {
    fn handle(&self, id: Uuid) -> &RunHandle {
        match &self.runs[&id].ctl {
            RunCtl::Local(h) => h,
            RunCtl::Remote(_) => panic!("remote run"),
        }
    }
    fn end_run(&mut self, id: Uuid) {
        self.runs.remove(&id).unwrap().ctl.cancel();
    }
    fn texts(&self, id: Uuid) -> Vec<&str> {
        let q = self.queued.get(&id);
        q.map_or(vec![], |q| q.0.iter().map(|m| m.text.as_str()).collect())
    }
}

#[test]
fn phone_turns_are_stricter_than_the_users_own() {
    if std::env::var_os("SC_TEST_PHONE_RULES").is_none() {
        use std::os::unix::fs::PermissionsExt;
        let dir = tempfile::tempdir().unwrap();
        let fake = dir.path().join("claude");
        std::fs::write(&fake, "#!/bin/sh\nexec cat > /dev/null\n").unwrap();
        std::fs::set_permissions(&fake, std::fs::Permissions::from_mode(0o700)).unwrap();
        let status = std::process::Command::new(std::env::current_exe().unwrap())
            .args([
                "--exact",
                "app::phone_tests::phone_turns_are_stricter_than_the_users_own",
                "--nocapture",
            ])
            .env("SC_TEST_PHONE_RULES", "1")
            .env("SIMPLECODING_CLAUDE_PATH", fake)
            .env("SIMPLECODING_NO_SHELL_PATH", "1")
            .env("SIMPLECODING_CONFIG", dir.path().join("config.toml"))
            .env("SIMPLECODING_DATA_DIR", dir.path().join("data"))
            .env("HOME", dir.path())
            .status()
            .unwrap();
        assert!(status.success());
        return;
    }
    let dir = tempfile::tempdir().unwrap();
    slint::platform::set_platform(Box::new(Hidden)).unwrap();
    let store = Store::in_memory().unwrap();
    let project = Project::new(dir.path().to_str().unwrap(), Target::Local);
    let chat = Session::new(&project, Provider::Claude);
    let id = chat.id;
    // Allt kommer via sync, som från en annan dator.
    let other = Store::in_memory().unwrap();
    other.upsert_project(&project).unwrap();
    other.upsert_session(&chat).unwrap();
    store
        .apply_remote(&other.pending_changes().unwrap())
        .unwrap();
    store
        .set_meta(&format!("allowed-tools:{id}"), r#"["Bash"]"#)
        .unwrap();
    let mut app = App::new(MainWindow::new().unwrap(), store, Default::default());

    // Att öppna chatten räcker inte för att ta över den, men att skriva i den gör det.
    app.select_chat(id);
    assert!(app.store.owned_sessions().unwrap().is_empty());
    app.send("mine");
    assert!(app.store.owned_sessions().unwrap().contains(&id));
    assert!(app.handle(id).has_allowed());
    assert!(app.store.owned_projects().unwrap().is_empty());
    app.new_chat(Some(project.id));
    assert!(app.store.owned_projects().unwrap().contains(&project.id));
    app.select_chat(id);

    // Telefonen når inte en pågående tur som kör verktyg utan att fråga.
    app.send_from_phone(id, "phone".into());
    app.enqueue(id, "queued by me".into(), Source::User);
    let keys: Vec<_> = app.queued[&id].0.iter().map(|m| m.id).collect();
    for key in &keys {
        app.send_now_from_phone(id, *key);
    }
    assert_eq!(app.texts(id).len(), 2);
    app.enqueue_from(id, "note".into(), Source::Side, true);
    assert_eq!(app.texts(id).len(), 3);
    app.config.allow_phone_approvals = true;
    for key in &keys {
        app.send_now_from_phone(id, *key);
    }
    assert_eq!(app.texts(id), ["note"]);
    app.end_run(id);
    app.queued.clear();

    // En tur från telefonen får inte chattens godkända verktyg utan lov.
    for allowed in [true, false] {
        app.config.allow_phone_approvals = allowed;
        app.send_from_phone(id, "phone".into());
        assert_eq!(app.handle(id).has_allowed(), allowed);
        if !allowed {
            // Då går det bra att lägga in mer i turen.
            app.enqueue_from(id, "more".into(), Source::User, true);
            let key = app.queued[&id].0[0].id;
            app.send_now_from_phone(id, key);
            assert!(app.texts(id).is_empty());
        }
        app.end_run(id);
    }

    // Full access slås på medan telefonens meddelande väntar.
    app.send("mine");
    app.send_from_phone(id, "phone".into());
    app.update_session(id, |s| s.yolo = true);
    app.end_run(id);
    app.advance(id);
    assert!(!app.runs.contains_key(&id));
    assert_eq!(app.texts(id), ["phone"]);
    assert_eq!(app.window.get_status_text(), crate::relay::HELD);
    let key = app.queued[&id].0[0].id;
    app.queue_action(id, key, true);
    assert!(!app.runs.contains_key(&id));
    // Användarens egna meddelanden fastnar inte bakom.
    app.enqueue(id, "queued by me".into(), Source::User);
    assert!(app.runs.contains_key(&id));
    assert_eq!(app.texts(id), ["phone"]);
    app.end_run(id);
    app.config.allow_phone_yolo = true;
    app.advance(id);
    assert!(app.runs.contains_key(&id) && app.texts(id).is_empty());
    app.end_run(id);

    // Auto kör verktyg utan att fråga, så en tur från telefonen får det bara med lov.
    app.queued.clear();
    app.update_session(id, |s| s.yolo = false);
    app.set_mode(id, RunMode::Auto);
    for allowed in [true, false] {
        app.config.allow_phone_approvals = allowed;
        app.send_from_phone(id, "phone".into());
        let expected = if allowed {
            RunMode::Auto
        } else {
            RunMode::Manual
        };
        assert_eq!(app.runs[&id].mode, expected);
        app.end_run(id);
    }

    // En godkänd plan avslutar planläget för chatten och den pågående turen.
    app.set_mode(id, RunMode::Plan);
    app.update_session(id, |s| s.conversation_id = None);
    app.send("plan it");
    assert_eq!(app.runs[&id].mode, RunMode::Plan);
    app.on_output(
        id,
        RunOutput::Event(AgentEvent::Model {
            model: "claude-x".into(),
            effort: Some("low".into()),
        }),
    );
    let used = Some(("claude-x".to_string(), Some("low".to_string())));
    assert_eq!(app.store.used_model(id), used);
    let default = app.store.default_model(&Target::Local, Provider::Claude);
    assert_eq!(default, (Some("claude-x".into()), Some("low".into())));
    let request = sc_core::ApprovalRequest {
        id: "p1".into(),
        session_id: id,
        tool: sc_core::approval::EXIT_PLAN_MODE.into(),
        summary: "Plan".into(),
        input_json: r##"{"plan":"# Plan"}"##.into(),
        created_at: 0,
    };
    app.on_output(
        id,
        RunOutput::Event(AgentEvent::ApprovalResolved {
            request: Box::new(request),
            answer: sc_core::ApprovalAnswer::new("p1".into(), true, false),
            by: "you".into(),
            at: 0,
        }),
    );
    assert_eq!(app.session(id).unwrap().mode, RunMode::Manual);
    assert_eq!(app.runs[&id].mode, RunMode::Manual);
    app.end_run(id);

    // Kön minns var meddelandet kom ifrån när appen startas om.
    app.update_session(id, |s| s.status = RunStatus::Cancelled);
    app.enqueue_from(id, "phone".into(), Source::User, true);
    app.queued.clear();
    app.load_queues();
    assert!(app.queued[&id].0[0].from_phone);
}
