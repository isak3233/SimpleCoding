//! Omvandling från appens data till Slint-modellerna.

use crate::app::helpers::{GroupOpenState, HelperGroup, split_tasks};
use crate::chat::Item;
use crate::markdown::{self, Align, Kind};
use crate::{ChatItem, MainWindow, MdBlock, Mono, SideRow, TableCell, TableRow, ToolStep};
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

/// Decodes an image byte slice into a small RGBA thumbnail suitable for Slint.
pub fn decode_thumbnail(bytes: &[u8], max_px: u32) -> Option<slint::Image> {
    let img = image::load_from_memory(bytes).ok()?;
    let thumb = img.thumbnail(max_px, max_px).to_rgba8();
    let buf = slint::SharedPixelBuffer::<slint::Rgba8Pixel>::clone_from_slice(
        thumb.as_raw(),
        thumb.width(),
        thumb.height(),
    );
    Some(slint::Image::from_rgba8(buf))
}

/// Loads a cached thumbnail from a local attachment file path.
pub fn thumbnail_from_path(path: &std::path::Path, max_px: u32) -> Option<slint::Image> {
    let bytes = std::fs::read(path).ok()?;
    decode_thumbnail(&bytes, max_px)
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

fn md_block(b: markdown::Block) -> MdBlock {
    MdBlock {
        kind: b.kind.id().into(),
        styled: match b.kind {
            Kind::Paragraph | Kind::Bullet | Kind::Quote => styled(&b.text),
            _ => StyledText::default(),
        },
        nowrap: is_nowrap(&b),
        table_rows: b
            .table
            .as_ref()
            .map(table_rows)
            .unwrap_or_else(empty_table_rows),
        text: b.text.into(),
    }
}

fn is_nowrap(b: &markdown::Block) -> bool {
    b.kind == Kind::Code && markdown::has_box_drawing(&b.text)
}

/// One element per markdown block, for plans, summaries and tool rows.
pub fn blocks(text: &str) -> Vec<MdBlock> {
    markdown::parse(text).into_iter().map(md_block).collect()
}

/// The blocks of a chat message. A selection cannot leave a Slint element, so
/// each run of text becomes one "text" block holding a single `StyledText`.
/// Tables and box drawings stay as they are.
pub(crate) fn message_blocks(text: &str) -> Vec<MdBlock> {
    let mut out = Vec::new();
    let mut run = Vec::new();
    for b in markdown::parse(text) {
        let text_like = matches!(
            b.kind,
            Kind::Paragraph | Kind::Heading | Kind::Bullet | Kind::Quote | Kind::Code
        ) && !is_nowrap(&b);
        if text_like {
            run.push(b);
        } else {
            out.extend(document(&std::mem::take(&mut run)));
            out.push(md_block(b));
        }
    }
    out.extend(document(&run));
    out
}

/// What the "Copy code" controls copy: every code block, and every run of diff lines.
fn code_snippets(text: &str) -> Vec<SharedString> {
    let mut out = Vec::new();
    let mut diff: Vec<String> = Vec::new();
    let flush = |diff: &mut Vec<String>, out: &mut Vec<SharedString>| {
        if !diff.is_empty() {
            out.push(std::mem::take(diff).join("\n").into());
        }
    };
    for b in markdown::parse(text) {
        if matches!(b.kind, Kind::DiffAdd | Kind::DiffDel | Kind::DiffContext) {
            diff.push(b.text);
            continue;
        }
        flush(&mut diff, &mut out);
        if b.kind == Kind::Code && !b.text.is_empty() {
            out.push(b.text.into());
        }
    }
    flush(&mut diff, &mut out);
    out
}

/// Every character as an entity, so that nothing in it is read as markup.
fn escaped(text: &str) -> String {
    text.chars().map(|c| format!("&#{};", c as u32)).collect()
}

/// One block as a markdown paragraph. The empty tag first on every line keeps
/// the line from starting a list, heading or fence of its own.
fn segment(b: &markdown::Block) -> String {
    // Each line as markdown, and as the text to show if that markdown is unsupported.
    let lines: Vec<(String, String)> = match b.kind {
        Kind::Code => b
            .text
            .split('\n')
            .map(|line| {
                let ticks = line.split(|c| c != '`').map(str::len).max().unwrap_or(0) + 1;
                let ticks = "`".repeat(ticks);
                let markup = if line.trim_matches(' ').is_empty() {
                    "&#32;".repeat(line.len())
                } else {
                    format!("{ticks} {line} {ticks}")
                };
                (markup, line.to_string())
            })
            .collect(),
        Kind::Heading => vec![(markdown::bold_markdown(&b.text), b.text.clone())],
        Kind::Bullet => {
            let item = match b.text.strip_prefix("-  ") {
                Some(rest) => format!("• {rest}"),
                None => b.text.clone(),
            };
            vec![(item.clone(), item)]
        }
        // A grey that reads on both the light and the dark theme.
        Kind::Quote => vec![(
            format!(r##"<font color="#8b8b8b">&#x2002;{}</font>"##, b.text),
            format!("\u{2002}{}", b.text),
        )],
        _ => b
            .text
            .split('\n')
            .map(|line| (line.to_string(), line.to_string()))
            .collect(),
    };
    let join = |lines: Vec<String>| {
        lines
            .iter()
            .map(|line| format!("<u></u>{line}"))
            .collect::<Vec<_>>()
            .join("\n")
    };
    let valid = |markup: &str| StyledText::from_markdown(markup).is_ok();
    let whole = join(lines.iter().map(|(markup, _)| markup.clone()).collect());
    if valid(&whole) {
        return whole;
    }
    let by_line = join(
        lines
            .iter()
            .map(|(markup, plain)| {
                if valid(&format!("<u></u>{markup}")) {
                    markup.clone()
                } else {
                    escaped(plain)
                }
            })
            .collect(),
    );
    if valid(&by_line) {
        by_line
    } else {
        join(lines.iter().map(|(_, plain)| escaped(plain)).collect())
    }
}

/// A run of text blocks as one selectable document. Its `text` is the markdown
/// behind it, which is what `sync_blocks` compares.
fn document(run: &[markdown::Block]) -> Option<MdBlock> {
    let mut markup = String::new();
    let mut previous = None;
    for b in run.iter().filter(|b| !b.text.is_empty()) {
        // Single newline between consecutive bullets/quotes keeps them in one paragraph for selection.
        let joined = previous == Some(b.kind) && matches!(b.kind, Kind::Bullet | Kind::Quote);
        if previous.is_some() {
            if joined {
                markup.push('\n');
            } else {
                markup.push_str("\n\n<u></u>\n\n");
            }
        }
        markup.push_str(&segment(b));
        previous = Some(b.kind);
    }
    if markup.is_empty() {
        return None;
    }
    let styled = styled(&markup);
    Some(text_block(&markup, styled))
}

fn text_block(text: &str, styled: StyledText) -> MdBlock {
    MdBlock {
        kind: "text".into(),
        text: text.into(),
        styled,
        nowrap: false,
        table_rows: empty_table_rows(),
    }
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
    if cur.role == "tool"
        || next.role == "tool"
        || cur.role != next.role
        || cur.title != next.title
        || cur.from != next.from
    {
        return false;
    }
    if !sync_blocks(&cur.blocks, &next.blocks) || !sync_blocks(&cur.detail, &next.detail) {
        return false;
    }
    let same_snippets = cur.snippets.iter().eq(next.snippets.iter());
    if cur.sent != next.sent
        || cur.open != next.open
        || cur.expanded != next.expanded
        || cur.source != next.source
        || !same_snippets
    {
        cur.source = next.source.clone();
        if !same_snippets {
            cur.snippets = next.snippets.clone();
        }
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
    chat_item_for(item, None, false)
}

pub fn chat_item_for(
    item: &Item,
    workdir: Option<&std::path::Path>,
    can_open_local: bool,
) -> ChatItem {
    let m = &item.msg;
    let side = (m.role == Role::Info)
        .then(|| m.body.strip_prefix(crate::side::PREFIX))
        .flatten();
    // The markdown behind the message, which "Copy message" copies.
    let source = match m.role {
        Role::Info => side.unwrap_or_default().to_string(),
        Role::Assistant => crate::questions::strip(&m.body),
        _ => m.body.clone(),
    };
    let blocks = match m.role {
        Role::Info if side.is_none() => {
            vec![text_block(&m.body, StyledText::from_plain_text(&m.body))]
        }
        Role::Tool => message_blocks(&source),
        _ => {
            let linked = markdown::prepare_links(&source, workdir, can_open_local);
            message_blocks(&linked)
        }
    };
    let detail = if side.is_some() {
        Vec::new()
    } else {
        tool_output(&m.detail)
    };
    let sender =
        (m.role == Role::User).then(|| sc_core::Sender::resolve(m.sender.as_ref(), &m.body));
    ChatItem {
        from: sender.as_ref().map_or_else(SharedString::new, |s| {
            s.heading(m.title == sc_core::queue::DURING_WORK).into()
        }),
        from_other: sender.is_some_and(|s| !s.is_user()),
        role: m.role.id().into(),
        sent: sc_core::message_time::label(m.created_at / 1000).into(),
        title: side.map_or(m.title.as_str(), |_| "side").into(),
        step_label: SharedString::new(),
        failed_label: SharedString::new(),
        run_start: -1,
        blocks: ModelRc::new(VecModel::from(blocks)),
        snippets: ModelRc::new(VecModel::from(code_snippets(&source))),
        source: source.into(),
        detail: ModelRc::new(VecModel::from(detail)),
        steps: ModelRc::new(VecModel::from(Vec::<ToolStep>::new())),
        images: ModelRc::default(),
        image_paths: ModelRc::default(),
        open: side.is_none() && item.open,
        expanded: side.is_none() && item.expanded,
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
                        (
                            message_blocks(&item.msg.body),
                            tool_output(&item.msg.detail),
                        )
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
        from: SharedString::new(),
        from_other: false,
        role: Role::Tool.id().into(),
        sent: SharedString::new(),
        title: run.summary.as_str().into(),
        step_label: run.step_label.as_str().into(),
        failed_label: run.failed_label.as_str().into(),
        run_start: run.range.start as i32,
        blocks: ModelRc::new(VecModel::from(Vec::<MdBlock>::new())),
        source: SharedString::new(),
        snippets: ModelRc::default(),
        detail: ModelRc::new(VecModel::from(Vec::<MdBlock>::new())),
        steps: ModelRc::new(VecModel::from(steps)),
        images: ModelRc::default(),
        image_paths: ModelRc::default(),
        open: run.running,
        expanded,
    }
}

fn leader_short(s: &Session) -> &'static str {
    s.leader.label()
}

/// Kort engelsk statusrad när chatten väntar på körande hjälpagenter.
pub fn waiting_helpers_label(count: usize) -> String {
    if count == 1 {
        "Waiting for 1 helper".into()
    } else {
        format!("Waiting for {count} helpers")
    }
}

pub fn chat_row(
    s: &Session,
    selected: bool,
    project_name: Option<&str>,
    running_helpers: usize,
    waiting_helpers: usize,
) -> SideRow {
    let waiting = s.status != sc_core::RunStatus::Running && waiting_helpers > 0;
    let mut subtitle = if let Some(p) = project_name {
        p.to_string()
    } else if waiting {
        waiting_helpers_label(waiting_helpers)
    } else if s.status == sc_core::RunStatus::Idle {
        "Idle".to_string()
    } else {
        s.status.label().to_string()
    };
    if s.yolo {
        subtitle.push_str(" · Full access");
    }
    if s.created_by.is_some() {
        subtitle.push_str(" · Created by an agent");
    }
    SideRow {
        kind: "chat".into(),
        id: s.id.to_string().into(),
        title: s.title.as_str().into(),
        subtitle: subtitle.into(),
        leader: leader_short(s).into(),
        target: s.target.label().into(),
        status: if waiting { "waiting" } else { s.status.id() }.into(),
        selected,
        chats: 0,
        archived: s.archived,
        tasks: 0,
        running_tasks: running_helpers as i32,
        expanded: false,
    }
}

/// Hjälpagenter i sidopanelen.
pub struct Helpers<'a> {
    pub counts: &'a std::collections::HashMap<uuid::Uuid, (usize, usize)>,
    /// Antal orapporterade körande hjälpagenter som ledaren väntar på, per chat.
    pub waiting: &'a std::collections::HashMap<uuid::Uuid, usize>,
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
        chats: 0,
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
        chats: 0,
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
        target: SharedString::new(),
        status: SharedString::new(),
        selected: false,
        chats: 0,
        archived: false,
        tasks: 0,
        running_tasks: 0,
        expanded: false,
    }
}

/// Rubrik som delar projektlistan per plats (Local eller VM:ens namn).
fn section_row(target: &sc_core::Target) -> SideRow {
    let title = match target {
        sc_core::Target::Local => "Local",
        sc_core::Target::Remote { name } => name,
    };
    SideRow {
        kind: "section".into(),
        id: target.key().into(),
        title: title.into(),
        subtitle: SharedString::new(),
        leader: SharedString::new(),
        target: SharedString::new(),
        status: SharedString::new(),
        selected: false,
        chats: 0,
        archived: false,
        tasks: 0,
        running_tasks: 0,
        expanded: false,
    }
}

/// Sessioner grupperade per projekt, och projekten per plats: Local först, sedan VM:arna i
/// bokstavsordning. Projekten står i fast ordning (namn, som de kommer från databasen) så
/// att de inte hoppar när en chat skapas eller tas bort; chattarna i varje projekt står
/// med den senast ändrade först.
pub fn sidebar(
    projects: &[Project],
    sessions: &[Session],
    current: Option<uuid::Uuid>,
    filter: Option<&[uuid::Uuid]>,
    show_archived: bool,
    folded: &std::collections::HashSet<uuid::Uuid>,
    helpers: &Helpers,
) -> Vec<SideRow> {
    let mut targets: Vec<&sc_core::Target> = Vec::new();
    for p in projects {
        if !targets.contains(&&p.target) {
            targets.push(&p.target);
        }
    }
    targets.sort_by_key(|t| match t {
        sc_core::Target::Local => (0, String::new(), String::new()),
        sc_core::Target::Remote { name } => (1, name.to_lowercase(), name.clone()),
    });
    let mut rows = Vec::new();
    for target in targets {
        let mut heading = false;
        let mut ordered: Vec<&Project> = projects.iter().filter(|p| &p.target == target).collect();
        ordered.sort_by_key(|p| !sc_core::is_standalone_project(p.id, &p.target));
        for p in ordered {
            let chats: Vec<&Session> = sessions
                .iter()
                .filter(|s| s.project_id == p.id)
                .filter(|s| show_archived || !s.archived)
                .filter(|s| filter.is_none_or(|f| f.contains(&s.id)))
                .collect();
            if filter.is_some() && chats.is_empty() {
                continue;
            }
            if !heading {
                rows.push(section_row(target));
                heading = true;
            }
            let collapsed = filter.is_none() && folded.contains(&p.id);
            let mut project = project_row(p);
            project.chats = chats.len() as i32;
            project.expanded = !collapsed;
            if collapsed {
                project.selected = chats.iter().any(|s| Some(s.id) == current);
                if chats
                    .iter()
                    .any(|s| s.status == sc_core::RunStatus::Running)
                {
                    project.status = "running".into();
                } else if chats
                    .iter()
                    .any(|s| helpers.waiting.get(&s.id).copied().unwrap_or(0) > 0)
                {
                    project.status = "waiting".into();
                }
            }
            rows.push(project);
            if collapsed {
                continue;
            }
            for s in chats {
                let (total, running) = helpers.counts.get(&s.id).copied().unwrap_or((0, 0));
                let waiting = helpers.waiting.get(&s.id).copied().unwrap_or(0);
                let mut row = chat_row(
                    s,
                    Some(s.id) == current && helpers.selected.is_none(),
                    None,
                    running,
                    waiting,
                );
                row.tasks = total as i32;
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
    }
    rows
}

#[cfg(test)]
mod tests {
    use super::*;
    use sc_core::{Provider, Target};

    type Empty = (
        std::collections::HashMap<uuid::Uuid, (usize, usize)>,
        std::collections::HashMap<uuid::Uuid, usize>,
        std::collections::HashMap<uuid::Uuid, Vec<Task>>,
        GroupOpenState,
    );

    fn none() -> Helpers<'static> {
        static EMPTY: std::sync::LazyLock<Empty> = std::sync::LazyLock::new(Default::default);
        Helpers {
            counts: &EMPTY.0,
            waiting: &EMPTY.1,
            expanded: &EMPTY.2,
            groups: &EMPTY.3,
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
        let waiting = [(s.id, 1)].into_iter().collect();
        let expanded = [(s.id, vec![task.clone()])].into_iter().collect();
        let groups = GroupOpenState::default();
        let h = Helpers {
            counts: &counts,
            waiting: &waiting,
            expanded: &expanded,
            groups: &groups,
            selected: Some(task.id),
        };
        let folded = [p.id].into_iter().collect();
        let projects = [p];
        let current = Some(s.id);
        let hit = [s.id];
        let sessions = [s];
        let rows = sidebar(&projects, &sessions, current, None, false, &folded, &h);
        assert_eq!(rows.len(), 2);
        assert_eq!(
            (rows[1].chats, rows[1].expanded, rows[1].selected),
            (1, false, true)
        );
        assert_eq!(rows[1].status, "waiting");
        let rows = sidebar(
            &projects,
            &sessions,
            current,
            Some(&hit),
            false,
            &folded,
            &h,
        );
        assert!(rows[1].expanded && !rows[1].selected);
        assert_eq!(rows.len(), 5);
        assert_eq!(rows[2].status, "waiting");
        assert_eq!(rows[2].subtitle, "Waiting for 1 helper");
        assert!(rows[2].expanded && rows[2].tasks == 1 && rows[2].running_tasks == 1);
        assert_eq!(rows[3].kind, "group");
        assert_eq!(rows[3].title, "In progress (1)");
        assert_eq!(rows[3].status, "running");
        assert!(rows[3].expanded);
        assert_eq!(rows[4].kind, "task");
        assert_eq!(rows[4].title, "Write the tests");
        assert_eq!(rows[4].leader, "Codex");
        assert_eq!(rows[4].subtitle, "running · gpt-6.3-astra");
        assert!(rows[4].selected);
    }

    #[test]
    fn collapsed_project_prefers_running_over_waiting_and_chat_row_formats_waiting() {
        let p = Project::new("/a", Target::Local);
        let mut waiting_chat = Session::new(&p, Provider::Claude);
        waiting_chat.status = sc_core::RunStatus::Done;
        let mut running_chat = Session::new(&p, Provider::Codex);
        running_chat.status = sc_core::RunStatus::Running;
        let counts = [(waiting_chat.id, (2, 2))].into_iter().collect();
        let waiting = [(waiting_chat.id, 2)].into_iter().collect();
        let expanded = Default::default();
        let groups = GroupOpenState::default();
        let h = Helpers {
            counts: &counts,
            waiting: &waiting,
            expanded: &expanded,
            groups: &groups,
            selected: None,
        };
        let folded = [p.id].into_iter().collect();

        // Bara väntande chat i hopfällt projekt -> projektet får "waiting".
        let rows = sidebar(
            std::slice::from_ref(&p),
            std::slice::from_ref(&waiting_chat),
            None,
            None,
            false,
            &folded,
            &h,
        );
        assert_eq!(rows[1].kind, "project");
        assert_eq!(rows[1].status, "waiting");

        // Körande + väntande i samma hopfällda projekt -> "running" vinner.
        let rows = sidebar(
            std::slice::from_ref(&p),
            &[waiting_chat.clone(), running_chat.clone()],
            None,
            None,
            false,
            &folded,
            &h,
        );
        assert_eq!(rows[1].status, "running");

        // En körande chat med körande hjälpagenter visar fortfarande "running", inte "waiting".
        let running_row = chat_row(&running_chat, false, None, 2, 2);
        assert_eq!(running_row.status, "running");

        // En ledig/klar chat med 2 väntande hjälpagenter visar "waiting" och pluraltext.
        let waiting_row = chat_row(&waiting_chat, false, None, 2, 2);
        assert_eq!(waiting_row.status, "waiting");
        assert_eq!(waiting_row.subtitle, "Waiting for 2 helpers");

        // En följdfråga (körande men inte väntande) visar inte "waiting" men behåller räknaren.
        let follow_up_row = chat_row(&waiting_chat, false, None, 1, 0);
        assert_eq!(follow_up_row.status, "done");
        assert_eq!(follow_up_row.subtitle, "done");
        assert_eq!(follow_up_row.running_tasks, 1);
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
        let waiting = [(s.id, 1)].into_iter().collect();
        let expanded = [(s.id, vec![t_done, t_run, t_err])].into_iter().collect();
        let mut groups = GroupOpenState::default();

        let h = Helpers {
            counts: &counts,
            waiting: &waiting,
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
            &Default::default(),
            &h,
        );
        let summary: Vec<_> = rows
            .iter()
            .map(|r| (r.kind.to_string(), r.title.to_string(), r.expanded))
            .collect();
        assert_eq!(
            summary,
            [
                ("section".into(), "Local".into(), false),
                ("project".into(), "a".into(), true),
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
            waiting: &waiting,
            expanded: &expanded,
            groups: &groups,
            selected: None,
        };
        let rows2 = sidebar(&[p], &[s], None, None, false, &Default::default(), &h2);
        let kinds_and_status: Vec<_> = rows2
            .iter()
            .skip(3)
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
            &Default::default(),
            &none(),
        );
        let titles: Vec<_> = rows.iter().map(|r| r.title.to_string()).collect();
        assert_eq!(titles, ["Local", "a", "b", "New chat"]);
        let rows = sidebar(
            &[a, b],
            &[new, old],
            None,
            None,
            true,
            &Default::default(),
            &none(),
        );
        assert_eq!(rows.len(), 5);
        assert!(rows[2].archived);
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
            &Default::default(),
            &none(),
        );
        let kinds: Vec<_> = rows
            .iter()
            .map(|r| (r.kind.to_string(), r.title.to_string()))
            .collect();
        assert_eq!(
            kinds,
            [
                ("section".into(), "Local".into()),
                ("project".into(), "b".into()),
                ("chat".into(), "New chat".into()),
                ("project".into(), "a".into()),
                ("chat".into(), "New chat".into())
            ]
        );
        assert!(rows[4].selected);
        let filtered = sidebar(
            &[old, new],
            &[s2, s1.clone()],
            None,
            Some(&[s1.id]),
            false,
            &Default::default(),
            &none(),
        );
        assert_eq!(filtered.len(), 3);
        assert_eq!(filtered[2].id, s1.id.to_string());
    }

    #[test]
    fn sidebar_sections_local_first_then_vms_by_name() {
        let vm = |name: &str| Target::Remote { name: name.into() };
        let l1 = Project::new("/l1", Target::Local);
        let l2 = Project::new("/l2", Target::Local);
        let beta = Project::new("/beta", vm("beta"));
        let alpha1 = Project::new("/x/alpha1", vm("Alpha"));
        let alpha2 = Project::new("/x/alpha2", vm("Alpha"));
        // Databasordning (namn) blandar plats, men varje rubrik behåller den.
        let projects = [
            alpha1.clone(),
            beta.clone(),
            l1.clone(),
            alpha2.clone(),
            l2.clone(),
        ];
        let s_beta = Session::new(&beta, Provider::Claude);
        let s_l2 = Session::new(&l2, Provider::Claude);
        let sessions = [s_beta.clone(), s_l2.clone()];
        let rows = sidebar(
            &projects,
            &sessions,
            None,
            None,
            false,
            &Default::default(),
            &none(),
        );
        let seq: Vec<_> = rows
            .iter()
            .map(|r| (r.kind.to_string(), r.title.to_string()))
            .collect();
        let row = |k: &str, t: &str| (k.to_string(), t.to_string());
        assert_eq!(
            seq,
            [
                row("section", "Local"),
                row("project", "l1"),
                row("project", "l2"),
                row("chat", "New chat"),
                row("section", "Alpha"),
                row("project", "alpha1"),
                row("project", "alpha2"),
                row("section", "beta"),
                row("project", "beta"),
                row("chat", "New chat"),
            ]
        );
        assert!(rows.iter().all(|r| r.kind == "chat" || r.target.is_empty()));

        // Filtret döljer projekt utan träff, och då också rubriken.
        let filter = [s_l2.id];
        let rows = sidebar(
            &projects,
            &sessions,
            None,
            Some(&filter),
            false,
            &Default::default(),
            &none(),
        );
        let seq: Vec<_> = rows.iter().map(|r| r.kind.to_string()).collect();
        assert_eq!(seq, ["section", "project", "chat"]);
        assert_eq!(rows[0].title, "Local");
        let filter = [s_beta.id];
        let rows = sidebar(
            &projects,
            &sessions,
            None,
            Some(&filter),
            false,
            &Default::default(),
            &none(),
        );
        assert_eq!(rows[0].title, "beta");
        assert_eq!(rows.len(), 3);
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
    fn a_user_turn_is_marked_with_who_wrote_it() {
        let item = |title: &str, sender| {
            let mut msg = sc_core::Message::new(uuid::Uuid::new_v4(), Role::User, title, "hi");
            msg.sender = sender;
            chat_item(&Item {
                msg,
                open: false,
                tool_id: None,
                expanded: false,
            })
        };
        let own = item("", Some(sc_core::Sender::User));
        assert_eq!((own.from.as_str(), own.from_other), ("You", false));
        let old = item("", None);
        assert_eq!((old.from.as_str(), old.from_other), ("You", false));
        let agent = sc_core::Sender::chat(sc_core::Provider::Claude, "Fix login");
        let other = item(sc_core::queue::DURING_WORK, Some(agent));
        assert_eq!(
            (other.from.as_str(), other.from_other),
            ("Claude · Fix login · sent during work", true)
        );
    }

    fn message(body: &str) -> ChatItem {
        chat_item(&Item {
            msg: sc_core::Message::new(uuid::Uuid::new_v4(), Role::Assistant, "", body),
            open: true,
            tool_id: None,
            expanded: false,
        })
    }

    fn kinds(blocks: &[MdBlock]) -> Vec<&str> {
        blocks.iter().map(|b| b.kind.as_str()).collect()
    }

    #[test]
    fn text_blocks_merge_and_tables_and_drawings_stay_apart() {
        let merged = message_blocks(
            "# Head\n\nRead [docs](https://example.com).\n- **item**\n- two\n> quoted\n```rs\n    a();\n\n    b(`x`);\n```\n| A |\n|---|\n| 1 |\n\nafter\n```\n├── a\n└── b\n```\nend",
        );
        assert_eq!(kinds(&merged), ["text", "table", "text", "code", "text"]);
        assert!(merged[3].nowrap);
        let expected = StyledText::from_markdown(concat!(
            "<u></u>**Head**\n\n<u></u>\n\n",
            "<u></u>Read [docs](https://example.com).\n\n<u></u>\n\n",
            "<u></u>• **item**\n\n<u></u>• two\n\n<u></u>\n\n",
            "<u></u><font color=\"#8b8b8b\">&#x2002;quoted</font>\n\n<u></u>\n\n",
            "<u></u>`     a(); `\n<u></u>\n<u></u>``     b(`x`); ``",
        ))
        .unwrap();
        assert_eq!(merged[0].styled, expected);
    }

    #[test]
    fn unsupported_markup_in_a_document_keeps_its_text() {
        let merged = message_blocks(
            "[docs](https://example.com)\n\n<div>not html</div>\nVec<String> ![img](x.png)\n\n---\n[ref]: /url",
        );
        assert_eq!(kinds(&merged), ["text"]);
        let shown = format!("{:?}", merged[0].styled);
        for part in ["not html", "Vec", "String", "img", "---", "ref", "/url"] {
            assert!(shown.contains(part), "missing {part:?} in {shown}");
        }
        // The link on another line survives the fallback.
        assert!(shown.contains("https://example.com"), "{shown}");
    }

    #[test]
    fn code_copies_hold_the_exact_code() {
        let snippets = code_snippets(
            "````md\r\n```\r\n\r\n```\r\n````\r\ntext\r\n```diff\r\n-a\r\n+b\r\n```\r\n```\r\n```\r\n~~~rs\r\n\tunfinished",
        );
        let snippets: Vec<&str> = snippets.iter().map(SharedString::as_str).collect();
        assert_eq!(snippets, ["```\n\n```", "-a\n+b", "\tunfinished"]);
        let item = message("Run\n```sh\nls\n```");
        assert_eq!(item.source, "Run\n```sh\nls\n```");
        assert_eq!(item.snippets.row_data(0).unwrap(), "ls");
    }

    #[test]
    fn streaming_replaces_only_the_changed_document() {
        let start = "One\n\n| A |\n|---|\n| 1 |\n\n```\nlet";
        let model = VecModel::<ChatItem>::from(vec![message(start)]);
        let blocks = model.row_data(0).unwrap().blocks;
        let first = blocks.row_data(0).unwrap();
        let second = blocks.row_data(2).unwrap();

        let next = message(&format!("{start} x = 1;\n```\nDone"));
        assert!(update_chat_item_in_place(&model, 0, &next));
        let row = model.row_data(0).unwrap();
        assert_eq!(row.blocks, blocks);
        assert_eq!(
            kinds(&blocks.iter().collect::<Vec<_>>()),
            ["text", "table", "text"]
        );
        assert_eq!(blocks.row_data(0).unwrap(), first);
        assert_ne!(blocks.row_data(2).unwrap().text, second.text);
        assert_eq!(row.source, next.source);
        assert_eq!(row.snippets.row_data(0).unwrap(), "let x = 1;");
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
