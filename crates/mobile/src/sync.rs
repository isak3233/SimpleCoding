#[cfg(test)]
use super::Bubble;
use super::{SessionInfo, Uuid, session};
use anyhow::{Result, ensure};
use http_body_util::{BodyExt, Empty, Limited};
use hyper::{Request, body::Bytes, client::conn::http1};
use hyper_util::rt::TokioIo;
use serde::{Deserialize, Serialize};
use serde_json::Value;
use std::collections::HashMap;
use tokio::io::{AsyncRead, AsyncWrite};

/// Per helper: when it last changed and whether it runs.
pub type Marks = HashMap<Uuid, (i64, bool)>;

#[derive(Default, Serialize, Deserialize)]
pub struct Cache {
    pub rev: i64,
    projects: HashMap<String, Value>,
    sessions: HashMap<String, Value>,
    messages: HashMap<String, Change>,
    #[serde(default)]
    tasks: HashMap<String, Value>,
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
                "tasks" => {
                    let mut data = row.data;
                    // Logs are large. A finished helper's log is only shown from the live copy.
                    if data["status"] != "running"
                        && let Some(task) = data.as_object_mut()
                    {
                        task.remove("log");
                    }
                    self.tasks.insert(row.id, data);
                }
                _ => {}
            }
        }
        Ok(page.more)
    }
    /// Chatten är raderad i synken (på datorn).
    pub fn is_deleted(&self, id: Uuid) -> bool {
        self.sessions
            .get(&id.to_string())
            .is_some_and(|row| !row["deleted_at"].is_null())
    }
    /// Glömmer chatten här. En senare synk kan ge tillbaka den; den döljs då ändå.
    pub fn remove(&mut self, id: Uuid) {
        let id = id.to_string();
        self.sessions.remove(&id);
        let of_chat = |data: &Value| data["session_id"].as_str() == Some(id.as_str());
        self.messages.retain(|_, m| !of_chat(&m.data));
        self.tasks.retain(|_, task| !of_chat(task));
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
            s.created_by = row["created_by"]
                .as_str()
                .and_then(|v| Uuid::parse_str(v).ok());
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
    pub fn tasks_for(&self, id: Uuid) -> Vec<sc_core::Task> {
        let key = id.to_string();
        let mut out: Vec<_> = self
            .tasks
            .values()
            .filter(|v| v["session_id"].as_str() == Some(key.as_str()))
            .filter_map(parse_task)
            .collect();
        out.sort_by_key(|t| t.created_at);
        out
    }

    /// What the list needs to count helpers, without copying their logs.
    pub fn task_marks(&self) -> HashMap<Uuid, Marks> {
        let mut out: HashMap<Uuid, Marks> = HashMap::new();
        for v in self.tasks.values() {
            let uuid = |key: &str| v[key].as_str().and_then(|s| Uuid::parse_str(s).ok());
            if let (Some(id), Some(session)) = (uuid("id"), uuid("session_id")) {
                let updated = v["updated_at"].as_i64().unwrap_or_default();
                let running = v["status"] == "running";
                out.entry(session)
                    .or_default()
                    .insert(id, (updated, running));
            }
        }
        out
    }

    pub fn task_by_id(&self, task_id: &str) -> Option<sc_core::Task> {
        self.tasks.get(task_id).and_then(parse_task)
    }

    pub fn history_items(&self, id: Uuid) -> (String, Vec<crate::chat::Item>) {
        let key = id.to_string();
        let target = self
            .sessions
            .get(&key)
            .and_then(|s| s["target"].as_str())
            .and_then(|v| v.strip_prefix("remote:"))
            .unwrap_or("your computer");
        let mut rows: Vec<_> = self
            .messages
            .values()
            .filter(|m| m.data["session_id"] == key)
            .collect();
        rows.sort_by_key(|m| (m.data["created_at"].as_i64(), m.rev));
        let agent = self
            .sessions
            .get(&key)
            .and_then(|s| s["leader"].as_str())
            .and_then(sc_core::Provider::from_id)
            .map(|p| p.label());
        let items = rows
            .into_iter()
            .map(|m| {
                let at = m.data["created_at"].as_i64().unwrap_or_default() / 1000;
                let role_str = m.data["role"].as_str().unwrap_or("Message");
                let role = sc_core::Role::from_id(role_str);
                let body = m.data["body"].as_str().unwrap_or_default();
                if role_str == "info"
                    && let Some(reply) = body.strip_prefix(sc_core::side::PREFIX)
                {
                    return crate::chat::Item {
                        at,
                        role: sc_core::Role::Info,
                        open: false,
                        label: "Side agent".into(),
                        text: reply.into(),
                        error: false,
                        tool: None,
                        images: Vec::new(),
                        own: false,
                    };
                }
                let sender = (role_str == "user").then(|| {
                    let stored =
                        sc_core::Sender::from_column(m.data["sender"].as_str().map(str::to_string));
                    sc_core::Sender::resolve(stored.as_ref(), body)
                });
                let heading = sender
                    .as_ref()
                    .map(|s| s.heading(m.data["title"] == sc_core::queue::DURING_WORK));
                let label = match &heading {
                    Some(heading) => heading.as_str(),
                    None => m.data["title"]
                        .as_str()
                        .filter(|s| !s.is_empty())
                        .or(if role_str == "assistant" { agent } else { None })
                        .unwrap_or(role_str),
                };
                let is_tool = role_str == "tool";
                let is_approval = is_tool && sc_core::approval::is_approval(label);
                let failed = role_str == "error"
                    || (is_tool && !is_approval && sc_core::tools::parse_name(label).1);
                let text = if is_approval {
                    let detail = m.data["detail"].as_str().unwrap_or_default();
                    sc_core::approval::compact_text(body, detail)
                } else {
                    let mut text = if is_tool {
                        sc_core::tools::one_line_summary(body)
                    } else {
                        body.to_string()
                    };
                    if is_tool
                        && let Some(detail) = m.data["detail"].as_str()
                        && !detail.trim().is_empty()
                    {
                        let line = sc_core::tools::one_line_summary(detail);
                        if !line.is_empty() {
                            text.push('\n');
                            text.push_str(&line);
                        }
                    }
                    text
                };
                crate::chat::Item {
                    at,
                    role,
                    open: false,
                    label: label.into(),
                    text,
                    error: failed,
                    tool: is_tool.then(String::new),
                    images: Vec::new(),
                    own: sender.is_some_and(|s| s.is_user()),
                }
            })
            .collect();
        (
            format!("This chat runs on {target}. Continue it there."),
            items,
        )
    }

    #[cfg(test)]
    pub fn history(&self, id: Uuid) -> (String, Vec<Bubble>) {
        let (note, items) = self.history_items(id);
        let bubbles = items
            .iter()
            .map(|i| crate::render::bubble(&i.label, &i.text, i.error, i.tool.is_some(), i.at))
            .collect();
        (note, bubbles)
    }
}

fn parse_task(v: &Value) -> Option<sc_core::Task> {
    let id = Uuid::parse_str(v["id"].as_str()?).ok()?;
    let session_id = Uuid::parse_str(v["session_id"].as_str()?).ok()?;
    let provider = v["provider"]
        .as_str()
        .and_then(sc_core::Provider::from_id)
        .unwrap_or(sc_core::Provider::Claude);
    Some(sc_core::Task {
        id,
        session_id,
        provider,
        model: v["model"].as_str().map(str::to_string),
        prompt: v["prompt"].as_str().unwrap_or_default().into(),
        workdir: v["workdir"].as_str().unwrap_or_default().into(),
        worktree: v["worktree"].as_str().map(str::to_string),
        status: sc_core::RunStatus::from_id(v["status"].as_str().unwrap_or("done")),
        result: v["result"].as_str().unwrap_or_default().into(),
        log: v["log"].as_str().unwrap_or_default().into(),
        created_at: v["created_at"].as_i64().unwrap_or_default(),
        updated_at: v["updated_at"].as_i64().unwrap_or_default(),
    })
}

#[test]
fn pages_cache_history_and_daemon_priority() {
    use serde_json::json;
    let id = Uuid::new_v4();
    let mut cache = Cache::default();
    let page = |value| serde_json::from_value(value).unwrap();
    assert!(cache.apply(page(json!({"rev":5,"more":true,"changes":[
        {"table":"projects","id":"p","rev":1,"data":{"name":"Desktop"}},
        {"table":"sessions","id":id,"rev":2,"data":{"project_id":"p","title":"Synced","leader":"codex","target":"remote:Office"}}
    ]}))).unwrap());
    assert_eq!(cache.rev, 2);
    let mut cache: Cache = serde_json::from_slice(&serde_json::to_vec(&cache).unwrap()).unwrap();
    assert!(!cache.apply(page(json!({"rev":5,"more":false,"changes":[
        {"table":"messages","id":"m","rev":3,"data":{"session_id":id,"role":"assistant","body":"Second","created_at":1_700_000_000_123_i64}},
        {"table":"messages","id":"n","rev":4,"data":{"session_id":id,"body":"First","created_at":1}},
        {"table":"tasks","id":"t","rev":5,"data":{}}
    ]}))).unwrap());
    assert_eq!(cache.rev, 5);
    let mut synced = cache.merged(&[]).pop().unwrap();
    assert_eq!(synced.workdir, "Desktop");
    let (note, history) = cache.history(id);
    assert!(note.contains("Office"));
    assert_eq!(history[0].body, "First");
    assert_eq!(history[1].body, "Second");
    assert_eq!(history[1].label, "Codex");
    assert_eq!(
        history[1].sent.as_str(),
        sc_core::message_time::label(1_700_000_000)
    );
    synced.title = "VM".into();
    let merged = cache.merged(&[synced]);
    assert_eq!(merged.len(), 1);
    assert_eq!(merged[0].title, "VM");
}

#[test]
fn cached_helpers_keep_logs_only_while_running() {
    use serde_json::json;
    let (chat, done, running) = (Uuid::new_v4(), Uuid::new_v4(), Uuid::new_v4());
    let task = |id: Uuid, status: &str, rev: i64| {
        json!({"table":"tasks","id":id,"rev":rev,"data":{
            "id":id,"session_id":chat,"status":status,"log":"Text: hi\n","updated_at":rev
        }})
    };
    let mut cache = Cache::default();
    let page = json!({"more":false,"changes":[task(done, "done", 1), task(running, "running", 2)]});
    cache.apply(serde_json::from_value(page).unwrap()).unwrap();
    assert_eq!(cache.task_by_id(&done.to_string()).unwrap().log, "");
    assert_eq!(
        cache.task_by_id(&running.to_string()).unwrap().log,
        "Text: hi\n"
    );
    assert_eq!(
        cache.task_marks()[&chat],
        Marks::from([(done, (1, false)), (running, (2, true))])
    );
}
