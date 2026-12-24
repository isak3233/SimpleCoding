//! Håller datorns globala workflows lika med varje VM:s, med de vanliga
//! `Workflow`-meddelandena. Projektens workflows synkas inte.
//!
//! Ett varv: lista och läs allt på VM:en, jämför med datorn och med basen (texten som
//! senast var lika på båda sidor), skriv, och läs sedan om allt för att se att VM:en har
//! det som skickades. Ett `AllowedTools` med slumpat id går först, så att svar från ett
//! avbrutet varv inte räknas.

use crate::app::App;
use sc_core::protocol::{ClientMsg, WorkflowOp, WorkflowSummary};
use sc_core::workflows::{self as wf, Scope};
use serde::{Deserialize, Serialize};
use std::collections::{BTreeMap, BTreeSet, HashMap, HashSet};
use std::path::Path;
use uuid::Uuid;

/// Varv med skrivningar i rad innan det får vara, om VM:en inte behåller det som skickas.
const MAX_TRIES: u8 = 3;

#[derive(Default)]
pub(super) struct State {
    phase: Phase,
    /// Skickat men inte sett på VM:en än. `None` = radering.
    sent: HashMap<String, Option<String>>,
    tries: u8,
    /// Daemonen har inga workflows.
    unsupported: bool,
}

#[derive(Default)]
enum Phase {
    #[default]
    Idle,
    /// Väntar på markören; `writes` svar före listan hör till skrivningar.
    Marker {
        nonce: Uuid,
        writes: usize,
    },
    List {
        writes: usize,
    },
    Read {
        waiting: HashSet<String>,
        got: BTreeMap<String, String>,
    },
}

#[derive(Default, Serialize, Deserialize)]
struct Base {
    /// VM:en och datorns mapp som `files` gäller.
    key: Uuid,
    files: BTreeMap<String, String>,
}

#[derive(Debug, PartialEq)]
pub(crate) enum Step {
    Same,
    Gone,
    Push,
    Pull,
    DeleteLocal,
    DeleteRemote,
    Conflict,
}

/// Vad ska göras med ett workflow? Texterna har `\n` som radslut.
pub(crate) fn decide(
    local: Option<&str>,
    remote: Option<&str>,
    base: Option<&str>,
    default: Option<&str>,
) -> Step {
    let untouched = |text: &str| default.is_some_and(|d| d.trim() == text.trim());
    match (local, remote) {
        (None, None) => Step::Gone,
        (Some(l), None) if base == Some(l) => Step::DeleteLocal,
        (Some(_), None) => Step::Push,
        (None, Some(r)) if base == Some(r) => Step::DeleteRemote,
        (None, Some(_)) => Step::Pull,
        (Some(l), Some(r)) if l == r => Step::Same,
        (Some(l), Some(_)) if base == Some(l) => Step::Pull,
        (Some(_), Some(r)) if base == Some(r) => Step::Push,
        (Some(l), Some(_)) if base.is_none() && untouched(l) => Step::Pull,
        (Some(_), Some(r)) if base.is_none() && untouched(r) => Step::Push,
        _ => Step::Conflict,
    }
}

pub(crate) fn normalize(text: &str) -> String {
    text.replace("\r\n", "\n")
}

/// Sparar `text` som ett nytt workflow med rubriken "Namn (`label`)", eller hittar det som
/// redan har den texten. Ger id och innehåll; `None` om det inte ryms eller inte går.
pub(crate) fn keep_copy(
    dir: &Path,
    id: &str,
    text: &str,
    label: &str,
    taken: &HashSet<String>,
) -> Option<(String, String)> {
    let text = normalize(text);
    let title = wf::title(&text);
    let name = format!("{} ({label})", title.as_deref().unwrap_or(id));
    let body = match title {
        Some(_) => text
            .trim_start()
            .split_once('\n')
            .map_or("", |(_, rest)| rest),
        None => &text,
    };
    let content = format!("# {name}\n{body}");
    if content.len() > wf::MAX_BYTES {
        return None;
    }
    if let Some(old) = wf::list_dir(dir, Scope::Global)
        .into_iter()
        .find(|w| wf::read(dir, &w.id).is_ok_and(|t| normalize(&t) == content))
    {
        return Some((old.id, content));
    }
    let seed = name.replace(['.', '/', '\\'], " ");
    let seed = match wf::sanitize_id(&seed) {
        Ok(_) => seed,
        Err(_) => format!("{id} copy"),
    };
    let new = (1..100).find_map(|n| {
        let seed = match n {
            1 => seed.clone(),
            n => format!("{n} {seed}"),
        };
        wf::unique_id(dir, &seed)
            .ok()
            .filter(|id| !taken.contains(id))
    })?;
    wf::save(dir, &new, &content, Scope::Global).ok()?;
    Some((new, content))
}

/// En sida med bara orörda standardfiler där flera egna saknas har fått mappen skapad på
/// nytt. Då har inget raderats. Detsamma gäller en tom lista.
fn recreated(remote: &BTreeMap<String, String>, base: &Base) -> bool {
    remote.is_empty()
        || (remote.len() == wf::DEFAULTS.len()
            && remote.iter().all(|(id, text)| {
                wf::default_content(id).is_some_and(|d| d.trim() == normalize(text).trim())
            })
            && base
                .files
                .keys()
                .filter(|id| !remote.contains_key(*id))
                .count()
                > 1)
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
        c.wf.tries = 0;
    }
    round(app, name, Vec::new());
}

fn round(app: &mut App, name: &str, writes: Vec<WorkflowOp>) {
    let Some(c) = app.remote.connections.get_mut(name) else {
        return;
    };
    if c.wf.unsupported {
        return;
    }
    let nonce = Uuid::new_v4();
    c.wf.phase = Phase::Marker {
        nonce,
        writes: writes.len(),
    };
    let _ = c.tx.send(ClientMsg::AllowedTools {
        session_id: nonce,
        clear: false,
    });
    for op in writes.into_iter().chain([WorkflowOp::List]) {
        let _ = c.tx.send(ClientMsg::Workflow { op });
    }
}

/// Är det markören för det pågående varvet?
pub(super) fn marker(app: &mut App, name: &str, id: Uuid) -> bool {
    let Some(c) = app.remote.connections.get_mut(name) else {
        return false;
    };
    match c.wf.phase {
        Phase::Marker { nonce, writes } if nonce == id => {
            c.wf.phase = Phase::List { writes };
            true
        }
        _ => false,
    }
}

pub(super) fn listed(app: &mut App, name: &str, list: Vec<WorkflowSummary>) {
    let Some(c) = app.remote.connections.get_mut(name) else {
        return;
    };
    match &mut c.wf.phase {
        Phase::List { writes: 0 } => {}
        Phase::List { writes } => {
            *writes -= 1;
            return;
        }
        _ => return,
    }
    let waiting: HashSet<String> = list
        .into_iter()
        .map(|w| w.id)
        .filter(|id| wf::validate_id(id).is_ok())
        .collect();
    for id in &waiting {
        let op = WorkflowOp::Read { id: id.clone() };
        let _ = c.tx.send(ClientMsg::Workflow { op });
    }
    let empty = waiting.is_empty();
    c.wf.phase = Phase::Read {
        waiting,
        got: BTreeMap::new(),
    };
    if empty {
        finish(app, name);
    }
}

pub(super) fn text(app: &mut App, name: &str, id: String, content: String) {
    let Some(c) = app.remote.connections.get_mut(name) else {
        return;
    };
    let Phase::Read { waiting, got } = &mut c.wf.phase else {
        return;
    };
    if waiting.remove(&id) {
        got.insert(id, content);
        if waiting.is_empty() {
            finish(app, name);
        }
    }
}

/// Fel saknar id, så varvet avbryts vid vilket fel som helst. `true` om felet bara var att
/// daemonen inte har workflows.
pub(super) fn failed(app: &mut App, name: &str, message: &str) -> bool {
    let Some(c) = app.remote.connections.get_mut(name) else {
        return false;
    };
    let unsupported = message.contains("unknown variant `workflow`");
    if unsupported || message.contains("unknown variant `allowed_tools`") {
        c.wf.unsupported = true;
        c.wf.phase = Phase::Idle;
    } else if matches!(c.wf.phase, Phase::List { .. } | Phase::Read { .. }) {
        c.wf.phase = Phase::Idle;
    }
    unsupported
}

fn finish(app: &mut App, name: &str) {
    let Some(c) = app.remote.connections.get_mut(name) else {
        return;
    };
    let Phase::Read { got: remote, .. } = std::mem::take(&mut c.wf.phase) else {
        return;
    };
    let sent = std::mem::take(&mut c.wf.sent);
    let tries = c.wf.tries;
    let Some(dir) = app.wf_global_dir() else {
        return;
    };
    let Some(target) = app.config.target(name) else {
        return;
    };
    let token = target.token.as_ref().or(app.config.token.as_ref());
    let vm = format!("{}\n{}", target.ssh_host, token.map_or("", String::as_str));
    if !dir.exists() {
        wf::ensure_defaults(&dir);
    }
    if std::fs::read_dir(&dir).is_err() {
        return;
    }
    // Försvinner mappen försvinner markeringen, och då gäller ingen bas.
    let marker = dir.join(".sync-id");
    let folder = match std::fs::read_to_string(&marker) {
        Ok(id) => id,
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => {
            let id = Uuid::new_v4().to_string();
            if std::fs::write(&marker, &id).is_err() {
                return;
            }
            id
        }
        Err(_) => return,
    };
    let key = Uuid::new_v5(&Uuid::NAMESPACE_OID, format!("{vm}\n{folder}").as_bytes());
    let meta = format!("wf_base:{name}");
    let stored = app.store.meta(&meta).ok().flatten();
    let mut base: Base = stored
        .as_deref()
        .and_then(|v| serde_json::from_str(v).ok())
        .unwrap_or_default();
    if base.key != key || recreated(&remote, &base) {
        base = Base {
            key,
            files: BTreeMap::new(),
        };
    }
    for (id, text) in sent {
        if remote.get(&id).map(|t| normalize(t)) == text {
            match text {
                Some(text) => base.files.insert(id, text),
                None => base.files.remove(&id),
            };
        }
    }

    let ids: BTreeSet<String> = wf::list_dir(&dir, Scope::Global)
        .into_iter()
        .map(|w| w.id)
        .chain(remote.keys().cloned())
        .chain(base.files.keys().cloned())
        .collect();
    let taken: HashSet<String> = ids.iter().cloned().collect();
    let mut writes = Vec::new();
    let mut sent = HashMap::new();
    let mut pulled = Vec::new();
    let mut push = |id: &str, content: String| {
        // Daemonen sparar inte en tom fil.
        if !content.trim().is_empty() {
            sent.insert(id.to_string(), Some(normalize(&content)));
            writes.push(WorkflowOp::Save {
                id: Some(id.to_string()),
                name: String::new(),
                content,
            });
        }
    };
    let mut deletes = Vec::new();
    for id in &ids {
        let Ok(path) = wf::path_for(&dir, id) else {
            continue;
        };
        // Läses här, precis före en eventuell överskrivning. Går den inte att läsa rörs den
        // inte på någon sida.
        let local = match std::fs::symlink_metadata(path) {
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => None,
            _ => match wf::read(&dir, id) {
                Ok(text) => Some(text),
                Err(_) => continue,
            },
        };
        let theirs = remote.get(id);
        let (l, r) = (
            local.as_deref().map(normalize),
            theirs.map(|t| normalize(t)),
        );
        let step = decide(
            l.as_deref(),
            r.as_deref(),
            base.files.get(id).map(String::as_str),
            wf::default_content(id),
        );
        match step {
            Step::Same => {
                base.files.insert(id.clone(), l.unwrap_or_default());
            }
            Step::Gone => {
                base.files.remove(id);
            }
            Step::Push => push(id, local.unwrap_or_default()),
            Step::Pull => {
                if let Some(text) = theirs
                    && wf::save(&dir, id, text, Scope::Global).is_ok()
                {
                    base.files.insert(id.clone(), r.unwrap_or_default());
                    pulled.push(id.clone());
                }
            }
            Step::DeleteLocal => {
                if wf::delete(&dir, id).is_ok() {
                    base.files.remove(id);
                    pulled.push(id.clone());
                }
            }
            Step::DeleteRemote => deletes.push(id.clone()),
            Step::Conflict => {
                if let Some(text) = theirs
                    && let Some((new, copy)) = keep_copy(&dir, id, text, name, &taken)
                {
                    pulled.push(new.clone());
                    if remote.get(&new).map(|t| normalize(t)).as_ref() != Some(&copy) {
                        push(&new, copy);
                    }
                    push(id, local.unwrap_or_default());
                }
            }
        }
    }
    for id in deletes {
        sent.insert(id.clone(), None);
        writes.push(WorkflowOp::Delete { id });
    }
    match serde_json::to_string(&base) {
        Ok(value) if stored.as_ref() != Some(&value) => {
            if let Err(e) = app.store.set_meta(&meta, &value) {
                app.status(e.to_string());
                return;
            }
        }
        _ => {}
    }
    if !writes.is_empty()
        && tries < MAX_TRIES
        && let Some(c) = app.remote.connections.get_mut(name)
    {
        c.wf.tries = tries + 1;
        c.wf.sent = sent;
        round(app, name, writes);
    }
    if !pulled.is_empty() {
        changed(app, name, pulled);
    }
}

/// Datorns filer har ändrats från `name`: visa det och för det vidare till de andra VM:arna.
fn changed(app: &mut App, name: &str, ids: Vec<String>) {
    for c in app.remote.connections.values_mut() {
        c.relay.checked = None;
    }
    app.wf_pulled(name, ids);
    app.refresh_workflows();
    app.show_toolbar();
    super::refresh_relay(app);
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

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn decision_table() {
        use Step::*;
        let d = Some("default");
        for (local, remote, base, default, expected) in [
            (Some("a"), Some("a"), None, None, Same),
            (Some("a"), Some("a"), Some("old"), None, Same),
            (None, None, Some("a"), None, Gone),
            // Ny eller ändrad på en sida.
            (Some("a"), None, None, None, Push),
            (None, Some("a"), None, None, Pull),
            (Some("b"), Some("a"), Some("a"), None, Push),
            (Some("a"), Some("b"), Some("a"), None, Pull),
            // Raderad på en sida, orörd eller ändrad på den andra.
            (Some("a"), None, Some("a"), None, DeleteLocal),
            (None, Some("a"), Some("a"), None, DeleteRemote),
            (Some("b"), None, Some("a"), None, Push),
            (None, Some("b"), Some("a"), None, Pull),
            // Utan bas vinner den ändrade över en orörd standardfil.
            (Some("default\n"), Some("mine"), None, d, Pull),
            (Some("mine"), Some("default"), None, d, Push),
            (Some("a"), Some("b"), None, d, Conflict),
            (Some("a"), Some("b"), None, None, Conflict),
            (Some("b"), Some("c"), Some("a"), None, Conflict),
            (Some("default"), Some("c"), Some("a"), d, Conflict),
        ] {
            assert_eq!(
                decide(local, remote, base, default),
                expected,
                "{local:?} {remote:?} {base:?}"
            );
        }
        assert_eq!(normalize("a\r\nb\n"), "a\nb\n");
    }

    #[test]
    fn copies_and_recreated_folders() {
        let dir = tempfile::tempdir().unwrap();
        let taken = HashSet::from(["a-v-m".to_string()]);
        let copy = |text: &str| keep_copy(dir.path(), "a", text, "v/m", &taken);
        let (id, content) = copy("# A\r\nbody").unwrap();
        assert_eq!(content, "# A (v/m)\nbody");
        assert!(!taken.contains(&id));
        assert_eq!(copy("# A\nbody").unwrap().0, id);
        assert!(copy(&"x".repeat(wf::MAX_BYTES)).is_none());

        let defaults: BTreeMap<String, String> = wf::DEFAULTS
            .iter()
            .map(|(id, text)| (id.to_string(), text.to_string()))
            .collect();
        let mut base = Base::default();
        base.files.insert("one".into(), "1".into());
        assert!(!recreated(&defaults, &base));
        base.files.insert("two".into(), "2".into());
        assert!(recreated(&defaults, &base));
        assert!(recreated(&BTreeMap::new(), &Base::default()));
    }
}
