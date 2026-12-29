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
}

impl App {
    pub fn refresh_git(&mut self) {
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

    pub fn select_diff_file(&mut self, path: &str) {
        if path.is_empty() {
            return;
        }
        let Some(session) = self.current_session().cloned() else {
            return;
        };
        self.git.selected_file = path.to_string();
        self.git.diff_text.clear();
        self.git.diff_truncated = false;
        self.git.loading = true;
        self.sync_git_ui();
        let workdir = session.workdir.clone();
        let rel = path.to_string();
        match session.target {
            Target::Local => {
                let req_id = self.git.request_id;
                std::thread::spawn(move || {
                    let info = sc_adapters::git::file_diff(std::path::Path::new(&workdir), &rel);
                    post(move |a| {
                        if a.git.request_id != req_id {
                            return;
                        }
                        a.apply_git_file_diff(
                            &workdir,
                            &rel,
                            info.diff,
                            info.truncated,
                            info.error,
                        );
                    });
                });
            }
            Target::Remote { name } => {
                let _ = crate::remote::send_git_request(
                    self,
                    &name,
                    sc_core::protocol::ClientMsg::GitFileDiff { workdir, path: rel },
                );
            }
        }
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
        let still_exists = !self.git.selected_file.is_empty()
            && self
                .git
                .files
                .iter()
                .any(|f| f.path == self.git.selected_file);
        if !still_exists {
            self.git.selected_file = self
                .git
                .files
                .first()
                .map(|f| f.path.clone())
                .unwrap_or_default();
            self.git.diff_text.clear();
            self.git.diff_truncated = false;
            if self.window.get_diff_panel_open() && !self.git.selected_file.is_empty() {
                let first = self.git.selected_file.clone();
                self.select_diff_file(&first);
                return;
            }
        }
        self.sync_git_ui();
    }

    pub(crate) fn apply_git_file_diff(
        &mut self,
        workdir: &str,
        path: &str,
        diff: String,
        truncated: bool,
        error: Option<String>,
    ) {
        if self.git.workdir != workdir || self.git.selected_file != path {
            return;
        }
        self.git.loading = false;
        self.git.diff_text = diff;
        self.git.diff_truncated = truncated;
        if let Some(err) = error {
            self.git.error = err;
        }
        self.sync_git_ui();
    }

    fn clear_git_ui(&mut self) {
        self.git = GitUi::default();
        self.window.set_diff_panel_open(false);
        self.sync_git_ui();
    }

    fn sync_git_ui(&self) {
        let w = &self.window;
        w.set_git_is_repo(self.git.is_repo);
        w.set_git_branch(self.git.branch.as_str().into());
        w.set_git_base_ref(self.git.base_ref.as_str().into());
        w.set_git_loading(self.git.loading);
        w.set_git_error(self.git.error.as_str().into());
        w.set_git_changed_count(self.git.files.len() as i32);
        w.set_git_diff_raw(self.git.diff_text.as_str().into());
        w.set_git_diff_truncated(self.git.diff_truncated);
        w.set_git_selected_file(self.git.selected_file.as_str().into());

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
                let name = std::path::Path::new(&f.path)
                    .file_name()
                    .and_then(|s| s.to_str())
                    .unwrap_or(&f.path)
                    .to_string();
                crate::GitFileRow {
                    path: f.path.as_str().into(),
                    name: name.into(),
                    status: f.status.as_str().into(),
                    additions: f.additions as i32,
                    deletions: f.deletions as i32,
                    selected: f.path == self.git.selected_file,
                }
            })
            .collect();
        w.set_git_files(ModelRc::new(VecModel::from(file_rows)));

        let diff_lines: Vec<crate::DiffLine> = self
            .git
            .diff_text
            .lines()
            .map(|line| {
                let kind = if line.starts_with("@@") {
                    "hunk"
                } else if line.starts_with("+++")
                    || line.starts_with("---")
                    || line.starts_with("diff --git")
                    || line.starts_with("index ")
                {
                    "meta"
                } else if line.starts_with('+') {
                    "add"
                } else if line.starts_with('-') {
                    "del"
                } else {
                    "ctx"
                };
                crate::DiffLine {
                    kind: kind.into(),
                    text: line.into(),
                }
            })
            .collect();
        w.set_git_diff_lines(ModelRc::new(VecModel::from(diff_lines)));
    }
}
