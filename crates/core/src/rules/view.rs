//! Det datorns och telefonens vy av regelfilerna har gemensamt: listan, rubrikerna och
//! texterna kring den valda filen. Ingen av funktionerna rör disken.

use super::{MAX_BYTES, RuleCopy, RuleEntry, RuleFile, RuleId};
use crate::Provider;

/// Det som är valt i listan.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Selected {
    File(RuleId),
    Copy(String),
}

impl Selected {
    pub fn key(&self) -> String {
        match self {
            Selected::File(id) => format!(
                "file:{}:{}",
                id.file.id(),
                id.account.as_deref().unwrap_or("")
            ),
            Selected::Copy(name) => format!("copy:{name}"),
        }
    }

    pub fn parse(key: &str) -> Option<Selected> {
        if let Some(name) = key.strip_prefix("copy:") {
            return Some(Selected::Copy(name.into()));
        }
        let (file, account) = key.strip_prefix("file:")?.split_once(':')?;
        Some(Selected::File(RuleId {
            file: RuleFile::from_id(file)?,
            account: (!account.is_empty()).then(|| account.into()),
        }))
    }
}

/// Hur sökvägen skrivs för användaren, utan att veta var hemmappen ligger.
pub fn short_path(id: &RuleId) -> String {
    let file = id.file;
    if !file.is_global() {
        return file.relative().into();
    }
    let home = match file.agents()[0] {
        Provider::Claude => "~/.claude",
        Provider::Codex => "~/.codex",
        Provider::Antigravity => "~/.gemini",
    };
    match &id.account {
        Some(account) => format!("{account}: {}", file.relative()),
        None => format!("{home}/{}", file.relative()),
    }
}

/// Visningsnamnet för ett extra konto.
pub type AccountLabel<'a> = dyn Fn(Provider, &str) -> String + 'a;

fn scope(id: &RuleId, account: &AccountLabel) -> String {
    match &id.account {
        Some(a) => format!("Global · {}", account(id.file.agents()[0], a)),
        None if id.file.is_global() => "Global".into(),
        None => "Project".into(),
    }
}

/// En rad i listan.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct Row {
    /// "heading", "file" eller "copy".
    pub kind: &'static str,
    pub key: String,
    pub title: String,
    pub detail: String,
    pub status: &'static str,
    pub exists: bool,
}

/// Listan: en rubrik per agent med dess filer, globala först, och sist kopiorna.
/// Utan `show_all` visas bara huvudfilerna och de som finns.
pub fn rows(
    files: &[RuleEntry],
    copies: &[RuleCopy],
    providers: &[Provider],
    show_all: bool,
    account: &AccountLabel,
) -> Vec<Row> {
    let mut rows = Vec::new();
    if files.is_empty() {
        return rows;
    }
    let heading = |title: &str| Row {
        kind: "heading",
        title: title.into(),
        ..Default::default()
    };
    for &provider in providers {
        rows.push(heading(provider.label()));
        let mut entries: Vec<&RuleEntry> = files
            .iter()
            .filter(|e| e.id.file.agents().contains(&provider))
            .filter(|e| show_all || e.exists || e.id.file.is_main())
            .collect();
        entries.sort_by_key(|e| !e.id.file.is_global());
        rows.extend(entries.into_iter().map(|e| Row {
            kind: "file",
            key: Selected::File(e.id.clone()).key(),
            title: scope(&e.id, account),
            detail: short_path(&e.id),
            status: if e.problem.is_some() {
                "Can't edit"
            } else if e.exists {
                ""
            } else {
                "Not created"
            },
            exists: e.exists,
        }));
    }
    if !copies.is_empty() {
        rows.push(heading("Kept copies"));
        rows.extend(copies.iter().map(|copy| Row {
            kind: "copy",
            key: Selected::Copy(copy.name.clone()).key(),
            title: format!(
                "{} · {}",
                copy.file.relative(),
                crate::message_time::label(copy.at)
            ),
            detail: format!("{} · {}", copy.file.agents()[0].label(), copy.from),
            status: "",
            exists: true,
        }));
    }
    rows
}

/// Texterna ovanför den valda filen.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct Heading {
    /// "" (inget valt), "file" eller "copy".
    pub kind: &'static str,
    pub title: String,
    /// Kort sökväg, eller för en kopia varifrån och när.
    pub detail: String,
    pub hint: String,
    pub problem: String,
}

pub fn heading(
    selected: Option<&Selected>,
    files: &[RuleEntry],
    copies: &[RuleCopy],
    account: &AccountLabel,
) -> Heading {
    match selected {
        Some(Selected::File(id)) if !files.is_empty() => Heading {
            kind: "file",
            title: format!("{} · {}", id.file.relative(), scope(id, account)),
            detail: short_path(id),
            hint: if id.account.is_some() {
                "Only chats that use this subscription read it, instead of the shared global \
                 file. It is not synced."
                    .into()
            } else {
                id.file.hint().into()
            },
            problem: files
                .iter()
                .find(|e| &e.id == id)
                .and_then(|e| e.problem.clone())
                .unwrap_or_default(),
        },
        Some(Selected::Copy(name)) => {
            copies
                .iter()
                .find(|c| &c.name == name)
                .map_or_else(Heading::default, |copy| Heading {
                    kind: "copy",
                    title: format!("Kept copy of {}", copy.file.relative()),
                    detail: format!("{} · {}", copy.from, crate::message_time::label(copy.at)),
                    hint: "No agent reads this copy.".into(),
                    problem: String::new(),
                })
        }
        _ => Heading::default(),
    }
}

/// Varning när agenten inte läser hela filen.
pub fn warning(selected: Option<&Selected>, bytes: usize) -> &'static str {
    match selected {
        Some(Selected::File(id)) => id.file.size_warning(bytes).unwrap_or(""),
        _ => "",
    }
}

pub fn size_label(bytes: usize) -> String {
    let max = MAX_BYTES / 1024;
    if bytes >= 1024 {
        format!("{:.1} / {max} KB", bytes as f64 / 1024.0)
    } else {
        format!("{bytes} B / {max} KB")
    }
}

/// Frågan före borttagning. `synced` = det finns en annan sida som filen synkas med.
pub fn delete_note(selected: &Selected, place: &str, synced: bool) -> String {
    match selected {
        Selected::Copy(_) => "The kept copy is removed for good.".into(),
        Selected::File(id) => {
            let mut note = format!("{} is removed from {place}.", short_path(id));
            if synced && id.file.is_global() && id.account.is_none() {
                note.push_str(
                    " Global files are synced, so it is also removed on the other side. A copy \
                     is then kept.",
                );
            }
            note
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn entry(file: RuleFile, account: Option<&str>, exists: bool) -> RuleEntry {
        RuleEntry {
            id: RuleId {
                file,
                account: account.map(Into::into),
            },
            exists,
            bytes: 0,
            problem: None,
        }
    }

    #[test]
    fn keys_round_trip_and_refuse_anything_else() {
        for selected in [
            Selected::File(RuleFile::ClaudeGlobal.into()),
            Selected::File(RuleId {
                file: RuleFile::CodexGlobal,
                account: Some("work".into()),
            }),
            Selected::Copy("a.b.1.c.md".into()),
        ] {
            assert_eq!(Selected::parse(&selected.key()), Some(selected));
        }
        for key in ["", "file:", "file:passwd:", "file:claude_global", "/etc"] {
            assert_eq!(Selected::parse(key), None, "{key}");
        }
    }

    #[test]
    fn rows_group_by_agent_with_global_first() {
        let files = [
            entry(RuleFile::ClaudeProject, None, false),
            entry(RuleFile::ClaudeLocal, None, false),
            entry(RuleFile::AgentsProject, None, true),
            entry(RuleFile::ClaudeGlobal, None, true),
            entry(RuleFile::ClaudeGlobal, Some("work"), true),
        ];
        let label = |_: Provider, id: &str| id.to_uppercase();
        let shown = |all| -> Vec<String> {
            rows(&files, &[], &Provider::ALL, all, &label)
                .into_iter()
                .map(|r| format!("{} {} {}", r.kind, r.title, r.status))
                .collect()
        };
        assert_eq!(
            shown(false),
            [
                "heading Claude Code ",
                "file Global ",
                "file Global · WORK ",
                "file Project Not created",
                "heading Codex ",
                "file Project ",
                "heading Antigravity ",
                "file Project ",
            ]
        );
        assert_eq!(shown(true).len(), shown(false).len() + 1);
        assert!(rows(&[], &[], &Provider::ALL, true, &label).is_empty());
    }

    #[test]
    fn delete_notes_mention_sync_only_for_synced_files() {
        let global = Selected::File(RuleFile::ClaudeGlobal.into());
        let project = Selected::File(RuleFile::ClaudeProject.into());
        assert!(delete_note(&global, "VM", true).contains("other side"));
        assert!(!delete_note(&global, "VM", false).contains("other side"));
        assert_eq!(
            delete_note(&project, "VM", true),
            "CLAUDE.md is removed from VM."
        );
    }
}
