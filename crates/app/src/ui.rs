//! Omvandling från appens data till Slint-modellerna.

use crate::chat::Item;
use crate::markdown::{self, Kind};
use crate::{ChatItem, MdBlock, SideRow, TaskCard, ToolStep};
use sc_core::{Project, Role, Session, Task};
use slint::{ModelRc, SharedString, StyledText, VecModel};

fn styled(text: &str) -> StyledText {
    StyledText::from_markdown(text).unwrap_or_else(|_| StyledText::from_plain_text(text))
}

pub fn blocks(text: &str) -> Vec<MdBlock> {
    markdown::parse(text)
        .into_iter()
        .map(|b| MdBlock {
            kind: b.kind.id().into(),
            styled: match b.kind {
                Kind::Paragraph | Kind::Bullet | Kind::Quote => styled(&b.text),
                _ => StyledText::default(),
            },
            text: b.text.into(),
        })
        .collect()
}

// Keep ordinary logs in a single selectable block, including lines starting
// with a dash. Only split patch output into individually tinted lines.
fn tool_output(output: &str) -> Vec<MdBlock> {
    let literal = |kind: &str, text: &str| MdBlock {
        kind: kind.into(),
        text: text.into(),
        styled: StyledText::default(),
    };
    if output.is_empty() {
        Vec::new()
    } else if output.starts_with("diff --git ")
        || output.starts_with("--- ")
        || (output.starts_with("- ") && output.contains("\n+ "))
    {
        output
            .lines()
            .map(|line| literal(markdown::diff_line(line).kind.id(), line))
            .collect()
    } else {
        vec![literal("code", output)]
    }
}

pub fn chat_item(item: &Item) -> ChatItem {
    let m = &item.msg;
    if m.role == Role::Info
        && let Some(reply) = m.body.strip_prefix(crate::side::PREFIX)
    {
        return ChatItem {
            role: m.role.id().into(),
            sent: sc_core::message_time::label(m.created_at / 1000).into(),
            title: "side".into(),
            step_label: SharedString::new(),
            failed_label: SharedString::new(),
            run_start: -1,
            blocks: ModelRc::new(VecModel::from(blocks(reply))),
            detail: ModelRc::new(VecModel::from(Vec::<MdBlock>::new())),
            steps: ModelRc::new(VecModel::from(Vec::<ToolStep>::new())),
            open: false,
            expanded: false,
        };
    }
    let blocks = match m.role {
        Role::Info => vec![MdBlock {
            kind: "p".into(),
            text: m.body.as_str().into(),
            styled: StyledText::from_plain_text(&m.body),
        }],
        Role::Assistant => blocks(&crate::questions::strip(&m.body)),
        _ => blocks(&m.body),
    };
    ChatItem {
        role: m.role.id().into(),
        sent: sc_core::message_time::label(m.created_at / 1000).into(),
        title: m.title.as_str().into(),
        step_label: SharedString::new(),
        failed_label: SharedString::new(),
        run_start: -1,
        blocks: ModelRc::new(VecModel::from(blocks)),
        detail: ModelRc::new(VecModel::from(tool_output(&m.detail))),
        steps: ModelRc::new(VecModel::from(Vec::<ToolStep>::new())),
        open: item.open,
        expanded: item.expanded,
    }
}

pub fn tool_run_item(run: &sc_core::tools::ToolRun, items: &[Item], expanded: bool) -> ChatItem {
    let steps = if expanded {
        run.range
            .clone()
            .filter_map(|idx| {
                let item = items.get(idx)?;
                let (name, failed) = sc_core::tools::parse_name(&item.msg.title);
                let summary = sc_core::tools::one_line_summary(&item.msg.body);
                let (step_blocks, step_detail) = if item.expanded {
                    (blocks(&item.msg.body), tool_output(&item.msg.detail))
                } else {
                    (Vec::new(), Vec::new())
                };
                Some(ToolStep {
                    item_index: idx as i32,
                    name: name.into(),
                    summary: summary.into(),
                    open: item.open,
                    failed,
                    expanded: item.expanded,
                    blocks: ModelRc::new(VecModel::from(step_blocks)),
                    detail: ModelRc::new(VecModel::from(step_detail)),
                })
            })
            .collect()
    } else {
        Vec::new()
    };
    ChatItem {
        role: Role::Tool.id().into(),
        sent: SharedString::new(),
        title: run.summary.as_str().into(),
        step_label: run.step_label.as_str().into(),
        failed_label: run.failed_label.as_str().into(),
        run_start: run.range.start as i32,
        blocks: ModelRc::new(VecModel::from(Vec::<MdBlock>::new())),
        detail: ModelRc::new(VecModel::from(Vec::<MdBlock>::new())),
        steps: ModelRc::new(VecModel::from(steps)),
        open: run.running,
        expanded,
    }
}

pub fn task_card(t: &Task, expanded: bool) -> TaskCard {
    TaskCard {
        provider: t.provider.label().into(),
        prompt: t.prompt.as_str().into(),
        status_id: t.status.id().into(),
        status: t.status.label().into(),
        result: t.result.as_str().into(),
        log: t.log.as_str().into(),
        worktree: t.worktree.clone().unwrap_or_default().into(),
        expanded,
    }
}

fn leader_short(s: &Session) -> &'static str {
    s.leader.label()
}

pub fn chat_row(s: &Session, selected: bool, project_name: Option<&str>) -> SideRow {
    let mut subtitle = if s.status == sc_core::RunStatus::Idle {
        "Idle".to_string()
    } else {
        s.status.label().to_string()
    };
    if let Some(p) = project_name {
        subtitle = p.to_string();
    }
    if s.yolo {
        subtitle.push_str(" · Full access");
    }
    SideRow {
        kind: "chat".into(),
        id: s.id.to_string().into(),
        title: s.title.as_str().into(),
        subtitle: subtitle.into(),
        leader: leader_short(s).into(),
        target: s.target.label().into(),
        status: s.status.id().into(),
        selected,
        archived: s.archived,
        tasks: 0,
        running_tasks: 0,
        expanded: false,
    }
}

/// Hjälpagenter i sidopanelen.
pub struct Helpers<'a> {
    pub counts: &'a std::collections::HashMap<uuid::Uuid, (usize, usize)>,
    /// Utfällda chattar och deras uppgifter.
    pub expanded: &'a std::collections::HashMap<uuid::Uuid, Vec<Task>>,
    pub selected: Option<uuid::Uuid>,
}

pub fn task_row(t: &Task, selected: bool) -> SideRow {
    let title = t.short_prompt();
    SideRow {
        kind: "task".into(),
        id: t.id.to_string().into(),
        title: title.into(),
        subtitle: match &t.model {
            Some(m) => format!("{} · {m}", t.status.label()),
            None => t.status.label().to_string(),
        }
        .into(),
        leader: t.provider.label().into(),
        target: SharedString::new(),
        status: t.status.id().into(),
        selected,
        archived: false,
        tasks: 0,
        running_tasks: 0,
        expanded: false,
    }
}

pub fn project_row(p: &Project) -> SideRow {
    SideRow {
        kind: "project".into(),
        id: p.id.to_string().into(),
        title: p.name.as_str().into(),
        subtitle: p.path.as_str().into(),
        leader: SharedString::new(),
        target: match &p.target {
            sc_core::Target::Local => SharedString::new(),
            t => t.label().into(),
        },
        status: SharedString::new(),
        selected: false,
        archived: false,
        tasks: 0,
        running_tasks: 0,
        expanded: false,
    }
}

/// Sessioner grupperade per projekt. Projekten står i fast ordning (namn, som de kommer
/// från databasen) så att de inte hoppar när en chat skapas eller tas bort; chattarna
/// i varje projekt står med den senast ändrade först.
pub fn sidebar(
    projects: &[Project],
    sessions: &[Session],
    current: Option<uuid::Uuid>,
    filter: Option<&[uuid::Uuid]>,
    show_archived: bool,
    helpers: &Helpers,
) -> Vec<SideRow> {
    let mut rows = Vec::new();
    for p in projects {
        let chats: Vec<&Session> = sessions
            .iter()
            .filter(|s| s.project_id == p.id)
            .filter(|s| show_archived || !s.archived)
            .filter(|s| filter.is_none_or(|f| f.contains(&s.id)))
            .collect();
        if filter.is_some() && chats.is_empty() {
            continue;
        }
        rows.push(project_row(p));
        for s in chats {
            let mut row = chat_row(s, Some(s.id) == current, None);
            let (total, running) = helpers.counts.get(&s.id).copied().unwrap_or((0, 0));
            row.tasks = total as i32;
            row.running_tasks = running as i32;
            let tasks = helpers.expanded.get(&s.id);
            row.expanded = tasks.is_some();
            rows.push(row);
            for t in tasks.into_iter().flatten() {
                rows.push(task_row(t, helpers.selected == Some(t.id)));
            }
        }
    }
    rows
}

#[cfg(test)]
mod tests {
    use super::*;
    use sc_core::{Provider, Target};

    type Empty = (
        std::collections::HashMap<uuid::Uuid, (usize, usize)>,
        std::collections::HashMap<uuid::Uuid, Vec<Task>>,
    );

    fn none() -> Helpers<'static> {
        static EMPTY: std::sync::LazyLock<Empty> = std::sync::LazyLock::new(Default::default);
        Helpers {
            counts: &EMPTY.0,
            expanded: &EMPTY.1,
            selected: None,
        }
    }

    #[test]
    fn expanded_chat_lists_its_helper_agents() {
        let p = Project::new("/a", Target::Local);
        let s = Session::new(&p, Provider::Claude);
        let task = Task {
            id: uuid::Uuid::new_v4(),
            session_id: s.id,
            provider: Provider::Codex,
            model: Some("gpt-6.3-astra".into()),
            prompt: "\nWrite the tests\nmore".into(),
            workdir: "/a".into(),
            worktree: None,
            status: sc_core::RunStatus::Running,
            result: String::new(),
            log: String::new(),
            created_at: 0,
            updated_at: 0,
        };
        let counts = [(s.id, (1, 1))].into_iter().collect();
        let expanded = [(s.id, vec![task.clone()])].into_iter().collect();
        let h = Helpers {
            counts: &counts,
            expanded: &expanded,
            selected: Some(task.id),
        };
        let rows = sidebar(&[p], &[s], None, None, false, &h);
        assert_eq!(rows.len(), 3);
        assert!(rows[1].expanded && rows[1].tasks == 1 && rows[1].running_tasks == 1);
        assert_eq!(rows[2].kind, "task");
        assert_eq!(rows[2].title, "Write the tests");
        assert_eq!(rows[2].leader, "Codex");
        assert_eq!(rows[2].subtitle, "running · gpt-6.3-astra");
        assert!(rows[2].selected);
    }

    #[test]
    fn projects_keep_their_order_and_archived_chats_are_hidden() {
        let a = Project::new("/a", Target::Local);
        let b = Project::new("/b", Target::Local);
        let mut old = Session::new(&a, Provider::Claude);
        old.archived = true;
        let new = Session::new(&b, Provider::Claude);
        let rows = sidebar(
            &[a.clone(), b.clone()],
            &[new.clone(), old.clone()],
            None,
            None,
            false,
            &none(),
        );
        let titles: Vec<_> = rows.iter().map(|r| r.title.to_string()).collect();
        assert_eq!(titles, ["a", "b", "New chat"]);
        let rows = sidebar(&[a, b], &[new, old], None, None, true, &none());
        assert_eq!(rows.len(), 4);
        assert!(rows[1].archived);
    }

    #[test]
    fn sidebar_groups_chats_under_projects() {
        let old = Project::new("/a", Target::Local);
        let new = Project::new("/b", Target::Local);
        let mut s1 = Session::new(&old, Provider::Claude);
        s1.updated_at = 1;
        let mut s2 = Session::new(&new, Provider::Codex);
        s2.updated_at = 2;
        let rows = sidebar(
            &[new.clone(), old.clone()],
            &[s2.clone(), s1.clone()],
            Some(s1.id),
            None,
            false,
            &none(),
        );
        let kinds: Vec<_> = rows
            .iter()
            .map(|r| (r.kind.to_string(), r.title.to_string()))
            .collect();
        assert_eq!(
            kinds,
            [
                ("project".into(), "b".into()),
                ("chat".into(), "New chat".into()),
                ("project".into(), "a".into()),
                ("chat".into(), "New chat".into())
            ]
        );
        assert!(rows[3].selected);
        let filtered = sidebar(
            &[old, new],
            &[s2, s1.clone()],
            None,
            Some(&[s1.id]),
            false,
            &none(),
        );
        assert_eq!(filtered.len(), 2);
        assert_eq!(filtered[1].id, s1.id.to_string());
    }

    #[test]
    fn plain_text_with_angle_brackets_still_renders() {
        let b = blocks("Vec<String> är <okänd> tagg");
        assert_eq!(b.len(), 1);
        assert_eq!(b[0].kind, "p");
    }

    #[test]
    fn distinguishes_patch_results_from_command_logs() {
        let patch = tool_output("- old\n+ new");
        assert_eq!(patch[0].kind, "del");
        assert_eq!(patch[1].kind, "add");
        let log = tool_output("- one\n- two");
        assert_eq!(log.len(), 1);
        assert_eq!(log[0].kind, "code");
    }
}
