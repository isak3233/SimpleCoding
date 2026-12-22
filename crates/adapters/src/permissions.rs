use sc_core::{AgentEvent, ApprovalAnswer, ApprovalRequest};
use serde_json::{Value, json};
use std::time::{Duration, Instant};

pub struct Permissions {
    pub allowed: Vec<String>,
    /// Användaren litar på mappen på den här maskinen (`Store::folder_trusted`).
    pub trusted: bool,
    pub timeout: Duration,
}

impl Default for Permissions {
    fn default() -> Self {
        Self {
            allowed: vec![],
            trusted: false,
            timeout: Duration::from_secs(15 * 60),
        }
    }
}

/// Verktyg med *Always allow* i den pågående turen.
#[derive(Default)]
pub(super) struct Allowed {
    pub tools: Vec<String>,
    /// Räknas upp vid varje nollställning. Ett svar från före den får inte lägga till igen.
    resets: u64,
}

impl Allowed {
    pub fn new(tools: Vec<String>) -> Self {
        Self { tools, resets: 0 }
    }
    pub fn reset(&mut self) {
        self.tools.clear();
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

pub(super) fn response(r: &ApprovalRequest, a: &ApprovalAnswer) -> Value {
    let result = if a.allow {
        let input: Value =
            serde_json::from_str(&r.input_json).expect("input serialized by Claude parser");
        json!({"behavior":"allow","updatedInput":input})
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
        write: impl FnOnce(Value) -> bool,
    ) -> AgentEvent {
        let request = self.request;
        let (mut answer, mut by) = self.decision.unwrap_or_else(|| {
            let mut a = ApprovalAnswer::new(request.id.clone(), false, false);
            a.message = Some("No answer from the user".into());
            (a, "Timeout")
        });
        if !write(response(&request, &answer)) {
            answer = ApprovalAnswer::new(request.id.clone(), false, false);
            by = "Run ended";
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
            response(request, &answer),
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
        let event = p.resolve(&allowed, |_| {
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
