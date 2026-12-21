use crate::{AgentEvent, message_time};
use serde::{Deserialize, Serialize};
use uuid::Uuid;

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct ApprovalRequest {
    pub id: String,
    pub session_id: Uuid,
    pub tool: String,
    pub summary: String,
    pub input_json: String,
    pub created_at: i64,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct ApprovalAnswer {
    pub id: String,
    pub allow: bool,
    #[serde(default)]
    pub always_for_chat: bool,
    #[serde(default)]
    pub message: Option<String>,
}

impl ApprovalAnswer {
    pub fn new(id: String, allow: bool, always: bool) -> Self {
        Self {
            id,
            allow,
            always_for_chat: allow && always,
            message: None,
        }
    }
}

#[derive(Default, Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct Approvals {
    pub pending: Vec<ApprovalRequest>,
    pub last: Option<(ApprovalRequest, String)>,
}

impl Approvals {
    pub fn apply(&mut self, event: &AgentEvent) {
        match event {
            AgentEvent::ApprovalRequested { request } => {
                if !self.pending.iter().any(|r| r.id == request.id) {
                    self.pending.push(request.clone());
                }
            }
            AgentEvent::ApprovalResolved {
                request,
                answer,
                by,
                at,
            } => {
                self.pending.retain(|r| r.id != request.id);
                let decision = if answer.allow { "Approved" } else { "Denied" };
                self.last = Some((
                    request.as_ref().clone(),
                    format!("{decision} · {by} · {}", message_time::label(*at)),
                ));
            }
            AgentEvent::User {
                during_work: false, ..
            } => *self = Self::default(),
            _ => {}
        }
    }

    pub fn card(&self) -> Option<(&ApprovalRequest, &str)> {
        self.pending
            .first()
            .map(|r| (r, ""))
            .or_else(|| self.last.as_ref().map(|(r, s)| (r, s.as_str())))
    }
}
