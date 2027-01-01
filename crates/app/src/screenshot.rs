//! Rendera demovyer utan fönstersystem eller externa agentprocesser.
use crate::{
    App, CliRow, LimitBar, MainWindow, PhoneRow, QuestionOption, QuestionView, TokenRow, UsageRow,
};
use anyhow::{Result, ensure};
use sc_core::{Message, Project, Provider, Role, RunMode, RunStatus, Session, Target, Task};
use sc_store::Store;
use slint::platform::{
    Platform, WindowAdapter,
    software_renderer::{MinimalSoftwareWindow, RepaintBufferType},
};
use slint::{ComponentHandle, Model, PhysicalSize, PlatformError};
use std::{path::Path, rc::Rc};
use uuid::Uuid;

struct Headless;

#[cfg(test)]
thread_local!(static COPIED: std::cell::RefCell<String> = const { std::cell::RefCell::new(String::new()) });

impl Platform for Headless {
    fn create_window_adapter(&self) -> Result<Rc<dyn WindowAdapter>, PlatformError> {
        Ok(MinimalSoftwareWindow::new(RepaintBufferType::NewBuffer))
    }
    #[cfg(test)]
    fn set_clipboard_text(&self, text: &str, _: slint::platform::Clipboard) {
        COPIED.with(|c| *c.borrow_mut() = text.to_owned());
    }
}

fn seed(store: &Store) -> Result<(Uuid, Uuid)> {
    let project = Project::new("/demo/SimpleCoding", Target::Local);
    store.upsert_project(&project)?;
    let vm_project = Project::new(
        "/home/dev/api-server",
        Target::Remote {
            name: "dev-vm".into(),
        },
    );
    store.upsert_project(&vm_project)?;
    let mut vm_chat = Session::new(&vm_project, Provider::Claude);
    vm_chat.title = "Fix the login timeout".into();
    store.upsert_session(&vm_chat)?;
    let mut other = Session::new(&project, Provider::Claude);
    other.title = "Plan search".into();
    other.model = Some("claude-opus-5-5".into());
    store.upsert_session(&other)?;
    let other_id = other.id;
    let mut chat = Session::new(&project, Provider::Codex);
    chat.model = Some("gpt-6.3-astra".into());
    chat.title = "Title for empty chats".into();
    store.upsert_session(&chat)?;
    let id = chat.id;
    let mut question = Message::new(
        id,
        Role::User,
        "",
        "Show a default title for unnamed chats.",
    );
    question.created_at -= 120_000;
    store.add_message(&question)?;
    store.add_message(&Message::new(id,Role::Assistant,"","## New default title\n- Replace **empty** names with `New chat`.\n- Keep existing names.\n\n```rust\nlet title = name.unwrap_or(\"New chat\");\n```"))?;
    let mut edit = Message::new(id, Role::Tool, "Edit", "src/chat.rs");
    edit.detail =
        "- let title = name.unwrap_or_default();\n+ let title = name.unwrap_or(\"New chat\");"
            .into();
    store.add_message(&edit)?;
    store.add_message(&Message::new(
        id,
        Role::Error,
        "",
        "Quota exhausted. Try again at 14:00.",
    ))?;
    store.add_message(&Message::new(id, Role::Info, "", "Changes saved locally."))?;
    store.upsert_task(&Task {
        id: Uuid::new_v4(),
        session_id: id,
        provider: Provider::Claude,
        model: None,
        prompt: "Test the default title for new chats".into(),
        workdir: project.path,
        worktree: None,
        status: RunStatus::Done,
        result: "Both tests passed.".into(),
        log: "Text: I'll add a test for the default title first.\nTool: Read {\"file_path\":\"src/chat.rs\"}\nTool: Edit src/chat.rs\nText: The test is in place. Running it now.\nTool: Bash cargo test -p simplecoding chat::\nFailed: 1 test failed: title_is_new_chat\nText: Fixed the expected value; **both tests pass** now.\n".into(),
        created_at: chat.updated_at,
        updated_at: chat.updated_at,
    })?;
    Ok((id, other_id))
}

/// Ledaren väntar på uppgiften: en rapportrad som från en riktig beställning.
fn expect_report(store: &Store, leader: &Session, task_id: Uuid) -> Result<()> {
    store.add_task_request(&sc_store::TaskRequest {
        task_id,
        spec: crate::relay::turn(leader, String::new(), String::new()),
        trusted: false,
        timeout: std::time::Duration::from_secs(60),
    })?;
    store.remove_task_request(task_id)?;
    Ok(())
}

fn app_store_task(app: &App, chat: Uuid) -> Uuid {
    app.store.tasks(chat).unwrap()[0].id
}

/// Startsidan *Projects*: kort, kvot och rangordning, och ett projekts Roadmap.
fn start_page_views(
    app: &mut App,
    w: &MainWindow,
    save: &dyn Fn(&str) -> Result<()>,
) -> Result<()> {
    let sizes = [
        ("wide", 1700, 960),
        ("normal", 1160, 900),
        ("narrow", 960, 640),
    ];
    let size = w.window().size();
    let both = |name: &str| -> Result<()> {
        for (width_name, width, height) in sizes {
            w.window().set_size(PhysicalSize::new(width, height));
            for theme in ["light", "dark"] {
                w.invoke_set_dark(theme == "dark");
                for _ in 0..3 {
                    slint::platform::update_timers_and_animations();
                    w.window().take_snapshot()?;
                }
                save(&format!("start-{name}-{width_name}-{theme}.png"))?;
            }
        }
        Ok(())
    };
    let temp = tempfile::tempdir()?;
    let notes = |open: usize, done: usize| {
        "- [ ] Make the settings page easier to read, with shorter texts and clearer groups.\n"
            .repeat(open)
            + &"- [x] Add a dark theme.\n".repeat(done)
    };
    let names = [
        ("website", 3, 5),
        ("mobile-app", 0, 8),
        ("design-system-with-a-very-long-name", 6, 1),
        ("api", 1, 0),
        ("scripts", 0, 0),
    ];
    let mut projects = Vec::new();
    for (name, open, done) in names {
        let dir = temp.path().join(name);
        std::fs::create_dir_all(&dir)?;
        std::fs::write(dir.join("ROADMAP.md"), notes(open, done))?;
        std::fs::write(dir.join("FIXES.md"), notes(done / 2, open))?;
        let project = Project::new(&dir.to_string_lossy(), Target::Local);
        app.store.upsert_project(&project)?;
        projects.push(project);
    }
    app.config.accounts.push(sc_core::config::AgentAccount {
        id: "work".into(),
        provider: Provider::Claude,
        label: "Work".into(),
        target: None,
    });
    let mut chat = Session::new(&projects[0], Provider::Claude);
    chat.title = "Start page demo".into();
    app.store.upsert_session(&chat)?;
    for (provider, turns) in [(Provider::Claude, 14), (Provider::Codex, 6)] {
        for _ in 0..turns {
            app.store
                .add_usage(chat.id, provider, "", 1000, 100, None)?;
        }
    }
    app.reload();

    let clear = |app: &App| -> Result<()> {
        for key in [
            "limits:claude:local",
            "limits:claude:local:account:work",
            "limits:codex:local",
            "limits:antigravity:local",
        ] {
            app.store.set_meta(key, "")?;
        }
        Ok(())
    };
    let set = |app: &App, provider, account, used: &[(&str, f64, i64)]| {
        let windows = used
            .iter()
            .map(|&(name, used_percent, resets_in)| sc_core::LimitWindow {
                name: name.into(),
                used_percent,
                resets_at: Some(sc_core::now() + resets_in),
            })
            .collect();
        crate::usage::save_limits(app, provider, &Target::Local, account, windows);
    };

    clear(app)?;
    set(
        app,
        Provider::Claude,
        None,
        &[("5 hours", 100.0, 7200), ("Week", 64.0, 300_000)],
    );
    set(
        app,
        Provider::Claude,
        Some("work"),
        &[("5 hours", 82.0, 3600), ("Week", 91.0, 90_000)],
    );
    set(
        app,
        Provider::Codex,
        None,
        &[("5 hours", 23.0, 9000), ("Week", 48.0, 400_000)],
    );
    set(
        app,
        Provider::Antigravity,
        None,
        &[
            ("Gemini · Week", 30.0, 400_000),
            ("Claude/GPT · Week", 5.0, 400_000),
        ],
    );
    app.open_home();
    both("mixed")?;

    clear(app)?;
    set(
        app,
        Provider::Claude,
        None,
        &[("5 hours", 100.0, 7200), ("Week", 64.0, 300_000)],
    );
    set(
        app,
        Provider::Claude,
        Some("work"),
        &[("5 hours", 40.0, 3600), ("Week", 100.0, 190_000)],
    );
    set(
        app,
        Provider::Codex,
        None,
        &[("5 hours", 100.0, 12_600), ("Week", 48.0, 400_000)],
    );
    set(
        app,
        Provider::Antigravity,
        None,
        &[
            ("Gemini · Week", 100.0, 400_000),
            ("Claude/GPT · Week", 100.0, 500_000),
        ],
    );
    app.open_home();
    ensure!(
        w.get_agent_headline()
            .contains("work again in 2\u{a0}h (Claude Code)"),
        "headline: {}",
        w.get_agent_headline()
    );
    both("all-out")?;

    clear(app)?;
    set(
        app,
        Provider::Claude,
        None,
        &[("5 hours", 100.0, 7200), ("Week", 64.0, 300_000)],
    );
    w.set_rank_days(30);
    app.open_home();
    both("unknown")?;
    w.set_rank_days(7);

    app.open_home_project(projects[2].id);
    both("notes")?;
    app.close_home_project();

    w.window().set_size(size);
    w.invoke_set_dark(false);
    for project in projects {
        app.delete_project(project.id);
    }
    app.config.accounts.pop();
    clear(app)?;
    Ok(())
}

/// Dialogen "Agent rules", med alla filer i tillfälliga mappar.
fn rules_views(app: &mut App, w: &MainWindow, save: &dyn Fn(&str) -> Result<()>) -> Result<()> {
    use crate::app::rules::{Next, Selected};
    use sc_core::rules::{Roots, RuleFile};
    let both = |name: &str| -> Result<()> {
        for theme in ["light", "dark"] {
            w.invoke_set_dark(theme == "dark");
            for _ in 0..3 {
                slint::platform::update_timers_and_animations();
                w.window().take_snapshot()?;
            }
            save(&format!("rules-{name}-{theme}.png"))?;
        }
        Ok(())
    };
    let temp = tempfile::tempdir()?;
    let roots = Roots::under(&temp.path().join("home"));
    let folder = temp.path().join("website");
    let write = |path: std::path::PathBuf, text: &str| -> Result<()> {
        std::fs::create_dir_all(path.parent().unwrap_or(&path))?;
        std::fs::write(path, text)?;
        Ok(())
    };
    write(
        folder.join("CLAUDE.md"),
        "# Website\n\nRules for every agent working on the site.\n\n- Run `npm test` before you finish.\n- Keep UI text short and simple.\n\n## Layout\n\nPages live in `src/pages`, shared parts in `src/components`.\n",
    )?;
    write(folder.join("AGENTS.md"), "Follow CLAUDE.md.\n")?;
    write(
        roots.claude.join("CLAUDE.md"),
        "# About me\n\nAnswer in Swedish.\n",
    )?;
    write(roots.codex.join("AGENTS.md"), "Prefer small commits.\n")?;
    std::fs::create_dir_all(roots.accounts.join("claude").join("work"))?;
    sc_core::rules::keep_copy(
        &roots,
        RuleFile::ClaudeGlobal,
        "dev-vm",
        "# About me\n\nAnswer in English.\n",
    )
    .map_err(anyhow::Error::msg)?;

    let project = Project::new(&folder.to_string_lossy(), Target::Local);
    app.store.upsert_project(&project)?;
    let mut chat = Session::new(&project, Provider::Claude);
    chat.title = "Agent rules demo".into();
    app.store.upsert_session(&chat)?;
    app.reload();
    app.select_chat(chat.id);
    let targets = app.config.targets.clone();
    app.config.targets =
        sc_core::config::targets_from_text("dev-vm dev@example").map_err(anyhow::Error::msg)?;
    app.config.accounts.push(sc_core::config::AgentAccount {
        id: "work".into(),
        provider: Provider::Claude,
        label: "Work".into(),
        target: None,
    });
    app.rules.roots_override = Some(roots);
    let rules = w.global::<crate::Rules>();

    app.rules_show();
    let file = |file: RuleFile| Selected::File(file.into());
    app.rules_go(Next::Select(file(RuleFile::ClaudeProject)));
    ensure!(
        rules.get_open() && rules.get_exists(),
        "the project file should be shown"
    );
    both("read")?;

    app.rules_edit();
    let draft = format!("{}\n## Git\n\n- One commit per task.\n", app.rules.draft);
    rules.set_draft(draft.as_str().into());
    app.rules_draft_edited(&draft);
    both("edit")?;

    // Filen ändras på disk medan den redigeras.
    std::fs::write(
        folder.join("CLAUDE.md"),
        "# Website\n\nChanged elsewhere.\n",
    )?;
    app.rules_save(false);
    ensure!(rules.get_changed(), "the change on disk should be reported");
    both("changed")?;
    app.rules_cancel();

    app.rules_go(Next::Select(file(RuleFile::GeminiProject)));
    ensure!(!rules.get_exists(), "GEMINI.md should be missing");
    both("missing")?;

    app.rules_go(Next::Select(file(RuleFile::ClaudeProject)));
    app.rules_request_delete();
    both("delete")?;
    rules.set_confirm_delete(false);

    let copy = app.rules.copies.first().map(|c| c.name.clone());
    ensure!(copy.is_some(), "the kept copy should be listed");
    app.rules_go(Next::Select(Selected::Copy(copy.unwrap_or_default())));
    rules.invoke_toggle_show_all();
    app.rules_sync_ui();
    both("copy-all")?;
    // Knappen går genom `with_app`, som skärmbilderna inte har.
    rules.set_show_all(false);

    let size = w.window().size();
    w.window().set_size(PhysicalSize::new(900, 640));
    app.rules_go(Next::Select(file(RuleFile::ClaudeProject)));
    app.rules_sync_ui();
    both("small")?;
    app.rules_edit();
    both("small-edit")?;
    app.rules_cancel();
    w.window().set_size(size);

    app.rules_go(Next::Close);
    app.rules.roots_override = None;
    app.config.targets = targets;
    app.config.accounts.pop();
    app.delete_project(project.id);
    Ok(())
}

/// Läge, plan, exakta modellnamn, borttagning och textstorlek.
fn mode_and_plan_views(
    app: &mut App,
    w: &MainWindow,
    save: &dyn Fn(&str) -> Result<()>,
) -> Result<()> {
    let both = |name: &str| -> Result<()> {
        for theme in ["light", "dark"] {
            w.invoke_set_dark(theme == "dark");
            // Flera varv: först ändringshanterarna, sedan layouten de påverkar.
            for _ in 0..3 {
                slint::platform::update_timers_and_animations();
                w.window().take_snapshot()?;
            }
            let (at, bottom) = (w.invoke_chat_scroll_pos(), w.invoke_chat_scroll_bottom());
            ensure!(
                (at - bottom).abs() < 1.0,
                "{name}: chat at {at}, not at its end {bottom}"
            );
            let top = w.invoke_chat_top_offset();
            ensure!(top.abs() < 1.0, "{name}: chat drawn {top} px from its top");
            save(&format!("{name}-{theme}.png"))?;
        }
        Ok(())
    };
    let size = |width, height| w.window().set_size(PhysicalSize::new(width, height));
    let project = Project::new("/demo/Website", Target::Local);
    app.store.upsert_project(&project)?;
    let mut chat = Session::new(&project, Provider::Claude);
    chat.title = "Dark mode for the settings page".into();
    chat.mode = RunMode::Plan;
    app.store.upsert_session(&chat)?;
    app.store.set_default_model(
        &Target::Local,
        Provider::Claude,
        Some("claude-opus-5-6"),
        Some("high"),
    )?;
    app.store
        .set_used_model(chat.id, "claude-opus-5-6", Some("high"))?;
    app.reload();
    app.select_chat(chat.id);
    let transcript = app.transcript(chat.id);
    transcript.add(Role::User, "", "Add a dark mode to the settings page.");
    transcript.add(
        Role::Assistant,
        "",
        "## Where the colors live\nAll colors are in `theme.css`; **three** files use them.\n\n| File | Colors |\n|---|---|\n| theme.css | 14 |\n| settings.tsx | 3 |\n\n```css\n:root { --page: #fff; --ink: #111; }\n```",
    );
    app.select_chat(chat.id);
    size(1160, 900);
    both("options-row")?;
    size(900, 640);
    both("options-row-narrow")?;
    w.set_running(true);
    both("options-row-running-narrow")?;
    w.set_running(false);

    let steps: String = (1..=14)
        .map(|i| format!("{i}. Update component {i} to use the theme variables.\n"))
        .collect();
    let plan = format!(
        "# Dark mode\n\nThe settings page gets a **Theme** choice.\n\n## Steps\n{steps}\n```css\n[data-theme=dark] {{ --page: #111; --ink: #eee; }}\n```"
    );
    app.transcript(chat.id)
        .apply(&sc_core::AgentEvent::ApprovalRequested {
            request: sc_core::ApprovalRequest {
                id: "plan".into(),
                session_id: chat.id,
                tool: "ExitPlanMode".into(),
                summary: "Dark mode".into(),
                input_json: serde_json::json!({ "plan": plan }).to_string(),
                created_at: sc_core::now(),
            },
        });
    app.select_chat(chat.id);
    size(1160, 900);
    both("plan-card")?;
    size(900, 640);
    both("plan-card-narrow")?;
    app.transcript(chat.id).approvals = Default::default();
    app.select_chat(chat.id);

    w.set_plan_strip(true);
    both("plan-strip-narrow")?;
    size(1160, 900);
    both("plan-strip")?;
    w.set_plan_strip(false);

    app.request_delete_chat(chat.id);
    ensure!(!w.get_deleting_chat().is_empty(), "delete should ask first");
    w.set_deleting_chat_running(true);
    both("delete-chat")?;
    // Esc avbryter, Enter tar bort.
    let press = |key: slint::platform::Key| {
        let text: slint::SharedString = key.into();
        w.window()
            .dispatch_event(slint::platform::WindowEvent::KeyPressed { text: text.clone() });
        w.window()
            .dispatch_event(slint::platform::WindowEvent::KeyReleased { text });
    };
    press(slint::platform::Key::Escape);
    ensure!(w.get_deleting_chat().is_empty(), "Esc should cancel");
    app.request_delete_chat(chat.id);
    slint::platform::update_timers_and_animations();
    let confirmed = Rc::new(std::cell::Cell::new(false));
    let seen = confirmed.clone();
    w.on_confirm_delete_chat(move |_| seen.set(true));
    press(slint::platform::Key::Return);
    ensure!(confirmed.get(), "Enter should delete");
    w.set_deleting_chat("".into());

    w.invoke_apply_zoom(1.5);
    w.invoke_show_zoom("150 %".into());
    w.invoke_set_input_text("Also remember the choice between visits.".into());
    both("zoom-150")?;
    size(900, 640);
    w.invoke_show_zoom("150 %".into());
    both("zoom-150-narrow")?;
    w.invoke_set_input_text("".into());
    both("zoom-150-empty-input-narrow")?;
    w.invoke_apply_zoom(1.0);
    w.invoke_show_zoom("".into());
    size(1160, 900);
    app.delete_project(project.id);
    Ok(())
}

/// Den egna fönsterramen (Windows).
fn frame_views(w: &MainWindow, save: &dyn Fn(&str) -> Result<()>) -> Result<()> {
    use slint::platform::WindowEvent;
    w.set_custom_frame(true);
    for theme in ["light", "dark"] {
        w.invoke_set_dark(theme == "dark");
        save(&format!("frame-{theme}.png"))?;
        w.set_settings_open(true);
        save(&format!("frame-settings-{theme}.png"))?;
        w.set_settings_open(false);
    }
    w.window().set_size(PhysicalSize::new(960, 640));
    w.set_window_maximized(true);
    w.set_window_focused(false);
    w.set_settings_open(true);
    save("frame-settings-small-unfocused.png")?;
    w.set_settings_open(false);
    w.set_window_focused(true);
    w.set_window_maximized(false);
    let position = slint::LogicalPosition::new(937., 18.);
    w.window()
        .dispatch_event(WindowEvent::PointerMoved { position });
    save("frame-close-hover.png")?;
    w.window().dispatch_event(WindowEvent::PointerExited);
    w.window().set_size(PhysicalSize::new(1160, 900));
    w.set_custom_frame(false);
    Ok(())
}

/// Leverantörerna i Settings (första starten, flera under en uppdatering) och Continue.
/// `agent_busy` är satt medan listan byggs, så att inga riktiga CLI:er körs.
fn provider_and_continue_views(
    app: &mut App,
    w: &MainWindow,
    chat: Uuid,
    save: &dyn Fn(&str) -> Result<()>,
) -> Result<()> {
    let themes = |name: &str| -> Result<()> {
        for theme in ["light", "dark"] {
            w.invoke_set_dark(theme == "dark");
            for _ in 0..3 {
                slint::platform::update_timers_and_animations();
                w.window().take_snapshot()?;
            }
            save(&format!("{name}-{theme}.png"))?;
        }
        Ok(())
    };
    let config = app.config.clone();

    app.config.awaiting_first_provider = true;
    app.refresh_provider_lists();
    app.open_settings();
    ensure!(w.get_first_provider() && w.get_cli_rows().row_count() == 0);
    themes("settings-first-start")?;
    w.set_new_account_provider(1);
    w.set_new_account_name("Work".into());
    save("settings-first-start-typed.png")?;
    w.set_new_account_provider(0);
    w.set_new_account_name("".into());
    w.set_settings_open(false);

    app.config.awaiting_first_provider = false;
    app.config
        .default_names
        .insert("claude".into(), "Private".into());
    for (provider, name) in [(Provider::Claude, "Work"), (Provider::Codex, "Team")] {
        app.config.accounts.push(sc_core::config::AgentAccount {
            id: name.to_lowercase(),
            provider,
            label: name.into(),
            target: None,
        });
    }
    app.refresh_provider_lists();
    w.set_agent_busy(true);
    app.open_settings();
    let rows = w.get_cli_rows();
    ensure!(rows.row_count() == 5, "{} rows", rows.row_count());
    for i in 0..rows.row_count() {
        let mut row = rows.row_data(i).unwrap();
        row.busy = false;
        row.ok = i < 4 && i != 2;
        row.logout = row.ok;
        row.login = !row.ok;
        row.detail = if row.ok {
            "Installed v2.1.0"
        } else {
            "Not logged in"
        }
        .into();
        rows.set_row_data(i, row);
    }
    crate::agents::sync_list(app, Some(Provider::Codex));
    w.set_agent_message("Getting the latest Codex…".into());
    ensure!(
        w.get_cli_rows().row_count() == 5,
        "the list shrank during the update"
    );
    themes("settings-updating")?;
    w.window().set_size(PhysicalSize::new(960, 640));
    themes("settings-updating-small")?;
    // Long names, errors without spaces and long machine names must wrap, not push the buttons out.
    let rows = w.get_cli_rows();
    for i in 0..rows.row_count() {
        let mut row = rows.row_data(i).unwrap();
        row.name = "Claude Code · Consulting subscription for the whole team at Contoso".into();
        row.detail = r"Could not run C:\Users\someone\AppData\Roaming\npm\node_modules\@anthropic-ai\claude-code\bin\claude-code-command-line-interface-for-windows.exe".into();
        row.busy = false;
        row.ok = false;
        row.logout = false;
        row.login = true;
        rows.set_row_data(i, row);
    }
    w.set_vm_list(crate::settings::model([
        "Build machine in the basement rack  ·  developer@build-machine-01.internal.example.com"
            .to_string(),
    ]));
    themes("settings-long-small")?;
    w.set_settings_tab(5);
    themes("settings-long-vms-small")?;
    w.set_settings_tab(0);
    w.window().set_size(PhysicalSize::new(1160, 900));
    themes("settings-long")?;
    w.set_settings_open(false);
    w.set_agent_busy(false);
    w.set_agent_message("".into());
    w.set_cli_rows(Default::default());
    app.cli_slots.clear();
    app.config = config;
    app.refresh_provider_lists();

    // Continue: bara när fältet är tomt och chatten är ledig.
    app.select_chat(chat);
    ensure!(w.get_can_continue(), "an idle chat should offer Continue");
    themes("continue")?;
    w.window().set_size(PhysicalSize::new(960, 640));
    themes("continue-narrow")?;
    w.window().set_size(PhysicalSize::new(1160, 900));
    w.invoke_set_dark(false);
    let (continued, sent) = (
        Rc::new(std::cell::Cell::new(0)),
        Rc::new(std::cell::Cell::new(0)),
    );
    let seen = continued.clone();
    w.on_continue_chat(move || seen.set(seen.get() + 1));
    let seen = sent.clone();
    w.on_send(move |_| seen.set(seen.get() + 1));
    w.invoke_focus_input();
    save("continue-focused.png")?;
    let enter: slint::SharedString = slint::platform::Key::Return.into();
    w.window()
        .dispatch_event(slint::platform::WindowEvent::KeyPressed {
            text: enter.clone(),
        });
    w.window()
        .dispatch_event(slint::platform::WindowEvent::KeyReleased { text: enter });
    ensure!(
        continued.get() == 0 && sent.get() == 0,
        "Enter in an empty field must do nothing"
    );
    let click = || {
        let position = slint::LogicalPosition::new(CONTINUE_AT.0, CONTINUE_AT.1);
        let button = slint::platform::PointerEventButton::Left;
        w.window()
            .dispatch_event(slint::platform::WindowEvent::PointerPressed { position, button });
        w.window()
            .dispatch_event(slint::platform::WindowEvent::PointerReleased { position, button });
        w.window()
            .dispatch_event(slint::platform::WindowEvent::PointerExited);
    };
    click();
    ensure!(
        continued.get() == 1 && sent.get() == 0,
        "Continue did not continue: {} {}",
        continued.get(),
        sent.get()
    );
    w.invoke_set_input_text("One more thing".into());
    save("continue-typed.png")?;
    click();
    ensure!(
        continued.get() == 1 && sent.get() == 1,
        "typing should turn the button back into Send"
    );
    w.invoke_set_input_text("".into());
    w.set_voice_recording(true);
    save("continue-recording.png")?;
    click();
    ensure!(continued.get() == 1, "no Continue while recording");
    w.set_voice_recording(false);
    Ok(())
}

/// Mitten på knappen längst ner till höger i fönstret 1160 × 900.
const CONTINUE_AT: (f32, f32) = (1071., 787.);

/// Projekt på en VM med långt namn, och hjälpagenter under en chat.
fn sidebar_views(app: &mut App, w: &MainWindow, save: &dyn Fn(&str) -> Result<()>) -> Result<()> {
    let vm = |path: &str| {
        Project::new(
            path,
            Target::Remote {
                name: "Production server".into(),
            },
        )
    };
    let projects = [
        vm("/srv/SimpleCoding"),
        vm("/srv/quarterly-planning-dashboard-rewrite"),
    ];
    for p in &projects {
        app.store.upsert_project(p)?;
        let mut chat = Session::new(p, Provider::Claude);
        chat.title = "Fix the login page on small screens".into();
        app.store.upsert_session(&chat)?;
    }
    app.reload();
    let row = |fits: fn(&crate::SideRow) -> bool| w.get_side_rows().iter().find(fits);
    if let Some(chat) = row(|r| r.tasks > 0 && r.kind == "chat" && !r.expanded) {
        app.toggle_chat_tasks(chat.id.parse()?);
    }
    if let Some(group) = row(|r| r.kind == "group" && !r.expanded) {
        app.toggle_sidebar_group(group.id.parse()?, &group.status);
    }
    ensure!(row(|r| r.kind == "task").is_some(), "no helper row");
    for theme in ["dark", "light"] {
        w.invoke_set_dark(theme == "dark");
        save(&format!("sidebar-{theme}.png"))?;
    }
    app.toggle_project(projects[0].id);
    save("sidebar-folded.png")?;
    app.toggle_project(projects[0].id);
    // Knapparna som bara syns under pekaren.
    for (name, y) in [("project", 148.), ("chat", 184.)] {
        for x in [100., 190., 191.] {
            w.window()
                .dispatch_event(slint::platform::WindowEvent::PointerMoved {
                    position: slint::LogicalPosition::new(x, y),
                });
            save(&format!("sidebar-hover-{name}.png"))?;
        }
    }
    w.window()
        .dispatch_event(slint::platform::WindowEvent::PointerExited);
    for p in &projects {
        app.delete_project(p.id);
    }
    Ok(())
}

/// Användarens egna meddelanden bredvid de som en agent eller SimpleCoding har skickat.
/// A selection dragged from a paragraph through a list, a table and a code
/// block into the next message.
fn selection_views(app: &mut App, w: &MainWindow, save: &dyn Fn(&str) -> Result<()>) -> Result<()> {
    let project = Project::new("/demo/Selection", Target::Local);
    app.store.upsert_project(&project)?;
    let mut chat = Session::new(&project, Provider::Claude);
    chat.title = "Theme colors".into();
    app.store.upsert_session(&chat)?;
    let reply = "The colors are set in **one place**, so a new theme only has to override them.\n\n- `theme.css` holds every color\n- the settings page picks the theme\n\n| File | Colors |\n|---|--:|\n| theme.css | 14 |\n| settings.tsx | 3 |\n\n```css\n:root {\n    --page: #fff;\n    --ink: #111;\n}\n```";
    for (i, (role, text)) in [
        (Role::User, "Where do the colors live?"),
        (Role::Assistant, reply),
        (
            Role::User,
            "Add a dark theme there, and keep the light one as the default.",
        ),
    ]
    .into_iter()
    .enumerate()
    {
        let mut m = Message::new(chat.id, role, "", text);
        m.created_at += i as i64;
        app.store.add_message(&m)?;
    }
    app.reload();
    app.select_chat(chat.id);
    w.window().set_size(PhysicalSize::new(1160, 900));
    for theme in ["light", "dark"] {
        w.invoke_set_dark(theme == "dark");
        app.clear_chat_selection();
        for _ in 0..4 {
            slint::platform::update_timers_and_animations();
            w.window().take_snapshot()?;
        }
        let texts = crate::app::chat_select::shown_texts(w);
        let find = |part: &str| {
            texts
                .iter()
                .find(|t| t.text.contains(part))
                .ok_or_else(|| anyhow::anyhow!("no text with {part:?}"))
        };
        let (from, to) = (find("The colors are")?, find("Add a dark theme")?);
        app.chat_press(from.left + 96.0, from.top + 3.0, false);
        app.chat_drag(to.left + 190.0, to.top + 6.0);
        app.chat_release();
        ensure!(
            crate::app::chat_select::shown_texts(w)
                .iter()
                .filter(|t| t.selected)
                .count()
                > 6,
            "the selection does not reach through the chat"
        );
        save(&format!("selection-{theme}.png"))?;
    }
    app.clear_chat_selection();
    Ok(())
}

fn sender_views(app: &mut App, w: &MainWindow, save: &dyn Fn(&str) -> Result<()>) -> Result<()> {
    use sc_core::Sender;
    let project = Project::new("/demo/Senders", Target::Local);
    app.store.upsert_project(&project)?;
    let mut chat = Session::new(&project, Provider::Claude);
    chat.title = "Release checklist".into();
    app.store.upsert_session(&chat)?;
    let incoming = sc_core::chat_link::format_incoming(
        "Fix the login timeout",
        Uuid::nil(),
        "local",
        "The timeout fix is merged. Please add it to the release notes.",
    );
    let report = "[Helper results]\nSimpleCoding started this turn because a helper finished.";
    let resume = sc_core::wakeup::resume_prompt("Check that the release build passed.");
    let messages = [
        (Sender::User, "", "Prepare the release notes."),
        (
            Sender::chat(Provider::Codex, "Fix the login timeout"),
            "",
            incoming.as_str(),
        ),
        (Sender::helpers([Provider::Codex]), "", report),
        (Sender::App, "", resume.as_str()),
        (
            Sender::chat(
                Provider::Claude,
                "A chat with a very long title that has to be cut off",
            ),
            sc_core::queue::DURING_WORK,
            "Also mention the new settings page.",
        ),
    ];
    for (i, (sender, title, text)) in messages.into_iter().enumerate() {
        let mut m = Message::new(chat.id, Role::User, title, text);
        m.created_at += i as i64;
        m.sender = Some(sender);
        app.store.add_message(&m)?;
    }
    app.reload();
    app.select_chat(chat.id);
    w.window().set_size(PhysicalSize::new(1160, 900));
    for theme in ["light", "dark"] {
        w.invoke_set_dark(theme == "dark");
        for _ in 0..3 {
            slint::platform::update_timers_and_animations();
            w.window().take_snapshot()?;
        }
        w.invoke_scroll_to_bottom();
        save(&format!("senders-{theme}.png"))?;
    }
    Ok(())
}

/// Git-panelen mot ett riktigt, tillfälligt repo med ändrade, nya, borttagna och
/// omdöpta filer.
/// The chat view: the message field with its choices, the chat menu, images and quota.
fn chat_views(app: &mut App, w: &MainWindow, save: &dyn Fn(&str) -> Result<()>) -> Result<()> {
    use slint::platform::{PointerEventButton, WindowEvent};
    let settle = || -> Result<()> {
        for _ in 0..3 {
            slint::platform::update_timers_and_animations();
            w.window().take_snapshot()?;
        }
        Ok(())
    };
    let both = |name: &str| -> Result<()> {
        for theme in ["light", "dark"] {
            w.invoke_set_dark(theme == "dark");
            settle()?;
            save(&format!("chat-{name}-{theme}.png"))?;
        }
        Ok(())
    };
    let click = |x: f32, y: f32| {
        let position = slint::LogicalPosition::new(x, y);
        let button = PointerEventButton::Left;
        w.window()
            .dispatch_event(WindowEvent::PointerPressed { position, button });
        w.window()
            .dispatch_event(WindowEvent::PointerReleased { position, button });
        w.window().dispatch_event(WindowEvent::PointerExited);
    };
    let escape = || {
        let text: slint::SharedString = slint::platform::Key::Escape.into();
        w.window()
            .dispatch_event(WindowEvent::KeyPressed { text: text.clone() });
        w.window().dispatch_event(WindowEvent::KeyReleased { text });
    };
    let size = |width, height| w.window().set_size(PhysicalSize::new(width, height));

    let project = Project::new("/demo/Webshop", Target::Local);
    app.store.upsert_project(&project)?;
    let mut chat = Session::new(&project, Provider::Claude);
    chat.title = "Faster product search".into();
    chat.model = Some("claude-opus-5-6".into());
    app.store.upsert_session(&chat)?;
    let quota = |app: &mut App, five_hours: f64, week: f64| {
        let window = |name: &str, used, hours: i64| sc_core::LimitWindow {
            name: name.into(),
            used_percent: used,
            resets_at: Some(sc_core::now() + hours * 3600),
        };
        let windows = vec![window("5 hours", five_hours, 2), window("Week", week, 80)];
        crate::usage::save_limits(app, Provider::Claude, &Target::Local, None, windows);
    };
    quota(app, 23.0, 41.0);
    app.reload();
    app.select_chat(chat.id);
    let transcript = app.transcript(chat.id);
    transcript.add(Role::User, "", "Why is the product search slow?");
    transcript.add(
        Role::Assistant,
        "",
        "The search reads **every product** for each request. An index on the name column \
         makes it fast:\n\n```sql\nCREATE INDEX products_name ON products (name);\n```",
    );
    app.select_chat(chat.id);
    size(1160, 900);
    both("idle")?;
    size(960, 640);
    both("smallest")?;
    w.set_running(true);
    w.invoke_set_input_text("Also add a test.".into());
    both("smallest-running")?;
    size(1160, 900);
    both("running")?;
    w.set_running(false);
    w.invoke_set_input_text("".into());

    quota(app, 93.0, 82.0);
    app.show_footer();
    both("low-quota")?;
    w.window().dispatch_event(WindowEvent::PointerMoved {
        position: slint::LogicalPosition::new(QUOTA_AT.0, QUOTA_AT.1),
    });
    slint::platform::update_timers_and_animations();
    std::thread::sleep(std::time::Duration::from_millis(550));
    both("quota-tooltip")?;
    w.window().dispatch_event(WindowEvent::PointerExited);
    quota(app, 23.0, 41.0);
    app.show_footer();

    let mut png = Vec::new();
    for color in [[37, 99, 235, 255u8], [21, 128, 61, 255]] {
        png.clear();
        let pixels = color.repeat(64 * 48);
        image::ImageEncoder::write_image(
            image::codecs::png::PngEncoder::new(&mut png),
            &pixels,
            64,
            48,
            image::ExtendedColorType::Rgba8,
        )?;
        let att = sc_core::attachments::encode_png_attachment("demo.png", &png)
            .map_err(anyhow::Error::msg)?;
        app.add_pending_image(att);
    }
    app.status("");
    w.set_drag_hover(true);
    both("drop-images")?;
    w.set_drag_hover(false);
    both("images")?;
    app.remove_pending_image(0);
    app.remove_pending_image(0);

    for (name, at) in [
        ("more-menu", MORE_AT),
        ("agent-menu", AGENT_AT),
        ("model-menu", MODEL_AT),
    ] {
        for theme in ["light", "dark"] {
            w.invoke_set_dark(theme == "dark");
            settle()?;
            click(at.0, at.1);
            settle()?;
            save(&format!("chat-{name}-{theme}.png"))?;
            escape();
        }
    }

    let fresh = Session::new(&project, Provider::Claude);
    app.store.upsert_session(&fresh)?;
    app.reload();
    app.select_chat(fresh.id);
    w.set_yolo(true);
    both("full-access")?;
    w.set_yolo(false);
    both("empty")?;
    app.delete_project(project.id);
    Ok(())
}

/// Controls of the chat view in a 1160 × 900 window.
const QUOTA_AT: (f32, f32) = (960., 872.);
const MORE_AT: (f32, f32) = (1127., 32.);
const AGENT_AT: (f32, f32) = (725., 787.);
const MODEL_AT: (f32, f32) = (822., 787.);

fn git_views(app: &mut App, w: &MainWindow, save: &dyn Fn(&str) -> Result<()>) -> Result<()> {
    let repo = tempfile::tempdir()?;
    let dir = repo.path();
    let git = |args: &[&str]| -> Result<()> {
        let done = std::process::Command::new("git")
            .args(args)
            .current_dir(dir)
            .output()?;
        ensure!(done.status.success(), "git {args:?} failed");
        Ok(())
    };
    let source: String = (1..=60)
        .map(|i| match i {
            1 => "//! Sends the sign-in request.".to_string(),
            20 => "pub fn login(user: &str) -> Result<Token> {".to_string(),
            21 => "\tlet timeout = Duration::from_secs(5);".to_string(),
            22 => "\tclient().post(URL).timeout(timeout).send(user)".to_string(),
            23 => "}".to_string(),
            _ => format!("const STEP_{i}: u32 = {i};"),
        })
        .map(|line| line + "\r\n")
        .collect();
    std::fs::create_dir_all(dir.join("src/auth"))?;
    std::fs::write(dir.join("src/auth/login.rs"), &source)?;
    std::fs::write(dir.join("src/old_name.rs"), "fn keep() {}\nfn me() {}\n")?;
    std::fs::write(dir.join("notes.txt"), "old notes\n")?;
    git(&["init", "-q", "-b", "main"])?;
    git(&["config", "user.email", "demo@example.com"])?;
    git(&["config", "user.name", "Demo"])?;
    git(&["config", "core.autocrlf", "false"])?;
    git(&["add", "."])?;
    git(&["commit", "-q", "-m", "init"])?;
    git(&["mv", "src/old_name.rs", "src/new_name.rs"])?;
    git(&["rm", "-q", "notes.txt"])?;
    std::fs::write(
        dir.join("src/auth/login.rs"),
        source
            .replace(
                "from_secs(5);",
                "from_secs(30); // the old limit was too short for slow networks, \
                 so sign-in failed on trains and in basements",
            )
            .replace("const STEP_40: u32 = 40;\r\n", "")
            .replace("STEP_41: u32 = 41;", "STEP_41: u32 = 410;"),
    )?;
    std::fs::write(
        dir.join("CHANGELOG.md"),
        "# Changes\n\n- Longer sign-in timeout.\n",
    )?;
    std::fs::write(dir.join("logo.bin"), [0u8, 1, 2, 3])?;

    let workdir = dir.display().to_string();
    let project = Project::new(&workdir, Target::Local);
    app.store.upsert_project(&project)?;
    let mut chat = Session::new(&project, Provider::Claude);
    chat.title = "Login timeout".into();
    app.store.upsert_session(&chat)?;
    app.reload();
    app.select_chat(chat.id);
    w.window().set_size(PhysicalSize::new(1160, 900));
    w.set_diff_panel_open(true);

    // Utan händelseslinga kommer trådarnas svar inte fram, så de anropas här.
    let load = |app: &mut App, path: &str, whole: bool| {
        let info = sc_adapters::git::file_diff(dir, path, whole);
        app.apply_git_file_diff(
            &workdir,
            path,
            info.diff,
            info.truncated,
            info.whole,
            info.error,
        );
    };
    app.refresh_git();
    let branches = sc_adapters::git::branch_info(dir);
    let changes = sc_adapters::git::changed_files(dir);
    app.apply_git_branches(&workdir, true, branches.current, branches.branches, None);
    app.apply_git_changes(
        &workdir,
        true,
        changes.branch,
        changes.base_ref,
        changes.files,
        None,
    );
    let render = |name: &str| -> Result<()> {
        for _ in 0..3 {
            // Vyn hoppar till första ändringen efter en kort stund.
            std::thread::sleep(std::time::Duration::from_millis(40));
            slint::platform::update_timers_and_animations();
            w.window().take_snapshot()?;
        }
        save(name)
    };
    app.select_diff_file("src/auth/login.rs");
    load(app, "src/auth/login.rs", false);
    for theme in ["light", "dark"] {
        w.invoke_set_dark(theme == "dark");
        render(&format!("git-diff-{theme}.png"))?;
    }
    w.invoke_set_dark(false);
    // Långa rader går att rulla i sidled.
    w.window()
        .dispatch_event(slint::platform::WindowEvent::PointerScrolled {
            position: slint::LogicalPosition::new(285., 500.),
            delta_x: -400.,
            delta_y: 0.,
        });
    render("git-diff-scrolled.png")?;
    w.window()
        .dispatch_event(slint::platform::WindowEvent::PointerExited);
    app.set_git_whole(true);
    load(app, "src/auth/login.rs", true);
    render("git-whole-file.png")?;
    app.set_git_whole(false);
    for (path, name) in [
        ("logo.bin", "git-binary.png"),
        ("notes.txt", "git-deleted.png"),
        ("src/new_name.rs", "git-renamed.png"),
    ] {
        app.select_diff_file(path);
        load(app, path, false);
        render(name)?;
    }
    // Samma ändringar för en chatt på en VM med en äldre SimpleCoding: det går inte att
    // öppna filen, och hela filen kommer inte.
    let remote = Project::new(
        &workdir,
        Target::Remote {
            name: "dev-vm".into(),
        },
    );
    app.store.upsert_project(&remote)?;
    let vm_chat = Session::new(&remote, Provider::Claude);
    app.store.upsert_session(&vm_chat)?;
    app.reload();
    app.select_chat(vm_chat.id);
    w.set_diff_panel_open(true);
    app.set_git_whole(true);
    let changes = sc_adapters::git::changed_files(dir);
    app.apply_git_changes(
        &workdir,
        true,
        changes.branch,
        changes.base_ref,
        changes.files,
        None,
    );
    app.select_diff_file("src/auth/login.rs");
    load(app, "src/auth/login.rs", false);
    render("git-vm.png")?;
    app.set_git_whole(false);
    app.delete_project(remote.id);
    app.select_chat(chat.id);
    w.set_diff_panel_open(true);
    app.apply_git_changes(
        &workdir,
        true,
        "main".into(),
        "main".into(),
        sc_adapters::git::changed_files(dir).files,
        None,
    );
    app.select_diff_file("src/auth/login.rs");
    load(app, "src/auth/login.rs", false);
    w.window().set_size(PhysicalSize::new(960, 640));
    render("git-diff-smallest-window.png")?;
    w.window().set_size(PhysicalSize::new(1600, 900));
    render("git-diff-wide.png")?;
    w.window().set_size(PhysicalSize::new(1160, 900));
    w.set_side_panel_wide(true);
    render("git-diff-expanded.png")?;
    w.set_side_panel_wide(false);
    w.window().set_size(PhysicalSize::new(1160, 900));
    w.set_diff_panel_open(false);
    w.window().set_size(PhysicalSize::new(1160, 900));
    app.delete_project(project.id);
    Ok(())
}

/// Fliken Actions med påhittade körningar. Inget anrop till `gh` görs.
fn actions_views(app: &mut App, w: &MainWindow, save: &dyn Fn(&str) -> Result<()>) -> Result<()> {
    use sc_core::actions::{Job, Problem, Reply, Request, Run, Step};
    let folder = tempfile::tempdir()?;
    let workdir = folder.path().display().to_string();
    let project = Project::new(&workdir, Target::Local);
    app.store.upsert_project(&project)?;
    let mut chat = Session::new(&project, Provider::Claude);
    chat.title = "Fix the release build".into();
    app.store.upsert_session(&chat)?;
    app.reload();
    app.select_chat(chat.id);
    w.window().set_size(PhysicalSize::new(1160, 900));
    w.set_diff_panel_open(true);
    w.set_side_tab(1);

    let ago = |secs: i64| {
        chrono::DateTime::from_timestamp(sc_core::now() - secs, 0)
            .map(|t| t.to_rfc3339())
            .unwrap_or_default()
    };
    let run =
        |id: u64, workflow: &str, title: &str, status: &str, conclusion: &str, age: i64| Run {
            id,
            workflow: workflow.into(),
            title: title.into(),
            branch: "main".into(),
            event: "push".into(),
            status: status.into(),
            conclusion: conclusion.into(),
            created_at: ago(age),
            started_at: ago(age),
            updated_at: ago(age - 260),
            url: format!("https://github.com/demo/app/actions/runs/{id}"),
        };
    let runs = vec![
        run(
            5,
            "CI",
            "Add a dark mode to the settings page",
            "in_progress",
            "",
            95,
        ),
        run(4, "Release", "v0.35.0", "queued", "", 120),
        run(
            3,
            "CI",
            "Fix the login timeout on slow networks and add a much longer title",
            "completed",
            "failure",
            3_600,
        ),
        run(
            2,
            "CI",
            "Update dependencies",
            "completed",
            "success",
            90_000,
        ),
        run(
            1,
            "Android smoke test",
            "Nightly",
            "completed",
            "cancelled",
            260_000,
        ),
    ];
    let step = |number, name: &str, status: &str, conclusion: &str| Step {
        number,
        name: name.into(),
        status: status.into(),
        conclusion: conclusion.into(),
    };
    let job = |id, name: &str, status: &str, conclusion: &str, took: i64, steps| Job {
        id,
        name: name.into(),
        status: status.into(),
        conclusion: conclusion.into(),
        started_at: ago(took),
        completed_at: ago(0),
        url: String::new(),
        steps,
    };
    app.actions = Default::default();
    app.actions.workdir = workdir.clone();
    app.apply_actions(None, &workdir, Reply::List { runs: runs.clone() });
    app.actions.open_runs.extend([5, 3]);
    app.apply_actions(
        None,
        &workdir,
        Reply::Jobs {
            run_id: 5,
            jobs: vec![job(
                50,
                "test",
                "in_progress",
                "",
                90,
                vec![
                    step(1, "Set up job", "completed", "success"),
                    step(2, "Run cargo test", "in_progress", ""),
                    step(3, "Upload logs", "queued", ""),
                ],
            )],
        },
    );
    app.apply_actions(
        None,
        &workdir,
        Reply::Jobs {
            run_id: 3,
            jobs: vec![
                job(30, "android", "completed", "success", 410, vec![]),
                job(
                    31,
                    "test",
                    "completed",
                    "failure",
                    75,
                    vec![
                        step(1, "Set up job", "completed", "success"),
                        step(2, "Run cargo fmt --all --check", "completed", "failure"),
                        step(3, "Run cargo test", "completed", "skipped"),
                    ],
                ),
            ],
        },
    );
    let themes = |name: &str| -> Result<()> {
        for theme in ["light", "dark"] {
            w.invoke_set_dark(theme == "dark");
            for _ in 0..2 {
                slint::platform::update_timers_and_animations();
                w.window().take_snapshot()?;
            }
            save(&format!("{name}-{theme}.png"))?;
        }
        Ok(())
    };
    themes("actions-runs")?;

    // Redan väntande, så att inget startas i bakgrunden.
    let log = Request::Log {
        run_id: 3,
        job_id: 31,
    };
    app.actions.pending.push((log, std::time::Instant::now()));
    app.show_action_log("3", "31");
    let text = "── Run cargo fmt --all --check ──\nRun cargo fmt --all --check\n\
                Diff in /home/runner/work/app/app/src/lib.rs:12:\n-fn a( ) {}\n+fn a() {}\n\
                ##[error]Process completed with exit code 1.\n";
    app.apply_actions(
        None,
        &workdir,
        Reply::Log {
            run_id: 3,
            job_id: 31,
            text: text.into(),
            truncated: true,
        },
    );
    themes("actions-failed-log")?;
    w.window().set_size(PhysicalSize::new(960, 640));
    themes("actions-smallest-window")?;
    w.window().set_size(PhysicalSize::new(1160, 900));
    app.close_action_log();

    let failed = |problem| Reply::Failed {
        request: Request::List,
        problem,
    };
    app.apply_actions(None, &workdir, failed(Problem::Offline));
    themes("actions-offline")?;
    app.actions = Default::default();
    app.actions.workdir = workdir.clone();
    app.apply_actions(None, &workdir, failed(Problem::NotSignedIn));
    themes("actions-not-signed-in")?;
    app.apply_actions(None, &workdir, Reply::List { runs: Vec::new() });
    themes("actions-empty")?;

    w.set_side_tab(0);
    w.set_diff_panel_open(false);
    w.invoke_set_dark(false);
    app.delete_project(project.id);
    Ok(())
}

/// Every category of Settings, in the normal and the smallest window, and the states of the
/// speech model.
fn settings_tab_views(
    app: &mut App,
    w: &MainWindow,
    save: &dyn Fn(&str) -> Result<()>,
) -> Result<()> {
    let themes = |name: &str| -> Result<()> {
        for theme in ["light", "dark"] {
            w.invoke_set_dark(theme == "dark");
            for _ in 0..3 {
                slint::platform::update_timers_and_animations();
                w.window().take_snapshot()?;
            }
            save(&format!("{name}-{theme}.png"))?;
        }
        Ok(())
    };
    let tabs = [
        "agents",
        "appearance",
        "voice",
        "notifications",
        "phone",
        "sync",
        "shortcuts",
        "system",
    ];
    for (size, suffix) in [((1160, 900), ""), ((960, 640), "-small")] {
        w.window().set_size(PhysicalSize::new(size.0, size.1));
        for (i, name) in tabs.into_iter().enumerate() {
            w.set_settings_tab(i as i32);
            if name == "voice" {
                app.poll_voice();
            }
            themes(&format!("settings-{name}{suffix}"))?;
        }
    }
    w.window().set_size(PhysicalSize::new(1160, 900));
    w.set_settings_tab(2);
    for (name, state) in [
        ("downloading", crate::voice::ModelState::Downloading(42)),
        (
            "failed",
            crate::voice::ModelState::Failed("could not reach github.com".into()),
        ),
        ("ready", crate::voice::ModelState::Ready),
    ] {
        let language = sc_core::config::VoiceLanguage::Auto;
        let view = crate::voice::model_view(state, language, language);
        w.set_voice_state(view.state.into());
        w.set_voice_note(view.note.into());
        w.set_voice_progress(view.progress);
        w.set_voice_failed(view.failed);
        w.set_voice_can_retry(view.can_retry);
        themes(&format!("settings-voice-{name}"))?;
    }
    w.set_settings_tab(3);
    w.set_notify_enabled(false);
    w.invoke_set_dark(false);
    save("settings-notifications-off.png")?;
    w.set_notify_enabled(true);
    w.set_settings_tab(0);
    Ok(())
}

/// Raden för byggcachen i Settings och frågan före rensningen. Inget rensas.
fn build_cache_views(
    app: &mut App,
    w: &MainWindow,
    save: &dyn Fn(&str) -> Result<()>,
) -> Result<()> {
    w.window().set_size(PhysicalSize::new(1160, 900));
    w.set_settings_open(true);
    w.set_settings_tab(7);
    let themes = |name: &str| -> Result<()> {
        for theme in ["light", "dark"] {
            w.invoke_set_dark(theme == "dark");
            for _ in 0..3 {
                slint::platform::update_timers_and_animations();
                w.window().take_snapshot()?;
            }
            save(&format!("{name}-{theme}.png"))?;
        }
        Ok(())
    };
    app.show_build_cache(Some(7 << 30));
    themes("build-cache")?;
    w.set_confirming_cache_clear(true);
    themes("build-cache-confirm")?;
    w.set_confirming_cache_clear(false);
    app.build_cache_cleared(
        sc_adapters::Cleared {
            removed: 3,
            in_use: 1,
            failed: 0,
        },
        Some(400 << 20),
    );
    themes("build-cache-cleared")?;
    app.show_build_cache(None);
    themes("build-cache-empty")?;
    w.set_settings_tab(0);
    w.set_settings_open(false);
    w.invoke_set_dark(false);
    Ok(())
}

#[cfg(test)]
#[test]
fn settings_tabs_keep_unsaved_choices_until_save() -> Result<()> {
    use sc_core::config::VoiceLanguage;
    if std::env::var_os("SC_SETTINGS_TEST").is_none() {
        let dir = tempfile::tempdir()?;
        let status = std::process::Command::new(std::env::current_exe()?)
            .args([
                "--exact",
                "screenshot::settings_tabs_keep_unsaved_choices_until_save",
            ])
            .env("SC_SETTINGS_TEST", "1")
            .env("SIMPLECODING_CONFIG", dir.path().join("config.toml"))
            .env("SIMPLECODING_DATA_DIR", dir.path())
            .current_dir(dir.path())
            .status()?;
        assert!(status.success());
        return Ok(());
    }
    slint::platform::set_platform(Box::new(Headless))?;
    let w = MainWindow::new()?;
    w.show()?;
    w.window().set_size(PhysicalSize::new(960, 640));
    let mut app = App::new(w.clone_strong(), Store::in_memory()?, Default::default());
    // Filled in advance, so that opening Settings does not check any real CLI.
    w.set_agent_busy(true);
    app.open_settings();
    assert_eq!(w.get_settings_tab(), 0);
    assert_eq!(w.get_voice_language_index(), 2);
    w.set_notify_plan(false);
    w.set_phone_yolo(true);
    w.set_server_url("http://127.0.0.1:7000".into());
    w.set_theme_index(2);
    app.theme_changed(2);
    w.set_voice_language_index(0);
    app.poll_voice();
    assert_eq!(w.get_voice_note(), "It is downloaded after you press Save.");
    // Each category is built and drawn; none of them may reset a choice.
    for tab in (0..8).chain(0..8) {
        w.set_settings_tab(tab);
        slint::platform::update_timers_and_animations();
        w.window().take_snapshot()?;
    }
    assert!(!w.get_notify_plan() && w.get_phone_yolo());
    assert_eq!(w.get_server_url(), "http://127.0.0.1:7000");
    assert_eq!(w.get_theme_index(), 2);
    assert_eq!(w.get_voice_language_index(), 0);
    // Nothing is stored before Save, also not the previewed theme or the language.
    assert_eq!(app.config.theme, None);
    assert_eq!(app.config.voice_language, VoiceLanguage::Auto);
    w.set_settings_open(false);
    app.settings_closed();
    app.open_settings();
    assert!(w.get_notify_plan() && !w.get_phone_yolo());
    assert_eq!(w.get_theme_index(), 0);
    assert_eq!(w.get_voice_language_index(), 2);

    w.set_theme_index(2);
    w.set_voice_language_index(0);
    w.set_notify_plan(false);
    app.save_settings();
    let saved = sc_core::config::load()?;
    assert_eq!(saved.theme.as_deref(), Some("dark"));
    assert_eq!(saved.voice_language, VoiceLanguage::Swedish);
    assert!(saved.disable_plan_notifications);
    Ok(())
}

pub fn run(dir: &Path) -> Result<()> {
    let data = tempfile::tempdir()?;
    // SAFETY: Anropas direkt från main innan några andra trådar startats.
    unsafe { std::env::set_var("SIMPLECODING_DATA_DIR", data.path()) };
    let mut fonts = fontdb::Database::new();
    fonts.load_system_fonts();
    ensure!(!fonts.is_empty(), "No system fonts found");
    std::fs::create_dir_all(dir)?;
    let store = Store::open(&crate::delegation::db_path())?;
    let (id, other_id) = seed(&store)?;
    slint::platform::set_platform(Box::new(Headless))?;
    let w = MainWindow::new()?;
    let mut app = App::new(w.clone_strong(), store, Default::default());
    app.select_chat(id);
    app.toggle_run(2);
    app.toggle_item(2);
    w.show()?;
    w.window().set_size(PhysicalSize::new(1160, 900));
    let save = |name: &str| -> Result<()> {
        slint::platform::update_timers_and_animations();
        let pixels = w.window().take_snapshot()?;
        ensure!(
            pixels.as_slice().windows(2).any(|p| p[0] != p[1]),
            "Empty image: {name}"
        );
        image::save_buffer(
            dir.join(name),
            pixels.as_bytes(),
            pixels.width(),
            pixels.height(),
            image::ColorType::Rgba8,
        )?;
        Ok(())
    };
    w.invoke_set_dark(false);
    save("main.png")?;
    w.invoke_set_dark(true);
    save("dark.png")?;
    frame_views(&w, &save)?;
    provider_and_continue_views(&mut app, &w, id, &save)?;
    app.select_chat(id);
    // Exercise the long list at the minimum desktop window size.
    use slint::platform::{Key, PointerEventButton, WindowEvent};
    app.select_chat(other_id);
    w.window().set_size(PhysicalSize::new(960, 640));
    save("model-toolbar.png")?;
    let position = slint::LogicalPosition::new(645., 527.);
    let button = PointerEventButton::Left;
    w.window()
        .dispatch_event(WindowEvent::PointerPressed { position, button });
    w.window()
        .dispatch_event(WindowEvent::PointerReleased { position, button });
    save("model-picker.png")?;
    w.window().dispatch_event(WindowEvent::PointerScrolled {
        position: slint::LogicalPosition::new(600., 400.),
        delta_x: 0.,
        delta_y: -800.,
    });
    save("model-picker-end.png")?;
    w.window().dispatch_event(WindowEvent::KeyPressed {
        text: Key::Escape.into(),
    });
    w.window().set_size(PhysicalSize::new(1160, 900));
    app.select_chat(id);
    app.transcript(other_id).add(
        Role::User,
        "",
        "Check the GitHub CLI version before we start.",
    );
    app.store
        .update_session(other_id, |s| s.status = RunStatus::Running)?;
    app.reload();
    app.transcript(other_id)
        .apply(&sc_core::AgentEvent::ApprovalRequested {
            request: sc_core::ApprovalRequest {
                id: "request".into(),
                session_id: other_id,
                tool: "Bash".into(),
                summary: "gh --version".into(),
                input_json: r#"{"command":"gh --version"}"#.into(),
                created_at: sc_core::now(),
            },
        });
    app.select_chat(other_id);
    w.set_running(true);
    save("desktop-approval-dark.png")?;
    w.invoke_set_dark(false);
    save("desktop-approval-light.png")?;
    w.invoke_set_dark(true);
    app.transcript(other_id).approvals = Default::default();
    app.store
        .update_session(other_id, |s| s.status = RunStatus::Idle)?;
    app.reload();
    app.select_chat(id);
    w.window()
        .dispatch_event(slint::platform::WindowEvent::PointerMoved {
            position: slint::LogicalPosition::new(1127., 32.),
        });
    slint::platform::update_timers_and_animations();
    std::thread::sleep(std::time::Duration::from_millis(550));
    save("tooltip.png")?;
    w.window()
        .dispatch_event(slint::platform::WindowEvent::PointerExited);
    w.invoke_set_dark(false);
    let messages = w.get_messages();
    let mut tool = messages.row_data(2).unwrap();
    tool.open = true;
    tool.step_label = "1 step".into();
    messages.set_row_data(2, tool.clone());
    w.set_running(true);
    save("running.png")?;
    w.set_running(false);
    tool.open = false;
    messages.set_row_data(2, tool);
    w.set_confirming(true);
    save("confirmation.png")?;
    w.set_confirming(false);
    w.set_yolo(true);
    save("yolo.png")?;
    w.set_yolo(false);
    w.invoke_open_switcher();
    app.switcher_query("");
    save("switcher.png")?;
    w.set_switcher_open(false);
    // v0.4: frågeflöde, kommandoförslag, sidfot, varning, användning, arkiv.
    w.set_context_label("Context 45k / 1.0M (4%)".into());
    w.set_context_percent(0.045);
    w.set_quota_meters(slint::ModelRc::new(slint::VecModel::from(
        crate::usage::meters(None, 0),
    )));
    sidebar_views(&mut app, &w, &save)?;
    app.select_chat(id);
    let mut question = QuestionView {
        active: true,
        key: "first".into(),
        index: 0,
        total: 2,
        header: "Database".into(),
        text: "Which database should the sync server use?".into(),
        multi: false,
        options: [
            QuestionOption {
                label: "SQLite".into(),
                description: "Simple, no extra server".into(),
                recommended: true,
                picked: false,
            },
            QuestionOption {
                label: "PostgreSQL".into(),
                description: "More setup, scales further".into(),
                recommended: false,
                picked: false,
            },
        ]
        .as_slice()
        .into(),
    };
    w.set_question(question.clone());
    save("questions.png")?;
    w.set_question_answer("DuckDB".into());
    w.set_question_collapsed(true);
    for theme in ["dark", "light"] {
        w.invoke_set_dark(theme == "dark");
        for _ in 0..3 {
            slint::platform::update_timers_and_animations();
            w.window().take_snapshot()?;
        }
        save(&format!("questions-collapsed-{theme}.png"))?;
    }
    // Nästa fråga i samma omgång ändrar inget; en ny omgång fälls upp.
    question.index = 1;
    w.set_question(question.clone());
    slint::platform::update_timers_and_animations();
    ensure!(w.get_question_collapsed() && w.get_question_answer() == "DuckDB");
    question.key = "second".into();
    w.set_question(question);
    slint::platform::update_timers_and_animations();
    ensure!(!w.get_question_collapsed() && w.get_question_answer().is_empty());
    w.set_question(Default::default());
    app.input_edited("/c");
    save("commands.png")?;
    app.input_edited("");
    w.set_presence_warning(
        "Claude Code is already running in this folder: an interactive session (terminal or tmux), pid 4242. Two agents editing the same files can conflict."
            .into(),
    );
    w.set_running(true);
    let id = app.current_session().unwrap().id;
    let q = app.queued.entry(id).or_default();
    q.add("Test empty searches".into(), sc_core::queue::Source::User);
    q.add(
        "Fix keyboard navigation".into(),
        sc_core::queue::Source::Side,
    );
    app.show_extras();
    save("desktop-queue-light.png")?;
    w.invoke_set_dark(true);
    save("desktop-queue-dark.png")?;
    w.invoke_set_dark(false);
    app.queued.remove(&id);
    w.set_side_running(true);
    save("presence-queue-side.png")?;
    w.set_running(false);
    app.show_extras();
    if let Some(id) = app.current_session().map(|s| s.id) {
        app.info(
            id,
            &format!(
                "{}Added two items to FIXES.md: the chat jumps while text streams in, and the side agent's text is cut off. Both are sent to the main agent as tasks.",
                crate::side::PREFIX
            ),
        );
        app.info(
            id,
            "Side agent queued 2 tasks for the main agent. It is sent when the current run finishes.",
        );
        save("side-tasks.png")?;
    }
    w.set_side_running(false);
    w.set_presence_warning("".into());
    let bar = |name: &str, p: f32, reset: &str| LimitBar {
        name: name.into(),
        percent: p,
        label: format!("{:.0}% used", p * 100.0).into(),
        reset: reset.into(),
    };
    w.set_usage_rows(
        [
            UsageRow {
                provider: "Claude Code".into(),
                source: "Updated 2 min ago".into(),
                bars: [
                    bar("5 hours", 0.31, "resets in 3h 2m"),
                    bar("Week", 0.32, "resets in 4d 2h"),
                ]
                .as_slice()
                .into(),
            },
            UsageRow {
                provider: "Codex".into(),
                source: "Updated just now".into(),
                bars: [
                    bar("5 hours", 0.57, "resets in 1h 10m"),
                    bar("Week", 0.28, "resets in 5d 3h"),
                ]
                .as_slice()
                .into(),
            },
            UsageRow {
                provider: "Antigravity".into(),
                source: "Updated just now".into(),
                bars: [
                    bar("Gemini · Week", 1.0, "resets in 6h 41m"),
                    bar("Claude and GPT · Week", 0.57, "resets in 3d 6h"),
                ]
                .as_slice()
                .into(),
            },
        ]
        .as_slice()
        .into(),
    );
    w.set_token_rows(
        [TokenRow {
            label: "Claude Code · opus".into(),
            value: "1.2M in · 40k out · 12 turns · $3.20".into(),
        }]
        .as_slice()
        .into(),
    );
    w.set_usage_open(true);
    save("usage.png")?;
    w.set_usage_open(false);
    w.set_deleting_project_name("SimpleCoding".into());
    w.set_deleting_project("x".into());
    save("delete-project.png")?;
    w.set_deleting_project("".into());
    // v0.4.1: hjälpagenter, agentvy, sammanfattning, uppdatering.
    let task = app_store_task(&app, id);
    app.toggle_chat_tasks(id);
    w.set_update_version("0.5.0".into());
    w.set_update_state("available".into());
    save("helpers.png")?;
    // Ledaren är ledig medan hjälpagenten kör: vänteläget med egen färg.
    let done = app.store.task(task)?.unwrap();
    let mut running = done.clone();
    running.status = RunStatus::Running;
    running.updated_at += 1;
    app.store.upsert_task(&running)?;
    let leader = app.session(id).cloned().unwrap();
    expect_report(&app.store, &leader, task)?;
    app.poll_helpers();
    ensure!(app.is_waiting_for_helpers(id), "The chat is not waiting");
    save("waiting-helpers-light.png")?;
    w.invoke_set_dark(true);
    save("waiting-helpers-dark.png")?;
    w.invoke_set_dark(false);
    app.store.upsert_task(&Task {
        updated_at: running.updated_at + 1,
        ..done
    })?;
    app.store.clear_task_reports(id)?;
    app.poll_helpers();
    // En chatt som en agent har skapat visar var den kommer ifrån.
    let source = app.session(id).cloned().unwrap();
    let mut created = source.clone();
    created.id = uuid::Uuid::new_v4();
    created.title = "Fix the login page".into();
    created.created_by = Some(id);
    let created_id = created.id;
    app.insert_chat(created)?;
    app.select_chat(created_id);
    for theme in ["light", "dark"] {
        w.invoke_set_dark(theme == "dark");
        save(&format!("created-chat-{theme}.png"))?;
    }
    w.invoke_set_dark(false);
    app.select_chat(id);
    app.remove_chat(created_id);
    app.select_task(task);
    for theme in ["light", "dark"] {
        w.invoke_set_dark(theme == "dark");
        save(&format!("helper-chat-{theme}.png"))?;
    }
    w.window().set_size(PhysicalSize::new(960, 640));
    for theme in ["light", "dark"] {
        w.invoke_set_dark(theme == "dark");
        save(&format!("helper-chat-narrow-{theme}.png"))?;
    }
    w.window().set_size(PhysicalSize::new(1160, 900));
    w.invoke_set_dark(false);
    app.back_to_parent();
    w.set_update_state("".into());
    app.archive_chat(other_id, true);
    app.toggle_archived();
    save("archived.png")?;
    app.toggle_archived();
    app.select_chat(id);
    // Fyll listan i förväg så open_settings inte startar CLI-kontroller.
    app.cli_slots = Provider::ALL.map(|p| (p, None)).to_vec();
    w.set_cli_rows(
        Provider::ALL
            .map(|p| CliRow {
                name: p.label().into(),
                detail: ["Installed v2.1.0", "Not logged in", "Not installed"][p.index()].into(),
                ok: p == Provider::Claude,
                login: p == Provider::Codex,
                missing: p == Provider::Antigravity,
                ..Default::default()
            })
            .as_slice()
            .into(),
    );
    app.open_settings();
    save("settings.png")?;
    settings_tab_views(&mut app, &w, &save)?;
    w.invoke_set_dark(false);
    w.set_targets(crate::settings::model([
        "Local".into(),
        "Build machine".into(),
    ]));
    w.set_picker_index(0);
    w.set_vm_index(-1);
    w.set_port("7879".into());
    w.set_host("build".into());
    w.set_vm_name("Build machine".into());
    w.set_aliases(crate::settings::model(["build".into(), "lab".into()]));
    w.set_cwd("/home/alex".into());
    w.set_folders(crate::settings::model(
        ["Documents", "projects", "src"].map(String::from),
    ));
    for theme in ["light", "dark"] {
        w.invoke_set_dark(theme == "dark");
        w.set_settings_open(true);
        w.set_editing(true);
        save(&format!("add-vm-{theme}.png"))?;
        w.set_success(true);
        w.set_feedback("Connection successful.".into());
        save(&format!("connection-ok-{theme}.png"))?;
        w.set_success(false);
        w.set_feedback("Connection failed. Permission denied (publickey).".into());
        save(&format!("connection-error-{theme}.png"))?;
        w.set_feedback("".into());
        w.set_vm_index(0);
        w.set_saved_name(w.get_vm_name());
        w.set_saved_host(w.get_host());
        w.set_saved_port(w.get_port());
        let release = sc_core::protocol::UpdateStatus {
            running: env!("CARGO_PKG_VERSION").into(),
            latest: "0.28.0".into(),
            state: sc_core::protocol::UpdateState::Available,
            message: String::new(),
            automatic: false,
            supported: true,
        };
        crate::remote::show_update(&w, &release);
        ensure!(w.get_vm_update_button() == "Update VM to 0.28.0" && w.get_vm_update_enabled());
        for (state, button, enabled) in [
            (sc_core::protocol::UpdateState::Waiting, "Cancel", true),
            (
                sc_core::protocol::UpdateState::Restarting,
                "Restarting…",
                false,
            ),
            (sc_core::protocol::UpdateState::Idle, "Up to date", false),
        ] {
            let status = sc_core::protocol::UpdateStatus {
                state,
                ..release.clone()
            };
            crate::remote::show_update(&w, &status);
            ensure!(w.get_vm_update_button() == button && w.get_vm_update_enabled() == enabled);
        }
        crate::remote::show_update(&w, &release);
        save(&format!("edit-vm-{theme}.png"))?;
        w.set_phone_rows(
            [
                PhoneRow {
                    created: "2026-12-22 14:05".into(),
                    short: "0a1b2c3d".into(),
                    fingerprint: "SHA256:fake-phone-1".into(),
                    comment: "simplecoding-phone-2026-12-22T14-05-0a1b2c3d".into(),
                },
                PhoneRow {
                    created: "Unknown date".into(),
                    short: "9f8e7d6c".into(),
                    fingerprint: "SHA256:fake-phone-2".into(),
                    comment: "simplecoding-phone-legacy".into(),
                },
            ]
            .as_slice()
            .into(),
        );
        w.set_phones_open(true);
        save(&format!("paired-phones-{theme}.png"))?;
        w.set_removing_phone_fp("SHA256:fake-phone-1".into());
        w.set_removing_phone_short("0a1b2c3d".into());
        w.set_removing_phone_created("2026-12-22 14:05".into());
        save(&format!("remove-phone-confirm-{theme}.png"))?;
        w.set_removing_phone_fp("".into());
        w.set_removing_phone_short("".into());
        w.set_removing_phone_created("".into());
        w.set_confirming_token(true);
        save(&format!("change-token-confirm-{theme}.png"))?;
        w.set_confirming_token(false);
        w.set_phones_open(false);
        w.set_phone_rows(Default::default());
        let fake = format!("SCPAIR2:{}:", "FAKE-PAIRING-EXAMPLE".repeat(10));
        w.set_pair_qr(slint::Image::from_rgb8(
            crate::pair_phone::qr(&fake).map_err(anyhow::Error::msg)?,
        ));
        w.set_pair_code(fake.into());
        save(&format!("pair-phone-{theme}.png"))?;
        w.set_vm_index(-1);
        w.set_pair_code(Default::default());
        w.set_pair_qr(Default::default());
        w.set_editing(false);
        w.set_settings_open(false);
        w.set_picking(true);
        save(&format!("remote-folder-{theme}.png"))?;
        w.set_new_folder_open(true);
        w.set_new_folder_name("my-project".into());
        save(&format!("new-folder-{theme}.png"))?;
        w.set_new_folder_open(false);
        w.set_new_folder_name("".into());
        w.set_picking(false);
    }
    // Security UI states: untrusted folder notice, trust confirmation, chat options with reset.
    app.select_chat(id);
    for theme in ["light", "dark"] {
        w.invoke_set_dark(theme == "dark");
        w.set_folder_untrusted_notice(true);
        save(&format!("untrusted-folder-{theme}.png"))?;
        w.set_trusting_folder_id(id.to_string().into());
        w.set_trusting_folder_path("/demo/SimpleCoding".into());
        save(&format!("trust-folder-confirm-{theme}.png"))?;
        w.set_trusting_folder_id("".into());
        w.set_trusting_folder_path("".into());
        w.set_folder_untrusted_notice(false);
        w.set_folder_trusted_settings(true);
        w.set_allowed_tools("Bash, Edit".into());
        save(&format!("chat-options-reset-{theme}.png"))?;
        w.set_folder_trusted_settings(false);
        w.set_allowed_tools("".into());
    }
    // Compact tool rows & auto-scroll button screenshots (light and dark).
    {
        let project = app.store.projects()?.into_iter().next().unwrap();
        let mut compact = Session::new(&project, Provider::Claude);
        compact.title = "Compact tool calls".into();
        app.store.upsert_session(&compact)?;
        let cid = compact.id;
        for i in 1..=6 {
            app.store.add_message(&Message::new(
                cid,
                Role::User,
                "",
                &format!("Check step {i} of the refactor."),
            ))?;
            app.store.add_message(&Message::new(
                cid,
                Role::Assistant,
                "",
                &format!("Reviewed step {i}.\n- Verified layout behavior\n- Checked edge cases"),
            ))?;
        }
        app.store.add_message(&Message::new(
            cid,
            Role::User,
            "",
            "Run the test suite and fix the scrolling regression.",
        ))?;
        let run_start = 13usize;
        let tool_specs = [
            (
                "Read",
                "crates/app/src/app.rs",
                "fn show_chat(&mut self) {}",
            ),
            (
                "Read",
                "crates/app/ui/main.slint",
                "chat-list := ScrollView {}",
            ),
            ("Read", "crates/core/src/tools.rs", "pub fn group(...)"),
            ("Bash", "```sh\ncargo check -p sc-core\n```", "Finished dev"),
            (
                "Bash (failed)",
                "```sh\ncargo test -p simplecoding scroll\n```",
                "1 failed: desktop_scroll_stays_pinned",
            ),
            ("Bash", "```sh\ngit diff --stat\n```", "3 files changed"),
            (
                "Edit",
                "crates/app/ui/main.slint\n```diff\n-chat-list := ListView {\n+chat-list := ScrollView {\n```",
                "Updated 2 lines",
            ),
            ("Bash", "```sh\ncargo test -p sc-core\n```", "41 passed"),
            (
                "Bash",
                "```sh\ncargo test -p simplecoding\n```",
                "62 passed",
            ),
            (
                "Bash",
                "```sh\ncargo test -p simplecoding-mobile\n```",
                "25 passed",
            ),
            ("Bash", "```sh\ncargo fmt --all --check\n```", "ok"),
            (
                "Bash",
                "```sh\ncargo clippy --all-targets\n```",
                "0 warnings",
            ),
        ];
        for (name, body, detail) in tool_specs {
            let mut m = Message::new(cid, Role::Tool, name, body);
            m.detail = detail.into();
            app.store.add_message(&m)?;
        }
        app.store.add_message(&Message::new(
            cid,
            Role::Assistant,
            "",
            "Fixed the scrolling regression by replacing the virtualized list with `ScrollView` and grouping consecutive tool calls into one row.",
        ))?;
        app.reload();
        app.select_chat(cid);
        slint::platform::update_timers_and_animations();
        let _ = w.window().take_snapshot()?;
        for theme in ["light", "dark"] {
            w.invoke_set_dark(theme == "dark");
            save(&format!("desktop-compact-finished-{theme}.png"))?;
        }

        // Expanded run with Edit step opened to show diff/output.
        app.toggle_run(run_start);
        app.toggle_item(run_start + 6);
        w.invoke_scroll_to_bottom();
        for theme in ["light", "dark"] {
            w.invoke_set_dark(theme == "dark");
            save(&format!("desktop-compact-expanded-{theme}.png"))?;
        }
        app.toggle_item(run_start + 6);
        app.toggle_run(run_start);

        // Scrolled up with round down-arrow button above composer.
        w.invoke_scroll_to_bottom();
        let _ = w.window().take_snapshot()?;
        let list_pos = slint::LogicalPosition::new(700.0, 420.0);
        for _ in 0..6 {
            w.window().dispatch_event(WindowEvent::PointerScrolled {
                position: list_pos,
                delta_x: 0.0,
                delta_y: 160.0,
            });
            slint::platform::update_timers_and_animations();
            let _ = w.window().take_snapshot()?;
        }
        for theme in ["light", "dark"] {
            w.invoke_set_dark(theme == "dark");
            save(&format!("desktop-scrolled-up-{theme}.png"))?;
        }

        // Collapsed while running: "Bash · cargo test" + "12 steps".
        w.invoke_scroll_to_bottom();
        app.transcript(cid)
            .add(Role::User, "", "Run all checks again.");
        for _ in 0..11 {
            app.transcript(cid).apply(&sc_core::AgentEvent::ToolCall {
                id: "done".into(),
                name: "Read".into(),
                input: r#"{"file_path":"src/main.rs"}"#.into(),
            });
            app.transcript(cid).apply(&sc_core::AgentEvent::ToolResult {
                id: "done".into(),
                output: "ok".into(),
                is_error: false,
            });
        }
        app.transcript(cid).apply(&sc_core::AgentEvent::ToolCall {
            id: "live".into(),
            name: "Bash".into(),
            input: r#"{"command":"cargo test"}"#.into(),
        });
        app.show_chat();
        let msgs = w.get_messages();
        let last_idx = msgs.row_count() - 1;
        let mut live_row = msgs.row_data(last_idx).unwrap();
        live_row.open = true;
        live_row.title = "Bash · cargo test".into();
        live_row.step_label = "12 steps".into();
        msgs.set_row_data(last_idx, live_row);
        w.set_running(true);
        w.invoke_scroll_to_bottom();
        for theme in ["light", "dark"] {
            w.invoke_set_dark(theme == "dark");
            save(&format!("desktop-compact-running-{theme}.png"))?;
        }
        w.set_running(false);

        // Long chat scrolled to top to show "Show earlier messages (N)" button.
        let mut long_demo = Session::new(&project, Provider::Claude);
        long_demo.title = "Long conversation".into();
        app.store.upsert_session(&long_demo)?;
        for i in 1..=55 {
            app.store.add_message(&Message::new(
                long_demo.id,
                Role::User,
                "",
                &format!("Check item {i} in the migration checklist."),
            ))?;
            app.store.add_message(&Message::new(
                long_demo.id,
                Role::Assistant,
                "",
                &format!("Item {i} verified and passing."),
            ))?;
        }
        app.reload();
        app.select_chat(long_demo.id);
        // The list must be laid out before it can be scrolled.
        for top in [false, true] {
            if top {
                w.invoke_scroll_to_top();
            }
            for _ in 0..3 {
                slint::platform::update_timers_and_animations();
                let _ = w.window().take_snapshot()?;
            }
        }
        for theme in ["light", "dark"] {
            w.invoke_set_dark(theme == "dark");
            save(&format!("desktop-show-earlier-{theme}.png"))?;
        }

        // Chat with auto-approved, approved and denied tool calls (collapsed & expanded).
        let mut approvals_demo = Session::new(&project, Provider::Claude);
        approvals_demo.title = "Tool approvals".into();
        app.store.upsert_session(&approvals_demo)?;
        app.reload();
        let aid = approvals_demo.id;
        app.select_chat(aid);
        let now = sc_core::now();
        app.transcript(aid).add(
            Role::User,
            "",
            "Check git status, gh version, and clean /tmp/demo.",
        );
        let req = |id: &str, cmd: &str| sc_core::ApprovalRequest {
            id: id.into(),
            session_id: aid,
            tool: "Bash".into(),
            summary: cmd.into(),
            input_json: serde_json::json!({ "command": cmd }).to_string(),
            created_at: now - 30,
        };
        for event in [
            sc_core::AgentEvent::ApprovalResolved {
                request: Box::new(req("a1", "git status -sb")),
                answer: sc_core::ApprovalAnswer::new("a1".into(), true, false),
                by: "Chat rule".into(),
                at: now - 25,
            },
            sc_core::AgentEvent::ToolCall {
                id: "t1".into(),
                name: "Bash".into(),
                input: r#"{"command":"git status -sb"}"#.into(),
            },
            sc_core::AgentEvent::ToolResult {
                id: "t1".into(),
                output: "## main".into(),
                is_error: false,
            },
            sc_core::AgentEvent::ApprovalResolved {
                request: Box::new(req("a2", "gh --version")),
                answer: sc_core::ApprovalAnswer::new("a2".into(), true, false),
                by: "Desktop".into(),
                at: now - 20,
            },
            sc_core::AgentEvent::ToolCall {
                id: "t2".into(),
                name: "Bash".into(),
                input: r#"{"command":"gh --version"}"#.into(),
            },
            sc_core::AgentEvent::ToolResult {
                id: "t2".into(),
                output: "gh version 2.65.0".into(),
                is_error: false,
            },
            sc_core::AgentEvent::ApprovalResolved {
                request: Box::new(req("a3", "rm -rf /tmp/demo")),
                answer: sc_core::ApprovalAnswer::new("a3".into(), false, false),
                by: "Phone".into(),
                at: now - 15,
            },
            sc_core::AgentEvent::Text {
                text: "Checked git status and GitHub CLI version, and skipped removing `/tmp/demo` after you denied it.".into(),
            },
        ] {
            app.transcript(aid).apply(&event);
        }
        app.show_chat();
        w.invoke_scroll_to_bottom();
        for theme in ["light", "dark"] {
            w.invoke_set_dark(theme == "dark");
            save(&format!("desktop-approvals-collapsed-{theme}.png"))?;
        }
        app.toggle_run(1);
        app.toggle_item(5);
        w.invoke_scroll_to_bottom();
        for theme in ["light", "dark"] {
            w.invoke_set_dark(theme == "dark");
            save(&format!("desktop-approvals-expanded-{theme}.png"))?;
        }
        app.select_chat(id);
    }

    // Grouped helper agents (sidebar + conversation cards) and multi-line side-agent note field.
    {
        let pump = |w: &MainWindow| -> Result<()> {
            for _ in 0..3 {
                slint::platform::update_timers_and_animations();
                let _ = w.window().take_snapshot()?;
            }
            Ok(())
        };
        let side_rows = |w: &MainWindow| -> Vec<crate::SideRow> {
            let m = w.get_side_rows();
            (0..m.row_count()).map(|i| m.row_data(i).unwrap()).collect()
        };

        let project = app.store.projects()?.into_iter().next().unwrap();
        let mut grouped = Session::new(&project, Provider::Claude);
        grouped.title = "Grouped helpers".into();
        app.store.upsert_session(&grouped)?;
        let gid = grouped.id;
        app.store.add_message(&Message::new(
            gid,
            Role::User,
            "",
            "Run the UI verification helpers in parallel and summarize the results.",
        ))?;
        app.store.add_message(&Message::new(
            gid,
            Role::Assistant,
            "",
            "Started three helper agents. Two have finished and one is still checking contrast across dialogs.",
        ))?;
        let base_ts = grouped.updated_at;
        let t_done_1 = Task {
            id: Uuid::new_v4(),
            session_id: gid,
            provider: Provider::Claude,
            model: Some("claude-sonnet-4".into()),
            prompt: "Group helper agents in sidebar".into(),
            workdir: project.path.clone(),
            worktree: None,
            status: RunStatus::Done,
            result: "Grouped into In progress and Done with all unit tests passing.".into(),
            log: "Text: Updated sidebar and conversation task cards.\nTool: Bash cargo test -p simplecoding\n".into(),
            created_at: base_ts,
            updated_at: base_ts,
        };
        let t_run = Task {
            id: Uuid::new_v4(),
            session_id: gid,
            provider: Provider::Codex,
            model: Some("gpt-6.3-astra".into()),
            prompt: "Verify dark mode contrast across modals".into(),
            workdir: project.path.clone(),
            worktree: Some("contrast-check".into()),
            status: RunStatus::Running,
            result: String::new(),
            log: "Text: Auditing dialog surfaces and focus rings.\nTool: Read crates/app/ui/main.slint\n".into(),
            created_at: base_ts + 1,
            updated_at: base_ts + 1,
        };
        let t_done_2 = Task {
            id: Uuid::new_v4(),
            session_id: gid,
            provider: Provider::Antigravity,
            model: None,
            prompt: "Check Android helper layout".into(),
            workdir: project.path.clone(),
            worktree: None,
            status: RunStatus::Error,
            result: "Build failed on missing SDK path.".into(),
            log: "Tool: Bash cargo check -p simplecoding-mobile\nError: ANDROID_HOME not set\n"
                .into(),
            created_at: base_ts + 2,
            updated_at: base_ts + 2,
        };
        app.store.upsert_task(&t_done_1)?;
        app.store.upsert_task(&t_run)?;
        let leader = app.store.session(gid)?.unwrap();
        expect_report(&app.store, &leader, t_run.id)?;
        app.store.upsert_task(&t_done_2)?;
        app.reload();
        app.select_chat(gid);
        w.invoke_scroll_to_bottom();
        pump(&w)?;

        // Chat opens by itself while a helper runs; Done is collapsed by default.
        let rows = side_rows(&w);
        let chat_idx = rows
            .iter()
            .position(|r| r.kind == "chat" && r.id == gid.to_string())
            .expect("grouped chat in sidebar");
        ensure!(
            rows[chat_idx].expanded,
            "chat must auto-open while a helper runs"
        );
        ensure!(rows[chat_idx].tasks == 3 && rows[chat_idx].running_tasks == 1);
        let default_slice: Vec<_> = rows[chat_idx..chat_idx + 4]
            .iter()
            .map(|r| (r.kind.as_str(), r.title.as_str(), r.expanded))
            .collect();
        ensure!(
            default_slice
                == [
                    ("chat", "Grouped helpers", true),
                    ("group", "In progress (1)", true),
                    ("task", "Verify dark mode contrast across modals", false),
                    ("group", "Done (2)", false),
                ],
            "unexpected default sidebar rows: {default_slice:?}"
        );
        if let Some(after) = rows.get(chat_idx + 4) {
            ensure!(
                after.kind != "task",
                "Done group must be collapsed by default"
            );
        }

        for theme in ["light", "dark"] {
            w.invoke_set_dark(theme == "dark");
            save(&format!("desktop-helpers-grouped-{theme}.png"))?;
        }

        // Toggling Done in the sidebar reveals its two finished rows.
        app.toggle_sidebar_group(gid, "done");
        let rows_after = side_rows(&w);
        let chat_idx2 = rows_after
            .iter()
            .position(|r| r.kind == "chat" && r.id == gid.to_string())
            .expect("grouped chat after toggle");
        let expanded_slice: Vec<_> = rows_after[chat_idx2..chat_idx2 + 6]
            .iter()
            .map(|r| {
                (
                    r.kind.as_str(),
                    r.title.as_str(),
                    r.status.as_str(),
                    r.expanded,
                )
            })
            .collect();
        ensure!(
            expanded_slice
                == [
                    ("chat", "Grouped helpers", "waiting", true),
                    ("group", "In progress (1)", "running", true),
                    (
                        "task",
                        "Verify dark mode contrast across modals",
                        "running",
                        false,
                    ),
                    ("group", "Done (2)", "done", true),
                    ("task", "Group helper agents in sidebar", "done", false),
                    ("task", "Check Android helper layout", "error", false),
                ],
            "unexpected sidebar rows after toggling Done: {expanded_slice:?}"
        );

        // Side agent's multi-line field: wraps, grows up to max height, resets on send.
        app.select_chat(id);
        w.set_side_running(true);
        w.invoke_set_side_input_text("".into());
        pump(&w)?;
        let one_line = w.invoke_side_input_height();
        let max_h = w.invoke_side_input_max_height();
        ensure!(
            (one_line - 32.0).abs() <= 0.5,
            "empty side field should be one line (32px), got {one_line}"
        );
        ensure!(
            max_h > one_line * 2.5,
            "side field max height should allow multiple lines, got {max_h}"
        );

        let sent = Rc::new(std::cell::RefCell::new(Vec::<String>::new()));
        let sent_cb = sent.clone();
        w.on_send_side(move |t| sent_cb.borrow_mut().push(t.to_string()));

        let long_note = "Also check how the side agent handles long notes when someone writes a detailed bug report with a long identifier like desktop_side_agent_multiline_wrapping_verification_identifier_without_spaces_1234567890 so it wraps cleanly across lines.\nSecond line: verify Shift+Enter inserts a newline, Enter sends, and the icon plus status text stay aligned with the first line.";
        w.invoke_focus_side_input();
        w.invoke_set_side_input_text(long_note.into());
        pump(&w)?;
        let grown = w.invoke_side_input_height();
        ensure!(
            grown > one_line + 10.0,
            "long side note should grow taller than one line: one={one_line}, grown={grown}"
        );
        ensure!(
            grown <= max_h + 0.5,
            "long side note must not exceed max height: grown={grown}, max={max_h}"
        );
        for theme in ["light", "dark"] {
            w.invoke_set_dark(theme == "dark");
            save(&format!("desktop-side-note-long-{theme}.png"))?;
        }

        // Even longer note caps at max height and scrolls internally.
        let very_long = format!("{long_note}\nLine 3\nLine 4\nLine 5\nLine 6\nLine 7\nLine 8");
        w.invoke_set_side_input_text(very_long.clone().into());
        pump(&w)?;
        let capped = w.invoke_side_input_height();
        ensure!(
            capped <= max_h + 0.5 && (capped - max_h).abs() <= 1.0,
            "very long note should cap at max height: capped={capped}, max={max_h}"
        );
        ensure!(
            w.invoke_side_input_content_height() > capped,
            "very long note should scroll inside once past max height"
        );

        // Sending via Enter empties the field and shrinks it back to one line.
        w.window().dispatch_event(WindowEvent::KeyPressed {
            text: Key::Return.into(),
        });
        w.window().dispatch_event(WindowEvent::KeyReleased {
            text: Key::Return.into(),
        });
        pump(&w)?;
        ensure!(sent.borrow().len() == 1 && sent.borrow()[0] == very_long);
        ensure!(w.invoke_side_input_text().is_empty());
        let after_send = w.invoke_side_input_height();
        ensure!(
            (after_send - one_line).abs() <= 0.5,
            "side field should return to one line after send: one={one_line}, after={after_send}"
        );

        // Whitespace-only notes are not sent and stay in the field.
        w.invoke_set_side_input_text("  \n\t ".into());
        pump(&w)?;
        w.window().dispatch_event(WindowEvent::KeyPressed {
            text: Key::Return.into(),
        });
        w.window().dispatch_event(WindowEvent::KeyReleased {
            text: Key::Return.into(),
        });
        pump(&w)?;
        ensure!(
            sent.borrow().len() == 1,
            "whitespace-only note must not be sent"
        );
        ensure!(
            w.invoke_side_input_text() == "  \n\t ",
            "whitespace-only note must remain in field"
        );
        w.invoke_set_side_input_text("".into());
        w.set_side_running(false);
        w.invoke_focus_input();
        pump(&w)?;

        // Main composer: a long text and a long word stay inside the box.
        let forty = (1..=40)
            .map(|i| format!("Line {i} of a long task description"))
            .collect::<Vec<_>>()
            .join("\n");
        for (name, text) in [("lines", forty), ("word", "unbroken".repeat(250))] {
            w.invoke_set_input_text(text.into());
            pump(&w)?;
            ensure!(w.invoke_input_content_height() > w.invoke_input_visible_height());
            for theme in ["light", "dark"] {
                w.invoke_set_dark(theme == "dark");
                save(&format!("desktop-composer-long-{name}-{theme}.png"))?;
            }
        }
        w.invoke_set_input_text("".into());
        pump(&w)?;
    }

    // Tables (3-column with long text, bold, code, Swedish; box-drawn table; file tree; wide 7-column).
    {
        let project = Project::new("/demo/Tables", Target::Local);
        app.store.upsert_project(&project)?;
        let mut tchat = Session::new(&project, Provider::Claude);
        tchat.title = "Table rendering".into();
        app.store.upsert_session(&tchat)?;
        app.store.add_message(&Message::new(
            tchat.id,
            Role::User,
            "",
            "Show a summary table, a box-drawn table, and the project tree.",
        ))?;
        app.store.add_message(&Message::new(
            tchat.id,
            Role::Assistant,
            "",
            concat!(
                "## Tabellöversikt\n\n",
                "| Modul | Förklaring | Tid |\n",
                "|:------|:-----------|----:|\n",
                "| **Kärna** | Parsar GFM-tabeller, ritade ramar och svenska bokstäver som **å, ä och ö** utan problem. | `12 ms` |\n",
                "| **Gränssnitt** | Justerar kolumnbredder efter [viktning](https://slint.dev) så långa texter radbryts snyggt i varje cell. | `42 ms` |\n",
                "| **Åtgärder** | Behåller rullningsläget medan nya rader strömmas in från agenten. | `8 ms` |\n\n",
                "┌───────────┬────────┬───────────────────────┐\n",
                "│ Ort       │ Antal  │ Anmärkning            │\n",
                "├───────────┼────────┼───────────────────────┤\n",
                "│ Göteborg  │ 12     │ Öppet vardagar        │\n",
                "│ Örebro    │ 7      │ Kräver `v0.18`        │\n",
                "└───────────┴────────┴───────────────────────┘\n\n",
                "crates/\n",
                "├── core/\n",
                "│   ├── src/markdown.rs\n",
                "│   └── ui/table.slint\n",
                "├── app/\n",
                "│   └── ui/main.slint\n",
                "└── mobile/\n",
                "    └── ui/mobile.slint",
            ),
        ))?;
        app.reload();
        app.select_chat(tchat.id);
        w.invoke_scroll_to_bottom();
        for theme in ["light", "dark"] {
            w.invoke_set_dark(theme == "dark");
            save(&format!("desktop-tables-{theme}.png"))?;
        }

        let mut wchat = Session::new(&project, Provider::Claude);
        wchat.title = "Wide table".into();
        app.store.upsert_session(&wchat)?;
        app.store.add_message(&Message::new(
            wchat.id,
            Role::User,
            "",
            "Show the 7-column cluster table and wide architecture diagram.",
        ))?;
        app.store.add_message(&Message::new(
            wchat.id,
            Role::Assistant,
            "",
            concat!(
                "## Wide 7-column table\n\n",
                "| ID | Region | Status | Owner | Latency | Build | Notes |\n",
                "|:---|:-------|:------:|:------|--------:|:-----:|:------|\n",
                "| 1 | Stockholm | **OK** | Åsa | `18 ms` | #412 | All checks green |\n",
                "| 2 | Göteborg | **OK** | Örjan | `24 ms` | #413 | Synced cleanly |\n",
                "| 3 | Malmö | `warn` | Björn | `91 ms` | #414 | Retry queue active |\n",
                "| 4 | Umeå | **OK** | Märta | `31 ms` | #415 | Fresh cache build |\n\n",
                "┌───────────────────────────┐      ┌───────────────────────────┐      ┌───────────────────┐\n",
                "│ Client (Desktop / Mobile) │ ───► │ Relay (wss / sync server) │ ───► │ Agent (Claude/AI) │\n",
                "└───────────────────────────┘      └───────────────────────────┘      └───────────────────┘",
            ),
        ))?;
        app.reload();
        app.select_chat(wchat.id);
        w.invoke_scroll_to_bottom();
        for theme in ["light", "dark"] {
            w.invoke_set_dark(theme == "dark");
            save(&format!("desktop-table-wide-{theme}.png"))?;
        }
    }

    // Workflows page: list+read view, edit mode, and AI writing in progress (light and dark).
    {
        let wf_root = tempfile::tempdir()?;
        let wf_global = wf_root.path().join("global");
        let wf_project_root = wf_root.path().join("demo-project");
        let wf_project_dir = crate::workflow::project_dir(&wf_project_root);
        crate::workflow::ensure_defaults(&wf_global);
        sc_core::workflows::save(
            &wf_project_dir,
            "solo",
            "# Solo (Project)\n\nWork directly in this repository without delegating.\n\n- Run `cargo fmt --all --check` and `cargo test --workspace` before finishing.\n- Keep UI strings in English.\n",
            sc_core::workflows::Scope::Project,
        )
        .map_err(anyhow::Error::msg)?;
        sc_core::workflows::save(
            &wf_project_dir,
            "release-check",
            "# Release Checklist\n\nBefore tagging a release:\n1. Verify `STATUS.md` is updated.\n2. Delegate a final diff review via `delegate_to_antigravity`.\n3. Run full workspace tests and clippy.\n",
            sc_core::workflows::Scope::Project,
        )
        .map_err(anyhow::Error::msg)?;

        let wf_project = Project::new(&wf_project_root.to_string_lossy(), Target::Local);
        app.store.upsert_project(&wf_project)?;
        let mut wf_chat = Session::new(&wf_project, Provider::Claude);
        wf_chat.title = "Workflows demo".into();
        wf_chat.workflow = Some("leader".into());
        app.store.upsert_session(&wf_chat)?;
        app.reload();
        app.select_chat(wf_chat.id);
        app.wf.global_dir_override = Some(wf_global);

        app.open_workflows();
        ensure!(w.get_wf_open(), "workflows dialog should be open");
        ensure!(
            w.get_wf_rows().row_count() == 4,
            "expected 4 merged workflows (leader, second-opinion, solo override, release-check)"
        );
        for theme in ["light", "dark"] {
            w.invoke_set_dark(theme == "dark");
            save(&format!("workflows-read-{theme}.png"))?;
        }

        app.wf_start_edit();
        let edited = format!(
            "{}\n- Always run `cargo clippy --workspace --all-targets -- -D warnings`.\n",
            app.wf.draft.trim_end()
        );
        app.wf_draft_edited(&edited);
        w.set_wf_draft(app.wf.draft.as_str().into());
        w.set_wf_ai_prompt("Also require a security review step before merging".into());
        for theme in ["light", "dark"] {
            w.invoke_set_dark(theme == "dark");
            save(&format!("workflows-edit-{theme}.png"))?;
        }

        w.set_wf_ai_busy(true);
        w.set_wf_ai_agent("Claude Code".into());
        for theme in ["light", "dark"] {
            w.invoke_set_dark(theme == "dark");
            save(&format!("workflows-ai-writing-{theme}.png"))?;
        }

        w.set_wf_ai_busy(false);
        app.wf_cancel_edit();
        app.wf_close_request();
        app.wf.global_dir_override = None;
        app.delete_project(wf_project.id);
        app.select_chat(id);
    }

    rules_views(&mut app, &w, &save)?;
    start_page_views(&mut app, &w, &save)?;
    app.select_chat(id);

    mode_and_plan_views(&mut app, &w, &save)?;
    app.select_chat(id);

    // "Continue when usage resets" påslaget, med tiden för en väntande väckning.
    {
        let mut projects = app.store.projects()?.into_iter();
        let project = projects
            .rfind(|p| p.target == sc_core::Target::Local)
            .unwrap();
        let chat = Session::new(&project, Provider::Claude);
        let cid = chat.id;
        app.insert_chat(chat)?;
        app.store.add_message(&Message::new(
            cid,
            Role::User,
            "",
            "Finish the refactor and run the tests.",
        ))?;
        app.store.set_quota_stop(
            cid,
            &sc_store::QuotaStop {
                provider: Provider::Claude,
                model: None,
                reset_at: Some(sc_core::now() + 2 * 3600),
            },
        )?;
        app.select_chat(cid);
        app.set_continue_on_reset(cid, true);
        ensure!(w.get_continue_on_reset(), "toggle should be on");
        ensure!(
            w.get_continue_note().starts_with("Continues at "),
            "pending time should show"
        );
        for (name, zoom, width, height) in
            [("", 1.0, 1160, 900), ("-zoom-150-narrow", 1.5, 900, 640)]
        {
            w.invoke_apply_zoom(zoom);
            w.window().set_size(PhysicalSize::new(width, height));
            for theme in ["light", "dark"] {
                w.invoke_set_dark(theme == "dark");
                save(&format!("continue-on-reset{name}-{theme}.png"))?;
            }
        }
        w.invoke_apply_zoom(1.0);
        w.window().set_size(PhysicalSize::new(1160, 900));
    }
    app.select_chat(id);

    sender_views(&mut app, &w, &save)?;
    selection_views(&mut app, &w, &save)?;
    chat_views(&mut app, &w, &save)?;
    git_views(&mut app, &w, &save)?;
    actions_views(&mut app, &w, &save)?;
    app.select_chat(id);
    build_cache_views(&mut app, &w, &save)?;

    w.invoke_set_dark(false);
    w.set_search_text("missing".into());
    app.search("missing");
    save("no-results.png")?;
    w.set_search_text("".into());
    app.search("");
    w.set_messages(Default::default());
    save("empty-chat.png")?;
    w.set_has_chat(false);
    w.set_has_chats(false);
    let rows = w.get_side_rows();
    let section = rows.row_data(0).unwrap();
    let project = rows.row_data(1).unwrap();
    w.set_side_rows([section, project].as_slice().into());
    save("no-chats.png")?;
    w.set_has_projects(false);
    w.set_side_rows(Default::default());
    w.set_chat_title("".into());
    save("empty.png")?;
    w.set_adding_project(true);
    save("add-project.png")?;
    w.hide()?;
    Ok(())
}

#[cfg(all(test, unix))]
#[test]
fn local_queue_turns() -> Result<()> {
    use sc_adapters::process::RunOutput;
    use std::os::unix::fs::PermissionsExt;
    // Keep Slint's global platform and the fake executable process-local.
    if std::env::var_os("SC_LOCAL_QUEUE_TEST").is_none() {
        let dir = tempfile::tempdir()?;
        let fake = dir.path().join("claude");
        std::fs::write(
            &fake,
            r#"#!/bin/sh
IFS= read -r line
echo '{"type":"result","is_error":false,"usage":{}}'
"#,
        )?;
        std::fs::set_permissions(&fake, std::fs::Permissions::from_mode(0o700))?;
        let status = std::process::Command::new(std::env::current_exe()?)
            .args(["--exact", "screenshot::local_queue_turns"])
            .env("SC_LOCAL_QUEUE_TEST", "1")
            .env("SIMPLECODING_CONFIG", dir.path().join("config.toml"))
            .env("SIMPLECODING_DATA_DIR", dir.path())
            .env("SIMPLECODING_CLAUDE_PATH", fake)
            .current_dir(dir.path())
            .status()?;
        assert!(status.success());
        return Ok(());
    }
    slint::platform::set_platform(Box::new(Headless))?;
    let store = Store::in_memory()?;
    let project = Project::new(".", Target::Local);
    store.upsert_project(&project)?;
    let s = Session::new(&project, Provider::Claude);
    store.upsert_session(&s)?;
    let w = MainWindow::new()?;
    let mut app = App::new(w.clone_strong(), store, Default::default());
    app.select_chat(s.id);
    app.send("start");
    app.send("first");
    app.send("second");
    assert_eq!(w.get_queue_rows().row_count(), 2);
    app.queued.clear();
    app.load_queues();
    assert_eq!(app.queued[&s.id].0[0].text, "first");
    // The headless backend has no event loop. Dispatch process completion here.
    app.on_output(s.id, RunOutput::Exit(RunStatus::Done));
    assert_eq!(app.queued[&s.id].0[0].text, "second");
    // Fönstret visas aldrig, men kön tar vid: ingen notis än.
    crate::desktop::SENT.with(|sent| assert!(sent.borrow().is_empty()));
    app.on_output(s.id, RunOutput::Exit(RunStatus::Cancelled));
    assert_eq!(w.get_queue_rows().row_count(), 1);
    app.send("/queue clear");
    assert_eq!(w.get_queue_rows().row_count(), 0);
    Ok(())
}

#[cfg(all(test, unix))]
#[test]
fn desktop_chat_scrolling_and_tool_rows() -> Result<()> {
    if std::env::var_os("SC_DESKTOP_SCROLL_TEST").is_none() {
        let dir = tempfile::tempdir()?;
        let status = std::process::Command::new(std::env::current_exe()?)
            .args([
                "--exact",
                "screenshot::desktop_chat_scrolling_and_tool_rows",
            ])
            .env("SC_DESKTOP_SCROLL_TEST", "1")
            .env("SIMPLECODING_CONFIG", dir.path().join("config.toml"))
            .env("SIMPLECODING_DATA_DIR", dir.path())
            .current_dir(dir.path())
            .status()?;
        assert!(status.success());
        return Ok(());
    }
    use slint::platform::{PointerEventButton, WindowEvent};

    let pump = |w: &MainWindow| -> Result<()> {
        for _ in 0..4 {
            slint::platform::update_timers_and_animations();
            let _ = w.window().take_snapshot()?;
        }
        Ok(())
    };
    let assert_at_bottom = |w: &MainWindow, label: &str| {
        let pos = w.invoke_chat_scroll_pos();
        let bottom = w.invoke_chat_scroll_bottom();
        assert!(
            bottom < -100.0,
            "{label}: expected scrollable chat, got bottom={bottom}"
        );
        assert!(
            (pos - bottom).abs() <= 4.0,
            "{label}: expected at bottom ({bottom}), got pos={pos}"
        );
    };

    slint::platform::set_platform(Box::new(Headless))?;
    let store = Store::in_memory()?;
    let project = Project::new("/demo/scroll", Target::Local);
    store.upsert_project(&project)?;

    let mut long_chat = Session::new(&project, Provider::Claude);
    long_chat.title = "Long chat".into();
    store.upsert_session(&long_chat)?;
    for i in 0..14 {
        store.add_message(&Message::new(
            long_chat.id,
            Role::User,
            "",
            &format!("Question {i}: check scrolling behavior."),
        ))?;
        store.add_message(&Message::new(
            long_chat.id,
            Role::Assistant,
            "",
            &format!(
                "### Reply {i}\n\nLine 1 of reply {i} with details.\n- Bullet A for {i}\n- Bullet B for {i}\n\n```rust\nfn step_{i}() -> usize {{ {i} }}\n```"
            ),
        ))?;
    }
    // Consecutive tool calls at the end to test collapsing and expanding without jump.
    let tool_run_start = 28;
    for (idx, (name, body, detail)) in [
        ("Read", "src/app.rs", "fn show_chat() {}"),
        ("Read", "ui/main.slint", "chat-list := ListView {}"),
        ("Bash (failed)", "```sh\ncargo test\n```", "1 test failed"),
        (
            "Edit",
            "src/app.rs\n```diff\n-old\n+new\n```",
            "Updated src/app.rs",
        ),
        ("Bash", "```sh\ncargo test\n```", "all tests passed"),
    ]
    .into_iter()
    .enumerate()
    {
        let mut m = Message::new(long_chat.id, Role::Tool, name, body);
        m.detail = format!("{detail}\nline 2 for tool {idx}\nline 3\nline 4");
        store.add_message(&m)?;
    }
    store.add_message(&Message::new(
        long_chat.id,
        Role::Assistant,
        "",
        "All tool calls finished and tests are green.",
    ))?;

    let mut delayed_chat = Session::new(&project, Provider::Claude);
    delayed_chat.title = "Delayed history".into();
    store.upsert_session(&delayed_chat)?;

    let w = MainWindow::new()?;
    w.show()?;
    w.window().set_size(PhysicalSize::new(1160, 720));
    let mut app = App::new(w.clone_strong(), store, Default::default());

    // 1. Open long chat -> lands at very bottom.
    app.select_chat(long_chat.id);
    pump(&w)?;
    assert_at_bottom(&w, "open long chat");
    assert!(w.get_chat_following(), "should follow after open");
    assert!(
        !w.get_show_scroll_down(),
        "scroll-down button should be hidden at bottom"
    );
    // Verify the 5 consecutive tool calls collapsed into 1 row.
    let msgs = w.get_messages();
    assert_eq!(msgs.row_count(), 30); // 28 text + 1 tool run + 1 final assistant
    let run_row = msgs.row_data(28).unwrap();
    assert_eq!(run_row.role.as_str(), "tool");
    assert_eq!(run_row.title.as_str(), "5 steps · Read 2, Bash 2, Edit 1");
    assert_eq!(run_row.failed_label.as_str(), "1 failed");
    assert!(!run_row.expanded);

    // 2. Append & stream while at bottom -> follows automatically.
    app.transcript(long_chat.id)
        .apply(&sc_core::AgentEvent::TextDelta {
            text: "Streaming reply part 1.\n\n".into(),
        });
    app.show_chat();
    pump(&w)?;
    assert_at_bottom(&w, "stream chunk 1 while at bottom");
    app.transcript(long_chat.id)
        .apply(&sc_core::AgentEvent::TextDelta {
            text: "Streaming reply part 2 with more lines:\n- one\n- two\n- three\n- four\n".into(),
        });
    app.show_chat();
    pump(&w)?;
    assert_at_bottom(&w, "stream chunk 2 while at bottom");

    // 3. Scroll up -> button appears; appending/streaming while scrolled up stays put.
    let list_pos = slint::LogicalPosition::new(700.0, 350.0);
    for _ in 0..6 {
        w.window().dispatch_event(WindowEvent::PointerScrolled {
            position: list_pos,
            delta_x: 0.0,
            delta_y: 180.0,
        });
        pump(&w)?;
    }
    let scrolled_pos = w.invoke_chat_scroll_pos();
    let bottom_before_append = w.invoke_chat_scroll_bottom();
    assert!(
        scrolled_pos > bottom_before_append + 100.0,
        "expected scrolled up, pos={scrolled_pos}, bottom={bottom_before_append}"
    );
    assert!(
        !w.get_chat_following(),
        "should stop following after scroll up"
    );
    assert!(
        w.get_show_scroll_down(),
        "scroll-down button should be visible when scrolled up"
    );

    app.transcript(long_chat.id)
        .apply(&sc_core::AgentEvent::TextDelta {
            text: "\nMore streamed text while user reads older messages.\nExtra line 1\nExtra line 2\nExtra line 3\n".into(),
        });
    app.show_chat();
    pump(&w)?;
    let pos_after_stream = w.invoke_chat_scroll_pos();
    assert!(
        (pos_after_stream - scrolled_pos).abs() <= 4.0,
        "scrolled-up view jumped on stream: before={scrolled_pos}, after={pos_after_stream}"
    );
    assert!(w.get_show_scroll_down());

    // 4. Scroll-down button jumps back to bottom.
    // Button is 36x36 at x = parent.width - 60, y = parent.height - 48 inside the chat area.
    w.invoke_scroll_to_bottom();
    pump(&w)?;
    assert_at_bottom(&w, "after scroll-down button");
    assert!(w.get_chat_following());
    assert!(!w.get_show_scroll_down());

    // Expanding and collapsing at the bottom keeps following.
    app.toggle_run(tool_run_start);
    pump(&w)?;
    assert!(!w.get_chat_following());
    app.toggle_run(tool_run_start);
    pump(&w)?;
    assert!(w.get_chat_following(), "collapse at bottom must follow");
    app.transcript(long_chat.id)
        .apply(&sc_core::AgentEvent::TextDelta {
            text: "\nAfter collapse:\n- one\n- two\n- three\n".into(),
        });
    app.show_chat();
    pump(&w)?;
    assert_at_bottom(&w, "stream after expand and collapse");

    // Expanded and left open: streaming does not move the view.
    app.toggle_run(tool_run_start);
    pump(&w)?;
    let pos_expanded = w.invoke_chat_scroll_pos();
    app.transcript(long_chat.id)
        .apply(&sc_core::AgentEvent::TextDelta {
            text: "\nWhile expanded:\n- one\n- two\n- three\n".into(),
        });
    app.show_chat();
    pump(&w)?;
    assert!((w.invoke_chat_scroll_pos() - pos_expanded).abs() <= 4.0);
    app.toggle_run(tool_run_start);
    w.invoke_scroll_to_bottom();
    pump(&w)?;

    // 5. Expanding a tool row must not make the view jump (and survives streaming).
    let pos_before_expand = w.invoke_chat_scroll_pos();
    app.toggle_run(tool_run_start);
    pump(&w)?;
    let pos_after_expand = w.invoke_chat_scroll_pos();
    assert!(
        (pos_after_expand - pos_before_expand).abs() <= 4.0,
        "expanding tool run jumped view: before={pos_before_expand}, after={pos_after_expand}"
    );
    assert!(w.get_messages().row_data(28).unwrap().expanded);

    // Expanding an individual tool call inside the run must also not jump.
    let pos_before_step = w.invoke_chat_scroll_pos();
    app.toggle_item(tool_run_start + 3);
    pump(&w)?;
    let pos_after_step = w.invoke_chat_scroll_pos();
    assert!(
        (pos_after_step - pos_before_step).abs() <= 4.0,
        "expanding individual step jumped view: before={pos_before_step}, after={pos_after_step}"
    );
    assert!(
        w.get_messages()
            .row_data(28)
            .unwrap()
            .steps
            .row_data(3)
            .unwrap()
            .expanded
    );

    // Expanded state survives streaming a new tool call into an active run.
    app.transcript(long_chat.id)
        .apply(&sc_core::AgentEvent::ToolCall {
            id: "t1".into(),
            name: "Bash".into(),
            input: r#"{"command":"cargo test"}"#.into(),
        });
    app.show_chat();
    pump(&w)?;
    let new_run_idx = w.get_messages().row_count() - 1;
    let new_run_start = w.get_messages().row_data(new_run_idx).unwrap().run_start as usize;
    app.toggle_run(new_run_start);
    pump(&w)?;
    assert!(w.get_messages().row_data(new_run_idx).unwrap().expanded);
    app.transcript(long_chat.id)
        .apply(&sc_core::AgentEvent::ToolCall {
            id: "t2".into(),
            name: "Read".into(),
            input: r#"{"file_path":"src/lib.rs"}"#.into(),
        });
    app.show_chat();
    pump(&w)?;
    let expanded_after_stream = w.get_messages().row_data(new_run_idx).unwrap();
    assert!(
        expanded_after_stream.expanded,
        "expanded state must survive streaming new tool calls"
    );
    assert_eq!(expanded_after_stream.steps.row_count(), 2);

    // 6. Sending a message while scrolled up jumps to bottom.
    for _ in 0..5 {
        w.window().dispatch_event(WindowEvent::PointerScrolled {
            position: list_pos,
            delta_x: 0.0,
            delta_y: 200.0,
        });
        pump(&w)?;
    }
    assert!(!w.get_chat_following());
    app.transcript(long_chat.id)
        .add(Role::User, "", "New user message");
    app.show_chat();
    pump(&w)?;
    assert_at_bottom(&w, "after user sends message");

    // 7. Opening a chat whose history arrives later lands at bottom.
    app.select_chat(delayed_chat.id);
    pump(&w)?;
    for i in 0..50 {
        app.transcript(delayed_chat.id)
            .add(Role::User, "", &format!("Delayed prompt {i}"));
        app.transcript(delayed_chat.id).add(
            Role::Assistant,
            "",
            &format!("Delayed reply {i}\n- item 1\n- item 2\n- item 3"),
        );
    }
    app.show_chat();
    pump(&w)?;
    assert_at_bottom(&w, "delayed history arrival");
    assert_eq!(w.get_messages().row_count(), sc_core::tools::WINDOW_SIZE);
    assert_eq!(w.get_hidden_messages(), 20);

    // 8. "Show earlier messages" keeps scroll position, reveals 80 more, and resumes following at bottom.
    let mut very_long = Session::new(&project, Provider::Claude);
    very_long.title = "Very long chat".into();
    app.store.upsert_session(&very_long)?;
    for i in 0..100 {
        app.store.add_message(&Message::new(
            very_long.id,
            Role::User,
            "",
            &format!("Earlier prompt {i}"),
        ))?;
        app.store.add_message(&Message::new(
            very_long.id,
            Role::Assistant,
            "",
            &format!("Earlier reply {i}\n- detail a\n- detail b"),
        ))?;
    }
    app.reload();
    app.select_chat(very_long.id);
    pump(&w)?;
    assert_at_bottom(&w, "open very long chat");
    assert_eq!(w.get_messages().row_count(), sc_core::tools::WINDOW_SIZE);
    assert_eq!(w.get_hidden_messages(), 120);

    w.invoke_scroll_to_top();
    pump(&w)?;
    assert!(!w.get_chat_following());
    let old_h = w.invoke_chat_scroll_height();
    let old_y = w.invoke_chat_scroll_pos();
    app.show_earlier();
    pump(&w)?;
    assert_eq!(
        w.get_messages().row_count(),
        sc_core::tools::WINDOW_SIZE * 2
    );
    assert_eq!(w.get_hidden_messages(), 40);
    assert!(!w.get_chat_following());
    let new_h = w.invoke_chat_scroll_height();
    let new_y = w.invoke_chat_scroll_pos();
    assert!(
        new_h > old_h + 100.0,
        "expected content height to grow: old={old_h}, new={new_h}"
    );
    let expected_y = old_y - (new_h - old_h);
    assert!(
        (new_y - expected_y).abs() <= 4.0,
        "show earlier did not keep scroll position: old_y={old_y}, old_h={old_h}, new_h={new_h}, expected_y={expected_y}, new_y={new_y}"
    );

    // While expanded and not at bottom, streaming never removes rows from the top or jumps.
    app.transcript(very_long.id)
        .apply(&sc_core::AgentEvent::TextDelta {
            text: "Streaming while reading earlier messages.\n".into(),
        });
    app.show_chat();
    pump(&w)?;
    assert_eq!(w.get_hidden_messages(), 40);
    assert_eq!(
        w.get_messages().row_count(),
        sc_core::tools::WINDOW_SIZE * 2 + 1
    );
    assert!((w.invoke_chat_scroll_pos() - new_y).abs() <= 4.0);

    // Returning to bottom resumes following and trims on subsequent growth.
    w.invoke_scroll_to_bottom();
    pump(&w)?;
    assert_at_bottom(&w, "return to bottom after show earlier");
    assert!(w.get_chat_following());
    app.transcript(very_long.id)
        .apply(&sc_core::AgentEvent::TextDelta {
            text: "More text at bottom.\n".into(),
        });
    app.show_chat();
    pump(&w)?;
    assert_at_bottom(&w, "stream after returning to bottom");
    assert!(w.get_messages().row_count() <= sc_core::tools::WINDOW_TRIM_AT);

    // Keep PointerEventButton used for real click check if needed
    let _ = PointerEventButton::Left;
    w.hide()?;
    Ok(())
}

/// Alla rader i chatten skapas på en gång. Mäter att även en lång chat går att använda.
#[cfg(all(test, unix))]
#[test]
fn long_chats_stay_responsive() -> Result<()> {
    if std::env::var_os("SC_LONG_CHAT_TEST").is_none() {
        let dir = tempfile::tempdir()?;
        let status = std::process::Command::new(std::env::current_exe()?)
            .args([
                "--exact",
                "screenshot::long_chats_stay_responsive",
                "--nocapture",
            ])
            .env("SC_LONG_CHAT_TEST", "1")
            .env("SIMPLECODING_CONFIG", dir.path().join("config.toml"))
            .env("SIMPLECODING_DATA_DIR", dir.path())
            .current_dir(dir.path())
            .status()?;
        assert!(status.success());
        return Ok(());
    }
    slint::platform::set_platform(Box::new(Headless))?;
    let store = Store::in_memory()?;
    let project = Project::new("/demo/long", Target::Local);
    store.upsert_project(&project)?;
    let mut chats = vec![];
    for turns in [20, 200, 1000] {
        let chat = Session::new(&project, Provider::Claude);
        store.upsert_session(&chat)?;
        for i in 0..turns {
            for (role, title, text) in [
                (Role::User, "", format!("Question {i}")),
                (
                    Role::Assistant,
                    "",
                    format!(
                        "### Reply {i}\n\nSome *text* here.\n- one\n- two\n\n```rust\nfn f{i}() {{}}\n```"
                    ),
                ),
                (Role::Tool, "Bash", "```sh\nls\n```".into()),
                (Role::Tool, "Read", "src/lib.rs".into()),
            ] {
                store.add_message(&Message::new(chat.id, role, title, &text))?;
            }
        }
        chats.push((turns, chat.id));
    }
    let w = MainWindow::new()?;
    w.show()?;
    w.window().set_size(PhysicalSize::new(1160, 720));
    let mut app = App::new(w.clone_strong(), store, Default::default());
    let mut times = vec![];
    for (turns, id) in chats {
        let start = std::time::Instant::now();
        app.select_chat(id);
        slint::platform::update_timers_and_animations();
        let _ = w.window().take_snapshot()?;
        let open = start.elapsed();
        assert!(
            w.get_messages().row_count() <= sc_core::tools::WINDOW_TRIM_AT,
            "{turns} turns: open model had {} rows",
            w.get_messages().row_count()
        );
        let start = std::time::Instant::now();
        for _ in 0..5 {
            app.transcript(id).apply(&sc_core::AgentEvent::TextDelta {
                text: "More text.\n\n".into(),
            });
            app.show_chat();
            slint::platform::update_timers_and_animations();
            let _ = w.window().take_snapshot()?;
            assert!(
                w.get_messages().row_count() <= sc_core::tools::WINDOW_TRIM_AT,
                "{turns} turns: streaming model had {} rows",
                w.get_messages().row_count()
            );
        }
        let frame = start.elapsed() / 5;
        println!("{turns} turns: open {open:?}, frame while streaming {frame:?}");
        times.push(frame);
    }
    assert!(
        times[2] <= times[0] * 4,
        "1000 turns ({:?}) exceeded 4x 20 turns ({:?})",
        times[2],
        times[0]
    );
    w.hide()?;
    Ok(())
}

#[cfg(all(test, unix))]
#[test]
fn security_controls_and_token_persistence() -> Result<()> {
    if std::env::var_os("SC_SECURITY_UI_TEST").is_none() {
        let dir = tempfile::tempdir()?;
        let status = std::process::Command::new(std::env::current_exe()?)
            .args([
                "--exact",
                "screenshot::security_controls_and_token_persistence",
            ])
            .env("SC_SECURITY_UI_TEST", "1")
            .env("SIMPLECODING_CONFIG", dir.path().join("config.toml"))
            .env("SIMPLECODING_DATA_DIR", dir.path())
            .current_dir(dir.path())
            .status()?;
        assert!(status.success());
        return Ok(());
    }
    slint::platform::set_platform(Box::new(Headless))?;
    let dir_a = tempfile::tempdir()?;
    let dir_b = tempfile::tempdir()?;
    for d in [&dir_a, &dir_b] {
        std::fs::create_dir(d.path().join(".claude"))?;
        std::fs::write(d.path().join(".claude/settings.json"), "{}")?;
    }
    let path_a = dir_a.path().to_str().unwrap();
    let path_b = dir_b.path().to_str().unwrap();

    let store = Store::in_memory()?;
    let proj_a = Project::new(path_a, Target::Local);
    let proj_b = Project::new(path_b, Target::Local);
    let proj_vm = Project::new("/vm/project", Target::Remote { name: "vm1".into() });
    store.upsert_project(&proj_a)?;
    store.upsert_project(&proj_b)?;
    store.upsert_project(&proj_vm)?;

    let chat_a = Session::new(&proj_a, Provider::Claude);
    let chat_b = Session::new(&proj_b, Provider::Claude);
    let chat_codex = Session::new(&proj_a, Provider::Codex);
    let chat_vm = Session::new(&proj_vm, Provider::Claude);
    for s in [&chat_a, &chat_b, &chat_codex, &chat_vm] {
        store.upsert_session(s)?;
    }

    let vm_target = sc_core::config::RemoteTarget {
        name: "vm1".into(),
        ssh_host: "-".into(),
        identity_file: None,
        daemon_port: 7879,
        sync: true,
        sync_port: 7878,
        local_port: 0,
        token: Some("old-token".into()),
    };
    let config = sc_core::config::Config {
        targets: vec![vm_target.clone()],
        ..Default::default()
    };
    let w = MainWindow::new()?;
    let mut app = App::new(w.clone_strong(), store, config);

    // 1. Phone approvals setting round-trip.
    app.open_settings();
    assert!(!w.get_phone_approvals());
    w.set_phone_approvals(true);
    app.save_settings();
    assert!(app.config.allow_phone_approvals);
    let saved_cfg = sc_core::config::load()?;
    assert!(saved_cfg.allow_phone_approvals);
    w.set_settings_open(false);

    // 2. Trusted folder notice only on Claude chats, and confirmation bound to opened session.
    app.select_chat(chat_codex.id);
    assert!(!w.get_folder_untrusted_notice());
    assert!(!w.get_folder_trusted_settings());

    app.select_chat(chat_a.id);
    assert!(w.get_folder_untrusted_notice());
    assert!(!w.get_folder_trusted_settings());
    app.open_trust_confirmation();
    let bound_id = Uuid::parse_str(&w.get_trusting_folder_id())?;
    assert_eq!(bound_id, chat_a.id);
    assert_eq!(w.get_trusting_folder_path().as_str(), path_a);

    // Switch to chat_b before confirming: confirmation must still trust chat_a's folder, not chat_b's.
    app.select_chat(chat_b.id);
    assert!(w.get_folder_untrusted_notice());
    app.trust_chat_folder(bound_id, true);
    assert!(app.store.folder_trusted(path_a));
    assert!(!app.store.folder_trusted(path_b));
    assert!(w.get_folder_untrusted_notice());

    // chat_a now shows "Stop trusting this folder" and no notice; untrusting restores notice.
    app.select_chat(chat_a.id);
    assert!(!w.get_folder_untrusted_notice());
    assert!(w.get_folder_trusted_settings());
    app.trust_chat_folder(chat_a.id, false);
    assert!(w.get_folder_untrusted_notice());
    assert!(!w.get_folder_trusted_settings());

    // 3. Always allow updates on ApprovalResolved and clears on Reset.
    let req = sc_core::ApprovalRequest {
        id: "r1".into(),
        session_id: chat_a.id,
        tool: "Bash".into(),
        summary: "ls".into(),
        input_json: "{}".into(),
        created_at: 1,
    };
    app.on_output(
        chat_a.id,
        sc_adapters::process::RunOutput::Event(sc_core::AgentEvent::ApprovalResolved {
            request: Box::new(req),
            answer: sc_core::ApprovalAnswer::new("r1".into(), true, true),
            by: "Desktop".into(),
            at: 2,
        }),
    );
    assert_eq!(w.get_allowed_tools().as_str(), "Bash");
    app.reset_allowed_tools(chat_a.id);
    assert_eq!(w.get_allowed_tools().as_str(), "");

    // 4. VM ServerMsg::FolderTrust and ServerMsg::AllowedTools refresh the current VM chat.
    app.select_chat(chat_vm.id);
    assert!(!w.get_folder_untrusted_notice());
    assert_eq!(w.get_allowed_tools().as_str(), "");
    crate::remote::handle_for_test(
        &mut app,
        "vm1",
        sc_core::protocol::ServerMsg::FolderTrust {
            path: "/vm/project".into(),
            has_settings: true,
            trusted: false,
            error: None,
        },
    );
    assert!(w.get_folder_untrusted_notice());
    crate::remote::handle_for_test(
        &mut app,
        "vm1",
        sc_core::protocol::ServerMsg::AllowedTools {
            session_id: chat_vm.id,
            tools: vec!["Bash".into(), "Edit".into()],
        },
    );
    assert_eq!(w.get_allowed_tools().as_str(), "Bash, Edit");

    // 5. Token rotation persists the new token even when restarted=false and panel is closed.
    let new_tok_1 = "1".repeat(64);
    w.set_phones_open(false);
    let seq = app.phones_gen;
    let still_open = crate::settings::apply_change_token(
        &mut app,
        seq,
        0,
        &vm_target,
        &crate::phones::NewToken {
            token: new_tok_1.clone(),
            restarted: false,
        },
        true,
    );
    assert!(!still_open);
    assert_eq!(
        app.config.targets[0].token.as_deref(),
        Some(new_tok_1.as_str())
    );
    assert_eq!(
        sc_core::config::load()?.targets[0].token.as_deref(),
        Some(new_tok_1.as_str())
    );
    assert!(matches!(
        crate::sync::Destination::from_config(&app.config),
        Some(crate::sync::Destination::Vm(_, t)) if t == new_tok_1
    ));
    let status = w.get_status_text().to_string();
    assert_eq!(
        status,
        "Token changed, but the services did not restart. Restart them on the VM."
    );
    assert!(!status.contains(&new_tok_1));

    // Also when panel is open and restarted=false: token saved and warning shown without leaking token.
    let new_tok_2 = "2".repeat(64);
    w.set_vm_index(0);
    w.set_phones_open(true);
    let seq = app.phones_gen;
    let still_open = crate::settings::apply_change_token(
        &mut app,
        seq,
        0,
        &vm_target,
        &crate::phones::NewToken {
            token: new_tok_2.clone(),
            restarted: false,
        },
        true,
    );
    assert!(still_open);
    assert_eq!(
        sc_core::config::load()?.targets[0].token.as_deref(),
        Some(new_tok_2.as_str())
    );
    assert!(!w.get_phones_success());
    let fb = w.get_phones_feedback().to_string();
    assert_eq!(
        fb,
        "Token changed, but the services did not restart. Restart them on the VM."
    );
    assert!(!fb.contains(&new_tok_2));

    // 6. Messages for a token change, with the dialog open and closed.
    use crate::settings::{RemoveResult, finish_phone_action, show_phone_list};
    let changed = |token: &str| {
        Ok(RemoveResult::TokenChanged(crate::phones::NewToken {
            token: token.repeat(64),
            restarted: true,
        }))
    };
    for (removing, token, message) in [
        (
            false,
            "3",
            "Token changed. Agents on the VM were stopped; send a message to continue a chat.",
        ),
        (
            true,
            "4",
            "Phone removed and token changed. Agents on the VM were stopped; send a message to continue a chat.",
        ),
    ] {
        w.set_phones_open(true);
        let seq = app.phones_gen;
        assert!(finish_phone_action(
            &mut app,
            seq,
            0,
            &vm_target,
            removing,
            changed(token)
        ));
        assert!(w.get_phones_success());
        assert_eq!(w.get_phones_feedback(), message);
        // A failed list refresh keeps the message.
        show_phone_list(&w, Err("ssh failed".into()), true);
        assert_eq!(w.get_phones_feedback(), message);
    }
    w.set_phones_open(false);
    for (removing, result, message) in [
        (
            true,
            Err("Phone removed, but could not change token: no".into()),
            "Phone removed, but could not change token: no",
        ),
        (true, Err("no".into()), "Could not remove phone: no"),
        (false, Err("no".into()), "Could not change token: no"),
        (
            true,
            Ok(RemoveResult::Revoked(false)),
            "The key is removed, but an open connection may still be active. Change the token to shut it out.",
        ),
    ] {
        let seq = app.phones_gen;
        app.status("");
        assert!(!finish_phone_action(
            &mut app, seq, 0, &vm_target, removing, result
        ));
        assert_eq!(w.get_status_text(), message);
    }

    Ok(())
}

#[cfg(all(test, unix))]
#[test]
fn desktop_helpers_grouped_and_side_note_field() -> Result<()> {
    if std::env::var_os("SC_HELPERS_SIDE_TEST").is_none() {
        let dir = tempfile::tempdir()?;
        let status = std::process::Command::new(std::env::current_exe()?)
            .args([
                "--exact",
                "screenshot::desktop_helpers_grouped_and_side_note_field",
            ])
            .env("SC_HELPERS_SIDE_TEST", "1")
            .env("SIMPLECODING_CONFIG", dir.path().join("config.toml"))
            .env("SIMPLECODING_DATA_DIR", dir.path())
            .current_dir(dir.path())
            .status()?;
        assert!(status.success());
        return Ok(());
    }
    use slint::platform::{Key, WindowEvent};

    let pump = |w: &MainWindow| -> Result<()> {
        for _ in 0..3 {
            slint::platform::update_timers_and_animations();
            let _ = w.window().take_snapshot()?;
        }
        Ok(())
    };
    let side_rows = |w: &MainWindow| -> Vec<crate::SideRow> {
        let m = w.get_side_rows();
        (0..m.row_count()).map(|i| m.row_data(i).unwrap()).collect()
    };

    slint::platform::set_platform(Box::new(Headless))?;
    let store = Store::in_memory()?;
    let project = Project::new("/demo/helpers", Target::Local);
    store.upsert_project(&project)?;
    let mut chat = Session::new(&project, Provider::Claude);
    chat.title = "Helper grouping".into();
    store.upsert_session(&chat)?;
    store.add_message(&Message::new(chat.id, Role::User, "", "Delegate work"))?;
    store.add_message(&Message::new(
        chat.id,
        Role::Assistant,
        "",
        "Launched helpers.",
    ))?;

    let t_done_1 = Task {
        id: Uuid::new_v4(),
        session_id: chat.id,
        provider: Provider::Claude,
        model: None,
        prompt: "Finished helper one".into(),
        workdir: project.path.clone(),
        worktree: None,
        status: RunStatus::Done,
        result: "ok".into(),
        log: String::new(),
        created_at: 1,
        updated_at: 1,
    };
    let t_run = Task {
        id: Uuid::new_v4(),
        session_id: chat.id,
        provider: Provider::Codex,
        model: None,
        prompt: "Active helper".into(),
        workdir: project.path.clone(),
        worktree: None,
        status: RunStatus::Running,
        result: String::new(),
        log: String::new(),
        created_at: 2,
        updated_at: 2,
    };
    let t_done_2 = Task {
        id: Uuid::new_v4(),
        session_id: chat.id,
        provider: Provider::Antigravity,
        model: None,
        prompt: "Finished helper two".into(),
        workdir: project.path.clone(),
        worktree: None,
        status: RunStatus::Cancelled,
        result: "stopped".into(),
        log: String::new(),
        created_at: 3,
        updated_at: 3,
    };
    store.upsert_task(&t_done_1)?;
    store.upsert_task(&t_run)?;
    store.upsert_task(&t_done_2)?;
    expect_report(&store, &chat, t_run.id)?;

    let w = MainWindow::new()?;
    w.show()?;
    w.window().set_size(PhysicalSize::new(1160, 720));
    let mut app = App::new(w.clone_strong(), store, Default::default());
    app.select_chat(chat.id);
    pump(&w)?;

    // 1. Auto-open while running; sidebar kinds & order: chat, group In progress, task, group Done.
    let rows = side_rows(&w);
    let summary: Vec<_> = rows
        .iter()
        .skip(2)
        .map(|r| (r.kind.as_str(), r.title.as_str(), r.expanded))
        .collect();
    assert_eq!(
        summary,
        [
            ("chat", "Helper grouping", true),
            ("group", "In progress (1)", true),
            ("task", "Active helper", false),
            ("group", "Done (2)", false),
        ]
    );

    // Toggling Done shows its two finished rows.
    app.toggle_sidebar_group(chat.id, "done");
    let rows2 = side_rows(&w);
    let summary2: Vec<_> = rows2
        .iter()
        .skip(2)
        .map(|r| (r.kind.as_str(), r.title.as_str(), r.status.as_str()))
        .collect();
    assert_eq!(
        summary2,
        [
            ("chat", "Helper grouping", "waiting"),
            ("group", "In progress (1)", "running"),
            ("task", "Active helper", "running"),
            ("group", "Done (2)", "done"),
            ("task", "Finished helper one", "done"),
            ("task", "Finished helper two", "cancelled"),
        ]
    );

    // 2. Opening a helper from the sidebar shows its chat; Esc goes back.
    app.select_task(t_run.id);
    pump(&w)?;
    assert_eq!(w.get_helper_parent(), "Helper grouping");
    assert_eq!(w.get_chat_title(), "Active helper");
    let rows = side_rows(&w);
    assert!(
        rows.iter()
            .any(|r| r.kind == "task" && r.title == "Active helper" && r.selected)
    );
    assert_eq!(rows.iter().filter(|r| r.kind == "chat").count(), 1);
    let back = Rc::new(std::cell::Cell::new(false));
    let pressed = back.clone();
    w.on_back_to_parent(move || pressed.set(true));
    w.invoke_focus_input();
    pump(&w)?;
    w.window().dispatch_event(WindowEvent::KeyPressed {
        text: Key::Escape.into(),
    });
    assert!(back.get(), "Esc must go back from a helper chat");
    app.back_to_parent();
    pump(&w)?;
    assert_eq!(w.get_helper_parent(), "");

    // 3. Side agent field: one line, wraps a single very long word, Shift+Enter newline,
    //    caps at max height, scrolls, whitespace-only ignored, Enter sends & resets height.
    let sent = Rc::new(std::cell::RefCell::new(Vec::<String>::new()));
    let sent_cb = sent.clone();
    w.on_send_side(move |t| sent_cb.borrow_mut().push(t.to_string()));

    let one_line = w.invoke_side_input_height();
    let max_h = w.invoke_side_input_max_height();
    assert!((one_line - 32.0).abs() <= 0.5);
    assert!(max_h > one_line * 2.5);

    // Single very long word without spaces wraps and grows taller than one line.
    w.invoke_focus_side_input();
    w.invoke_set_side_input_text("x".repeat(260).into());
    pump(&w)?;
    let long_word_h = w.invoke_side_input_height();
    assert!(
        long_word_h > one_line + 10.0,
        "very long word without spaces must wrap: one={one_line}, got={long_word_h}"
    );
    assert!(long_word_h <= max_h + 0.5);

    // Shift+Enter inserts a newline without sending.
    w.invoke_set_side_input_text("First line".into());
    pump(&w)?;
    w.window().dispatch_event(WindowEvent::KeyPressed {
        text: Key::Shift.into(),
    });
    w.window().dispatch_event(WindowEvent::KeyPressed {
        text: Key::Return.into(),
    });
    w.window().dispatch_event(WindowEvent::KeyReleased {
        text: Key::Return.into(),
    });
    w.window().dispatch_event(WindowEvent::KeyReleased {
        text: Key::Shift.into(),
    });
    pump(&w)?;
    assert!(sent.borrow().is_empty(), "Shift+Enter must not send");
    assert!(
        w.invoke_side_input_text().contains('\n'),
        "Shift+Enter must insert a newline"
    );
    assert!(w.invoke_side_input_height() > one_line + 10.0);

    // Whitespace-only note stays in the field and is not sent on Enter.
    w.invoke_set_side_input_text("   \n  ".into());
    pump(&w)?;
    w.window().dispatch_event(WindowEvent::KeyPressed {
        text: Key::Return.into(),
    });
    w.window().dispatch_event(WindowEvent::KeyReleased {
        text: Key::Return.into(),
    });
    pump(&w)?;
    assert!(sent.borrow().is_empty());
    assert_eq!(w.invoke_side_input_text().as_str(), "   \n  ");

    // Multi-line note beyond max lines caps at max_h, scrolls, and resets on Enter.
    let tall = (1..=10)
        .map(|i| format!("Line {i} of a long side note"))
        .collect::<Vec<_>>()
        .join("\n");
    w.invoke_set_side_input_text(tall.clone().into());
    pump(&w)?;
    let capped = w.invoke_side_input_height();
    assert!((capped - max_h).abs() <= 1.0);
    assert!(w.invoke_side_input_content_height() > capped);

    w.window().dispatch_event(WindowEvent::KeyPressed {
        text: Key::Return.into(),
    });
    w.window().dispatch_event(WindowEvent::KeyReleased {
        text: Key::Return.into(),
    });
    pump(&w)?;
    assert_eq!(sent.borrow().as_slice(), &[tall]);
    assert_eq!(w.invoke_side_input_text().as_str(), "");
    assert!((w.invoke_side_input_height() - one_line).abs() <= 0.5);
    assert!((w.invoke_side_input_scroll_y()).abs() <= 0.5);

    w.hide()?;
    Ok(())
}

#[cfg(all(test, unix))]
#[test]
fn desktop_helper_scrolling() -> Result<()> {
    if std::env::var_os("SC_DESKTOP_HELPER_SCROLL_TEST").is_none() {
        let dir = tempfile::tempdir()?;
        let status = std::process::Command::new(std::env::current_exe()?)
            .args(["--exact", "screenshot::desktop_helper_scrolling"])
            .env("SC_DESKTOP_HELPER_SCROLL_TEST", "1")
            .env("SIMPLECODING_CONFIG", dir.path().join("config.toml"))
            .env("SIMPLECODING_DATA_DIR", dir.path())
            .current_dir(dir.path())
            .status()?;
        assert!(status.success());
        return Ok(());
    }
    use slint::platform::WindowEvent;

    let pump = |w: &MainWindow| -> Result<()> {
        for _ in 0..4 {
            slint::platform::update_timers_and_animations();
            let _ = w.window().take_snapshot()?;
        }
        Ok(())
    };
    let assert_chat_at_bottom = |w: &MainWindow, label: &str| {
        let pos = w.invoke_chat_scroll_pos();
        let bottom = w.invoke_chat_scroll_bottom();
        assert!(
            bottom < -100.0,
            "{label}: expected scrollable chat, got bottom={bottom}"
        );
        assert!(
            (pos - bottom).abs() <= 4.0,
            "{label}: expected chat at bottom ({bottom}), got pos={pos}"
        );
    };
    slint::platform::set_platform(Box::new(Headless))?;
    let store = Store::in_memory()?;
    let project = Project::new("/demo/helper-scroll", Target::Local);
    store.upsert_project(&project)?;
    let mut chat = Session::new(&project, Provider::Claude);
    chat.title = "Helper scrolling".into();
    store.upsert_session(&chat)?;
    for i in 0..10 {
        store.add_message(&Message::new(
            chat.id,
            Role::User,
            "",
            &format!("Task step {i}: verify scrolling with helpers."),
        ))?;
        store.add_message(&Message::new(
            chat.id,
            Role::Assistant,
            "",
            &format!("Working on step {i}.\n- Detail A\n- Detail B"),
        ))?;
    }
    let mut t1 = Task {
        id: Uuid::new_v4(),
        session_id: chat.id,
        provider: Provider::Codex,
        model: Some("gpt-6.3-astra".into()),
        prompt: "Run the full test suite and report any failures.".into(),
        workdir: project.path.clone(),
        worktree: Some("helper-1".into()),
        status: RunStatus::Running,
        result: String::new(),
        log: (0..25)
            .map(|i| {
                format!("Text: Checking item {i} in the workspace.\nTool: Read src/file_{i}.rs\n")
            })
            .collect(),
        created_at: 1,
        updated_at: 1,
    };
    let mut t2 = Task {
        id: Uuid::new_v4(),
        session_id: chat.id,
        provider: Provider::Claude,
        model: None,
        prompt: "Audit layout spacing".into(),
        workdir: project.path.clone(),
        worktree: None,
        status: RunStatus::Running,
        result: String::new(),
        log: "Text: Auditing layout.\n".into(),
        created_at: 2,
        updated_at: 2,
    };
    let t_done = Task {
        id: Uuid::new_v4(),
        session_id: chat.id,
        provider: Provider::Antigravity,
        model: None,
        prompt: "Already finished helper".into(),
        workdir: project.path.clone(),
        worktree: None,
        status: RunStatus::Done,
        result: "Done.".into(),
        log: "Text: Finished.\n".into(),
        created_at: 3,
        updated_at: 3,
    };
    store.upsert_task(&t1)?;
    store.upsert_task(&t2)?;
    store.upsert_task(&t_done)?;

    let w = MainWindow::new()?;
    w.show()?;
    w.window().set_size(PhysicalSize::new(1160, 720));
    let mut app = App::new(w.clone_strong(), store, Default::default());
    app.select_chat(chat.id);
    pump(&w)?;

    // 1. Scroll chat to bottom, then scroll up 20px.
    w.invoke_scroll_to_bottom();
    pump(&w)?;
    assert_chat_at_bottom(&w, "chat at bottom");
    assert!(w.get_chat_following());

    let chat_pos = slint::LogicalPosition::new(700.0, 350.0);
    let bottom_before = w.invoke_chat_scroll_bottom();
    w.window().dispatch_event(WindowEvent::PointerScrolled {
        position: chat_pos,
        delta_x: 0.0,
        delta_y: 20.0,
    });
    pump(&w)?;
    let scrolled_pos = w.invoke_chat_scroll_pos();
    assert!(
        !w.get_chat_following(),
        "a 20px upward scroll must turn chat follow off immediately"
    );
    assert!(
        scrolled_pos > bottom_before + 5.0 && scrolled_pos < bottom_before + 48.0,
        "expected small scroll within 48px of bottom: pos={scrolled_pos}, bottom={bottom_before}"
    );

    // Repeated helper polling + streaming must keep scroll position put.
    for i in 0..4 {
        t1.log
            .push_str(&format!("Text: Live update {i} while user scrolled up.\n"));
        t1.updated_at += 1;
        app.store.upsert_task(&t1)?;
        app.transcript(chat.id)
            .apply(&sc_core::AgentEvent::TextDelta {
                text: format!("Stream chunk {i}\n"),
            });
        app.show_chat();
        app.poll_helpers();
        pump(&w)?;
        let pos_now = w.invoke_chat_scroll_pos();
        assert!(
            (pos_now - scrolled_pos).abs() <= 2.0,
            "chat jumped during round {i}: expected={scrolled_pos}, got={pos_now}"
        );
    }

    // Moving t2 from In progress to Done updates the sidebar without jumping chat scroll.
    t2.status = RunStatus::Done;
    t2.result = "Spacing looks good.".into();
    t2.updated_at += 1;
    app.store.upsert_task(&t2)?;
    app.poll_helpers();
    pump(&w)?;
    assert!(
        (w.invoke_chat_scroll_pos() - scrolled_pos).abs() <= 2.0,
        "moving task to Done jumped chat scroll"
    );

    // 3. Scrolling down back to bottom re-enables follow.
    w.window().dispatch_event(WindowEvent::PointerScrolled {
        position: chat_pos,
        delta_x: 0.0,
        delta_y: -400.0,
    });
    pump(&w)?;
    assert!(
        w.get_chat_following(),
        "scrolling down to bottom must re-enable follow"
    );
    assert_chat_at_bottom(&w, "after scrolling back to bottom");
    app.transcript(chat.id)
        .apply(&sc_core::AgentEvent::TextDelta {
            text: "Following again at bottom.\nLine 2\nLine 3\n".into(),
        });
    app.show_chat();
    pump(&w)?;
    assert_chat_at_bottom(&w, "follows new stream at bottom");

    // 4. A helper opens in the normal chat view, and the back control returns.
    app.select_task(t1.id);
    pump(&w)?;
    assert_eq!(w.get_helper_parent(), "Helper scrolling");
    assert!(w.get_messages().row_count() > 0);
    app.back_to_parent();
    pump(&w)?;
    assert_eq!(w.get_helper_parent(), "");

    w.hide()?;
    Ok(())
}

#[cfg(all(test, unix))]
#[test]
fn desktop_tables_render_scroll_and_stream() -> Result<()> {
    if std::env::var_os("SC_DESKTOP_TABLES_TEST").is_none() {
        let dir = tempfile::tempdir()?;
        let status = std::process::Command::new(std::env::current_exe()?)
            .args([
                "--exact",
                "screenshot::desktop_tables_render_scroll_and_stream",
            ])
            .env("SC_DESKTOP_TABLES_TEST", "1")
            .env("SIMPLECODING_CONFIG", dir.path().join("config.toml"))
            .env("SIMPLECODING_DATA_DIR", dir.path())
            .current_dir(dir.path())
            .status()?;
        assert!(status.success());
        return Ok(());
    }
    use slint::platform::WindowEvent;

    let pump = |w: &MainWindow| -> Result<()> {
        for _ in 0..4 {
            slint::platform::update_timers_and_animations();
            let _ = w.window().take_snapshot()?;
        }
        Ok(())
    };

    slint::platform::set_platform(Box::new(Headless))?;
    let store = Store::in_memory()?;
    let project = Project::new("/demo/Tables", Target::Local);
    store.upsert_project(&project)?;
    let chat = Session::new(&project, Provider::Claude);
    store.upsert_session(&chat)?;
    for i in 0..10 {
        store.add_message(&Message::new(
            chat.id,
            Role::User,
            "",
            &format!("Earlier prompt {i}"),
        ))?;
        store.add_message(&Message::new(
            chat.id,
            Role::Assistant,
            "",
            &format!("Earlier answer {i} with enough text to push the chat past one viewport."),
        ))?;
    }
    let mut wide = String::from(
        "| ID | Region | Status | Owner | Latency | Build | Notes |\n|:---|:-------|:------:|:------|--------:|:-----:|:------|\n",
    );
    for i in 1..=12 {
        wide.push_str(&format!(
            "| {i} | Region {i} | **OK** | Åsa | `{i}0 ms` | #{i}00 | Row note {i} |\n"
        ));
    }
    store.add_message(&Message::new(chat.id, Role::Assistant, "", &wide))?;

    let w = MainWindow::new()?;
    w.show()?;
    w.window().set_size(PhysicalSize::new(1024, 720));
    let mut app = App::new(w.clone_strong(), store, Default::default());
    app.select_chat(chat.id);
    w.invoke_scroll_to_bottom();
    pump(&w)?;

    // Vertical wheel directly over the wide 7-column table must scroll the chat.
    let before = w.invoke_chat_scroll_pos();
    let table_pos = slint::LogicalPosition::new(640.0, 420.0);
    w.window().dispatch_event(WindowEvent::PointerScrolled {
        position: table_pos,
        delta_x: 0.0,
        delta_y: 120.0,
    });
    pump(&w)?;
    let after = w.invoke_chat_scroll_pos();
    assert!(
        after > before + 20.0,
        "wheel over wide table must scroll desktop chat: before={before}, after={after}"
    );
    assert!(!w.get_chat_following());

    // Stream a new table while scrolled up -> scroll position stays put and table model updates in place.
    let chunks = [
        "| Kol A | Kol B | Kol C |\n|:------|:-----:|------:|\n",
        "| **År** | `2026` | 10 |\n",
        "| **Öre** | `2027` | 20 |\n",
        "| **Äng** | `2028` | 30 |\n",
    ];
    let mut first_table_rc = None;
    for chunk in chunks {
        app.transcript(chat.id)
            .apply(&sc_core::AgentEvent::TextDelta { text: chunk.into() });
        app.show_chat();
        pump(&w)?;
        let pos_now = w.invoke_chat_scroll_pos();
        assert!(
            (pos_now - after).abs() <= 2.0,
            "streaming table moved desktop scroll position: expected={after}, got={pos_now}"
        );
        let msgs = w.get_messages();
        let last = msgs.row_data(msgs.row_count() - 1).unwrap();
        let tbl = last.blocks.row_data(0).unwrap().table_rows;
        if let Some(prev) = &first_table_rc {
            assert_eq!(
                prev, &tbl,
                "table_rows model must update in place while streaming"
            );
        } else {
            first_table_rc = Some(tbl);
        }
    }

    w.hide()?;
    Ok(())
}

#[cfg(all(test, unix))]
#[test]
fn desktop_notifications_for_local_and_vm_chats() -> Result<()> {
    use crate::desktop::SENT;
    use crate::remote::{connect_for_test, handle_for_test};
    use sc_adapters::process::RunOutput;
    use sc_core::protocol::ServerMsg;
    use sc_core::{AgentEvent, ApprovalRequest};

    if std::env::var_os("SC_NOTIFICATION_TEST").is_none() {
        let dir = tempfile::tempdir()?;
        let status = std::process::Command::new(std::env::current_exe()?)
            .args([
                "--exact",
                "screenshot::desktop_notifications_for_local_and_vm_chats",
            ])
            .env("SC_NOTIFICATION_TEST", "1")
            .env("SIMPLECODING_CONFIG", dir.path().join("config.toml"))
            .env("SIMPLECODING_DATA_DIR", dir.path())
            .current_dir(dir.path())
            .status()?;
        assert!(status.success());
        return Ok(());
    }
    slint::platform::set_platform(Box::new(Headless))?;
    let store = Store::in_memory()?;
    let local = Project::new("/demo/local", Target::Local);
    let vm = Project::new("/demo/vm", Target::Remote { name: "vm".into() });
    store.upsert_project(&local)?;
    store.upsert_project(&vm)?;
    let chat = |project: &Project, title: &str| -> Result<Uuid> {
        let mut s = Session::new(project, Provider::Claude);
        s.title = title.into();
        store.upsert_session(&s)?;
        Ok(s.id)
    };
    let open = chat(&local, "Open")?;
    let other = chat(&local, "Other")?;
    let live = chat(&vm, "Live")?;
    let old = chat(&vm, "Old")?;
    let w = MainWindow::new()?;
    w.show()?;
    let mut app = App::new(w.clone_strong(), store, Default::default());
    app.select_chat(open);

    /// Alla notiser sedan förra anropet, som "titel: text".
    fn sent() -> Vec<String> {
        SENT.with(|s| {
            s.borrow_mut()
                .drain(..)
                .map(|(title, body)| format!("{title}: {body}"))
                .collect()
        })
    }
    let request = |session_id: Uuid, id: &str, tool: &str| ApprovalRequest {
        id: id.into(),
        session_id,
        tool: tool.into(),
        summary: "ls".into(),
        input_json: "{}".into(),
        created_at: 1,
    };
    let approval = |session_id, id, tool| AgentEvent::ApprovalRequested {
        request: request(session_id, id, tool),
    };

    // Lokala chattar.
    app.on_output(other, RunOutput::Event(approval(other, "a", "Bash")));
    assert_eq!(
        sent(),
        ["Other: Claude Code asks for permission · Bash: ls"]
    );
    app.on_output(
        other,
        RunOutput::Event(approval(other, "p", "ExitPlanMode")),
    );
    assert_eq!(sent(), ["Other: Plan ready · review it to continue"]);
    app.on_output(other, RunOutput::Exit(RunStatus::Done));
    assert_eq!(sent(), ["Other: Run complete"]);
    app.on_output(other, RunOutput::Exit(RunStatus::Cancelled));
    app.on_output(open, RunOutput::Exit(RunStatus::Done));
    assert!(sent().is_empty(), "cancelled, or visible to the user");
    w.hide()?;
    app.on_output(open, RunOutput::Exit(RunStatus::Error));
    assert_eq!(sent(), ["Open: Run failed"]);
    w.show()?;
    app.config.disable_run_notifications = true;
    app.on_output(other, RunOutput::Exit(RunStatus::Done));
    assert!(sent().is_empty());
    app.config.disable_run_notifications = false;

    // VM.
    let event = |app: &mut App, id: Uuid, seq: u64, event: AgentEvent| {
        let msg = ServerMsg::Event {
            at: 0,
            session_id: id,
            seq,
            event,
        };
        handle_for_test(app, "vm", msg);
    };
    let user = || AgentEvent::User {
        sender: None,
        text: "go".into(),
        during_work: false,
    };
    let done = |app: &mut App, id: Uuid, seq: u64| {
        let msg = ServerMsg::Done {
            at: 0,
            session_id: id,
            seq,
            status: RunStatus::Done,
        };
        handle_for_test(app, "vm", msg);
    };
    // Daemonen skickar kön efter historiken.
    let queue = |app: &mut App, id: Uuid| {
        let msg = ServerMsg::Queue {
            session_id: id,
            items: Vec::new(),
            received: None,
        };
        handle_for_test(app, "vm", msg);
    };
    let sessions = |app: &mut App, id: Uuid, last_seq: u64, needs_approval: bool| {
        let info = serde_json::from_value(serde_json::json!({
            "session_id": id,
            "workdir": "/demo/vm",
            "provider": "claude",
            "last_seq": last_seq,
            "needs_approval": needs_approval,
        }))
        .unwrap();
        let msg = ServerMsg::Sessions {
            can_create_chat: false,
            sessions: vec![info],
            deleted: Vec::new(),
        };
        handle_for_test(app, "vm", msg);
    };

    let _rx = connect_for_test(&mut app, "vm");
    // En körning som appen inte startat och inte har något handtag för.
    event(&mut app, live, 1, user());
    assert!(!app.has_run(live));
    done(&mut app, live, 2);
    assert_eq!(sent(), ["Live: Run complete"]);
    done(&mut app, live, 2);
    assert!(sent().is_empty(), "the same end twice");

    // En följd chat får ett handtag när turen börjar.
    queue(&mut app, live);
    event(&mut app, live, 3, user());
    assert!(app.has_run(live));
    event(&mut app, live, 4, approval(live, "v", "Bash"));
    assert_eq!(sent(), ["Live: Claude Code asks for permission · Bash: ls"]);
    done(&mut app, live, 5);
    assert_eq!(sent(), ["Live: Run complete"]);

    // Kön tar vid: ingen notis för den första turen.
    event(&mut app, live, 6, user());
    app.queued
        .entry(live)
        .or_default()
        .add("next".into(), sc_core::queue::Source::User);
    done(&mut app, live, 7);
    assert!(sent().is_empty(), "the queued message starts next");
    app.queued.clear();

    // Historik som hämtas efteråt ger ingenting.
    sessions(&mut app, old, 3, false);
    event(&mut app, old, 1, user());
    event(&mut app, old, 2, approval(old, "h", "Bash"));
    done(&mut app, old, 3);
    assert!(sent().is_empty(), "replayed history");

    // Ett godkännande som väntar när historiken hämtas ger exakt en notis.
    sessions(&mut app, old, 5, true);
    event(&mut app, old, 4, user());
    event(&mut app, old, 5, approval(old, "w", "ExitPlanMode"));
    assert!(sent().is_empty());
    queue(&mut app, old);
    queue(&mut app, old);
    assert_eq!(sent(), ["Old: Plan ready · review it to continue"]);

    // Återanslutning medan en körning följs: det som hände under avbrottet är historik.
    event(&mut app, live, 8, user());
    assert!(app.has_run(live));
    let _rx = connect_for_test(&mut app, "vm");
    sessions(&mut app, live, 9, false);
    done(&mut app, live, 9);
    assert!(!app.has_run(live));
    assert!(sent().is_empty(), "finished while disconnected");
    w.hide()?;
    Ok(())
}

#[cfg(test)]
#[test]
fn desktop_modes_plans_and_delete() -> Result<()> {
    if std::env::var_os("SC_MODES_TEST").is_none() {
        let dir = tempfile::tempdir()?;
        let status = std::process::Command::new(std::env::current_exe()?)
            .args(["--exact", "screenshot::desktop_modes_plans_and_delete"])
            .env("SC_MODES_TEST", "1")
            .env("SIMPLECODING_CONFIG", dir.path().join("config.toml"))
            .env("SIMPLECODING_DATA_DIR", dir.path())
            .current_dir(dir.path())
            .status()?;
        assert!(status.success());
        return Ok(());
    }
    slint::platform::set_platform(Box::new(Headless))?;
    let store = Store::in_memory()?;
    let project = Project::new("/demo/long", Target::Local);
    store.upsert_project(&project)?;
    let long = Session::new(&project, Provider::Claude);
    store.upsert_session(&long)?;
    let w = MainWindow::new()?;
    w.show()?;
    w.window().set_size(PhysicalSize::new(1160, 900));
    let mut app = App::new(w.clone_strong(), store, Default::default());
    // Från en lång chat till en kort: den korta ska synas från början.
    for i in 0..30 {
        app.transcript(long.id)
            .add(Role::Assistant, "", &format!("Step {i}"));
    }
    app.select_chat(long.id);
    w.window().take_snapshot()?;
    let dir = std::env::var_os("SC_SHOT_DIR").map(std::path::PathBuf::from);
    mode_and_plan_views(&mut app, &w, &|name| {
        let Some(dir) = &dir else { return Ok(()) };
        let pixels = w.window().take_snapshot()?;
        image::save_buffer(
            dir.join(name),
            pixels.as_bytes(),
            pixels.width(),
            pixels.height(),
            image::ColorType::Rgba8,
        )?;
        Ok(())
    })
}

#[cfg(all(test, unix))]
#[test]
fn desktop_composer_scrolls_inside_its_box() -> Result<()> {
    if std::env::var_os("SC_COMPOSER_TEST").is_none() {
        let dir = tempfile::tempdir()?;
        let status = std::process::Command::new(std::env::current_exe()?)
            .args([
                "--exact",
                "screenshot::desktop_composer_scrolls_inside_its_box",
            ])
            .env("SC_COMPOSER_TEST", "1")
            .env("SIMPLECODING_CONFIG", dir.path().join("config.toml"))
            .env("SIMPLECODING_DATA_DIR", dir.path())
            .current_dir(dir.path())
            .status()?;
        assert!(status.success());
        return Ok(());
    }
    use slint::LogicalPosition;
    use slint::platform::{Key, PointerEventButton, WindowEvent};

    slint::platform::set_platform(Box::new(Headless))?;
    let store = Store::in_memory()?;
    let project = Project::new("/demo/composer", Target::Local);
    store.upsert_project(&project)?;
    let chat = Session::new(&project, Provider::Claude);
    store.upsert_session(&chat)?;
    let w = MainWindow::new()?;
    w.show()?;
    w.window().set_size(PhysicalSize::new(1160, 720));
    let mut app = App::new(w.clone_strong(), store, Default::default());
    app.select_chat(chat.id);
    let sent = Rc::new(std::cell::RefCell::new(Vec::<String>::new()));
    let sent_cb = sent.clone();
    w.on_send(move |t| sent_cb.borrow_mut().push(t.to_string()));

    // Att rita är långsamt i testbygget, så tangenterna kör bara timers.
    let pump = || -> Result<()> {
        for _ in 0..3 {
            slint::platform::update_timers_and_animations();
        }
        Ok(())
    };
    let draw = || -> Result<()> {
        let _ = w.window().take_snapshot()?;
        pump()
    };
    let press = |key: slint::SharedString| -> Result<()> {
        w.window()
            .dispatch_event(WindowEvent::KeyPressed { text: key.clone() });
        w.window()
            .dispatch_event(WindowEvent::KeyReleased { text: key });
        pump()
    };
    let cursor_visible = |step: &str| {
        let top = w.invoke_input_cursor_y() + w.invoke_input_scroll_y();
        let bottom = top + w.invoke_input_line_height();
        let visible = w.invoke_input_visible_height();
        assert!(
            top >= -1.0 && bottom <= visible + 1.0,
            "{step}: cursor at {top}..{bottom} outside 0..{visible}"
        );
    };
    draw()?;
    let one_line = w.invoke_input_height();
    let width = w.invoke_input_width();
    let line = w.invoke_input_line_height();
    assert!((one_line - (line + 20.0)).abs() <= 1.0, "{one_line} {line}");

    // A click in the margin around the text focuses the field.
    let origin = w.invoke_input_origin();
    let margin = LogicalPosition::new(origin.x - 4.0, origin.y - 4.0);
    w.window().dispatch_event(WindowEvent::PointerPressed {
        position: margin,
        button: PointerEventButton::Left,
    });
    w.window().dispatch_event(WindowEvent::PointerReleased {
        position: margin,
        button: PointerEventButton::Left,
    });
    press("a".into())?;
    assert_eq!(w.invoke_input_text().as_str(), "a");
    assert!((w.invoke_input_height() - one_line).abs() <= 0.5);

    // Shift+Enter adds lines until the box stops growing; the cursor follows.
    for i in 0..20 {
        w.window().dispatch_event(WindowEvent::KeyPressed {
            text: Key::Shift.into(),
        });
        press(Key::Return.into())?;
        w.window().dispatch_event(WindowEvent::KeyReleased {
            text: Key::Shift.into(),
        });
        press("b".into())?;
        assert!(w.invoke_input_height() <= 200.5);
        cursor_visible(&format!("new line {i}"));
    }
    assert!(sent.borrow().is_empty(), "Shift+Enter must not send");
    assert!((w.invoke_input_height() - 200.0).abs() <= 0.5);
    assert!(w.invoke_input_content_height() > w.invoke_input_visible_height());
    assert!(w.invoke_input_scroll_y() < -line);

    // Arrows up to the first line, then the wheel, then typing again.
    for i in 0..25 {
        press(Key::UpArrow.into())?;
        cursor_visible(&format!("arrow up {i}"));
    }
    assert!(w.invoke_input_scroll_y().abs() <= 0.5);
    // The box has grown upwards. Low in it, where the text fields could be covered.
    let origin = w.invoke_input_origin();
    let inside = LogicalPosition::new(origin.x + 40.0, origin.y + 150.0);
    w.window()
        .dispatch_event(WindowEvent::PointerMoved { position: inside });
    w.window().dispatch_event(WindowEvent::PointerScrolled {
        position: inside,
        delta_x: 0.0,
        delta_y: -120.0,
    });
    // Hjulet rullar mjukt, så flera bildrutor behövs.
    for _ in 0..12 {
        std::thread::sleep(std::time::Duration::from_millis(50));
        draw()?;
    }
    assert!(w.invoke_input_scroll_y() < -line, "the wheel scrolls");
    press("c".into())?;
    cursor_visible("typing after scrolling away");
    for i in 0..25 {
        press(Key::DownArrow.into())?;
        cursor_visible(&format!("arrow down {i}"));
    }

    // Deleting from the end shrinks the box back to one line.
    for i in 0..45 {
        press(Key::Backspace.into())?;
        cursor_visible(&format!("delete {i}"));
    }
    assert!((w.invoke_input_height() - one_line).abs() <= 0.5);
    assert!(w.invoke_input_scroll_y().abs() <= 0.5);

    // Text set from code: the box holds it and shows the end.
    let forty = (1..=40)
        .map(|i| format!("Line {i} of a long task"))
        .collect::<Vec<_>>()
        .join("\n");
    for text in [forty.clone(), "x".repeat(3000)] {
        w.invoke_set_input_text(text.into());
        draw()?;
        assert_eq!(w.invoke_input_width(), width, "a long word widens the box");
        let height = w.invoke_input_height();
        assert!(
            (height - 200.0).abs() <= 0.5,
            "{height}, content {}",
            w.invoke_input_content_height()
        );
        assert!(w.invoke_input_content_height() > w.invoke_input_visible_height());
        cursor_visible("set from code");
        // The end of the text is the end of the scroll range.
        let end = w.invoke_input_visible_height() - w.invoke_input_content_height();
        assert!((w.invoke_input_scroll_y() - end).abs() <= line);
    }

    // Enter sends, and the box is one line again.
    w.invoke_set_input_text(forty.clone().into());
    pump()?;
    press(Key::Return.into())?;
    assert_eq!(sent.borrow().as_slice(), &[forty]);
    assert_eq!(w.invoke_input_text().as_str(), "");
    assert!((w.invoke_input_height() - one_line).abs() <= 0.5);
    assert!(w.invoke_input_scroll_y().abs() <= 0.5);

    // Ctrl+V offers the clipboard's image to the app; without one the field takes the key.
    let asked = Rc::new(std::cell::Cell::new(0));
    let seen = asked.clone();
    let only_image = Rc::new(std::cell::Cell::new(false));
    let shift = only_image.clone();
    w.on_paste_clipboard(move |image_only| {
        seen.set(seen.get() + 1);
        shift.set(image_only);
        true
    });
    w.window().dispatch_event(WindowEvent::KeyPressed {
        text: Key::Control.into(),
    });
    press("v".into())?;
    w.window().dispatch_event(WindowEvent::KeyReleased {
        text: Key::Control.into(),
    });
    assert_eq!(asked.get(), 1);
    assert!(!only_image.get());
    assert_eq!(w.invoke_input_text().as_str(), "");
    // Ctrl+Shift+V asks for the image whatever else was copied.
    for key in [Key::Control, Key::Shift] {
        w.window()
            .dispatch_event(WindowEvent::KeyPressed { text: key.into() });
    }
    press("V".into())?;
    for key in [Key::Shift, Key::Control] {
        w.window()
            .dispatch_event(WindowEvent::KeyReleased { text: key.into() });
    }
    assert_eq!(asked.get(), 2);
    assert!(only_image.get());

    // Saving settings stores the notification choices.
    app.open_settings();
    assert!(w.get_notify_enabled() && w.get_notify_approval());
    assert!(w.get_notify_plan() && w.get_notify_run());
    w.set_notify_plan(false);
    app.save_settings();
    let saved = sc_core::config::load()?;
    assert!(saved.disable_plan_notifications && !saved.disable_notifications);
    assert!(!saved.disable_approval_notifications && !saved.disable_run_notifications);
    w.hide()?;
    Ok(())
}

/// Beställning → värden tar den → vanlig chat → uppföljning, med en falsk `claude`.
#[cfg(all(test, unix))]
#[test]
fn desktop_hosts_helper_chats() -> Result<()> {
    use std::os::unix::fs::PermissionsExt;
    use std::time::{Duration, Instant};
    if std::env::var_os("SC_HELPER_CHAT_TEST").is_none() {
        let dir = tempfile::tempdir()?;
        let fake = dir.path().join("claude");
        // HOLD väntar på ett meddelande till i samma tur, SOV bara sover.
        std::fs::write(
            &fake,
            r#"#!/bin/sh
IFS= read -r prompt
echo "$PWD $*" | tr '\n' ' ' >> "$SIMPLECODING_DATA_DIR/calls"; echo >> "$SIMPLECODING_DATA_DIR/calls"
echo '{"type":"system","subtype":"init","session_id":"h1"}'
case "$prompt" in
  *HOLD*)
    while IFS= read -r extra; do case "$extra" in *'"uuid"'*) break;; esac; done
    u=${extra##*'"uuid":"'}; u=${u%%'"'*}
    printf '{"type":"user","isReplay":true,"uuid":"%s","message":{"role":"user","content":"x"}}\n' "$u";;
  *SOV*) sleep 30;;
esac
echo '{"type":"assistant","message":{"content":[{"type":"text","text":"answer"}]},"parent_tool_use_id":null}'
echo '{"type":"result","is_error":false,"usage":{}}'
"#,
        )?;
        std::fs::set_permissions(&fake, std::fs::Permissions::from_mode(0o700))?;
        let status = std::process::Command::new(std::env::current_exe()?)
            .args(["--exact", "screenshot::desktop_hosts_helper_chats"])
            .env("SC_HELPER_CHAT_TEST", "1")
            .env("SIMPLECODING_CONFIG", dir.path().join("config.toml"))
            .env("SIMPLECODING_DATA_DIR", dir.path())
            .env("SIMPLECODING_CLAUDE_PATH", fake)
            .current_dir(dir.path())
            .status()?;
        assert!(status.success());
        return Ok(());
    }
    let (tx, posts) = std::sync::mpsc::channel();
    let _ = crate::app::TEST_POSTS.set(tx);
    slint::platform::set_platform(Box::new(Headless))?;
    let data = sc_core::data_dir();
    let db = crate::delegation::db_path();
    let store = Store::open(&db)?;
    let project = Project::new(&data.display().to_string(), Target::Local);
    store.upsert_project(&project)?;
    let chat = Session::new(&project, Provider::Claude);
    store.upsert_session(&chat)?;
    let w = MainWindow::new()?;
    let mut app = App::new(w.clone_strong(), store, Default::default());

    // Ledarens MCP-server beställer och väntar; appen är värd.
    let server = std::sync::Arc::new(sc_mcp::Server::new(sc_mcp::Context {
        db,
        session_id: chat.id,
        workdir: chat.workdir.clone(),
        yolo: false,
        mode: Default::default(),
        trusted: false,
        depth: 0,
        timeout: Duration::from_secs(60),
        provider: Some(Provider::Claude),
        disabled_providers: Vec::new(),
        bridge_addr: None,
        bridge_token: None,
    }));
    let delegate = |task: &str, wait: u64| {
        let (server, task) = (server.clone(), task.to_string());
        std::thread::spawn(move || {
            let reply = server
                .handle(
                    &serde_json::json!({"id": 1, "method": "tools/call", "params": {
                    "name": "delegate_to_claude",
                    "arguments": {"task": task, "readonly": true, "wait_seconds": wait}}}),
                )
                .unwrap();
            reply["result"]["content"][0]["text"].to_string()
        })
    };
    let pump = |app: &mut App, done: &dyn Fn(&mut App) -> bool| {
        let end = Instant::now() + Duration::from_secs(30);
        while !done(app) {
            assert!(Instant::now() < end, "timed out");
            app.host_helpers();
            if let Ok(f) = posts.recv_timeout(Duration::from_millis(20)) {
                f(app);
            }
        }
    };

    let call = delegate("first task", 30);
    pump(&mut app, &|_| call.is_finished());
    let reply = call.join().unwrap();
    assert!(
        reply.contains("status: done") && reply.contains("answer"),
        "{reply}"
    );
    let helper = app.store.tasks(chat.id)?[0].id;
    pump(&mut app, &|app| !app.has_run(helper));
    let rows = |app: &App| -> Vec<(Role, String)> {
        app.store
            .messages(helper)
            .unwrap()
            .into_iter()
            // Förbrukningen står som en egen rad, som i alla chattar.
            .filter(|m| m.role != Role::Info)
            .map(|m| (m.role, m.body))
            .collect()
    };
    assert_eq!(
        rows(&app),
        [
            (Role::User, "first task".into()),
            (Role::Assistant, "answer".into())
        ]
    );
    // Ingen egen rad i listorna, sökningen leder till ledaren och inget synkas.
    assert!(app.sessions().iter().all(|s| s.id != helper));
    assert!(app.store.sessions()?.iter().all(|s| s.id != helper));
    assert_eq!(app.store.search("first task")?, [chat.id]);
    assert!(
        app.store
            .pending_changes()?
            .iter()
            .all(|c| !(c.table == "sessions" && c.id == helper.to_string())
                && c.data["session_id"] != helper.to_string())
    );
    crate::desktop::SENT.with(|sent| assert!(sent.borrow().is_empty()));

    // Öppnad som en vanlig chat; en uppföljning återupptar konversationen.
    app.select_task(helper);
    assert_eq!(w.get_helper_parent(), "New chat");
    app.send("and then?");
    assert_eq!(app.store.task(helper)?.unwrap().status, RunStatus::Running);
    pump(&mut app, &|app| !app.has_run(helper));
    assert_eq!(app.store.task(helper)?.unwrap().status, RunStatus::Done);
    assert_eq!(rows(&app).len(), 4);
    let calls = std::fs::read_to_string(data.join("calls"))?;
    assert!(
        calls.lines().nth(1).unwrap().contains("--resume=h1"),
        "{calls}"
    );

    // Ett meddelande till en körande hjälpagent läggs in i turen.
    let call = delegate("HOLD", 30);
    pump(&mut app, &|app| {
        app.store.tasks(chat.id).unwrap().len() == 2
            && app.has_run(app.store.tasks(chat.id).unwrap()[1].id)
    });
    let held = app.store.tasks(chat.id)?[1].id;
    app.select_task(held);
    app.send("more");
    pump(&mut app, &|app| call.is_finished() && !app.has_run(held));
    call.join().unwrap();
    assert!(
        app.store
            .messages(held)?
            .iter()
            .any(|m| m.role == Role::User && m.body == "more")
    );

    // En ledare som blir klar (Done) låter sina hjälpagenter fortsätta.
    // Bara ett stopp (Cancelled) stoppar ledarens egna hjälpagenter, men inte användarens tur.
    app.select_task(helper);
    app.send("SOV");
    let call = delegate("SOV", 0);
    pump(&mut app, &|app| {
        app.store.tasks(chat.id).unwrap().len() == 3
            && app.has_run(app.store.tasks(chat.id).unwrap()[2].id)
    });
    call.join().unwrap();
    let third = app.store.tasks(chat.id)?[2].id;
    app.on_output(
        chat.id,
        sc_adapters::process::RunOutput::Exit(RunStatus::Done),
    );
    assert!(app.has_run(third));
    assert_eq!(app.store.task(third)?.unwrap().status, RunStatus::Running);
    app.on_output(
        chat.id,
        sc_adapters::process::RunOutput::Exit(RunStatus::Cancelled),
    );
    pump(&mut app, &|app| !app.has_run(third));
    let cancelled = app.store.task(third)?.unwrap();
    assert_eq!(
        (cancelled.status, cancelled.result.as_str()),
        (RunStatus::Cancelled, "Agent exited")
    );
    assert!(app.has_run(helper));
    assert_eq!(app.store.task(helper)?.unwrap().status, RunStatus::Running);

    // Borttagning av ledaren tar hjälpagenterna med sig.
    app.delete_chat(chat.id);
    assert!(!app.has_run(helper));
    for id in [helper, held, third] {
        assert!(app.store.session(id)?.is_none());
    }
    Ok(())
}

/// En hjälpagent från före den här versionen: bara uppgiftsraden finns.
#[cfg(all(test, unix))]
#[test]
fn desktop_opens_helpers_without_a_transcript() -> Result<()> {
    if std::env::var_os("SC_OLD_HELPER_TEST").is_none() {
        let dir = tempfile::tempdir()?;
        let status = std::process::Command::new(std::env::current_exe()?)
            .args([
                "--exact",
                "screenshot::desktop_opens_helpers_without_a_transcript",
            ])
            .env("SC_OLD_HELPER_TEST", "1")
            .env("SIMPLECODING_CONFIG", dir.path().join("config.toml"))
            .env("SIMPLECODING_DATA_DIR", dir.path())
            .current_dir(dir.path())
            .status()?;
        assert!(status.success());
        return Ok(());
    }
    slint::platform::set_platform(Box::new(Headless))?;
    let store = Store::in_memory()?;
    let (chat, _) = seed(&store)?;
    let w = MainWindow::new()?;
    let mut app = App::new(w.clone_strong(), store, Default::default());
    let task = app_store_task(&app, chat);
    app.select_task(task);
    assert!(!w.get_helper_parent().is_empty());
    let messages = app.store.messages(task)?;
    assert_eq!(messages[0].role, Role::User);
    assert!(messages.iter().any(|m| m.role == Role::Tool));
    assert_eq!(messages.last().unwrap().body, "Both tests passed.");
    // Att öppna igen dubblerar ingenting.
    app.back_to_parent();
    app.select_task(task);
    assert_eq!(app.store.messages(task)?.len(), messages.len());
    Ok(())
}

/// Drags across the lines of a message, then presses Ctrl+C.
#[cfg(test)]
/// A window wired to an installed app, with what is copied and opened kept.
#[cfg(test)]
struct Chat {
    w: MainWindow,
    copied: Rc<std::cell::RefCell<String>>,
    opened: Rc<std::cell::RefCell<String>>,
}

#[cfg(test)]
impl Chat {
    fn open(store: Store, chat: Uuid, height: u32) -> Result<Chat> {
        let w = MainWindow::new()?;
        w.show()?;
        w.window().set_size(PhysicalSize::new(1160, height));
        let app = App::new(w.clone_strong(), store, Default::default());
        crate::app::chat_select::wire(&w);
        let copied = Rc::new(std::cell::RefCell::new(String::new()));
        let seen = copied.clone();
        w.global::<crate::ChatClipboard>()
            .on_copy(move |text| *seen.borrow_mut() = text.into());
        let opened = Rc::new(std::cell::RefCell::new(String::new()));
        let seen = opened.clone();
        w.global::<crate::ChatLinks>()
            .on_open(move |url| *seen.borrow_mut() = url.into());
        w.on_toggle_run(|start| {
            crate::app::with_app(|a| a.toggle_run(start as usize));
        });
        w.on_toggle_item(|index| {
            crate::app::with_app(|a| a.toggle_item(index as usize));
        });
        crate::app::install(app);
        let out = Chat { w, copied, opened };
        out.app(|a| a.select_chat(chat));
        out.pump()?;
        Ok(out)
    }

    fn app<R>(&self, f: impl FnOnce(&mut App) -> R) -> R {
        crate::app::with_app(f).expect("the app is installed")
    }

    fn pump(&self) -> Result<()> {
        for _ in 0..4 {
            slint::platform::update_timers_and_animations();
            let _ = self.w.window().take_snapshot()?;
        }
        Ok(())
    }

    fn texts(&self) -> Vec<crate::app::chat_select::Shown> {
        crate::app::chat_select::shown_texts(&self.w)
    }

    /// The text element that contains `part`.
    fn text(&self, part: &str) -> crate::app::chat_select::Shown {
        self.texts()
            .into_iter()
            .find(|t| t.text.contains(part))
            .unwrap_or_else(|| panic!("no text with {part:?}"))
    }

    /// The first and the last point of the text with `part`.
    fn start(&self, part: &str) -> (f32, f32) {
        let t = self.text(part);
        (t.left + 1.0, t.top + 3.0)
    }

    fn end(&self, part: &str) -> (f32, f32) {
        let t = self.text(part);
        (t.left + t.width - 1.0, t.top + t.height - 3.0)
    }

    fn event(&self, event: slint::platform::WindowEvent) {
        self.w.window().dispatch_event(event);
    }

    fn move_to(&self, (x, y): (f32, f32)) {
        let position = slint::LogicalPosition::new(x, y);
        self.event(slint::platform::WindowEvent::PointerMoved { position });
    }

    fn press(&self, (x, y): (f32, f32)) {
        self.move_to((x, y));
        self.event(slint::platform::WindowEvent::PointerPressed {
            position: slint::LogicalPosition::new(x, y),
            button: slint::platform::PointerEventButton::Left,
        });
    }

    fn release(&self, (x, y): (f32, f32)) {
        self.event(slint::platform::WindowEvent::PointerReleased {
            position: slint::LogicalPosition::new(x, y),
            button: slint::platform::PointerEventButton::Left,
        });
    }

    fn click(&self, at: (f32, f32)) -> Result<()> {
        // Far enough apart in time not to count as a double click.
        std::thread::sleep(std::time::Duration::from_millis(520));
        self.press(at);
        self.release(at);
        self.pump()
    }

    fn drag(&self, from: (f32, f32), to: (f32, f32)) -> Result<()> {
        std::thread::sleep(std::time::Duration::from_millis(520));
        self.press(from);
        self.move_to(((from.0 + to.0) / 2.0, (from.1 + to.1) / 2.0));
        self.move_to(to);
        self.release(to);
        self.pump()
    }

    /// Ctrl and a letter; what reaches the clipboard through the chat is returned.
    fn ctrl(&self, letter: &str) -> String {
        use slint::platform::{Key, WindowEvent};
        self.copied.borrow_mut().clear();
        let control: slint::SharedString = Key::Control.into();
        let letter: slint::SharedString = letter.into();
        self.event(WindowEvent::KeyPressed {
            text: control.clone(),
        });
        self.event(WindowEvent::KeyPressed {
            text: letter.clone(),
        });
        self.event(WindowEvent::KeyReleased { text: letter });
        self.event(WindowEvent::KeyReleased { text: control });
        self.copied.borrow().clone()
    }
}

/// Runs the named test in its own process, which gets its own Slint platform.
/// Returns whether this is that process.
#[cfg(test)]
fn in_own_process(name: &str) -> Result<bool> {
    if std::env::var_os("SC_OWN_PROCESS").is_some() {
        slint::platform::set_platform(Box::new(Headless))?;
        return Ok(true);
    }
    let dir = tempfile::tempdir()?;
    let status = std::process::Command::new(std::env::current_exe()?)
        .args(["--exact", &format!("screenshot::{name}"), "--nocapture"])
        .env("SC_OWN_PROCESS", "1")
        .env("SIMPLECODING_CONFIG", dir.path().join("config.toml"))
        .env("SIMPLECODING_DATA_DIR", dir.path())
        .current_dir(dir.path())
        .status()?;
    assert!(status.success());
    Ok(false)
}

#[cfg(test)]
const REPLY: &str = "Here is the **result**.\nOn two lines.\n\n- first point\n- second point\n\n| Name | Size |\n|---|--:|\n| alpha | 1 |\n| beta | 22 |\n\n```rs\nfn main() {\n    run();\n}\n```\n\nDone.";

#[cfg(test)]
const WHOLE: &str = "Compare the two\n\nHere is the result.\nOn two lines.\n\n• first point\n• second point\n\n| Name | Size |\n| --- | ---: |\n| alpha | 1 |\n| beta | 22 |\n\nfn main() {\n    run();\n}\n\nDone.\n\nSee the docs now.";

#[test]
fn chat_selection_spans_blocks_and_messages() -> Result<()> {
    if !in_own_process("chat_selection_spans_blocks_and_messages")? {
        return Ok(());
    }
    let store = Store::in_memory()?;
    let project = Project::new("/demo/copy", Target::Local);
    store.upsert_project(&project)?;
    let chat = Session::new(&project, Provider::Claude);
    store.upsert_session(&chat)?;
    let add = |role, title: &str, body: &str, detail: &str| -> Result<()> {
        let mut m = Message::new(chat.id, role, title, body);
        m.detail = detail.into();
        store.add_message(&m)?;
        Ok(())
    };
    add(Role::User, "", "Compare the two", "")?;
    add(Role::Assistant, "", REPLY, "")?;
    add(
        Role::Tool,
        "Bash",
        "```sh\ncargo test\n```",
        "ok one\nok two",
    )?;
    add(
        Role::Assistant,
        "",
        "See [the docs](https://example.com/docs) now.",
        "",
    )?;
    let c = Chat::open(store, chat.id, 1100)?;

    // Down through paragraphs, a list, a table, code and two messages.
    let from = c.start("Compare the two");
    let to = c.end("See the docs");
    c.drag(from, to)?;
    assert_eq!(c.ctrl("c"), WHOLE);
    assert!(c.texts().iter().all(|t| t.selected));
    // And up again.
    c.drag(to, from)?;
    assert_eq!(c.ctrl("c"), WHOLE);

    // A click without a drag clears.
    c.click(from)?;
    assert_eq!(c.ctrl("c"), "");
    assert!(c.texts().iter().all(|t| !t.selected));

    // Part of a paragraph, by character, and a part of one table cell.
    let t = c.text("Compare the two");
    c.drag(from, (t.left + 60.0, from.1))?;
    let part = c.ctrl("c");
    assert!(
        part.len() > 2 && "Compare the two".starts_with(&part) && part.len() < 15,
        "{part:?}"
    );
    let cell = c.text("alpha");
    c.drag(
        (cell.left + 1.0, cell.top + 3.0),
        (cell.left + cell.width - 1.0, cell.top + 3.0),
    )?;
    assert_eq!(c.ctrl("c"), "alpha");
    // Into another row: whole rows, with the header above them.
    c.drag(c.start("alpha"), c.end("22"))?;
    assert_eq!(
        c.ctrl("c"),
        "| Name | Size |\n| --- | ---: |\n| alpha | 1 |\n| beta | 22 |"
    );

    // Double click takes a word, triple click the line.
    std::thread::sleep(std::time::Duration::from_millis(520));
    let t = c.text("first point");
    let line = (t.left + 10.0, t.top + 3.0);
    // No rendering in between: a slow one would end the run of clicks.
    let press_and_release = || {
        c.press(line);
        c.release(line);
    };
    press_and_release();
    press_and_release();
    assert_eq!(c.ctrl("c"), "Here");
    press_and_release();
    assert_eq!(c.ctrl("c"), "Here is the result.");
    c.pump()?;

    // Ctrl+A takes the whole chat while the focus is there.
    c.click(from)?;
    assert_eq!(c.ctrl("a"), "");
    assert_eq!(c.ctrl("c"), WHOLE);
    assert!(c.texts().iter().all(|t| t.selected));

    // Text that streams in keeps the selection and does not join it.
    let id = chat.id;
    c.app(|a| {
        a.transcript(id).apply(&sc_core::AgentEvent::TextDelta {
            text: "Streaming.".into(),
        });
        a.show_chat();
    });
    c.pump()?;
    assert_eq!(c.ctrl("c"), WHOLE);
    assert!(c.text("Compare the two").selected);
    assert!(!c.text("Streaming.").selected);
    c.app(|a| {
        a.transcript(id).apply(&sc_core::AgentEvent::TextDelta {
            text: " More of it.".into(),
        });
        a.show_chat();
    });
    c.pump()?;
    assert_eq!(c.ctrl("c"), WHOLE);

    // A link opens on a click, not when dragged over.
    let t = c.text("See the docs");
    let link = (t.left + 45.0, t.top + 6.0);
    c.drag(link, (link.0 + 20.0, link.1))?;
    assert_eq!(*c.opened.borrow(), "");
    c.click(link)?;
    assert_eq!(*c.opened.borrow(), "https://example.com/docs");

    // A press that is taken away is no click on the link under it.
    c.opened.borrow_mut().clear();
    std::thread::sleep(std::time::Duration::from_millis(520));
    c.press(link);
    c.event(slint::platform::WindowEvent::PointerExited);
    c.pump()?;
    assert_eq!(*c.opened.borrow(), "");

    // The copy icon in a message's header still works.
    let t = c.text("Compare the two");
    c.copied.borrow_mut().clear();
    c.click((t.left + t.width - 7.0, t.top - 11.0))?;
    assert_eq!(*c.copied.borrow(), "Compare the two");

    // A folded tool row adds nothing; unfolded, its output is selected too.
    let top = c.end("Done.").1;
    let expanded = |c: &Chat| c.w.get_messages().iter().any(|m| m.expanded);
    let mut y = top;
    while !expanded(&c) {
        y += 6.0;
        assert!(y < top + 160.0, "the tool row did not unfold");
        c.click((t.left + 60.0, y))?;
    }
    let step = c.w.get_messages().iter().find(|m| m.expanded).unwrap();
    let step = step.steps.row_data(0).unwrap();
    c.app(|a| a.toggle_item(step.item_index as usize));
    c.pump()?;
    c.click(from)?;
    c.ctrl("a");
    let all = c.ctrl("c");
    assert!(
        all.contains("Done.\n\ncargo test\n\nok one\nok two\n\nSee the docs now."),
        "{all:?}"
    );

    // Typing while the chat has the focus goes on in the message field.
    let key = |key: slint::SharedString| {
        c.event(slint::platform::WindowEvent::KeyPressed { text: key.clone() });
        c.event(slint::platform::WindowEvent::KeyReleased { text: key });
    };
    let asked = Rc::new(std::cell::RefCell::new(Vec::new()));
    let seen = asked.clone();
    c.w.on_paste_clipboard(move |image_only| {
        seen.borrow_mut().push(image_only);
        true
    });
    c.click(from)?;
    // Keys that write nothing leave the focus in the chat.
    use slint::platform::Key;
    for other in [Key::DownArrow, Key::PageUp, Key::Escape] {
        key(other.into());
    }
    c.ctrl("a");
    assert!(c.ctrl("c").starts_with("Compare the two"));
    key("h".into());
    key("i".into());
    assert_eq!(c.w.invoke_input_text().as_str(), "hi");
    c.click(from)?;
    c.ctrl("v");
    assert_eq!(*asked.borrow(), [false]);
    // The field has the focus now, so Ctrl+A is its own.
    c.ctrl("a");
    assert_eq!(c.ctrl("c"), "");
    // Behind an open panel nothing is typed.
    c.click(from)?;
    c.w.set_settings_open(true);
    key("x".into());
    c.w.set_settings_open(false);
    assert_eq!(c.w.invoke_input_text().as_str(), "hi");

    // In the message field Ctrl+A and Ctrl+C are the field's own.
    c.w.invoke_set_input_text("typed".into());
    c.w.invoke_focus_input();
    c.pump()?;
    COPIED.with(|c| c.borrow_mut().clear());
    c.ctrl("a");
    assert_eq!(c.ctrl("c"), "");
    assert_eq!(COPIED.with(|c| c.borrow().clone()), "typed");

    // A removed message takes a selection that ends in it.
    c.drag(c.start("Compare the two"), c.end("Done."))?;
    c.app(|a| {
        a.transcript(id).items.remove(0);
        a.show_chat();
    });
    c.pump()?;
    assert_eq!(c.ctrl("c"), "");
    assert!(c.texts().iter().all(|t| !t.selected));
    Ok(())
}

#[test]
fn chat_selection_in_long_chats() -> Result<()> {
    if !in_own_process("chat_selection_in_long_chats")? {
        return Ok(());
    }
    let store = Store::in_memory()?;
    let project = Project::new("/demo/long", Target::Local);
    store.upsert_project(&project)?;
    let chat = Session::new(&project, Provider::Claude);
    store.upsert_session(&chat)?;
    for i in 0..300 {
        store.add_message(&Message::new(
            chat.id,
            Role::User,
            "",
            &format!("Question {i}."),
        ))?;
        store.add_message(&Message::new(
            chat.id,
            Role::Assistant,
            "",
            &format!("Reply {i}.\n\n- one\n- two"),
        ))?;
    }
    let other = Session::new(&project, Provider::Claude);
    store.upsert_session(&other)?;
    store.add_message(&Message::new(other.id, Role::Assistant, "", "Elsewhere."))?;
    let c = Chat::open(store, chat.id, 720)?;
    let hidden = c.w.get_hidden_messages();
    assert!(hidden > 0, "some messages are not shown");

    // Ctrl+A covers the messages that are not shown.
    let (top, bottom) = (c.w.invoke_chat_view_top(), c.w.invoke_chat_view_bottom());
    c.click((300.0, bottom - 3.0))?;
    c.ctrl("a");
    let all = c.ctrl("c");
    assert!(
        all.starts_with("Question 0.\n\nReply 0.\n\n• one\n• two"),
        "{:?}",
        &all[..60]
    );
    assert!(all.ends_with("Reply 299.\n\n• one\n• two"));
    assert_eq!(all.matches("Question ").count(), 300);

    // Dragging to the top edge scrolls up and keeps selecting.
    let start = c.end("Reply 299.");
    let at_bottom = c.w.invoke_chat_scroll_pos();
    std::thread::sleep(std::time::Duration::from_millis(520));
    c.press(start);
    let edge = (start.0, top - 20.0);
    c.move_to(edge);
    for _ in 0..60 {
        std::thread::sleep(std::time::Duration::from_millis(17));
        c.pump()?;
    }
    let scrolled = c.w.invoke_chat_scroll_pos() - at_bottom;
    assert!(scrolled > 200.0, "scrolled {scrolled}");
    // A reply that streams in during the drag does not pull the chat down.
    let id = chat.id;
    let before = c.w.invoke_chat_scroll_pos();
    c.app(|a| {
        a.transcript(id).apply(&sc_core::AgentEvent::TextDelta {
            text: "Streamed during the drag.\n\nMore.".into(),
        });
        a.show_chat();
    });
    c.pump()?;
    assert!(c.w.invoke_chat_scroll_pos() >= before, "pulled down");
    c.release(edge);
    c.pump()?;
    let copied = c.ctrl("c");
    assert!(copied.ends_with("Reply 299.\n\n• one\n• two"), "{copied:?}");
    assert!(copied.matches("Question ").count() > 3, "{copied:?}");

    // Down again, from the text now at the top.
    let visible = c
        .texts()
        .into_iter()
        .find(|t| t.top > top + 40.0 && t.text.starts_with("Question"))
        .unwrap();
    std::thread::sleep(std::time::Duration::from_millis(520));
    c.press((visible.left + 1.0, visible.top + 3.0));
    c.move_to((visible.left + 90.0, bottom + 20.0));
    for _ in 0..20 {
        std::thread::sleep(std::time::Duration::from_millis(17));
        c.pump()?;
    }
    assert!(c.w.invoke_chat_scroll_pos() < before, "scrolls down too");
    c.release((visible.left + 90.0, bottom + 20.0));
    c.pump()?;
    assert!(c.ctrl("c").starts_with(&visible.text));

    // Moving the pointer changes highlights only, and is quick in a long chat.
    let visible = c
        .texts()
        .into_iter()
        .find(|t| t.top > top + 40.0 && t.text.starts_with("Question"))
        .unwrap();
    let changes = Rc::new(std::cell::Cell::new(0));
    let tracker = Box::pin(
        slint::private_unstable_api::re_exports::ModelChangeListenerContainer::<CountChanges>::new(
            CountChanges(changes.clone()),
        ),
    );
    c.w.get_messages()
        .model_tracker()
        .attach_peer(tracker.as_ref().model_peer());
    std::thread::sleep(std::time::Duration::from_millis(520));
    c.press((visible.left + 1.0, visible.top + 3.0));
    let started = std::time::Instant::now();
    for i in 0..200 {
        c.move_to((
            visible.left + 20.0 + (i % 40) as f32,
            top + 40.0 + (i * 2) as f32,
        ));
    }
    let per_move = started.elapsed() / 200;
    c.release((visible.left + 20.0, top + 440.0));
    println!("{per_move:?} per pointer move");
    assert!(
        per_move < std::time::Duration::from_millis(20),
        "{per_move:?}"
    );
    assert_eq!(changes.get(), 0, "a drag changed the chat's rows");

    // The wheel scrolls over a text as before.
    let before = c.w.invoke_chat_scroll_pos();
    let text = c
        .texts()
        .into_iter()
        .find(|t| t.top > top + 40.0 && t.text.starts_with("Question"))
        .unwrap();
    c.event(slint::platform::WindowEvent::PointerScrolled {
        position: slint::LogicalPosition::new(text.left + 20.0, text.top + 5.0),
        delta_x: 0.0,
        delta_y: 80.0,
    });
    c.pump()?;
    assert!(
        c.w.invoke_chat_scroll_pos() > before,
        "the wheel did not scroll"
    );

    // Another chat starts with nothing selected.
    c.app(|a| a.select_chat(other.id));
    c.pump()?;
    assert!(!c.text("Elsewhere.").selected);
    assert_eq!(c.ctrl("c"), "");

    // Also when it is chosen in the middle of a drag, which then ends.
    c.app(|a| a.select_chat(id));
    c.pump()?;
    let start = c.end("Reply 299.");
    std::thread::sleep(std::time::Duration::from_millis(520));
    c.press(start);
    c.move_to((start.0, top - 20.0));
    let dragging = || c.w.global::<crate::ChatSelect>().get_dragging();
    assert!(dragging());
    c.app(|a| a.select_chat(other.id));
    assert!(!dragging());
    c.release((start.0, top - 20.0));
    Ok(())
}

#[cfg(test)]
struct CountChanges(Rc<std::cell::Cell<usize>>);

#[cfg(test)]
impl slint::private_unstable_api::re_exports::ModelChangeListener for CountChanges {
    fn row_changed(self: std::pin::Pin<&Self>, _: usize) {
        self.0.set(self.0.get() + 1);
    }
    fn row_added(self: std::pin::Pin<&Self>, _: usize, _: usize) {
        self.0.set(self.0.get() + 1);
    }
    fn row_removed(self: std::pin::Pin<&Self>, _: usize, _: usize) {
        self.0.set(self.0.get() + 1);
    }
    fn reset(self: std::pin::Pin<&Self>) {
        self.0.set(self.0.get() + 1);
    }
}

/// The middle of the element with this accessible label, in the window. With
/// `popup`, looks in the popup that is open instead of in the window itself.
#[cfg(test)]
fn labelled(w: &MainWindow, label: &str, popup: bool) -> Option<(f32, f32)> {
    use i_slint_core::accessibility::AccessibleStringProperty;
    use i_slint_core::item_tree::{ItemRc, ItemTreeRc};
    use i_slint_core::window::{PopupWindowLocation, WindowInner};

    fn find(item: &ItemRc, label: &str, tree: &ItemTreeRc) -> Option<(f32, f32)> {
        if item.is_accessible()
            && item
                .accessible_string_property(AccessibleStringProperty::Label)
                .is_some_and(|l| l == label)
        {
            let area = item.geometry();
            let at = item.map_to_item_tree(area.origin, tree);
            if area.size.width > 0.0 && area.size.height > 0.0 {
                return Some((at.x + area.size.width / 2.0, at.y + area.size.height / 2.0));
            }
        }
        let mut child = item.first_child();
        while let Some(next) = child {
            if let Some(found) = find(&next, label, tree) {
                return Some(found);
            }
            child = next.next_sibling();
        }
        None
    }

    let inner = WindowInner::from_pub(w.window());
    if !popup {
        let tree = inner.component();
        return find(&ItemRc::new_root(tree.clone()), label, &tree);
    }
    let popups = inner.active_popups();
    let open = popups.last()?;
    let PopupWindowLocation::ChildWindow(at) = &open.location else {
        return None;
    };
    let root = ItemRc::new_root(open.component.clone());
    find(&root, label, &open.component).map(|(x, y)| (x + at.x, y + at.y))
}

#[cfg(test)]
fn popup_open(w: &MainWindow) -> bool {
    !i_slint_core::window::WindowInner::from_pub(w.window())
        .active_popups()
        .is_empty()
}

/// Gives the keyboard to the picker with this label, as Tab would. A click opens
/// its list but leaves the focus where it was.
#[cfg(test)]
fn focus_picker(w: &MainWindow, label: &str) {
    use i_slint_core::accessibility::AccessibleStringProperty;
    use i_slint_core::input::FocusReason;
    use i_slint_core::item_tree::ItemRc;
    use i_slint_core::items::FocusScope;
    use i_slint_core::window::WindowInner;

    fn find(item: &ItemRc, label: Option<&str>) -> Option<ItemRc> {
        // `None` once inside the picker: then its focus scope is what is sought.
        if label.is_none() && item.downcast::<FocusScope>().is_some() {
            return Some(item.clone());
        }
        let inside = label.is_some_and(|label| {
            item.is_accessible()
                && item
                    .accessible_string_property(AccessibleStringProperty::Label)
                    .is_some_and(|l| l == label)
        });
        let label = if inside { None } else { label };
        let mut child = item.first_child();
        while let Some(next) = child {
            if let Some(found) = find(&next, label) {
                return Some(found);
            }
            child = next.next_sibling();
        }
        None
    }

    let inner = WindowInner::from_pub(w.window());
    let root = ItemRc::new_root(inner.component());
    let scope = find(&root, Some(label)).unwrap_or_else(|| panic!("no picker {label:?}"));
    inner.set_focus_item(&scope, true, FocusReason::TabNavigation);
}

/// Clicks the menus and pickers for real: a handler in a popup that calls
/// `close()` first silently skips the rest, which no other test would notice.
#[test]
fn desktop_menus_and_pickers_click() -> Result<()> {
    use slint::platform::{Key, WindowEvent};

    if !in_own_process("desktop_menus_and_pickers_click")? {
        return Ok(());
    }
    let store = Store::in_memory()?;
    let project = Project::new("/demo/project", Target::Local);
    store.upsert_project(&project)?;
    let chat = Session::new(&project, Provider::Claude);
    store.upsert_session(&chat)?;
    let c = Chat::open(store, chat.id, 800)?;

    let calls = Rc::new(std::cell::RefCell::new(Vec::<String>::new()));
    macro_rules! record {
        ($on:ident, $($arg:ident),*) => {{
            let calls = calls.clone();
            c.w.$on(move |$($arg),*| {
                let parts = [stringify!($on).to_string() $(, $arg.to_string())*];
                calls.borrow_mut().push(parts.join(" "));
            });
        }};
    }
    record!(on_pick_mode, i);
    record!(on_pick_model, i);
    record!(on_pick_effort, i);
    record!(on_pick_workflow, i);
    record!(on_leader_changed, i);
    record!(on_switch_git_branch, name);
    record!(on_yolo_toggled, on);
    record!(on_remote_control_toggled, on);
    record!(on_continue_toggled, on);
    record!(on_reset_allowed_tools,);
    record!(on_untrust_folder,);
    record!(on_archive_chat, id, on);
    record!(on_delete_chat, id);
    {
        let calls = calls.clone();
        c.w.global::<crate::Rules>()
            .on_show(move || calls.borrow_mut().push("rules".into()));
    }
    c.w.on_open_notes_tab(|tab| {
        crate::app::with_app(|a| a.open_notes_tab(tab));
    });

    let names = |all: &[&str]| {
        slint::ModelRc::new(slint::VecModel::from(
            all.iter().map(|n| (*n).into()).collect::<Vec<_>>(),
        ))
    };
    c.w.set_mode_names(names(&["Mode one", "Mode two", "Mode three"]));
    c.w.set_model_names(names(&["Model one", "Model two", "Model three"]));
    c.w.set_effort_names(names(&["Low", "Medium", "High"]));
    c.w.set_workflow_names(names(&["No workflow", "Review", "Plan"]));
    c.w.set_providers(names(&["Claude", "Codex", "Gemini"]));
    c.w.set_git_is_repo(true);
    c.w.set_git_branches(names(&["main", "next", "topic"]));
    c.w.set_mode_index(0);
    c.w.set_model_index(0);
    c.w.set_effort_index(0);
    c.w.set_workflow_index(0);
    c.w.set_leader_index(0);
    c.w.set_git_branch_index(0);
    c.w.set_show_notes_buttons(true);
    c.w.set_roadmap_open_count(0);
    c.w.set_fixes_open_count(0);
    c.w.set_allowed_tools("Bash".into());
    c.w.set_folder_trusted_settings(true);
    c.w.set_continue_supported(true);
    c.pump()?;

    let taken = || std::mem::take(&mut *calls.borrow_mut());
    let at = |label: &str| {
        labelled(&c.w, label, false).unwrap_or_else(|| panic!("no element {label:?}"))
    };
    let row = |label: &str| {
        labelled(&c.w, label, true).unwrap_or_else(|| panic!("no popup row {label:?}"))
    };
    let key = |key: Key| -> Result<()> {
        let text: slint::SharedString = key.into();
        c.event(WindowEvent::KeyPressed { text: text.clone() });
        c.event(WindowEvent::KeyReleased { text });
        c.pump()
    };
    // Empty space in the sidebar, outside every popup.
    let outside = (125.0, 450.0);

    let pickers = [
        ("Mode", "Mode three", "on_pick_mode"),
        ("Model", "Model three", "on_pick_model"),
        ("Effort", "High", "on_pick_effort"),
        ("Workflow", "Plan", "on_pick_workflow"),
        ("Agent", "Gemini", "on_leader_changed"),
        ("Branch", "topic", "on_switch_git_branch"),
    ];
    for (picker, third, callback) in pickers {
        let third_value = if picker == "Branch" { "topic" } else { "2" };
        let second_value = if picker == "Branch" { "next" } else { "1" };
        // The branch picker is in the GitHub panel.
        c.w.set_diff_panel_open(picker == "Branch");
        c.pump()?;
        let button = at(picker);

        // Escape and a click outside change nothing.
        c.click(button)?;
        assert!(popup_open(&c.w), "{picker} opens");
        key(Key::Escape)?;
        assert!(!popup_open(&c.w), "{picker} closes on Escape");
        c.click(button)?;
        c.click(outside)?;
        assert!(!popup_open(&c.w), "{picker} closes on a click outside");
        assert!(taken().is_empty(), "{picker} was changed");

        // By mouse.
        c.click(button)?;
        c.click(row(third))?;
        assert!(!popup_open(&c.w));
        assert_eq!(taken(), [format!("{callback} {third_value}")]);

        // By keyboard: one up from the chosen row, then Return, and Space.
        c.click(button)?;
        key(Key::UpArrow)?;
        key(Key::Return)?;
        assert!(!popup_open(&c.w));
        assert_eq!(taken(), [format!("{callback} {second_value}")]);
        focus_picker(&c.w, picker);
        key(Key::Return)?;
        assert!(popup_open(&c.w), "{picker} opens by keyboard");
        key(Key::DownArrow)?;
        key(Key::Space)?;
        assert!(!popup_open(&c.w));
        assert_eq!(taken(), [format!("{callback} {third_value}")]);
    }

    c.w.set_diff_panel_open(false);
    c.pump()?;

    let more = at("More options");
    for (label, tab) in [("Roadmap", 0), ("Fixes", 1)] {
        c.click(more)?;
        c.click(row(label))?;
        assert!(!popup_open(&c.w));
        assert!(c.w.get_notes_open(), "{label} opens");
        assert_eq!(c.w.get_notes_tab(), tab);
        c.w.set_notes_open(false);
        c.pump()?;
    }

    let id = chat.id;
    let rows = [
        ("Agent rules…", "rules".to_string()),
        (
            "Allow remote access",
            "on_remote_control_toggled true".into(),
        ),
        (
            "Continue when usage resets",
            "on_continue_toggled true".into(),
        ),
        (
            "Reset always allowed tools",
            "on_reset_allowed_tools".into(),
        ),
        ("Stop trusting this folder", "on_untrust_folder".into()),
        ("Archive chat", format!("on_archive_chat {id} true")),
        ("Delete chat…", format!("on_delete_chat {id}")),
    ];
    c.w.set_remote_control(false);
    c.w.set_continue_on_reset(false);
    for (label, call) in rows {
        c.click(more)?;
        c.click(row(label))?;
        assert!(!popup_open(&c.w), "{label} closes the menu");
        assert_eq!(taken(), [call], "{label}");
    }

    // Full access: a folder that is not trusted is asked about first.
    c.w.set_yolo(false);
    c.click(more)?;
    c.click(row("Full access (YOLO)"))?;
    assert!(c.w.get_confirming());
    assert!(taken().is_empty());
    c.w.set_confirming(false);
    c.pump()?;
    // Turning it off needs no question.
    c.w.set_yolo(true);
    c.pump()?;
    c.click(more)?;
    c.click(row("Full access (YOLO)"))?;
    assert_eq!(taken(), ["on_yolo_toggled false"]);
    c.w.set_yolo(false);
    c.pump()?;

    c.click(more)?;
    key(Key::Escape)?;
    assert!(!popup_open(&c.w));
    c.click(more)?;
    c.click(outside)?;
    assert!(!popup_open(&c.w));
    assert!(taken().is_empty());
    assert!(!c.w.get_notes_open());
    Ok(())
}
