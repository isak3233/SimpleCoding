//! Tray, global genväg och notiser (milstolpe M6).

use crate::app::App;
use sc_core::RunStatus;

pub struct Desktop;

pub fn window_focused(_app: &App) -> bool {
    true
}

pub fn notify(_title: &str, _status: RunStatus) {}

pub fn apply_hotkey(_app: &mut App) {}
