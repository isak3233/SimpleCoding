use super::*;
use sc_core::AgentEvent as E;
use slint::platform::{
    Platform, WindowAdapter,
    software_renderer::{MinimalSoftwareWindow, RepaintBufferType},
};
use std::rc::Rc;
struct Headless;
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
        s
    })
    .collect();
    let sessions = show_sessions(&w, sessions);
    save(1, "chats.png")?;
    save(2, "new-chat.png")?;
    let mut c = Chat::new(sessions[0].clone(), true);
    let events = [
        E::User {
            text: "Review the new search flow. What happens when the query is empty?".into(),
        },
        E::Text {
            text: "I’ll check how the search panel handles an empty query and whether we cover it in tests.".into(),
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
        E::TextDelta {
            text: "An empty query shows the five most recent projects. ".into(),
        },
        E::TextDelta {
            text: "I’m checking whether clearing the field also resets the selection…".into(),
        },
    ];
    for event in events {
        c.apply(ServerMsg::Event {
            session_id: c.info.session_id,
            seq: c.seq + 1,
            event,
        });
    }
    w.set_bubbles(ModelRc::new(VecModel::default()));
    show_chat(&w, &mut c);
    save(3, "chat.png")
}
