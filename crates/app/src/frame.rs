//! Egen fönsterram på Windows: knapparna, dragning och det som Windows ritar runt fönstret.
use crate::MainWindow;
use slint::platform::WindowEvent;
use slint::winit_030::{WinitWindowAccessor, winit};
use slint::{ComponentHandle, Timer};
use std::time::Duration;

pub fn wire(w: &MainWindow) {
    let weak = w.as_weak();
    w.on_window_minimize(move || {
        if let Some(w) = weak.upgrade() {
            // Annars ligger knappen kvar markerad när fönstret tas fram igen.
            w.window().dispatch_event(WindowEvent::PointerExited);
            w.window().set_minimized(true);
        }
    });
    let weak = w.as_weak();
    w.on_window_toggle_maximize(move || {
        if let Some(w) = weak.upgrade() {
            w.window().set_maximized(!w.window().is_maximized());
        }
    });
    let weak = w.as_weak();
    w.on_frame_color_changed(move || {
        if let Some(w) = weak.upgrade()
            && w.get_custom_frame()
        {
            decorate(&w);
        }
    });
    let weak = w.as_weak();
    w.on_window_drag(move || {
        if let Some(w) = weak.upgrade() {
            w.window().with_winit_window(|w| w.drag_window().ok());
        }
    });
    let weak = w.as_weak();
    w.on_window_close(move || {
        let weak = weak.clone();
        // Efter klicket, så att fönstret inte göms mitt i det.
        Timer::single_shot(Duration::ZERO, move || {
            if let Some(w) = weak.upgrade() {
                w.window().dispatch_event(WindowEvent::PointerExited);
                // Samma väg som systemets stängknapp.
                w.window().dispatch_event(WindowEvent::CloseRequested);
            }
        });
    });
}

/// Fönsterhändelser. Anropas också med `Resized` när winit-fönstret redan finns.
pub fn on_event(w: &MainWindow, event: &winit::event::WindowEvent) {
    use winit::event::WindowEvent as Event;
    if !w.get_custom_frame() {
        return;
    }
    match event {
        Event::Focused(focused) => w.set_window_focused(*focused),
        Event::Resized(_) => {
            // Ett minimerat fönster säger att det inte är maximerat.
            let maximized = w
                .window()
                .with_winit_window(|w| (w.is_minimized() != Some(true)).then(|| w.is_maximized()));
            if let Some(Some(maximized)) = maximized {
                w.set_window_maximized(maximized);
            }
        }
        _ => return,
    }
    decorate(w);
}

/// Skugga, kant och rundade hörn från Windows. Gör inget om det redan är gjort.
fn decorate(window: &MainWindow) {
    #[cfg(windows)]
    window.window().with_winit_window(|w| {
        use winit::platform::windows::{Color, CornerPreference, WindowExtWindows};
        let c = window.get_frame_color();
        w.set_title_background_color(Some(Color::from_rgb(c.red(), c.green(), c.blue())));
        w.set_undecorated_shadow(true);
        w.set_corner_preference(CornerPreference::Round);
    });
    #[cfg(not(windows))]
    let _ = window;
}
