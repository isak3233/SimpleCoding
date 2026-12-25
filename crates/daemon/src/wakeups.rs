//! Schemalagda väckningar (`resume_later`) och kvotsäkerhetsnätet i daemonen.

use super::*;
use sc_core::LimitWindow;
use sc_core::wakeup::{
    MAX_CONSECUTIVE_AUTO_QUOTA, MAX_START_ATTEMPTS, QUOTA_SAFETY_NOTE, QuotaResumeOutcome,
    STALE_CLAIM_SECS, quota_resume_at, resume_prompt, retry_backoff_secs,
};
use sc_store::Store;

pub(super) const HOST: &str = "daemon";

impl Daemon {
    pub(super) fn wakeup_gen_of(&self, id: Uuid) -> u64 {
        self.wakeup_gen
            .lock()
            .unwrap()
            .get(&id)
            .copied()
            .unwrap_or(0)
    }

    fn bump_wakeup_gen(&self, id: Uuid) {
        let mut gens = self.wakeup_gen.lock().unwrap();
        let entry = gens.entry(id).or_insert(0);
        *entry = entry.wrapping_add(1);
    }

    /// Användaren skickade ett meddelande eller startade en tur: avboka väckning och
    /// nollställ kvotloop-räknaren.
    pub(super) fn user_intervened(&self, id: Uuid) {
        self.bump_wakeup_gen(id);
        if let Some(store) = self.store() {
            let _ = store.cancel_wakeup(id);
            let _ = store.set_auto_quota_streak(id, 0);
        }
    }

    /// Användaren stoppade eller raderade chatten: avboka eventuell väckning.
    pub(super) fn cancel_wakeup_only(&self, id: Uuid) {
        self.bump_wakeup_gen(id);
        if let Some(store) = self.store() {
            let _ = store.cancel_wakeup(id);
        }
    }

    pub(super) fn reset_quota_streak(&self, id: Uuid) {
        if let Some(store) = self.store() {
            let _ = store.set_auto_quota_streak(id, 0);
        }
    }

    /// Läser kvotfönster för säkerhetsnätet UTAN några lås och utanför asynkrona trådar.
    pub(super) fn find_quota_windows(
        &self,
        provider: sc_core::Provider,
        turn_limits: &[LimitWindow],
        now: i64,
    ) -> Vec<LimitWindow> {
        if quota_resume_at(turn_limits, now).is_some() {
            return turn_limits.to_vec();
        }
        let reading = self.usage.probe_one(provider);
        if let Ok(windows) = reading.result
            && !windows.is_empty()
        {
            return windows;
        }
        if let Some(windows) = self.usage.latest_windows(provider)
            && !windows.is_empty()
        {
            return windows;
        }
        self.log
            .lock()
            .unwrap()
            .remembered(provider)
            .map(|u| u.windows)
            .unwrap_or_default()
    }

    /// Tillämpar kvotsäkerhetsnätet efter att en huvudchatt slutat i kvotfel.
    pub(super) fn apply_quota_safety_net(
        &self,
        id: Uuid,
        auto_resume: bool,
        windows: &[LimitWindow],
        now: i64,
    ) -> QuotaResumeOutcome {
        let Ok(store) = Store::open(&self.db_path) else {
            return QuotaResumeOutcome::NoResetTime;
        };
        let streak = if auto_resume {
            let next = store.auto_quota_streak(id).saturating_add(1);
            let _ = store.set_auto_quota_streak(id, next);
            next
        } else {
            store.auto_quota_streak(id)
        };
        if streak >= MAX_CONSECUTIVE_AUTO_QUOTA {
            // Även en väckning som agenten själv lagt, så att meddelandet i chatten stämmer.
            let _ = store.cancel_wakeup(id);
            return QuotaResumeOutcome::LoopLimitReached;
        }
        let existing = store.wakeup(id).ok().flatten();
        if let Some((reset_at, wake_at)) = quota_resume_at(windows, now) {
            // En väckning som agenten själv lagt efter återställningen behålls oförändrad.
            if let Some(w) = &existing
                && w.source == "agent"
                && w.state == "pending"
                && w.wake_at > reset_at
            {
                return QuotaResumeOutcome::Scheduled(w.wake_at);
            }
            let note = match &existing {
                Some(w) if w.source == "agent" && w.state == "pending" => {
                    format!("{QUOTA_SAFETY_NOTE}\n\nPrevious handover note:\n{}", w.note)
                }
                _ => QUOTA_SAFETY_NOTE.to_string(),
            };
            if store.set_wakeup(id, wake_at, &note, "quota", now).is_ok() {
                return QuotaResumeOutcome::Scheduled(wake_at);
            }
            return QuotaResumeOutcome::NoResetTime;
        }
        if let Some(w) = existing
            && w.source == "agent"
            && w.state == "pending"
            && w.wake_at > now
        {
            return QuotaResumeOutcome::Scheduled(w.wake_at);
        }
        QuotaResumeOutcome::NoResetTime
    }

    /// Kör förfallna väckningar för huvudchattar som ägs av den här daemonen.
    pub fn poll_wakeups(self: &Arc<Self>) {
        self.poll_wakeups_at(sc_core::now());
    }

    pub fn poll_wakeups_at(self: &Arc<Self>, now: i64) {
        if self.stopping.load(Ordering::SeqCst) {
            return;
        }
        let Some(store) = self.store() else {
            return;
        };
        let _ = store.release_stale_wakeups(now.saturating_sub(STALE_CLAIM_SECS));
        let due = store.due_wakeups(now).unwrap_or_default();
        for w in due {
            if self.stopping.load(Ordering::SeqCst) {
                return;
            }
            let id = w.session_id;
            let mut runs = self.runs.lock().unwrap();
            if runs.contains_key(&id) {
                continue;
            }
            let (deleted, helper, template) = {
                let log = self.log.lock().unwrap();
                let deleted = log.is_deleted(id) || store.session_deleted(id).unwrap_or(false);
                let helper = log.is_helper(id)
                    || store.task(id).ok().flatten().is_some()
                    || store
                        .session(id)
                        .ok()
                        .flatten()
                        .is_some_and(|s| s.parent.is_some());
                let template = if !deleted && !helper {
                    log.template(id).ok().flatten()
                } else {
                    None
                };
                (deleted, helper, template)
            };
            if deleted || helper {
                let _ = store.cancel_wakeup(id);
                continue;
            }
            let Some(mut spec) = template else {
                // Chatten tillhör inte den här daemonen.
                continue;
            };
            if spec.edits_only || spec.hidden {
                let _ = store.cancel_wakeup(id);
                continue;
            }
            let Ok(Some(claimed)) = store.claim_wakeup(id, HOST, now) else {
                continue;
            };
            spec.prompt = resume_prompt(&claimed.note);
            let provider = spec.provider;
            match self.start_locked_inner(spec, &mut runs, None, true) {
                Ok(()) => {
                    let _ = store.complete_wakeup(id, HOST);
                }
                Err(e) => {
                    let backoff = retry_backoff_secs(claimed.attempts);
                    let attempts = store
                        .fail_wakeup(id, HOST, now.saturating_add(backoff))
                        .ok()
                        .flatten()
                        .unwrap_or(MAX_START_ATTEMPTS);
                    if attempts >= MAX_START_ATTEMPTS {
                        let _ = store.cancel_wakeup(id);
                        start_failed(
                            self,
                            id,
                            provider,
                            format!("Automatic resume failed after {attempts} attempts: {e}"),
                        );
                    } else {
                        eprintln!("Wake-up start failed for {id} (attempt {attempts}): {e}");
                    }
                }
            }
        }
    }
}
