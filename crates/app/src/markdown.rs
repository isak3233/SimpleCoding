//! Enkel markdown till block som Slint kan rita: rubriker, stycken, listor,
//! citat, kodblock och diffrader. Inline-formatering (fet, kursiv, `kod`, länkar)
//! i stycken lämnas kvar och ritas av Slints `StyledText`.

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Block {
    pub kind: Kind,
    pub text: String,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Kind {
    Paragraph,
    Heading,
    Bullet,
    Quote,
    Code,
    DiffAdd,
    DiffDel,
    DiffContext,
}

impl Kind {
    pub fn id(self) -> &'static str {
        match self {
            Kind::Paragraph => "p",
            Kind::Heading => "h",
            Kind::Bullet => "li",
            Kind::Quote => "quote",
            Kind::Code => "code",
            Kind::DiffAdd => "add",
            Kind::DiffDel => "del",
            Kind::DiffContext => "ctx",
        }
    }
}

fn block(kind: Kind, text: impl Into<String>) -> Block {
    Block {
        kind,
        text: text.into(),
    }
}

fn strip_emphasis(s: &str) -> String {
    s.replace("**", "").replace("__", "")
}

/// Delar upp markdown i block. Ett oavslutat kodblock (under strömning) blir ändå kod.
pub fn parse(text: &str) -> Vec<Block> {
    let mut out = Vec::new();
    let mut paragraph: Vec<&str> = Vec::new();
    let mut code: Option<(String, Vec<&str>)> = None;

    let flush = |paragraph: &mut Vec<&str>, out: &mut Vec<Block>| {
        if !paragraph.is_empty() {
            out.push(block(Kind::Paragraph, paragraph.join("\n")));
            paragraph.clear();
        }
    };

    for line in text.lines() {
        let trimmed = line.trim_start();
        if let Some((lang, lines)) = code.as_mut() {
            if trimmed.starts_with("```") {
                out.extend(code_blocks(lang, lines));
                code = None;
            } else {
                lines.push(line);
            }
            continue;
        }
        if let Some(lang) = trimmed.strip_prefix("```") {
            flush(&mut paragraph, &mut out);
            code = Some((lang.trim().to_string(), Vec::new()));
        } else if trimmed.is_empty() {
            flush(&mut paragraph, &mut out);
        } else if trimmed.starts_with('#') && trimmed.trim_start_matches('#').starts_with(' ') {
            flush(&mut paragraph, &mut out);
            out.push(block(
                Kind::Heading,
                strip_emphasis(trimmed.trim_start_matches('#').trim()),
            ));
        } else if let Some(item) = bullet(trimmed) {
            flush(&mut paragraph, &mut out);
            out.push(block(Kind::Bullet, item));
        } else if let Some(q) = trimmed.strip_prefix('>') {
            flush(&mut paragraph, &mut out);
            out.push(block(Kind::Quote, q.trim()));
        } else {
            paragraph.push(line.trim_end());
        }
    }
    if let Some((lang, lines)) = code {
        out.extend(code_blocks(&lang, &lines));
    }
    flush(&mut paragraph, &mut out);
    out
}

/// `- x`, `* x`, `1. x` blir punktrader. Numret behålls.
fn bullet(line: &str) -> Option<String> {
    if let Some(rest) = line.strip_prefix("- ").or_else(|| line.strip_prefix("* ")) {
        return Some(format!("-  {rest}"));
    }
    let digits = line.chars().take_while(char::is_ascii_digit).count();
    if digits > 0 && line[digits..].starts_with(". ") {
        return Some(format!("{}  {}", &line[..digits + 1], &line[digits + 2..]));
    }
    None
}

fn code_blocks(lang: &str, lines: &[&str]) -> Vec<Block> {
    if lang == "diff" {
        return lines.iter().map(|l| diff_line(l)).collect();
    }
    vec![block(Kind::Code, lines.join("\n"))]
}

pub fn diff_line(line: &str) -> Block {
    let kind = if line.starts_with('+') && !line.starts_with("+++") {
        Kind::DiffAdd
    } else if line.starts_with('-') && !line.starts_with("---") {
        Kind::DiffDel
    } else {
        Kind::DiffContext
    };
    block(kind, line)
}

/// Diff som block, för verktyg som ändrar filer (`old` → `new`).
#[cfg_attr(not(test), expect(dead_code))]
pub fn diff(old: &str, new: &str) -> Vec<Block> {
    let mut out: Vec<Block> = Vec::new();
    for l in old.lines() {
        out.push(block(Kind::DiffDel, format!("- {l}")));
    }
    for l in new.lines() {
        out.push(block(Kind::DiffAdd, format!("+ {l}")));
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    fn kinds(blocks: &[Block]) -> Vec<Kind> {
        blocks.iter().map(|b| b.kind).collect()
    }

    #[test]
    fn common_markdown_becomes_blocks() {
        let blocks = parse(
            "# Plan\n\nDet här är **viktigt**\nfortsättning\n\n- ett\n- två\n1. tre\n> citat\n\n```rust\nfn main() {}\n```\nslut",
        );
        assert_eq!(
            kinds(&blocks),
            [
                Kind::Heading,
                Kind::Paragraph,
                Kind::Bullet,
                Kind::Bullet,
                Kind::Bullet,
                Kind::Quote,
                Kind::Code,
                Kind::Paragraph
            ]
        );
        assert_eq!(blocks[1].text, "Det här är **viktigt**\nfortsättning");
        assert_eq!(blocks[2].text, "-  ett");
        assert_eq!(blocks[4].text, "1.  tre");
        assert_eq!(blocks[6].text, "fn main() {}");
    }

    #[test]
    fn unfinished_code_block_while_streaming_is_code() {
        let blocks = parse("Kolla:\n```\nlet x = 1;");
        assert_eq!(kinds(&blocks), [Kind::Paragraph, Kind::Code]);
        assert_eq!(blocks[1].text, "let x = 1;");
    }

    #[test]
    fn diff_blocks_are_colored_per_line() {
        let blocks = parse("```diff\n--- a\n+++ b\n-gammal\n+ny\n orörd\n```");
        assert_eq!(
            kinds(&blocks),
            [
                Kind::DiffContext,
                Kind::DiffContext,
                Kind::DiffDel,
                Kind::DiffAdd,
                Kind::DiffContext
            ]
        );
        assert_eq!(
            kinds(&diff("a", "b\nc")),
            [Kind::DiffDel, Kind::DiffAdd, Kind::DiffAdd]
        );
    }

    #[test]
    fn hashtag_without_space_is_not_a_heading() {
        assert_eq!(kinds(&parse("#123 är ett ärende")), [Kind::Paragraph]);
    }
}
