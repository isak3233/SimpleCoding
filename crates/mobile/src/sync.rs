use super::{Bubble, SessionInfo, Uuid, session};
use anyhow::{Result, ensure};
use http_body_util::{BodyExt, Empty, Limited};
use hyper::{Request, body::Bytes, client::conn::http1};
use hyper_util::rt::TokioIo;
use serde::{Deserialize, Serialize};
use serde_json::Value;
use std::collections::HashMap;
use tokio::io::{AsyncRead, AsyncWrite};

#[derive(Default, Serialize, Deserialize)]
pub struct Cache {
    pub rev: i64,
    projects: HashMap<String, Value>,
    sessions: HashMap<String, Value>,
    messages: HashMap<String, Change>,
}
#[derive(Serialize, Deserialize)]
struct Change {
    table: String,
    id: String,
    rev: i64,
    data: Value,
}
#[derive(Deserialize)]
struct Page {
    changes: Vec<Change>,
    more: bool,
}

impl Cache {
    pub async fn pull_page(
        &mut self,
        stream: impl AsyncRead + AsyncWrite + Unpin + Send + 'static,
        port: u16,
        token: &str,
    ) -> Result<bool> {
        let (mut client, connection) = http1::handshake(TokioIo::new(stream)).await?;
        tokio::spawn(connection);
        let request = Request::get(format!("/v1/changes?since={}", self.rev))
            .header("Host", format!("127.0.0.1:{port}"))
            .header("Authorization", format!("Bearer {token}"))
            .body(Empty::<Bytes>::new())?;
        let response = client.send_request(request).await?;
        ensure!(
            response.status().is_success(),
            "Sync returned {}",
            response.status()
        );
        let bytes = Limited::new(response.into_body(), 64 * 1024 * 1024)
            .collect()
            .await
            .map_err(anyhow::Error::from_boxed)?
            .to_bytes();
        self.apply(serde_json::from_slice(&bytes)?)
    }
    fn apply(&mut self, page: Page) -> Result<bool> {
        ensure!(!page.more || !page.changes.is_empty(), "Empty sync page");
        for row in page.changes {
            ensure!(row.rev > self.rev, "Invalid sync revision");
            self.rev = row.rev;
            match row.table.as_str() {
                "projects" => {
                    self.projects.insert(row.id, row.data);
                }
                "sessions" => {
                    self.sessions.insert(row.id, row.data);
                }
                "messages" => {
                    self.messages.insert(row.id.clone(), row);
                }
                _ => {}
            }
        }
        Ok(page.more)
    }
    pub fn merged(&self, daemon: &[SessionInfo]) -> Vec<SessionInfo> {
        let mut extra = vec![];
        for (id, row) in &self.sessions {
            let Ok(id) = Uuid::parse_str(id) else {
                continue;
            };
            if daemon.iter().any(|s| s.session_id == id)
                || !row["deleted_at"].is_null()
                || row["archived"] == 1
            {
                continue;
            }
            let project = row["project_id"]
                .as_str()
                .and_then(|k| self.projects.get(k))
                .unwrap_or(&Value::Null);
            if !project["deleted_at"].is_null() {
                continue;
            }
            let folder = project["name"]
                .as_str()
                .filter(|n| !n.is_empty())
                .or(row["workdir"].as_str())
                .unwrap_or("Computer");
            let mut s = session(folder, 0, "", false);
            s.session_id = id;
            s.title = row["title"].as_str().unwrap_or_default().into();
            s.provider = serde_json::from_value(row["leader"].clone()).unwrap_or(s.provider);
            s.updated_at = row["updated_at"].as_i64().unwrap_or_default();
            extra.push(s);
        }
        extra.sort_by_key(|s| (std::cmp::Reverse(s.updated_at), s.session_id));
        let mut all = daemon.to_vec();
        all.extend(extra);
        all
    }
    pub fn history(&self, id: Uuid) -> (String, Vec<Bubble>) {
        let key = id.to_string();
        let target = self.sessions[&key]["target"]
            .as_str()
            .and_then(|v| v.strip_prefix("remote:"))
            .unwrap_or("your computer");
        let mut rows: Vec<_> = self
            .messages
            .values()
            .filter(|m| m.data["session_id"] == key)
            .collect();
        rows.sort_by_key(|m| (m.data["created_at"].as_i64(), m.rev));
        let bubbles = rows
            .into_iter()
            .map(|m| {
                let role = m.data["role"].as_str().unwrap_or("Message");
                Bubble {
                    label: if role == "user" {
                        "You"
                    } else {
                        m.data["title"]
                            .as_str()
                            .filter(|s| !s.is_empty())
                            .unwrap_or(role)
                    }
                    .into(),
                    body: m.data["body"].as_str().unwrap_or_default().into(),
                    error: role == "error",
                }
            })
            .collect();
        (
            format!("This chat runs on {target}. Continue it there."),
            bubbles,
        )
    }
}
