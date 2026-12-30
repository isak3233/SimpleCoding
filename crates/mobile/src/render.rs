use crate::{Bubble, MdBlock, TableCell, TableRow, ToolStep};
use sc_core::markdown::{self, Align, Kind};
use slint::{Model, ModelRc, SharedString, StyledText, VecModel};

fn styled(text: &str) -> StyledText {
    StyledText::from_markdown(text).unwrap_or_else(|_| StyledText::from_plain_text(text))
}

/// Decodes an image byte slice into a small RGBA thumbnail suitable for Slint on Android and desktop.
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

pub fn blocks(body: &str) -> Vec<MdBlock> {
    let prepared = markdown::prepare_links(body, None, false);
    markdown::parse(&prepared)
        .into_iter()
        .map(|b| {
            let (marker, text) = match b.kind {
                Kind::Bullet => b
                    .text
                    .split_once("  ")
                    .map(|(m, t)| (if m == "-" { "•" } else { m }, t)),
                _ => None,
            }
            .unwrap_or(("", &b.text));
            let styled = match b.kind {
                Kind::Paragraph | Kind::Bullet | Kind::Quote => styled(text),
                _ => StyledText::default(),
            };
            MdBlock {
                kind: b.kind.id().into(),
                marker: marker.into(),
                nowrap: b.kind == Kind::Code && markdown::has_box_drawing(&b.text),
                table_rows: b
                    .table
                    .as_ref()
                    .map(table_rows)
                    .unwrap_or_else(ModelRc::default),
                text: text.into(),
                styled,
            }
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
            if cur.kind == nb.kind
                && cur.marker == nb.marker
                && cur.text == nb.text
                && cur.nowrap == nb.nowrap
            {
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

pub fn update_bubble_in_place(model: &VecModel<Bubble>, row_idx: usize, next: &Bubble) -> bool {
    let Some(mut cur) = model.row_data(row_idx) else {
        return false;
    };
    if cur.tool || next.tool || cur.label != next.label || cur.error != next.error {
        return false;
    }
    if !sync_blocks(&cur.blocks, &next.blocks) {
        return false;
    }
    if cur.sent != next.sent
        || cur.body != next.body
        || cur.running != next.running
        || cur.expanded != next.expanded
    {
        cur.sent = next.sent.clone();
        cur.body = next.body.clone();
        cur.running = next.running;
        cur.expanded = next.expanded;
        model.set_row_data(row_idx, cur);
    }
    true
}

pub fn bubble(label: &str, body: &str, error: bool, tool: bool, at: i64) -> Bubble {
    let blocks = if tool { vec![] } else { blocks(body) };
    #[cfg(debug_assertions)]
    if !blocks.is_empty() {
        let kinds: Vec<&str> = blocks.iter().map(|b| b.kind.as_str()).collect();
        println!("e2e: markdown blocks: {}", kinds.join(","));
        if blocks.iter().any(|b| b.kind == "li") {
            println!("e2e: markdown bullet blocks");
        }
    }
    Bubble {
        label: label.into(),
        own: false,
        from_other: false,
        sent: sc_core::message_time::label(at).into(),
        body: if tool {
            body.lines().next().unwrap_or_default()
        } else {
            body
        }
        .into(),
        error,
        tool,
        running: false,
        expanded: false,
        run_start: -1,
        step_label: SharedString::new(),
        failed_label: SharedString::new(),
        steps: ModelRc::new(VecModel::from(Vec::<ToolStep>::new())),
        images: ModelRc::default(),
        blocks: ModelRc::new(VecModel::from(blocks)),
    }
}

pub fn tool_run(
    run: &sc_core::tools::ToolRun,
    items: &[crate::chat::Item],
    expanded: bool,
) -> Bubble {
    let steps = if expanded {
        run.range
            .clone()
            .filter_map(|idx| {
                let item = items.get(idx)?;
                let approval = sc_core::approval::kind(&item.label);
                let (name, suffix_failed) = if approval.is_some() {
                    (item.label.as_str(), false)
                } else {
                    sc_core::tools::parse_name(&item.label)
                };
                let denied = approval == Some(sc_core::ApprovalKind::Denied);
                let summary = sc_core::tools::one_line_summary(&item.text);
                let mut detail = second_line_summary(&item.text);
                if approval.is_some() {
                    detail = sc_core::approval::answered(&detail, item.at);
                }
                Some(ToolStep {
                    name: name.into(),
                    summary: summary.into(),
                    detail: detail.into(),
                    running: item.open,
                    failed: approval.is_none() && (item.error || suffix_failed),
                    denied,
                })
            })
            .collect()
    } else {
        Vec::new()
    };
    Bubble {
        sent: SharedString::new(),
        label: run.summary.as_str().into(),
        own: false,
        from_other: false,
        body: SharedString::new(),
        error: run.failed > 0,
        tool: true,
        running: run.running,
        expanded,
        run_start: run.range.start as i32,
        step_label: run.step_label.as_str().into(),
        failed_label: run.failed_label.as_str().into(),
        steps: ModelRc::new(VecModel::from(steps)),
        images: ModelRc::default(),
        blocks: ModelRc::new(VecModel::from(Vec::<MdBlock>::new())),
    }
}

fn second_line_summary(text: &str) -> String {
    let mut lines = text
        .lines()
        .map(str::trim)
        .filter(|l| !l.is_empty() && !l.starts_with("```"));
    let _first = lines.next();
    let Some(second) = lines.next() else {
        return String::new();
    };
    let mut chars = second.chars();
    let short: String = chars.by_ref().take(100).collect();
    if chars.next().is_some() {
        format!("{short}…")
    } else {
        short
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn hanging_markers_and_inline_styles() {
        let b = blocks(
            "# Plan\n**bold** and *italic*\n- `code`\n* star item\n12. [link](https://example.org)\n> note\n```rust\n- literal\n```",
        );
        assert_eq!(
            b.iter().map(|b| b.kind.as_str()).collect::<Vec<_>>(),
            ["h", "p", "li", "li", "li", "quote", "code"]
        );
        assert_eq!(b[0].text, "Plan");
        assert_eq!(
            b[1].styled,
            StyledText::from_markdown("**bold** and *italic*").unwrap()
        );
        assert_eq!(b[2].marker, "•");
        assert_eq!(b[2].text, "`code`");
        assert_eq!(b[2].styled, StyledText::from_markdown("`code`").unwrap());
        assert_eq!(b[3].marker, "•");
        assert_eq!(b[3].text, "star item");
        assert_eq!(b[4].marker, "12.");
        assert_eq!(
            b[4].styled,
            StyledText::from_markdown("[link](https://example.org)").unwrap()
        );
        assert_eq!(b[5].text, "note");
        assert_eq!(b[6].text, "- literal");
    }

    #[test]
    fn tool_calls_stay_collapsed_one_liners() {
        let b = bubble("Read", "src/main.rs\nline 2\nline 3", false, true, 0);
        assert!(b.tool);
        assert_eq!(b.body, "src/main.rs");
        assert_eq!(slint::Model::row_count(&b.blocks), 0);
    }

    #[test]
    fn diff_code_block_produces_diff_kinds() {
        let b = blocks("```diff\n-old\n+new\n ctx\n```");
        assert_eq!(
            b.iter().map(|b| b.kind.as_str()).collect::<Vec<_>>(),
            ["del", "add", "ctx"]
        );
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

        let headless = "╭───┬───╮\n│ a │ 1 │\n│ b │ 2 │\n╰───┴───╯";
        let hbs = blocks(headless);
        assert_eq!(hbs[0].kind, "table");
        assert!(!hbs[0].table_rows.row_data(0).unwrap().header);

        let tree = "├── src/\n│   └── main.rs\n└── Cargo.toml";
        let tbs = blocks(tree);
        assert_eq!(tbs[0].kind, "code");
        assert!(tbs[0].nowrap);
        let plain_code = blocks("```rust\nlet x = 1;\n```");
        assert_eq!(plain_code[0].kind, "code");
        assert!(!plain_code[0].nowrap);
    }

    #[test]
    fn streaming_table_updates_in_place_without_replacing_models() {
        let model = VecModel::<Bubble>::from(vec![bubble(
            "Claude",
            "Intro\n\n| A | B |\n|---|---|\n| 1 | x",
            false,
            false,
            0,
        )]);
        let blocks_rc = model.row_data(0).unwrap().blocks.clone();
        let table_rc = blocks_rc.row_data(1).unwrap().table_rows.clone();

        let next = bubble(
            "Claude",
            "Intro\n\n| A | B |\n|---|---|\n| 1 | xy |\n| 2 | z |",
            false,
            false,
            0,
        );
        assert!(update_bubble_in_place(&model, 0, &next));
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
}
