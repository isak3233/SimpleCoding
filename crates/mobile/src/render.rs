use crate::{Bubble, MdBlock, ToolStep};
use sc_core::markdown::{self, Kind};
use slint::{ModelRc, SharedString, StyledText, VecModel};

pub fn blocks(body: &str) -> Vec<MdBlock> {
    markdown::parse(body)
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
                Kind::Paragraph | Kind::Bullet | Kind::Quote => StyledText::from_markdown(text)
                    .unwrap_or_else(|_| StyledText::from_plain_text(text)),
                _ => StyledText::default(),
            };
            MdBlock {
                kind: b.kind.id().into(),
                marker: marker.into(),
                text: text.into(),
                styled,
            }
        })
        .collect()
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
                let detail = second_line_summary(&item.text);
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
        body: SharedString::new(),
        error: run.failed > 0,
        tool: true,
        running: run.running,
        expanded,
        run_start: run.range.start as i32,
        step_label: run.step_label.as_str().into(),
        failed_label: run.failed_label.as_str().into(),
        steps: ModelRc::new(VecModel::from(steps)),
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
}
