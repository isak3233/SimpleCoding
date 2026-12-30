//! Rust-worktrees för samma repo delar target-mapp, så att beroenden inte byggs från noll i
//! varje nytt worktree. Olika repon får olika mappar: annars skriver projekt med samma
//! programnamn över varandras binärer.

use std::path::Path;

/// Kort, stabil nyckel för ett repo, utifrån dess gemensamma `.git`-mapp.
pub(crate) fn repo_key(git_common_dir: &str) -> String {
    let id = uuid::Uuid::new_v5(&uuid::Uuid::NAMESPACE_URL, git_common_dir.as_bytes());
    id.simple().to_string()[..8].to_string()
}

/// `<repots namn>-<nyckel>`, så att mappen går att känna igen.
fn target_name(git_common_dir: &str, key: &str) -> String {
    let common = Path::new(git_common_dir);
    let repo = if common.file_name().is_some_and(|n| n == ".git") {
        common.parent().unwrap_or(common)
    } else {
        common
    };
    let name: String = repo
        .file_name()
        .map(|n| n.to_string_lossy().into_owned())
        .unwrap_or_default()
        .chars()
        .filter(|c| c.is_ascii_alphanumeric() || matches!(c, '-' | '_'))
        .take(24)
        .collect();
    format!("{name}-{key}")
}

/// Skriver `<dir>/.cargo/config.toml`, som cargo läser från alla worktrees under `dir`.
/// En befintlig fil lämnas orörd, så att den går att ändra för hand.
pub(crate) fn write_config(dir: &Path, git_common_dir: &str, key: &str) -> std::io::Result<()> {
    let config = dir.join(".cargo/config.toml");
    let Some(root) = sc_adapters::shared_target_root() else {
        return Ok(());
    };
    if config.exists() {
        return Ok(());
    }
    let target = root.join(target_name(git_common_dir, key));
    let target = target
        .display()
        .to_string()
        .replace('\\', "/")
        .replace('"', "\\\"");
    std::fs::create_dir_all(dir.join(".cargo"))?;
    std::fs::write(
        config,
        format!(
            "# Written by SimpleCoding: all worktrees of this repository share one target \
             folder,\n# so dependencies are built once.\n[build]\ntarget-dir = \"{target}\"\n"
        ),
    )
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn repositories_get_their_own_target_and_edits_are_kept() {
        let tmp = std::env::temp_dir().join(format!("sc-target-{}", uuid::Uuid::new_v4()));
        let (a, b) = ("/x/My App/.git", "/y/My App/.git");
        assert_ne!(repo_key(a), repo_key(b));
        assert_eq!(target_name(a, "k"), "MyApp-k");

        write_config(&tmp, a, &repo_key(a)).unwrap();
        let config = tmp.join(".cargo/config.toml");
        let text = std::fs::read_to_string(&config).unwrap();
        assert!(
            text.contains(&format!("worktree-target/MyApp-{}\"", repo_key(a))),
            "{text}"
        );

        std::fs::write(&config, "mine").unwrap();
        write_config(&tmp, a, &repo_key(a)).unwrap();
        assert_eq!(std::fs::read_to_string(config).unwrap(), "mine");
        std::fs::remove_dir_all(tmp).unwrap();
    }
}
