//! Vilka mappar Claude läser projektinställningar från (testat med Claude Code 2.1.354).
//! `claude -p` frågar aldrig om mappen är betrodd: hooks i `.claude/settings*.json` och
//! servrar i `.mcp.json` startas direkt.

use std::path::{Path, PathBuf};

/// Närmaste mapp med `.git`, utan att fråga git: `core.worktree` i ett främmande repo
/// skulle annars kunna peka ut vilken mapp som helst.
pub fn git_root(dir: &Path) -> Option<PathBuf> {
    let dir = dir.canonicalize().ok()?;
    dir.ancestors()
        .find(|d| d.join(".git").exists())
        .map(Path::to_path_buf)
}

/// I ett länkat worktree läser Claude även huvudrepots `settings.local.json`.
fn main_repo(root: &Path) -> Option<PathBuf> {
    let link = std::fs::read_to_string(root.join(".git")).ok()?;
    let git_dir = root.join(link.trim().strip_prefix("gitdir:")?.trim());
    let common = std::fs::read_to_string(git_dir.join("commondir")).ok()?;
    let common = git_dir.join(common.trim()).canonicalize().ok()?;
    common.parent().map(Path::to_path_buf)
}

/// Har mappen (eller dess repo) egna Claude-inställningar?
pub fn has_claude_settings(workdir: &Path) -> bool {
    let home = sc_core::config::home_dir().and_then(|h| h.canonicalize().ok());
    settings_below(workdir, home.as_deref())
}

/// Hemmappens filer är användarens egna.
fn settings_below(workdir: &Path, home: Option<&Path>) -> bool {
    let Ok(dir) = workdir.canonicalize() else {
        return false;
    };
    let root = git_root(&dir);
    let main = root.as_deref().and_then(main_repo);
    dir.ancestors()
        .chain(main.as_deref())
        .filter(|d| Some(*d) != home)
        .any(|d| {
            ["settings.json", "settings.local.json"]
                .iter()
                .any(|name| d.join(".claude").join(name).exists())
        })
        || dir
            .ancestors()
            .any(|d| Some(d) != home && d.join(".mcp.json").exists())
}

/// Egna inställningar som Claude eller Antigravity kan köra program ur. Användaren får då
/// frågan om mappen är betrodd.
pub fn has_agent_settings(workdir: &Path) -> bool {
    has_claude_settings(workdir) || agy_customizations(workdir).is_some()
}

/// Mappar i ett projekt som agy läser `mcp_config.json`, `hooks.json` och plugins från, och
/// startar program ur utan att fråga (enligt dokumentationen i agy).
const AGY_DIRS: [&str; 4] = [".agents", ".agent", "_agents", "_agent"];

/// Första mappen med egna Antigravity-tillägg i projektet, eller i huvudrepot för ett worktree.
pub fn agy_customizations(workdir: &Path) -> Option<PathBuf> {
    let home = sc_core::config::home_dir().and_then(|h| h.canonicalize().ok());
    agy_below(workdir, home.as_deref())
}

fn agy_below(workdir: &Path, home: Option<&Path>) -> Option<PathBuf> {
    let dir = workdir.canonicalize().ok()?;
    let root = git_root(&dir);
    let main = root.as_deref().and_then(main_repo);
    // Utan git finns ingen gräns uppåt.
    dir.ancestors()
        .take_while(|d| root.as_deref().is_none_or(|r| d.starts_with(r)))
        .chain(main.as_deref())
        .filter(|d| Some(*d) != home)
        .flat_map(|d| AGY_DIRS.map(|name| d.join(name)))
        // Även en länk som pekar fel just nu.
        .find(|p| p.symlink_metadata().is_ok())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn finds_every_file_that_claude_would_load() {
        let tmp = tempfile::tempdir().unwrap();
        let top = tmp.path().canonicalize().unwrap();
        let repo = top.join("repo");
        let sub = repo.join("a/b");
        std::fs::create_dir_all(&sub).unwrap();
        std::fs::create_dir_all(repo.join(".git/worktrees/w")).unwrap();
        let worktree = top.join("w");
        std::fs::create_dir(&worktree).unwrap();
        std::fs::write(
            worktree.join(".git"),
            format!("gitdir: {}\n", repo.join(".git/worktrees/w").display()),
        )
        .unwrap();
        std::fs::write(repo.join(".git/worktrees/w/commondir"), "../..\n").unwrap();
        let found = |dir: &Path| settings_below(dir, None);
        assert!(!found(&sub) && !found(&worktree));
        assert_eq!(git_root(&sub), Some(repo.clone()));

        for (file, dirs) in [
            ("repo/.claude/settings.json", vec![&repo, &sub, &worktree]),
            ("repo/.claude/settings.local.json", vec![&sub, &worktree]),
            ("repo/a/b/.claude/settings.json", vec![&sub]),
            ("repo/a/.claude/settings.json", vec![&sub]),
            (".claude/settings.local.json", vec![&repo, &sub, &worktree]),
            (".mcp.json", vec![&repo, &sub, &worktree]),
        ] {
            let file = top.join(file);
            std::fs::create_dir_all(file.parent().unwrap()).unwrap();
            std::fs::write(&file, "{}").unwrap();
            for dir in dirs {
                assert!(found(dir), "{} from {}", file.display(), dir.display());
            }
            std::fs::remove_file(file).unwrap();
        }
        assert!(!found(&sub) && !found(&worktree));

        for (name, dirs) in [
            ("repo/a/b/.agents", vec![&sub]),
            ("repo/a/_agents", vec![&sub]),
            ("repo/.agent", vec![&repo, &sub, &worktree]),
        ] {
            let folder = top.join(name);
            std::fs::create_dir(&folder).unwrap();
            for dir in dirs {
                assert_eq!(agy_below(dir, None), Some(folder.clone()));
            }
            assert_eq!(agy_below(&sub, folder.parent()), None);
            std::fs::remove_dir(folder).unwrap();
        }
        // Ovanför repot läser agy inget.
        std::fs::create_dir(top.join(".agents")).unwrap();
        assert_eq!(agy_below(&sub, None), None);
        std::fs::create_dir(top.join("plain")).unwrap();
        assert!(agy_below(&top.join("plain"), None).is_some());

        // Användarens egna inställningar i hemmappen räknas inte.
        std::fs::write(repo.join(".mcp.json"), "{}").unwrap();
        assert!(!settings_below(&sub, Some(&repo)));
    }
}
