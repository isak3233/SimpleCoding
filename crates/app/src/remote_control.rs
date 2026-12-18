//! Remote Control (milstolpe M6).

use crate::app::App;
use sc_core::Session;

pub fn toggle(_app: &mut App, _session: &Session, on: bool) -> String {
    if on {
        "Remote Control är inte byggt än (M6).".into()
    } else {
        "Remote Control av.".into()
    }
}
