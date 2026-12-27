//! Bakgrundsläge: stängs fönstret medan lokala agenter arbetar göms det bara, och appen
//! avslutas automatiskt när allt lokalt arbete varit klart en stund.

use super::*;
use std::sync::atomic::Ordering;
use std::time::{Duration, Instant};

/// Väntetid utan lokalt arbete innan en gömd instans avslutar sig själv. Ger plats åt
/// följdturen, köade meddelanden och skrivbordsnotisen.
pub(crate) const IDLE_GRACE: Duration = Duration::from_secs(5);

/// Tillståndet för gömt fönster och viloräknaren.
#[derive(Default, Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) struct Background {
    active: bool,
    idle_since: Option<Instant>,
}

impl Background {
    pub(crate) fn is_active(&self) -> bool {
        self.active
    }

    pub(crate) fn enter(&mut self) {
        self.active = true;
        self.idle_since = None;
    }

    pub(crate) fn leave(&mut self) {
        self.active = false;
        self.idle_since = None;
    }

    /// `true` när fönstret är gömt och inget lokalt arbete funnits under minst `IDLE_GRACE`.
    pub(crate) fn should_quit(&mut self, has_work: bool, now: Instant) -> bool {
        if !self.active || has_work {
            self.idle_since = None;
            return false;
        }
        let since = *self.idle_since.get_or_insert(now);
        now.saturating_duration_since(since) >= IDLE_GRACE
    }
}

impl App {
    /// Pågår något lokalt arbete som dör eller uteblir om appen avslutas nu?
    /// VM-körningar och VM-väckningar räknas inte: de fortsätter i daemonen.
    pub fn has_local_work(&self) -> bool {
        self.has_local_runs()
            || self.has_auto_local_queue()
            || self.quota_probes.load(Ordering::Acquire) > 0
            || self.has_pending_local_wakeup()
            || self.has_deliverable_helper_reports(i64::MAX)
    }

    /// Lokala köade meddelanden som kommer att skickas automatiskt (inte pausade/fastnade köer).
    fn has_auto_local_queue(&self) -> bool {
        self.queued.iter().any(|(&id, q)| {
            if q.is_empty() || self.paused_queues.contains(&id) {
                return false;
            }
            let Some(session) = self.session(id) else {
                return false;
            };
            if session.target != Target::Local {
                return false;
            }
            // Utan pågående lokal körning (eller framflyttad omstart) är kön pausad och
            // startar aldrig av sig själv.
            let active = self
                .runs
                .get(&id)
                .is_some_and(|r| matches!(r.ctl, RunCtl::Local(_)))
                || self.restart.contains_key(&id);
            if !active {
                return false;
            }
            let phone_allowed = self.config.allow_phone_yolo || !session.yolo;
            q.0.iter().any(|m| phone_allowed || !m.from_phone)
        })
    }

    pub(crate) fn ready_for_update(&self) -> bool {
        self.ready_for_update_at(crate::activity::app_idle(), sc_core::now())
    }
    pub(super) fn ready_for_update_at(&self, inactive: Duration, now: i64) -> bool {
        let w = &self.window;
        (self.background.is_active() || inactive >= Duration::from_secs(300))
            && !w.get_update_dialog()
            && !w.get_update_input()
            && !self.has_local_runs()
            && self.helper_turns.is_empty()
            && !self.has_auto_local_queue()
            && self.quota_probes.load(Ordering::Acquire) == 0
            && !self.store.has_task_requests().unwrap_or(true)
            && !self.local_wakeup_by(now + 300)
            && !self.has_deliverable_helper_reports(now + 300)
    }

    /// Användaren klickade på fönstrets stängknapp.
    pub fn on_close_requested(&mut self) -> slint::CloseRequestResponse {
        if !self.has_local_work() {
            self.quit_now();
            return slint::CloseRequestResponse::HideWindow;
        }
        if !self.background.is_active() {
            self.background.enter();
            crate::desktop::notify_background(self);
        }
        slint::CloseRequestResponse::HideWindow
    }

    /// Kontrollerar i bakgrundsläge om allt lokalt arbete varit klart i minst `IDLE_GRACE`.
    pub fn poll_background(&mut self) {
        if !self.background.is_active() {
            return;
        }
        let has_work = self.has_local_work()
            || (self.config.update_automatically
                && self.window.get_update_state() == "downloading");
        if self.background.should_quit(has_work, Instant::now()) {
            self.quit_now();
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn idle_decision_waits_for_grace_resets_on_work_and_never_quits_when_visible() {
        let t0 = Instant::now();
        let mut bg = Background::default();

        // Synligt fönster avslutas aldrig automatiskt.
        assert!(!bg.should_quit(false, t0));
        assert!(!bg.should_quit(false, t0 + Duration::from_secs(60)));

        // Göm fönstret medan arbete pågår.
        bg.enter();
        assert!(bg.is_active());
        assert!(!bg.should_quit(true, t0));
        assert!(!bg.should_quit(true, t0 + Duration::from_secs(10)));

        // Arbetet tar slut vid t1: vänta minst IDLE_GRACE i sträck.
        let t1 = t0 + Duration::from_secs(11);
        assert!(!bg.should_quit(false, t1));
        assert!(!bg.should_quit(false, t1 + Duration::from_secs(4)));

        // Nytt arbete återställer viloräknaren.
        let t2 = t1 + Duration::from_millis(4500);
        assert!(!bg.should_quit(true, t2));
        let t3 = t2 + Duration::from_secs(1);
        assert!(!bg.should_quit(false, t3));
        assert!(!bg.should_quit(false, t3 + Duration::from_secs(4)));
        assert!(bg.should_quit(false, t3 + IDLE_GRACE));

        // Visas fönstret igen lämnar appen bakgrundsläget och avslutas inte.
        bg.leave();
        assert!(!bg.is_active());
        assert!(!bg.should_quit(false, t3 + Duration::from_secs(60)));
    }
}
