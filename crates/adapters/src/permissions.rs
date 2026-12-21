use sc_core::{AgentEvent, ApprovalAnswer, ApprovalRequest};
use serde_json::{Value, json};
use std::time::{Duration, Instant};

pub struct Permissions {
    pub allowed: Vec<String>,
    pub timeout: Duration,
}

impl Default for Permissions {
    fn default() -> Self {
        Self {
            allowed: vec![],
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
        permissions: &mut Permissions,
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
        if answer.allow && answer.always_for_chat && !permissions.allowed.contains(&request.tool) {
            permissions.allowed.push(request.tool.clone());
        }
        AgentEvent::ApprovalResolved {
            request,
            answer,
            by: by.into(),
            at: sc_core::now(),
        }
    }
}
