//! Daemon-protokollet (WebSocket, JSON, en meddelanderad per ram). Se SPEC avsnitt 9.

use crate::{AgentEvent, Provider, RunStatus, Task};
use serde::{Deserialize, Serialize};
use uuid::Uuid;

/// Allt som behövs för att köra en tur, lokalt eller på en VM.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct RunSpec {
    pub session_id: Uuid,
    pub provider: Provider,
    pub model: Option<String>,
    pub workdir: String,
    pub prompt: String,
    pub resume: Option<String>,
    pub yolo: bool,
    /// Koppla på `simplecoding-mcp` så att ledaren kan delegera.
    pub delegation: bool,
    #[serde(default)]
    pub effort: Option<String>,
    /// Workflow och frågeformat. Se `RunRequest::instructions`.
    #[serde(default)]
    pub instructions: Option<String>,
    /// Sidoagenten: får ändra filer men inte köra kommandon.
    #[serde(default)]
    pub edits_only: bool,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(tag = "type", rename_all = "snake_case")]
pub enum ClientMsg {
    Start {
        run: RunSpec,
    },
    Cancel {
        session_id: Uuid,
    },
    /// Skicka om alla händelser efter `after_seq`, och sedan nya live.
    Attach {
        session_id: Uuid,
        after_seq: u64,
    },
    /// Vilka sessioner kör just nu?
    List,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(tag = "type", rename_all = "snake_case")]
pub enum ServerMsg {
    Event {
        session_id: Uuid,
        seq: u64,
        event: AgentEvent,
    },
    Done {
        session_id: Uuid,
        seq: u64,
        status: RunStatus,
    },
    Running {
        sessions: Vec<Uuid>,
    },
    /// En delegerad uppgift har ändrats (för uppgiftskorten).
    Task {
        task: Task,
    },
    Error {
        message: String,
    },
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn messages_use_snake_case_type_tags() {
        let json = serde_json::to_value(ClientMsg::Attach {
            session_id: Uuid::nil(),
            after_seq: 41,
        })
        .unwrap();
        assert_eq!(json["type"], "attach");
        assert_eq!(json["after_seq"], 41);
        let done: ServerMsg = serde_json::from_str(&format!(
            r#"{{"type":"done","session_id":"{}","seq":3,"status":"cancelled"}}"#,
            Uuid::nil()
        ))
        .unwrap();
        assert!(matches!(
            done,
            ServerMsg::Done {
                status: RunStatus::Cancelled,
                ..
            }
        ));
    }
}
