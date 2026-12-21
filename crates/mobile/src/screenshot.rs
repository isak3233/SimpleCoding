use super::*;
use sc_core::{AgentEvent as E, protocol::DirEntry};
use slint::platform::{
    Platform, WindowAdapter,
    software_renderer::{MinimalSoftwareWindow, RepaintBufferType},
};
use std::rc::Rc;

pub(super) struct Headless;
impl Platform for Headless {
    fn create_window_adapter(&self) -> Result<Rc<dyn WindowAdapter>, slint::PlatformError> {
        Ok(MinimalSoftwareWindow::new(RepaintBufferType::NewBuffer))
    }
}

pub fn screenshots(dir: &Path) -> Result<()> {
    slint::platform::set_platform(Box::new(Headless))?;
    fs::create_dir_all(dir)?;
    let w = Phone::new()?;
    w.invoke_preview_dark();
    w.show()?;
    w.window().set_size(slint::PhysicalSize::new(412, 915));
    let save = |page, name: &str| -> Result<()> {
        w.set_page(page);
        slint::platform::update_timers_and_animations();
        let pixels = w.window().take_snapshot()?;
        image::save_buffer(
            dir.join(name),
            pixels.as_bytes(),
            pixels.width(),
            pixels.height(),
            image::ColorType::Rgba8,
        )?;
        Ok(())
    };
    save(0, "pair.png")?;
    w.set_vm("Studio VM".into());
    w.set_online(true);
    let sessions = [
        "Review the new search flow",
        "Add keyboard shortcuts",
        "Fix offline sync",
        "Update the API guide",
        "Polish the welcome screen",
    ]
    .into_iter()
    .enumerate()
    .map(|(i, title)| {
        let mut s = session(
            if i < 3 {
                "/home/alex/code/SimpleCoding"
            } else {
                "/home/alex/code/Notebook"
            },
            (i % 3) as i32,
            "",
            false,
        );
        s.title = title.into();
        s.updated_at -= [50, 720, 3600, 14400, 86400][i];
        s.running = i == 0;
        s.needs_approval = s.running;
        s
    })
    .collect();
    let sessions = show_sessions(&w, sessions, &Computers::default(), &HashMap::new());
    let recent = [
        folders::folder("/home/alex/code/SimpleCoding"),
        folders::folder("/home/alex/code/Notebook"),
    ];
    w.set_folders(ModelRc::from(recent.as_slice()));
    save(1, "chats.png")?;
    save(1, "mobile-approval-list-dark.png")?;
    w.invoke_preview_light();
    save(1, "mobile-approval-list-light.png")?;
    w.invoke_preview_dark();
    let computer_id = Uuid::new_v4();
    let computers = Computers {
        hosts: vec![sc_core::protocol::ComputerInfo {
            computer_id,
            name: "Studio".into(),
            capabilities: Default::default(),
            online: true,
            last_seen: sc_core::now(),
        }],
        sessions: HashMap::from([(computer_id, sessions[2..].to_vec())]),
        current: None,
    };
    show_sessions(&w, sessions.clone(), &computers, &HashMap::new());
    save(1, "computers.png")?;
    show_sessions(&w, sessions.clone(), &Computers::default(), &HashMap::new());
    let providers = Provider::ALL
        .into_iter()
        .enumerate()
        .map(|(i, provider)| sc_core::protocol::ProviderUsage {
            provider,
            checked_at: sc_core::now() - 180,
            windows: ["5h", "Week"]
                .into_iter()
                .enumerate()
                .map(|(j, name)| sc_core::LimitWindow {
                    name: name.into(),
                    used_percent: [[31., 32.], [74., 48.], [92., 64.]][i][j],
                    resets_at: Some(sc_core::now() + [8070, 223230][j]),
                })
                .collect(),
            tokens_7d: sc_core::protocol::TokenTotals {
                input: [1240000, 42000, 8200][i],
                output: [45200, 4500, 980][i],
                cost_usd: (i == 0).then_some(3.21),
            },
            error: None,
        })
        .collect::<Vec<_>>();
    usage::show(&w, &providers);
    save(7, "usage.png")?;
    save(2, "new-chat-step1.png")?;

    // Folder browser screenshot (dark + light)
    let entries = vec![
        DirEntry {
            name: ".cache".into(),
            is_dir: true,
            git: false,
            hidden: true,
        },
        DirEntry {
            name: "Notebook".into(),
            is_dir: true,
            git: true,
            hidden: false,
        },
        DirEntry {
            name: "SimpleCoding".into(),
            is_dir: true,
            git: true,
            hidden: false,
        },
        DirEntry {
            name: "scratch".into(),
            is_dir: true,
            git: false,
            hidden: false,
        },
    ];
    folders::show(
        &w,
        "/home/alex/code",
        Some("/home/alex".into()),
        &entries,
        false,
    );
    save(5, "folder-browser.png")?;

    // New chat step 2
    w.set_selected_folder("/home/alex/code/SimpleCoding".into());
    w.set_selected_folder_name("SimpleCoding".into());
    new_chat::vm_agent(&w, &Default::default(), 0);
    w.set_new_leader(true);
    w.set_new_full(false);
    w.set_new_prompt("Add markdown rendering and folder browser tests.".into());
    save(6, "new-chat-step2.png")?;
    w.set_model_index(8);
    save(6, "new-chat-version.png")?;
    use slint::platform::{Key, PointerEventButton, WindowEvent};
    let position = slint::LogicalPosition::new(200., 283.);
    let button = PointerEventButton::Left;
    w.window()
        .dispatch_event(WindowEvent::PointerPressed { position, button });
    w.window()
        .dispatch_event(WindowEvent::PointerReleased { position, button });
    save(6, "new-chat-picker.png")?;
    w.window().dispatch_event(WindowEvent::KeyPressed {
        text: Key::Escape.into(),
    });
    w.set_model_index(w.get_models().row_count() as i32 - 1);
    w.set_new_model("my-model".into());
    save(6, "new-chat-custom.png")?;

    // Markdown-heavy chat + collapsed tool call + Side agent reply card
    let mut c = Chat::new(sessions[0].clone(), true);
    let events = [
        E::Limits { windows: providers[0].windows.clone() },
        E::Context { used: 45000, window: 1000000 },
        E::User { during_work:false,
            text: "Review the search panel and summarize what needs fixing.".into(),
        },
        E::ToolCall {
            id: "1".into(),
            name: "Read".into(),
            input: "src/search.rs".into(),
        },
        E::ToolResult {
            id: "1".into(),
            output: "124 lines".into(),
            is_error: false,
        },
        E::Text {
            text: concat!(
                "## Search findings\n\n",
                "Checked **empty query** handling and *keyboard navigation* in `src/search.rs`:\n\n",
                "- Empty queries now list the **five most recent projects** with proper hanging indent when items wrap across lines.\n",
                "- Clearing the field resets selection using `reset_selection()`.\n",
                "1. Add unit test for empty filter\n",
                "2. Check [Slint docs](https://slint.dev) for focus scope\n\n",
                "> Note: keep tool calls collapsed to one line on mobile.\n\n",
                "```rust\nfn reset_selection(idx: &mut usize) {\n    *idx = 0;\n}\n```"
            )
            .into(),
        },
    ];
    for event in events {
        c.apply(ServerMsg::Event {
            at: sc_core::now() - 300 + c.seq as i64 * 30,
            session_id: c.info.session_id,
            seq: c.seq + 1,
            event,
        });
    }
    w.set_bubbles(ModelRc::new(VecModel::default()));
    w.set_computer("Studio".into());
    show_chat(&w, &mut c);
    save(3, "computer-chat.png")?;
    c.approvals.apply(&E::ApprovalRequested {
        request: sc_core::ApprovalRequest {
            id: "request".into(),
            session_id: c.info.session_id,
            tool: "Bash".into(),
            summary: "gh --version".into(),
            input_json: r#"{"command":"gh --version"}"#.into(),
            created_at: sc_core::now(),
        },
    });
    show_chat(&w, &mut c);
    save(3, "mobile-approval-dark.png")?;
    w.invoke_preview_light();
    save(3, "mobile-approval-light.png")?;
    w.invoke_preview_dark();
    c.approvals = Default::default();
    show_chat(&w, &mut c);
    let mut queue = sc_core::queue::Queue::default();
    queue.add("Test empty searches".into(), sc_core::queue::Source::User);
    queue.add(
        "Fix keyboard navigation".into(),
        sc_core::queue::Source::Side,
    );
    show_queue(&w, &queue.0);
    w.set_running(true);
    save(3, "mobile-queue-dark.png")?;
    w.invoke_preview_light();
    save(3, "mobile-queue-light.png")?;
    w.invoke_preview_dark();
    show_queue(&w, &[]);
    w.set_computer("".into());
    c.dirty_from = 0;
    let mut side = side::Side::default();
    let _ = side.start(&c, "Also log empty search queries in FIXES.md");
    side.observe_side(
        1,
        &ServerMsg::Event {
            at: sc_core::now(),
            session_id: sc_core::side::side_id(c.info.session_id),
            seq: 1,
            event: E::Text {
                text:
                    "Added a checklist item to **FIXES.md** and queued a task for the main agent."
                        .into(),
            },
        },
    );
    side.observe_side(
        2,
        &ServerMsg::Done {
            at: sc_core::now(),
            session_id: sc_core::side::side_id(c.info.session_id),
            seq: 2,
            status: sc_core::RunStatus::Done,
        },
    );
    c.side_replies(&side);
    w.set_bubbles(ModelRc::new(VecModel::default()));
    show_chat(&w, &mut c);
    w.set_show_note(true);
    w.set_note("Check scroll position on keyboard open".into());
    save(3, "chat.png")?;

    w.set_show_note(false);
    w.set_summary_blocks(ModelRc::from(
        render::blocks(concat!(
            "**Goal**\n- Review the new search flow.\n\n",
            "**Done**\n- Checked empty queries and keyboard navigation in `src/search.rs`.\n\n",
            "**Now**\n- Testing selection after clearing the search field.\n\n",
            "**Helper agents**\n- Added a checklist to **FIXES.md**.\n\n",
            "**Next / blocked**\n- Verify focus when the keyboard opens."
        ))
        .as_slice(),
    ));
    w.set_summary_time("Updated 2 min ago".into());
    w.set_summary_open(true);
    save(3, "summary.png")?;

    // Light theme checks
    w.invoke_preview_light();
    save(3, "summary-light.png")?;
    w.set_summary_open(false);
    save(3, "chat-light.png")?;
    let now = sc_core::now_millis();
    let done = sc_core::Task {
        id: Uuid::new_v4(), session_id: c.info.session_id,
        provider: Provider::Codex, model: Some("GPT-5".into()),
        prompt: "Test **keyboard navigation** in the search panel.\n\n- Check the empty query\n- Verify selection after clearing the field".into(),
        workdir: c.info.workdir.clone(), worktree: Some("fix/search-focus".into()),
        status: sc_core::RunStatus::Done, result: "**Both tests passed.** Clearing the field now resets the selection.".into(),
        log: "Text: I’ll check how `reset_selection()` handles an empty query.\nTool: Read src/search.rs\nTool: Shell cargo test search\nError: Expected index 0, found 3.\nText: I moved the reset before filtering and reran **both tests**.\nTool: Shell cargo test search".into(),
        created_at: now-155000, updated_at: now-35000,
    };
    let active = sc_core::Task {
        id: Uuid::new_v4(),
        provider: Provider::Claude,
        model: Some("Sonnet".into()),
        prompt: "Review focus behavior on Android".into(),
        status: sc_core::RunStatus::Running,
        created_at: now - 67000,
        updated_at: now,
        result: String::new(),
        worktree: None,
        log: "Text: Checking the mobile view.\nTool: Read mobile.slint".into(),
        ..done.clone()
    };
    let tasks = [done, active];
    show_sessions(
        &w,
        sessions.clone(),
        &Computers::default(),
        &HashMap::from([(c.info.session_id, tasks.to_vec())]),
    );
    w.set_bubbles(ModelRc::from(
        [
            render::bubble(
                "You",
                "Review the search panel. Delegate the keyboard and Android checks.",
                false,
                false,
                now / 1000 - 180,
            ),
            render::bubble(
                "Claude Code",
                "I started two helpers. I’ll review the **empty query** behavior while they work.",
                false,
                false,
                now / 1000 - 160,
            ),
        ]
        .as_slice(),
    ));
    helpers::cards(&w, &tasks);
    for suffix in ["", "-light"] {
        if suffix.is_empty() {
            w.invoke_preview_dark();
        } else {
            w.invoke_preview_light();
        }
        save(1, &format!("helper-list{suffix}.png"))?;
        save(3, &format!("helper-chat{suffix}.png"))?;
        w.set_helpers_open(true);
        save(3, &format!("helpers{suffix}.png"))?;
        w.set_helpers_open(false);
        helpers::detail(&w, &tasks[0]);
        save(3, &format!("helper-detail{suffix}.png"))?;
        w.set_detail_open(false);
    }
    save(7, "usage-light.png")?;
    use sc_core::protocol::{
        ComputerCapabilities, ComputerProject, ComputerProvider, ComputerWorkflow,
    };
    let mut studio = computers.hosts[0].clone();
    studio.capabilities = ComputerCapabilities {
        projects: recent
            .iter()
            .map(|p| ComputerProject {
                project_id: Uuid::new_v4(),
                name: p.name.to_string(),
                path: p.path.to_string(),
                workflows: vec![],
            })
            .collect(),
        providers: vec![Provider::Claude, Provider::Codex]
            .into_iter()
            .map(|provider| {
                let (models, model_names) = sc_core::models::defaults(provider).into_iter().unzip();
                ComputerProvider {
                    provider,
                    installed: true,
                    models,
                    model_names,
                }
            })
            .collect(),
        workflows: vec![ComputerWorkflow {
            id: "leader".into(),
            name: "Leader".into(),
        }],
        allow_yolo: false,
        allow_approvals: true,
    };
    let hosts = [
        studio,
        sc_core::protocol::ComputerInfo {
            computer_id: Uuid::new_v4(),
            name: "Laptop".into(),
            online: false,
            last_seen: 0,
            capabilities: Default::default(),
        },
    ];
    new_chat::destinations(&w, &hosts);
    w.set_host_id(computer_id.to_string().into());
    w.set_new_prompt("Review the changes to the search panel.".into());
    for suffix in ["dark", "light"] {
        if suffix == "dark" {
            w.invoke_preview_dark()
        } else {
            w.invoke_preview_light()
        }
        save(8, &format!("where-{suffix}.png"))?;
        new_chat::projects(&w, &hosts, "")?;
        save(9, &format!("projects-{suffix}.png"))?;
        new_chat::select(
            &w,
            &hosts,
            hosts[0].capabilities.projects[0]
                .project_id
                .to_string()
                .into(),
        )?;
        w.set_model_index(1);
        save(6, &format!("computer-new-{suffix}.png"))?;
    }
    save(5, "folder-browser-light.png")
}
