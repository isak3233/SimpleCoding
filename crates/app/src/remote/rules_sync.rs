//! Håller datorns globala regelfiler lika med varje VM:s. Projektens filer synkas inte, och
//! inte heller extra kontons.
//!
//! Ett varv: hämta VM:ens filer (`Globals`), jämför med datorn och med basen (texten som
//! senast var lika på båda sidor) och skriv. Varje skrivning kräver att filen ser ut som när
//! den lästes, och det som annars hade försvunnit sparas först bland datorns kopior.

use super::workflow_sync::{Step, decide};
use crate::app::App;
use sc_core::protocol::ClientMsg;
use sc_core::rules::{self, RuleFile, RuleOp, RuleReply, RuleSnapshot};
use serde::{Deserialize, Serialize};
use std::collections::{BTreeMap, HashMap};
use uuid::Uuid;

/// Nya varv i rad när en fil hann ändras på VM:en.
const MAX_TRIES: u8 = 3;

#[derive(Default)]
pub(super) struct State {
    /// Det pågående varvets `Globals`.
    waiting: Option<Uuid>,
    /// Skickade skrivningar: filen och texten som därefter finns på båda sidor (`None` =
    /// borttagen).
    writes: HashMap<Uuid, (RuleFile, Option<String>)>,
    tries: u8,
    /// Daemonen kan inte regelfiler.
    unsupported: bool,
}

#[derive(Default, Serialize, Deserialize)]
struct Base {
    /// VM:en och datorns mappar som `files` gäller.
    key: Uuid,
    files: BTreeMap<String, String>,
}

fn meta(name: &str) -> String {
    format!("rules_base:{name}")
}

fn load(app: &App, name: &str) -> Base {
    app.store
        .meta(&meta(name))
        .ok()
        .flatten()
        .and_then(|v| serde_json::from_str(&v).ok())
        .unwrap_or_default()
}

fn store(app: &App, name: &str, base: &Base) {
    if let Ok(value) = serde_json::to_string(base)
        && let Err(e) = app.store.set_meta(&meta(name), &value)
    {
        app.status(e.to_string());
    }
}

/// Synkar med alla anslutna VM:ar.
pub fn sync_all(app: &mut App) {
    let names: Vec<String> = app.remote.connections.keys().cloned().collect();
    for name in names {
        start(app, &name);
    }
}

/// Börjar om från början, även om ett varv pågår.
pub(super) fn start(app: &mut App, name: &str) {
    if let Some(c) = app.remote.connections.get_mut(name) {
        c.rules.tries = 0;
    }
    round(app, name);
}

fn round(app: &mut App, name: &str) {
    if app.rules_roots().is_none() {
        return;
    }
    let Some(c) = app.remote.connections.get_mut(name) else {
        return;
    };
    if c.rules.unsupported {
        return;
    }
    let id = Uuid::new_v4();
    c.rules.waiting = Some(id);
    c.rules.writes.clear();
    let _ = c.tx.send(ClientMsg::Rules {
        id,
        op: RuleOp::Globals,
    });
}

/// En daemon som inte känner till regelfiler.
pub(super) fn unsupported(app: &mut App, name: &str) {
    if let Some(c) = app.remote.connections.get_mut(name) {
        c.rules.unsupported = true;
        c.rules.waiting = None;
        c.rules.writes.clear();
    }
}

pub(crate) fn is_unsupported(app: &App, name: &str) -> bool {
    app.remote
        .connections
        .get(name)
        .is_some_and(|c| c.rules.unsupported)
}

/// Svar som hör till synken. `false` betyder att dialogen ska ha det.
pub(super) fn reply(app: &mut App, name: &str, id: Uuid, reply: &RuleReply) -> bool {
    let Some(c) = app.remote.connections.get_mut(name) else {
        return false;
    };
    if c.rules.waiting == Some(id) {
        c.rules.waiting = None;
        match reply {
            RuleReply::Globals { files } => finish(app, name, files),
            RuleReply::Error { message, .. } => {
                app.status(format!("Agent rules on {name}: {message}"))
            }
            _ => {}
        }
        return true;
    }
    let Some((file, text)) = c.rules.writes.remove(&id) else {
        return false;
    };
    match reply {
        RuleReply::Text { .. } => {
            let mut base = load(app, name);
            match text {
                Some(text) => base.files.insert(file.id().into(), text),
                None => base.files.remove(file.id()),
            };
            store(app, name, &base);
        }
        // Filen hann ändras på VM:en: jämför om.
        RuleReply::Error { changed: true, .. } if c.rules.tries < MAX_TRIES => {
            c.rules.tries += 1;
            round(app, name);
        }
        RuleReply::Error { message, .. } => {
            app.status(format!("Agent rules on {name}: {message}"));
        }
        _ => {}
    }
    true
}

fn finish(app: &mut App, name: &str, remote: &[RuleSnapshot]) {
    let Some(roots) = app.rules_roots() else {
        return;
    };
    let Some(target) = app.config.target(name) else {
        return;
    };
    let token = target.token.as_ref().or(app.config.token.as_ref());
    let key = Uuid::new_v5(
        &Uuid::NAMESPACE_OID,
        format!(
            "{}\n{}\n{}\n{}\n{}",
            target.ssh_host,
            token.map_or("", String::as_str),
            roots.claude.display(),
            roots.codex.display(),
            roots.gemini.display()
        )
        .as_bytes(),
    );
    let mut base = load(app, name);
    if base.key != key {
        base = Base {
            key,
            files: BTreeMap::new(),
        };
    }
    let locals: Vec<_> = remote
        .iter()
        .filter(|s| s.file.is_global() && s.problem.is_none())
        // Går filen inte att läsa här rörs den inte på någon sida.
        .filter_map(|s| Some((s, rules::read(&roots, &s.file.into(), None).ok()?)))
        .collect();
    // Har en hel sida tömts har den troligen installerats om. Då har inget raderats.
    if base.files.len() > 1
        && (locals.iter().all(|(_, l)| l.version.is_none())
            || remote.iter().all(|s| s.text.version.is_none()))
    {
        base.files.clear();
    }

    let mut writes = Vec::new();
    let mut pulled = false;
    let mut conflicts = Vec::new();
    let mut errors = Vec::new();
    for (snapshot, local) in locals {
        let file = snapshot.file;
        let l = local.version.as_ref().map(|_| local.content.clone());
        let r = snapshot
            .text
            .version
            .as_ref()
            .map(|_| rules::normalize(&snapshot.text.content));
        let save_remote = |content: String| {
            (
                RuleOp::Save {
                    id: file.into(),
                    project: None,
                    content: content.clone(),
                    expected: snapshot.text.version.clone(),
                    keep_theirs: false,
                },
                (file, Some(content)),
            )
        };
        // En tom fil utan bas räknas som orörd, så att den andra sidans text vinner.
        let step = decide(
            l.as_deref(),
            r.as_deref(),
            base.files.get(file.id()).map(String::as_str),
            Some(""),
        );
        match step {
            Step::Same => {
                base.files.insert(file.id().into(), l.unwrap_or_default());
            }
            Step::Gone => {
                base.files.remove(file.id());
            }
            Step::Push => writes.push(save_remote(l.unwrap_or_default())),
            Step::Pull => {
                let text = r.unwrap_or_default();
                let saved =
                    rules::save(&roots, &file.into(), None, &text, local.version.as_deref());
                match saved {
                    Ok(_) => {
                        base.files.insert(file.id().into(), text);
                        pulled = true;
                    }
                    Err(e) => errors.push(e.message()),
                }
            }
            Step::DeleteLocal => {
                let text = l.unwrap_or_default();
                let from = format!("deleted-on-{name}");
                let done = rules::keep_copy(&roots, file, &from, &text).and_then(|_| {
                    let version = local.version.as_deref().unwrap_or_default();
                    rules::delete(&roots, &file.into(), None, version).map_err(|e| e.message())
                });
                match done {
                    Ok(()) => {
                        base.files.remove(file.id());
                        pulled = true;
                    }
                    Err(e) => errors.push(e),
                }
            }
            Step::DeleteRemote => {
                let text = r.unwrap_or_default();
                match rules::keep_copy(&roots, file, "deleted-here", &text) {
                    Ok(_) => writes.push((
                        RuleOp::Delete {
                            id: file.into(),
                            project: None,
                            expected: snapshot.text.version.clone().unwrap_or_default(),
                        },
                        (file, None),
                    )),
                    Err(e) => errors.push(e),
                }
            }
            Step::Conflict => {
                // Datorns version ligger kvar. VM:ens sparas innan den skrivs över.
                match rules::keep_copy(&roots, file, name, &r.unwrap_or_default()) {
                    Ok(_) => {
                        writes.push(save_remote(l.unwrap_or_default()));
                        conflicts.push(file.relative());
                    }
                    Err(e) => errors.push(e),
                }
            }
        }
    }
    store(app, name, &base);
    if let Some(c) = app.remote.connections.get_mut(name) {
        for (op, write) in writes {
            let id = Uuid::new_v4();
            c.rules.writes.insert(id, write);
            let _ = c.tx.send(ClientMsg::Rules { id, op });
        }
    }
    if let Some(error) = errors.first() {
        app.status(format!("Agent rules on {name}: {error}"));
    }
    if !conflicts.is_empty() {
        app.status(format!(
            "{} differed on {name}. Both versions are kept, see Agent rules → Kept copies.",
            conflicts.join(", ")
        ));
    }
    if pulled || !conflicts.is_empty() {
        app.rules_changed_locally();
    }
    if pulled {
        // För vidare till de andra VM:arna.
        let others: Vec<String> = app
            .remote
            .connections
            .keys()
            .filter(|n| *n != name)
            .cloned()
            .collect();
        for other in others {
            start(app, &other);
        }
    }
}
