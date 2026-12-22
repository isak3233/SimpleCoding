//! Omvandling från appens data till Slint-modellerna.

use crate::app::helpers::{GroupOpenState, HelperGroup, split_tasks};
use crate::chat::Item;
use crate::markdown::{self, Align, Kind};
use crate::{
    ChatItem, MainWindow, MdBlock, Mono, SideRow, TableCell, TableRow, TaskCard, TaskGroup,
    ToolStep,
};
use sc_core::{Project, Role, Session, Task};
use slint::fontique_012::{fontique::GenericFamily, shared_collection};
use slint::{ComponentHandle, Model, ModelRc, SharedString, StyledText, VecModel};
use std::sync::LazyLock;

/// The real name of the system's monospace font.
fn mono_family() -> SharedString {
    let mut fonts = shared_collection();
    // macOS answers Courier for the generic family.
    if fonts.family_by_name("Menlo").is_some() {
        return "Menlo".into();
    }
    let id = fonts.generic_families(GenericFamily::Monospace).next();
    id.and_then(|id| fonts.family_name(id).map(Into::into))
        .unwrap_or_else(|| "monospace".into())
}

pub fn set_mono_font(window: &MainWindow) {
    static FAMILY: LazyLock<String> = LazyLock::new(|| mono_family().into());
    window.global::<Mono>().set_family(FAMILY.as_str().into());
}

fn styled(text: &str) -> StyledText {
    StyledText::from_markdown(text).unwrap_or_else(|_| StyledText::from_plain_text(text))
}

fn header_styled(text: &str) -> StyledText {
    if text.trim().is_empty() {
        return StyledText::default();
    }
    let md = markdown::bold_markdown(text);
    StyledText::from_markdown(&md)
        .or_else(|_| StyledText::from_markdown(text))
        .unwrap_or_else(|_| StyledText::from_plain_text(text))
}

fn table_rows(table: &markdown::Table) -> ModelRc<TableRow> {
    let weights = table.weights();
    let min_chars = table.min_chars();
    let min_total: usize = min_chars.iter().sum();
    let rows: Vec<TableRow> = table
        .rows
        .iter()
        .enumerate()
        .map(|(ri, row)| {
            let is_header = table.header && ri == 0;
            let cells: Vec<TableCell> = row
                .iter()
                .enumerate()
                .map(|(ci, cell)| TableCell {
                    text: cell.as_str().into(),
                    styled: if is_header {
                        header_styled(cell)
                    } else {
                        styled(cell)
                    },
                    share: weights.get(ci).copied().unwrap_or(1.0),
                    min_chars: min_chars.get(ci).copied().unwrap_or(0) as i32,
                    min_total: min_total as i32,
                    align: table.align.get(ci).copied().unwrap_or(Align::Left).code(),
                })
                .collect();
            TableRow {
                header: is_header,
                cells: ModelRc::new(VecModel::from(cells)),
            }
        })
        .collect();
    ModelRc::new(VecModel::from(rows))
}

fn empty_table_rows() -> ModelRc<TableRow> {
    ModelRc::default()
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
            nowrap: b.kind == Kind::Code && markdown::has_box_drawing(&b.text),
            table_rows: b
                .table
                .as_ref()
                .map(table_rows)
                .unwrap_or_else(empty_table_rows),
            text: b.text.into(),
        })
        .collect()
}

fn cell_eq(a: &TableCell, b: &TableCell) -> bool {
    a.text == b.text
        && a.align == b.align
        && a.min_chars == b.min_chars
        && a.min_total == b.min_total
        && (a.share - b.share).abs() < 1e-5
}

fn row_eq(a: &TableRow, b: &TableRow) -> bool {
    a.header == b.header
        && a.cells.row_count() == b.cells.row_count()
        && (0..a.cells.row_count()).all(|i| {
            a.cells
                .row_data(i)
                .zip(b.cells.row_data(i))
                .is_some_and(|(x, y)| cell_eq(&x, &y))
        })
}

fn sync_table_rows(existing: &ModelRc<TableRow>, next: &ModelRc<TableRow>) -> bool {
    let Some(model) = existing.as_any().downcast_ref::<VecModel<TableRow>>() else {
        return false;
    };
    let next_len = next.row_count();
    for r in 0..next_len {
        let nr = next.row_data(r).unwrap();
        if r < model.row_count() {
            let cur = model.row_data(r).unwrap();
            if !row_eq(&cur, &nr) {
                if cur.header == nr.header
                    && let Some(cells_model) =
                        cur.cells.as_any().downcast_ref::<VecModel<TableCell>>()
                {
                    let nc_len = nr.cells.row_count();
                    for c in 0..nc_len {
                        let nc = nr.cells.row_data(c).unwrap();
                        if c < cells_model.row_count() {
                            if !cell_eq(&cells_model.row_data(c).unwrap(), &nc) {
                                cells_model.set_row_data(c, nc);
                            }
                        } else {
                            cells_model.push(nc);
                        }
                    }
                    while cells_model.row_count() > nc_len {
                        cells_model.remove(cells_model.row_count() - 1);
                    }
                } else {
                    model.set_row_data(r, nr);
                }
            }
        } else {
            model.push(nr);
        }
    }
    while model.row_count() > next_len {
        model.remove(model.row_count() - 1);
    }
    true
}

pub fn sync_blocks(existing: &ModelRc<MdBlock>, next: &ModelRc<MdBlock>) -> bool {
    let Some(model) = existing.as_any().downcast_ref::<VecModel<MdBlock>>() else {
        return false;
    };
    let next_len = next.row_count();
    for i in 0..next_len {
        let nb = next.row_data(i).unwrap();
        if i < model.row_count() {
            let mut cur = model.row_data(i).unwrap();
            if cur.kind == nb.kind && cur.text == nb.text && cur.nowrap == nb.nowrap {
                continue;
            }
            if cur.kind == "table"
                && nb.kind == "table"
                && sync_table_rows(&cur.table_rows, &nb.table_rows)
            {
                cur.text = nb.text;
                model.set_row_data(i, cur);
            } else {
                model.set_row_data(i, nb);
            }
        } else {
            model.push(nb);
        }
    }
    while model.row_count() > next_len {
        model.remove(model.row_count() - 1);
    }
    true
}

pub fn update_chat_item_in_place(
    model: &VecModel<ChatItem>,
    row_idx: usize,
    next: &ChatItem,
) -> bool {
    let Some(mut cur) = model.row_data(row_idx) else {
        return false;
    };
    if cur.role == "tool" || next.role == "tool" || cur.role != next.role || cur.title != next.title
    {
        return false;
    }
    if !sync_blocks(&cur.blocks, &next.blocks) || !sync_blocks(&cur.detail, &next.detail) {
        return false;
    }
    if cur.sent != next.sent || cur.open != next.open || cur.expanded != next.expanded {
        cur.sent = next.sent.clone();
        cur.open = next.open;
        cur.expanded = next.expanded;
        model.set_row_data(row_idx, cur);
    }
    true
}

// Keep ordinary logs in a single selectable block, including lines starting
// with a dash. Only split patch output into individually tinted lines.
fn tool_output(output: &str) -> Vec<MdBlock> {
    let literal = |kind: &str, text: &str| MdBlock {
        kind: kind.into(),
        text: text.into(),
        styled: StyledText::default(),
        nowrap: false,
        table_rows: empty_table_rows(),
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
            nowrap: false,
            table_rows: empty_table_rows(),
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
                let approval = sc_core::approval::kind(&item.msg.title);
                let (name, failed) = if approval.is_some() {
                    (item.msg.title.as_str(), false)
                } else {
                    sc_core::tools::parse_name(&item.msg.title)
                };
                let denied = approval == Some(sc_core::ApprovalKind::Denied);
                let summary = sc_core::tools::one_line_summary(&item.msg.body);
                let (step_blocks, step_detail) = if item.expanded {
                    if approval.is_some() {
                        let body = if item.msg.body.is_empty() {
                            Vec::new()
                        } else {
                            vec![MdBlock {
                                kind: "code".into(),
                                text: item.msg.body.as_str().into(),
                                styled: StyledText::default(),
                                nowrap: false,
                                table_rows: empty_table_rows(),
                            }]
                        };
                        let who = sc_core::approval::answered(
                            &item.msg.detail,
                            item.msg.created_at / 1000,
                        );
                        let detail = if who.is_empty() {
                            Vec::new()
                        } else {
                            vec![MdBlock {
                                kind: "p".into(),
                                text: who.as_str().into(),
                                styled: StyledText::from_plain_text(&who),
                                nowrap: false,
                                table_rows: empty_table_rows(),
                            }]
                        };
                        (body, detail)
                    } else {
                        (blocks(&item.msg.body), tool_output(&item.msg.detail))
                    }
                } else {
                    (Vec::new(), Vec::new())
                };
                Some(ToolStep {
                    item_index: idx as i32,
                    name: name.into(),
                    summary: summary.into(),
                    open: item.open,
                    failed,
                    denied,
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
        id: t.id.to_string().into(),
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

pub fn sync_task_groups(
    model: &VecModel<TaskGroup>,
    chat_id: uuid::Uuid,
    tasks: &[Task],
    groups: &GroupOpenState,
    expanded_tasks: &[uuid::Uuid],
) -> bool {
    let (in_progress, done) = split_tasks(tasks);
    let desired: Vec<(SharedString, SharedString, bool, Vec<TaskCard>)> = [
        (HelperGroup::InProgress, in_progress),
        (HelperGroup::Done, done),
    ]
    .into_iter()
    .filter(|(_, items)| !items.is_empty())
    .map(|(group, items)| {
        let open = groups.is_open(chat_id, group);
        let cards: Vec<TaskCard> = items
            .into_iter()
            .map(|t| task_card(t, expanded_tasks.contains(&t.id)))
            .collect();
        (
            group.id().into(),
            group.title(cards.len()).into(),
            open,
            cards,
        )
    })
    .collect();

    let mut changed = false;
    for i in (0..model.row_count()).rev() {
        let id = model.row_data(i).unwrap().id;
        if !desired.iter().any(|(gid, _, _, _)| *gid == id) {
            model.remove(i);
            changed = true;
        }
    }
    for (gi, (group_id, title, expanded, cards)) in desired.into_iter().enumerate() {
        let existing_same =
            gi < model.row_count() && model.row_data(gi).is_some_and(|g| g.id == group_id);
        if existing_same {
            let mut row = model.row_data(gi).unwrap();
            let inner = row
                .tasks
                .as_any()
                .downcast_ref::<VecModel<TaskCard>>()
                .expect("mutable task card model");
            if sync_task_cards(inner, cards) {
                changed = true;
            }
            if row.title != title || row.expanded != expanded {
                row.title = title;
                row.expanded = expanded;
                model.set_row_data(gi, row);
                changed = true;
            }
        } else {
            model.insert(
                gi,
                TaskGroup {
                    id: group_id,
                    title,
                    expanded,
                    tasks: ModelRc::new(VecModel::from(cards)),
                },
            );
            changed = true;
        }
    }
    changed
}

fn sync_task_cards(model: &VecModel<TaskCard>, next: Vec<TaskCard>) -> bool {
    let mut changed = false;
    for i in (0..model.row_count()).rev() {
        let id = model.row_data(i).unwrap().id;
        if !next.iter().any(|c| c.id == id) {
            model.remove(i);
            changed = true;
        }
    }
    for (i, card) in next.into_iter().enumerate() {
        if i < model.row_count() {
            let cur = model.row_data(i).unwrap();
            if cur.id == card.id {
                if cur != card {
                    model.set_row_data(i, card);
                    changed = true;
                }
            } else if let Some(pos) = ((i + 1)..model.row_count())
                .find(|&j| model.row_data(j).is_some_and(|c| c.id == card.id))
            {
                model.remove(pos);
                model.insert(i, card);
                changed = true;
            } else {
                model.insert(i, card);
                changed = true;
            }
        } else {
            model.push(card);
            changed = true;
        }
    }
    changed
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
    pub groups: &'a GroupOpenState,
    pub selected: Option<uuid::Uuid>,
}

pub fn group_row(chat_id: uuid::Uuid, group: HelperGroup, count: usize, expanded: bool) -> SideRow {
    SideRow {
        kind: "group".into(),
        id: chat_id.to_string().into(),
        title: group.title(count).into(),
        subtitle: SharedString::new(),
        leader: SharedString::new(),
        target: SharedString::new(),
        status: group.id().into(),
        selected: false,
        archived: false,
        tasks: count as i32,
        running_tasks: if group == HelperGroup::InProgress {
            count as i32
        } else {
            0
        },
        expanded,
    }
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
            if let Some(tasks) = tasks {
                let (in_progress, done) = split_tasks(tasks);
                for (group, items) in [
                    (HelperGroup::InProgress, in_progress),
                    (HelperGroup::Done, done),
                ] {
                    if items.is_empty() {
                        continue;
                    }
                    let open = helpers.groups.is_open(s.id, group);
                    rows.push(group_row(s.id, group, items.len(), open));
                    if open {
                        for t in items {
                            rows.push(task_row(t, helpers.selected == Some(t.id)));
                        }
                    }
                }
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
        GroupOpenState,
    );

    fn none() -> Helpers<'static> {
        static EMPTY: std::sync::LazyLock<Empty> = std::sync::LazyLock::new(Default::default);
        Helpers {
            counts: &EMPTY.0,
            expanded: &EMPTY.1,
            groups: &EMPTY.2,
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
        let groups = GroupOpenState::default();
        let h = Helpers {
            counts: &counts,
            expanded: &expanded,
            groups: &groups,
            selected: Some(task.id),
        };
        let rows = sidebar(&[p], &[s], None, None, false, &h);
        assert_eq!(rows.len(), 4);
        assert!(rows[1].expanded && rows[1].tasks == 1 && rows[1].running_tasks == 1);
        assert_eq!(rows[2].kind, "group");
        assert_eq!(rows[2].title, "In progress (1)");
        assert_eq!(rows[2].status, "running");
        assert!(rows[2].expanded);
        assert_eq!(rows[3].kind, "task");
        assert_eq!(rows[3].title, "Write the tests");
        assert_eq!(rows[3].leader, "Codex");
        assert_eq!(rows[3].subtitle, "running · gpt-6.3-astra");
        assert!(rows[3].selected);
    }

    #[test]
    fn sidebar_groups_in_progress_and_done_helpers() {
        let p = Project::new("/a", Target::Local);
        let s = Session::new(&p, Provider::Claude);
        let mk = |prompt: &str, status: sc_core::RunStatus| Task {
            id: uuid::Uuid::new_v4(),
            session_id: s.id,
            provider: Provider::Codex,
            model: None,
            prompt: prompt.into(),
            workdir: "/a".into(),
            worktree: None,
            status,
            result: String::new(),
            log: String::new(),
            created_at: 0,
            updated_at: 0,
        };
        let t_done = mk("Finished task", sc_core::RunStatus::Done);
        let t_run = mk("Active task", sc_core::RunStatus::Running);
        let t_err = mk("Failed task", sc_core::RunStatus::Error);
        let counts = [(s.id, (3, 1))].into_iter().collect();
        let expanded = [(s.id, vec![t_done, t_run, t_err])].into_iter().collect();
        let mut groups = GroupOpenState::default();

        let h = Helpers {
            counts: &counts,
            expanded: &expanded,
            groups: &groups,
            selected: None,
        };
        let rows = sidebar(
            std::slice::from_ref(&p),
            std::slice::from_ref(&s),
            None,
            None,
            false,
            &h,
        );
        let summary: Vec<_> = rows
            .iter()
            .map(|r| (r.kind.to_string(), r.title.to_string(), r.expanded))
            .collect();
        assert_eq!(
            summary,
            [
                ("project".into(), "a".into(), false),
                ("chat".into(), "New chat".into(), true),
                ("group".into(), "In progress (1)".into(), true),
                ("task".into(), "Active task".into(), false),
                ("group".into(), "Done (2)".into(), false),
            ]
        );

        // Expand Done: both finished tasks appear, keeping their own statuses.
        groups.toggle(s.id, HelperGroup::Done);
        let h2 = Helpers {
            counts: &counts,
            expanded: &expanded,
            groups: &groups,
            selected: None,
        };
        let rows2 = sidebar(&[p], &[s], None, None, false, &h2);
        let kinds_and_status: Vec<_> = rows2
            .iter()
            .skip(2)
            .map(|r| {
                (
                    r.kind.to_string(),
                    r.title.to_string(),
                    r.status.to_string(),
                )
            })
            .collect();
        assert_eq!(
            kinds_and_status,
            [
                ("group".into(), "In progress (1)".into(), "running".into()),
                ("task".into(), "Active task".into(), "running".into()),
                ("group".into(), "Done (2)".into(), "done".into()),
                ("task".into(), "Finished task".into(), "done".into()),
                ("task".into(), "Failed task".into(), "error".into()),
            ]
        );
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

    #[test]
    fn sync_task_groups_updates_in_place_and_moves_finished_tasks() {
        let chat = uuid::Uuid::new_v4();
        let mk = |prompt: &str, status: sc_core::RunStatus| Task {
            id: uuid::Uuid::new_v4(),
            session_id: chat,
            provider: Provider::Claude,
            model: None,
            prompt: prompt.into(),
            workdir: "/a".into(),
            worktree: None,
            status,
            result: String::new(),
            log: String::new(),
            created_at: 0,
            updated_at: 0,
        };
        let mut t1 = mk("First", sc_core::RunStatus::Running);
        let t2 = mk("Second", sc_core::RunStatus::Running);
        let mut tasks = vec![t1.clone(), t2.clone()];
        let groups = GroupOpenState::collapsed();
        let model = VecModel::<TaskGroup>::default();

        assert!(sync_task_groups(&model, chat, &tasks, &groups, &[t1.id]));
        assert_eq!(model.row_count(), 1);
        let inner_ptr = model.row_data(0).unwrap().tasks.clone();
        // Identical poll does not mutate anything or replace inner model.
        assert!(!sync_task_groups(&model, chat, &tasks, &groups, &[t1.id]));
        assert_eq!(model.row_data(0).unwrap().tasks, inner_ptr);

        // Updating a task log mutates only its card in place, keeping the group's inner model.
        t1.log.push_str("Tool: Read a.rs\n");
        tasks[0] = t1.clone();
        assert!(sync_task_groups(&model, chat, &tasks, &groups, &[t1.id]));
        assert_eq!(model.row_data(0).unwrap().tasks, inner_ptr);
        assert_eq!(
            model.row_data(0).unwrap().tasks.row_data(0).unwrap().log,
            "Tool: Read a.rs\n"
        );

        // Moving t1 to Done keeps In progress (1) and creates Done (1).
        t1.status = sc_core::RunStatus::Done;
        tasks[0] = t1.clone();
        assert!(sync_task_groups(&model, chat, &tasks, &groups, &[t1.id]));
        assert_eq!(model.row_count(), 2);
        assert_eq!(model.row_data(0).unwrap().title, "In progress (1)");
        assert_eq!(model.row_data(0).unwrap().tasks.row_count(), 1);
        assert_eq!(model.row_data(1).unwrap().title, "Done (1)");
        assert_eq!(model.row_data(1).unwrap().tasks.row_count(), 1);
        assert!(
            model
                .row_data(1)
                .unwrap()
                .tasks
                .row_data(0)
                .unwrap()
                .expanded
        );

        // Moving t2 to Done removes In progress and keeps Done's inner model in place.
        let done_ptr = model.row_data(1).unwrap().tasks.clone();
        tasks[1].status = sc_core::RunStatus::Done;
        assert!(sync_task_groups(&model, chat, &tasks, &groups, &[t1.id]));
        assert_eq!(model.row_count(), 1);
        assert_eq!(model.row_data(0).unwrap().id, "done");
        assert_eq!(model.row_data(0).unwrap().title, "Done (2)");
        assert_eq!(model.row_data(0).unwrap().tasks, done_ptr);
        assert_eq!(model.row_data(0).unwrap().tasks.row_count(), 2);
    }

    #[test]
    fn table_conversion_rows_header_align_shares_inline_and_fallback() {
        let md = "\
| Namn | Antal | Detaljer |
|:-----|:-----:|---------:|
| **Äpple** | `3` | [Länk](https://ex.se)<br>rad 2 |
| Päron | Vec<String> | <okänd> tagg |";
        let bs = blocks(md);
        assert_eq!(bs.len(), 1);
        assert_eq!(bs[0].kind, "table");
        assert!(!bs[0].nowrap);

        let rows = &bs[0].table_rows;
        assert_eq!(rows.row_count(), 3);
        assert!(rows.row_data(0).unwrap().header);
        assert!(!rows.row_data(1).unwrap().header);
        assert!(!rows.row_data(2).unwrap().header);

        let h0 = rows.row_data(0).unwrap().cells;
        assert_eq!(h0.row_count(), 3);
        assert_eq!(h0.row_data(0).unwrap().align, 0);
        assert_eq!(h0.row_data(1).unwrap().align, 1);
        assert_eq!(h0.row_data(2).unwrap().align, 2);
        assert_eq!(
            h0.row_data(0).unwrap().styled,
            StyledText::from_markdown("**Namn**").unwrap()
        );
        let share_sum: f32 = (0..3).map(|i| h0.row_data(i).unwrap().share).sum();
        assert!((share_sum - 1.0).abs() < 1e-4);

        let r1 = rows.row_data(1).unwrap().cells;
        assert_eq!(
            r1.row_data(0).unwrap().styled,
            StyledText::from_markdown("**Äpple**").unwrap()
        );
        assert_eq!(
            r1.row_data(1).unwrap().styled,
            StyledText::from_markdown("`3`").unwrap()
        );
        assert_eq!(
            r1.row_data(2).unwrap().styled,
            StyledText::from_markdown("[Länk](https://ex.se)\nrad 2").unwrap()
        );

        let r2 = rows.row_data(2).unwrap().cells;
        assert_eq!(
            r2.row_data(1).unwrap().styled,
            StyledText::from_plain_text("Vec<String>")
        );
        assert_eq!(
            r2.row_data(2).unwrap().styled,
            StyledText::from_plain_text("<okänd> tagg")
        );

        // Headless drawn table keeps header = false on every row.
        let headless = "╭───┬───╮\n│ a │ 1 │\n│ b │ 2 │\n╰───┴───╯";
        let hbs = blocks(headless);
        assert_eq!(hbs[0].kind, "table");
        assert!(!hbs[0].table_rows.row_data(0).unwrap().header);

        // Box-drawing code blocks set nowrap, ordinary code and tool output keep wrapping.
        let tree = "├── src/\n│   └── main.rs\n└── Cargo.toml";
        let tbs = blocks(tree);
        assert_eq!(tbs[0].kind, "code");
        assert!(tbs[0].nowrap);
        let plain_code = blocks("```rust\nlet x = 1;\n```");
        assert_eq!(plain_code[0].kind, "code");
        assert!(!plain_code[0].nowrap);
        let tool = tool_output(tree);
        assert_eq!(tool[0].kind, "code");
        assert!(!tool[0].nowrap);
    }

    #[test]
    fn streaming_table_updates_in_place_without_replacing_models() {
        let sid = uuid::Uuid::new_v4();
        let make = |body: &str| {
            chat_item(&Item {
                msg: sc_core::Message::new(sid, Role::Assistant, "", body),
                open: true,
                tool_id: None,
                expanded: false,
            })
        };
        let model =
            VecModel::<ChatItem>::from(vec![make("Intro\n\n| A | B |\n|---|---|\n| 1 | x")]);
        let blocks_rc = model.row_data(0).unwrap().blocks.clone();
        let table_rc = blocks_rc.row_data(1).unwrap().table_rows.clone();

        let next = make("Intro\n\n| A | B |\n|---|---|\n| 1 | xy |\n| 2 | z |");
        assert!(update_chat_item_in_place(&model, 0, &next));
        assert_eq!(model.row_data(0).unwrap().blocks, blocks_rc);
        assert_eq!(blocks_rc.row_data(1).unwrap().table_rows, table_rc);
        assert_eq!(table_rc.row_count(), 3);
        assert_eq!(
            table_rc
                .row_data(1)
                .unwrap()
                .cells
                .row_data(1)
                .unwrap()
                .text,
            "xy"
        );
        assert_eq!(
            table_rc
                .row_data(2)
                .unwrap()
                .cells
                .row_data(1)
                .unwrap()
                .text,
            "z"
        );
    }

    #[test]
    fn mono_font_is_real_and_fixed_width() {
        use slint::platform::software_renderer::{MinimalSoftwareWindow, RepaintBufferType};

        struct Hidden;
        impl slint::platform::Platform for Hidden {
            fn create_window_adapter(
                &self,
            ) -> Result<std::rc::Rc<dyn slint::platform::WindowAdapter>, slint::PlatformError>
            {
                Ok(MinimalSoftwareWindow::new(RepaintBufferType::NewBuffer))
            }
        }
        slint::slint! {
            #[edition = "1.19"]
            export component Probe inherits Window {
                in property <string> family;
                out property <length> narrow: a.preferred-width;
                out property <length> wide: b.preferred-width;
                a := Text { text: "iiii"; font-family: root.family; }
                b := Text { text: "MMMM"; font-family: root.family; }
            }
        }

        slint::platform::set_platform(Box::new(Hidden)).unwrap();
        let probe = Probe::new().unwrap();
        let family = mono_family();
        assert!(shared_collection().family_by_name(&family).is_some());
        probe.set_family(family);
        assert!(probe.get_narrow() > 0.0);
        assert_eq!(probe.get_narrow(), probe.get_wide());
    }
}
