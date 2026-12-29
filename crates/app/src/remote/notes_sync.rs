//! Automatic Local <-> VM synchronization for project `ROADMAP.md` and `FIXES.md`.
//!
//! Pairs a local project with a remote project on a connected VM when they share the same
//! project name (case-insensitive) and neither is the standalone "General" project.
//! Uses a conflict-free 3-way checklist merge so neither side loses items or checkmarks.

use crate::app::App;
use sc_core::Target;
use sc_core::notes::{self, FIXES_FILE, ROADMAP_FILE};
use sc_core::protocol::ClientMsg;
use std::collections::HashMap;
use std::path::Path;

#[derive(Default)]
pub(super) struct State {
    /// Remote workdir -> local project path currently being synchronized.
    pending: HashMap<String, String>,
    /// True if daemon returned `unknown variant project_notes_read`.
    pub(super) unsupported: bool,
}

fn base_key(vm: &str, project_name: &str, file: &str) -> String {
    format!("notes-base:{vm}:{}:{file}", project_name.to_lowercase())
}

fn matched_pairs(app: &App, vm: &str) -> Vec<(String, String, String)> {
    let mut pairs = Vec::new();
    for remote in &app.projects {
        if remote.target != (Target::Remote { name: vm.into() }) {
            continue;
        }
        if sc_core::is_standalone_project(remote.id, &remote.target) {
            continue;
        }
        if let Some(local) = app.projects.iter().find(|p| {
            p.target == Target::Local
                && !sc_core::is_standalone_project(p.id, &p.target)
                && p.name.eq_ignore_ascii_case(&remote.name)
        }) {
            pairs.push((remote.name.clone(), local.path.clone(), remote.path.clone()));
        }
    }
    pairs
}

/// Triggers `ROADMAP.md` / `FIXES.md` sync for all matched projects on `vm`.
pub fn sync_vm(app: &mut App, vm: &str) {
    if app
        .remote
        .connections
        .get(vm)
        .is_some_and(|c| c.notes.unsupported)
    {
        return;
    }
    let pairs = matched_pairs(app, vm);
    if pairs.is_empty() {
        return;
    }
    for (_name, local_path, remote_path) in pairs {
        notes::ensure_project_files(Path::new(&local_path));
        if let Some(c) = app.remote.connections.get_mut(vm) {
            c.notes.pending.insert(remote_path.clone(), local_path);
            let _ = c.tx.send(ClientMsg::ProjectNotesRead {
                workdir: remote_path,
            });
        }
    }
}

/// Handles `ServerMsg::ProjectNotes` from `vm`.
pub fn received(
    app: &mut App,
    vm: &str,
    workdir: String,
    remote_roadmap: String,
    remote_fixes: String,
    error: Option<String>,
) {
    let Some(err) = error else {
        let local_path = app
            .remote
            .connections
            .get_mut(vm)
            .and_then(|c| c.notes.pending.remove(&workdir));
        if let Some(local_path) = local_path {
            let local_dir = Path::new(&local_path);
            notes::ensure_project_files(local_dir);
            let proj_name = app
                .projects
                .iter()
                .find(|p| p.target == Target::Local && p.path == local_path)
                .map(|p| p.name.clone())
                .unwrap_or_else(|| sc_core::Project::new(&local_path, Target::Local).name);

            let mut push_roadmap: Option<String> = None;
            let mut push_fixes: Option<String> = None;
            let mut final_roadmap = remote_roadmap.clone();
            let mut final_fixes = remote_fixes.clone();

            for (file, remote_text, push_slot, final_slot) in [
                (
                    ROADMAP_FILE,
                    remote_roadmap.as_str(),
                    &mut push_roadmap,
                    &mut final_roadmap,
                ),
                (
                    FIXES_FILE,
                    remote_fixes.as_str(),
                    &mut push_fixes,
                    &mut final_fixes,
                ),
            ] {
                let key = base_key(vm, &proj_name, file);
                let base = app.store.meta(&key).ok().flatten().unwrap_or_default();
                let local_text = std::fs::read_to_string(local_dir.join(file)).unwrap_or_default();
                let merged = notes::merge_notes(&base, &local_text, remote_text);
                if notes::normalize_text(&local_text) != merged {
                    let _ = std::fs::write(local_dir.join(file), &merged);
                }
                if notes::normalize_text(remote_text) != merged {
                    *push_slot = Some(merged.clone());
                }
                let _ = app.store.set_meta(&key, &merged);
                *final_slot = merged;
            }

            if (push_roadmap.is_some() || push_fixes.is_some())
                && let Some(c) = app.remote.connections.get(vm)
            {
                let _ = c.tx.send(ClientMsg::ProjectNotesWrite {
                    workdir: workdir.clone(),
                    roadmap: push_roadmap,
                    fixes: push_fixes,
                });
            }
            app.on_notes_synced(&workdir, &local_path, final_roadmap, final_fixes);
        } else {
            app.on_notes_synced(&workdir, "", remote_roadmap, remote_fixes);
        }
        return;
    };
    if let Some(c) = app.remote.connections.get_mut(vm) {
        c.notes.pending.remove(&workdir);
    }
    app.on_notes_error(&workdir, err);
}

pub fn failed(app: &mut App, vm: &str, message: &str) -> bool {
    if message.contains("unknown variant `project_notes_read`")
        || message.contains("unknown variant `project_notes_write`")
    {
        let pending_workdirs: Vec<String> = if let Some(c) = app.remote.connections.get_mut(vm) {
            c.notes.unsupported = true;
            c.notes.pending.drain().map(|(k, _)| k).collect()
        } else {
            Vec::new()
        };
        for wd in pending_workdirs {
            app.on_notes_error(
                &wd,
                "Update the VM daemon to sync ROADMAP.md and FIXES.md.".into(),
            );
        }
        return true;
    }
    false
}
