//! Shared helpers for project `ROADMAP.md` and `FIXES.md` files:
//! auto-creation, open checklist extraction, and conflict-free 3-way merging.

use std::collections::HashSet;
use std::path::Path;

pub const ROADMAP_FILE: &str = "ROADMAP.md";
pub const FIXES_FILE: &str = "FIXES.md";
pub const DEFAULT_ROADMAP: &str = "# Roadmap\n";
pub const DEFAULT_FIXES: &str = "# Fixes\n";
pub const MAX_BYTES: usize = 262_144;

/// Ensures `ROADMAP.md` and `FIXES.md` exist inside `workdir`. Never overwrites existing files.
pub fn ensure_project_files(workdir: &Path) {
    if !workdir.is_dir() {
        return;
    }
    for (name, default_text) in [(ROADMAP_FILE, DEFAULT_ROADMAP), (FIXES_FILE, DEFAULT_FIXES)] {
        let path = workdir.join(name);
        if !path.exists() {
            let _ = std::fs::write(path, default_text);
        }
    }
}

/// Parses a single markdown checklist line. Returns `(checked, text)`.
fn parse_checklist_line(line: &str) -> Option<(bool, &str)> {
    let trimmed = line.trim_start();
    let rest = trimmed
        .strip_prefix("- [")
        .or_else(|| trimmed.strip_prefix("* ["))?;
    let (mark, body) = rest.split_once(']')?;
    let checked = match mark.trim() {
        "" => false,
        "x" | "X" => true,
        _ => return None,
    };
    let text = body.strip_prefix(' ').unwrap_or(body).trim();
    if text.is_empty() {
        return None;
    }
    Some((checked, text))
}

fn normalized_key(text: &str) -> String {
    text.split_whitespace()
        .collect::<Vec<_>>()
        .join(" ")
        .to_lowercase()
}

/// Returns every open (`- [ ]` / `* [ ]`) checklist item in `markdown`, including indented continuations.
pub fn open_items(markdown: &str) -> Vec<String> {
    let mut items = Vec::new();
    let mut current: Option<String> = None;
    for line in markdown.lines() {
        if let Some((checked, text)) = parse_checklist_line(line) {
            if let Some(prev) = current.take() {
                items.push(prev);
            }
            if !checked {
                current = Some(text.to_string());
            }
        } else if let Some(ref mut prev) = current {
            let is_indented = line.starts_with("  ") || line.starts_with('\t');
            let trimmed = line.trim();
            if is_indented && !trimmed.is_empty() {
                prev.push(' ');
                prev.push_str(trimmed);
            } else {
                items.push(current.take().unwrap());
            }
        }
    }
    if let Some(last) = current {
        items.push(last);
    }
    items
}

/// Count of open checklist items in `markdown`.
pub fn open_count(markdown: &str) -> usize {
    open_items(markdown).len()
}

/// Renders only the open checklist items as markdown (`- [ ] ...`), or empty string if none.
pub fn open_markdown(markdown: &str) -> String {
    let items = open_items(markdown);
    if items.is_empty() {
        String::new()
    } else {
        items
            .into_iter()
            .map(|item| format!("- [ ] {item}"))
            .collect::<Vec<_>>()
            .join("\n")
    }
}

/// Normalizes line endings to `\n`.
pub fn normalize_text(text: &str) -> String {
    text.replace("\r\n", "\n")
}

/// Conflict-free 3-way merge for checklist-based `ROADMAP.md` / `FIXES.md` files.
///
/// - If one side matches `base`, the other side wins cleanly.
/// - Otherwise preserves `local`'s lines/order, upgrades checklist items to `[x]` if checked on
///   either side, and appends new lines/items added on `remote` that aren't in `local` or deleted
///   relative to `base`.
pub fn merge_notes(base: &str, local: &str, remote: &str) -> String {
    let base = normalize_text(base);
    let local = normalize_text(local);
    let remote = normalize_text(remote);
    if local == remote {
        return local;
    }
    if local == base {
        return remote;
    }
    if remote == base {
        return local;
    }

    let base_keys: HashSet<String> = base
        .lines()
        .filter_map(|l| parse_checklist_line(l).map(|(_, t)| normalized_key(t)))
        .collect();
    let local_keys: HashSet<String> = local
        .lines()
        .filter_map(|l| parse_checklist_line(l).map(|(_, t)| normalized_key(t)))
        .collect();
    let mut remote_checked: HashSet<String> = HashSet::new();
    for line in remote.lines() {
        if let Some((true, text)) = parse_checklist_line(line) {
            remote_checked.insert(normalized_key(text));
        }
    }

    let mut out_lines: Vec<String> = Vec::new();
    for line in local.lines() {
        if let Some((false, text)) = parse_checklist_line(line) {
            let key = normalized_key(text);
            if remote_checked.contains(&key) {
                let indent: String = line.chars().take_while(|c| c.is_whitespace()).collect();
                out_lines.push(format!("{indent}- [x] {text}"));
                continue;
            }
        }
        out_lines.push(line.to_string());
    }

    let local_plain: HashSet<&str> = local.lines().map(str::trim).collect();
    for line in remote.lines() {
        let trimmed = line.trim();
        if trimmed.is_empty() {
            continue;
        }
        if let Some((_, text)) = parse_checklist_line(line) {
            let key = normalized_key(text);
            if !local_keys.contains(&key) && !base_keys.contains(&key) {
                out_lines.push(line.to_string());
            }
        } else if !local_plain.contains(trimmed) && !base.lines().any(|b| b.trim() == trimmed) {
            out_lines.push(line.to_string());
        }
    }

    let mut merged = out_lines.join("\n");
    if (local.ends_with('\n') || remote.ends_with('\n')) && !merged.is_empty() {
        merged.push('\n');
    }
    merged
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn ensure_project_files_creates_missing_without_overwriting() {
        let dir = std::env::temp_dir().join(format!("sc-core-notes-{}", uuid::Uuid::new_v4()));
        std::fs::create_dir_all(&dir).unwrap();
        let roadmap = dir.join(ROADMAP_FILE);
        std::fs::write(&roadmap, "# Roadmap\n- [ ] Keep me\n").unwrap();

        ensure_project_files(&dir);

        assert_eq!(
            std::fs::read_to_string(&roadmap).unwrap(),
            "# Roadmap\n- [ ] Keep me\n"
        );
        assert_eq!(
            std::fs::read_to_string(dir.join(FIXES_FILE)).unwrap(),
            DEFAULT_FIXES
        );
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn parses_open_items_and_renders_markdown() {
        let md = "\
# Roadmap
- [x] Done item
- [ ] Open one
  continued here
* [ ] Open two
- [X] Also done
- Regular bullet
";
        assert_eq!(open_items(md), vec!["Open one continued here", "Open two"]);
        assert_eq!(open_count(md), 2);
        assert_eq!(
            open_markdown(md),
            "- [ ] Open one continued here\n- [ ] Open two"
        );
        assert_eq!(open_markdown("- [x] All done"), "");
    }

    #[test]
    fn merges_divergent_notes_without_losing_items_or_checks() {
        let base = "# Roadmap\n- [ ] Shared\n- [ ] Old\n";
        let local = "# Roadmap\n- [ ] Shared\n- [x] Old\n- [ ] Local item\n";
        let remote = "# Roadmap\n- [x] Shared\n- [ ] Old\n- [ ] Remote item\n";

        let merged = merge_notes(base, local, remote);
        assert_eq!(
            merged,
            "# Roadmap\n- [x] Shared\n- [x] Old\n- [ ] Local item\n- [ ] Remote item\n"
        );

        assert_eq!(merge_notes(base, base, remote), remote);
        assert_eq!(merge_notes(base, local, base), local);
        assert_eq!(merge_notes(base, remote, remote), remote);
    }
}
