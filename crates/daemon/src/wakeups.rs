//! Schemalagda väckningar (`resume_later`) och kvotsäkerhetsnätet i daemonen.

use super::*;
use sc_core::LimitWindow;
use sc_core::wakeup::{
    MAX_START_ATTEMPTS, QUOTA_PROBE_LEASE_SECS, QuotaResumeOutcome, STALE_CLAIM_SECS, quota_notice,
    quota_resume_at, relevant_windows, resume_prompt, retry_backoff_secs,
};
use sc_store::{PendingQuotaSafety, Store};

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
            let _ = store.clear_quota_state(id);
        }
    }

    /// Användaren stoppade eller raderade chatten: avboka eventuell väckning.
    pub(super) fn cancel_wakeup_only(&self, id: Uuid) {
        self.bump_wakeup_gen(id);
        if let Some(store) = self.store() {
            let _ = store.cancel_wakeup(id);
            let _ = store.clear_quota_state(id);
        }
    }

    /// Sparar turens kvotstopp innan kvoten läses av, så att en omstart gör om det.
    pub(super) fn save_pending_quota_safety(&self, id: Uuid, job: &PendingQuotaSafety) {
        if let Ok(store) = Store::open(&self.db_path) {
            let _ = store.set_pending_quota_safety(
                id,
                &PendingQuotaSafety {
                    next_at: sc_core::now() + QUOTA_PROBE_LEASE_SECS,
                    ..job.clone()
                },
            );
        }
    }

    pub(super) fn clear_pending_quota_safety(&self, id: Uuid) {
        if let Some(store) = self.store() {
            let _ = store.clear_pending_quota_safety(id);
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
        job: &PendingQuotaSafety,
        now: i64,
    ) -> Vec<LimitWindow> {
        let provider = job.provider;
        let known = relevant_windows(&job.turn_limits, provider, job.model.as_deref());
        if quota_resume_at(&known, now).is_some() {
            return known;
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

    /// "Continue when usage resets" för en chat här. Saknas mallen är den av.
    fn continues(&self, id: Uuid) -> bool {
        self.log
            .lock()
            .unwrap()
            .template(id)
            .ok()
            .flatten()
            .and_then(|t| t.continue_on_reset)
            .unwrap_or(false)
    }

    /// Visar vad som händer med chatten, som text i den.
    pub(super) fn quota_note(
        &self,
        id: Uuid,
        provider: sc_core::Provider,
        outcome: QuotaResumeOutcome,
        now: i64,
    ) {
        let notice = quota_notice(outcome, now);
        self.emit(id, provider, |seq| ServerMsg::Event {
            at: now,
            session_id: id,
            seq,
            event: AgentEvent::Text { text: notice },
        });
    }

    /// Kör kvotläsning på en egen tråd utan lås och tillämpar säkerhetsnätet efteråt.
    pub(super) fn spawn_quota_safety_net(
        self: &Arc<Self>,
        id: Uuid,
        expected_gen: u64,
        job: PendingQuotaSafety,
    ) {
        let me = Arc::clone(self);
        std::thread::spawn(move || {
            if me.stopping.load(Ordering::SeqCst) || me.wakeup_gen_of(id) != expected_gen {
                return;
            }
            // Hämta kvot helt utanför alla lås.
            let windows = me.find_quota_windows(&job, sc_core::now());
            let runs = me.runs.lock().unwrap();
            let stopping = me.stopping.load(Ordering::SeqCst) || me.updater.restarting();
            let deleted = me.log.lock().unwrap().is_deleted(id);
            let Ok(store) = Store::open(&me.db_path) else {
                return;
            };
            // Har användaren gjort något sedan dess är markören borttagen.
            let wanted = store.pending_quota_safety(id).ok().flatten().is_some();
            let still_valid = !stopping
                && !deleted
                && wanted
                && !runs.contains_key(&id)
                && me.wakeup_gen_of(id) == expected_gen;
            if !still_valid {
                // Behåll markören vid nedstängning så att omstarten kan göra om säkerhetsnätet.
                if !stopping && deleted {
                    me.clear_pending_quota_safety(id);
                }
                return;
            }
            let now = sc_core::now();
            let outcome = store.apply_quota_safety_net(id, &job, me.continues(id), &windows, now);
            me.quota_note(id, job.provider, outcome, now);
            drop(runs);
            // Skicka sessionslistan så att även äldre mobilklienter ser att chatten är ledig.
            let _ = me.tx.send(me.sessions_msg());
        });
    }

    /// Gör om kvotsäkerhetsnät som avbröts av en omstart innan kvotläsningen hann bli klar.
    pub(super) fn resume_pending_quota_safety_nets(self: &Arc<Self>) {
        if self.stopping.load(Ordering::SeqCst) {
            return;
        }
        let Some(store) = self.store() else {
            return;
        };
        let pending = store.all_pending_quota_safety().unwrap_or_default();
        for (id, job) in pending {
            let runs = self.runs.lock().unwrap();
            let deleted = self.log.lock().unwrap().is_deleted(id)
                || store.session_deleted(id).unwrap_or(false);
            if deleted {
                let _ = store.clear_pending_quota_safety(id);
                continue;
            }
            if runs.contains_key(&id) {
                continue;
            }
            let expected_gen = self.wakeup_gen_of(id);
            drop(runs);
            self.spawn_quota_safety_net(id, expected_gen, job);
        }
    }

    /// Kör förfallna väckningar för huvudchattar som ägs av den här daemonen.
    pub fn poll_wakeups(self: &Arc<Self>) {
        self.poll_wakeups_at(sc_core::now());
    }

    pub fn poll_wakeups_at(self: &Arc<Self>, now: i64) {
        if self.updater.restarting() {
            return;
        }
        if self.stopping.load(Ordering::SeqCst) {
            return;
        }
        let Some(store) = self.store() else {
            return;
        };
        let _ = store.release_stale_wakeups(now.saturating_sub(STALE_CLAIM_SECS));
        for (id, job) in store.claim_due_quota_retries(now).unwrap_or_default() {
            if !self.runs.lock().unwrap().contains_key(&id) {
                self.spawn_quota_safety_net(id, self.wakeup_gen_of(id), job);
            }
        }
        let due = store.due_wakeups(now).unwrap_or_default();
        for w in due {
            if self.stopping.load(Ordering::SeqCst) {
                return;
            }
            let id = w.session_id;
            let mut runs = self.runs.lock().unwrap();
            if self.updater.restarting() {
                return;
            }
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
                    self.bump_wakeup_gen(id);
                    let _ = store.clear_quota_state(id);
                    if let Err(e) = self.hand_over_queued(&runs, id) {
                        eprintln!("Queue: {e}");
                    }
                    drop(runs);
                    // Väntetiden vid chatten ska försvinna.
                    let _ = self.tx.send(self.sessions_msg());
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
