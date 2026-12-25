//! Schemalagda väckningar (`resume_later`) och kvotsäkerhetsnätet för lokala chattar i appen.

use super::*;
use sc_core::LimitWindow;
use sc_core::wakeup::{
    MAX_CONSECUTIVE_AUTO_QUOTA, MAX_START_ATTEMPTS, QUOTA_SAFETY_NOTE, QuotaResumeOutcome,
    STALE_CLAIM_SECS, quota_notice, quota_resume_at, resume_prompt, retry_backoff_secs,
};
use sc_store::Wakeup;

pub(crate) const HOST: &str = "app";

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
        let _ = self.store.set_auto_quota_streak(id, 0);
    }

    /// Användaren stoppade eller tog bort en lokal chat: avboka eventuell väckning.
    pub(crate) fn cancel_local_wakeup(&mut self, id: Uuid) {
        self.bump_wakeup_gen(id);
        let _ = self.store.cancel_wakeup(id);
    }

    /// Kör förfallna väckningar för lokala huvudchattar som ägs av appen.
    pub fn poll_wakeups(&mut self) {
        self.poll_wakeups_at(sc_core::now());
    }

    pub(crate) fn poll_wakeups_at(&mut self, now: i64) {
        let _ = self
            .store
            .release_stale_wakeups(now.saturating_sub(STALE_CLAIM_SECS));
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
    }

    fn start_wakeup_turn(&mut self, session: &Session, wakeup: &Wakeup, now: i64) {
        let id = session.id;
        let shown = resume_prompt(&wakeup.note);
        let prompt = if session.conversation_id.is_none() {
            chat::with_history(&self.transcript(id).items, &shown, 12_000)
        } else {
            shown.clone()
        };
        let workflow = session
            .workflow
            .as_deref()
            .and_then(|w| self.workflow_for(session, w));
        let spec = crate::relay::turn(
            session,
            prompt,
            crate::workflow::instructions(workflow.as_ref()),
        );
        let mode = spec.mode;
        let fresh = spec.resume.is_none();
        let learns = (
            fresh && spec.model.is_none(),
            fresh && spec.effort.is_none(),
        );
        match self.start_local(spec, false) {
            Ok(ctl) => {
                let _ = self.store.complete_wakeup(id, HOST);
                self.flows.remove(&id);
                self.plan_done.remove(&id);
                self.presence.remove(&id);
                self.transcript(id).quota_hit = false;
                let clear = self.transcript(id).approvals.card().is_some();
                let m = self.transcript(id).prompt(None, &shown);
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
                        during_work: false,
                        text: shown,
                    }),
                );
                self.runs.insert(
                    id,
                    Running {
                        ctl,
                        yolo: session.yolo,
                        mode,
                        learns,
                        auto_resume: true,
                    },
                );
                self.show_chat();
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
                    let event = AgentEvent::Error {
                        quota: false,
                        message: format!("Automatic resume failed after {attempts} attempts: {e}"),
                    };
                    crate::remote::publish(self, id, &RunOutput::Event(event.clone()));
                    crate::remote::publish(self, id, &RunOutput::Exit(RunStatus::Error));
                    let msgs = self.transcript(id).apply(&event);
                    self.persist(&msgs);
                    self.update_session(id, |s| s.status = RunStatus::Error);
                    self.show_chat();
                    self.refresh_sidebar();
                } else {
                    self.status(format!(
                        "Automatic resume failed (attempt {attempts}), will retry: {e}"
                    ));
                }
            }
        }
    }

    /// Kör kvotsäkerhetsnätet efter att en lokal huvudchatt slutat i kvotfel.
    pub(crate) fn handle_local_quota_exit(
        &mut self,
        id: Uuid,
        turn_limits: Vec<LimitWindow>,
        auto_resume: bool,
    ) {
        let Some(session) = self.session(id).cloned() else {
            return;
        };
        let provider = session.leader;
        let epoch = self.wakeup_gen_of(id);
        let now = sc_core::now();
        if quota_resume_at(&turn_limits, now).is_some() {
            self.finish_local_quota_safety_net(id, epoch, provider, Some(turn_limits), auto_resume);
            return;
        }
        // Kör färsk kvotavläsning på en bakgrundstråd så att UI-tråden aldrig blockeras.
        std::thread::spawn(move || {
            let reading = sc_adapters::usage::probe_one(provider);
            let windows = reading.result.ok().filter(|w| !w.is_empty());
            post(move |app| {
                app.finish_local_quota_safety_net(id, epoch, provider, windows, auto_resume);
            });
        });
    }

    pub(crate) fn finish_local_quota_safety_net(
        &mut self,
        id: Uuid,
        epoch: u64,
        provider: Provider,
        probed: Option<Vec<LimitWindow>>,
        auto_resume: bool,
    ) {
        if self.wakeup_gen_of(id) != epoch
            || self.runs.contains_key(&id)
            || self.session(id).is_none()
        {
            return;
        }
        if let Some(windows) = &probed
            && !windows.is_empty()
        {
            crate::usage::save_limits(self, provider, &Target::Local, windows.clone());
        }
        let windows = probed
            .filter(|w| !w.is_empty())
            .or_else(|| crate::usage::limits(self, provider, &Target::Local).map(|s| s.windows))
            .unwrap_or_default();
        let now = sc_core::now();
        let streak = if auto_resume {
            let next = self.store.auto_quota_streak(id).saturating_add(1);
            let _ = self.store.set_auto_quota_streak(id, next);
            next
        } else {
            self.store.auto_quota_streak(id)
        };
        let outcome = if streak >= MAX_CONSECUTIVE_AUTO_QUOTA {
            // Även en väckning som agenten själv lagt, så att meddelandet i chatten stämmer.
            let _ = self.store.cancel_wakeup(id);
            QuotaResumeOutcome::LoopLimitReached
        } else {
            let existing = self.store.wakeup(id).ok().flatten();
            if let Some((reset_at, wake_at)) = quota_resume_at(&windows, now) {
                if let Some(w) = &existing
                    && w.source == "agent"
                    && w.state == "pending"
                    && w.wake_at > reset_at
                {
                    QuotaResumeOutcome::Scheduled(w.wake_at)
                } else {
                    let note = match &existing {
                        Some(w) if w.source == "agent" && w.state == "pending" => {
                            format!("{QUOTA_SAFETY_NOTE}\n\nPrevious handover note:\n{}", w.note)
                        }
                        _ => QUOTA_SAFETY_NOTE.to_string(),
                    };
                    if self
                        .store
                        .set_wakeup(id, wake_at, &note, "quota", now)
                        .is_ok()
                    {
                        QuotaResumeOutcome::Scheduled(wake_at)
                    } else {
                        QuotaResumeOutcome::NoResetTime
                    }
                }
            } else if let Some(w) = existing
                && w.source == "agent"
                && w.state == "pending"
                && w.wake_at > now
            {
                QuotaResumeOutcome::Scheduled(w.wake_at)
            } else {
                QuotaResumeOutcome::NoResetTime
            }
        };
        let notice = quota_notice(outcome, now);
        self.info(id, &notice);
        crate::remote::publish(
            self,
            id,
            &RunOutput::Event(AgentEvent::Text { text: notice }),
        );
    }
}
