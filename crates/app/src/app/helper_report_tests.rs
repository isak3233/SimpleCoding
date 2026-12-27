//! Tester för hjälparrapporter, vänteläge, stopp, bakgrundsläge, omstart och väckningar.
//! Körs i en egen process med falsk `claude` — riktiga CLI:er och fönster startas aldrig.

use super::*;
use sc_core::protocol::{ClientMsg, ServerMsg, SessionInfo};
use sc_core::queue::Source;
use sc_core::wakeup::{MAX_START_ATTEMPTS, retry_backoff_secs};
use sc_core::{Task, helper_report};
use sc_store::{PendingQuotaSafety, QuotaStop, TaskRequest};
use slint::platform::software_renderer::{MinimalSoftwareWindow, RepaintBufferType};
use std::time::Duration;

struct Hidden;
impl slint::platform::Platform for Hidden {
    fn create_window_adapter(
        &self,
    ) -> Result<Rc<dyn slint::platform::WindowAdapter>, slint::PlatformError> {
        Ok(MinimalSoftwareWindow::new(RepaintBufferType::NewBuffer))
    }
}

fn make_fake_cli(dir: &std::path::Path) -> std::path::PathBuf {
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        let fake = dir.join("claude");
        std::fs::write(&fake, "#!/bin/sh\nexec cat > /dev/null\n").unwrap();
        std::fs::set_permissions(&fake, std::fs::Permissions::from_mode(0o700)).unwrap();
        fake
    }
    #[cfg(windows)]
    {
        // En `.cmd` kan inte ta emot argument med radbrytningar. Det räcker att något startar:
        // turen lever kvar i `runs` tills testet avslutar den.
        let _ = dir;
        std::path::PathBuf::from(std::env::var_os("SystemRoot").unwrap())
            .join("System32")
            .join("hostname.exe")
    }
}

fn in_child(name: &str) -> bool {
    if std::env::var_os("SC_TEST_HELPER_REPORT_CHILD").is_some() {
        slint::platform::set_platform(Box::new(Hidden)).unwrap();
        return true;
    }
    let dir = tempfile::tempdir().unwrap();
    let fake = make_fake_cli(dir.path());
    let missing = dir.path().join("missing-cli");
    let status = std::process::Command::new(std::env::current_exe().unwrap())
        .args([
            "--exact",
            &format!("app::helper_report_tests::{name}"),
            "--nocapture",
        ])
        .env("SC_TEST_HELPER_REPORT_CHILD", "1")
        .env("SIMPLECODING_CLAUDE_PATH", &fake)
        .env("SIMPLECODING_CODEX_PATH", &missing)
        .env("SIMPLECODING_AGY_PATH", &missing)
        .env("SIMPLECODING_NO_SHELL_PATH", "1")
        .env("SIMPLECODING_CONFIG", dir.path().join("config.toml"))
        .env("SIMPLECODING_DATA_DIR", dir.path().join("data"))
        .env("HOME", dir.path())
        .status()
        .unwrap();
    assert!(status.success());
    false
}

fn end_run(app: &mut App, id: Uuid) {
    if let Some(run) = app.runs.remove(&id) {
        run.ctl.cancel();
    }
    app.unsend(id);
}

fn add_helper_task(
    store: &Store,
    leader: Uuid,
    workdir: &str,
    prompt: &str,
    created_at: i64,
) -> Task {
    let task = Task {
        id: Uuid::new_v4(),
        session_id: leader,
        provider: Provider::Claude,
        model: None,
        prompt: prompt.into(),
        workdir: workdir.into(),
        worktree: None,
        status: RunStatus::Running,
        result: String::new(),
        log: String::new(),
        created_at,
        updated_at: created_at,
    };
    store.upsert_task(&task).unwrap();
    store
        .add_task_request(&TaskRequest {
            task_id: task.id,
            spec: RunSpec {
                continue_on_reset: None,
                session_id: leader,
                provider: Provider::Claude,
                model: None,
                workdir: workdir.into(),
                prompt: prompt.into(),
                resume: None,
                yolo: false,
                delegation: false,
                effort: None,
                instructions: None,
                edits_only: false,
                hidden: false,
                mode: RunMode::Manual,
            },
            trusted: false,
            timeout: Duration::from_secs(60),
        })
        .unwrap();
    task
}

fn finish_helper_in_store(store: &Store, mut task: Task, status: RunStatus, result: &str) -> Task {
    task.status = status;
    task.result = result.into();
    task.updated_at += 1;
    store.upsert_task(&task).unwrap();
    let _ = store.remove_task_request(task.id);
    task
}

#[test]
fn leader_done_keeps_helpers_running_and_stop_restart_and_vm_rules() {
    if !in_child("leader_done_keeps_helpers_running_and_stop_restart_and_vm_rules") {
        return;
    }
    let dir = tempfile::tempdir().unwrap();
    let workdir = dir.path().to_str().unwrap();
    let store = Store::in_memory().unwrap();
    let local_proj = Project::new(workdir, Target::Local);
    store.upsert_project(&local_proj).unwrap();
    let leader = Session::new(&local_proj, Provider::Claude);
    let leader_id = leader.id;
    store.upsert_session(&leader).unwrap();
    store.adopt_session(leader_id).unwrap();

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
    // Dölj fönstret så att skrivbordsnotiser alltid registreras i `desktop::SENT`.
    app.background.enter();
    let rx = crate::remote::connect_for_test(&mut app, "vm");
    let now = sc_core::now();

    // 1. Ledaren startar en hjälpagent och avslutar sin tur med Done -> hjälpagenten kör vidare,
    //    ingen "Run complete"-notis, chatten hamnar i vänteläge i UI och sidopanel.
    app.select_chat(leader_id);
    app.send("start helper");
    let h1 = add_helper_task(&app.store, leader_id, workdir, "helper 1", now);
    app.host_helpers();
    assert!(app.has_run(h1.id));

    crate::desktop::SENT.with(|s| s.borrow_mut().clear());
    app.on_output(leader_id, RunOutput::Exit(RunStatus::Done));
    assert!(!app.has_run(leader_id));
    assert!(app.has_run(h1.id));
    assert_eq!(
        app.store.task(h1.id).unwrap().unwrap().status,
        RunStatus::Running
    );
    assert!(app.is_waiting_for_helpers(leader_id));
    assert_eq!(app.window.get_waiting_helpers(), 1);
    crate::desktop::SENT.with(|s| {
        assert!(
            s.borrow().is_empty(),
            "Done med körande hjälpagenter får inte ge klar-notis: {:?}",
            s.borrow()
        );
    });
    let side_row = app
        .window
        .get_side_rows()
        .iter()
        .find(|r| r.kind == "chat" && r.id == leader_id.to_string())
        .unwrap();
    assert_eq!(side_row.status, "waiting");
    assert_eq!(side_row.subtitle, "Waiting for 1 helper");

    // 2. Ledarens Error ger fortfarande notis trots körande hjälpagent, och stoppar inte hjälpagenten.
    app.send("try again");
    crate::desktop::SENT.with(|s| s.borrow_mut().clear());
    app.on_output(leader_id, RunOutput::Exit(RunStatus::Error));
    assert!(app.has_run(h1.id));
    crate::desktop::SENT.with(|s| {
        assert_eq!(s.borrow().len(), 1);
        assert_eq!(s.borrow()[0].1, "Run failed");
    });

    // 3. Omstart (`restart`) med Cancelled stoppar inte hjälpagenten.
    app.send("turn before restart");
    app.restart.insert(leader_id, Uuid::new_v4());
    app.on_output(leader_id, RunOutput::Exit(RunStatus::Cancelled));
    assert!(app.has_run(h1.id));
    assert_eq!(
        app.store.task(h1.id).unwrap().unwrap().status,
        RunStatus::Running
    );

    // 4. Stop på väntande (ledig) ledare stoppar hjälpagenten och rensar rapportraderna.
    assert!(!app.has_run(leader_id));
    app.stop_chat(leader_id);
    assert_eq!(
        app.store.task(h1.id).unwrap().unwrap().status,
        RunStatus::Cancelled
    );
    assert!(!app.is_waiting_for_helpers(leader_id));
    assert_eq!(app.window.get_waiting_helpers(), 0);
    assert!(!app.store.has_task_reports().unwrap());
    app.on_output(h1.id, RunOutput::Exit(RunStatus::Cancelled));
    app.poll_helper_reports_at(now + 10);
    assert!(!app.has_run(leader_id));

    // 5. Stop på körande ledare stoppar hjälpagenten och rensar rapportraderna.
    app.send("running leader");
    let h2 = add_helper_task(&app.store, leader_id, workdir, "helper 2", now + 20);
    app.host_helpers();
    assert!(app.has_run(h2.id));
    app.stop_chat(leader_id);
    app.on_output(leader_id, RunOutput::Exit(RunStatus::Cancelled));
    assert_eq!(
        app.store.task(h2.id).unwrap().unwrap().status,
        RunStatus::Cancelled
    );
    assert!(!app.store.has_task_reports().unwrap());
    app.on_output(h2.id, RunOutput::Exit(RunStatus::Cancelled));
    app.poll_helper_reports_at(now + 30);
    assert!(!app.has_run(leader_id));

    // 6. Stop från telefonen via relay på väntande ledare stoppar också hjälpagenterna.
    let h3 = add_helper_task(&app.store, leader_id, workdir, "helper 3", now + 40);
    app.host_helpers();
    crate::remote::refresh_relay(&mut app);
    assert!(app.is_waiting_for_helpers(leader_id));
    crate::remote::handle_for_test(
        &mut app,
        "vm",
        ServerMsg::ComputerCancel {
            request_id: Uuid::new_v4(),
            session_id: leader_id,
        },
    );
    assert_eq!(
        app.store.task(h3.id).unwrap().unwrap().status,
        RunStatus::Cancelled
    );
    assert!(!app.store.has_task_reports().unwrap());
    app.on_output(h3.id, RunOutput::Exit(RunStatus::Cancelled));

    // 7. VM-chat: RunOutput::Exit rör inte speglade uppgiftsrader, och Stop på väntande VM-chat
    //    skickar ClientMsg::Cancel.
    let vm_task = Task {
        id: Uuid::new_v4(),
        session_id: vm_id,
        provider: Provider::Claude,
        model: None,
        prompt: "vm helper".into(),
        workdir: "/srv/repo".into(),
        worktree: None,
        status: RunStatus::Running,
        result: String::new(),
        log: String::new(),
        created_at: now,
        updated_at: now,
    };
    app.store.upsert_task(&vm_task).unwrap();
    app.sync_task_counts();
    app.select_chat(vm_id);
    app.send("vm leader");
    assert!(app.has_run(vm_id));
    app.output_at(vm_id, Some(1), RunOutput::Exit(RunStatus::Cancelled));
    assert_eq!(
        app.store.task(vm_task.id).unwrap().unwrap().status,
        RunStatus::Running,
        "appen får inte avsluta VM-uppgifter själv"
    );
    assert!(app.is_waiting_for_helpers(vm_id));
    assert_eq!(app.window.get_waiting_helpers(), 1);
    rx.try_iter().count();
    app.stop_chat(vm_id);
    assert!(
        rx.try_iter()
            .any(|m| matches!(m, ClientMsg::Cancel { session_id } if session_id == vm_id)),
        "Stop på väntande VM-chat ska skicka ClientMsg::Cancel"
    );

    // 8. VM-chat vars hjälparantal bara kommer via SessionInfo.helper_running får också vänteläge.
    let vm_chat2 = Session::new(&vm_proj, Provider::Claude);
    let vm_id2 = vm_chat2.id;
    app.insert_chat(vm_chat2).unwrap();
    crate::remote::handle_for_test(
        &mut app,
        "vm",
        ServerMsg::Sessions {
            can_create_chat: false,
            sessions: vec![SessionInfo {
                created_by: None,
                session_id: vm_id2,
                workdir: "/srv/repo".into(),
                provider: Provider::Claude,
                model: None,
                title: "VM waiting".into(),
                updated_at: now,
                running: false,
                last_seq: 0,
                conversation_id: None,
                yolo: false,
                mode: RunMode::Manual,
                effort: None,
                workflow: None,
                used_model: None,
                used_effort: None,
                continue_on_reset: None,
                wakeup_at: None,
                needs_approval: false,
                archived: false,
                archived_at: None,
                helper_total: 2,
                helper_running: 2,
            }],
            deleted: vec![],
        },
    );
    assert_eq!(app.waiting_helper_count(vm_id2), 2);
    app.stop_all();
}

#[test]
fn report_turn_fires_when_all_done_or_on_first_error_waits_for_busy_and_quota_stop() {
    if !in_child("report_turn_fires_when_all_done_or_on_first_error_waits_for_busy_and_quota_stop")
    {
        return;
    }
    let dir = tempfile::tempdir().unwrap();
    let workdir = dir.path().to_str().unwrap();
    let store = Store::in_memory().unwrap();
    let proj = Project::new(workdir, Target::Local);
    store.upsert_project(&proj).unwrap();
    let leader = Session::new(&proj, Provider::Claude);
    let id = leader.id;
    store.upsert_session(&leader).unwrap();
    store.set_last_turn_from_phone(id, false).unwrap();

    let mut app = App::new(MainWindow::new().unwrap(), store, Default::default());
    app.background.enter();
    app.select_chat(id);
    let now = sc_core::now();

    // 1. Två hjälpagenter: inget startas när bara en är Done; båda Done -> rapporttur startar.
    let t1 = add_helper_task(&app.store, id, workdir, "first task", now + 1);
    let t2 = add_helper_task(&app.store, id, workdir, "second task", now + 2);
    finish_helper_in_store(&app.store, t1.clone(), RunStatus::Done, "res 1");
    app.poll_helper_reports_at(now + 10);
    assert!(!app.has_run(id));

    finish_helper_in_store(&app.store, t2.clone(), RunStatus::Done, "res 2");
    app.poll_helper_reports_at(now + 10);
    assert!(app.has_run(id));
    assert!(!app.store.has_task_reports().unwrap());
    let body = app.transcript(id).items.last().unwrap().msg.body.clone();
    assert!(helper_report::is_report(&body), "{body}");
    assert!(body.contains("res 1") && body.contains("res 2"), "{body}");

    // När den senare rapportturen slutar Done (utan körande hjälpagenter) kommer notisen som vanligt.
    app.sync_task_counts();
    crate::desktop::SENT.with(|s| s.borrow_mut().clear());
    app.on_output(id, RunOutput::Exit(RunStatus::Done));
    crate::desktop::SENT.with(|s| {
        assert_eq!(s.borrow().len(), 1);
        assert_eq!(s.borrow()[0].1, "Run complete");
    });

    // 2. Första Error startar rapporttur direkt medan andra hjälpagenten fortfarande kör,
    //    och behåller den körande hjälpagentens rapportrad tills den blir klar.
    let err_t = add_helper_task(&app.store, id, workdir, "failing task", now + 20);
    let run_t = add_helper_task(&app.store, id, workdir, "still going", now + 21);
    finish_helper_in_store(&app.store, err_t.clone(), RunStatus::Error, "boom");
    app.poll_helper_reports_at(now + 30);
    assert!(app.has_run(id));
    let body = app.transcript(id).items.last().unwrap().msg.body.clone();
    assert!(helper_report::is_report(&body));
    assert!(
        body.contains("boom") && body.contains("1 helper is still running"),
        "{body}"
    );
    // Den körande uppgiftens rapportrad finns kvar.
    assert!(app.store.has_task_reports().unwrap());
    assert_eq!(app.store.waiting_helpers(id).unwrap(), 1);

    // 3. Upptagen ledare: den andra hjälpagenten blir klar medan ledaren kör -> väntar tills
    //    ledarens tur är slut.
    finish_helper_in_store(&app.store, run_t.clone(), RunStatus::Done, "all good");
    app.poll_helper_reports_at(now + 40);
    assert!(app.store.has_task_reports().unwrap());
    end_run(&mut app, id);
    app.poll_helper_reports_at(now + 40);
    assert!(app.has_run(id));
    assert!(!app.store.has_task_reports().unwrap());
    let body = app.transcript(id).items.last().unwrap().msg.body.clone();
    assert!(
        body.contains("all good") && !body.contains("boom"),
        "{body}"
    );
    app.on_output(id, RunOutput::Exit(RunStatus::Done));

    // 4. Användaren kan skriva i vänteläget: startar normal tur direkt, stoppar inte
    //    hjälpagenten, och rapporten kommer efteråt.
    let wait_t = add_helper_task(&app.store, id, workdir, "bg task", now + 50);
    app.host_helpers();
    assert!(app.has_run(wait_t.id));
    assert!(app.is_waiting_for_helpers(id));
    app.send("user writes while waiting");
    assert!(app.has_run(id));
    assert!(
        app.has_run(wait_t.id),
        "användarens meddelande får inte stoppa hjälpagenten"
    );
    // Hjälpagenten blir klar medan användarens tur kör.
    app.on_output(
        wait_t.id,
        RunOutput::Event(AgentEvent::Text {
            text: "helper finished".into(),
        }),
    );
    app.on_output(wait_t.id, RunOutput::Exit(RunStatus::Done));
    app.poll_helper_reports_at(now + 60);
    assert!(app.store.has_task_reports().unwrap());
    // Användarens tur avslutas -> rapporten levereras.
    app.on_output(id, RunOutput::Exit(RunStatus::Done));
    app.poll_helper_reports_at(now + 61);
    assert!(app.has_run(id));
    let body = app.transcript(id).items.last().unwrap().msg.body.clone();
    assert!(
        helper_report::is_report(&body) && body.contains("helper finished"),
        "{body}"
    );
    end_run(&mut app, id);

    // 5. Kvotstopp (quota_stop, pending_quota_safety och transcript.quota_hit) hindrar rapporten
    //    och behåller raderna tills chatten kör igen.
    let q_t = add_helper_task(&app.store, id, workdir, "during quota", now + 70);
    finish_helper_in_store(&app.store, q_t.clone(), RunStatus::Done, "kept result");

    // 5a. store.quota_stop
    app.store
        .set_quota_stop(
            id,
            &QuotaStop {
                provider: Provider::Claude,
                model: None,
                reset_at: Some(now + 3600),
            },
        )
        .unwrap();
    app.poll_helper_reports_at(now + 80);
    assert!(!app.has_run(id));
    assert!(app.store.has_task_reports().unwrap());
    app.store.clear_quota_state(id).unwrap();

    // 5b. store.pending_quota_safety
    app.store
        .set_pending_quota_safety(
            id,
            &PendingQuotaSafety {
                provider: Provider::Claude,
                auto_resume: false,
                turn_limits: vec![],
                model: None,
                attempts: 0,
                next_at: now + 120,
            },
        )
        .unwrap();
    app.poll_helper_reports_at(now + 80);
    assert!(!app.has_run(id));
    app.store.clear_quota_state(id).unwrap();

    // 5c. transcript.quota_hit
    app.transcript(id).quota_hit = true;
    app.poll_helper_reports_at(now + 80);
    assert!(!app.has_run(id));
    assert!(app.store.has_task_reports().unwrap());

    // När användaren kör chatten igen rensas kvotläget och rapporten kommer efter turen.
    app.send("resume after quota");
    assert!(app.has_run(id));
    app.on_output(id, RunOutput::Exit(RunStatus::Done));
    app.poll_helper_reports_at(now + 90);
    assert!(app.has_run(id));
    let body = app.transcript(id).items.last().unwrap().msg.body.clone();
    assert!(
        helper_report::is_report(&body) && body.contains("kept result"),
        "{body}"
    );
    end_run(&mut app, id);

    // 6. `restart` och en obesvarad fråga håller kvar rapporten, men inte en pausad kö.
    let q_wait = add_helper_task(&app.store, id, workdir, "after queue", now + 100);
    finish_helper_in_store(&app.store, q_wait, RunStatus::Done, "queued first");
    app.restart.insert(id, Uuid::new_v4());
    app.poll_helper_reports_at(now + 110);
    assert!(!app.has_run(id));
    app.restart.remove(&id);
    let asked = "```questions\n[{\"question\":\"A or B?\",\"options\":[{\"label\":\"A\"},{\"label\":\"B\"}]}]\n```";
    let flow = crate::questions::Flow::new(crate::questions::parse(asked)).unwrap();
    app.flows.insert(id, flow);
    app.poll_helper_reports_at(now + 110);
    assert!(!app.has_run(id) && app.flows.contains_key(&id));
    assert!(!app.has_deliverable_helper_reports(i64::MAX));
    app.flows.remove(&id);
    app.queued
        .entry(id)
        .or_default()
        .add("queued user".into(), Source::User);
    app.poll_helper_reports_at(now + 110);
    assert!(app.has_run(id));
    app.stop_all();
}

#[test]
fn wakeup_survives_report_turn_and_other_chat_messages_but_not_user_messages() {
    if !in_child("wakeup_survives_report_turn_and_other_chat_messages_but_not_user_messages") {
        return;
    }
    let dir = tempfile::tempdir().unwrap();
    let workdir = dir.path().to_str().unwrap();
    let store = Store::in_memory().unwrap();
    let proj = Project::new(workdir, Target::Local);
    store.upsert_project(&proj).unwrap();
    let target = Session::new(&proj, Provider::Claude);
    let target_id = target.id;
    let caller = Session::new(&proj, Provider::Claude);
    let caller_id = caller.id;
    store.upsert_session(&target).unwrap();
    store.upsert_session(&caller).unwrap();
    store.adopt_session(target_id).unwrap();
    store.set_last_turn_from_phone(target_id, false).unwrap();

    let mut app = App::new(MainWindow::new().unwrap(), store, Default::default());
    app.select_chat(target_id);
    let now = sc_core::now();

    // 1. En väntande `resume_later`-väckning överlever en hjälparrapport-tur.
    app.store
        .set_wakeup(target_id, now + 600, "keep me", "agent", now)
        .unwrap();
    let t = add_helper_task(&app.store, target_id, workdir, "helper", now);
    finish_helper_in_store(&app.store, t, RunStatus::Done, "done");
    app.poll_helper_reports_at(now + 5);
    assert!(app.has_run(target_id));
    assert_eq!(
        app.store.wakeup(target_id).unwrap().unwrap().note,
        "keep me"
    );
    end_run(&mut app, target_id);

    // 2. Ett meddelande från en ANNAN chat (`send_to_chat`) till en ledig chat får inte
    //    avboka väckningen.
    let outcome = crate::chat_link::start_local_send(
        &mut app,
        caller_id,
        "Caller",
        "local",
        false,
        target_id,
        "ping from caller",
        0,
    );
    assert!(matches!(
        outcome,
        crate::chat_link::LocalSendOutcome::Immediate(r) if r.ok
    ));
    assert!(app.has_run(target_id));
    assert_eq!(
        app.store.wakeup(target_id).unwrap().unwrap().note,
        "keep me",
        "send_to_chat till ledig chat får inte avboka väckningen"
    );

    // 3. Ett meddelande från en ANNAN chat köat under pågående tur och startat av `advance`
    //    får inte heller avboka väckningen.
    let outcome = crate::chat_link::start_local_send(
        &mut app,
        caller_id,
        "Caller",
        "local",
        false,
        target_id,
        "queued from caller",
        0,
    );
    assert!(matches!(
        outcome,
        crate::chat_link::LocalSendOutcome::Immediate(r) if r.ok
    ));
    assert!(app.store.wakeup(target_id).unwrap().is_some());
    app.on_output(target_id, RunOutput::Exit(RunStatus::Done));
    // `after_run` -> `advance` startade det köade chat-meddelandet.
    assert!(app.has_run(target_id));
    assert_eq!(
        app.store.wakeup(target_id).unwrap().unwrap().note,
        "keep me",
        "köat send_to_chat-meddelande får inte avboka väckningen"
    );
    end_run(&mut app, target_id);

    // 4. Användarens eget meddelande (app) avbokar väckningen.
    app.send("from user");
    assert!(app.store.wakeup(target_id).unwrap().is_none());
    end_run(&mut app, target_id);

    // 5. Användarens meddelande från telefonen avbokar väckningen.
    app.store
        .set_wakeup(target_id, now + 600, "phone cancels", "agent", now)
        .unwrap();
    app.send_from_phone(target_id, "from phone".into());
    assert!(app.store.wakeup(target_id).unwrap().is_none());
    app.stop_all();
}

#[test]
fn failed_report_start_retries_with_backoff_and_errors_after_max_attempts() {
    if !in_child("failed_report_start_retries_with_backoff_and_errors_after_max_attempts") {
        return;
    }
    let dir = tempfile::tempdir().unwrap();
    let workdir = dir.path().to_str().unwrap();
    let store = Store::in_memory().unwrap();
    let proj = Project::new(workdir, Target::Local);
    store.upsert_project(&proj).unwrap();
    // Codex pekar på en saknad binär i testmiljön, så `start_local` misslyckas.
    let leader = Session::new(&proj, Provider::Codex);
    let id = leader.id;
    store.upsert_session(&leader).unwrap();
    store.set_last_turn_from_phone(id, false).unwrap();

    let mut app = App::new(MainWindow::new().unwrap(), store, Default::default());
    app.select_chat(id);
    let mut now = sc_core::now();

    // En felad uppgift och en fortfarande körande: bara den felade raden rensas efter max försök.
    let failed_t = add_helper_task(&app.store, id, workdir, "fail me", now);
    let still_t = add_helper_task(&app.store, id, workdir, "still running", now + 1);
    finish_helper_in_store(&app.store, failed_t.clone(), RunStatus::Error, "err");

    for attempt in 0..MAX_START_ATTEMPTS {
        app.poll_helper_reports_at(now);
        assert!(!app.has_run(id));
        if attempt + 1 < MAX_START_ATTEMPTS {
            let wait = retry_backoff_secs(attempt);
            assert!(app.window.get_status_text().contains("will retry"));
            // Före backoff får inget nytt försök göras.
            app.poll_helper_reports_at(now + wait - 1);
            assert_eq!(app.report_attempts.get(&id), Some(&(attempt + 1)));
            now += wait;
        }
    }

    // Efter MAX_START_ATTEMPTS: fel visas i chatten och den misslyckade rapportraden är rensad,
    // men den fortfarande körande hjälpagentens rapportrad finns kvar.
    assert_eq!(app.session(id).unwrap().status, RunStatus::Error);
    assert!(app.transcript(id).items.iter().any(|i| {
        i.msg.role == Role::Error
            && i.msg
                .body
                .contains("Could not deliver helper results after 5 attempts")
    }));
    assert!(app.store.due_task_reports(now + 10_000).unwrap().is_empty());
    assert_eq!(app.store.waiting_helpers(id).unwrap(), 1);
    finish_helper_in_store(&app.store, still_t.clone(), RunStatus::Done, "later");
    let due = app.store.due_task_reports(now + 10_000).unwrap();
    assert_eq!(due.len(), 1);
    assert_eq!(due[0].1[0].id, still_t.id);
    app.stop_all();
}

#[test]
fn background_update_and_startup_recovery_for_helpers() {
    if !in_child("background_update_and_startup_recovery_for_helpers") {
        return;
    }
    let dir = tempfile::tempdir().unwrap();
    let workdir = dir.path().to_str().unwrap();
    let db_path = dir.path().join("app.db");
    let store = Store::open(&db_path).unwrap();
    let proj = Project::new(workdir, Target::Local);
    store.upsert_project(&proj).unwrap();
    let leader = Session::new(&proj, Provider::Claude);
    let id = leader.id;
    store.upsert_session(&leader).unwrap();
    store.set_last_turn_from_phone(id, false).unwrap();

    let mut app = App::new(MainWindow::new().unwrap(), store, Default::default());
    let now = sc_core::now();
    let ready = |app: &App| app.ready_for_update_at(Duration::from_secs(300), now);

    assert!(!app.has_local_work());
    assert!(ready(&app));

    // 1. Körande hjälpagent håller kvar bakgrundsläge och hindrar uppdatering.
    let h = add_helper_task(&app.store, id, workdir, "running helper", now);
    app.host_helpers();
    assert!(app.has_local_work());
    assert!(!ready(&app));

    // 2. Avslutad hjälpagent med levererbar rapport håller också kvar bakgrundsläge och hindrar uppdatering.
    app.on_output(h.id, RunOutput::Exit(RunStatus::Done));
    assert!(!app.has_local_runs());
    assert!(app.has_local_work());
    assert!(!ready(&app));

    // 3. Kvotstoppad ledare utan väckning får INTE hålla kvar appen i bakgrunden.
    app.store
        .set_quota_stop(
            id,
            &QuotaStop {
                provider: Provider::Claude,
                model: None,
                reset_at: Some(now + 3600),
            },
        )
        .unwrap();
    assert!(!app.has_local_work());
    assert!(ready(&app));
    app.store.clear_quota_state(id).unwrap();
    app.store.clear_task_reports(id).unwrap();
    assert!(!app.has_local_work());

    // 4. Omstart/krasch: både körande (övertagen) och aldrig övertagen hjälpagent blir avbrutna
    //    med förklaring, deras beställningar rensas men rapportraderna ligger kvar och levereras.
    let running_before_crash = add_helper_task(&app.store, id, workdir, "was running", now + 10);
    app.host_helpers();
    assert!(app.has_run(running_before_crash.id));
    let unclaimed = add_helper_task(&app.store, id, workdir, "never claimed", now + 11);
    assert_eq!(
        app.store
            .task_request_state(unclaimed.id)
            .unwrap()
            .as_deref(),
        Some("new")
    );
    app.stop_all();
    drop(app);

    let store2 = Store::open(&db_path).unwrap();
    helpers::recover_startup(&store2);
    assert!(!store2.has_task_requests().unwrap());
    for tid in [running_before_crash.id, unclaimed.id] {
        let task = store2.task(tid).unwrap().unwrap();
        assert_eq!(task.status, RunStatus::Cancelled);
        assert_eq!(task.result, helpers::APP_CLOSED_HELPER);
    }
    assert!(store2.has_task_reports().unwrap());

    let mut app2 = App::new(MainWindow::new().unwrap(), store2, Default::default());
    app2.poll_helper_reports_at(now + 20);
    assert!(app2.has_run(id));
    assert!(!app2.store.has_task_reports().unwrap());
    let body = app2.transcript(id).items.last().unwrap().msg.body.clone();
    assert!(helper_report::is_report(&body), "{body}");
    assert!(body.contains(helpers::APP_CLOSED_HELPER), "{body}");
    assert!(
        body.contains("was running") && body.contains("never claimed"),
        "{body}"
    );
    app2.stop_all();
}
