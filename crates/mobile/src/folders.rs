use crate::{Folder, Phone, basename};
use sc_core::protocol::DirEntry;
use slint::ModelRc;
use std::path::Path;

pub fn folder(path: &str) -> Folder {
    Folder {
        name: basename(path).into(),
        path: path.into(),
        ..Default::default()
    }
}

pub fn visible_rows(path: &str, entries: &[DirEntry], show_hidden: bool) -> Vec<Folder> {
    let dir = Path::new(path);
    entries
        .iter()
        .filter(|e| e.is_dir && (show_hidden || !e.hidden))
        .map(|e| Folder {
            path: dir.join(&e.name).display().to_string().into(),
            name: e.name.as_str().into(),
            hidden: e.hidden,
            git: e.git,
        })
        .collect()
}

pub fn show(
    w: &Phone,
    path: &str,
    parent: Option<String>,
    entries: &[DirEntry],
    show_hidden: bool,
) {
    let dir = Path::new(path);
    let mut crumbs: Vec<_> = dir
        .ancestors()
        .filter_map(Path::to_str)
        .map(folder)
        .collect();
    crumbs.reverse();
    let rows = visible_rows(path, entries, show_hidden);
    w.set_directory(path.into());
    w.set_parent_path(parent.unwrap_or_default().into());
    w.set_crumbs(ModelRc::from(crumbs.as_slice()));
    w.set_entries(ModelRc::from(rows.as_slice()));
    w.set_folder_error("".into());
}

pub fn apply_filter(w: &Phone, path: &str, entries: &[DirEntry], show_hidden: bool) {
    let rows = visible_rows(path, entries, show_hidden);
    w.set_entries(ModelRc::from(rows.as_slice()));
}

pub fn child(dir: &str, name: &str) -> anyhow::Result<String> {
    let name = name.trim();
    anyhow::ensure!(
        !dir.is_empty() && !matches!(name, "" | "." | "..") && !name.contains('/'),
        "Enter a single folder name"
    );
    Ok(Path::new(dir).join(name).display().to_string())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn single_child_only() {
        assert_eq!(child("/", "demo").unwrap(), "/demo");
        assert_eq!(child("/home/dev", "app").unwrap(), "/home/dev/app");
        for name in ["..", "../demo", "/tmp", "a/b", " ", "."] {
            assert!(child("/repo", name).is_err());
        }
    }

    #[test]
    fn hidden_filter_and_git_badge() {
        let entries = vec![
            DirEntry {
                name: ".config".into(),
                is_dir: true,
                git: false,
                hidden: true,
            },
            DirEntry {
                name: "demo".into(),
                is_dir: true,
                git: true,
                hidden: false,
            },
            DirEntry {
                name: "readme.md".into(),
                is_dir: false,
                git: false,
                hidden: false,
            },
        ];
        let visible = visible_rows("/home/dev", &entries, false);
        assert_eq!(visible.len(), 1);
        assert_eq!(visible[0].name, "demo");
        assert_eq!(visible[0].path, "/home/dev/demo");
        assert!(visible[0].git);

        let all = visible_rows("/home/dev", &entries, true);
        assert_eq!(all.len(), 2);
        assert_eq!(all[0].name, ".config");
        assert!(all[0].hidden);
    }
}
