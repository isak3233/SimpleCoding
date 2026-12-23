//! När en borttagning behöver bekräftas. Samma regel på datorn och telefonen.
use std::time::{Duration, Instant};

/// Så länge efter en borttagning behöver nästa ingen dialog.
pub const UNASKED: Duration = Duration::from_secs(5);

#[derive(Debug, Clone, Copy, Default)]
pub struct DeleteGuard {
    pub confirmed_at: Option<Instant>,
}

impl DeleteGuard {
    pub fn needs_confirmation(&self, now: Instant) -> bool {
        self.confirmed_at
            .is_none_or(|at| now.saturating_duration_since(at) >= UNASKED)
    }

    /// Anropas för varje borttagning som görs, bekräftad eller inte.
    pub fn deleted(&mut self, now: Instant) {
        self.confirmed_at = Some(now);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn deletes_in_quick_succession_are_confirmed_once() {
        let start = Instant::now();
        let at = |ms| start + Duration::from_millis(ms);
        let mut guard = DeleteGuard::default();
        assert!(guard.needs_confirmation(at(0)));
        guard.deleted(at(0));
        assert!(!guard.needs_confirmation(at(4_999)));
        guard.deleted(at(4_000));
        // Fem sekunder från den senaste, inte den bekräftade.
        assert!(!guard.needs_confirmation(at(8_999)));
        assert!(guard.needs_confirmation(at(9_000)));
    }
}
