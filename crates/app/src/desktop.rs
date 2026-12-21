//! Skrivbordsintegration på Slints UI-tråd.
use crate::app::{App, with_app};
use global_hotkey::{GlobalHotKeyEvent, GlobalHotKeyManager, HotKeyState, hotkey::HotKey};
use sc_core::RunStatus;
use slint::{ComponentHandle, Timer, TimerMode, winit_030::WinitWindowAccessor};
use std::time::Duration;

pub const DEFAULT: &str = "CmdOrCtrl+Shift+Space";

#[derive(Default)]
pub struct Desktop {
    shortcut: Option<(GlobalHotKeyManager, HotKey)>,
    #[cfg(any(windows, target_os = "macos"))]
    tray: Option<tray_icon::TrayIcon>,
}

pub fn window_focused(app: &App) -> bool {
    let w = app.window.window();
    // Slint 1.19 exponerar fokus via winit. På andra backends används synlighet.
    w.is_visible() && !w.is_minimized() && w.with_winit_window(|w| w.has_focus()).unwrap_or(true)
}

fn show(app: &App) {
    if let Err(e) = app.window.show() {
        app.status(e.to_string());
        return;
    }
    let w = app.window.window();
    w.set_minimized(false);
    w.with_winit_window(|w| w.focus_window());
}

pub fn notify(title: &str, status: RunStatus) {
    let title = title.to_owned();
    std::thread::spawn(move || {
        let body = match status {
            RunStatus::Error => "Run failed",
            RunStatus::Cancelled => "Run cancelled",
            _ => "Run complete",
        };
        if let Err(e) = notify_rust::Notification::new()
            .summary(&title)
            .body(body)
            .show()
        {
            eprintln!("Could not show notification: {e}");
        }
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

pub fn init() -> Timer {
    Timer::single_shot(Duration::ZERO, || {
        with_app(|app| {
            #[cfg(any(windows, target_os = "macos"))]
            match tray() {
                Ok(icon) => app.desktop.tray = Some(icon),
                Err(e) => app.status(format!("Could not create tray icon: {e}")),
            }
            apply_hotkey(app);
        });
    });
    let timer = Timer::default();
    timer.start(TimerMode::Repeated, Duration::from_millis(100), || {
        with_app(|app| {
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
                        let _ = slint::quit_event_loop();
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

pub fn notify_approval(request: &sc_core::ApprovalRequest) {
    let title = format!("Claude needs approval · {}", request.tool);
    let summary: String = request.summary.chars().take(160).collect();
    show_approval(title, summary);
}

pub fn notify_pending(chat: &str) {
    show_approval("Claude needs approval".into(), chat.to_owned());
}

fn show_approval(title: String, summary: String) {
    std::thread::spawn(move || {
        let _ = notify_rust::Notification::new()
            .summary(&title)
            .body(&summary)
            .show();
    });
}
