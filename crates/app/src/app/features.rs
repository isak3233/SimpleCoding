//! Funktioner från v0.4: kommandon, kö, frågeflöde, sidoagent, arkiv, effort, workflows,
//! projektborttagning, kontext och kvot i sidfoten.

use super::*;
use crate::commands::Command;
use crate::questions::{self, Flow};
use crate::{CommandHint, QuestionOption, QuestionView, side, usage, workflow};
use sc_core::queue::COMPACT_PROMPT;

/// Titeln på markören som `/clear` lägger in. Allt före den döljs och skickas inte.
pub const CLEAR: &str = crate::chat::CLEAR_TITLE;
/// Titeln på sammanfattningen som `/compact` lägger in efter markören.
pub const SUMMARY: &str = crate::chat::SUMMARY_TITLE;

impl App {
    // ---- Kö ----

    pub(crate) fn queue(&mut self, id: Uuid, text: String) {
        self.enqueue(id, text, sc_core::queue::Source::User);
    }
    pub(crate) fn enqueue(&mut self, id: Uuid, text: String, source: sc_core::queue::Source) {
        self.enqueue_from(id, text, source, false);
    }
    pub(crate) fn enqueue_from(
        &mut self,
        id: Uuid,
        text: String,
        source: sc_core::queue::Source,
        phone: bool,
    ) {
        self.enqueue_from_with_attachments(id, text, source, phone, Vec::new());
    }

    pub(crate) fn enqueue_from_with_attachments(
        &mut self,
        id: Uuid,
        text: String,
        source: sc_core::queue::Source,
        phone: bool,
        attachments: Vec<sc_core::protocol::ImageAttachment>,
    ) {
        if text.trim().is_empty() && attachments.is_empty() {
            return;
        }
        if let Some(Target::Remote { name }) = self.session(id).map(|s| s.target.clone()) {
            // En äldre daemon skulle köra meddelandet med de gamla inställningarna.
            if crate::remote::settings_refused(self, &name, id) {
                let note = format!("{} Not queued: {text}", crate::remote::NO_SETTINGS);
                self.info(id, &note);
                return;
            }
            if self.session(id).is_some_and(|s| s.mode == RunMode::Plan) {
                // En äldre daemon skulle köra det köade meddelandet på riktigt.
                if crate::remote::lacks_plan(self, &name) {
                    let note = format!("{} Not queued: {text}", crate::remote::NO_PLAN);
                    self.info(id, &note);
                    return;
                }
                // Ett tidigare byte kan ha skett utan anslutning.
                self.send_mode(id);
            }
            crate::remote::queue_add_with_attachments(self, &name, id, text, source, attachments);
            self.show_extras();
            return;
        }
        let text = if attachments.is_empty() {
            text
        } else {
            match sc_core::attachments::save_attachments(id, &attachments) {
                Ok(paths) => {
                    let list = paths
                        .iter()
                        .map(|p| format!("- {}", p.display()))
                        .collect::<Vec<_>>()
                        .join("\n");
                    if text.trim().is_empty() {
                        format!("[Attached image(s):\n{list}]")
                    } else {
                        format!("[Attached image(s):\n{list}]\n\n{text}")
                    }
                }
                Err(e) => {
                    self.status(e);
                    return;
                }
            }
        };
        if source == sc_core::queue::Source::User {
            self.paused_queues.remove(&id);
            if self.parent_of(id).is_none() {
                self.user_intervened_local(id);
            }
        }
        let q = self.queued.entry(id).or_default();
        let key = q.add(text, source);
        if phone {
            q.mark_from_phone(key);
        }
        self.save_queue(id);
        if !self.runs.contains_key(&id) {
            if !self.paused_queues.contains(&id)
                && self
                    .session(id)
                    .is_some_and(|s| s.status != RunStatus::Cancelled)
                && !self.transcript(id).quota_hit
            {
                self.advance(id)
            }
        } else {
            self.hand_over(id);
        }
        self.show_extras();
    }
    /// Lägger in köade meddelanden i Claudes pågående tur på den här datorn. De står kvar i
    /// kön tills `RunOutput::Delivered`. VM-chattarnas kö sköter daemonen.
    pub(crate) fn hand_over(&mut self, id: Uuid) {
        // En /compact-tur sammanfattar bara; det som lades in där skulle försvinna med den.
        // En pausad kö får inte heller lämnas in förrän användaren agerar.
        if self.compacting.contains(&id) || self.paused_queues.contains(&id) {
            return;
        }
        let Some(s) = self.session(id).filter(|s| s.leader == Provider::Claude) else {
            return;
        };
        let (plan_chosen, full_access) = (s.mode == RunMode::Plan, s.yolo);
        let Some(run) = self.runs.get(&id) else {
            return;
        };
        let RunCtl::Local(handle) = &run.ctl else {
            return;
        };
        // Valdes plan-läge efter att turen startade får texten inte in i den, för
        // turen får ändra filer. Den väntar och startar en plan-tur.
        if plan_chosen && run.mode != RunMode::Plan {
            return;
        }
        let phone = (!(full_access || run.yolo) || self.config.allow_phone_yolo)
            && crate::relay::may_inject(
                run.yolo,
                handle.has_allowed() || run.mode == RunMode::Auto,
                self.config.allow_phone_approvals,
            );
        let full_access = full_access || run.yolo;
        let denied = if full_access {
            self.drop_limited(id)
        } else {
            false
        };
        let Some(run) = self.runs.get(&id) else {
            return;
        };
        let RunCtl::Local(handle) = &run.ctl else {
            return;
        };
        let Some(q) = self.queued.get_mut(&id) else {
            return;
        };
        let mut changed = denied;
        for m in &mut q.0 {
            if m.sent || (m.from_phone && !phone) {
                continue;
            }
            if !handle.inject_queued(m.id, &m.text_during_work()) {
                break;
            }
            m.sent = true;
            changed = true;
        }
        if changed {
            self.save_queue(id);
            self.show_extras();
        }
    }
    /// Drops what chats without Full access queued for a chat that has it, and tells their
    /// waiters. What a turn already holds cannot be taken back. The caller saves the queue.
    fn drop_limited(&mut self, id: Uuid) -> bool {
        let Some(q) = self.queued.get_mut(&id) else {
            return false;
        };
        let denied = q.drop_no_full_access();
        for &item in &denied {
            crate::chat_link::notify_queued_access_denied(self, id, item);
        }
        !denied.is_empty()
    }
    /// Turen har läst meddelandet: nu lämnar det kön och syns i chatten.
    pub(crate) fn delivered(&mut self, id: Uuid, key: Uuid) {
        let Some(m) = self.queued.get_mut(&id).and_then(|q| q.remove(key)) else {
            return;
        };
        if m.from_phone && self.vm_of(id).is_none() && self.parent_of(id).is_none() {
            let _ = self.store.set_last_turn_from_phone(id, true);
        }
        if self.queued.get(&id).is_none_or(|q| q.is_empty()) {
            self.paused_queues.remove(&id);
        }
        self.save_queue(id);
        // Den som väntar på svaret följer turen från hit.
        let (before_msg_count, open_assistant_offset) = {
            let items = &self.transcript(id).items;
            let open = items
                .iter()
                .rposition(|i| i.msg.title != sc_core::queue::DURING_WORK)
                .and_then(|idx| {
                    let item = &items[idx];
                    (item.open && item.msg.role == Role::Assistant)
                        .then_some((idx, item.msg.body.len()))
                });
            (items.len(), open)
        };
        crate::chat_link::mark_queued_started(
            self,
            id,
            key,
            before_msg_count,
            open_assistant_offset,
        );
        self.on_output(
            id,
            RunOutput::Event(AgentEvent::User {
                text: m.text,
                during_work: true,
            }),
        );
        self.show_extras();
    }
    /// Turen är slut. Det den inte bekräftat går med nästa.
    pub(crate) fn unsend(&mut self, id: Uuid) {
        if self.vm_of(id).is_none()
            && self
                .queued
                .get_mut(&id)
                .is_some_and(sc_core::queue::Queue::reset_sent)
        {
            self.save_queue(id);
        }
    }
    /// Telefonen startar en tur, eller ställer texten i kön om agenten arbetar.
    #[allow(dead_code)]
    pub(crate) fn send_from_phone(&mut self, id: Uuid, text: String) {
        self.send_from_phone_with_attachments(id, text, Vec::new());
    }

    pub(crate) fn send_from_phone_with_attachments(
        &mut self,
        id: Uuid,
        text: String,
        attachments: Vec<sc_core::protocol::ImageAttachment>,
    ) {
        let names = attachments
            .iter()
            .map(|a| a.name.as_str())
            .collect::<Vec<_>>()
            .join(", ");
        let shown = if attachments.is_empty() {
            text.clone()
        } else if text.trim().is_empty() {
            format!("[Image: {names}]")
        } else {
            format!("[Image: {names}]\n\n{text}")
        };
        let prompt = if !attachments.is_empty() && text.trim().is_empty() {
            "Please inspect the attached image(s).".to_string()
        } else {
            text
        };
        if self.runs.contains_key(&id) {
            self.enqueue_from_with_attachments(
                id,
                prompt,
                sc_core::queue::Source::User,
                true,
                attachments,
            );
        } else {
            self.start_turn_from_with_attachments(id, &prompt, &shown, true, true, attachments);
        }
    }
    /// Turen räknas som telefonens, även om användaren skrev meddelandet.
    pub(crate) fn send_now_from_phone(&mut self, session_id: Uuid, id: Uuid) {
        if let Some(q) = self.queued.get_mut(&session_id) {
            q.mark_from_phone(id);
        }
        self.queue_action(session_id, id, true);
    }
    pub(crate) fn advance(&mut self, id: Uuid) {
        // Inställningarna kan ha ändrats sedan telefonens meddelande ställdes i kön.
        let target_full_access =
            self.session(id).is_some_and(|s| s.yolo) || self.runs_with_full_access(id);
        let phone = self.config.allow_phone_yolo || !target_full_access;
        let had_denied = target_full_access && self.drop_limited(id);
        let taken = {
            let Some(q) = self.queued.get_mut(&id) else {
                return;
            };
            (q.take_sendable_for(phone, target_full_access), q.is_empty())
        };
        if let (Some((i, item)), _) = taken {
            let item_id = item.id;
            let before_msg_count = self.transcript(id).items.len();
            let from_user = item.source == sc_core::queue::Source::User
                && !item.text.starts_with(sc_core::chat_link::INCOMING_PREFIX);
            self.start_turn_from(id, &item.text, &item.text, item.from_phone, from_user);
            if !self.runs.contains_key(&id) {
                self.queued.entry(id).or_default().0.insert(i, item);
                self.paused_queues.insert(id);
                crate::chat_link::notify_queued_failed(self, id, item_id, before_msg_count);
            } else {
                crate::chat_link::mark_queued_started(self, id, item_id, before_msg_count, None);
            }
            self.save_queue(id);
        } else {
            if had_denied {
                self.save_queue(id);
                self.show_extras();
            }
            if !taken.1 {
                self.paused_queues.insert(id);
                self.status(crate::relay::HELD);
                crate::chat_link::notify_queued_paused(self, id);
            } else {
                self.paused_queues.remove(&id);
            }
        }
    }
    pub(crate) fn queue_action(&mut self, session_id: Uuid, id: Uuid, now: bool) {
        use sc_core::protocol::ClientMsg;
        if let Some(Target::Remote { name }) = self.session(session_id).map(|s| s.target.clone()) {
            if !now {
                let sent = |q: &sc_core::queue::Queue| q.0.iter().any(|m| m.id == id && m.sent);
                if self.queued.get(&session_id).is_some_and(sent) {
                    return;
                }
                if let Err(e) = crate::remote::outbox::discard(&self.store, session_id, id) {
                    self.status(e.to_string());
                }
                if let Some(q) = self.queued.get_mut(&session_id) {
                    q.remove(id);
                }
                self.show_extras();
            }
            crate::remote::queue_request(
                self,
                &name,
                if now {
                    ClientMsg::QueueSendNow { session_id, id }
                } else {
                    ClientMsg::QueueRemove { session_id, id }
                },
            );
            return;
        }
        let claude = self
            .session(session_id)
            .is_some_and(|s| s.leader == Provider::Claude);
        let yolo = self.runs_with_full_access(session_id)
            || self.session(session_id).is_some_and(|s| s.yolo);
        let Some(q) = self.queued.get_mut(&session_id) else {
            return;
        };
        let from_phone = q.0.iter().any(|m| m.id == id && m.from_phone);
        // Överlämnat till en tur utan Full access går inte att ta tillbaka.
        let no_full_access =
            q.0.iter()
                .any(|m| m.id == id && m.no_full_access && !m.sent);
        if now && no_full_access && yolo {
            q.remove(id);
            if self.restart.get(&session_id) == Some(&id) {
                self.restart.remove(&session_id);
            }
            crate::chat_link::notify_queued_access_denied(self, session_id, id);
            self.save_queue(session_id);
            self.show_extras();
            self.status("Blocked a queued message from a chat without Full access.");
            return;
        }
        if now && from_phone && yolo && !self.config.allow_phone_yolo {
            self.status(crate::relay::HELD);
            return;
        }
        if !now {
            if q.recall(id) {
                if self.restart.get(&session_id) == Some(&id) {
                    self.restart.remove(&session_id);
                }
                crate::chat_link::notify_queued_removed(self, session_id, id);
            }
            if self.queued.get(&session_id).is_none_or(|q| q.is_empty()) {
                self.paused_queues.remove(&session_id);
            }
        } else {
            self.paused_queues.remove(&session_id);
            if self.parent_of(session_id).is_none() {
                self.user_intervened_local(session_id);
            }
            if !self.runs.contains_key(&session_id) {
                if let Some(q) = self.queued.get_mut(&session_id)
                    && q.force(id)
                {
                    self.advance(session_id);
                }
            } else if claude {
                self.hand_over(session_id);
                // Kunde det inte läggas in står det först i kön.
                if let Some(q) = self.queued.get_mut(&session_id)
                    && q.0
                        .iter()
                        .any(|m| m.id == id && !m.sent && m.source == sc_core::queue::Source::User)
                {
                    q.force(id);
                }
            } else if let Some(q) = self.queued.get_mut(&session_id)
                && q.force(id)
            {
                self.restart.insert(session_id, id);
                self.runs[&session_id].ctl.cancel();
            }
        }
        self.save_queue(session_id);
        self.show_extras();
    }
    /// Kön sparas i databasen, så att den finns kvar om appen startas om.
    pub(crate) fn save_queue(&self, id: Uuid) {
        if self.session(id).is_some_and(|s| s.target != Target::Local) {
            return;
        }
        crate::remote::publish_queue(self, id);
        let q = self.queued.get(&id).filter(|q| !q.is_empty());
        let json = q.map_or(String::new(), |q| {
            serde_json::to_string(q).unwrap_or_default()
        });
        let _ = self.store.set_meta(&format!("queue:{id}"), &json);
    }

    pub(crate) fn load_queues(&mut self) {
        for s in self.sessions.iter().chain(self.helper_sessions.values()) {
            if s.target != Target::Local {
                let outbox = crate::remote::outbox::load(&self.store, s.id);
                if !outbox.is_empty() {
                    self.queued.insert(s.id, outbox);
                }
            } else if let Ok(Some(json)) = self.store.meta(&format!("queue:{}", s.id))
                && let Ok(mut q) =
                    serde_json::from_str::<sc_core::queue::Queue>(&json).or_else(|_| {
                        serde_json::from_str::<Vec<String>>(&json).map(|old| {
                            let mut q = sc_core::queue::Queue::default();
                            for text in old {
                                q.add(text, sc_core::queue::Source::User);
                            }
                            q
                        })
                    })
                && !q.is_empty()
            {
                // Turen som de lämnats till dog med appen: kön förblir pausad tills användaren agerar.
                q.reset_sent();
                self.queued.insert(s.id, q);
                if !self.runs.contains_key(&s.id) {
                    self.paused_queues.insert(s.id);
                }
            }
        }
    }

    /// Efter en tur: /compact, frågor, kö och varning om andra agenter.
    pub(crate) fn after_run(&mut self, id: Uuid, status: RunStatus) {
        if self.compacting.remove(&id) {
            self.finish_compact(id, status);
        }
        self.detect_questions(id);
        let helper = self.parent_of(id).is_some();
        if self.session(id).is_some_and(|s| s.target == Target::Local) {
            let forced = self.restart.remove(&id).is_some();
            let pause =
                (!forced && status == RunStatus::Cancelled) || self.transcript(id).quota_hit;
            let has_queued = self.queued.get(&id).is_some_and(|q| !q.is_empty());
            if !has_queued {
                self.paused_queues.remove(&id);
            } else if pause {
                self.paused_queues.insert(id);
            } else if !self.paused_queues.contains(&id) {
                self.advance(id);
                return;
            }
        } else {
            return;
        }
        if self.queued.get(&id).is_some_and(|q| !q.is_empty()) {
            self.status("Queued messages were kept. Send a message or type /queue to see them.");
            crate::chat_link::notify_queued_paused(self, id);
        }
        if let Some(s) = self.session(id).cloned()
            && !helper
        {
            crate::presence::check(self, &s);
        }
    }

    // ---- Kommandon ----

    pub(crate) fn command(&mut self, cmd: Command) {
        let id = self.current;
        let arg = cmd.arg.trim().to_string();
        match cmd.name.as_str() {
            "/new" => self.new_chat(None),
            "/usage" => crate::usage::open(self),
            "/help" => match id {
                Some(id) => self.info(id, &format!("Commands:\n{}", crate::commands::help())),
                None => self.status("Open a chat to use commands."),
            },
            _ => {
                let Some(id) = id else {
                    self.status("Open a chat first.");
                    return;
                };
                self.chat_command(id, &cmd.name, &arg);
            }
        }
    }

    fn chat_command(&mut self, id: Uuid, name: &str, arg: &str) {
        let running = self.runs.contains_key(&id);
        let Some(session) = self.session(id).cloned() else {
            return;
        };
        match name {
            "/side" | "/workflow" | "/agent" | "/archive" | "/continue"
                if session.parent.is_some() =>
            {
                self.status("Not available in a helper chat.");
            }
            "/clear" | "/compact" | "/agent" | "/model" | "/effort" if running => {
                self.status("Stop the run first, or wait for it to finish.");
            }
            "/clear" => self.clear(id, None),
            "/continue" => {
                let on = match arg.to_lowercase().as_str() {
                    "" => !session.continue_on_reset,
                    "on" => true,
                    "off" => false,
                    _ => {
                        self.status("Use /continue, /continue on or /continue off.");
                        return;
                    }
                };
                if self.continue_supported(&session) {
                    let word = if on { "on" } else { "off" };
                    self.status(format!("Continue when usage resets: {word}."));
                }
                self.set_continue_on_reset(id, on);
            }
            "/compact" => {
                if session.conversation_id.is_none()
                    && !self
                        .transcript(id)
                        .items
                        .iter()
                        .any(|i| i.msg.role == Role::Assistant)
                {
                    self.status("Nothing to compact yet.");
                    return;
                }
                self.compacting.insert(id);
                self.start_turn(id, COMPACT_PROMPT, "/compact");
            }
            "/archive" => self.archive_chat(id, true),
            "/side" if arg.is_empty() => self.status("Write the question or note after /side."),
            "/side" => self.side_note(arg),
            "/context" => {
                let text = usage::context(&self.store, id)
                    .map(|(u, w)| usage::context_label(u, w))
                    .filter(|t| !t.is_empty())
                    .unwrap_or_else(|| "No context data yet. Send a message first.".into());
                self.info(id, &text);
            }
            "/queue" if arg == "clear" => {
                for m in self.queued.get(&id).cloned().unwrap_or_default().0 {
                    self.queue_action(id, m.id, false);
                }
                self.status("Queue cleared.");
                self.show_extras();
            }
            "/queue" => {
                let q = self.queued.get(&id).cloned().unwrap_or_default();
                let text = if q.is_empty() {
                    "No queued messages. While the agent works, press Enter to queue a message."
                        .to_string()
                } else {
                    format!(
                        "Queued messages (/queue clear to drop):\n{}",
                        q.0.iter()
                            .map(|m| format!("- {}: {}", m.badge(), title_from(&m.text)))
                            .collect::<Vec<_>>()
                            .join("\n")
                    )
                };
                self.info(id, &text);
            }
            "/model" => {
                self.model_edited(arg);
                self.show_toolbar();
                self.status(if arg.is_empty() {
                    "Model: Default".to_string()
                } else {
                    format!("Model: {arg}")
                });
            }
            "/effort" => {
                let levels = self
                    .catalog
                    .efforts_for(session.leader, session.model.as_deref());
                let effort = arg.to_lowercase();
                if effort.is_empty() || effort == "default" {
                    self.set_effort(id, None);
                } else if levels.is_empty() {
                    let model_name = session
                        .model
                        .as_deref()
                        .map(|m| sc_core::models::display_name(self.catalog.get(session.leader), m))
                        .unwrap_or_else(|| session.leader.label().to_string());
                    self.status(format!("{model_name} does not support reasoning effort."));
                } else if levels.iter().any(|l| l == &effort) {
                    self.set_effort(id, Some(effort));
                } else {
                    self.status(format!(
                        "{} supports: default, {}",
                        session.leader.label(),
                        levels.join(", ")
                    ));
                }
            }
            "/mode" => self.mode_command(id, arg),
            "/plan" => self.plan_command(id, arg),
            "/workflow" => {
                let want = arg.to_lowercase();
                if want.is_empty() || want == "none" || want == "off" {
                    self.set_workflow(id, None);
                    return;
                }
                let found = self
                    .workflows
                    .iter()
                    .find(|w| w.id.to_lowercase() == want || w.name.to_lowercase() == want)
                    .map(|w| w.id.clone());
                match found {
                    Some(w) => self.set_workflow(id, Some(w)),
                    None => self.status(format!(
                        "No workflow named {arg}. Available: {}",
                        self.workflows
                            .iter()
                            .map(|w| w.id.as_str())
                            .collect::<Vec<_>>()
                            .join(", ")
                    )),
                }
            }
            "/agent" => {
                let want = arg.to_lowercase();
                match Provider::ALL.iter().find(|p| {
                    p.id() == want || p.program() == want || p.label().to_lowercase() == want
                }) {
                    Some(p) if !self.config.is_provider_enabled(*p) => {
                        self.status(format!(
                            "{} is removed. Pick '+ Add {}' in the agent menu to enable it again.",
                            p.label(),
                            p.label()
                        ));
                    }
                    Some(p) => {
                        let idx = self
                            .account_slots
                            .iter()
                            .position(|c| matches!(c, LeaderChoice::Active(x, None) if x == p))
                            .unwrap_or(0);
                        self.leader_changed(idx);
                    }
                    None => self.status("Use /agent claude, /agent codex or /agent antigravity."),
                }
            }
            _ => self.status(format!("Unknown command {name}. Type /help.")),
        }
    }

    /// Nollställer kontexten. Äldre inlägg döljs men finns kvar i databasen.
    pub(crate) fn clear(&mut self, id: Uuid, summary: Option<String>) {
        self.cancel_wakeup_for_chat(id);
        self.controls.stop(id);
        self.plan_done.remove(&id);
        self.update_session(id, |s| s.conversation_id = None);
        let mut msgs = vec![Message::new(
            id,
            Role::Info,
            CLEAR,
            "Context cleared. The agent starts fresh from here.",
        )];
        if let Some(text) = summary {
            msgs.push(Message::new(id, Role::Info, SUMMARY, &text));
        }
        // Strikt stigande tid så att markören hamnar efter allt annat.
        let last = self
            .transcript(id)
            .items
            .last()
            .map_or(0, |i| i.msg.created_at);
        for (n, m) in msgs.iter_mut().enumerate() {
            m.created_at = m.created_at.max(last + 1 + n as i64);
        }
        self.persist(&msgs);
        self.transcripts.remove(&id);
        self.flows.remove(&id);
        usage::clear_context(&self.store, id);
        if self.current == Some(id) {
            self.chat_model.set_vec(Vec::new());
            self.transcript(id).dirty_from = 0;
            self.show_chat();
        }
        self.status(if msgs.len() > 1 {
            "Compacted: the summary is sent with your next message."
        } else {
            "Context cleared."
        });
    }

    fn finish_compact(&mut self, id: Uuid, status: RunStatus) {
        let summary = self
            .transcript(id)
            .items
            .iter()
            .rev()
            .find(|i| i.msg.role == Role::Assistant)
            .map(|i| i.msg.body.trim().to_string())
            .filter(|s| !s.is_empty());
        match (status, summary) {
            (RunStatus::Done, Some(summary)) => self.clear(id, Some(summary)),
            _ => self.status("Compact failed; the chat was not cleared."),
        }
    }

    // ---- Frågeflöde ----

    /// Startar ett frågeflöde om det sista svaret innehåller frågor.
    pub(crate) fn detect_questions(&mut self, id: Uuid) {
        if self.flows.contains_key(&id) || self.runs.contains_key(&id) {
            return;
        }
        let last = self
            .transcript(id)
            .items
            .iter()
            .rev()
            .find(|i| i.msg.role != Role::Info)
            .map(|i| i.msg.clone());
        let Some(m) = last.filter(|m| m.role == Role::Assistant) else {
            return;
        };
        if self.dismissed.contains(&m.id) {
            return;
        }
        if let Some(flow) = Flow::new(questions::parse(&m.body)) {
            self.flows.insert(id, flow);
            self.flow_message.insert(id, m.id);
        }
    }

    fn with_flow(&mut self, f: impl FnOnce(&mut Flow) -> bool) {
        let Some(id) = self.current else { return };
        let Some(flow) = self.flows.get_mut(&id) else {
            return;
        };
        if f(flow) {
            self.flow_message.remove(&id);
            let text = flow.answer_text();
            self.flows.remove(&id);
            if self.runs.contains_key(&id) {
                self.queue(id, text);
            } else {
                self.start_turn(id, &text, &text);
            }
            return;
        }
        self.show_extras();
    }

    pub fn question_pick(&mut self, option: usize) {
        self.with_flow(|f| f.pick(option));
    }

    pub fn question_next(&mut self, text: &str) {
        self.with_flow(|f| f.next(text));
    }

    pub fn question_back(&mut self) {
        self.with_flow(|f| {
            f.back();
            false
        });
    }

    pub fn question_recommended(&mut self) {
        self.with_flow(|f| {
            f.recommended();
            true
        });
    }

    pub fn question_dismiss(&mut self) {
        let Some(id) = self.current else { return };
        self.flows.remove(&id);
        if let Some(m) = self.flow_message.remove(&id) {
            self.dismissed.insert(m);
        }
        self.show_extras();
    }

    fn question_view(&self) -> QuestionView {
        let Some((id, flow)) = self
            .current
            .and_then(|id| self.flows.get(&id).map(|flow| (id, flow)))
        else {
            return QuestionView::default();
        };
        let q = flow.current();
        let answer = &flow.answers[flow.index];
        QuestionView {
            active: true,
            key: self
                .flow_message
                .get(&id)
                .map(|m| m.to_string().into())
                .unwrap_or_default(),
            index: flow.index as i32,
            total: flow.questions.len() as i32,
            header: q.header.as_str().into(),
            text: q.text.as_str().into(),
            multi: q.multi,
            options: ModelRc::new(VecModel::from(
                q.options
                    .iter()
                    .enumerate()
                    .map(|(i, o)| QuestionOption {
                        label: o.label.as_str().into(),
                        description: o.description.as_str().into(),
                        recommended: i == 0,
                        picked: if q.multi {
                            flow.picked.contains(&i)
                        } else {
                            *answer == o.label
                        },
                    })
                    .collect::<Vec<_>>(),
            )),
        }
    }

    // ---- Effort och workflow ----

    pub(crate) fn show_effort(&self, p: Provider, model: Option<&str>, effort: Option<&str>) {
        let levels = self.catalog.efforts_for(p, model);
        if levels.is_empty() {
            let names = vec!["Effort: not supported".to_string()];
            if super::view::differs(&self.window.get_effort_names(), &names) {
                self.window.set_effort_names(crate::settings::model(names));
            }
            self.window.set_effort_index(0);
            return;
        }
        let default = match self.default_effort(p) {
            Some(level) => format!("Effort: {level} (default)"),
            None => "Effort: default".into(),
        };
        let names: Vec<String> = std::iter::once(default)
            .chain(levels.iter().map(|l| format!("Effort: {l}")))
            .collect();
        if super::view::differs(&self.window.get_effort_names(), &names) {
            self.window.set_effort_names(crate::settings::model(names));
        }
        let index = effort
            .and_then(|e| levels.iter().position(|l| l == e))
            .map_or(0, |i| i + 1);
        self.window.set_effort_index(index as i32);
    }

    fn set_effort(&mut self, id: Uuid, effort: Option<String>) {
        let label = effort.clone().unwrap_or_else(|| "default".into());
        self.update_session(id, |s| s.effort = effort);
        self.send_settings(id, false);
        self.show_toolbar();
        self.status(format!("Effort: {label}. Applies from the next message."));
    }

    pub fn pick_effort(&mut self, index: usize) {
        let Some(s) = self.current_session().cloned() else {
            return;
        };
        let levels = self.catalog.efforts_for(s.leader, s.model.as_deref());
        let effort = index.checked_sub(1).and_then(|i| levels.get(i)).cloned();
        if effort != s.effort {
            self.set_effort(s.id, effort);
        }
    }

    pub(crate) fn workflow_for(&self, session: &Session, id: &str) -> Option<workflow::Workflow> {
        self.list_workflows(session)
            .into_iter()
            .find(|w| w.id == id)
    }

    fn list_workflows(&self, session: &Session) -> Vec<workflow::Workflow> {
        let project =
            (session.target == Target::Local).then(|| std::path::PathBuf::from(&session.workdir));
        workflow::list(self.wf_global_dir().as_deref(), project.as_deref())
    }

    pub(crate) fn show_workflow(&self, selected: Option<&str>) {
        let names = std::iter::once("No workflow".to_string())
            .chain(
                self.workflows
                    .iter()
                    .map(|w| format!("Workflow: {}", w.name)),
            )
            .chain(["Edit workflows…".to_string()]);
        self.window
            .set_workflow_names(crate::settings::model(names));
        let index = selected
            .and_then(|id| self.workflows.iter().position(|w| w.id == id))
            .map_or(0, |i| i + 1);
        self.window.set_workflow_index(index as i32);
    }

    pub(crate) fn refresh_workflows(&mut self) {
        self.workflows = match self.current_session() {
            Some(s) => self.list_workflows(s),
            None => Vec::new(),
        };
    }

    fn set_workflow(&mut self, id: Uuid, workflow: Option<String>) {
        let name = workflow
            .as_deref()
            .and_then(|w| self.workflows.iter().find(|x| x.id == w))
            .map(|w| w.name.clone());
        self.update_session(id, |s| s.workflow = workflow);
        self.send_settings(id, true);
        self.show_toolbar();
        self.info(
            id,
            &match name {
                Some(n) => format!("Workflow: {n}. The agent follows it from the next message."),
                None => "No workflow from the next message.".into(),
            },
        );
    }

    pub fn pick_workflow(&mut self, index: usize) {
        let Some(s) = self.current_session().cloned() else {
            return;
        };
        if index > self.workflows.len() {
            self.show_workflow(s.workflow.as_deref());
            self.open_workflows();
            return;
        }
        let workflow = index
            .checked_sub(1)
            .and_then(|i| self.workflows.get(i))
            .map(|w| w.id.clone());
        if workflow != s.workflow {
            self.set_workflow(s.id, workflow);
        }
    }

    // ---- Kommandoförslag, frågor, kö, sidoagent och varningar i UI:t ----

    pub fn input_edited(&self, text: &str) {
        let hints: Vec<CommandHint> = crate::commands::hints(text)
            .into_iter()
            .map(|(name, args, description)| CommandHint {
                name: name.into(),
                args: args.into(),
                description: description.into(),
            })
            .collect();
        self.window
            .set_command_hints(ModelRc::new(VecModel::from(hints)));
    }

    /// Allt runt chattfältet som inte är själva transkriptet.
    pub(crate) fn show_extras(&self) {
        let w = &self.window;
        w.set_question(self.question_view());
        let id = self.current;
        let rows: Vec<_> = id
            .and_then(|id| self.queued.get(&id))
            .into_iter()
            .flat_map(|q| &q.0)
            .map(|m| crate::QueueRow {
                key: m.id.to_string().into(),
                badge: m.badge().into(),
                preview: m.preview().into(),
                time: m.time().into(),
                sent: m.sent,
            })
            .collect();
        if !w.get_queue_rows().iter().eq(rows.iter().cloned()) {
            w.set_queue_rows(ModelRc::from(rows.as_slice()));
        }
        w.set_queued_count(
            id.and_then(|id| self.queued.get(&id))
                .map_or(0, |q| q.0.len() as i32),
        );
        w.set_side_running(id.is_some_and(|id| self.side_runs.contains_key(&id)));
        w.set_side_waiting(
            id.and_then(|id| self.side_notes.get(&id))
                .map_or(0, |q| q.len() as i32),
        );
        w.set_presence_warning(
            id.and_then(|id| self.presence.get(&id))
                .cloned()
                .unwrap_or_default()
                .into(),
        );
        self.show_footer();
        self.show_continue();
    }

    pub fn show_footer(&self) {
        let w = &self.window;
        let Some(s) = self.current_session() else {
            w.set_context_label("".into());
            w.set_context_percent(0.0);
            w.set_limits_label("".into());
            w.set_continue_on_reset(false);
            w.set_continue_note("".into());
            return;
        };
        w.set_continue_on_reset(s.continue_on_reset);
        w.set_continue_supported(self.continue_supported(s));
        w.set_continue_note(self.continue_note(s).into());
        let (used, window) = usage::context(&self.store, s.id).unwrap_or((0, 0));
        w.set_context_label(usage::context_label(used, window).into());
        w.set_context_percent(if window > 0 {
            (used as f32 / window as f32).min(1.0)
        } else {
            0.0
        });
        w.set_limits_label(
            usage::limits(self, s.leader, &s.target)
                .map(|l| usage::short_limits(&l.windows))
                .unwrap_or_default()
                .into(),
        );
    }

    pub fn set_presence(&mut self, id: Uuid, text: String) {
        if self.runs.contains_key(&id) {
            return;
        }
        if text.is_empty() {
            self.presence.remove(&id);
        } else {
            self.presence.insert(id, text);
        }
        if self.current == Some(id) {
            self.show_extras();
        }
    }

    pub fn recheck_presence(&mut self) {
        if let Some(s) = self.current_session().cloned() {
            self.presence.remove(&s.id);
            self.show_extras();
            crate::presence::check(self, &s);
        }
    }

    // ---- Sidoagent ----

    pub fn side_note(&mut self, note: &str) {
        let note = note.trim().to_string();
        if note.is_empty() {
            return;
        }
        let Some(id) = self.current else {
            self.status("Open a chat first.");
            return;
        };
        if self.parent_of(id).is_some() {
            self.status("Not available in a helper chat.");
            return;
        }
        self.info(id, &format!("{}{note}", side::NOTE_PREFIX));
        if self.side_runs.contains_key(&id) {
            self.side_notes.entry(id).or_default().push(note);
            self.show_extras();
            return;
        }
        self.start_side(id, &note);
    }

    fn start_side(&mut self, id: Uuid, note: &str) {
        let Some(session) = self.session(id).cloned() else {
            return;
        };
        let transcript = self.transcript(id);
        // Anteckningen står redan i chatten och kommer sist i prompten.
        let own = format!("{}{note}", side::NOTE_PREFIX);
        let own = transcript.items.iter().rposition(|i| i.msg.body == own);
        let lines: Vec<_> = transcript
            .items
            .iter()
            .enumerate()
            .filter(|(at, _)| Some(*at) != own)
            .filter_map(|(_, i)| {
                let body = i.msg.body.as_str();
                match i.msg.role {
                    Role::User => Some((side::USER, body)),
                    Role::Assistant => Some((side::MAIN_AGENT, body)),
                    Role::Info => body
                        .strip_prefix(side::NOTE_PREFIX)
                        .map(|b| (side::TO_SIDE, b))
                        .or_else(|| body.strip_prefix(side::PREFIX).map(|b| (side::SIDE, b))),
                    _ => None,
                }
            })
            .collect();
        let context = side::context(session.leader, lines.into_iter());
        let spec = RunSpec {
            continue_on_reset: None,
            session_id: side::side_id(id),
            provider: session.leader,
            model: side::model(session.leader),
            workdir: session.workdir.clone(),
            prompt: side::prompt(&session.workdir, &session.title, &context, note),
            resume: None,
            yolo: false,
            delegation: false,
            effort: Some(side::EFFORT.into()),
            instructions: None,
            edits_only: true,
            hidden: true,
            mode: RunMode::Manual,
            images: Vec::new(),
            attachments: Vec::new(),
            account: None,
        };
        match self.start_spec(&session.target, spec, false) {
            Ok(ctl) => {
                self.side_runs.insert(
                    id,
                    SideRun {
                        ctl,
                        text: String::new(),
                        denied: false,
                        command: false,
                    },
                );
            }
            Err(e) => self.info(id, &format!("Side agent could not start: {e}")),
        }
        self.show_extras();
    }

    pub(crate) fn on_side_output(&mut self, main: Uuid, out: RunOutput) {
        match out {
            RunOutput::Event(AgentEvent::TextDelta { text }) => {
                if let Some(r) = self.side_runs.get_mut(&main) {
                    r.text.push_str(&text);
                }
            }
            RunOutput::Event(AgentEvent::Text { text }) => {
                if let Some(r) = self.side_runs.get_mut(&main) {
                    r.text = text;
                }
            }
            RunOutput::Event(AgentEvent::ToolCall { name, .. }) => {
                if let Some(r) = self.side_runs.get_mut(&main) {
                    r.command = name == "Bash";
                    r.text.clear();
                }
            }
            RunOutput::Event(AgentEvent::ToolResult {
                is_error: true,
                output,
                ..
            }) if side::permission_denied(&output) => {
                if let Some(r) = self.side_runs.get_mut(&main) {
                    r.denied |= !r.command;
                }
            }
            RunOutput::Event(AgentEvent::Error { message, quota }) => {
                let hint = if quota {
                    " Change the chat's agent to use another quota."
                } else {
                    ""
                };
                self.info(main, &format!("Side agent error: {message}{hint}"));
            }
            RunOutput::Event(AgentEvent::Limits { windows }) => {
                if let Some(s) = self.session(main) {
                    usage::save_limits(self, s.leader, &s.target, windows);
                }
            }
            RunOutput::Event(AgentEvent::Usage {
                input_tokens,
                output_tokens,
                cost_usd,
            }) => {
                if let Some(s) = self.session(main) {
                    let model = side::model(s.leader).unwrap_or_default();
                    let _ = self.store.add_usage(
                        main,
                        s.leader,
                        &model,
                        input_tokens,
                        output_tokens,
                        cost_usd,
                    );
                }
            }
            RunOutput::Event(_) => {}
            RunOutput::Delivered(_) => {}
            RunOutput::Exit(status) => {
                let (text, denied) = self
                    .side_runs
                    .remove(&main)
                    .map(|r| (r.text, r.denied))
                    .unwrap_or_default();
                let reply = side::split_reply(&text);
                if !reply.shown.is_empty() {
                    self.info(main, &format!("{}{}", side::PREFIX, reply.shown));
                } else if status != RunStatus::Done {
                    self.info(main, &format!("Side agent stopped ({}).", status.label()));
                }
                if denied {
                    let hint = match self.session(main).map(|s| s.target.clone()) {
                        Some(Target::Remote { name }) => format!(
                            "The side agent was not allowed to write {}. The daemon on {name} is probably old: Settings → Edit VM → Install or update on VM (when nothing runs there).",
                            side::FILES
                        ),
                        _ => format!("The side agent was not allowed to write {}.", side::FILES),
                    };
                    self.info(main, &hint);
                }
                if status == RunStatus::Done
                    && reply.has_message()
                    && self
                        .session(main)
                        .is_some_and(|s| s.target == Target::Local)
                {
                    self.enqueue(main, side::to_main(&reply), sc_core::queue::Source::Side);
                }
                let next = self.side_notes.get_mut(&main).and_then(|q| {
                    if q.is_empty() {
                        None
                    } else {
                        Some(q.remove(0))
                    }
                });
                if let Some(note) = next {
                    self.start_side(main, &note);
                }
                if self.current == Some(main) {
                    self.show_extras();
                }
            }
        }
    }

    // ---- Arkiv och borttagning ----

    pub fn archive_chat(&mut self, id: Uuid, archived: bool) {
        // Hjälpagenter följer chatten som startade dem.
        if self.parent_of(id).is_some() {
            return;
        }
        let project = self.session(id).map(|s| s.project_id);
        let vm = self.vm_of(id);
        self.update_session(id, |s| s.archived = archived);
        if archived && self.current == Some(id) && !self.show_archived {
            self.current = None;
            match self.next_visible(project) {
                Some(next) => self.select_chat(next),
                None => self.show_chat(),
            }
        }
        self.status(if archived {
            "Chat archived. Show it again with Archived at the bottom of the list."
        } else {
            "Chat restored."
        });
        if let Some(name) = vm {
            crate::remote::queue_request(
                self,
                &name,
                sc_core::protocol::ClientMsg::Archive {
                    session_id: id,
                    archived,
                },
            );
        } else {
            crate::remote::refresh_relay(self);
        }
        self.refresh_sidebar();
    }

    pub fn toggle_archived(&mut self) {
        self.show_archived = !self.show_archived;
        if !self.show_archived && self.current_session().is_some_and(|s| s.archived) {
            self.current = None;
            match self.next_visible(None) {
                Some(next) => self.select_chat(next),
                None => self.show_chat(),
            }
        }
        self.refresh_sidebar();
    }

    pub fn delete_project(&mut self, id: Uuid) {
        if self
            .projects
            .iter()
            .any(|p| p.id == id && sc_core::is_standalone_project(p.id, &p.target))
        {
            self.status("General chats cannot be removed as a project.");
            return;
        }
        let chats: Vec<Uuid> = self
            .sessions
            .iter()
            .filter(|s| s.project_id == id)
            .map(|s| s.id)
            .collect();
        let on_vms: Vec<(String, Uuid)> = chats
            .iter()
            .filter_map(|id| Some((self.vm_of(*id)?, *id)))
            .collect();
        for chat in &chats {
            self.forget_helpers(*chat);
            let _ = crate::remote::outbox::clear(&self.store, *chat);
            if let Some(run) = self.runs.remove(chat) {
                run.ctl.cancel();
            }
            if let Some(run) = self.side_runs.remove(chat) {
                run.ctl.cancel();
            }
            self.controls.stop(*chat);
            self.transcripts.remove(chat);
            self.queued.remove(chat);
            self.paused_queues.remove(chat);
            self.save_queue(*chat);
            self.flows.remove(chat);
            self.chat_waiters.remove(chat);
        }
        if let Err(e) = self.store.delete_project(id) {
            self.status(format!("Could not delete: {e}"));
            return;
        }
        if self.folded_projects.remove(&id) {
            self.save_folded_projects();
        }
        self.new_chats.retain(|id| !chats.contains(id));
        self.projects.retain(|p| p.id != id);
        self.sessions.retain(|s| s.project_id != id);
        if self.selected_project == Some(id) {
            self.selected_project = None;
        }
        if self.current.is_some_and(|c| chats.contains(&c)) {
            self.current = None;
            match self.next_visible(None) {
                Some(next) => self.select_chat(next),
                None => self.show_chat(),
            }
        }
        self.status("Project removed from SimpleCoding. Files in the folder were not touched.");
        let vms: HashSet<&String> = on_vms.iter().map(|(name, _)| name).collect();
        for name in vms {
            let ids: Vec<Uuid> = on_vms
                .iter()
                .filter(|(n, _)| n == name)
                .map(|(_, id)| *id)
                .collect();
            crate::remote::delete_sessions(self, name, &ids);
        }
        self.refresh_sidebar();
    }

    /// Safely opens a clicked link from chat text.
    /// - `http://`, `https://`, and `mailto:` open in the OS browser/mail client.
    /// - Local file links (only for Local chats) open with the OS default handler, or are
    ///   revealed in the file manager if they have an executable extension.
    pub fn open_link(&mut self, url: &str) {
        let trimmed = url.trim();
        if trimmed.is_empty() {
            return;
        }
        let lower = trimmed.to_ascii_lowercase();
        let is_web = lower.starts_with("http://")
            || lower.starts_with("https://")
            || lower.starts_with("mailto:");
        if is_web {
            if let Err(e) = spawn_os_open(trimmed, false) {
                self.status(format!("Could not open link: {e}"));
            }
            return;
        }
        let Some(session) = self.current_session() else {
            return;
        };
        if session.target != Target::Local {
            self.status("File link is on a remote VM and cannot be opened locally.");
            return;
        }
        let Some(path) = sc_core::markdown::parse_file_target(
            trimmed,
            Some(std::path::Path::new(&session.workdir)),
        ) else {
            return;
        };
        if !path.exists() {
            self.status(format!("File not found: {}", path.display()));
            return;
        }
        let ext = path
            .extension()
            .and_then(|s| s.to_str())
            .map(str::to_ascii_lowercase)
            .unwrap_or_default();
        let executable = matches!(
            ext.as_str(),
            "exe" | "bat" | "cmd" | "com" | "ps1" | "vbs" | "msi" | "sh" | "appimage"
        );
        if let Err(e) = spawn_os_open(&path.display().to_string(), executable) {
            self.status(format!("Could not open file: {e}"));
        }
    }
}

fn spawn_os_open(target: &str, reveal_only: bool) -> std::io::Result<()> {
    let mut cmd = if cfg!(windows) {
        let mut c = std::process::Command::new("explorer");
        if reveal_only {
            c.arg(format!("/select,{target}"));
        } else {
            c.arg(target);
        }
        c
    } else if cfg!(target_os = "macos") {
        let mut c = std::process::Command::new("open");
        if reveal_only {
            c.arg("-R");
        }
        c.arg(target);
        c
    } else {
        let mut c = std::process::Command::new("xdg-open");
        let open_target = if reveal_only {
            std::path::Path::new(target)
                .parent()
                .map(|p| p.display().to_string())
                .unwrap_or_else(|| target.to_string())
        } else {
            target.to_string()
        };
        c.arg(open_target);
        c
    };
    sc_adapters::process::clean_env(&mut cmd);
    sc_adapters::process::hide_console(&mut cmd);
    cmd.spawn().map(|_| ())
}
