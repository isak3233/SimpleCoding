//! Cross-platform tests for `list_projects` and `create_chat` on desktop (runs on Windows & Unix).
use super::*;
use crate::chat_link::{
    BridgeAction, ChatBridge, dispatch_local_bridge_read, dispatch_local_bridge_send,
    project_action,
};
use sc_core::chat_link::{
    BridgeOp, BridgeResponse, CREATED_CHAT_LIMIT, CallerAuth, CreateChat, UNKNOWN_PROJECT,
};
use sc_core::protocol::{ClientMsg, ServerMsg, SessionInfo};
use slint::platform::software_renderer::{MinimalSoftwareWindow, RepaintBufferType};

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
        let _ = dir;
        std::path::PathBuf::from(std::env::var_os("SystemRoot").unwrap())
            .join("System32")
            .join("hostname.exe")
    }
}

fn in_child(name: &str) -> bool {
    if std::env::var_os("SC_TEST_CREATE_CHAT_CHILD").is_some() {
        slint::platform::set_platform(Box::new(Hidden)).unwrap();
        return true;
    }
    let dir = tempfile::tempdir().unwrap();
    let fake = make_fake_cli(dir.path());
    let missing = dir.path().join("missing-cli");
    let status = std::process::Command::new(std::env::current_exe().unwrap())
        .args([
            "--exact",
            &format!("app::create_chat_tests::{name}"),
            "--nocapture",
        ])
        .env("SC_TEST_CREATE_CHAT_CHILD", "1")
        .env("SIMPLECODING_CLAUDE_PATH", &fake)
        .env("SIMPLECODING_CODEX_PATH", &fake)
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

fn attach_bridge_turn(
    app: &mut App,
    session_id: Uuid,
    mode: RunMode,
    full: bool,
    phone: bool,
) -> (CallerAuth, String) {
    if app.chat_bridge.is_none() {
        app.chat_bridge = Some(
            ChatBridge::start_with_handler(|_, _, _| BridgeResponse {
                ok: true,
                text: String::new(),
            })
            .unwrap(),
        );
    }
    let bridge = app.chat_bridge.as_ref().unwrap().clone();
    let lease = bridge.mint_lease(session_id, full, phone);
    let token = lease.token().to_string();
    let workdir = app.session(session_id).unwrap().workdir.clone();
    let spec = RunSpec {
        session_id,
        workdir,
        provider: Provider::Claude,
        model: None,
        yolo: full,
        prompt: "hi".into(),
        resume: None,
        delegation: false,
        effort: None,
        instructions: None,
        edits_only: false,
        hidden: false,
        mode,
        continue_on_reset: None,
        images: Vec::new(),
        attachments: Vec::new(),
        account: None,
    };
    let handle = sc_adapters::spawn_turn(Default::default(), &spec, None, |_| {}).unwrap();
    app.runs.insert(
        session_id,
        Running {
            ctl: RunCtl::Local(handle),
            yolo: full,
            mode,
            learns: (false, false),
            auto_resume: false,
            quota_gen: None,
            _bridge_lease: Some(lease),
        },
    );
    (
        CallerAuth {
            session_id,
            full_access: full,
        },
        token,
    )
}

fn end_run(app: &mut App, id: Uuid) {
    if let Some(run) = app.runs.remove(&id) {
        run.ctl.cancel();
    }
}

fn parse_chat_id(text: &str) -> Uuid {
    Uuid::parse_str(
        text.lines()
            .find_map(|l| l.strip_prefix("chat_id: "))
            .expect("chat_id line"),
    )
    .unwrap()
}

#[test]
fn create_chat_local_access_limits_workflow_ui_and_send_wakeup() {
    if !in_child("create_chat_local_access_limits_workflow_ui_and_send_wakeup") {
        return;
    }
    let dir_a = tempfile::tempdir().unwrap();
    let dir_b = tempfile::tempdir().unwrap();
    let db_dir = tempfile::tempdir().unwrap();
    let db_path = db_dir.path().join("app.db");

    // Project A has a project-local workflow `only-in-a` that does NOT exist in project B.
    let wf_dir_a = sc_core::workflows::project_dir(dir_a.path());
    std::fs::create_dir_all(&wf_dir_a).unwrap();
    std::fs::write(wf_dir_a.join("only-in-a.md"), "# Only in A\nInstructions.").unwrap();

    let store = Store::open(&db_path).unwrap();
    let proj_a = Project::new(dir_a.path().to_str().unwrap(), Target::Local);
    let proj_b = Project::new(dir_b.path().to_str().unwrap(), Target::Local);
    let foreign_proj = Project::new("/other-computer/proj", Target::Local);
    let vm_connected = Project::new(
        "/srv/app",
        Target::Remote {
            name: "vm-ok".into(),
        },
    );
    let vm_disconnected = Project::new(
        "/srv/off",
        Target::Remote {
            name: "vm-off".into(),
        },
    );
    for p in [&proj_a, &proj_b, &vm_connected, &vm_disconnected] {
        store.upsert_project(p).unwrap();
    }
    // Sync `foreign_proj` from another computer (`owned = 0`).
    store
        .apply_remote(&[sc_store::sync::Change {
            table: "projects".into(),
            id: foreign_proj.id.to_string(),
            updated_at: sc_core::now_millis(),
            data: serde_json::json!({
                "id": foreign_proj.id.to_string(),
                "name": foreign_proj.name,
                "path": foreign_proj.path,
                "target": "local",
                "updated_at": sc_core::now_millis(),
            }),
            rev: 1,
        }])
        .unwrap();

    let mut caller = Session::new(&proj_a, Provider::Claude);
    caller.title = "Lead Chat".into();
    caller.yolo = true;
    caller.workflow = Some("only-in-a".into());
    let caller_id = caller.id;
    store.upsert_session(&caller).unwrap();
    store.set_last_turn_from_phone(caller_id, false).unwrap();

    let mut app = App::new(MainWindow::new().unwrap(), store, Config::default());
    app.select_chat(caller_id);
    app.window.invoke_set_input_text("my unsent draft".into());
    let _rx_ok = crate::remote::connect_for_test(&mut app, "vm-ok");

    // 1. list_projects includes only owned local projects + connected VMs.
    let (auth, token) = attach_bridge_turn(&mut app, caller_id, RunMode::Plan, true, false);
    let BridgeAction::Immediate(list_resp) =
        project_action(&mut app, auth, &token, BridgeOp::ListProjects).unwrap()
    else {
        panic!("expected immediate list_projects");
    };
    assert!(list_resp.ok);
    let projects: Vec<serde_json::Value> = serde_json::from_str(&list_resp.text).unwrap();
    let ids: Vec<String> = projects
        .iter()
        .map(|p| p["project_id"].as_str().unwrap().to_string())
        .collect();
    assert!(ids.contains(&proj_a.id.to_string()));
    assert!(ids.contains(&proj_b.id.to_string()));
    assert!(ids.contains(&vm_connected.id.to_string()));
    assert!(!ids.contains(&foreign_proj.id.to_string()));
    assert!(!ids.contains(&vm_disconnected.id.to_string()));

    // 2. Unknown project returns clear error mentioning list_projects.
    let err = project_action(
        &mut app,
        auth,
        &token,
        BridgeOp::CreateChat(CreateChat {
            project_id: Uuid::new_v4(),
            message: "hi".into(),
            agent: None,
            model: None,
            effort: None,
            workflow: None,
            title: None,
            wait_seconds: 0,
        }),
    )
    .err()
    .unwrap();
    assert!(err.contains("list_projects"), "{err}");
    assert_eq!(err, UNKNOWN_PROJECT);

    // 3. Explicit unknown workflow fails with "Unknown workflow".
    let err = project_action(
        &mut app,
        auth,
        &token,
        BridgeOp::CreateChat(CreateChat {
            project_id: proj_b.id,
            message: "hi".into(),
            agent: None,
            model: None,
            effort: None,
            workflow: Some("missing-wf".into()),
            title: None,
            wait_seconds: 0,
        }),
    )
    .err()
    .unwrap();
    assert_eq!(err, "Unknown workflow");

    // 4. Create chat in proj_b while caller is in Plan + Full access with project-local workflow `only-in-a`:
    //    - Full access is OFF
    //    - Mode is Plan (Plan + Full -> Plan!)
    //    - Inherited workflow `only-in-a` missing in proj_b falls back to None (Gap d)
    //    - Title derived from raw message (NOT "[Message from chat")
    //    - Active chat and open draft are untouched
    let BridgeAction::Immediate(resp) = project_action(
        &mut app,
        auth,
        &token,
        BridgeOp::CreateChat(CreateChat {
            project_id: proj_b.id,
            message: "Fix auth redirect".into(),
            agent: None,
            model: None,
            effort: None,
            workflow: None,
            title: None,
            wait_seconds: 0,
        }),
    )
    .unwrap() else {
        panic!("expected immediate response");
    };
    assert!(resp.ok, "{}", resp.text);
    let created_id = parse_chat_id(&resp.text);
    assert_eq!(app.current, Some(caller_id));
    assert_eq!(app.window.invoke_input_text(), "my unsent draft");

    let created = app.session(created_id).unwrap().clone();
    assert!(!created.yolo);
    assert_eq!(created.mode, RunMode::Plan);
    assert_eq!(created.workflow, None);
    assert_eq!(created.title, "Fix auth redirect");
    assert_eq!(created.created_by, Some(caller_id));
    assert!(app.is_chat_running(created_id));

    // Det första inlägget är den anropande agentens, även efter omstart.
    let first = app.store.messages(created_id).unwrap().remove(0);
    assert_eq!(
        first.sender,
        Some(sc_core::Sender::chat(caller.leader, "Lead Chat"))
    );

    // Returned chat_id works with read_chat and shows format_incoming header.
    let BridgeAction::Immediate(read_resp) =
        dispatch_local_bridge_read(&mut app, auth, created_id, 10, 0)
    else {
        panic!("expected immediate read");
    };
    assert!(read_resp.ok, "{}", read_resp.text);
    assert!(
        read_resp.text.contains("[Message from chat"),
        "{}",
        read_resp.text
    );
    assert!(read_resp.text.contains("Lead Chat"), "{}", read_resp.text);

    // Returned chat_id works with send_to_chat (queued while running).
    let BridgeAction::Immediate(send_resp) =
        dispatch_local_bridge_send(&mut app, auth, created_id, "second note".into(), 0)
    else {
        panic!("expected immediate send");
    };
    assert!(send_resp.ok, "{}", send_resp.text);
    end_run(&mut app, created_id);

    // Gap (e): send_to_chat to an idle chat must NOT cancel pending wake-ups.
    let now = sc_core::now();
    app.store
        .set_wakeup(created_id, now + 3600, "keep wake", "agent", now)
        .unwrap();
    let BridgeAction::Immediate(send_idle) =
        dispatch_local_bridge_send(&mut app, auth, created_id, "ping idle".into(), 0)
    else {
        panic!("expected immediate idle send");
    };
    assert!(send_idle.ok, "{}", send_idle.text);
    assert_eq!(
        app.store.wakeup(created_id).unwrap().unwrap().note,
        "keep wake"
    );
    end_run(&mut app, created_id);

    // 5. Limit of 3 per turn: 2 more succeed (total 3), 4th fails.
    for i in 2..=3 {
        let res = project_action(
            &mut app,
            auth,
            &token,
            BridgeOp::CreateChat(CreateChat {
                project_id: proj_b.id,
                message: format!("msg {i}"),
                agent: None,
                model: None,
                effort: None,
                workflow: None,
                title: Some(format!("Chat {i}")),
                wait_seconds: 0,
            }),
        )
        .unwrap();
        let BridgeAction::Immediate(r) = res else {
            panic!("expected immediate");
        };
        assert!(r.ok);
        end_run(&mut app, parse_chat_id(&r.text));
    }
    let fourth_err = project_action(
        &mut app,
        auth,
        &token,
        BridgeOp::CreateChat(CreateChat {
            project_id: proj_b.id,
            message: "msg 4".into(),
            agent: None,
            model: None,
            effort: None,
            workflow: None,
            title: None,
            wait_seconds: 0,
        }),
    )
    .err()
    .unwrap();
    assert!(fourth_err.contains("at most three"), "{fourth_err}");
    end_run(&mut app, caller_id);

    // 6. New turn resets the limit; Auto without Full -> Auto, Auto with Full -> Manual,
    //    and phone / unknown turn without allow_phone_approvals -> Manual.
    let (auth_auto, tok_auto) =
        attach_bridge_turn(&mut app, caller_id, RunMode::Auto, false, false);
    let BridgeAction::Immediate(r_auto) = project_action(
        &mut app,
        auth_auto,
        &tok_auto,
        BridgeOp::CreateChat(CreateChat {
            project_id: proj_b.id,
            message: "auto ok".into(),
            agent: None,
            model: None,
            effort: None,
            workflow: None,
            title: None,
            wait_seconds: 0,
        }),
    )
    .unwrap() else {
        panic!("expected immediate");
    };
    let auto_id = parse_chat_id(&r_auto.text);
    assert_eq!(app.session(auto_id).unwrap().mode, RunMode::Auto);
    end_run(&mut app, auto_id);
    end_run(&mut app, caller_id);

    let (auth_full, tok_full) = attach_bridge_turn(&mut app, caller_id, RunMode::Auto, true, false);
    let BridgeAction::Immediate(r_full) = project_action(
        &mut app,
        auth_full,
        &tok_full,
        BridgeOp::CreateChat(CreateChat {
            project_id: proj_b.id,
            message: "full gives manual".into(),
            agent: None,
            model: None,
            effort: None,
            workflow: None,
            title: None,
            wait_seconds: 0,
        }),
    )
    .unwrap() else {
        panic!("expected immediate");
    };
    let full_child = parse_chat_id(&r_full.text);
    assert_eq!(app.session(full_child).unwrap().mode, RunMode::Manual);
    assert!(!app.session(full_child).unwrap().yolo);
    end_run(&mut app, full_child);
    end_run(&mut app, caller_id);

    // Phone turn with allow_phone_approvals=false: Auto -> Manual, last_turn_from_phone=Some(true).
    app.config.allow_phone_approvals = false;
    let (auth_phone, tok_phone) =
        attach_bridge_turn(&mut app, caller_id, RunMode::Auto, false, true);
    let BridgeAction::Immediate(r_phone) = project_action(
        &mut app,
        auth_phone,
        &tok_phone,
        BridgeOp::CreateChat(CreateChat {
            project_id: proj_b.id,
            message: "from phone".into(),
            agent: None,
            model: None,
            effort: None,
            workflow: None,
            title: None,
            wait_seconds: 0,
        }),
    )
    .unwrap() else {
        panic!("expected immediate");
    };
    let phone_child = parse_chat_id(&r_phone.text);
    assert_eq!(app.session(phone_child).unwrap().mode, RunMode::Manual);
    assert_eq!(app.store.last_turn_from_phone(phone_child), Some(true));
    end_run(&mut app, phone_child);
    end_run(&mut app, caller_id);

    // 7. UI text: sidebar subtitle + creator label for existing and deleted creator.
    let row = ui::chat_row(app.session(created_id).unwrap(), false, None, 0, 0);
    assert!(
        row.subtitle.contains(" · Created by an agent"),
        "{}",
        row.subtitle
    );
    app.select_chat(created_id);
    assert_eq!(app.window.get_creator_label(), "Created by Lead Chat");
    assert_eq!(app.window.get_creator_id(), caller_id.to_string());

    app.remove_chat(caller_id);
    assert_eq!(app.window.get_creator_label(), "Created by another chat");
    assert_eq!(app.window.get_creator_id(), "");

    // 8. Reopen store (simulating restart): agent-created chat STILL cannot create chats!
    drop(app);
    let reopened = Store::open(&db_path).unwrap();
    let mut app2 = App::new(MainWindow::new().unwrap(), reopened, Config::default());
    let (child_auth, child_tok) =
        attach_bridge_turn(&mut app2, created_id, RunMode::Manual, false, false);
    let err = project_action(
        &mut app2,
        child_auth,
        &child_tok,
        BridgeOp::CreateChat(CreateChat {
            project_id: proj_b.id,
            message: "nested".into(),
            agent: None,
            model: None,
            effort: None,
            workflow: None,
            title: None,
            wait_seconds: 0,
        }),
    )
    .err()
    .unwrap();
    assert_eq!(err, CREATED_CHAT_LIMIT);
    end_run(&mut app2, created_id);
}

#[test]
fn vm_too_old_and_vm_create_chat_sidebar_import() {
    if !in_child("vm_too_old_and_vm_create_chat_sidebar_import") {
        return;
    }
    let dir = tempfile::tempdir().unwrap();
    let store = Store::in_memory().unwrap();
    let local_proj = Project::new(dir.path().to_str().unwrap(), Target::Local);
    let vm_proj = Project::new("/srv/repo", Target::Remote { name: "vm".into() });
    store.upsert_project(&local_proj).unwrap();
    store.upsert_project(&vm_proj).unwrap();

    let mut caller = Session::new(&local_proj, Provider::Claude);
    caller.title = "Desktop Lead".into();
    let caller_id = caller.id;
    store.upsert_session(&caller).unwrap();
    store.set_last_turn_from_phone(caller_id, false).unwrap();

    let config = Config {
        targets: sc_core::config::targets_from_text("vm -").unwrap(),
        ..Default::default()
    };
    let mut app = App::new(MainWindow::new().unwrap(), store, config);
    let rx = crate::remote::connect_for_test(&mut app, "vm");

    // 1. Old daemon sends Sessions with can_create_chat: false -> clear error.
    crate::remote::handle_for_test(
        &mut app,
        "vm",
        ServerMsg::Sessions {
            can_create_chat: false,
            sessions: vec![],
            deleted: vec![],
        },
    );
    let (auth, token) = attach_bridge_turn(&mut app, caller_id, RunMode::Manual, false, false);
    let err = project_action(
        &mut app,
        auth,
        &token,
        BridgeOp::CreateChat(CreateChat {
            project_id: vm_proj.id,
            message: "run on vm".into(),
            agent: None,
            model: None,
            effort: None,
            workflow: None,
            title: Some("VM task".into()),
            wait_seconds: 0,
        }),
    )
    .err()
    .unwrap();
    assert_eq!(
        err,
        "Update the agent service on the VM to create chats there."
    );

    // 2. Updated daemon sends Sessions with can_create_chat: true -> forwards CreateAgentChat.
    crate::remote::handle_for_test(
        &mut app,
        "vm",
        ServerMsg::Sessions {
            can_create_chat: true,
            sessions: vec![],
            deleted: vec![],
        },
    );
    // Drain initial connect messages.
    while rx.try_recv().is_ok() {}

    let action = project_action(
        &mut app,
        auth,
        &token,
        BridgeOp::CreateChat(CreateChat {
            project_id: vm_proj.id,
            message: "run on vm".into(),
            agent: None,
            model: None,
            effort: None,
            workflow: None,
            title: Some("VM task".into()),
            wait_seconds: 0,
        }),
    )
    .unwrap();
    assert!(matches!(action, BridgeAction::WaitRemote(_)));

    let sent = rx.try_recv().expect("CreateAgentChat sent to VM");
    match sent {
        ClientMsg::CreateAgentChat { creation, .. } => {
            assert_eq!(creation.workdir, "/srv/repo");
            assert_eq!(creation.title, "VM task");
            assert_eq!(creation.caller_id, caller_id);
            assert!(!creation.chat.yolo);
        }
        other => panic!("unexpected msg: {other:?}"),
    }

    // 3. When VM broadcasts Sessions containing the new VM chat with created_by,
    //    it is imported and appears in the sidebar with created_by.
    let vm_chat_id = Uuid::new_v4();
    crate::remote::handle_for_test(
        &mut app,
        "vm",
        ServerMsg::Sessions {
            can_create_chat: true,
            sessions: vec![SessionInfo {
                created_by: Some(caller_id),
                needs_approval: false,
                session_id: vm_chat_id,
                workdir: "/srv/repo".into(),
                provider: Provider::Claude,
                model: None,
                title: "VM task".into(),
                updated_at: sc_core::now(),
                running: true,
                last_seq: 1,
                conversation_id: None,
                yolo: false,
                mode: RunMode::Manual,
                effort: None,
                workflow: None,
                used_model: None,
                used_effort: None,
                continue_on_reset: Some(false),
                wakeup_at: None,
                account: None,
                archived: false,
                archived_at: None,
                helper_total: 0,
                helper_running: 0,
                helper_active: 0,
            }],
            deleted: vec![],
        },
    );
    crate::remote::poll(&mut app);
    let imported = app.session(vm_chat_id).expect("imported VM chat in app");
    assert_eq!(imported.created_by, Some(caller_id));
    let row = ui::chat_row(imported, false, None, 0, 0);
    assert!(
        row.subtitle.contains(" · Created by an agent"),
        "{}",
        row.subtitle
    );
    end_run(&mut app, caller_id);
}
