//! Git branch display/switching and changed-files diff panel state for desktop.

use super::*;
use sc_core::protocol::GitChangedFile;

#[derive(Default)]
pub(crate) struct GitUi {
    pub workdir: String,
    pub is_repo: bool,
    pub branch: String,
    pub branches: Vec<String>,
    pub base_ref: String,
    pub files: Vec<GitChangedFile>,
    pub selected_file: String,
    pub diff_text: String,
    pub diff_truncated: bool,
    pub error: String,
    pub loading: bool,
    pub request_id: u64,
    /// Visa hela filen i stället för bara ändringarna.
    pub whole: bool,
    /// Om `diff_text` har hela filen. Skiljer sig från `whole` mot en äldre VM.
    pub diff_whole: bool,
    /// Den senaste lokala diffen som begärts; äldre svar kastas.
    pub diff_seq: u64,
    /// Fil och läge som visas, så att vyn bara rullar till toppen när de byts.
    pub shown: (String, bool),
}

impl App {
    pub fn refresh_git(&mut self) {
        self.follow_actions();
        let Some(session) = self.current_session().cloned() else {
            self.clear_git_ui();
            return;
        };
        if session.parent.is_some()
            || sc_core::is_standalone_project(session.project_id, &session.target)
        {
            self.clear_git_ui();
            return;
        }
        let workdir = session.workdir.clone();
        if self.git.workdir != workdir {
            // Ett annat arbetsträd: visa inte den förra chattens filer under tiden.
            self.git = GitUi {
                request_id: self.git.request_id,
                diff_seq: self.git.diff_seq,
                whole: self.git.whole,
                ..Default::default()
            };
            self.sync_git_ui();
        }
        self.git.error.clear();
        self.git.workdir = workdir.clone();
        self.git.request_id = self.git.request_id.wrapping_add(1);
        let req_id = self.git.request_id;
        match session.target {
            Target::Local => {
                let wd = workdir.clone();
                std::thread::spawn(move || {
                    let path = std::path::Path::new(&wd);
                    let branches = sc_adapters::git::branch_info(path);
                    let changes = if branches.is_repo {
                        sc_adapters::git::changed_files(path)
                    } else {
                        Default::default()
                    };
                    post(move |a| {
                        if a.git.request_id != req_id {
                            return;
                        }
                        a.apply_git_branches(
                            &wd,
                            branches.is_repo,
                            branches.current,
                            branches.branches,
                            branches.error,
                        );
                        a.apply_git_changes(
                            &wd,
                            changes.is_repo,
                            changes.branch,
                            changes.base_ref,
                            changes.files,
                            changes.error,
                        );
                    });
                });
            }
            Target::Remote { name } => {
                if !crate::remote::send_git_request(
                    self,
                    &name,
                    sc_core::protocol::ClientMsg::GitBranches {
                        workdir: workdir.clone(),
                    },
                ) {
                    self.git.loading = false;
                    return;
                }
                let _ = crate::remote::send_git_request(
                    self,
                    &name,
                    sc_core::protocol::ClientMsg::GitChanges { workdir },
                );
            }
        }
    }

    pub fn switch_git_branch(&mut self, branch: &str) {
        let branch = branch.trim().to_string();
        if branch.is_empty() || branch == self.git.branch {
            return;
        }
        let Some(session) = self.current_session().cloned() else {
            return;
        };
        let workdir = session.workdir.clone();
        self.git.loading = true;
        self.git.error.clear();
        self.sync_git_ui();
        match session.target {
            Target::Local => {
                let wd = workdir.clone();
                let req_id = self.git.request_id;
                std::thread::spawn(move || {
                    let info = sc_adapters::git::switch_branch(std::path::Path::new(&wd), &branch);
                    let changes = if info.is_repo {
                        sc_adapters::git::changed_files(std::path::Path::new(&wd))
                    } else {
                        Default::default()
                    };
                    post(move |a| {
                        if a.git.request_id != req_id {
                            return;
                        }
                        a.git.loading = false;
                        a.apply_git_branches(
                            &wd,
                            info.is_repo,
                            info.current,
                            info.branches,
                            info.error,
                        );
                        a.apply_git_changes(
                            &wd,
                            changes.is_repo,
                            changes.branch,
                            changes.base_ref,
                            changes.files,
                            changes.error,
                        );
                    });
                });
            }
            Target::Remote { name } => {
                let _ = crate::remote::send_git_request(
                    self,
                    &name,
                    sc_core::protocol::ClientMsg::GitSwitchBranch { workdir, branch },
                );
            }
        }
    }

    pub fn toggle_diff_panel(&mut self) {
        let open = !self.window.get_diff_panel_open();
        self.window.set_diff_panel_open(open);
        if open {
            self.refresh_git();
        }
    }

    /// Fliken Actions följer med när chatten byts.
    fn follow_actions(&mut self) {
        if self.window.get_diff_panel_open() && self.window.get_side_tab() == 1 {
            self.refresh_actions();
        }
    }

    pub fn select_diff_file(&mut self, path: &str) {
        if path.is_empty() {
            return;
        }
        if self.git.selected_file != path {
            self.git.selected_file = path.to_string();
            self.git.diff_text.clear();
            self.git.diff_truncated = false;
            self.git.error.clear();
        }
        self.load_diff();
    }

    pub fn set_git_whole(&mut self, whole: bool) {
        if self.git.whole != whole {
            self.git.whole = whole;
            self.load_diff();
        }
    }

    /// Hämtar diffen för den valda filen. Den gamla visas tills svaret kommer.
    fn load_diff(&mut self) {
        let Some(session) = self.current_session().cloned() else {
            return;
        };
        let path = self.git.selected_file.clone();
        if path.is_empty() || self.git.workdir != session.workdir {
            return;
        }
        self.git.loading = true;
        self.git.diff_seq = self.git.diff_seq.wrapping_add(1);
        self.sync_git_ui();
        let workdir = session.workdir.clone();
        let whole = self.git.whole;
        match session.target {
            Target::Local => {
                let seq = self.git.diff_seq;
                std::thread::spawn(move || {
                    let info =
                        sc_adapters::git::file_diff(std::path::Path::new(&workdir), &path, whole);
                    post(move |a| {
                        if a.git.diff_seq != seq {
                            return;
                        }
                        a.apply_git_file_diff(
                            &workdir,
                            &path,
                            info.diff,
                            info.truncated,
                            info.whole,
                            info.error,
                        );
                    });
                });
            }
            Target::Remote { name } => {
                if !crate::remote::send_git_request(
                    self,
                    &name,
                    sc_core::protocol::ClientMsg::GitFileDiff {
                        workdir,
                        path,
                        whole,
                    },
                ) {
                    self.git.loading = false;
                    self.sync_git_ui();
                }
            }
        }
    }

    /// Öppnar den valda filen i systemets program. Bara för chattar på den här datorn.
    pub fn open_git_file(&mut self) {
        let Some(session) = self.current_session().cloned() else {
            return;
        };
        if session.target != Target::Local || self.git.workdir != session.workdir {
            self.status("The file is on a VM and cannot be opened on this computer.");
            return;
        }
        let (workdir, path) = (session.workdir, self.git.selected_file.clone());
        std::thread::spawn(move || {
            let opened = sc_adapters::git::repo_file(std::path::Path::new(&workdir), &path)
                .and_then(|file| {
                    crate::open_file::open_local(&file)
                        .map_err(|e| format!("Could not open file: {e}"))
                });
            post(move |a| match opened {
                Ok(crate::open_file::Opened::Revealed) => {
                    a.status("Shown in the file manager, because opening this file would run it.")
                }
                Ok(crate::open_file::Opened::Opened) => {}
                Err(e) => a.status(e),
            });
        });
    }

    pub(crate) fn apply_git_branches(
        &mut self,
        workdir: &str,
        is_repo: bool,
        current: String,
        branches: Vec<String>,
        error: Option<String>,
    ) {
        if self.git.workdir != workdir {
            return;
        }
        self.git.loading = false;
        self.git.is_repo = is_repo;
        self.git.branch = current;
        self.git.branches = branches;
        if let Some(err) = error {
            self.git.error = err.clone();
            self.status(format!("Git: {err}"));
        }
        self.sync_git_ui();
    }

    pub(crate) fn apply_git_changes(
        &mut self,
        workdir: &str,
        is_repo: bool,
        branch: String,
        base_ref: String,
        files: Vec<GitChangedFile>,
        error: Option<String>,
    ) {
        if self.git.workdir != workdir {
            return;
        }
        self.git.is_repo = is_repo;
        if !branch.is_empty() {
            self.git.branch = branch;
        }
        self.git.base_ref = base_ref;
        self.git.files = files;
        if let Some(err) = error {
            self.git.error = err;
        }
        if !self
            .git
            .files
            .iter()
            .any(|f| f.path == self.git.selected_file)
        {
            self.git.selected_file = self
                .git
                .files
                .first()
                .map(|f| f.path.clone())
                .unwrap_or_default();
            self.git.diff_text.clear();
            self.git.diff_truncated = false;
        }
        // Filen kan ha ändrats sedan sist, så en öppen panel läser om den.
        if self.window.get_diff_panel_open() && !self.git.selected_file.is_empty() {
            self.load_diff();
        } else {
            self.sync_git_ui();
        }
    }

    pub(crate) fn apply_git_file_diff(
        &mut self,
        workdir: &str,
        path: &str,
        diff: String,
        truncated: bool,
        whole: bool,
        error: Option<String>,
    ) {
        if self.git.workdir != workdir || self.git.selected_file != path {
            return;
        }
        self.git.loading = false;
        self.git.diff_text = diff;
        self.git.diff_truncated = truncated;
        self.git.diff_whole = whole;
        self.git.error = error.unwrap_or_default();
        self.sync_git_ui();
    }

    fn clear_git_ui(&mut self) {
        self.git = GitUi::default();
        self.window.set_diff_panel_open(false);
        self.sync_git_ui();
    }

    fn sync_git_ui(&mut self) {
        let local = self
            .current_session()
            .is_some_and(|s| s.target == Target::Local);
        let shown = (self.git.selected_file.clone(), self.git.diff_whole);
        let new_view = !self.git.diff_text.is_empty() && self.git.shown != shown;
        if new_view {
            self.git.shown = shown;
        }
        let w = &self.window;
        w.set_git_is_repo(self.git.is_repo);
        w.set_git_branch(self.git.branch.as_str().into());
        w.set_git_base_ref(self.git.base_ref.as_str().into());
        w.set_git_loading(self.git.loading);
        w.set_git_error(self.git.error.as_str().into());
        w.set_git_changed_count(self.git.files.len() as i32);
        let total = |count: fn(&GitChangedFile) -> u32| {
            self.git
                .files
                .iter()
                .map(count)
                .fold(0, u32::saturating_add) as i32
        };
        w.set_git_added(total(|f| f.additions));
        w.set_git_removed(total(|f| f.deletions));
        w.set_git_diff_raw(self.git.diff_text.as_str().into());
        w.set_git_diff_truncated(self.git.diff_truncated);
        w.set_git_selected_file(self.git.selected_file.as_str().into());
        w.set_git_whole(self.git.whole);
        w.set_git_diff_note(
            if self.git.whole && !self.git.diff_whole && !self.git.loading && !local {
                "Showing changes only. Update SimpleCoding on the VM to see the whole file.".into()
            } else {
                Default::default()
            },
        );

        let selected = self
            .git
            .files
            .iter()
            .find(|f| f.path == self.git.selected_file);
        w.set_git_selected_status(match selected {
            Some(f) => match &f.old_path {
                Some(old) => format!("Renamed from {old}").into(),
                None => status_word(&f.status).into(),
            },
            None => Default::default(),
        });
        w.set_git_open_note(
            if !local {
                "The file is on the VM, so it cannot be opened on this computer."
            } else if selected.is_none_or(|f| f.status == "D") {
                "The file was deleted."
            } else {
                ""
            }
            .into(),
        );

        if view::differs(&w.get_git_branches(), &self.git.branches) {
            w.set_git_branches(crate::settings::model(self.git.branches.clone()));
        }
        let idx = self
            .git
            .branches
            .iter()
            .position(|b| b == &self.git.branch)
            .unwrap_or(0);
        w.set_git_branch_index(idx as i32);

        let file_rows: Vec<crate::GitFileRow> = self
            .git
            .files
            .iter()
            .map(|f| {
                let (folder, name) = match f.path.rsplit_once('/') {
                    Some((folder, name)) => (folder, name),
                    None => ("", f.path.as_str()),
                };
                crate::GitFileRow {
                    path: f.path.as_str().into(),
                    name: name.into(),
                    folder: folder.into(),
                    // En ny fil som git inte följer än är ändå tillagd för användaren.
                    status: if f.status == "?" { "A" } else { &f.status }.into(),
                    additions: f.additions as i32,
                    deletions: f.deletions as i32,
                    selected: f.path == self.git.selected_file,
                }
            })
            .collect();
        // Modellerna byts bara vid skillnad, så att listorna inte hoppar.
        if rows_differ(&w.get_git_files(), &file_rows) {
            w.set_git_files(ModelRc::new(VecModel::from(file_rows)));
        }

        let (rows, columns, first_change) = diff_rows(&self.git.diff_text, self.git.diff_whole);
        if rows_differ(&w.get_git_diff_lines(), &rows) {
            w.set_git_diff_lines(ModelRc::new(VecModel::from(rows)));
        }
        w.set_git_diff_columns(columns);
        if new_view {
            w.set_git_first_change(if self.git.diff_whole { first_change } else { 0 });
            w.set_git_view_serial(w.get_git_view_serial().wrapping_add(1));
        }
    }
}

pub(super) fn rows_differ<T: PartialEq + Clone + 'static>(old: &ModelRc<T>, new: &[T]) -> bool {
    old.row_count() != new.len() || old.iter().zip(new).any(|(a, b)| a != *b)
}

fn status_word(status: &str) -> &'static str {
    match status {
        "A" | "?" => "Added",
        "D" => "Deleted",
        "R" => "Renamed",
        "C" => "Copied",
        "U" => "Conflict",
        "T" => "Type changed",
        _ => "Modified",
    }
}

/// Raderna i vyn, den längsta radens tecken och var första ändringen står.
fn diff_rows(diff: &str, whole: bool) -> (Vec<crate::DiffLine>, i32, i32) {
    use sc_core::diff::Kind;
    let mut lines = sc_core::diff::parse(diff);
    if whole {
        lines = sc_core::diff::whole_file(lines);
    }
    let columns = lines
        .iter()
        .map(|l| l.text.chars().count())
        .max()
        .unwrap_or(0) as i32;
    let first_change = lines
        .iter()
        .position(|l| matches!(l.kind, Kind::Add | Kind::Removed))
        .unwrap_or(0) as i32;
    let number = |n: Option<u32>| n.map(|n| n.to_string()).unwrap_or_default();
    let rows = lines
        .into_iter()
        .map(|l| crate::DiffLine {
            kind: l.kind.id().into(),
            old: number(l.old).into(),
            new: number(l.new).into(),
            text: l.text.into(),
        })
        .collect();
    (rows, columns, first_change)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn diff_rows_carry_both_line_numbers_and_the_first_change() {
        let diff = "@@ -1,3 +1,3 @@\n a\n-b\n+c\n a long context line\n";
        let (rows, columns, first) = diff_rows(diff, false);
        let shown: Vec<_> = rows
            .iter()
            .map(|r| (r.kind.as_str(), r.old.as_str(), r.new.as_str()))
            .collect();
        assert_eq!(
            shown[1..],
            [
                ("ctx", "1", "1"),
                ("del", "2", ""),
                ("add", "", "2"),
                ("ctx", "3", "3"),
            ]
        );
        assert_eq!((columns, first), (19, 3));
        let (rows, _, first) = diff_rows(diff, true);
        assert_eq!(rows[1].kind, "removed");
        assert_eq!(first, 1);
    }
}
