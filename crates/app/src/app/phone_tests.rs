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
        self.unsend(id);
    }
    /// De köade meddelanden som lämnats till den pågående turen.
    fn handed_over(&self, id: Uuid) -> Vec<&str> {
        let q = self.queued.get(&id);
        q.map_or(vec![], |q| {
            q.0.iter()
                .filter(|m| m.sent)
                .map(|m| m.text.as_str())
                .collect()
        })
    }
    fn texts(&self, id: Uuid) -> Vec<&str> {
        let q = self.queued.get(&id);
        q.map_or(vec![], |q| q.0.iter().map(|m| m.text.as_str()).collect())
    }
}

/// Kör testet `name` i en egen process med en falsk `claude`. `false` i den första.
fn in_child(name: &str) -> bool {
    if std::env::var_os("SC_TEST_APP_CHILD").is_some() {
        slint::platform::set_platform(Box::new(Hidden)).unwrap();
        return true;
    }
    use std::os::unix::fs::PermissionsExt;
    let dir = tempfile::tempdir().unwrap();
    let fake = dir.path().join("claude");
    std::fs::write(&fake, "#!/bin/sh\nexec cat > /dev/null\n").unwrap();
    std::fs::set_permissions(&fake, std::fs::Permissions::from_mode(0o700)).unwrap();
    let status = std::process::Command::new(std::env::current_exe().unwrap())
        .args([
            "--exact",
            &format!("app::phone_tests::{name}"),
            "--nocapture",
        ])
        .env("SC_TEST_APP_CHILD", "1")
        .env("SIMPLECODING_CLAUDE_PATH", fake)
        .env("SIMPLECODING_NO_SHELL_PATH", "1")
        .env("SIMPLECODING_CONFIG", dir.path().join("config.toml"))
        .env("SIMPLECODING_DATA_DIR", dir.path().join("data"))
        .env("HOME", dir.path())
        .status()
        .unwrap();
    assert!(status.success());
    false
}

#[test]
fn vm_queue_outbox_and_deletes() {
    use crate::remote::{self, outbox};
    use sc_core::protocol::{ClientMsg, ServerMsg, SessionInfo};
    if !in_child("vm_queue_outbox_and_deletes") {
        return;
    }
    let store = Store::in_memory().unwrap();
    let vm = Target::Remote { name: "vm".into() };
    let project = Project::new("/srv/repo", vm.clone());
    store.upsert_project(&project).unwrap();
    let chat = |title: &str| {
        let mut s = Session::new(&project, Provider::Claude);
        s.title = title.into();
        store.upsert_session(&s).unwrap();
        s.id
    };
    let (id, old) = (chat("a"), chat("old"));
    let local_project = Project::new("/tmp", Target::Local);
    store.upsert_project(&local_project).unwrap();
    let local = Session::new(&local_project, Provider::Claude);
    store.upsert_session(&local).unwrap();
    // Raderad av en tidigare version, som inte sade något till VM:en.
    store.delete_session(old).unwrap();
    // Utan token går det inte att ansluta, som när VM:en inte nås.
    let config = Config {
        targets: sc_core::config::targets_from_text("vm -").unwrap(),
        ..Default::default()
    };
    let mut app = App::new(MainWindow::new().unwrap(), store, config);
    let added = |rx: &std::sync::mpsc::Receiver<ClientMsg>| {
        rx.try_iter()
            .filter_map(|m| match m {
                ClientMsg::QueueAdd { id, text, .. } => Some((id.unwrap(), text)),
                _ => None,
            })
            .collect::<Vec<_>>()
    };
    let snapshot = |app: &mut App, items: &[(Uuid, bool)], received: &[Uuid]| {
        let mut q = sc_core::queue::Queue::default();
        for &(key, sent) in items {
            q.add_with_id(key, "x".into(), Source::User);
            q.0.last_mut().unwrap().sent = sent;
        }
        let msg = ServerMsg::Queue {
            session_id: id,
            items: q.0,
            received: Some(received.to_vec()),
        };
        remote::handle_for_test(app, "vm", msg);
    };

    app.enqueue(id, "later".into(), Source::User);
    assert_eq!(app.texts(id), ["later"]);
    assert_eq!(outbox::load(&app.store, id).0.len(), 1);
    // Appen startas om.
    app.queued.clear();
    app.load_queues();
    assert_eq!(app.texts(id), ["later"]);

    // Ansluten igen: skickas först när VM:ens kö visar att det inte redan kom fram.
    let rx = remote::connect_for_test(&mut app, "vm");
    assert!(added(&rx).is_empty());
    snapshot(&mut app, &[], &[]);
    let sent = added(&rx);
    assert_eq!(sent.len(), 1);
    assert_eq!(sent[0].1, "later");
    let key = sent[0].0;
    snapshot(&mut app, &[], &[key]);
    assert!(app.texts(id).is_empty() && outbox::load(&app.store, id).is_empty());

    app.enqueue(id, "now".into(), Source::User);
    let key = added(&rx)[0].0;
    snapshot(&mut app, &[(key, true)], &[key]);
    assert!(outbox::load(&app.store, id).is_empty());
    app.queue_action(id, key, false);
    assert!(
        !rx.try_iter()
            .any(|m| matches!(m, ClientMsg::QueueRemove { .. }))
    );
    assert_eq!(app.texts(id).len(), 1);

    let info = |session_id| SessionInfo {
        created_by: None,
        continue_on_reset: None,
        wakeup_at: None,
        account: None,
        needs_approval: false,
        session_id,
        workdir: "/srv/repo".into(),
        provider: Provider::Claude,
        model: None,
        title: "t".into(),
        updated_at: 0,
        running: false,
        last_seq: 0,
        conversation_id: None,
        yolo: false,
        mode: RunMode::Manual,
        archived: false,
        archived_at: None,
        helper_total: 0,
        helper_running: 0,
        helper_active: 0,
        effort: None,
        workflow: None,
        used_model: None,
        used_effort: None,
    };
    let deletes = |rx: &std::sync::mpsc::Receiver<ClientMsg>| {
        rx.try_iter()
            .filter_map(|m| match m {
                ClientMsg::DeleteSession {
                    session_id,
                    keep_history,
                } => Some((session_id, keep_history)),
                _ => None,
            })
            .collect::<Vec<_>>()
    };
    // Raderad av en äldre version: bara gömd, historiken är kvar.
    for expected in [vec![(old, true)], vec![]] {
        let msg = ServerMsg::Sessions {
            can_create_chat: false,
            sessions: vec![info(old)],
            deleted: vec![],
        };
        remote::handle_for_test(&mut app, "vm", msg);
        assert_eq!(deletes(&rx), expected);
    }
    let unknown = || ServerMsg::Error {
        message: "invalid message: unknown variant `delete_session`, expected `archive`".into(),
    };
    remote::handle_for_test(&mut app, "vm", unknown());
    assert!(
        app.window
            .get_status_text()
            .contains("Update the agent service")
    );
    app.status("");
    remote::handle_for_test(&mut app, "vm", unknown());
    assert_eq!(app.window.get_status_text(), "");

    // Stängd app: körningen på VM:en och dess kö får vara kvar.
    app.select_chat(id);
    app.send("work");
    assert!(app.runs.contains_key(&id));
    rx.try_iter().count();
    app.stop_all();
    assert!(!rx.try_iter().any(|m| matches!(m, ClientMsg::Cancel { .. })));

    // Borttagen på telefonen: VM:en säger till, och chatten försvinner här.
    let msg = ServerMsg::Sessions {
        can_create_chat: false,
        sessions: vec![],
        deleted: vec![id],
    };
    remote::handle_for_test(&mut app, "vm", msg);
    assert!(app.session(id).is_none() && app.store.session_deleted(id).unwrap());
    assert!(!app.runs.contains_key(&id) && deletes(&rx).is_empty());

    // En ny anslutning kan radera igen, och `delete_chat` säger till direkt.
    app.remote.forget("vm");
    let rx = remote::connect_for_test(&mut app, "vm");
    let other = Session::new(&project, Provider::Claude);
    let other_id = other.id;
    app.insert_chat(other).unwrap();
    app.delete_chat(other_id);
    assert_eq!(deletes(&rx), [(other_id, false)]);

    // Raderad utan anslutning: historiken tas bort när det går, även om en annan dator
    // hann gömma chatten först.
    app.remote.forget("vm");
    let offline = [(); 2].map(|_| {
        let s = Session::new(&project, Provider::Claude);
        let id = s.id;
        app.insert_chat(s).unwrap();
        app.delete_chat(id);
        id
    });
    let rx = remote::connect_for_test(&mut app, "vm");
    for expected in [vec![(offline[0], false), (offline[1], false)], vec![]] {
        let msg = ServerMsg::Sessions {
            can_create_chat: false,
            sessions: vec![info(offline[0])],
            deleted: vec![offline[1]],
        };
        remote::handle_for_test(&mut app, "vm", msg);
        assert_eq!(deletes(&rx), expected);
    }

    // Telefonen raderar en chat på datorn.
    let msg = ServerMsg::ComputerDelete {
        request_id: Uuid::new_v4(),
        session_id: local.id,
    };
    assert!(app.session(local.id).is_some());
    remote::handle_for_test(&mut app, "vm", msg);
    assert!(app.session(local.id).is_none());
}

#[test]
fn vm_settings_and_old_daemons() {
    use crate::remote::{self, outbox};
    use sc_core::protocol::{ClientMsg, ServerMsg};
    if !in_child("vm_settings_and_old_daemons") {
        return;
    }
    let store = Store::in_memory().unwrap();
    let project = Project::new("/srv/repo", Target::Remote { name: "vm".into() });
    store.upsert_project(&project).unwrap();
    let chat = || {
        let mut s = Session::new(&project, Provider::Claude);
        s.yolo = true;
        store.upsert_session(&s).unwrap();
        s.id
    };
    let (id, plan) = (chat(), chat());
    let config = Config {
        targets: sc_core::config::targets_from_text("vm -").unwrap(),
        ..Default::default()
    };
    let mut app = App::new(MainWindow::new().unwrap(), store, config);
    let rx = remote::connect_for_test(&mut app, "vm");
    let sent = |rx: &std::sync::mpsc::Receiver<ClientMsg>| rx.try_iter().collect::<Vec<_>>();
    let added = |msgs: &[ClientMsg]| {
        msgs.iter()
            .filter(|m| matches!(m, ClientMsg::QueueAdd { .. }))
            .count()
    };
    let snapshot = |app: &mut App, session_id, received| {
        let msg = ServerMsg::Queue {
            session_id,
            items: vec![],
            received,
        };
        remote::handle_for_test(app, "vm", msg);
    };
    let error = |app: &mut App, variant: &str| {
        let message = format!("invalid message: unknown variant `{variant}`, expected `archive`");
        remote::handle_for_test(app, "vm", ServerMsg::Error { message });
    };

    // Full access stängs av under en körning: VM:en får veta det direkt, och det nya
    // meddelandet väntar på svaret.
    app.select_chat(id);
    app.send("work");
    assert!(app.runs.contains_key(&id));
    snapshot(&mut app, id, Some(vec![]));
    sent(&rx);
    app.yolo_toggled(false);
    assert!(matches!(
        &sent(&rx)[..],
        [ClientMsg::SetSettings { session_id, settings }]
            if *session_id == id && settings.yolo == Some(false) && settings.workflow.is_none()
    ));
    app.send("next");
    assert_eq!(added(&sent(&rx)), 0);
    let saved = ServerMsg::SettingsSaved { session_id: id };
    remote::handle_for_test(&mut app, "vm", saved);
    snapshot(&mut app, id, Some(vec![]));
    assert_eq!(added(&sent(&rx)), 1);

    // Modell och nivå likaså.
    app.model_edited("opus");
    app.pick_effort(1);
    let msgs = sent(&rx);
    assert!(matches!(
        &msgs[..],
        [ClientMsg::SetSettings { .. }, ClientMsg::SetSettings { settings, .. }]
            if settings.model.as_deref() == Some("opus") && settings.effort.is_some()
    ));
    // En äldre daemon: meddelandet köas inte, och bytet skickas igen efter en återanslutning.
    error(&mut app, "set_settings");
    assert_eq!(app.window.get_status_text(), remote::NO_SETTINGS);
    app.send("never");
    assert_eq!(added(&sent(&rx)), 0);
    assert!(
        !outbox::load(&app.store, id)
            .0
            .iter()
            .any(|m| m.text == "never")
    );
    app.remote.forget("vm");
    let rx = remote::connect_for_test(&mut app, "vm");
    assert!(
        sent(&rx)
            .iter()
            .any(|m| matches!(m, ClientMsg::SetSettings { .. }))
    );

    // Plan-läge: före VM:ens första kö köas inget, och en kö utan `received` säger att
    // daemonen är för gammal.
    app.set_mode(plan, RunMode::Plan);
    app.enqueue(plan, "first".into(), Source::User);
    assert_eq!(added(&sent(&rx)), 0);
    snapshot(&mut app, plan, None);
    assert_eq!(added(&sent(&rx)), 0);
    assert!(remote::lacks_plan(&app, "vm"));
    app.enqueue(plan, "second".into(), Source::User);
    assert_eq!(added(&sent(&rx)), 0);
    assert!(
        !outbox::load(&app.store, plan)
            .0
            .iter()
            .any(|m| m.text == "second")
    );

    // En körande hjälpagent på en äldre daemon får ingen körning som aldrig slutar.
    let mut task = sc_core::Task {
        id: Uuid::new_v4(),
        session_id: id,
        provider: Provider::Claude,
        model: None,
        prompt: "help".into(),
        status: RunStatus::Running,
        result: String::new(),
        log: String::new(),
        created_at: 0,
        updated_at: 0,
        workdir: "/srv/repo".into(),
        worktree: None,
    };
    app.store.upsert_task(&task).unwrap();
    app.select_task(task.id);
    assert!(app.has_run(task.id));
    snapshot(&mut app, task.id, None);
    assert!(!app.has_run(task.id));
    assert!(app.read_only_helpers.contains(&task.id));
    assert_eq!(app.session(task.id).unwrap().status, RunStatus::Running);
    task.status = RunStatus::Done;
    task.updated_at = 1;
    remote::handle_for_test(&mut app, "vm", ServerMsg::Task { task: task.clone() });
    assert_eq!(app.session(task.id).unwrap().status, RunStatus::Done);

    // En daemon utan aktivitetsrapporter: tyst, och sedan skickas inga fler.
    app.status("");
    assert!(remote::reports_activity(&app, "vm"));
    error(&mut app, "desktop_activity");
    assert!(!remote::reports_activity(&app, "vm"));
    assert_eq!(app.window.get_status_text(), "");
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
    assert!(app.handed_over(id).is_empty());
    app.enqueue(id, "queued by me".into(), Source::User);
    assert_eq!(app.handed_over(id), ["queued by me"]);
    app.queued.clear();
    app.send_from_phone(id, "phone".into());
    app.enqueue_from(id, "note".into(), Source::Side, true);
    let keys: Vec<_> = app.queued[&id].0.iter().map(|m| m.id).collect();
    for key in &keys {
        app.send_now_from_phone(id, *key);
    }
    assert!(app.handed_over(id).is_empty());
    app.config.allow_phone_approvals = true;
    app.send_now_from_phone(id, keys[0]);
    assert_eq!(app.handed_over(id), ["phone", "note"]);
    // Överlämnat går inte att ta bort, och står kvar tills turen har läst det.
    app.queue_action(id, keys[0], false);
    assert_eq!(app.texts(id), ["phone", "note"]);
    app.on_output(id, RunOutput::Delivered(keys[0]));
    assert_eq!(app.texts(id), ["note"]);
    let last = app.transcript(id).items.last().unwrap().msg.clone();
    assert_eq!(
        (last.title.as_str(), last.body.as_str()),
        (sc_core::queue::DURING_WORK, "phone")
    );
    // Slutar turen utan att ha läst det går det med en senare.
    app.on_output(id, RunOutput::Exit(RunStatus::Cancelled));
    assert_eq!(app.texts(id), ["note"]);
    assert!(app.handed_over(id).is_empty());
    app.queued.clear();

    // En tur från telefonen får inte chattens godkända verktyg utan lov.
    for allowed in [true, false] {
        app.config.allow_phone_approvals = allowed;
        app.send_from_phone(id, "phone".into());
        assert_eq!(app.handle(id).has_allowed(), allowed);
        if !allowed {
            // Då går det bra att lägga in mer i turen.
            app.enqueue_from(id, "more".into(), Source::User, true);
            assert_eq!(app.handed_over(id), ["more"]);
        }
        app.end_run(id);
        app.queued.clear();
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

#[test]
fn vm_workflow_sync() {
    use crate::remote;
    use sc_core::protocol::{ClientMsg, ServerMsg, WorkflowOp, WorkflowSummary};
    use sc_core::workflows::{self as wf, Scope};
    use std::path::Path;
    if !in_child("vm_workflow_sync") {
        return;
    }
    let root = tempfile::tempdir().unwrap();
    let (here, there) = (root.path().join("pc"), root.path().join("vm"));
    wf::ensure_defaults(&here);
    wf::ensure_defaults(&there);
    let put = |dir: &Path, id: &str, text: &str| {
        wf::save(dir, id, text, Scope::Global).unwrap();
    };
    let get = |dir: &Path, id: &str| wf::read(dir, id).ok();
    let config = Config {
        targets: sc_core::config::targets_from_text("vm -").unwrap(),
        ..Default::default()
    };
    let mut app = App::new(
        MainWindow::new().unwrap(),
        Store::in_memory().unwrap(),
        config,
    );
    app.wf.global_dir_override = Some(here.clone());

    // Svarar som daemonen och ger antalet skrivningar. `broken` går inte att läsa.
    let serve = |app: &mut App, rx: &std::sync::mpsc::Receiver<ClientMsg>, broken: &str| {
        let list = || ServerMsg::Workflows {
            computer_id: None,
            workflows: wf::list_dir(&there, Scope::Global)
                .into_iter()
                .map(|w| WorkflowSummary {
                    id: w.id,
                    name: w.name,
                    builtin: false,
                })
                .collect(),
        };
        let mut writes = 0;
        while let Ok(msg) = rx.try_recv() {
            let reply = match msg {
                ClientMsg::AllowedTools { session_id, .. } => ServerMsg::AllowedTools {
                    session_id,
                    tools: vec![],
                },
                ClientMsg::Workflow { op } => match op {
                    WorkflowOp::List => list(),
                    WorkflowOp::Read { id } if id == broken => ServerMsg::Error {
                        message: "Could not read workflow".into(),
                    },
                    WorkflowOp::Read { id } => ServerMsg::WorkflowText {
                        computer_id: None,
                        content: wf::read(&there, &id).unwrap(),
                        id,
                    },
                    WorkflowOp::Save { id, content, .. } => {
                        writes += 1;
                        put(&there, &id.unwrap(), &content);
                        list()
                    }
                    WorkflowOp::Delete { id } => {
                        writes += 1;
                        wf::delete(&there, &id).unwrap();
                        list()
                    }
                },
                _ => continue,
            };
            remote::handle_for_test(app, "vm", reply);
        }
        writes
    };

    // Anslutningen skickar det som bara finns här och hämtar det som bara finns där.
    put(&here, "mine", "# Mine\npc");
    put(&there, "theirs", "# Theirs\r\nvm");
    put(&there, "solo", "# Solo\nchanged on the VM");
    let rx = remote::connect_for_test(&mut app, "vm");
    assert_eq!(serve(&mut app, &rx, ""), 1);
    assert_eq!(get(&there, "mine").unwrap(), "# Mine\npc");
    assert_eq!(get(&here, "theirs").unwrap(), "# Theirs\r\nvm");
    assert_eq!(get(&here, "solo").unwrap(), "# Solo\nchanged on the VM");

    // I synk: inga fler skrivningar.
    remote::workflow_sync::sync_all(&mut app);
    assert_eq!(serve(&mut app, &rx, ""), 0);

    // Ett fel mitt i varvet raderar ingenting.
    wf::delete(&there, "mine").unwrap();
    wf::delete(&here, "theirs").unwrap();
    remote::workflow_sync::sync_all(&mut app);
    assert_eq!(serve(&mut app, &rx, "solo"), 0);
    assert!(get(&here, "mine").is_some() && get(&there, "theirs").is_some());
    assert!(app.window.get_status_text().contains("Could not read"));

    // Nästa varv för över raderingarna.
    remote::workflow_sync::sync_all(&mut app);
    assert_eq!(serve(&mut app, &rx, ""), 1);
    assert!(get(&here, "mine").is_none() && get(&there, "theirs").is_none());

    // Ändrad på båda sidor: båda texterna finns kvar på båda.
    put(&here, "solo", "# Solo\nfrom pc");
    put(&there, "solo", "# Solo\nfrom vm");
    remote::workflow_sync::sync_all(&mut app);
    assert_eq!(serve(&mut app, &rx, ""), 2);
    for dir in [&here, &there] {
        assert_eq!(get(dir, "solo").unwrap(), "# Solo\nfrom pc");
        assert_eq!(get(dir, "solo-vm").unwrap(), "# Solo (vm)\nfrom vm");
    }

    // En hämtad ändring skriver inte över texten som redigeras, och försvinner inte när
    // den sparas.
    app.open_workflows();
    app.wf_select("solo", "global");
    serve(&mut app, &rx, "");
    app.wf_start_edit();
    app.wf_draft_edited("# Solo\ntyped");
    put(&there, "solo", "# Solo\nnewer on the VM");
    remote::workflow_sync::sync_all(&mut app);
    serve(&mut app, &rx, "");
    assert_eq!(app.wf.draft, "# Solo\ntyped");
    assert!(app.wf_save());
    serve(&mut app, &rx, "");
    assert_eq!(get(&there, "solo").unwrap(), "# Solo\ntyped");
    assert_eq!(
        get(&there, "solo-vm-2").unwrap(),
        "# Solo (vm)\nnewer on the VM"
    );

    // En mapp som skapats på nytt raderar ingenting på VM:en.
    std::fs::remove_dir_all(&here).unwrap();
    remote::workflow_sync::sync_all(&mut app);
    assert_eq!(serve(&mut app, &rx, ""), 0);
    assert!(get(&here, "solo-vm").is_some() && get(&there, "solo-vm").is_some());

    // En daemon utan workflows får inga fler frågor.
    app.status("");
    remote::handle_for_test(
        &mut app,
        "vm",
        ServerMsg::Error {
            message: "invalid message: unknown variant `workflow`".into(),
        },
    );
    remote::workflow_sync::sync_all(&mut app);
    assert!(rx.try_recv().is_err());
    assert_eq!(app.window.get_status_text(), "");
}

/// Another chat's message in a running turn: its waiter follows it once read, and it never
/// enters a turn in a chat with Full access.
#[test]
fn chat_messages_in_a_running_turn_follow_full_access() {
    if !in_child("chat_messages_in_a_running_turn_follow_full_access") {
        return;
    }
    let store = Store::in_memory().unwrap();
    let project = Project::new("/tmp", Target::Local);
    store.upsert_project(&project).unwrap();
    let session = Session::new(&project, Provider::Claude);
    store.upsert_session(&session).unwrap();
    let id = session.id;
    let mut app = App::new(MainWindow::new().unwrap(), store, Default::default());
    app.start_turn(id, "go", "go");
    let limited = |app: &mut App, text: &str| {
        let q = app.queued.entry(id).or_default();
        let key = q.add(text.into(), Source::User);
        q.mark_no_full_access(key);
        let (tx, rx) = std::sync::mpsc::channel();
        app.chat_waiters
            .entry(id)
            .or_default()
            .push(crate::chat_link::ChatWaiter {
                id: Uuid::new_v4(),
                pending_queue_id: Some(key),
                before_msg_count: 0,
                open_assistant_offset: None,
                tx,
            });
        (key, rx)
    };

    let (key, _read) = limited(&mut app, "read");
    app.hand_over(id);
    assert_eq!(app.handed_over(id), ["read"]);
    app.delivered(id, key);
    assert!(app.chat_waiters[&id][0].pending_queue_id.is_none());

    app.update_session(id, |s| s.yolo = true);
    let (_, denied) = limited(&mut app, "denied");
    app.hand_over(id);
    assert!(app.texts(id).is_empty());
    assert_eq!(
        denied.try_recv(),
        Ok(crate::chat_link::WaitEvent::AccessDenied)
    );
    app.end_run(id);
}
