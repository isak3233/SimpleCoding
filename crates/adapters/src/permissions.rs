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

pub(super) struct Pending {
    pub request: ApprovalRequest,
    pub deadline: Instant,
    pub decision: Option<(ApprovalAnswer, &'static str)>,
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
    pub fn decide(&mut self, answer: ApprovalAnswer, by: &'static str) -> bool {
        if self.decision.is_some() || Instant::now() >= self.deadline {
            return false;
        }
        self.decision = Some((answer, by));
        true
    }

    pub fn resolve(
        self,
        allowed: &std::sync::Mutex<Vec<String>>,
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
            if !allowed.contains(&request.tool) {
                allowed.push(request.tool.clone());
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
