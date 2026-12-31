//! Chattens läge, modell och plan, textstorleken och frågan innan en chat tas bort.

use super::*;
use crate::Zoom;
use slint::ComponentHandle;
use std::time::Instant;

const ZOOM_STEPS: [u16; 8] = [80, 90, 100, 110, 125, 150, 175, 200];
const CARRY_OUT: &str = "Carry out the plan.";

/// Nästa steg uppåt (`direction > 0`) eller nedåt. 0 återställer till 100 %.
fn next_zoom(current: u16, direction: i32) -> u16 {
    let step = match direction {
        0 => Some(100),
        1.. => ZOOM_STEPS.into_iter().find(|s| *s > current),
        _ => ZOOM_STEPS.into_iter().rev().find(|s| *s < current),
    };
    step.unwrap_or(current)
        .clamp(ZOOM_STEPS[0], ZOOM_STEPS[ZOOM_STEPS.len() - 1])
}

/// Ett ID med versionsnummer pekar ut en modell; `opus` gör det inte.
fn is_exact(model: &str) -> bool {
    model.contains(|c: char| c.is_ascii_digit())
}

type Picked = (Option<String>, Option<String>);

/// Vad chatten kör på: (modell, nivå). `used` gäller bara så länge valet är detsamma
/// som när det sparades (`pick`); annars visas det valda, om det är exakt.
fn in_use(chosen: Picked, used: Option<(String, Option<String>)>, pick: Option<Picked>) -> Picked {
    let same_model = used.is_some() && pick.as_ref().is_none_or(|p| p.0 == chosen.0);
    let same_effort = same_model && pick.is_none_or(|p| p.1 == chosen.1);
    let (used_model, used_effort) = used.map_or((None, None), |(m, e)| (Some(m), e));
    let model = if same_model {
        used_model
    } else {
        chosen.0.filter(|m| is_exact(m))
    };
    let effort = if same_effort { used_effort } else { chosen.1 };
    (model, effort)
}

/// Att byta ut en lista stänger inte bara i onödan en öppen meny.
pub(crate) fn differs(old: &ModelRc<SharedString>, new: &[String]) -> bool {
    old.row_count() != new.len() || old.iter().zip(new).any(|(a, b)| a != b.as_str())
}

impl App {
    // ---- Läge ----

    pub(super) fn show_mode(&self, s: &Session) {
        let modes = s.leader.modes();
        let names: Vec<String> = modes.iter().map(|m| m.label().into()).collect();
        if differs(&self.window.get_mode_names(), &names) {
            self.window.set_mode_names(crate::settings::model(names));
        }
        let index = modes.iter().position(|m| *m == s.mode).unwrap_or(0);
        self.window.set_mode_index(index as i32);
    }

    pub fn pick_mode(&mut self, index: usize) {
        let Some(s) = self.current_session() else {
            return;
        };
        if let Some(mode) = s.leader.modes().get(index).copied() {
            let id = s.id;
            self.choose_mode(id, mode);
        }
    }

    fn choose_mode(&mut self, id: Uuid, mode: RunMode) {
        self.plan_done.remove(&id);
        self.set_mode(id, mode);
        self.show_chat();
        let next = if self.runs.contains_key(&id) {
            " Applies from the next message."
        } else {
            ""
        };
        self.status(format!("Mode: {}.{next}", mode.label()));
    }

    pub(super) fn mode_command(&mut self, id: Uuid, arg: &str) {
        let Some(leader) = self.session(id).map(|s| s.leader) else {
            return;
        };
        let want = arg.to_lowercase();
        match leader.modes().iter().find(|m| m.id() == want) {
            Some(mode) => self.choose_mode(id, *mode),
            None => {
                let modes: Vec<&str> = leader.modes().iter().map(|m| m.id()).collect();
                self.status(format!(
                    "{} supports: /mode {}",
                    leader.label(),
                    modes.join(", ")
                ));
            }
        }
    }

    pub(super) fn plan_command(&mut self, id: Uuid, task: &str) {
        self.mode_command(id, RunMode::Plan.id());
        if !task.is_empty() && self.session(id).is_some_and(|s| s.mode == RunMode::Plan) {
            self.send_text(id, task.into());
        }
    }

    // ---- Modell och nivå ----

    fn default_of(&self, p: Provider) -> Picked {
        let target = self
            .current_session()
            .map(|s| s.target.clone())
            .unwrap_or_default();
        let (model, effort) = self.store.default_model(&target, p);
        sc_core::models::split_agy_choice(p, model, effort)
    }

    pub(crate) fn default_model_label(&self, p: Provider) -> String {
        match self.default_of(p).0 {
            Some(id) => format!(
                "{} (default)",
                sc_core::models::display_name(self.catalog.get(p), &id)
            ),
            None => "Default".into(),
        }
    }

    /// Nivån som gäller när ingen är vald, för den valda modellen.
    pub(super) fn default_effort(&self, p: Provider) -> Option<String> {
        let (default_model, default_effort) = self.default_of(p);
        let session = self.current_session().filter(|s| s.leader == p);
        let Some((id, model)) = session.and_then(|s| Some((s.id, s.model.clone()?))) else {
            return default_effort;
        };
        if default_model.as_deref() == Some(&model) {
            return default_effort;
        }
        // En annan modell kan ha en annan standardnivå: fråga den senaste turen med den.
        let unpicked = self
            .store
            .used_pick(id)
            .is_some_and(|(m, e)| m.as_deref() == Some(&model) && e.is_none());
        match self.store.used_model(id) {
            Some((_, effort)) if unpicked => effort,
            _ if p == Provider::Codex => sc_core::models::codex_default_effort(&model),
            _ => None,
        }
    }

    /// "Opus 5.6 · high effort", eller det som är känt av det.
    pub(super) fn model_in_use(&self, s: &Session) -> String {
        let (model, effort) = in_use(
            (s.model.clone(), s.effort.clone()),
            self.store.used_model(s.id),
            self.store.used_pick(s.id),
        );
        let (model, effort) = sc_core::models::split_agy_choice(s.leader, model, effort);
        let model = model.map(|m| sc_core::models::display_name(self.catalog.get(s.leader), &m));
        let effort = effort.map(|e| format!("{e} effort"));
        let parts: Vec<String> = model.into_iter().chain(effort).collect();
        parts.join(" · ")
    }

    /// Efter ett modellbyte. Modellfältet lämnas i fred medan man skriver i det.
    pub(super) fn show_in_use(&self) {
        if let Some(s) = self.current_session() {
            self.show_effort(s.leader, s.model.as_deref(), s.effort.as_deref());
            self.window.set_model_label(self.model_in_use(s).into());
        }
    }

    /// Vad chatten kör på, för telefonen.
    pub(crate) fn used_now(&self, id: Uuid) -> Picked {
        self.session(id).map_or((None, None), |s| {
            in_use(
                (s.model.clone(), s.effort.clone()),
                self.store.used_model(id),
                self.store.used_pick(id),
            )
        })
    }

    /// Ett byte från telefonen, redan kontrollerat mot datorns inställningar.
    pub(crate) fn apply_phone_settings(
        &mut self,
        id: Uuid,
        new: sc_core::protocol::ChatSettings,
    ) -> Result<(), &'static str> {
        let Some(s) = self.session(id).cloned() else {
            return Err("Unknown local chat");
        };
        if let Some(w) = new.workflow.as_deref().filter(|w| !w.is_empty())
            && self.workflow_for(&s, w).is_none()
        {
            return Err("Unknown workflow");
        }
        let pick = |v: String| Some(v.trim().to_string()).filter(|v| !v.is_empty());
        let catalog = self.catalog.clone();
        self.update_session(id, |s| {
            if let Some(model) = new.model {
                s.model = pick(model);
            }
            if let Some(effort) = new.effort {
                s.effort = pick(effort);
            }
            if let Some(workflow) = new.workflow {
                s.workflow = pick(workflow);
            }
            if s.effort.as_deref().is_some_and(|e| {
                !catalog
                    .efforts_for(s.leader, s.model.as_deref())
                    .iter()
                    .any(|l| l == e)
            }) {
                s.effort = None;
            }
        });
        if let Some(on) = new.yolo.filter(|on| *on != s.yolo) {
            self.update_session(id, |s| s.yolo = on);
            self.info(
                id,
                if on {
                    "Full access turned on from the phone. It starts with the next message."
                } else {
                    "Full access turned off from the phone."
                },
            );
        }
        if let Some(mode) = new.mode {
            self.plan_done.remove(&id);
            self.set_mode(id, mode);
        }
        if let Some(on) = new.continue_on_reset {
            // Telefonens val får inte ge väckningen mer än telefonen själv får.
            if on && !s.continue_on_reset {
                let _ = self.store.set_last_turn_from_phone(id, true);
            }
            self.set_continue_on_reset(id, on);
        }
        if self.current == Some(id) {
            self.show_toolbar();
            self.show_chat();
        }
        self.refresh_sidebar();
        Ok(())
    }

    // ---- Plan ----

    pub(super) fn show_plan(&mut self, id: Uuid) {
        self.window
            .set_plan_strip(self.plan_done.contains(&id) && !self.runs.contains_key(&id));
        let plan = self
            .transcript(id)
            .approvals
            .card()
            .filter(|r| r.is_plan())
            .map(|r| (r.id.clone(), r.shown().summary));
        let (key, text) = plan.unwrap_or_default();
        // Samma plan lämnas orörd, så att den inte rullar tillbaka till början.
        if key != self.shown_plan {
            self.window
                .set_plan_blocks(ModelRc::new(VecModel::from(crate::ui::message_blocks(
                    &text,
                ))));
            self.shown_plan = key;
        }
    }

    /// Nekar planen. Det som står i textfältet följer med, så att den görs om efter det.
    pub fn keep_planning(&mut self, key: &str) {
        let Some(id) = self.current else { return };
        let mut answer = sc_core::ApprovalAnswer::new(key.into(), false, false);
        let typed = self.window.invoke_input_text().trim().to_string();
        let delivered = self.runs.contains_key(&id) || self.vm_of(id).is_some();
        if delivered && !typed.is_empty() && !typed.starts_with('/') {
            answer.message = Some(typed.clone());
            self.window.invoke_set_input_text("".into());
            self.info(id, &format!("Keep planning: {typed}"));
        }
        self.answer_approval(id, answer, "Desktop");
    }

    /// Antigravity och Codex har inget godkännande av planer: en lyckad plan-tur är en färdig plan.
    pub(super) fn note_plan_done(&mut self, id: Uuid, status: RunStatus) {
        let planned = self.runs.get(&id).is_some_and(|r| r.mode == RunMode::Plan);
        if planned
            && status == RunStatus::Done
            && self
                .session(id)
                .is_some_and(|s| s.leader != Provider::Claude)
        {
            self.plan_done.insert(id);
        }
    }

    pub(crate) fn plan_ready(&self, id: Uuid) -> bool {
        self.plan_done.contains(&id)
    }

    pub fn carry_out_plan(&mut self) {
        let Some(id) = self.current else { return };
        if self.plan_done.remove(&id) {
            self.set_mode(id, RunMode::Manual);
            self.send_text(id, CARRY_OUT.into());
            self.show_chat();
        }
    }

    pub fn dismiss_plan(&mut self) {
        if let Some(id) = self.current {
            self.plan_done.remove(&id);
            self.window.set_plan_strip(false);
            self.show_continue();
            if self.session(id).is_some_and(|s| s.target == Target::Local) {
                crate::remote::push_computer_resolved(self, id, None);
            }
        }
    }

    // ---- Borttagning ----

    /// Alla sätt att ta bort en chat går hit.
    pub fn request_delete_chat(&mut self, id: Uuid) {
        if self.parent_of(id).is_some() {
            return;
        }
        if !self.delete_guard.needs_confirmation(Instant::now()) {
            self.confirm_delete_chat(id);
            return;
        }
        let Some(title) = self.session(id).map(|s| s.title.clone()) else {
            return;
        };
        let w = &self.window;
        w.set_deleting_chat_title(title.into());
        w.set_deleting_chat_running(
            self.has_run(id)
                || self.helper_run_owner(id).is_some()
                || self.is_waiting_for_helpers(id)
                || self.task_counts_for(id).1 > 0,
        );
        w.set_deleting_chat(id.to_string().into());
    }

    pub fn confirm_delete_chat(&mut self, id: Uuid) {
        self.window.set_deleting_chat("".into());
        self.delete_guard.deleted(Instant::now());
        self.delete_chat(id);
    }

    // ---- Textstorlek ----

    fn zoom_percent(&self) -> u16 {
        let saved = self.config.chat_zoom.unwrap_or(100);
        saved.clamp(ZOOM_STEPS[0], ZOOM_STEPS[ZOOM_STEPS.len() - 1])
    }

    pub(super) fn restore_zoom(&self) {
        let percent = self.zoom_percent();
        self.window
            .global::<Zoom>()
            .set_factor(f32::from(percent) / 100.0);
    }

    pub fn zoom(&mut self, direction: i32) {
        let percent = next_zoom(self.zoom_percent(), direction);
        self.window.invoke_apply_zoom(f32::from(percent) / 100.0);
        self.window.invoke_show_zoom(format!("{percent} %").into());
        let mut config = self.config.clone();
        config.chat_zoom = (percent != 100).then_some(percent);
        if config == self.config {
            return;
        }
        if let Err(e) = sc_core::config::save(&config) {
            self.status(format!("Could not save: {e}"));
        }
        self.config = config;
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn zoom_moves_one_step_and_stops_at_the_ends() {
        assert_eq!(next_zoom(100, 1), 110);
        assert_eq!(next_zoom(125, -1), 110);
        assert_eq!(next_zoom(200, 1), 200);
        assert_eq!(next_zoom(80, -1), 80);
        assert_eq!(next_zoom(175, 0), 100);
        // Ett eget värde i config.toml hamnar på ett steg.
        assert_eq!(next_zoom(120, 1), 125);
        assert_eq!(next_zoom(500, -1), 200);
    }

    #[test]
    fn the_used_model_is_hidden_when_another_is_picked() {
        let s = |v: &str| Some(v.to_string());
        let used = Some(("claude-opus-5-6".to_string(), s("high")));
        let pick = Some((None, None));
        assert_eq!(
            in_use((None, None), used.clone(), pick.clone()),
            (s("claude-opus-5-6"), s("high"))
        );
        assert_eq!(
            in_use((s("claude-sonnet-5-6"), None), used.clone(), pick.clone()),
            (s("claude-sonnet-5-6"), None)
        );
        assert_eq!(
            in_use((s("opus"), s("low")), used.clone(), pick.clone()),
            (None, s("low"))
        );
        // Bara nivån byttes: modellen gäller fortfarande.
        assert_eq!(
            in_use((None, s("low")), used.clone(), pick),
            (s("claude-opus-5-6"), s("low"))
        );
        assert_eq!(
            in_use((None, None), used, None),
            (s("claude-opus-5-6"), s("high"))
        );
        assert_eq!(in_use((s("haiku"), None), None, None), (None, None));
    }

    #[test]
    fn legacy_agy_model_id_does_not_duplicate_effort() {
        let s = |v: &str| Some(v.to_string());
        let (model, effort) =
            sc_core::models::split_agy_choice(Provider::Antigravity, s("gemini-4-neon-high"), None);
        assert_eq!(
            (model.as_deref(), effort.as_deref()),
            (Some("gemini-4-neon"), Some("high"))
        );
        let (model, effort) = sc_core::models::split_agy_choice(
            Provider::Antigravity,
            s("gemini-4-neon-high"),
            s("low"),
        );
        assert_eq!(
            (model.as_deref(), effort.as_deref()),
            (Some("gemini-4-neon"), Some("low"))
        );
    }
}
