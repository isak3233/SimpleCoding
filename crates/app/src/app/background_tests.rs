//! Tester för bakgrundsläge och detektering av lokalt arbete i appen.
//! Körs i en egen process med falska CLI:er — riktiga CLI:er körs aldrig.

use super::*;
use sc_core::Task;
use sc_core::queue::Source;
use sc_store::TaskRequest;
use slint::platform::software_renderer::{MinimalSoftwareWindow, RepaintBufferType};
use std::sync::atomic::Ordering;
use std::time::Duration;

struct Hidden;
impl slint::platform::Platform for Hidden {
    fn create_window_adapter(
        &self,
    ) -> Result<Rc<dyn slint::platform::WindowAdapter>, slint::PlatformError> {
        Ok(MinimalSoftwareWindow::new(RepaintBufferType::NewBuffer))
    }
}

fn in_child(name: &str) -> bool {
    if std::env::var_os("SC_TEST_BG_CHILD").is_some() {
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
            &format!("app::background_tests::{name}"),
            "--nocapture",
        ])
        .env("SC_TEST_BG_CHILD", "1")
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

fn end_run(app: &mut App, id: Uuid) {
    if let Some(run) = app.runs.remove(&id) {
        run.ctl.cancel();
    }
    app.unsend(id);
}

#[test]
fn detects_local_runs_helpers_wakeups_and_ignores_vm_and_paused_queues() {
    if !in_child("detects_local_runs_helpers_wakeups_and_ignores_vm_and_paused_queues") {
        return;
    }
    let dir = tempfile::tempdir().unwrap();
    let store = Store::in_memory().unwrap();
    let local_proj = Project::new(dir.path().to_str().unwrap(), Target::Local);
    store.upsert_project(&local_proj).unwrap();
    let local = Session::new(&local_proj, Provider::Claude);
    let local_id = local.id;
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
    app.quota_probe = Some(std::sync::Arc::new(|_| None));
    let _rx = crate::remote::connect_for_test(&mut app, "vm");
    let now = sc_core::now();

    // An old daemon answers the VM update request with an error.
    app.window.set_editing(true);
    app.window.set_vm_index(0);
    crate::remote::handle_for_test(
        &mut app,
        "vm",
        sc_core::protocol::ServerMsg::Error {
            message: "invalid message: unknown variant `vm_update`".into(),
        },
    );
    assert_eq!(
        app.window.get_vm_update_label(),
        sc_core::protocol::OLD_VM_UPDATE
    );
    assert!(!app.window.get_vm_update_supported());
    app.window.set_editing(false);

    let ready = |app: &App| app.ready_for_update_at(Duration::from_secs(300), now);
    assert!(ready(&app));
    assert!(!app.ready_for_update_at(Duration::from_secs(299), now));
    app.background.enter();
    assert!(app.ready_for_update_at(Duration::ZERO, now));
    app.background.leave();
    app.window.invoke_set_input_text("draft".into());
    assert!(!ready(&app));
    app.window.invoke_set_input_text("".into());
    app.window.invoke_set_side_input_text("note".into());
    assert!(!ready(&app));
    app.window.invoke_set_side_input_text("".into());
    app.window.set_settings_open(true);
    assert!(!ready(&app));
    app.window.set_settings_open(false);
    assert!(ready(&app));
    app.store
        .set_wakeup(local_id, now + 300, "due soon", "quota", now)
        .unwrap();
    assert!(!ready(&app));
    app.store
        .set_wakeup(local_id, now + 301, "later", "agent", now)
        .unwrap();
    assert!(ready(&app));
    app.store.cancel_wakeup(local_id).unwrap();
    // Tom app: inget lokalt arbete.
    assert!(!app.has_local_work());

    // 1. Lokal huvudkörning räknas.
    app.select_chat(local_id);
    app.send("local work");
    assert!(!ready(&app));
    assert!(app.has_local_work());
    end_run(&mut app, local_id);
    assert!(!app.has_local_work());

    // 2. VM-körning räknas inte.
    app.select_chat(vm_id);
    app.send("vm work");
    assert!(app.has_run(vm_id));
    assert!(!app.has_local_work());
    end_run(&mut app, vm_id);
    assert!(!app.has_local_work());

    // 3. Väntande lokal väckning räknas.
    app.store
        .set_wakeup(local_id, now + 600, "resume local", "agent", now)
        .unwrap();
    assert!(app.has_local_work());
    app.store.cancel_wakeup(local_id).unwrap();
    assert!(!app.has_local_work());

    // 4. VM-väckning, okänd chat och borttagen chat räknas inte.
    app.store
        .set_wakeup(vm_id, now + 600, "resume vm", "agent", now)
        .unwrap();
    assert!(!app.has_local_work());
    let unknown_id = Uuid::new_v4();
    app.store
        .set_wakeup(unknown_id, now + 600, "unknown", "agent", now)
        .unwrap();
    assert!(!app.has_local_work());
    let doomed = Session::new(&local_proj, Provider::Claude);
    let doomed_id = doomed.id;
    app.insert_chat(doomed).unwrap();
    app.remove_chat(doomed_id);
    app.store
        .set_wakeup(doomed_id, now + 600, "deleted", "agent", now)
        .unwrap();
    assert!(!app.has_local_work());

    // 5. Lokal hjälpagent räknas medan den körs, men inte när den slutat (och en väckning på
    //    hjälpagentens chat räknas aldrig).
    let helper_id = Uuid::new_v4();
    let task = Task {
        id: helper_id,
        session_id: local_id,
        provider: Provider::Claude,
        model: None,
        prompt: "helper work".into(),
        workdir: dir.path().to_str().unwrap().into(),
        worktree: None,
        status: RunStatus::Running,
        result: String::new(),
        log: String::new(),
        created_at: now,
        updated_at: now,
    };
    app.store.upsert_task(&task).unwrap();
    app.store
        .add_task_request(&TaskRequest {
            task_id: helper_id,
            spec: RunSpec {
                continue_on_reset: None,
                session_id: local_id,
                provider: Provider::Claude,
                model: None,
                workdir: dir.path().to_str().unwrap().into(),
                prompt: "helper work".into(),
                resume: None,
                yolo: false,
                delegation: false,
                effort: None,
                instructions: None,
                edits_only: false,
                hidden: false,
                mode: RunMode::Manual,
                images: Vec::new(),
                attachments: Vec::new(),
                account: None,
            },
            trusted: false,
            timeout: Duration::from_secs(60),
        })
        .unwrap();
    assert!(!ready(&app));
    app.host_helpers();
    assert!(!ready(&app));
    assert!(app.runs.contains_key(&helper_id));
    assert!(app.has_local_work());
    end_run(&mut app, helper_id);
    assert!(!app.has_local_work());
    app.store
        .set_wakeup(helper_id, now + 600, "helper wakeup", "agent", now)
        .unwrap();
    assert!(!app.has_local_work());

    // 6. Lokal sidoagent och sammanfattning räknas.
    app.select_chat(local_id);
    app.side_note("side check");
    assert!(!ready(&app));
    assert!(app.has_local_work());
    if let Some(run) = app.side_runs.remove(&local_id) {
        run.ctl.cancel();
    }
    assert!(!app.has_local_work());

    // 7. Pausad kö (stoppad tur) räknas inte, så appen inte fastnar i bakgrunden.
    app.select_chat(local_id);
    app.send("first");
    app.enqueue(local_id, "queued after cancel".into(), Source::User);
    assert!(!ready(&app));
    assert!(app.has_local_work());
    app.stop_chat(local_id);
    app.on_output(local_id, RunOutput::Exit(RunStatus::Cancelled));
    assert!(!app.runs.contains_key(&local_id));
    assert!(!app.queued[&local_id].is_empty());
    assert!(
        !app.has_local_work(),
        "paused queue after cancel must not block exit"
    );

    // 8. Pausad kö med spärrat telefonmeddelande (HELD) räknas inte.
    app.queued.clear();
    app.update_session(local_id, |s| {
        s.yolo = true;
        s.status = RunStatus::Done;
    });
    app.enqueue_from(local_id, "phone held".into(), Source::User, true);
    assert!(!app.runs.contains_key(&local_id));
    assert!(!app.queued[&local_id].is_empty());
    assert!(
        !app.has_local_work(),
        "held phone queue must not block exit"
    );
    app.queued.clear();

    // 9. Pågående kvotavläsning för lokalt kvotsäkerhetsnät räknas.
    app.quota_probes.fetch_add(1, Ordering::AcqRel);
    assert!(app.has_local_work());
    app.quota_probes.fetch_sub(1, Ordering::AcqRel);
    assert!(!app.has_local_work());
}

#[test]
fn close_hides_with_notification_and_show_leaves_background() {
    if !in_child("close_hides_with_notification_and_show_leaves_background") {
        return;
    }
    let dir = tempfile::tempdir().unwrap();
    let store = Store::in_memory().unwrap();
    let proj = Project::new(dir.path().to_str().unwrap(), Target::Local);
    store.upsert_project(&proj).unwrap();
    let chat = Session::new(&proj, Provider::Claude);
    let id = chat.id;
    store.upsert_session(&chat).unwrap();

    let mut app = App::new(MainWindow::new().unwrap(), store, Default::default());
    app.select_chat(id);
    app.send("keep running");
    assert!(app.has_local_work());

    crate::desktop::SENT.with(|s| s.borrow_mut().clear());
    let resp = app.on_close_requested();
    assert_eq!(resp, slint::CloseRequestResponse::HideWindow);
    assert!(app.background.is_active());
    assert!(!app.quitting);
    assert!(
        !crate::desktop::window_focused(&app),
        "hidden window must not count as focused so approvals and plans still notify"
    );
    crate::desktop::SENT.with(|s| {
        let sent = s.borrow();
        assert_eq!(sent.len(), 1);
        assert!(sent[0].0.contains("still running"));
    });

    // Att visa fönstret igen lämnar bakgrundsläget.
    crate::desktop::show(&mut app);
    assert!(!app.background.is_active());

    // Respekterar `disable_notifications`.
    app.config.disable_notifications = true;
    crate::desktop::SENT.with(|s| s.borrow_mut().clear());
    app.on_close_requested();
    assert!(app.background.is_active());
    crate::desktop::SENT.with(|s| assert!(s.borrow().is_empty()));

    // Utan lokalt arbete avslutas appen direkt vid stängning.
    crate::desktop::show(&mut app);
    end_run(&mut app, id);
    assert!(!app.has_local_work());
    app.on_close_requested();
    assert!(app.quitting);
    assert!(!app.background.is_active());
}
