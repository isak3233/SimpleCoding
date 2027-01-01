//! Schemalagda väckningar (`resume_later`) och kvotsäkerhetsnätet för lokala chattar i appen.

use super::*;
use sc_core::LimitWindow;
use sc_core::wakeup::{
    MAX_START_ATTEMPTS, QUOTA_PROBE_LEASE_SECS, QuotaResumeOutcome, STALE_CLAIM_SECS, format_clock,
    quota_notice, quota_resume_at, relevant_windows, resume_prompt, retry_backoff_secs,
};
use sc_store::{PendingQuotaSafety, Wakeup};
use std::sync::Arc;
use std::sync::atomic::{AtomicUsize, Ordering};

pub(crate) const HOST: &str = "app";

/// Visas vid reglaget när VM:ens agenttjänst inte känner till det.
pub(crate) const NO_CONTINUE: &str = "Update the agent service on the VM to use this.";

/// Håller räknaren över pågående kvotavläsningar uppe tills UI-tråden har sparat resultatet.
struct QuotaProbeGuard(Arc<AtomicUsize>);

impl QuotaProbeGuard {
    fn new(counter: &Arc<AtomicUsize>) -> Self {
        counter.fetch_add(1, Ordering::AcqRel);
        Self(Arc::clone(counter))
    }
}

impl Drop for QuotaProbeGuard {
    fn drop(&mut self) {
        self.0.fetch_sub(1, Ordering::AcqRel);
    }
}

impl App {
    pub(crate) fn wakeup_gen_of(&self, id: Uuid) -> u64 {
        self.wakeup_gen.get(&id).copied().unwrap_or(0)
    }

    pub(crate) fn bump_wakeup_gen(&mut self, id: Uuid) {
        let entry = self.wakeup_gen.entry(id).or_insert(0);
        *entry = entry.wrapping_add(1);
    }

    /// Användaren skrev i en lokal chat: avboka väckning och nollställ kvoträknaren.
    pub(crate) fn user_intervened_local(&mut self, id: Uuid) {
        self.bump_wakeup_gen(id);
        let _ = self.store.cancel_wakeup(id);
        let _ = self.store.clear_quota_state(id);
        let _ = self.store.set_auto_quota_streak(id, 0);
    }

    /// Användaren stoppade, bytte agent, rensade eller tog bort en lokal chat: avboka
    /// eventuell väckning och återställ kvotläget.
    pub(crate) fn cancel_local_wakeup(&mut self, id: Uuid) {
        self.bump_wakeup_gen(id);
        let _ = self.store.cancel_wakeup(id);
        let _ = self.store.clear_quota_state(id);
        let _ = self.store.set_auto_quota_streak(id, 0);
        if let Some(t) = self.transcripts.get_mut(&id) {
            t.quota_hit = false;
        }
        self.show_footer();
    }

    /// Avbokar eventuell väntande väckning för chatten (lokalt eller på VM:en).
    pub(crate) fn cancel_wakeup_for_chat(&mut self, id: Uuid) {
        if let Some(vm) = self.vm_of(id) {
            // `wakeup_only: true` rör varken pågående tur eller hjälpagenter.
            crate::remote::queue_request(
                self,
                &vm,
                sc_core::protocol::ClientMsg::Cancel {
                    session_id: id,
                    wakeup_only: true,
                },
            );
        } else {
            self.cancel_local_wakeup(id);
        }
    }

    /// Kör förfallna väckningar för lokala huvudchattar som ägs av appen.
    pub fn poll_wakeups(&mut self) {
        self.poll_wakeups_at(sc_core::now());
    }

    /// Levererar klara hjälparrapporter till lokala huvudchattar som ägs av appen.
    pub fn poll_helper_reports(&mut self) {
        self.poll_helper_reports_at(sc_core::now());
    }

    /// Står chatten stoppad på kvotfel (väntar på kvotavläsning, återställning, tak eller byte)?
    pub(crate) fn is_quota_stopped(&self, id: Uuid) -> bool {
        self.transcripts.get(&id).is_some_and(|t| t.quota_hit)
            || self.store.quota_stop(id).ok().flatten().is_some()
            || self.store.pending_quota_safety(id).ok().flatten().is_some()
            || self.store.auto_quota_streak(id) >= sc_core::wakeup::MAX_CONSECUTIVE_AUTO_QUOTA
    }

    /// Väntar chatten på svar på en fråga eller en plan? En automatisk tur skulle ta bort den.
    fn awaits_answer(&self, id: Uuid) -> bool {
        self.flows.contains_key(&id) || self.plan_ready(id)
    }

    /// Finns det klara hjälparrapporter som kan levereras senast vid `until`?
    /// Kvotstoppade chattar räknas inte, så att en gömd app inte blir kvar i bakgrunden.
    pub(crate) fn has_deliverable_helper_reports(&self, until: i64) -> bool {
        match self.store.has_task_reports() {
            Ok(false) => return false,
            Err(_) => return true,
            Ok(true) => {}
        }
        let Ok(due) = self.store.due_task_reports(until) else {
            return true;
        };
        due.into_iter().any(|(id, _)| {
            if self.store.session_deleted(id).unwrap_or(false) {
                return false;
            }
            if self.parent_of(id).is_some() || self.store.task(id).ok().flatten().is_some() {
                return false;
            }
            let Some(session) = self.session(id) else {
                return false;
            };
            session.parent.is_none()
                && session.target == Target::Local
                && !self.is_quota_stopped(id)
                && !self.awaits_answer(id)
        })
    }

    pub(crate) fn poll_helper_reports_at(&mut self, now: i64) {
        if !self.store.has_task_reports().unwrap_or(false) {
            return;
        }
        let due = self.store.due_task_reports(now).unwrap_or_default();
        for (id, tasks) in due {
            if self.store.session_deleted(id).unwrap_or(false) {
                let _ = self.store.clear_task_reports(id);
                self.report_attempts.remove(&id);
                continue;
            }
            if self.parent_of(id).is_some() || self.store.task(id).ok().flatten().is_some() {
                let _ = self.store.clear_task_reports(id);
                self.report_attempts.remove(&id);
                continue;
            }
            let Some(session) = self.session(id).cloned() else {
                continue;
            };
            if session.parent.is_some() {
                let _ = self.store.clear_task_reports(id);
                self.report_attempts.remove(&id);
                continue;
            }
            // VM-chattar sköts av daemonen på VM:en, aldrig lokalt av appen.
            if session.target != Target::Local {
                continue;
            }
            // Vänta tills chatten är ledig. En kö utan pågående tur är pausad och hindrar inget.
            if self.runs.contains_key(&id) || self.restart.contains_key(&id) {
                continue;
            }
            // Kvotstoppade chattar, och de som ställt en fråga, behåller sina rapporter.
            self.detect_questions(id);
            if self.is_quota_stopped(id) || self.awaits_answer(id) {
                continue;
            }
            self.start_helper_report_turn(&session, &tasks, now);
        }
    }

    /// Finns det någon väntande väckning i databasen som den här appen kommer att köra?
    pub(crate) fn has_pending_local_wakeup(&self) -> bool {
        self.local_wakeup_by(i64::MAX)
    }
    pub(crate) fn local_wakeup_by(&self, until: i64) -> bool {
        let Ok(wakeups) = self.store.due_wakeups(until) else {
            return true;
        };
        let Ok(retries) = self.store.all_pending_quota_safety() else {
            return true;
        };
        let mut ids = wakeups.into_iter().map(|w| w.session_id).chain(
            retries
                .into_iter()
                .filter(|(_, r)| r.next_at <= until)
                .map(|(id, _)| id),
        );
        ids.any(|id| {
            if self.store.session_deleted(id).unwrap_or(false) {
                return false;
            }
            if self.parent_of(id).is_some() || self.store.task(id).ok().flatten().is_some() {
                return false;
            }
            let Some(session) = self.session(id) else {
                return false;
            };
            session.parent.is_none() && session.target == Target::Local
        })
    }

    pub(crate) fn poll_wakeups_at(&mut self, now: i64) {
        let _ = self
            .store
            .release_stale_wakeups(now.saturating_sub(STALE_CLAIM_SECS));
        self.run_quota_retries(now);
        let due = self.store.due_wakeups(now).unwrap_or_default();
        for w in due {
            let id = w.session_id;
            if self.store.session_deleted(id).unwrap_or(false) {
                let _ = self.store.cancel_wakeup(id);
                continue;
            }
            if self.parent_of(id).is_some() || self.store.task(id).ok().flatten().is_some() {
                let _ = self.store.cancel_wakeup(id);
                continue;
            }
            let Some(session) = self.session(id).cloned() else {
                continue;
            };
            if session.parent.is_some() {
                let _ = self.store.cancel_wakeup(id);
                continue;
            }
            // VM-chattar väcks av daemonen på VM:en, aldrig lokalt av appen.
            if session.target != Target::Local {
                continue;
            }
            // Vänta tills chatten är ledig.
            if self.runs.contains_key(&id) {
                continue;
            }
            let Ok(Some(claimed)) = self.store.claim_wakeup(id, HOST, now) else {
                continue;
            };
            self.start_wakeup_turn(&session, &claimed, now);
        }
        self.show_footer();
    }

    /// Kvotavläsningar vars tid är inne: nya försök, och de som en omstart avbröt.
    fn run_quota_retries(&mut self, now: i64) {
        let due = self.store.claim_due_quota_retries(now).unwrap_or_default();
        for (id, job) in due {
            let main = self
                .session(id)
                .is_some_and(|s| s.parent.is_none() && s.target == Target::Local);
            if !main {
                let _ = self.store.clear_pending_quota_safety(id);
            } else if !self.runs.contains_key(&id) {
                self.check_quota(id, self.wakeup_gen_of(id), job);
            }
        }
    }

    /// Gemensam start av en automatisk lokal tur (schemalagd väckning eller hjälparrapport).
    /// Anroparen ansvarar för att slutföra väckningen/rapporten och eventuell kvotstatus.
    /// Med `keep_paused` behålls en redan pausad kö pausad (som för hjälparrapporter).
    fn start_auto_turn(
        &mut self,
        session: &Session,
        shown: String,
        sender: sc_core::Sender,
        auto_resume: bool,
        keep_paused: bool,
    ) -> Result<(), String> {
        let id = session.id;
        let prompt = if session.conversation_id.is_none() {
            chat::with_history(&self.transcript(id).items, &shown, 12_000)
        } else {
            shown.clone()
        };
        let workflow = session
            .workflow
            .as_deref()
            .and_then(|w| self.workflow_for(session, w));
        let mut spec = crate::relay::turn(
            session,
            prompt,
            crate::workflow::instructions(workflow.as_ref()),
        );
        // Okänd ursprungsflagga behandlas strikt så att en automatisk tur aldrig får fler rättigheter.
        let from_phone = self.store.last_turn_from_phone(id).unwrap_or(true);
        if from_phone && !self.config.allow_phone_yolo {
            spec.yolo = false;
        }
        if from_phone && !self.config.allow_phone_approvals && spec.mode == RunMode::Auto {
            spec.mode = RunMode::Manual;
        }
        let yolo = spec.yolo;
        let mode = spec.mode;
        let fresh = spec.resume.is_none();
        let learns = (
            fresh && spec.model.is_none(),
            fresh && spec.effort.is_none(),
        );
        let (ctl, bridge_lease) = self.start_local(spec, from_phone)?;
        // Kedjade automatiska turer behåller samma telefonbegränsning.
        let _ = self.store.set_last_turn_from_phone(id, from_phone);
        self.flows.remove(&id);
        self.plan_done.remove(&id);
        self.presence.remove(&id);
        let clear = self.transcript(id).approvals.card().is_some();
        let m = self
            .transcript(id)
            .prompt_from(None, &shown, sender.clone());
        if clear {
            self.save_card(id);
        }
        self.persist(&[m]);
        self.update_session(id, |s| {
            s.status = RunStatus::Running;
            s.archived = false;
        });
        crate::remote::publish(
            self,
            id,
            &RunOutput::Event(AgentEvent::User {
                sender: Some(sender),
                during_work: false,
                text: shown,
            }),
        );
        self.runs.insert(
            id,
            Running {
                ctl,
                yolo,
                mode,
                learns,
                auto_resume,
                quota_gen: None,
                _bridge_lease: bridge_lease,
            },
        );
        if keep_paused {
            if self.queued.get(&id).is_some_and(|q| !q.is_empty()) {
                self.paused_queues.insert(id);
            }
        } else {
            self.paused_queues.remove(&id);
        }
        if !self.paused_queues.contains(&id) {
            self.hand_over(id);
        }
        Ok(())
    }

    /// Visar fel i chatten när en automatisk tur gett upp efter upprepade startförsök.
    fn show_auto_start_error(&mut self, id: Uuid, message: String) {
        let event = AgentEvent::Error {
            quota: false,
            message,
        };
        crate::remote::publish(self, id, &RunOutput::Event(event.clone()));
        crate::remote::publish(self, id, &RunOutput::Exit(RunStatus::Error));
        let msgs = self.transcript(id).apply(&event);
        self.persist(&msgs);
        self.update_session(id, |s| s.status = RunStatus::Error);
        if self.current == Some(id) {
            self.show_chat();
        }
        self.refresh_sidebar();
    }

    fn start_wakeup_turn(&mut self, session: &Session, wakeup: &Wakeup, now: i64) {
        let id = session.id;
        let shown = resume_prompt(&wakeup.note);
        match self.start_auto_turn(session, shown, sc_core::Sender::App, true, false) {
            Ok(()) => {
                let _ = self.store.complete_wakeup(id, HOST);
                let _ = self.store.clear_quota_state(id);
                self.bump_wakeup_gen(id);
                self.transcript(id).quota_hit = false;
                if self.current == Some(id) {
                    self.show_chat();
                }
                self.refresh_sidebar();
            }
            Err(e) => {
                let backoff = retry_backoff_secs(wakeup.attempts);
                let attempts = self
                    .store
                    .fail_wakeup(id, HOST, now.saturating_add(backoff))
                    .ok()
                    .flatten()
                    .unwrap_or(MAX_START_ATTEMPTS);
                if attempts >= MAX_START_ATTEMPTS {
                    let _ = self.store.cancel_wakeup(id);
                    self.show_auto_start_error(
                        id,
                        format!("Automatic resume failed after {attempts} attempts: {e}"),
                    );
                } else {
                    self.status(format!(
                        "Automatic resume failed (attempt {attempts}), will retry: {e}"
                    ));
                }
            }
        }
    }

    fn start_helper_report_turn(&mut self, session: &Session, tasks: &[sc_core::Task], now: i64) {
        let id = session.id;
        let still_running = self.store.waiting_helpers(id).unwrap_or(0);
        let shown = sc_core::helper_report::prompt(tasks, still_running);
        let task_ids: Vec<Uuid> = tasks.iter().map(|t| t.id).collect();
        let sender = sc_core::Sender::helpers(tasks.iter().map(|t| t.provider));
        match self.start_auto_turn(session, shown, sender, false, true) {
            Ok(()) => {
                let _ = self.store.complete_task_reports(&task_ids);
                self.report_attempts.remove(&id);
                if self.current == Some(id) {
                    self.show_chat();
                }
                self.refresh_sidebar();
            }
            Err(e) => {
                let prior = self.report_attempts.get(&id).copied().unwrap_or(0);
                let backoff = retry_backoff_secs(prior);
                let attempts = self
                    .store
                    .fail_task_reports(&task_ids, now.saturating_add(backoff))
                    .unwrap_or(MAX_START_ATTEMPTS);
                if attempts >= MAX_START_ATTEMPTS {
                    let _ = self.store.complete_task_reports(&task_ids);
                    self.report_attempts.remove(&id);
                    self.show_auto_start_error(
                        id,
                        format!("Could not deliver helper results after {attempts} attempts: {e}"),
                    );
                } else {
                    self.report_attempts.insert(id, attempts);
                    self.status(format!(
                        "Could not deliver helper results (attempt {attempts}), will retry: {e}"
                    ));
                }
            }
        }
    }

    /// Kör kvotsäkerhetsnätet efter att en lokal huvudchatt slutat i kvotfel.
    pub(crate) fn handle_local_quota_exit(
        &mut self,
        id: Uuid,
        epoch: u64,
        turn_limits: Vec<LimitWindow>,
        model: Option<String>,
        auto_resume: bool,
    ) {
        let Some(session) = self.session(id) else {
            return;
        };
        let job = PendingQuotaSafety {
            provider: session.leader,
            auto_resume,
            turn_limits,
            model: model.or_else(|| session.model.clone()),
            attempts: 0,
            next_at: sc_core::now() + QUOTA_PROBE_LEASE_SECS,
        };
        // Sparat innan kvoten läses, så att en omstart gör om det.
        let _ = self.store.set_pending_quota_safety(id, &job);
        self.check_quota(id, epoch, job);
    }

    fn check_quota(&mut self, id: Uuid, epoch: u64, job: PendingQuotaSafety) {
        let provider = job.provider;
        let known = relevant_windows(&job.turn_limits, provider, job.model.as_deref());
        if quota_resume_at(&known, sc_core::now()).is_some() {
            self.finish_local_quota_safety_net(id, epoch, job, Some(known));
            return;
        }
        // Ett extra konto har en egen kvot; den vanliga inloggningens säger inget om den.
        let account = self.session(id).and_then(|s| s.account.clone());
        #[cfg(test)]
        if let Some(probe) = self.quota_probe.clone() {
            // Testets läsare står för den vanliga inloggningen; ett konto går inte att läsa.
            let windows = account.is_none().then(|| probe(provider)).flatten();
            self.finish_local_quota_safety_net(id, epoch, job, windows);
            return;
        }
        // Kör färsk kvotavläsning på en bakgrundstråd så att UI-tråden aldrig blockeras.
        let guard = QuotaProbeGuard::new(&self.quota_probes);
        std::thread::spawn(move || {
            let reading = match &account {
                Some(account) => sc_adapters::usage::read_account(provider, account),
                None => sc_adapters::usage::probe_one(provider),
            };
            let windows = reading.result.ok().filter(|w| !w.is_empty());
            post(move |app| {
                app.finish_local_quota_safety_net(id, epoch, job, windows);
                drop(guard);
            });
        });
    }

    pub(crate) fn finish_local_quota_safety_net(
        &mut self,
        id: Uuid,
        epoch: u64,
        job: PendingQuotaSafety,
        probed: Option<Vec<LimitWindow>>,
    ) {
        if self.wakeup_gen_of(id) != epoch || self.runs.contains_key(&id) {
            return;
        }
        let Some((enabled, account)) = self
            .session(id)
            .map(|s| (s.continue_on_reset, s.account.clone()))
        else {
            return;
        };
        let account = account.as_deref();
        // Har användaren gjort något sedan dess är markören borttagen.
        if self.store.pending_quota_safety(id).ok().flatten().is_none() {
            return;
        }
        if let Some(windows) = &probed
            && !windows.is_empty()
        {
            crate::usage::save_limits(self, job.provider, &Target::Local, account, windows.clone());
        }
        let windows = probed
            .filter(|w| !w.is_empty())
            .or_else(|| {
                crate::usage::limits(self, job.provider, &Target::Local, account).map(|s| s.windows)
            })
            .unwrap_or_default();
        let now = sc_core::now();
        let outcome = self
            .store
            .apply_quota_safety_net(id, &job, enabled, &windows, now);
        self.quota_note(id, outcome, now);
    }

    fn quota_note(&mut self, id: Uuid, outcome: QuotaResumeOutcome, now: i64) {
        let notice = quota_notice(outcome, now);
        self.info(id, &notice);
        crate::remote::publish(
            self,
            id,
            &RunOutput::Event(AgentEvent::Text { text: notice }),
        );
        self.show_footer();
    }

    // ---- "Continue when usage resets" ----

    pub fn continue_toggled(&mut self, on: bool) {
        if let Some(id) = self.current {
            self.set_continue_on_reset(id, on);
        }
    }

    pub(crate) fn set_continue_on_reset(&mut self, id: Uuid, on: bool) {
        let Some(session) = self.session(id).cloned() else {
            return;
        };
        if session.parent.is_some() {
            self.status("Not available in a helper chat.");
            return;
        }
        if !self.continue_supported(&session) {
            self.status(NO_CONTINUE);
            self.show_footer();
            return;
        }
        let _ = self.store.set_continue_default(on);
        if session.continue_on_reset == on {
            self.show_footer();
            return;
        }
        self.update_session(id, |s| s.continue_on_reset = on);
        match &session.target {
            Target::Remote { name } => crate::remote::continue_changed(self, name, id),
            Target::Local if !on => {
                if let Err(e) = self.store.continue_turned_off(id) {
                    self.status(e.to_string());
                }
            }
            Target::Local => {
                let now = sc_core::now();
                if !self.runs.contains_key(&id)
                    && let Some(outcome) = self.store.continue_turned_on(id, now)
                {
                    self.quota_note(id, outcome, now);
                    self.run_quota_retries(now);
                }
            }
        }
        self.show_footer();
        self.refresh_sidebar();
        crate::remote::refresh_relay(self);
    }

    /// Kan chattens värd fortsätta av sig själv? En äldre agenttjänst på en VM kan inte.
    pub(crate) fn continue_supported(&self, session: &Session) -> bool {
        match &session.target {
            Target::Local => true,
            Target::Remote { name } => self.remote.supports_continue(name, session.id),
        }
    }

    /// Texten vid reglaget: när en väntande väckning startar chatten.
    pub(crate) fn continue_note(&self, session: &Session) -> String {
        if !self.continue_supported(session) {
            return NO_CONTINUE.into();
        }
        let id = session.id;
        let wake_at = match &session.target {
            Target::Local => self.store.wakeup(id).ok().flatten().map(|w| w.wake_at),
            Target::Remote { name } => self
                .remote
                .remote_session_info(name, id)
                .and_then(|i| i.wakeup_at),
        };
        let now = sc_core::now();
        match wake_at {
            Some(at) if at <= now => "Continuing now…".into(),
            Some(at) => format!("Continues at {}", format_clock(at, now)),
            None if self
                .store
                .pending_quota_safety(id)
                .ok()
                .flatten()
                .is_some_and(|job| job.attempts > 0) =>
            {
                "Checking when usage resets…".into()
            }
            None => String::new(),
        }
    }
}
