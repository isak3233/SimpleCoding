//! Tester för lokala väckningar, telefonbegränsningar och kvotsäkerhetsnät i appen.
//! Körs i en egen process med falsk `claude` — riktiga CLI:er körs aldrig.
use super::*;
use sc_core::LimitWindow;
use sc_core::protocol::{ClientMsg, ServerMsg};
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

fn in_child(name: &str) -> bool {
    if std::env::var_os("SC_TEST_WAKEUP_CHILD").is_some() {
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
            &format!("app::wakeup_tests::{name}"),
            "--nocapture",
        ])
        .env("SC_TEST_WAKEUP_CHILD", "1")
        .env("SIMPLECODING_CLAUDE_PATH", &fake)
        .env("SIMPLECODING_CODEX_PATH", &fake)
        .env("SIMPLECODING_AGY_PATH", &fake)
        .env("SIMPLECODING_NO_SHELL_PATH", "1")
        .env("SIMPLECODING_CONFIG", dir.path().join("config.toml"))
        .env("SIMPLECODING_DATA_DIR", dir.path().join("data"))
        .env("HOME", dir.path())
        .status()
        .unwrap();
    assert!(status.success());
    false
}

fn handle(app: &App, id: Uuid) -> &RunHandle {
    match &app.runs[&id].ctl {
        RunCtl::Local(h) => h,
        RunCtl::Remote(_) => panic!("remote run"),
    }
}

fn end_run(app: &mut App, id: Uuid) {
    app.runs.remove(&id).unwrap().ctl.cancel();
    app.unsend(id);
}

fn handed_over(app: &App, id: Uuid) -> Vec<&str> {
    app.queued.get(&id).map_or(vec![], |q| {
        q.0.iter()
            .filter(|m| m.sent)
            .map(|m| m.text.as_str())
            .collect()
    })
}

#[test]
fn local_wakeup_fires_when_due_waits_when_busy_skips_vm_and_cancels() {
    if !in_child("local_wakeup_fires_when_due_waits_when_busy_skips_vm_and_cancels") {
        return;
    }
    let dir = tempfile::tempdir().unwrap();
    let store = Store::in_memory().unwrap();
    let local_proj = Project::new(dir.path().to_str().unwrap(), Target::Local);
    store.upsert_project(&local_proj).unwrap();
    let mut local = Session::new(&local_proj, Provider::Claude);
    local.mode = RunMode::Plan;
    let id = local.id;
    store.upsert_session(&local).unwrap();

    let vm_proj = Project::new("/srv/repo", Target::Remote { name: "vm".into() });
    store.upsert_project(&vm_proj).unwrap();
    let vm_chat = Session::new(&vm_proj, Provider::Claude);
    let vm_id = vm_chat.id;
    store.upsert_session(&vm_chat).unwrap();

    let config = Config {
        targets: sc_core::config::targets_from_text("vm -").unwrap(),
        ..Default::default()
    };
    let mut app = App::new(MainWindow::new().unwrap(), store, config);
    let rx = crate::remote::connect_for_test(&mut app, "vm");
    let now = sc_core::now();

    // Markera senaste turen som datorns egen så att inställningarna behålls.
    app.store.set_last_turn_from_phone(id, false).unwrap();

    // Uppdatera inställningarna innan väckningen förfaller.
    app.select_chat(id);
    app.set_mode(id, RunMode::Auto);
    app.model_edited("claude-sonnet-5");

    // Framtida väckning väntar.
    app.store
        .set_wakeup(id, now + 300, "resume later", "agent", now)
        .unwrap();
    app.poll_wakeups_at(now + 299);
    assert!(!app.runs.contains_key(&id));
    assert!(app.store.wakeup(id).unwrap().is_some());

    // VM-chattar väcks aldrig lokalt av appen.
    app.store
        .set_wakeup(vm_id, now - 10, "vm wake", "agent", now - 20)
        .unwrap();
    app.poll_wakeups_at(now + 300);
    assert!(!app.runs.contains_key(&vm_id));
    assert!(app.store.wakeup(vm_id).unwrap().is_some());

    // Förfallen lokal väckning startar med chattens aktuella inställningar och handover-text.
    assert!(app.runs.contains_key(&id));
    assert_eq!(app.runs[&id].mode, RunMode::Auto);
    assert!(app.runs[&id].auto_resume);
    assert!(app.store.wakeup(id).unwrap().is_none());
    assert!(
        app.transcript(id)
            .items
            .iter()
            .any(|i| i.msg.role == Role::User
                && i.msg.sender == Some(sc_core::Sender::App)
                && i.msg.body.contains("[Automatic resume]")
                && i.msg.body.contains("resume later"))
    );

    // Upptagen chat väntar tills den är ledig, sedan körs väckningen.
    app.store
        .set_wakeup(id, now, "while busy", "agent", now - 5)
        .unwrap();
    app.poll_wakeups_at(now + 400);
    assert!(app.store.wakeup(id).unwrap().is_some());
    end_run(&mut app, id);
    app.poll_wakeups_at(now + 400);
    assert!(app.runs.contains_key(&id));
    assert!(app.store.wakeup(id).unwrap().is_none());
    end_run(&mut app, id);

    // Användarmeddelande avbokar väckningen.
    app.store
        .set_wakeup(id, now + 600, "cancel by send", "agent", now)
        .unwrap();
    app.send("hej");
    assert!(app.store.wakeup(id).unwrap().is_none());
    end_run(&mut app, id);

    // Stopp avbokar väckningen.
    app.store
        .set_wakeup(id, now + 600, "cancel by stop", "agent", now)
        .unwrap();
    app.stop_chat(id);
    assert!(app.store.wakeup(id).unwrap().is_none());

    // /clear avbokar lokal väckning och skickar Cancel till VM:en.
    app.store
        .set_wakeup(id, now + 600, "cancel by clear", "agent", now)
        .unwrap();
    app.clear(id, None);
    assert!(app.store.wakeup(id).unwrap().is_none());

    rx.try_iter().count();
    app.clear(vm_id, None);
    assert!(rx.try_iter().any(|m| matches!(
        m,
        ClientMsg::Cancel {
            session_id,
            wakeup_only: true,
        } if session_id == vm_id
    )));

    // Byte av ledare avbokar lokal väckning och skickar Cancel (wakeup_only) till VM:en.
    app.select_chat(id);
    app.store
        .set_wakeup(id, now + 600, "cancel by leader", "agent", now)
        .unwrap();
    app.leader_changed(Provider::Codex.index());
    assert!(app.store.wakeup(id).unwrap().is_none());

    app.select_chat(vm_id);
    rx.try_iter().count();
    app.leader_changed(Provider::Codex.index());
    assert!(rx.try_iter().any(|m| matches!(
        m,
        ClientMsg::Cancel {
            session_id,
            wakeup_only: true,
        } if session_id == vm_id
    )));
}

#[test]
fn wakeup_keeps_phone_restrictions_and_hands_over_queue() {
    if !in_child("wakeup_keeps_phone_restrictions_and_hands_over_queue") {
        return;
    }
    let dir = tempfile::tempdir().unwrap();
    let db_path = dir.path().join("app.db");
    let store = Store::open(&db_path).unwrap();
    let proj = Project::new(dir.path().to_str().unwrap(), Target::Local);
    store.upsert_project(&proj).unwrap();
    let mut chat = Session::new(&proj, Provider::Claude);
    chat.mode = RunMode::Auto;
    let id = chat.id;
    store.upsert_session(&chat).unwrap();
    store
        .set_meta(&format!("allowed-tools:{id}"), r#"["Bash"]"#)
        .unwrap();

    let mut app = App::new(MainWindow::new().unwrap(), store, Default::default());
    let now = sc_core::now();

    // 1. Tur startad från telefonen med allow_phone_approvals = false -> nedgraderad.
    app.send_from_phone(id, "from phone".into());
    assert_eq!(app.runs[&id].mode, RunMode::Manual);
    assert!(!handle(&app, id).has_allowed());
    assert_eq!(app.store.last_turn_from_phone(id), Some(true));
    end_run(&mut app, id);

    // Väckning från telefonturen behåller begränsningen (Auto -> Manual, inga Always allow).
    app.store
        .set_wakeup(id, now - 10, "phone wakeup 1", "agent", now - 20)
        .unwrap();
    app.poll_wakeups_at(now);
    assert_eq!(app.runs[&id].mode, RunMode::Manual);
    assert!(!handle(&app, id).has_allowed());
    end_run(&mut app, id);

    // 2. Kedjad automatisk återupptagning (t.ex. säkerhetsnätet efter väckning #1) behåller den.
    app.store
        .set_wakeup(id, now - 10, "phone wakeup 2", "quota", now - 20)
        .unwrap();
    app.poll_wakeups_at(now);
    assert_eq!(app.runs[&id].mode, RunMode::Manual);
    assert!(!handle(&app, id).has_allowed());
    end_run(&mut app, id);

    // 3. Överlever omstart av appen.
    app.store
        .set_wakeup(id, now - 10, "after restart", "agent", now - 20)
        .unwrap();
    drop(app);
    let store2 = Store::open(&db_path).unwrap();
    let mut app = App::new(MainWindow::new().unwrap(), store2, Default::default());
    app.poll_wakeups_at(now);
    assert_eq!(app.runs[&id].mode, RunMode::Manual);
    assert!(!handle(&app, id).has_allowed());
    end_run(&mut app, id);

    // 4. Okänd flagga väljer den striktare behandlingen (även Full access nedgraderas).
    let mut unknown = Session::new(&proj, Provider::Claude);
    unknown.mode = RunMode::Auto;
    unknown.yolo = true;
    let uid = unknown.id;
    app.insert_chat(unknown).unwrap();
    app.store
        .set_meta(&format!("allowed-tools:{uid}"), r#"["Bash"]"#)
        .unwrap();
    assert_eq!(app.store.last_turn_from_phone(uid), None);
    app.store
        .set_wakeup(uid, now - 10, "unknown origin", "agent", now - 20)
        .unwrap();
    app.poll_wakeups_at(now);
    assert_eq!(app.runs[&uid].mode, RunMode::Manual);
    assert!(!app.runs[&uid].yolo);
    assert!(!handle(&app, uid).has_allowed());
    end_run(&mut app, uid);

    // 5. Datoranvändarens egen tur får behålla Auto och Always allow, och överlämnar kön efter resume.
    app.select_chat(id);
    app.send("from desktop");
    assert_eq!(app.runs[&id].mode, RunMode::Auto);
    assert!(handle(&app, id).has_allowed());
    assert_eq!(app.store.last_turn_from_phone(id), Some(false));
    // Köa ett meddelande, avsluta i kvotfel så att meddelandet ligger kvar i kön.
    app.enqueue(id, "queued before quota".into(), Source::User);
    app.on_output(
        id,
        RunOutput::Event(AgentEvent::Error {
            quota: true,
            message: "quota hit".into(),
        }),
    );
    app.on_output(id, RunOutput::Exit(RunStatus::Cancelled));
    assert!(handed_over(&app, id).is_empty());

    // När väckningen startar skickas återupptagningsprompten först och det köade lämnas över.
    app.store
        .set_wakeup(id, now - 10, "desktop wakeup", "quota", now - 20)
        .unwrap();
    app.poll_wakeups_at(now);
    assert_eq!(app.runs[&id].mode, RunMode::Auto);
    assert!(handle(&app, id).has_allowed());
    assert_eq!(handed_over(&app, id), ["queued before quota"]);
    assert!(
        app.transcript(id)
            .items
            .last()
            .is_some_and(|i| i.msg.role == Role::User && i.msg.body.contains("[Automatic resume]"))
    );
    end_run(&mut app, id);
}

#[test]
fn local_quota_exit_schedules_skips_on_cancel_and_post_done_vm_text_stays_idle() {
    if !in_child("local_quota_exit_schedules_skips_on_cancel_and_post_done_vm_text_stays_idle") {
        return;
    }
    let dir = tempfile::tempdir().unwrap();
    let store = Store::in_memory().unwrap();
    let local_proj = Project::new(dir.path().to_str().unwrap(), Target::Local);
    store.upsert_project(&local_proj).unwrap();
    let mut local = Session::new(&local_proj, Provider::Claude);
    local.continue_on_reset = true;
    let id = local.id;
    store.upsert_session(&local).unwrap();

    let vm_proj = Project::new("/srv/repo", Target::Remote { name: "vm".into() });
    store.upsert_project(&vm_proj).unwrap();
    let vm_chat = Session::new(&vm_proj, Provider::Claude);
    let vm_id = vm_chat.id;
    store.upsert_session(&vm_chat).unwrap();

    let config = Config {
        targets: sc_core::config::targets_from_text("vm -").unwrap(),
        ..Default::default()
    };
    let mut app = App::new(MainWindow::new().unwrap(), store, config);
    // Använd aldrig riktiga CLI:er om kvotavläsning triggas.
    app.quota_probe = Some(std::sync::Arc::new(|_| None));
    let _rx = crate::remote::connect_for_test(&mut app, "vm");

    // 1. Lokalt kvotavslut med känt återställningsfönster schemalägger väckning.
    let reset = sc_core::now() + 3600;
    app.select_chat(id);
    app.send("work");
    app.on_output(
        id,
        RunOutput::Event(AgentEvent::Limits {
            windows: vec![LimitWindow {
                name: "5 hours".into(),
                used_percent: 100.0,
                resets_at: Some(reset),
            }],
        }),
    );
    app.on_output(
        id,
        RunOutput::Event(AgentEvent::Error {
            quota: true,
            message: "RESOURCE_EXHAUSTED".into(),
        }),
    );
    app.on_output(id, RunOutput::Exit(RunStatus::Error));
    let w = app.store.wakeup(id).unwrap().unwrap();
    assert_eq!(w.source, "quota");
    assert_eq!(w.wake_at, reset + 60);
    assert!(
        app.transcript(id)
            .items
            .iter()
            .any(|i| i.msg.body.contains("Will continue automatically at "))
    );

    // 2. Stopp efter kvotfel men före avslut hoppar över säkerhetsnätet (även om status är Error).
    app.send("work 2");
    app.on_output(
        id,
        RunOutput::Event(AgentEvent::Limits {
            windows: vec![LimitWindow {
                name: "5 hours".into(),
                used_percent: 100.0,
                resets_at: Some(reset),
            }],
        }),
    );
    app.on_output(
        id,
        RunOutput::Event(AgentEvent::Error {
            quota: true,
            message: "RESOURCE_EXHAUSTED".into(),
        }),
    );
    app.stop_chat(id);
    app.on_output(id, RunOutput::Exit(RunStatus::Error));
    assert!(app.store.wakeup(id).unwrap().is_none());

    // 3. Redan förfallen agentväckning utan känd återställningstid ger Scheduled-notis.
    app.store.set_meta("limits:claude:local", "").unwrap();
    app.send("work 3");
    let due_at = sc_core::now() - 10;
    app.store
        .set_wakeup(id, due_at, "already due", "agent", due_at - 30)
        .unwrap();
    app.on_output(
        id,
        RunOutput::Event(AgentEvent::Error {
            quota: true,
            message: "RESOURCE_EXHAUSTED".into(),
        }),
    );
    app.on_output(id, RunOutput::Exit(RunStatus::Error));
    assert_eq!(app.store.wakeup(id).unwrap().unwrap().source, "agent");
    assert!(
        app.transcript(id)
            .items
            .last()
            .is_some_and(|i| i.msg.body == "Continuing automatically now.")
    );

    // 4. VM-chat som tar emot en fristående Text-händelse efter Done förblir ledig och sparar notisen.
    app.select_chat(vm_id);
    app.send("vm work");
    assert!(app.has_run(vm_id));
    crate::remote::handle_for_test(
        &mut app,
        "vm",
        ServerMsg::Event {
            at: 100,
            session_id: vm_id,
            seq: 1,
            event: AgentEvent::User {
                sender: None,
                during_work: false,
                text: "vm work".into(),
            },
        },
    );
    crate::remote::handle_for_test(
        &mut app,
        "vm",
        ServerMsg::Event {
            at: 101,
            session_id: vm_id,
            seq: 2,
            event: AgentEvent::Error {
                quota: true,
                message: "Quota exhausted.".into(),
            },
        },
    );
    crate::remote::handle_for_test(
        &mut app,
        "vm",
        ServerMsg::Done {
            at: 102,
            session_id: vm_id,
            seq: 3,
            status: RunStatus::Error,
        },
    );
    assert!(!app.has_run(vm_id));
    assert_eq!(app.session(vm_id).unwrap().status, RunStatus::Error);
    assert_eq!(crate::remote::stored_seq(&app.store, vm_id).unwrap(), 3);

    crate::remote::handle_for_test(
        &mut app,
        "vm",
        ServerMsg::Event {
            at: 105,
            session_id: vm_id,
            seq: 4,
            event: AgentEvent::Text {
                text: "Will continue automatically at 2026-12-25 22:00 +01:00 (in 1h 0m).".into(),
            },
        },
    );
    assert!(
        !app.has_run(vm_id),
        "post-Done Text must not make VM chat look busy"
    );
    assert_eq!(app.session(vm_id).unwrap().status, RunStatus::Error);
    assert_eq!(crate::remote::stored_seq(&app.store, vm_id).unwrap(), 4);
    assert!(
        app.store
            .messages(vm_id)
            .unwrap()
            .iter()
            .any(|m| m.body.contains("Will continue automatically at "))
    );
}

#[test]
fn continue_toggle_is_off_by_default_and_follows_a_stopped_chat() {
    if !in_child("continue_toggle_is_off_by_default_and_follows_a_stopped_chat") {
        return;
    }
    let dir = tempfile::tempdir().unwrap();
    let db_path = dir.path().join("app.db");
    let store = Store::open(&db_path).unwrap();
    let proj = Project::new(dir.path().to_str().unwrap(), Target::Local);
    store.upsert_project(&proj).unwrap();
    let chat = Session::new(&proj, Provider::Claude);
    let id = chat.id;
    store.upsert_session(&chat).unwrap();
    let mut app = App::new(MainWindow::new().unwrap(), store, Default::default());
    app.select_chat(id);
    assert!(!app.session(id).unwrap().continue_on_reset);
    assert!(!app.window.get_continue_on_reset());

    let reset = sc_core::now() + 3600;
    app.store
        .set_quota_stop(
            id,
            &sc_store::QuotaStop {
                provider: Provider::Claude,
                model: None,
                reset_at: Some(reset),
            },
        )
        .unwrap();
    app.set_continue_on_reset(id, true);
    let w = app.store.wakeup(id).unwrap().unwrap();
    assert_eq!((w.wake_at, w.source.as_str()), (reset + 60, "quota"));
    assert!(app.window.get_continue_on_reset());
    assert!(app.window.get_continue_note().starts_with("Continues at "));
    assert!(app.store.continue_default());

    app.set_continue_on_reset(id, false);
    assert!(app.store.wakeup(id).unwrap().is_none());
    assert_eq!(app.window.get_continue_note(), "");

    // En väckning som agenten själv lagt rörs inte.
    app.store
        .set_wakeup(id, reset + 600, "handover", "agent", sc_core::now())
        .unwrap();
    app.set_continue_on_reset(id, true);
    app.set_continue_on_reset(id, false);
    assert_eq!(app.store.wakeup(id).unwrap().unwrap().source, "agent");

    // Valet och väckningen finns kvar efter omstart, och en förfallen väckning körs då.
    app.store.cancel_wakeup(id).unwrap();
    app.set_continue_on_reset(id, true);
    drop(app);
    let store = Store::open(&db_path).unwrap();
    let mut app = App::new(MainWindow::new().unwrap(), store, Default::default());
    assert!(app.session(id).unwrap().continue_on_reset);
    app.poll_wakeups_at(reset + 60);
    assert!(app.has_run(id));
    end_run(&mut app, id);
}
