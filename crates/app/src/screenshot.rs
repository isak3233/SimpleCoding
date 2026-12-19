//! Rendera demovyer utan fönstersystem eller externa agentprocesser.
use crate::{App, CliRow, MainWindow};
use anyhow::{Result, ensure};
use sc_core::{Message, Project, Provider, Role, RunStatus, Session, Target, Task};
use sc_store::Store;
use slint::platform::{
    Platform, WindowAdapter,
    software_renderer::{MinimalSoftwareWindow, RepaintBufferType},
};
use slint::{ComponentHandle, Model, PhysicalSize, PlatformError};
use std::{path::Path, rc::Rc};
use uuid::Uuid;

struct Headless;

impl Platform for Headless {
    fn create_window_adapter(&self) -> Result<Rc<dyn WindowAdapter>, PlatformError> {
        Ok(MinimalSoftwareWindow::new(RepaintBufferType::NewBuffer))
    }
}

fn seed(store: &Store) -> Result<Uuid> {
    let project = Project::new("/demo/SimpleCoding", Target::Local);
    store.upsert_project(&project)?;
    let mut other = Session::new(&project, Provider::Claude);
    other.title = "Plan search".into();
    store.upsert_session(&other)?;
    let mut chat = Session::new(&project, Provider::Codex);
    chat.model = Some("gpt-6.3-astra".into());
    chat.title = "Title for empty chats".into();
    store.upsert_session(&chat)?;
    let id = chat.id;
    store.add_message(&Message::new(
        id,
        Role::User,
        "",
        "Show a default title for unnamed chats.",
    ))?;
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
        log: "cargo test".into(),
        created_at: chat.updated_at,
        updated_at: chat.updated_at,
    })?;
    Ok(id)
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
    let id = seed(&store)?;
    slint::platform::set_platform(Box::new(Headless))?;
    let w = MainWindow::new()?;
    let mut app = App::new(w.clone_strong(), store, Default::default());
    app.select_chat(id);
    app.toggle_item(2);
    w.show()?;
    w.window().set_size(PhysicalSize::new(1160, 840));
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
    w.window()
        .dispatch_event(slint::platform::WindowEvent::PointerMoved {
            position: slint::LogicalPosition::new(1010., 75.),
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
    // Fyll listan i förväg så open_settings inte startar CLI-kontroller.
    w.set_cli_rows(
        Provider::ALL
            .map(|p| CliRow {
                name: p.label().into(),
                detail: ["Installed v2.1.0", "Not logged in", "Not installed"][p.index()].into(),
                ok: p == Provider::Claude,
                login: p == Provider::Codex,
                missing: p == Provider::Antigravity,
            })
            .as_slice()
            .into(),
    );
    app.open_settings();
    save("settings.png")?;
    w.set_settings_bottom(true);
    save("settings-bottom.png")?;
    w.set_settings_bottom(false);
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
        w.set_editing(false);
        w.set_settings_open(false);
        w.set_picking(true);
        save(&format!("remote-folder-{theme}.png"))?;
        w.set_picking(false);
    }
    w.invoke_set_dark(false);
    w.set_search_text("missing".into());
    app.search("missing");
    save("no-results.png")?;
    w.set_search_text("".into());
    app.search("");
    w.set_messages(Default::default());
    w.set_tasks(Default::default());
    save("empty-chat.png")?;
    w.set_has_chat(false);
    w.set_has_chats(false);
    let project = w.get_side_rows().row_data(0).unwrap();
    w.set_side_rows([project].as_slice().into());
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
