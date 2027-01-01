//! En ny chat som utkast, och raden vid textfältet med agent, modell, nivå och läge.

use super::*;
use sc_core::composer::CONTINUE_PROMPT;
use sc_core::wakeup::format_clock;
use sc_core::{
    RunMode, models,
    protocol::{ChatSettings, ComputerInfo, NewComputerChat},
};
use serde::{Deserialize, Serialize};

const CARRY_OUT: &str = "Carry out the plan.";
pub(crate) const NO_SETTINGS: &str =
    "Update the VM's agent service to change settings during a run";

#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
pub(crate) struct Place {
    pub computer: Option<Uuid>,
    pub project: Option<Uuid>,
    pub path: String,
    pub name: String,
}

/// Vad en chat körs med.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub(crate) struct Choice {
    pub provider: Provider,
    pub model: Option<String>,
    pub effort: Option<String>,
    #[serde(default)]
    pub mode: RunMode,
    pub workflow: Option<String>,
    #[serde(default)]
    pub yolo: bool,
}
impl Default for Choice {
    fn default() -> Self {
        Self {
            provider: Provider::Claude,
            model: None,
            effort: None,
            mode: RunMode::Auto,
            workflow: Some("leader".into()),
            yolo: false,
        }
    }
}

/// En chat som inte finns förrän första meddelandet skickas.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub(crate) struct Draft {
    pub place: Place,
    pub choice: Choice,
    #[serde(default)]
    pub text: String,
}

/// Ett byte i en VM-chat som gäller från nästa meddelande.
#[derive(Clone, Serialize, Deserialize)]
pub(crate) struct Pending {
    model: Option<String>,
    effort: Option<String>,
    yolo: bool,
    /// Byte av workflow; `""` är inget.
    #[serde(default)]
    workflow: Option<String>,
    /// Byte av "Continue when usage resets".
    #[serde(default)]
    continue_on_reset: Option<bool>,
    /// Skickade `SetSettings` utan svar. En äldre app skickade aldrig något.
    #[serde(default = "one")]
    pub(crate) unsaved: u32,
}
fn one() -> u32 {
    1
}
impl Pending {
    pub(crate) fn apply(&self, s: &mut SessionInfo) {
        s.model.clone_from(&self.model);
        s.effort.clone_from(&self.effort);
        s.yolo = self.yolo;
        if let Some(on) = self.continue_on_reset {
            s.continue_on_reset = Some(on);
        }
    }
}

pub(crate) enum Change {
    Agent(usize),
    Model(Option<String>),
    Effort(Option<String>),
    Mode(RunMode),
    Workflow(Option<String>),
    Full(bool),
}

#[derive(Clone, Copy)]
enum Target {
    Draft,
    Vm(Uuid),
    Computer(Uuid, Uuid),
}

/// Det som går att välja för chatten.
struct Options {
    agents: Vec<Provider>,
    models: models::Models,
    model_efforts: models::ModelEfforts,
    /// Vad "Default" betyder, om det är känt: (modell, nivå).
    default: (Option<String>, Option<String>),
    modes: Vec<RunMode>,
    workflows: Vec<(String, String)>,
    full: bool,
}

impl Options {
    fn efforts_for(&self, provider: Provider, model: Option<&str>) -> Vec<String> {
        match provider {
            Provider::Claude | Provider::Codex => models::efforts(provider)
                .iter()
                .map(|&e| e.to_string())
                .collect(),
            Provider::Antigravity => models::agy_model_efforts(&self.model_efforts, model),
        }
    }
}

fn labels(items: impl IntoIterator<Item = String>) -> ModelRc<SharedString> {
    let items: Vec<SharedString> = items.into_iter().map(Into::into).collect();
    ModelRc::from(items.as_slice())
}

/// Byt bara en lista som ändrats, annars stängs en öppen meny.
fn set_list(
    old: ModelRc<SharedString>,
    next: impl IntoIterator<Item = String>,
    set: impl FnOnce(ModelRc<SharedString>),
) {
    let next = labels(next);
    if old.iter().ne(next.iter()) {
        set(next);
    }
}

impl App {
    fn host(&self, id: Uuid) -> Option<&ComputerInfo> {
        self.computers.hosts.iter().find(|h| h.computer_id == id)
    }

    fn place_ok(&self, p: &Place) -> bool {
        match p.computer {
            None => !p.path.is_empty(),
            Some(id) => self.host(id).is_some_and(|h| {
                h.online
                    && h.capabilities
                        .projects
                        .iter()
                        .any(|x| Some(x.project_id) == p.project)
            }),
        }
    }

    /// `project` pekar ut datorns projektworkflows, med ID eller sökväg.
    fn options(&self, computer: Option<Uuid>, project: &Place, provider: Provider) -> Options {
        let Some(host) = computer.and_then(|id| self.host(id)) else {
            return Options {
                agents: Provider::ALL.to_vec(),
                models: self.vm_models.get(provider).clone(),
                model_efforts: if provider == Provider::Antigravity {
                    self.vm_models.antigravity_efforts.clone()
                } else {
                    Default::default()
                },
                default: self
                    .settings
                    .vm_defaults
                    .get(&provider)
                    .cloned()
                    .unwrap_or_default(),
                modes: provider.modes().to_vec(),
                workflows: self
                    .effective_vm_workflows()
                    .into_iter()
                    .map(|w| (w.id, w.name))
                    .collect(),
                full: true,
            };
        };
        let caps = &host.capabilities;
        let agent = caps.providers.iter().find(|p| p.provider == provider);
        let known = models::defaults(provider);
        // Äldre datorer skickar bara ID:n.
        let models = agent.map_or_else(Vec::new, |p| {
            p.models
                .iter()
                .enumerate()
                .map(|(i, id)| {
                    let name = p.model_names.get(i).filter(|n| !n.is_empty()).cloned();
                    let name = name.unwrap_or_else(|| models::display_name(&known, id));
                    (id.clone(), name)
                })
                .collect()
        });
        let found = caps
            .projects
            .iter()
            .find(|p| Some(p.project_id) == project.project || p.path == project.path);
        let local = found.map_or(&[][..], |p| p.workflows.as_slice());
        let modes = if caps.can_configure {
            let auto = caps.allow_approvals;
            let ok = |m: &&RunMode| **m != RunMode::Auto || auto;
            provider.modes().iter().filter(ok).copied().collect()
        } else {
            vec![RunMode::Manual]
        };
        let model_efforts = agent.map(|p| p.model_efforts.clone()).unwrap_or_default();
        let (models, model_efforts) = if provider == Provider::Antigravity {
            models::normalize_agy_models(models, model_efforts)
        } else {
            (models, model_efforts)
        };
        let default = agent.map_or((None, None), |p| {
            models::split_agy_choice(provider, p.default_model.clone(), p.default_effort.clone())
        });
        Options {
            agents: caps
                .providers
                .iter()
                .filter(|p| p.installed)
                .map(|p| p.provider)
                .collect(),
            models,
            model_efforts,
            default,
            modes,
            workflows: caps
                .workflows
                .iter()
                .filter(|g| !local.iter().any(|l| l.id == g.id))
                .chain(local)
                .map(|w| (w.id.clone(), w.name.clone()))
                .collect(),
            full: caps.allow_yolo,
        }
    }

    /// Chatten vars inställningar visas, och vad som går att välja.
    fn configured(&self) -> Option<(Target, Choice, Options)> {
        if self.drafting {
            let d = self.settings.draft.as_ref()?;
            let options = self.options(d.place.computer, &d.place, d.choice.provider);
            return Some((Target::Draft, d.choice.clone(), options));
        }
        let c = self.chat.as_ref()?;
        let s = &c.info;
        let id = s.session_id;
        let mut choice = Choice {
            provider: s.provider,
            model: s.model.clone(),
            effort: s.effort.clone(),
            mode: s.mode,
            workflow: c.workflow.clone(),
            yolo: s.yolo,
        };
        let place = Place {
            path: s.workdir.clone(),
            ..Default::default()
        };
        let target = match self.computers.current {
            Some(computer_id) => {
                let host = self.host(computer_id)?;
                // Telefonen vet inte vad en hjälpagent på en dator körs med.
                if !host.online || !host.capabilities.can_configure || c.helper.is_some() {
                    return None;
                }
                choice.workflow.clone_from(&s.workflow);
                Target::Computer(computer_id, id)
            }
            None => Target::Vm(id),
        };
        let mut options = self.options(self.computers.current, &place, s.provider);
        // Agenten kan inte bytas när chatten väl finns.
        options.agents = vec![s.provider];
        Some((target, choice, options))
    }

    /// Modell och nivå: det senaste turen faktiskt körde på, annars det valda.
    fn running_on(&self, target: Target) -> Option<(String, Option<String>)> {
        let c = self.chat.as_ref()?;
        match target {
            Target::Draft => None,
            Target::Vm(id) if self.settings.pending.contains_key(&id) => None,
            _ => c
                .info
                .used_model
                .clone()
                .map(|m| (m, c.info.used_effort.clone()))
                .or_else(|| c.used.clone()),
        }
    }

    pub(super) fn show_config(&mut self, w: &Phone) {
        let Some((target, choice, o)) = self.configured() else {
            w.set_cfg_line("".into());
            w.set_cfg_full(false);
            w.set_cfg_open(false);
            return;
        };
        self.show_continue(w, target);
        let name = |id: &str| models::display_name(&o.models, id);
        let used = self.running_on(target);
        let (default_model, saved_default_effort) =
            models::split_agy_choice(choice.provider, o.default.0.clone(), o.default.1.clone());
        let (chosen_model, chosen_effort) =
            models::split_agy_choice(choice.provider, choice.model.clone(), choice.effort.clone());
        let default_effort = saved_default_effort
            .clone()
            .filter(|_| chosen_model.is_none());
        let (model, effort) = match used {
            Some((model, effort)) => models::split_agy_choice(choice.provider, Some(model), effort),
            None => (
                chosen_model.clone().or_else(|| default_model.clone()),
                chosen_effort.clone().or_else(|| default_effort.clone()),
            ),
        };
        let mut line = vec![model.map_or_else(|| "Default".into(), |m| name(&m))];
        line.extend(effort);
        if o.modes.len() > 1 {
            line.push(choice.mode.label().into());
        }
        if let Some(at) = self.wakeup_at(target) {
            line.push(format!("continues {}", format_clock(at, sc_core::now())));
        }
        w.set_cfg_line(line.join(" · ").into());
        w.set_cfg_full(choice.yolo);
        w.set_cfg_can_full(o.full || choice.yolo);

        set_list(
            w.get_cfg_agents(),
            o.agents.iter().map(|p| p.label().to_string()),
            |m| w.set_cfg_agents(m),
        );
        let agent = o.agents.iter().position(|p| *p == choice.provider);
        w.set_cfg_agent(agent.unwrap_or(0) as i32);

        let first = default_model.as_deref().map_or_else(
            || "Default model".to_string(),
            |m| format!("{} (default)", name(m)),
        );
        let custom = o.models.len() + 1;
        set_list(
            w.get_cfg_models(),
            std::iter::once(first)
                .chain(o.models.iter().map(|m| m.1.clone()))
                .chain(["Custom model…".into()]),
            |m| w.set_cfg_models(m),
        );
        let id = chosen_model.as_deref().unwrap_or_default();
        let index = if self.custom_model {
            custom
        } else {
            models::index(&o.models, id)
        };
        w.set_cfg_model(index as i32);
        if index == custom && !self.custom_model {
            w.set_cfg_custom(id.into());
        }

        let levels = o.efforts_for(choice.provider, chosen_model.as_deref());
        let first = if levels.is_empty() {
            "Not supported".to_string()
        } else {
            default_effort.map_or_else(|| "Default".to_string(), |e| format!("{e} (default)"))
        };
        set_list(
            w.get_cfg_efforts(),
            std::iter::once(first).chain(levels.iter().cloned()),
            |m| w.set_cfg_efforts(m),
        );
        let effort = chosen_effort.as_deref();
        let index = effort.and_then(|e| levels.iter().position(|l| l == e));
        w.set_cfg_effort(index.map_or(0, |i| i as i32 + 1));

        set_list(
            w.get_cfg_modes(),
            o.modes.iter().map(|m| m.label().to_string()),
            |m| w.set_cfg_modes(m),
        );
        let mode = o.modes.iter().position(|m| *m == choice.mode);
        w.set_cfg_mode(mode.unwrap_or(0) as i32);

        let mut flows = o.workflows;
        if let Some(id) = &choice.workflow
            && !flows.iter().any(|f| f.0 == *id)
        {
            flows.push((id.clone(), self.wf_name_for(Some(id))));
        }
        set_list(
            w.get_cfg_workflows(),
            std::iter::once("No workflow".to_string()).chain(flows.iter().map(|f| f.1.clone())),
            |m| w.set_cfg_workflows(m),
        );
        let index = choice
            .workflow
            .and_then(|id| flows.iter().position(|f| f.0 == id));
        w.set_cfg_workflow(index.map_or(0, |i| i as i32 + 1));
    }

    /// När en väntande väckning startar den öppna chatten.
    fn wakeup_at(&self, target: Target) -> Option<i64> {
        match target {
            Target::Draft => None,
            _ => self.chat.as_ref()?.info.wakeup_at,
        }
    }

    /// Reglaget "Continue when usage resets". Ett utkast ärver värdens senaste val, och en
    /// hjälpagents chat väcks aldrig.
    fn show_continue(&self, w: &Phone, target: Target) {
        let chat = self
            .chat
            .as_ref()
            .filter(|c| c.helper.is_none() && !matches!(target, Target::Draft));
        let Some(c) = chat else {
            w.set_cfg_continue_shown(false);
            return;
        };
        let supported = c.info.continue_on_reset.is_some();
        w.set_cfg_continue_shown(true);
        w.set_cfg_can_continue(supported);
        w.set_cfg_continue(c.info.continue_on_reset == Some(true));
        let note = match (target, self.wakeup_at(target)) {
            (Target::Computer(..), _) if !supported => {
                "Update SimpleCoding on the computer to use this.".into()
            }
            _ if !supported => "Update the agent service on the VM to use this.".into(),
            (_, Some(at)) => format!("Continues at {}", format_clock(at, sc_core::now())),
            _ => "If usage runs out, the chat continues by itself when it resets.".into(),
        };
        w.set_cfg_continue_note(note.into());
    }

    pub(super) fn set_continue(&mut self, w: &Phone, on: bool) -> Result<()> {
        let Some((target, choice, _)) = self.configured() else {
            return Ok(());
        };
        let now = self.chat.as_ref().and_then(|c| c.info.continue_on_reset);
        if matches!(target, Target::Draft) || now.is_none_or(|now| now == on) {
            self.show_config(w);
            return Ok(());
        }
        anyhow::ensure!(w.get_online(), "Offline: cannot change the chat");
        match target {
            Target::Draft => {}
            Target::Vm(id) => {
                let old = self.settings.pending.get(&id);
                let pending = Pending {
                    model: choice.model,
                    effort: choice.effort,
                    yolo: choice.yolo,
                    workflow: old.and_then(|p| p.workflow.clone()),
                    continue_on_reset: Some(on),
                    unsaved: old.map_or(0, |p| p.unsaved),
                };
                self.set_chat_info(None, id, |s| pending.apply(s));
                self.settings.pending.insert(id, pending);
                self.send_settings(id);
                self.settings.save(&self.path)?;
            }
            Target::Computer(computer_id, id) => {
                self.set_chat_info(Some(computer_id), id, |s| s.continue_on_reset = Some(on));
                self.settings_pending = Some(computer_id);
                self.send(ClientMsg::ComputerSettings {
                    computer_id,
                    session_id: id,
                    settings: ChatSettings {
                        continue_on_reset: Some(on),
                        ..Default::default()
                    },
                });
            }
        }
        self.show_config(w);
        Ok(())
    }

    /// Ett val i arket, som index i listorna som visas.
    pub(super) fn pick(&mut self, w: &Phone, field: &str, index: i32) -> Result<()> {
        let Some((_, choice, o)) = self.configured() else {
            return Ok(());
        };
        let i = index.max(0) as usize;
        let change = match field {
            "agent" => Change::Agent(i),
            "model" if i == o.models.len() + 1 => {
                self.custom_model = true;
                w.set_cfg_custom("".into());
                return Ok(());
            }
            "model" => {
                self.custom_model = false;
                Change::Model(
                    i.checked_sub(1)
                        .and_then(|i| Some(o.models.get(i)?.0.clone())),
                )
            }
            "effort" => {
                let levels = o.efforts_for(choice.provider, choice.model.as_deref());
                let level = i.checked_sub(1).and_then(|i| levels.get(i));
                Change::Effort(level.cloned())
            }
            "mode" => Change::Mode(o.modes.get(i).copied().unwrap_or_default()),
            "workflow" => {
                let mut ids: Vec<String> = o.workflows.into_iter().map(|f| f.0).collect();
                ids.extend(choice.workflow.filter(|id| !ids.contains(id)));
                Change::Workflow(i.checked_sub(1).and_then(|i| ids.get(i).cloned()))
            }
            _ => return Ok(()),
        };
        self.change(w, change)
    }

    /// Ett eget modell-ID skrivs klart innan det används.
    pub(super) fn custom_done(&mut self, w: &Phone) -> Result<()> {
        if !std::mem::take(&mut self.custom_model) {
            return Ok(());
        }
        let typed = w.get_cfg_custom().trim().to_string();
        if typed.is_empty() {
            self.show_config(w);
            return Ok(());
        }
        self.change(w, Change::Model(Some(typed)))
    }

    pub(super) fn change(&mut self, w: &Phone, change: Change) -> Result<()> {
        let Some((target, mut choice, o)) = self.configured() else {
            return Ok(());
        };
        let before = choice.clone();
        match &change {
            Change::Agent(i) => {
                let Some(&provider) = o.agents.get(*i) else {
                    return Ok(());
                };
                if provider != choice.provider {
                    choice.provider = provider;
                    choice.model = None;
                    choice.effort = None;
                    self.custom_model = false;
                }
            }
            Change::Model(model) => {
                choice.model.clone_from(model);
                let levels = o.efforts_for(choice.provider, choice.model.as_deref());
                if choice
                    .effort
                    .as_deref()
                    .is_some_and(|e| !levels.iter().any(|l| l == e))
                {
                    choice.effort = None;
                }
            }
            Change::Effort(effort) => choice.effort.clone_from(effort),
            Change::Mode(mode) => choice.mode = *mode,
            Change::Workflow(id) => choice.workflow.clone_from(id),
            Change::Full(on) => choice.yolo = *on && o.full,
        }
        if choice == before {
            self.show_config(w);
            return Ok(());
        }
        if !matches!(target, Target::Draft) {
            anyhow::ensure!(w.get_online(), "Offline: cannot change the chat");
        }
        match target {
            Target::Draft => {
                if let Some(mut d) = self.settings.draft.take() {
                    d.choice = choice;
                    self.normalize(&mut d);
                    self.settings.draft = Some(d);
                    self.settings.save(&self.path)?;
                }
                if matches!(change, Change::Workflow(_)) {
                    self.read_draft_workflow(w);
                }
            }
            Target::Vm(id) => match change {
                Change::Mode(mode) => {
                    self.set_chat_info(None, id, |s| s.mode = mode);
                    self.send(ClientMsg::SetMode {
                        session_id: id,
                        mode,
                    });
                }
                Change::Workflow(flow) => {
                    let flow = flow.unwrap_or_default();
                    self.wf_select_chat_workflow(w, &flow);
                    let old = self.settings.pending.get(&id);
                    let pending = Pending {
                        model: choice.model,
                        effort: choice.effort,
                        yolo: choice.yolo,
                        workflow: Some(flow),
                        continue_on_reset: old.and_then(|p| p.continue_on_reset),
                        unsaved: old.map_or(0, |p| p.unsaved),
                    };
                    self.settings.pending.insert(id, pending);
                    self.send_settings(id);
                    self.settings.save(&self.path)?;
                }
                _ => {
                    let old = self.settings.pending.get(&id);
                    let pending = Pending {
                        model: choice.model,
                        effort: choice.effort,
                        yolo: choice.yolo,
                        workflow: old.and_then(|p| p.workflow.clone()),
                        continue_on_reset: old.and_then(|p| p.continue_on_reset),
                        unsaved: old.map_or(0, |p| p.unsaved),
                    };
                    self.set_chat_info(None, id, |s| pending.apply(s));
                    self.settings.pending.insert(id, pending);
                    self.send_settings(id);
                    if let Some(c) = &mut self.chat {
                        c.used = None;
                    }
                    self.settings.save(&self.path)?;
                }
            },
            Target::Computer(computer_id, id) => {
                let mut new = ChatSettings::default();
                match change {
                    Change::Model(_) => {
                        new.model = Some(choice.model.clone().unwrap_or_default());
                        if choice.effort != before.effort {
                            new.effort = Some(choice.effort.clone().unwrap_or_default());
                        }
                    }
                    Change::Effort(_) => {
                        new.effort = Some(choice.effort.clone().unwrap_or_default());
                    }
                    Change::Mode(mode) => new.mode = Some(mode),
                    Change::Workflow(_) => {
                        new.workflow = Some(choice.workflow.clone().unwrap_or_default());
                    }
                    Change::Full(_) => new.yolo = Some(choice.yolo),
                    Change::Agent(_) => return Ok(()),
                }
                // Visas direkt; datorns lista rättar om den säger nej.
                self.set_chat_info(Some(computer_id), id, |s| {
                    if new.model.is_some() || new.effort.is_some() {
                        s.used_model = None;
                        s.used_effort = None;
                    }
                    s.model = choice.model.clone();
                    s.effort = choice.effort.clone();
                    s.mode = choice.mode;
                    s.workflow = choice.workflow.clone();
                    s.yolo = choice.yolo;
                });
                if new.model.is_some()
                    && let Some(c) = &mut self.chat
                {
                    c.used = None;
                }
                self.settings_pending = Some(computer_id);
                self.send(ClientMsg::ComputerSettings {
                    computer_id,
                    session_id: id,
                    settings: new,
                });
            }
        }
        self.show_config(w);
        if let Some(c) = &mut self.chat {
            if matches!(c.info.mode, RunMode::Plan) && before.mode != RunMode::Plan {
                c.plan_dismissed = true;
            }
            show_chat(w, c);
        }
        Ok(())
    }

    /// Skickas direkt, så att även köade meddelanden körs med bytet.
    fn send_settings(&mut self, id: Uuid) {
        let Some(p) = self.settings.pending.get_mut(&id) else {
            return;
        };
        p.unsaved += 1;
        let settings = ChatSettings {
            model: Some(p.model.clone().unwrap_or_default()),
            effort: Some(p.effort.clone().unwrap_or_default()),
            yolo: Some(p.yolo),
            workflow: p.workflow.clone(),
            mode: None,
            continue_on_reset: p.continue_on_reset,
        };
        self.send(ClientMsg::SetSettings {
            session_id: id,
            settings,
        });
    }

    /// Har VM:en inte svarat på ett byte? En äldre agenttjänst svarar aldrig.
    pub(super) fn unsaved_settings(&self, id: Uuid) -> bool {
        self.settings
            .pending
            .get(&id)
            .is_some_and(|p| p.unsaved > 0)
    }

    /// Efter en ny anslutning: det VM:en inte bekräftat skickas igen.
    pub(super) fn resend_settings(&mut self) {
        self.lacks_settings = false;
        let ids: Vec<Uuid> = self.settings.pending.keys().copied().collect();
        for id in ids {
            if self.unsaved_settings(id) {
                if let Some(p) = self.settings.pending.get_mut(&id) {
                    p.unsaved = 0;
                }
                self.send_settings(id);
            }
        }
    }

    /// När VM:en har bytet visar dess lista det, och senare byten från datorn syns.
    pub(super) fn settings_saved(&mut self, id: Uuid) -> Result<()> {
        if let Some(p) = self.settings.pending.get_mut(&id) {
            p.unsaved = p.unsaved.saturating_sub(1);
            if p.unsaved == 0 && self.daemon.iter().any(|s| s.session_id == id) {
                self.settings.pending.remove(&id);
            }
            self.settings.save(&self.path)?;
        }
        Ok(())
    }

    /// En äldre agenttjänst startade inte plan-turen: texten och utkastet tillbaka.
    pub(super) fn restore_plan(&mut self, w: &Phone) -> Result<()> {
        let Some((id, text, draft)) = self.plan_sent.take() else {
            return Ok(());
        };
        let open = self.computers.current.is_none()
            && self.chat.as_ref().is_some_and(|c| c.info.session_id == id);
        let Some(draft) = draft else {
            if open && w.get_draft().is_empty() {
                w.set_draft(text.into());
            }
            return Ok(());
        };
        self.settings.session_workflows.remove(&id);
        self.settings.leaders.remove(&id);
        // Ett nyare utkast med text får vara kvar.
        self.keep_draft(w);
        let newer = self.settings.draft.as_ref();
        if newer.is_none_or(|d| d.text.trim().is_empty()) {
            self.settings.draft = Some(draft);
            self.settings.save(&self.path)?;
            if open || self.drafting {
                self.open_draft(w);
            }
        }
        Ok(())
    }

    /// Ändrar chatten i både den öppna vyn och listan.
    fn set_chat_info(&mut self, computer: Option<Uuid>, id: Uuid, edit: impl Fn(&mut SessionInfo)) {
        let list = match computer {
            None => Some(&mut self.daemon),
            Some(cid) => self.computers.sessions.get_mut(&cid),
        };
        if let Some(s) = list.and_then(|l| l.iter_mut().find(|s| s.session_id == id)) {
            edit(s);
        }
        if let Some(c) = &mut self.chat
            && c.info.session_id == id
        {
            edit(&mut c.info);
        }
    }

    // ---- Ny chat ----

    /// Ett tryck: tom chat med det senast använda, eller först frågan om plats.
    pub(super) fn new_chat(&mut self, w: &Phone) -> Result<()> {
        let typed = self
            .settings
            .draft
            .clone()
            .filter(|d| !d.text.trim().is_empty());
        let start = typed.or_else(|| {
            let mut d = self.settings.last.clone()?;
            d.choice.yolo = false;
            Some(d)
        });
        match start.filter(|d| self.place_ok(&d.place)) {
            Some(mut d) => {
                self.normalize(&mut d);
                self.settings.draft = Some(d);
                self.settings.save(&self.path)?;
                self.open_draft(w);
                Ok(())
            }
            None => self.ask_place(w),
        }
    }

    fn ask_place(&mut self, w: &Phone) -> Result<()> {
        w.set_problem("".into());
        if self.computers.hosts.is_empty() {
            self.choose_host(w, "")
        } else {
            w.set_page(8);
            Ok(())
        }
    }

    pub(super) fn choose_host(&mut self, w: &Phone, id: &str) -> Result<()> {
        w.set_problem("".into());
        w.set_host_id(id.into());
        if id.is_empty() {
            self.send(ClientMsg::Workflow {
                op: WorkflowOp::List,
            });
            w.set_page(2);
        } else {
            new_chat::projects(w, &self.computers.hosts, "")?;
            w.set_page(9);
        }
        Ok(())
    }

    /// Utkastet byter plats; text och val följer med.
    pub(super) fn place_chosen(&mut self, w: &Phone, place: Place) -> Result<()> {
        let mut d = self.settings.draft.take().unwrap_or_else(|| {
            let mut choice = self
                .settings
                .last
                .as_ref()
                .map(|d| d.choice.clone())
                .unwrap_or_default();
            choice.yolo = false;
            Draft {
                place: Place::default(),
                choice,
                text: String::new(),
            }
        });
        d.place = place;
        self.normalize(&mut d);
        self.settings.draft = Some(d);
        self.settings.save(&self.path)?;
        self.open_draft(w);
        Ok(())
    }

    pub(super) fn choose_project(&mut self, w: &Phone, id: &str) -> Result<()> {
        let computer = Uuid::parse_str(&w.get_host_id())?;
        let project = Uuid::parse_str(id)?;
        let host = self.host(computer).filter(|h| h.online);
        let p = host
            .context("Computer offline")?
            .capabilities
            .projects
            .iter()
            .find(|p| p.project_id == project)
            .context("Project unavailable")?;
        let place = Place {
            computer: Some(computer),
            project: Some(project),
            path: p.path.clone(),
            name: p.name.clone(),
        };
        self.place_chosen(w, place)
    }

    /// Val som inte går på platsen byts mot sådana som gör det.
    fn normalize(&self, d: &mut Draft) {
        let c = &mut d.choice;
        let mut o = self.options(d.place.computer, &d.place, c.provider);
        if !o.agents.contains(&c.provider)
            && let Some(&first) = o.agents.first()
        {
            c.provider = first;
            c.model = None;
            c.effort = None;
            o = self.options(d.place.computer, &d.place, first);
        }
        if !o.modes.contains(&c.mode) {
            c.mode = RunMode::Manual;
        }
        let levels = o.efforts_for(c.provider, c.model.as_deref());
        if c.effort
            .as_deref()
            .is_some_and(|e| !levels.iter().any(|l| l == e))
        {
            c.effort = None;
        }
        if c.workflow
            .as_ref()
            .is_some_and(|id| !o.workflows.iter().any(|f| f.0 == *id))
        {
            c.workflow = o
                .workflows
                .iter()
                .find(|f| f.0 == "leader")
                .map(|f| f.0.clone());
        }
        c.yolo &= o.full;
    }

    fn read_draft_workflow(&self, w: &Phone) {
        if w.get_online()
            && let Some(d) = &self.settings.draft
            && d.place.computer.is_none()
            && let Some(id) = d.choice.workflow.clone()
        {
            self.send(ClientMsg::Workflow {
                op: WorkflowOp::Read { id },
            });
        }
    }

    pub(super) fn open_draft(&mut self, w: &Phone) {
        let Some(d) = self.settings.draft.clone() else {
            return;
        };
        // `list` nollställer allt som hörde till förra chatten.
        self.drafting = false;
        self.list(w);
        self.drafting = true;
        w.set_draft_open(true);
        let at = d.place.computer.and_then(|id| self.host(id));
        w.set_place_name(d.place.name.as_str().into());
        w.set_place_detail(
            format!(
                "{} · {}",
                at.map_or("VM", |h| h.name.as_str()),
                d.place.path
            )
            .into(),
        );
        w.set_running(false);
        clear_waiting(w);
        w.set_quota("".into());
        w.set_context_use("".into());
        w.set_approval(Default::default());
        w.set_plan_strip(false);
        show_queue(w, &[]);
        w.set_draft(d.text.as_str().into());
        self.read_draft_workflow(w);
        w.set_page(3);
        self.show_config(w);
    }

    /// Texten sparas, så att utkastet överlever en omstart.
    pub(super) fn keep_draft(&mut self, w: &Phone) {
        if !self.drafting {
            return;
        }
        let text = w.get_draft();
        if let Some(d) = &mut self.settings.draft
            && d.text != text.as_str()
        {
            d.text = text.into();
            if let Err(e) = self.settings.save(&self.path) {
                w.set_problem(e.to_string().into());
            }
        }
    }

    /// Utkastet blev en chat: valen blir nästa chats startvärden.
    pub(super) fn draft_sent(&mut self, w: &Phone) -> Result<()> {
        if let Some(mut d) = self.settings.draft.take() {
            d.text.clear();
            d.choice.yolo = false;
            self.settings.last = Some(d);
        }
        self.drafting = false;
        w.set_draft_open(false);
        w.set_draft("".into());
        self.settings.save(&self.path)
    }

    pub(super) fn send_draft(&mut self, w: &Phone) -> Result<()> {
        let text = w.get_draft().trim().to_string();
        let has_images = !self.pending_images.is_empty();
        if (text.is_empty() && !has_images) || !w.get_online() || w.get_starting() {
            return Ok(());
        }
        let attachments = std::mem::take(&mut self.pending_images);
        let thumbs: Vec<slint::Image> = std::mem::take(&mut self.pending_thumbs)
            .into_iter()
            .flatten()
            .collect();
        self.sync_pending_images(w);
        let text = if text.is_empty() && !attachments.is_empty() {
            "Please inspect the attached image(s).".to_string()
        } else {
            text
        };
        let _ = thumbs;
        self.keep_draft(w);
        let Some(d) = self.settings.draft.clone() else {
            return Ok(());
        };
        let c = d.choice.clone();
        w.set_problem("".into());
        if let Some(computer_id) = d.place.computer {
            anyhow::ensure!(self.place_ok(&d.place), "Computer offline");
            let agents = self.options(Some(computer_id), &d.place, c.provider).agents;
            anyhow::ensure!(
                agents.contains(&c.provider),
                "No agents installed on this computer"
            );
            let project_id = d.place.project.context("Project unavailable")?;
            self.creating = Some(computer_id);
            self.creation_sent = Some(std::time::Instant::now());
            w.set_starting(true);
            self.send(ClientMsg::ComputerNewChat {
                computer_id,
                chat: NewComputerChat {
                    project_id,
                    provider: c.provider,
                    model: c.model,
                    workflow: c.workflow,
                    effort: c.effort,
                    yolo: c.yolo,
                    mode: c.mode,
                    text,
                },
            });
            return Ok(());
        }
        let model = c.model.unwrap_or_default();
        let mut s = session(&d.place.path, c.provider.index() as i32, &model, c.yolo);
        s.effort = c.effort;
        s.mode = c.mode;
        let id = s.session_id;
        let wf_text = self.settings.workflow_text(c.workflow.as_deref());
        self.settings
            .session_workflows
            .insert(id, c.workflow.clone());
        self.settings
            .leaders
            .insert(id, c.workflow.as_deref() == Some("leader"));
        self.draft_sent(w)?;
        let mut chat = Chat::new(s, c.workflow, wf_text);
        chat.info.running = true;
        let msg = chat.start_with_attachments(text.clone(), attachments);
        if matches!(msg, ClientMsg::StartPlan { .. }) {
            self.plan_sent = Some((id, text, Some(d)));
        }
        self.open(w, chat);
        self.send(msg);
        Ok(())
    }

    // ---- Skicka och plan ----

    /// Skickar till den öppna chatten; köas om den arbetar.
    pub(super) fn send_text(&mut self, w: &Phone, text: String) -> Result<()> {
        if !w.get_online() || !w.get_readonly().is_empty() || self.sending_state.is_some() {
            return Ok(());
        }
        let attachments = std::mem::take(&mut self.pending_images);
        let thumbs: Vec<slint::Image> = std::mem::take(&mut self.pending_thumbs)
            .into_iter()
            .flatten()
            .collect();
        self.sync_pending_images(w);
        let text = if text.trim().is_empty() && !attachments.is_empty() {
            "Please inspect the attached image(s).".to_string()
        } else {
            text
        };
        let Some(id) = self.chat.as_ref().map(|c| c.info.session_id) else {
            return Ok(());
        };
        let busy = w.get_running();
        let computer = self.computers.current;
        // Ett köat meddelande får inte köras med de gamla inställningarna.
        let unsaved = busy && computer.is_none() && self.unsaved_settings(id);
        if unsaved && self.lacks_settings {
            w.set_problem(NO_SETTINGS.into());
            return Ok(());
        }
        let Some(c) = &mut self.chat else {
            return Ok(());
        };
        if !thumbs.is_empty() {
            c.sent_thumbs.insert(text.clone(), thumbs);
        }
        let msg = c.submit_with_attachments(computer, busy, text.clone(), attachments);
        let attach = c.attach();
        if matches!(msg, ClientMsg::StartPlan { .. }) {
            self.plan_sent = Some((id, text, None));
        }
        if unsaved {
            // Skickas när kön kommer, efter svaret på bytet.
            self.resend.entry(id).or_default();
        }
        if let Some(msg) = self.keep_queued(w, msg)? {
            self.send(msg);
        }
        if unsaved {
            self.send(attach.clone());
        }
        // Daemonen har nu bytet.
        if !busy && self.settings.pending.remove(&id).is_some() {
            self.settings.save(&self.path)?;
            if self.resend.contains_key(&id) {
                self.send(attach);
            }
        }
        self.sending_state = Some(SendingState {
            started: std::time::Instant::now(),
            acked: false,
        });
        w.set_sending(true);
        w.set_running(true);
        // Any message answers the waiting questions.
        self.question_sending(id);
        clear_waiting(w);
        w.set_plan_strip(false);
        w.invoke_stick_to_bottom();
        Ok(())
    }

    /// Continue-knappen: en kort uppmaning, skickad den vanliga vägen.
    pub(super) fn continue_chat(&mut self, w: &Phone) -> Result<()> {
        let idle = !self.drafting
            && w.get_draft().is_empty()
            && self.pending_images.is_empty()
            && !w.get_running()
            && w.get_waiting_helpers() == 0
            && !w.get_plan_strip()
            && self.chat.as_ref().is_some_and(Chat::can_continue);
        if !idle {
            return Ok(());
        }
        self.send_text(w, CONTINUE_PROMPT.into())
    }

    pub(super) fn carry_out_plan(&mut self, w: &Phone) -> Result<()> {
        if !w.get_online() || !w.get_plan_strip() || self.sending_state.is_some() {
            return Ok(());
        }
        self.change(w, Change::Mode(RunMode::Manual))?;
        self.send_text(w, CARRY_OUT.into())
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use sc_core::protocol::{ComputerCapabilities, ComputerProject, ComputerProvider};
    use tokio::sync::mpsc::UnboundedReceiver;

    fn sent(rx: &mut UnboundedReceiver<ClientMsg>) -> Vec<ClientMsg> {
        std::iter::from_fn(|| rx.try_recv().ok()).collect()
    }

    fn setup() -> (Phone, App, UnboundedReceiver<ClientMsg>, tempfile::TempDir) {
        slint::platform::set_platform(Box::new(crate::screenshot::Headless)).unwrap();
        let w = Phone::new().unwrap();
        w.set_online(true);
        let dir = tempfile::tempdir().unwrap();
        let runtime = tokio::runtime::Runtime::new().unwrap();
        let (link, rx) = network::Link::test(&runtime);
        let path = dir.path().join("settings.json");
        let mut a = App::new(Settings::default(), path, runtime);
        a.link = Some(link);
        (w, a, rx, dir)
    }

    #[test]
    fn vm_update_controls_follow_restart_and_legacy_errors() {
        use sc_core::protocol::{UpdateState, UpdateStatus};
        let (w, mut a, _rx, _dir) = setup();
        a.updater.postpone();
        let (tx, updates) = std::sync::mpsc::channel();
        a.link.as_mut().unwrap().updates = updates;
        for (state, button, enabled) in [
            (UpdateState::Available, "Update VM to 1.1.0", true),
            (UpdateState::Waiting, "Cancel", true),
            (UpdateState::Downloading, "Downloading…", false),
            (UpdateState::Restarting, "Restarting…", false),
            (UpdateState::Idle, "Up to date", false),
        ] {
            let running = if state == UpdateState::Idle {
                "1.1.0"
            } else {
                "1.0.0"
            };
            tx.send(network::Update::Data(ServerMsg::VmUpdate {
                status: UpdateStatus {
                    state,
                    running: running.into(),
                    latest: "1.1.0".into(),
                    automatic: true,
                    supported: true,
                    message: String::new(),
                },
            }))
            .unwrap();
            a.poll(&w);
            assert_eq!(w.get_vm_update_label(), format!("VM service {running}"));
            assert_eq!(w.get_vm_update_button(), button);
            assert_eq!(w.get_vm_update_enabled(), enabled);
            assert!(w.get_vm_automatic());
            if state == UpdateState::Restarting {
                tx.send(network::Update::Offline("disconnected".into()))
                    .unwrap();
                a.poll(&w);
                assert_eq!(w.get_vm_update_button(), "Restarting…");
            }
        }
        tx.send(network::Update::Data(ServerMsg::Error {
            message: "invalid message: unknown variant `vm_update`".into(),
        }))
        .unwrap();
        a.poll(&w);
        assert!(!w.get_vm_update_supported());
        assert_eq!(w.get_vm_update_label(), sc_core::protocol::OLD_VM_UPDATE);
    }

    #[test]
    fn continue_sends_from_an_idle_chat_with_an_empty_field() {
        use sc_core::AgentEvent as E;
        let (w, mut a, mut rx, _dir) = setup();
        let vm = session("/repo", 0, "", false);
        let id = vm.session_id;
        a.daemon = vec![vm.clone()];
        a.render(&w);
        a.open(&w, Chat::new(vm, None, None));
        sent(&mut rx);
        let prompts = |msgs: Vec<ClientMsg>| -> Vec<String> {
            msgs.into_iter()
                .filter_map(|m| match m {
                    ClientMsg::Start { run } => Some(run.prompt),
                    ClientMsg::ComputerSend { text, .. } => Some(text),
                    _ => None,
                })
                .collect()
        };
        // En ny chat har inget att fortsätta.
        assert!(!w.get_can_continue());
        a.continue_chat(&w).unwrap();
        assert!(prompts(sent(&mut rx)).is_empty());

        // Användaren stoppade en tur.
        let c = a.chat.as_mut().unwrap();
        c.apply(ServerMsg::Event {
            at: 0,
            session_id: id,
            seq: 1,
            event: E::User {
                sender: None,
                during_work: false,
                text: "Fix it".into(),
            },
        });
        show_chat(&w, c);
        assert!(!w.get_can_continue(), "the agent is working");
        c.apply(ServerMsg::Done {
            at: 0,
            session_id: id,
            seq: 2,
            status: sc_core::RunStatus::Cancelled,
        });
        show_chat(&w, c);
        assert!(w.get_can_continue());
        w.set_draft("Something else".into());
        a.continue_chat(&w).unwrap();
        assert!(prompts(sent(&mut rx)).is_empty(), "the field is not empty");
        w.set_draft("".into());
        a.continue_chat(&w).unwrap();
        assert_eq!(prompts(sent(&mut rx)), [CONTINUE_PROMPT]);
        a.continue_chat(&w).unwrap();
        assert!(prompts(sent(&mut rx)).is_empty(), "already sending");

        // En chatt på en dator går samma väg som ett vanligt meddelande.
        a.sending_state = None;
        w.set_running(false);
        a.computers.current = Some(Uuid::new_v4());
        a.continue_chat(&w).unwrap();
        assert!(matches!(
            &sent(&mut rx)[..],
            [ClientMsg::ComputerSend { text, .. }, ..] if text == CONTINUE_PROMPT
        ));
    }

    fn computer(id: Uuid, can_configure: bool) -> ComputerInfo {
        ComputerInfo {
            computer_id: id,
            name: "Studio".into(),
            online: true,
            last_seen: 0,
            capabilities: ComputerCapabilities {
                projects: vec![ComputerProject {
                    project_id: id,
                    name: "Demo".into(),
                    path: "/demo".into(),
                    workflows: vec![],
                    standalone: false,
                }],
                providers: vec![ComputerProvider {
                    provider: Provider::Claude,
                    installed: true,
                    models: vec!["claude-opus-5-6".into()],
                    model_names: vec!["Opus 5.6".into()],
                    default_model: Some("claude-opus-5-6".into()),
                    default_effort: Some("high".into()),
                    model_efforts: Default::default(),
                }],
                can_configure,
                ..Default::default()
            },
        }
    }

    fn vm_place() -> Place {
        Place {
            path: "/repo".into(),
            name: "repo".into(),
            ..Default::default()
        }
    }

    #[test]
    fn a_new_chat_is_local_until_the_first_message_and_remembers_the_choices() {
        let (w, mut a, mut rx, _dir) = setup();

        // Första gången, utan datorer: direkt till mapparna.
        a.new_chat(&w).unwrap();
        assert_eq!(w.get_page(), 2);
        a.place_chosen(&w, vm_place()).unwrap();
        assert_eq!(w.get_page(), 3);
        assert!(w.get_draft_open() && a.chat.is_none());
        assert_eq!(w.get_cfg_line(), "Default · Auto");

        // Claude, Opus 5.6, high, Plan och Full access.
        let opus = sc_core::models::index(&a.vm_models.claude, "claude-opus-5-6");
        a.pick(&w, "model", opus as i32).unwrap();
        a.pick(&w, "effort", 3).unwrap();
        a.pick(&w, "mode", 1).unwrap();
        a.change(&w, Change::Full(true)).unwrap();
        assert_eq!(w.get_cfg_line(), "Opus 5.6 · high · Plan");
        assert!(w.get_cfg_full());
        assert!(
            !sent(&mut rx)
                .iter()
                .any(|m| matches!(m, ClientMsg::Start { .. } | ClientMsg::StartPlan { .. }))
        );

        // Utkastet finns kvar efter en omstart.
        w.set_draft("Fix the bug".into());
        a.keep_draft(&w);
        let saved: Settings = serde_json::from_slice(&fs::read(&a.path).unwrap()).unwrap();
        assert_eq!(saved.draft.unwrap().text, "Fix the bug");

        a.send_draft(&w).unwrap();
        let messages = sent(&mut rx);
        let run = messages
            .iter()
            .find_map(|m| match m {
                ClientMsg::StartPlan { run } => Some(run),
                _ => None,
            })
            .expect("start_plan");
        assert_eq!(run.workdir, "/repo");
        assert_eq!(run.model.as_deref(), Some("claude-opus-5-6"));
        assert_eq!(run.effort.as_deref(), Some("high"));
        assert!(run.yolo);
        assert_eq!(run.prompt, "Fix the bug");
        assert!(a.settings.draft.is_none() && !w.get_draft_open());

        // Nästa: samma plats och val, men aldrig Full access.
        a.list(&w);
        a.new_chat(&w).unwrap();
        assert_eq!(w.get_page(), 3);
        assert_eq!(w.get_cfg_line(), "Opus 5.6 · high · Plan");
        assert!(!w.get_cfg_full());
        assert!(w.get_draft().is_empty());
    }

    #[test]
    fn a_new_computer_chat_follows_what_the_computer_offers() {
        let (w, mut a, mut rx, _dir) = setup();
        let id = Uuid::new_v4();
        a.computers.hosts = vec![computer(id, true)];
        a.new_chat(&w).unwrap();
        assert_eq!(w.get_page(), 8);
        a.choose_host(&w, &id.to_string()).unwrap();
        a.choose_project(&w, &id.to_string()).unwrap();
        // Vad "Default" är på datorn syns redan; nya chattar startar i Auto.
        assert_eq!(w.get_cfg_line(), "Opus 5.6 · high · Auto");
        assert_eq!(
            w.get_cfg_models().row_data(0).unwrap(),
            "Opus 5.6 (default)"
        );
        assert!(!w.get_cfg_can_full());
        a.change(&w, Change::Full(true)).unwrap();
        a.pick(&w, "mode", 2).unwrap();
        w.set_draft("Hello".into());
        a.send_draft(&w).unwrap();
        let messages = sent(&mut rx);
        let chat = messages
            .iter()
            .find_map(|m| match m {
                ClientMsg::ComputerNewChat { chat, .. } => Some(chat),
                _ => None,
            })
            .expect("computer_new_chat");
        assert_eq!(chat.mode, RunMode::Auto);
        assert!(!chat.yolo);
        assert_eq!((&chat.model, &chat.effort), (&None, &None));
        assert!(w.get_starting() && a.settings.draft.is_some());

        // En äldre dator: bara Manual, för den skulle strunta i läget.
        w.set_starting(false);
        a.computers.hosts = vec![computer(id, false)];
        a.list(&w);
        a.new_chat(&w).unwrap();
        assert_eq!(
            a.settings.draft.as_ref().unwrap().choice.mode,
            RunMode::Manual
        );
        assert_eq!(w.get_cfg_modes().row_count(), 1);

        // Dator utan allow_approvals klampas till Manual även om default är Auto.
        let mut restricted = computer(id, true);
        restricted.capabilities.allow_approvals = false;
        a.computers.hosts = vec![restricted];
        a.list(&w);
        a.new_chat(&w).unwrap();
        assert_eq!(
            a.settings.draft.as_ref().unwrap().choice.mode,
            RunMode::Manual
        );

        // Platsen finns inte längre: fråga igen, texten behålls.
        a.computers.hosts.clear();
        a.list(&w);
        a.new_chat(&w).unwrap();
        assert_eq!(w.get_page(), 2);
        a.place_chosen(&w, vm_place()).unwrap();
        assert_eq!(w.get_draft(), "Hello");
    }

    #[test]
    fn settings_in_a_chat_change_what_is_sent() {
        let (w, mut a, mut rx, _dir) = setup();
        let mut vm = session("/repo", 0, "", false);
        vm.effort = Some("low".into());
        a.daemon = vec![vm.clone()];
        a.render(&w);
        a.open(&w, Chat::new(vm.clone(), None, None));
        assert_eq!(w.get_cfg_line(), "Default · low · Manual");
        sent(&mut rx);

        let sonnet = sc_core::models::index(&a.vm_models.claude, "claude-sonnet-5-6");
        a.pick(&w, "model", sonnet as i32).unwrap();
        a.pick(&w, "effort", 5).unwrap();
        a.pick(&w, "mode", 2).unwrap();
        assert_eq!(w.get_cfg_line(), "Sonnet 5.6 · max · Auto");
        let messages = sent(&mut rx);
        assert!(matches!(
            &messages[..],
            [
                ClientMsg::SetSettings { .. },
                ClientMsg::SetSettings { settings, .. },
                ClientMsg::SetMode { mode: RunMode::Auto, .. },
            ] if settings.effort.as_deref() == Some("max")
                && settings.model.as_deref() == Some("claude-sonnet-5-6")
        ));
        a.send_text(&w, "go".into()).unwrap();
        let messages = sent(&mut rx);
        let [ClientMsg::Start { run }] = messages.as_slice() else {
            panic!("{messages:?}")
        };
        assert_eq!(run.model.as_deref(), Some("claude-sonnet-5-6"));
        assert_eq!(run.effort.as_deref(), Some("max"));
        assert_eq!(run.mode, RunMode::Auto);
        assert!(a.settings.pending.is_empty());

        // Det turen faktiskt körde på visas.
        let c = a.chat.as_mut().unwrap();
        c.apply(ServerMsg::Event {
            at: 0,
            session_id: vm.session_id,
            seq: 1,
            event: sc_core::AgentEvent::Model {
                model: "claude-sonnet-5-6".into(),
                effort: Some("high".into()),
            },
        });
        a.show_config(&w);
        assert_eq!(w.get_cfg_line(), "Sonnet 5.6 · high · Auto");

        // En datorchat: bara det som ändrats skickas.
        let id = Uuid::new_v4();
        let pc = session("/demo", 0, "", false);
        a.computers.hosts = vec![computer(id, true)];
        a.computers.sessions.insert(id, vec![pc.clone()]);
        a.list(&w);
        a.open_computer(
            &w,
            Chat::new(pc.clone(), None, None),
            a.computers.hosts[0].clone(),
        );
        w.set_readonly("".into());
        sent(&mut rx);
        a.pick(&w, "effort", 2).unwrap();
        assert_eq!(
            sent(&mut rx),
            [ClientMsg::ComputerSettings {
                computer_id: id,
                session_id: pc.session_id,
                settings: ChatSettings {
                    effort: Some("medium".into()),
                    ..Default::default()
                },
            }]
        );
        // Full access kräver att datorn tillåter det; att stänga av går alltid.
        a.change(&w, Change::Full(true)).unwrap();
        assert!(sent(&mut rx).is_empty());
        a.chat.as_mut().unwrap().info.yolo = true;
        a.change(&w, Change::Full(false)).unwrap();
        assert!(matches!(
            &sent(&mut rx)[..],
            [ClientMsg::ComputerSettings { settings, .. }] if settings.yolo == Some(false)
        ));

        // En äldre dator: ingen rad alls.
        a.computers.hosts[0].capabilities.can_configure = false;
        a.show_config(&w);
        assert!(w.get_cfg_line().is_empty());
    }

    #[test]
    fn deletes_ask_once_and_antigravity_plans_can_be_carried_out() {
        let (w, mut a, mut rx, _dir) = setup();
        let first = session("/repo", 0, "", false);
        let second = session("/repo", 0, "", false);
        let mut agy = session("/repo", 2, "", false);
        agy.mode = RunMode::Plan;
        a.daemon = vec![first.clone(), second.clone(), agy.clone()];
        a.render(&w);

        a.request_delete(&w, first.session_id);
        assert!(w.get_confirm_delete());
        assert!(sent(&mut rx).is_empty());
        a.confirm_delete(&w);
        assert!(!w.get_confirm_delete());
        // Inom fem sekunder: ingen ny fråga.
        a.request_delete(&w, second.session_id);
        assert!(!w.get_confirm_delete());
        let deleted: Vec<_> = sent(&mut rx);
        assert_eq!(
            deleted,
            [first.session_id, second.session_id].map(|session_id| ClientMsg::DeleteSession {
                session_id,
                keep_history: false
            })
        );

        a.open(&w, Chat::new(agy.clone(), None, None));
        assert!(w.get_chat_can_delete());
        assert!(!w.get_plan_strip());
        let c = a.chat.as_mut().unwrap();
        c.apply(ServerMsg::Event {
            at: 0,
            session_id: agy.session_id,
            seq: 1,
            event: sc_core::AgentEvent::Text {
                text: "1. Do it".into(),
            },
        });
        c.apply(ServerMsg::Done {
            at: 0,
            session_id: agy.session_id,
            seq: 2,
            status: sc_core::RunStatus::Done,
        });
        show_chat(&w, c);
        assert!(w.get_plan_strip());
        sent(&mut rx);
        a.carry_out_plan(&w).unwrap();
        let messages = sent(&mut rx);
        assert!(matches!(
            &messages[..],
            [ClientMsg::SetMode { mode: RunMode::Manual, .. }, ClientMsg::Start { run }]
                if run.prompt == CARRY_OUT && run.mode == RunMode::Manual
        ));
        assert!(!w.get_plan_strip());
    }

    #[test]
    fn continue_when_usage_resets_is_a_chat_setting() {
        let (w, mut a, mut rx, _dir) = setup();
        let mut vm = session("/repo", 0, "", false);
        let id = vm.session_id;
        a.daemon = vec![vm.clone()];
        a.render(&w);
        a.open(&w, Chat::new(vm.clone(), None, None));
        sent(&mut rx);
        // En äldre agenttjänst: reglaget går inte att använda.
        assert!(w.get_cfg_continue_shown() && !w.get_cfg_can_continue());
        assert!(
            w.get_cfg_continue_note()
                .contains("Update the agent service")
        );
        a.set_continue(&w, true).unwrap();
        assert!(sent(&mut rx).is_empty());

        vm.continue_on_reset = Some(false);
        a.daemon = vec![vm.clone()];
        a.open(&w, Chat::new(vm.clone(), None, None));
        sent(&mut rx);
        assert!(w.get_cfg_can_continue() && !w.get_cfg_continue());
        a.set_continue(&w, true).unwrap();
        assert!(w.get_cfg_continue());
        assert!(matches!(
            &sent(&mut rx)[..],
            [ClientMsg::SetSettings { session_id, settings }]
                if *session_id == id && settings.continue_on_reset == Some(true)
        ));
        // Väntan syns både i arket och på raden.
        a.chat.as_mut().unwrap().info.wakeup_at = Some(sc_core::now() + 3600);
        a.show_config(&w);
        assert!(w.get_cfg_continue_note().starts_with("Continues at "));
        assert!(w.get_cfg_line().contains("continues "));

        let computer_id = Uuid::new_v4();
        let mut pc = session("/demo", 0, "", true);
        pc.continue_on_reset = Some(false);
        a.computers.hosts = vec![computer(computer_id, true)];
        a.computers.sessions.insert(computer_id, vec![pc.clone()]);
        a.list(&w);
        a.open_computer(
            &w,
            Chat::new(pc.clone(), None, None),
            a.computers.hosts[0].clone(),
        );
        w.set_readonly("".into());
        sent(&mut rx);
        // Får ändras även i en Full access-chat på en dator som inte tillåter det.
        a.set_continue(&w, true).unwrap();
        assert_eq!(
            sent(&mut rx),
            [ClientMsg::ComputerSettings {
                computer_id,
                session_id: pc.session_id,
                settings: ChatSettings {
                    continue_on_reset: Some(true),
                    ..Default::default()
                },
            }]
        );
    }

    #[test]
    fn a_running_vm_chat_never_queues_with_the_old_settings() {
        let (w, mut a, mut rx, _dir) = setup();
        let (tx, updates) = std::sync::mpsc::channel();
        a.link.as_mut().unwrap().updates = updates;
        let mut vm = session("/repo", 0, "", true);
        vm.running = true;
        let id = vm.session_id;
        a.daemon = vec![vm.clone()];
        a.render(&w);
        a.open(&w, Chat::new(vm, None, None));
        w.set_running(true);
        sent(&mut rx);
        let added = |msgs: &[ClientMsg]| {
            msgs.iter()
                .filter(|m| matches!(m, ClientMsg::QueueAdd { .. }))
                .count()
        };

        // Bytet skickas direkt, och meddelandet först efter VM:ens svar.
        a.change(&w, Change::Full(false)).unwrap();
        assert!(matches!(
            &sent(&mut rx)[..],
            [ClientMsg::SetSettings { settings, .. }] if settings.yolo == Some(false)
        ));
        a.send_text(&w, "next".into()).unwrap();
        let messages = sent(&mut rx);
        assert!(matches!(&messages[..], [ClientMsg::Attach { .. }]));
        tx.send(network::Update::Data(ServerMsg::SettingsSaved {
            session_id: id,
        }))
        .unwrap();
        a.poll(&w);
        assert!(a.settings.pending.is_empty());
        a.vm_queue(&w, id, vec![], Some(vec![])).unwrap();
        assert_eq!(added(&sent(&mut rx)), 1);

        // En äldre agenttjänst: texten står kvar och inget köas.
        a.sending_state = None;
        a.change(&w, Change::Workflow(None)).unwrap();
        a.change(&w, Change::Workflow(Some("leader".into())))
            .unwrap();
        assert!(sent(&mut rx).iter().any(|m| matches!(
            m,
            ClientMsg::SetSettings { settings, .. }
                if settings.workflow.as_deref() == Some("leader")
        )));
        tx.send(network::Update::Data(ServerMsg::Error {
            message: "invalid message: unknown variant `set_settings`, expected `archive`".into(),
        }))
        .unwrap();
        a.poll(&w);
        assert_eq!(w.get_problem(), NO_SETTINGS);
        assert!(w.get_running());
        a.send_text(&w, "never".into()).unwrap();
        assert!(a.sending_state.is_none());
        assert_eq!(added(&sent(&mut rx)), 0);
        assert!(!fs::read_to_string(&a.path).unwrap().contains("never"));

        // När körningen är slut går det med Start, som bär inställningarna.
        w.set_running(false);
        a.send_text(&w, "after".into()).unwrap();
        assert!(sent(&mut rx).iter().any(|m| matches!(
            m,
            ClientMsg::Start { run } if !run.yolo && run.prompt == "after"
        )));
        assert!(a.settings.pending.is_empty());
    }

    #[test]
    fn a_plan_an_old_vm_rejects_gives_the_text_back() {
        let (w, mut a, mut rx, _dir) = setup();
        let (tx, updates) = std::sync::mpsc::channel();
        a.link.as_mut().unwrap().updates = updates;
        let reject = || {
            network::Update::Data(ServerMsg::Error {
                message: "invalid message: unknown variant `start_plan`, expected `start`".into(),
            })
        };
        a.place_chosen(&w, vm_place()).unwrap();
        a.pick(&w, "mode", 1).unwrap();
        w.set_draft("Plan the fix".into());
        a.send_draft(&w).unwrap();
        assert!(a.settings.draft.is_none());
        sent(&mut rx);
        tx.send(reject()).unwrap();
        a.poll(&w);
        assert!(w.get_draft_open() && a.chat.is_none());
        assert_eq!(w.get_draft(), "Plan the fix");
        let saved: Settings = serde_json::from_slice(&fs::read(&a.path).unwrap()).unwrap();
        assert_eq!(saved.draft.unwrap().text, "Plan the fix");

        // I en chat som redan finns.
        let mut vm = session("/repo", 0, "", false);
        vm.mode = RunMode::Plan;
        a.daemon = vec![vm.clone()];
        a.render(&w);
        a.open(&w, Chat::new(vm, None, None));
        w.set_draft("".into());
        a.send_text(&w, "Plan more".into()).unwrap();
        tx.send(reject()).unwrap();
        a.poll(&w);
        assert_eq!(w.get_draft(), "Plan more");
    }

    /// En öppen meny får inte hoppa till "Default" när listan byts under den.
    #[test]
    fn an_open_picker_keeps_its_value_when_the_list_changes() {
        let (w, mut a, _rx, _dir) = setup();
        w.show().unwrap();
        w.window().set_size(slint::PhysicalSize::new(360, 720));
        let render = || {
            for _ in 0..3 {
                slint::platform::update_timers_and_animations();
                w.window().take_snapshot().unwrap();
            }
        };
        a.place_chosen(&w, vm_place()).unwrap();
        let opus = sc_core::models::index(&a.vm_models.claude, "claude-opus-5-6");
        a.pick(&w, "model", opus as i32).unwrap();
        a.pick(&w, "effort", 3).unwrap();
        w.set_cfg_open(true);
        render();
        a.vm_models.claude.remove(0);
        a.show_config(&w);
        render();
        assert_eq!(w.get_cfg_model(), opus as i32 - 1);
        assert_eq!(w.get_cfg_effort(), 3);
    }

    #[test]
    fn antigravity_model_selection_updates_and_clears_incompatible_effort() {
        let (w, mut a, _rx, _dir) = setup();
        a.place_chosen(&w, vm_place()).unwrap();
        a.pick(&w, "agent", Provider::Antigravity.index() as i32)
            .unwrap();
        let neon = sc_core::models::index(&a.vm_models.antigravity, "gemini-4-neon");
        a.pick(&w, "model", neon as i32).unwrap();
        assert_eq!(w.get_cfg_efforts().row_count(), 5); // Default + low, medium, high, xhigh
        a.pick(&w, "effort", 4).unwrap(); // xhigh
        assert_eq!(
            a.settings.draft.as_ref().unwrap().choice.effort.as_deref(),
            Some("xhigh")
        );

        // Carbon only has low, medium, high -> xhigh is cleared.
        let carbon = sc_core::models::index(&a.vm_models.antigravity, "gemini-4-carbon");
        a.pick(&w, "model", carbon as i32).unwrap();
        assert_eq!(w.get_cfg_efforts().row_count(), 4);
        assert_eq!(a.settings.draft.as_ref().unwrap().choice.effort, None);

        // Orchestrator has no efforts.
        let orch = sc_core::models::index(&a.vm_models.antigravity, "gemini-pro-orchestrator-neon");
        a.pick(&w, "model", orch as i32).unwrap();
        assert_eq!(w.get_cfg_efforts().row_count(), 1);
        assert_eq!(w.get_cfg_efforts().row_data(0).unwrap(), "Not supported");
        assert_eq!(a.settings.draft.as_ref().unwrap().choice.effort, None);
    }

    #[test]
    fn legacy_daemon_antigravity_catalog_is_normalized_into_base_and_efforts() {
        let (w, mut a, _rx, _dir) = setup();
        let mut catalog = sc_core::models::Catalog {
            antigravity: vec![
                ("gemini-4-neon-high".into(), "Gemini Neon (High)".into()),
                ("gemini-4-neon-medium".into(), "Gemini Neon (Medium)".into()),
                (
                    "gemini-pro-orchestrator-neon".into(),
                    "Orchestrator (Neon)".into(),
                ),
            ],
            antigravity_efforts: Default::default(),
            ..Default::default()
        };
        catalog.normalize_antigravity();
        a.vm_models = catalog;
        a.place_chosen(&w, vm_place()).unwrap();
        a.pick(&w, "agent", Provider::Antigravity.index() as i32)
            .unwrap();
        // Default + Gemini Neon + Orchestrator (Neon) + Custom
        assert_eq!(w.get_cfg_models().row_count(), 4);
        assert_eq!(w.get_cfg_models().row_data(1).unwrap(), "Gemini Neon");
        a.pick(&w, "model", 1).unwrap();
        // Default + medium + high
        assert_eq!(w.get_cfg_efforts().row_count(), 3);
        assert_eq!(w.get_cfg_efforts().row_data(1).unwrap(), "medium");
        assert_eq!(w.get_cfg_efforts().row_data(2).unwrap(), "high");
    }
}
