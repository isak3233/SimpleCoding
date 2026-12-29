//! Skrivbordsintegration på Slints UI-tråd.
use crate::app::{App, post, with_app};
use global_hotkey::{GlobalHotKeyEvent, GlobalHotKeyManager, HotKeyState, hotkey::HotKey};
use sc_core::config::Config;
use sc_core::{ApprovalRequest, RunStatus, Session};
use slint::winit_030::{EventResult, WinitWindowAccessor, winit::event::WindowEvent};
use slint::{ComponentHandle, Timer, TimerMode};
use std::time::Duration;
use uuid::Uuid;

pub const DEFAULT: &str = "CmdOrCtrl+Shift+Space";

#[derive(Default)]
pub struct Desktop {
    shortcut: Option<(GlobalHotKeyManager, HotKey)>,
    #[cfg(any(windows, target_os = "macos"))]
    tray: Option<tray_icon::TrayIcon>,
}

pub fn window_focused(app: &App) -> bool {
    if app.background.is_active() {
        return false;
    }
    let w = app.window.window();
    // Slint 1.19 exponerar fokus via winit. På andra backends används synlighet.
    w.is_visible() && !w.is_minimized() && w.with_winit_window(|w| w.has_focus()).unwrap_or(true)
}

pub fn show(app: &mut App) {
    if let Err(e) = app.window.show() {
        app.status(e.to_string());
        return;
    }
    app.background.leave();
    let w = app.window.window();
    w.set_minimized(false);
    w.with_winit_window(|w| w.focus_window());
}

/// Det som kan ge en notis.
#[derive(Debug, Clone, Copy, PartialEq)]
pub enum Notice {
    Permission,
    Plan,
    Run(RunStatus),
}

/// Inställningarna, och att användaren inte redan ser chatten.
pub fn should_notify(config: &Config, notice: Notice, focused: bool, chat_open: bool) -> bool {
    if config.disable_notifications || (focused && chat_open) {
        return false;
    }
    match notice {
        Notice::Permission => !config.disable_approval_notifications,
        Notice::Plan => !config.disable_plan_notifications,
        // En avbruten körning har användaren själv stoppat.
        Notice::Run(status) => {
            !config.disable_run_notifications
                && matches!(status, RunStatus::Done | RunStatus::Error)
        }
    }
}

fn body(notice: Notice, agent: &str, request: Option<&ApprovalRequest>) -> String {
    match notice {
        Notice::Permission => {
            let (tool, summary) = request.map_or(("", ""), |r| (&r.tool, &r.summary));
            let summary: String = summary.chars().take(160).collect();
            format!("{agent} asks for permission · {tool}: {summary}")
        }
        Notice::Plan => "Plan ready · review it to continue".into(),
        Notice::Run(RunStatus::Error) => "Run failed".into(),
        Notice::Run(_) => "Run complete".into(),
    }
}

fn notify(app: &App, chat: Uuid, notice: Notice, request: Option<&ApprovalRequest>) {
    let open = app.current_session().is_some_and(|s| s.id == chat);
    if !should_notify(&app.config, notice, window_focused(app), open) {
        return;
    }
    // Databasen: en chat från en VM kan finnas där före listan i appen.
    let Ok(Some(Session { title, leader, .. })) = app.store.session(chat) else {
        return;
    };
    send(title, body(notice, leader.label(), request));
}

pub fn notify_run(app: &App, chat: Uuid, status: RunStatus) {
    let notice = if app.plan_ready(chat) {
        Notice::Plan
    } else {
        Notice::Run(status)
    };
    notify(app, chat, notice, None);
}

pub fn notify_approval(app: &App, chat: Uuid, request: &ApprovalRequest) {
    let notice = if request.is_plan() {
        Notice::Plan
    } else {
        Notice::Permission
    };
    notify(app, chat, notice, Some(request));
}

/// Ett godkännande som redan väntade på VM:en när appen fick historiken.
pub fn notify_pending(app: &App, chat: Uuid, known: &[String]) {
    if let Ok(card) = app.store.approval_card(chat)
        && let Some(request) = card.pending.iter().find(|r| !known.contains(&r.id))
    {
        notify_approval(app, chat, request);
    }
}

/// En engångsnotis när fönstret göms medan lokala agenter fortfarande arbetar.
pub fn notify_background(app: &App) {
    if app.config.disable_notifications {
        return;
    }
    send(
        "SimpleCoding is still running".into(),
        // På macOS startar ett klick i Dock ingen ny process, så där är det menyn som gäller.
        if cfg!(target_os = "macos") {
            "It closes when the local agents are done. Choose Show in the menu bar to see them."
        } else {
            "It closes when the local agents are done. Open the app again to see them."
        }
        .into(),
    );
}

fn show_notification(title: &str, body: &str) -> Result<(), String> {
    notify_rust::Notification::new()
        .summary(title)
        .body(body)
        .show()
        .map(drop)
        .map_err(|e| e.to_string())
}

#[cfg(not(test))]
fn send(title: String, body: String) {
    std::thread::spawn(move || {
        if let Err(e) = show_notification(&title, &body) {
            eprintln!("Could not show notification: {e}");
        }
    });
}

/// Testerna får aldrig visa notiser på datorn; de sparas så att testet kan läsa dem.
#[cfg(test)]
fn send(title: String, body: String) {
    SENT.with(|s| s.borrow_mut().push((title, body)));
}

#[cfg(test)]
thread_local! {
    pub static SENT: std::cell::RefCell<Vec<(String, String)>> = Default::default();
}

/// Knappen i Settings. Resultatet visas bredvid Save.
pub fn send_test() {
    std::thread::spawn(|| {
        let result = show_notification("SimpleCoding", "Test notification");
        post(move |app| {
            let message = match result {
                Ok(()) => "Test notification sent.".into(),
                Err(e) => format!("Could not show notification: {e}"),
            };
            app.window.set_settings_message(message.into());
        });
    });
}

fn register(desktop: &mut Desktop, name: &str) -> anyhow::Result<()> {
    let key = name.parse::<HotKey>()?;
    #[cfg(target_os = "linux")]
    if std::env::var_os("WAYLAND_DISPLAY").is_some()
        || std::env::var("DISPLAY").unwrap_or_default().is_empty()
    {
        anyhow::bail!("requires X11");
    }
    if let Some((manager, old)) = &mut desktop.shortcut {
        if *old != key {
            manager.register(key)?;
            if let Err(e) = manager.unregister(*old) {
                let _ = manager.unregister(key);
                return Err(e.into());
            }
            *old = key;
        }
    } else {
        let manager = GlobalHotKeyManager::new()?;
        manager.register(key)?;
        desktop.shortcut = Some((manager, key));
    }
    Ok(())
}

pub fn apply_hotkey(app: &mut App) {
    let name = app.config.hotkey.as_deref().unwrap_or(DEFAULT);
    if let Err(e) = register(&mut app.desktop, name) {
        let message = format!("Could not register shortcut {name}: {e}");
        app.status(message.clone());
        app.window.set_settings_message(message.into());
    }
}

/// Inmatning i appens fönster, för system där hela datorns inte går att läsa.
fn watch_input(app: &App) {
    // Fönstret har bara en lyssnare, så den egna ramen delar den.
    let weak = app.window.as_weak();
    app.window.window().on_winit_window_event(move |_, event| {
        if matches!(
            event,
            WindowEvent::KeyboardInput { .. }
                | WindowEvent::Ime(_)
                | WindowEvent::MouseInput { .. }
                | WindowEvent::MouseWheel { .. }
                | WindowEvent::CursorMoved { .. }
                | WindowEvent::Touch(_)
                | WindowEvent::Focused(true)
        ) {
            crate::activity::app_input();
        }
        match event {
            WindowEvent::HoveredFile(_) => {
                if let Some(w) = weak.upgrade()
                    && w.get_has_chat()
                {
                    w.set_drag_hover(true);
                }
            }
            WindowEvent::HoveredFileCancelled => {
                if let Some(w) = weak.upgrade() {
                    w.set_drag_hover(false);
                }
            }
            WindowEvent::DroppedFile(path) => {
                if let Some(w) = weak.upgrade() {
                    w.set_drag_hover(false);
                }
                let path = path.clone();
                std::thread::spawn(move || {
                    let loaded = sc_core::attachments::read_image_file(&path);
                    crate::app::post(move |a| match loaded {
                        Ok(att) => a.add_pending_image(att),
                        Err(e) => a.status(e),
                    });
                });
            }
            _ => {}
        }
        if let Some(w) = weak.upgrade() {
            crate::frame::on_event(&w, event);
        }
        EventResult::Propagate
    });
    // Fönstret kan redan finnas; annars kommer händelsen när det visas.
    crate::frame::on_event(&app.window, &WindowEvent::Resized(Default::default()));
}

pub fn init(data_dir: &std::path::Path) -> Timer {
    Timer::single_shot(Duration::ZERO, || {
        with_app(|app| {
            #[cfg(any(windows, target_os = "macos"))]
            match tray() {
                Ok(icon) => app.desktop.tray = Some(icon),
                Err(e) => app.status(format!("Could not create tray icon: {e}")),
            }
            apply_hotkey(app);
            watch_input(app);
        });
    });
    let show_request = crate::instance::request_path(data_dir);
    let timer = Timer::default();
    timer.start(TimerMode::Repeated, Duration::from_millis(100), move || {
        with_app(|app| {
            if !app.quitting && crate::instance::take_request(&show_request) {
                show(app);
            }
            for event in GlobalHotKeyEvent::receiver().try_iter() {
                if event.state == HotKeyState::Pressed
                    && app
                        .desktop
                        .shortcut
                        .as_ref()
                        .is_some_and(|(_, key)| key.id() == event.id)
                {
                    show(app);
                }
            }
            #[cfg(any(windows, target_os = "macos"))]
            for event in tray_icon::menu::MenuEvent::receiver().try_iter() {
                match event.id.as_ref() {
                    "show" => show(app),
                    "new" => {
                        show(app);
                        app.new_chat(None);
                    }
                    "quit" => {
                        app.quit_now();
                    }
                    _ => {}
                }
            }
        });
    });
    timer
}

#[cfg(any(windows, target_os = "macos"))]
fn tray() -> Result<tray_icon::TrayIcon, Box<dyn std::error::Error>> {
    use tray_icon::{
        Icon, TrayIconBuilder,
        menu::{Menu, MenuItem},
    };
    let menu = Menu::new();
    for (id, label) in [("show", "Show"), ("new", "New chat"), ("quit", "Quit")] {
        menu.append(&MenuItem::with_id(id, label, true, None))?;
    }
    let icon = image::load_from_memory(include_bytes!("../ui/app-32.png"))?.into_rgba8();
    Ok(TrayIconBuilder::new()
        .with_menu(Box::new(menu))
        .with_tooltip("SimpleCoding")
        .with_icon(Icon::from_rgba(icon.into_raw(), 32, 32)?)
        .build()?)
}

#[test]
fn shortcut_syntax() {
    assert!(DEFAULT.parse::<HotKey>().is_ok());
    assert!("Ctrl+Alt+K".parse::<HotKey>().is_ok());
    assert!("Ctrl+UnknownKey".parse::<HotKey>().is_err());
}

#[test]
fn notification_rules() {
    use Notice::{Permission, Plan, Run};
    let on = Config::default();
    let all = [
        Permission,
        Plan,
        Run(RunStatus::Done),
        Run(RunStatus::Error),
    ];
    for notice in all {
        // Bara tyst när fönstret har fokus och chatten är öppen.
        assert!(!should_notify(&on, notice, true, true), "{notice:?}");
        for (focused, open) in [(true, false), (false, true), (false, false)] {
            assert!(should_notify(&on, notice, focused, open), "{notice:?}");
        }
        let off = Config {
            disable_notifications: true,
            ..Default::default()
        };
        assert!(!should_notify(&off, notice, false, false), "{notice:?}");
    }
    for status in [RunStatus::Cancelled, RunStatus::Running, RunStatus::Idle] {
        assert!(!should_notify(&on, Run(status), false, false));
    }
    // Varje val stänger bara sin egen sort.
    let shown = |c: Config| all.map(|n| should_notify(&c, n, false, false));
    let approvals = Config {
        disable_approval_notifications: true,
        ..Default::default()
    };
    assert_eq!(shown(approvals), [false, true, true, true]);
    let plans = Config {
        disable_plan_notifications: true,
        ..Default::default()
    };
    assert_eq!(shown(plans), [true, false, true, true]);
    let runs = Config {
        disable_run_notifications: true,
        ..Default::default()
    };
    assert_eq!(shown(runs), [true, true, false, false]);
}

#[test]
fn notification_texts() {
    let request = ApprovalRequest {
        id: "1".into(),
        session_id: Uuid::nil(),
        tool: "Bash".into(),
        summary: "x".repeat(200),
        input_json: "{}".into(),
        created_at: 0,
    };
    assert_eq!(
        body(Notice::Permission, "Claude", Some(&request)),
        format!("Claude asks for permission · Bash: {}", "x".repeat(160))
    );
    assert_eq!(
        body(Notice::Plan, "Claude", Some(&request)),
        "Plan ready · review it to continue"
    );
    assert_eq!(
        body(Notice::Run(RunStatus::Done), "Claude", None),
        "Run complete"
    );
    assert_eq!(
        body(Notice::Run(RunStatus::Error), "Claude", None),
        "Run failed"
    );
}
