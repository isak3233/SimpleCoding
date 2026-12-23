use sc_core::approval::EXIT_PLAN_MODE;
use sc_core::{AgentEvent, ApprovalAnswer, ApprovalRequest};
use serde_json::{Value, json};
use std::time::{Duration, Instant};

pub struct Permissions {
    pub allowed: Vec<String>,
    /// Användaren litar på mappen på den här maskinen (`Store::folder_trusted`).
    pub trusted: bool,
    pub timeout: Duration,
    /// Hur länge en plan väntar på svar.
    pub plan_timeout: Duration,
    /// Hur länge stdin hålls öppen efter `result` för ett obekräftat meddelande.
    pub echo_timeout: Duration,
}

impl Default for Permissions {
    fn default() -> Self {
        Self {
            allowed: vec![],
            trusted: false,
            timeout: Duration::from_secs(15 * 60),
            plan_timeout: Duration::from_secs(4 * 60 * 60),
            echo_timeout: Duration::from_secs(15),
        }
    }
}

/// Vad en plan-körning får när planen godkänns.
#[derive(Debug, Clone, Copy)]
pub struct PlanRun {
    /// Chatten har Full access.
    pub full_access: bool,
    /// Delegeringsverktygen är kopplade på.
    pub delegation: bool,
}

/// Verktyg med *Always allow* i den pågående turen.
#[derive(Default)]
pub(super) struct Allowed {
    pub tools: Vec<String>,
    /// Chattens regler från tidigare turer: gäller inte förrän planen är godkänd.
    pub held: Vec<String>,
    /// Räknas upp vid varje nollställning. Ett svar från före den får inte lägga till igen.
    resets: u64,
}

impl Allowed {
    pub fn new(mut tools: Vec<String>, planning: bool) -> Self {
        tools.retain(|t| t != EXIT_PLAN_MODE);
        let mut held = Vec::new();
        if planning {
            std::mem::swap(&mut held, &mut tools);
        }
        Self {
            tools,
            held,
            resets: 0,
        }
    }
    fn release(&mut self) {
        for tool in std::mem::take(&mut self.held) {
            if !self.tools.contains(&tool) {
                self.tools.push(tool);
            }
        }
    }
    pub fn reset(&mut self) {
        self.tools.clear();
        self.held.clear();
        self.resets += 1;
    }
}

pub(super) struct Pending {
    pub request: ApprovalRequest,
    pub deadline: Instant,
    pub decision: Option<(ApprovalAnswer, &'static str)>,
    /// `Allowed::resets` när svaret gavs.
    pub resets: u64,
}

pub(super) fn response(r: &ApprovalRequest, a: &ApprovalAnswer, plan: Option<PlanRun>) -> Value {
    let result = if a.allow {
        let input: Value =
            serde_json::from_str(&r.input_json).expect("input serialized by Claude parser");
        let mut result = json!({"behavior":"allow","updatedInput":input});
        if let Some(plan) = plan.filter(|_| r.is_plan()) {
            let mut updates = Vec::new();
            if plan.full_access {
                updates.push(
                    json!({"type":"setMode","mode":"bypassPermissions","destination":"session"}),
                );
            }
            if plan.delegation {
                updates.push(json!({"type":"addRules",
                    "rules":[{"toolName":format!("mcp__{}", crate::MCP_NAME)}],
                    "behavior":"allow","destination":"session"}));
            }
            if !updates.is_empty() {
                result["updatedPermissions"] = updates.into();
            }
        }
        result
    } else {
        json!({"behavior":"deny","message":a.message.as_deref().unwrap_or("The user denied this in SimpleCoding.")})
    };
    json!({"type":"control_response","response":{"subtype":"success","request_id":r.id,"response":result}})
}

impl Pending {
    pub fn decide(
        &mut self,
        answer: ApprovalAnswer,
        by: &'static str,
        allowed: &std::sync::Mutex<Allowed>,
    ) -> bool {
        if self.decision.is_some() || Instant::now() >= self.deadline {
            return false;
        }
        self.resets = allowed.lock().unwrap().resets;
        self.decision = Some((answer, by));
        true
    }

    pub fn resolve(
        self,
        allowed: &std::sync::Mutex<Allowed>,
        plan: Option<PlanRun>,
        write: impl FnOnce(Value) -> bool,
    ) -> AgentEvent {
        let request = self.request;
        let (mut answer, mut by) = self.decision.unwrap_or_else(|| {
            let mut a = ApprovalAnswer::new(request.id.clone(), false, false);
            a.message = Some("No answer from the user".into());
            (a, "Timeout")
        });
        if request.is_plan() {
            answer.always_for_chat = false;
        }
        if !write(response(&request, &answer, plan)) {
            answer = ApprovalAnswer::new(request.id.clone(), false, false);
            by = "Run ended";
        }
        if answer.allow && request.is_plan() {
            allowed.lock().unwrap().release();
        }
        if answer.allow && answer.always_for_chat {
            let mut allowed = allowed.lock().unwrap();
            if allowed.resets != self.resets {
                answer.always_for_chat = false;
            } else if !allowed.tools.contains(&request.tool) {
                allowed.tools.push(request.tool.clone());
            }
        }
        AgentEvent::ApprovalResolved {
            request: Box::new(request),
            answer,
            by: by.into(),
            at: sc_core::now(),
        }
    }
}

#[test]
fn haiku_stdio_round_trip() {
    use sc_core::EventParser;
    let mut parser = crate::parse::ClaudeParser::default();
    let mut lines = include_str!("../tests/fixtures/claude-approvals.jsonl").lines();
    for allow in [true, false] {
        let events = parser.parse_line(lines.next().unwrap());
        let [AgentEvent::ApprovalRequested { request }] = events.as_slice() else {
            panic!("{events:?}")
        };
        assert_eq!(request.tool, "Bash");
        assert_eq!(request.summary, "gh --version");
        let answer = ApprovalAnswer::new(request.id.clone(), allow, false);
        assert_eq!(
            response(request, &answer, None),
            serde_json::from_str::<Value>(lines.next().unwrap()).unwrap()
        );
    }
}

#[test]
fn an_answer_from_before_a_reset_only_counts_once() {
    let allowed = std::sync::Mutex::new(Allowed::default());
    let always = |reset: bool| {
        let mut p = Pending {
            request: ApprovalRequest {
                id: "1".into(),
                session_id: uuid::Uuid::nil(),
                tool: "Bash".into(),
                summary: String::new(),
                input_json: "{}".into(),
                created_at: 0,
            },
            deadline: Instant::now() + Duration::from_secs(60),
            decision: None,
            resets: 0,
        };
        assert!(p.decide(
            ApprovalAnswer::new("1".into(), true, true),
            "User",
            &allowed
        ));
        let event = p.resolve(&allowed, None, |_| {
            // Nollställningen kommer medan svaret skrivs till agenten.
            if reset {
                allowed.lock().unwrap().reset();
            }
            true
        });
        let AgentEvent::ApprovalResolved { answer, .. } = event else {
            panic!()
        };
        assert!(answer.allow);
        (answer.always_for_chat, allowed.lock().unwrap().tools.len())
    };
    assert_eq!(always(true), (false, 0));
    assert_eq!(always(false), (true, 1));
}

#[cfg(test)]
fn plan_request() -> ApprovalRequest {
    ApprovalRequest {
        id: "p".into(),
        session_id: uuid::Uuid::nil(),
        tool: EXIT_PLAN_MODE.into(),
        summary: "Plan".into(),
        input_json: r##"{"plan":"# Plan","planFilePath":"/p.md"}"##.into(),
        created_at: 0,
    }
}

#[test]
fn an_approved_plan_gets_what_the_chat_has() {
    let request = plan_request();
    let yes = ApprovalAnswer::new("p".into(), true, false);
    let answer = |plan| response(&request, &yes, plan)["response"]["response"].clone();
    let allow = json!({"behavior":"allow",
        "updatedInput":{"plan":"# Plan","planFilePath":"/p.md"}});
    let set_mode = json!({"type":"setMode","mode":"bypassPermissions","destination":"session"});
    let rules = json!({"type":"addRules","rules":[{"toolName":"mcp__simplecoding"}],
        "behavior":"allow","destination":"session"});
    let run = |full_access, delegation| {
        Some(PlanRun {
            full_access,
            delegation,
        })
    };
    let with = |updates: &[&Value]| {
        let mut v = allow.clone();
        v["updatedPermissions"] = json!(updates);
        v
    };
    assert_eq!(answer(None), allow);
    assert_eq!(answer(run(false, false)), allow);
    assert_eq!(answer(run(true, false)), with(&[&set_mode]));
    assert_eq!(answer(run(false, true)), with(&[&rules]));
    assert_eq!(answer(run(true, true)), with(&[&set_mode, &rules]));
    let no = ApprovalAnswer::new("p".into(), false, false);
    let denied = response(&request, &no, run(true, true));
    assert_eq!(denied["response"]["response"]["behavior"], "deny");
    assert!(denied["response"]["response"]["updatedPermissions"].is_null());
    // Only the plan itself changes the run's permissions.
    let mut other = plan_request();
    other.tool = "Bash".into();
    let response = response(&other, &yes, run(true, true));
    assert_eq!(response["response"]["response"], allow);
}

#[test]
fn a_plan_is_never_a_rule_and_releases_the_chats_rules() {
    let allowed = std::sync::Mutex::new(Allowed::new(
        vec!["Bash".into(), EXIT_PLAN_MODE.into()],
        true,
    ));
    assert!(allowed.lock().unwrap().tools.is_empty());
    let mut p = Pending {
        request: plan_request(),
        deadline: Instant::now() + Duration::from_secs(60),
        decision: None,
        resets: 0,
    };
    let answer = ApprovalAnswer::new("p".into(), true, true);
    assert!(p.decide(answer, "User", &allowed));
    let event = p.resolve(&allowed, None, |_| true);
    let AgentEvent::ApprovalResolved { answer, .. } = event else {
        panic!()
    };
    assert!(answer.allow && !answer.always_for_chat);
    assert_eq!(allowed.lock().unwrap().tools, ["Bash"]);
}
