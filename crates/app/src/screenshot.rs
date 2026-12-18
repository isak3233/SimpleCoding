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
    other.title = "Planera sökfunktionen".into();
    store.upsert_session(&other)?;
    let mut chat = Session::new(&project, Provider::Codex);
    chat.title = "Titel för tomma chattar".into();
    store.upsert_session(&chat)?;
    let id = chat.id;
    store.add_message(&Message::new(
        id,
        Role::User,
        "",
        "Visa en standardtitel när chatten saknar namn.",
    ))?;
    store.add_message(&Message::new(id,Role::Assistant,"","## Ny standardtitel\n- **Tomma** namn ersätts med `Ny chatt`.\n- Övriga namn behålls.\n\n```rust\nlet title = name.unwrap_or(\"Ny chatt\");\n```"))?;
    let mut edit = Message::new(id, Role::Tool, "Edit", "src/chat.rs");
    edit.detail =
        "- let title = name.unwrap_or_default();\n+ let title = name.unwrap_or(\"Ny chatt\");"
            .into();
    store.add_message(&edit)?;
    store.add_message(&Message::new(
        id,
        Role::Error,
        "",
        "Kvoten är slut. Försök igen kl. 14.00.",
    ))?;
    store.add_message(&Message::new(
        id,
        Role::Info,
        "",
        "Ändringarna är sparade lokalt.",
    ))?;
    store.upsert_task(&Task {
        id: Uuid::new_v4(),
        session_id: id,
        provider: Provider::Claude,
        model: None,
        prompt: "Testa standardtiteln för nya chattar".into(),
        workdir: project.path,
        worktree: None,
        status: RunStatus::Done,
        result: "Båda testfallen godkända.".into(),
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
    ensure!(!fonts.is_empty(), "Inga systemfonter hittades");
    std::fs::create_dir_all(dir)?;
    let store = Store::open(&crate::delegation::db_path())?;
    let id = seed(&store)?;
    slint::platform::set_platform(Box::new(Headless))?;
    let w = MainWindow::new()?;
    let mut app = App::new(w.clone_strong(), store, Default::default());
    app.select_chat(id);
    app.toggle_item(2);
    w.show()?;
    w.window().set_size(PhysicalSize::new(1100, 720));
    let save = |name: &str| -> Result<()> {
        slint::platform::update_timers_and_animations();
        let pixels = w.window().take_snapshot()?;
        ensure!(
            pixels.as_slice().windows(2).any(|p| p[0] != p[1]),
            "Tom bild: {name}"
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
    save("main.png")?;
    let messages = w.get_messages();
    let mut tool = messages.row_data(2).unwrap();
    tool.open = true;
    messages.set_row_data(2, tool.clone());
    w.set_running(true);
    save("running.png")?;
    w.set_running(false);
    tool.open = false;
    messages.set_row_data(2, tool);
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
                detail: "Demo".into(),
                ok: true,
            })
            .as_slice()
            .into(),
    );
    app.open_settings();
    save("settings.png")?;
    w.hide()?;
    Ok(())
}
