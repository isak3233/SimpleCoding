//! Enkel markdown till block som Slint kan rita: rubriker, stycken, listor,
//! citat, kodblock, tabeller och diffrader. Inline-formatering (fet, kursiv,
//! `kod`, länkar) i stycken och tabellceller lämnas kvar och ritas av Slints
//! `StyledText`.

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Block {
    pub kind: Kind,
    pub text: String,
    pub table: Option<Table>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Table {
    pub header: bool,
    pub rows: Vec<Vec<String>>,
    pub align: Vec<Align>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Align {
    Left,
    Center,
    Right,
}

impl Align {
    pub fn code(self) -> i32 {
        match self {
            Align::Left => 0,
            Align::Center => 1,
            Align::Right => 2,
        }
    }
}

/// Wraps each non-empty line in `**...**` for bold table headers while preserving
/// inline code spans and stripping redundant `**` outside code spans.
pub fn bold_markdown(text: &str) -> String {
    text.lines()
        .map(|line| {
            let trimmed = line.trim();
            if trimmed.is_empty() {
                return String::new();
            }
            let mut cleaned = String::with_capacity(trimmed.len());
            let bytes = trimmed.as_bytes();
            let mut i = 0;
            let mut in_code = false;
            while i < bytes.len() {
                if bytes[i] == b'`' {
                    in_code = !in_code;
                    cleaned.push('`');
                    i += 1;
                } else if !in_code
                    && i + 1 < bytes.len()
                    && bytes[i] == b'*'
                    && bytes[i + 1] == b'*'
                {
                    i += 2;
                } else {
                    let ch = trimmed[i..].chars().next().unwrap();
                    cleaned.push(ch);
                    i += ch.len_utf8();
                }
            }
            let cleaned = cleaned.trim();
            if cleaned.is_empty() {
                String::new()
            } else {
                format!("**{cleaned}**")
            }
        })
        .collect::<Vec<_>>()
        .join("\n")
}

/// The text as it is shown: without bold, strikethrough and code markers, links as their text.
pub(crate) fn visible_text(s: &str) -> String {
    let mut out = String::new();
    let mut in_code = false;
    let mut rest = s;
    while let Some(ch) = rest.chars().next() {
        let mut len = ch.len_utf8();
        if ch == '`' {
            in_code = !in_code;
        } else if !in_code && ["**", "__", "~~"].iter().any(|m| rest.starts_with(m)) {
            len = 2;
        } else if let Some((label, after)) = rest
            .strip_prefix('[')
            .filter(|_| !in_code)
            .and_then(|r| r.split_once("]("))
            && let Some(end) = after.find(')')
        {
            out.push_str(&visible_text(label));
            len = rest.len() - after.len() + end + 1;
        } else {
            out.push(ch);
        }
        rest = &rest[len..];
    }
    out
}

impl Table {
    /// Characters per column that must stay on one line: the longest word, or
    /// the whole line when it is short ("12 ms"). Capped so that one long URL
    /// cannot take over.
    pub fn min_chars(&self) -> Vec<usize> {
        let cols = self.align.len().max(self.rows.first().map_or(0, Vec::len));
        (0..cols)
            .map(|c| {
                self.rows
                    .iter()
                    .filter_map(|row| row.get(c))
                    .flat_map(|cell| cell.lines())
                    .map(|line| {
                        let line = visible_text(line);
                        let line = line.trim();
                        let len = line.chars().count();
                        if len <= 10 {
                            len
                        } else {
                            line.split_whitespace()
                                .map(|w| w.chars().count())
                                .max()
                                .unwrap_or(0)
                        }
                    })
                    .max()
                    .unwrap_or(0)
                    .min(18)
            })
            .collect()
    }

    /// Relativa kolumnbredder (summa 1.0) utifrån längsta cell och längsta enskilda ord,
    /// med golv så att en väldigt bred kolumn inte trycker ihop övriga till noll.
    pub fn weights(&self) -> Vec<f32> {
        let cols = self.align.len().max(self.rows.first().map_or(0, Vec::len));
        if cols == 0 {
            return Vec::new();
        }
        if cols == 1 {
            return vec![1.0];
        }

        let mut weights = vec![2.0_f32; cols];
        for (c, w) in weights.iter_mut().enumerate() {
            let mut max_line = 0usize;
            let mut max_word = 0usize;
            for row in &self.rows {
                if let Some(cell) = row.get(c) {
                    for line in cell.lines() {
                        max_line = max_line.max(line.chars().count());
                    }
                    for word in cell.split_whitespace() {
                        max_word = max_word.max(word.chars().count());
                    }
                }
            }
            let score = (max_line.min(80) as f32 + max_word.min(40) as f32) * 0.5;
            *w = score.max(2.0);
        }

        let floor = 0.3 / cols as f32;
        let mut pinned = vec![false; cols];
        loop {
            let pinned_count = pinned.iter().filter(|&&p| p).count();
            let remaining = 1.0 - pinned_count as f32 * floor;
            let free_sum: f32 = weights
                .iter()
                .zip(&pinned)
                .filter(|&(_, &p)| !p)
                .map(|(&w, _)| w)
                .sum();
            let mut changed = false;
            for (w, p) in weights.iter_mut().zip(&mut pinned) {
                if !*p && (*w / free_sum * remaining) < floor {
                    *p = true;
                    changed = true;
                }
            }
            if !changed {
                for (w, &p) in weights.iter_mut().zip(&pinned) {
                    *w = if p { floor } else { *w / free_sum * remaining };
                }
                break;
            }
        }
        weights
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Kind {
    Paragraph,
    Heading,
    Bullet,
    Quote,
    Code,
    Table,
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
            Kind::Table => "table",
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
        table: None,
    }
}

fn table_block(table: Table, raw: &[&str]) -> Block {
    Block {
        kind: Kind::Table,
        text: raw.join("\n"),
        table: Some(table),
    }
}

fn strip_emphasis(s: &str) -> String {
    s.replace("**", "").replace("__", "")
}

fn is_heading(trimmed: &str) -> bool {
    trimmed.starts_with('#') && trimmed.trim_start_matches('#').starts_with(' ')
}

/// The marker, length and language of a code fence.
type Fence<'a> = (char, usize, &'a str);

fn fence_open(trimmed: &str) -> Option<Fence<'_>> {
    let marker = trimmed.chars().next().filter(|c| matches!(c, '`' | '~'))?;
    let len = trimmed.chars().take_while(|&c| c == marker).count();
    let info = trimmed[len..].trim();
    (len >= 3 && !(marker == '`' && info.contains('`'))).then_some((marker, len, info))
}

/// Only the same marker, at least as long and alone on its line, closes a fence.
fn fence_closes(trimmed: &str, marker: char, len: usize) -> bool {
    let rest = trimmed.trim_start_matches(marker);
    trimmed.len() - rest.len() >= len && rest.trim().is_empty()
}

/// Delar upp markdown i block. Ett oavslutat kodblock eller en halvfärdig tabell
/// (under strömning) blir ändå kod respektive tabell så fort strukturen finns.
pub fn parse(text: &str) -> Vec<Block> {
    let lines: Vec<&str> = text.lines().collect();
    let mut out = Vec::new();
    let mut paragraph: Vec<&str> = Vec::new();
    let mut code: Option<(Fence, Vec<&str>)> = None;

    let flush = |paragraph: &mut Vec<&str>, out: &mut Vec<Block>| {
        if !paragraph.is_empty() {
            out.push(block(Kind::Paragraph, paragraph.join("\n")));
            paragraph.clear();
        }
    };

    let mut i = 0;
    while i < lines.len() {
        let line = lines[i];
        let trimmed = line.trim_start();
        if let Some(((marker, len, lang), clines)) = code.as_mut() {
            if fence_closes(trimmed, *marker, *len) {
                out.extend(code_blocks(lang, clines));
                code = None;
            } else {
                clines.push(line);
            }
            i += 1;
            continue;
        }
        if let Some(fence) = fence_open(trimmed) {
            flush(&mut paragraph, &mut out);
            code = Some((fence, Vec::new()));
            i += 1;
        } else if trimmed.is_empty() {
            flush(&mut paragraph, &mut out);
            i += 1;
        } else if is_heading(trimmed) {
            flush(&mut paragraph, &mut out);
            out.push(block(
                Kind::Heading,
                strip_emphasis(trimmed.trim_start_matches('#').trim()),
            ));
            i += 1;
        } else if let Some(item) = bullet(trimmed) {
            flush(&mut paragraph, &mut out);
            out.push(block(Kind::Bullet, item));
            i += 1;
        } else if let Some(q) = trimmed.strip_prefix('>') {
            flush(&mut paragraph, &mut out);
            out.push(block(Kind::Quote, q.trim()));
            i += 1;
        } else if let Some((tbl, consumed)) = parse_drawn_table(&lines[i..]) {
            flush(&mut paragraph, &mut out);
            out.push(tbl);
            i += consumed;
        } else if let Some((tbl, consumed)) = parse_pipe_table(&lines[i..]) {
            flush(&mut paragraph, &mut out);
            out.push(tbl);
            i += consumed;
        } else if let Some(consumed) = box_drawing_run(&lines[i..]) {
            flush(&mut paragraph, &mut out);
            out.push(block(Kind::Code, lines[i..i + consumed].join("\n")));
            i += consumed;
        } else {
            paragraph.push(line.trim_end());
            i += 1;
        }
    }
    if let Some(((_, _, lang), clines)) = code {
        out.extend(code_blocks(lang, &clines));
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
    if lang.is_empty() || lang.eq_ignore_ascii_case("text") {
        let start = lines
            .iter()
            .position(|l| !l.trim().is_empty())
            .unwrap_or(lines.len());
        let end = lines
            .iter()
            .rposition(|l| !l.trim().is_empty())
            .map_or(start, |idx| idx + 1);
        let trimmed = &lines[start..end];
        if let Some((tbl, consumed)) = parse_drawn_table(trimmed)
            && consumed == trimmed.len()
        {
            return vec![tbl];
        }
    }
    vec![block(Kind::Code, lines.join("\n"))]
}

// --- GFM-pipetabeller ---

fn is_pipe_table_start(lines: &[&str]) -> bool {
    if lines.len() < 2 {
        return false;
    }
    let Some(align) = parse_pipe_delimiter(lines[1]) else {
        return false;
    };
    let header = split_pipe_row(lines[0]);
    !header.is_empty() && header.len() == align.len()
}

fn starts_other_block(lines: &[&str]) -> bool {
    let trimmed = lines[0].trim_start();
    trimmed.is_empty()
        || fence_open(trimmed).is_some()
        || is_heading(trimmed)
        || bullet(trimmed).is_some()
        || trimmed.starts_with('>')
        || parse_drawn_table(lines).is_some()
        || is_pipe_table_start(lines)
        || (!trimmed.contains('|') && box_drawing_run(lines).is_some())
}

fn parse_pipe_table(lines: &[&str]) -> Option<(Block, usize)> {
    if lines.len() < 2 {
        return None;
    }
    let align = parse_pipe_delimiter(lines[1])?;
    let header = split_pipe_row(lines[0]);
    if header.is_empty() || header.len() != align.len() {
        return None;
    }
    let cols = align.len();
    let mut rows = vec![header];
    let mut consumed = 2;
    while consumed < lines.len() {
        if starts_other_block(&lines[consumed..]) {
            break;
        }
        rows.push(normalize_row(split_pipe_row(lines[consumed]), cols));
        consumed += 1;
    }
    let tbl = Table {
        header: true,
        rows,
        align,
    };
    Some((table_block(tbl, &lines[..consumed]), consumed))
}

/// Tolkar en GFM-avgränsarrad (`|---|:--:|--:|`). Kräver minst ett `|` så att
/// ensamma `---` inte förvandlar föregående rad till en enkolumnstabell.
fn parse_pipe_delimiter(line: &str) -> Option<Vec<Align>> {
    let s = line.trim();
    if !s.contains('|') {
        return None;
    }
    let inner = s.strip_prefix('|').unwrap_or(s);
    let inner = inner.strip_suffix('|').unwrap_or(inner);
    let mut align = Vec::new();
    for cell in inner.split('|') {
        let c = cell.trim();
        let (left, rest) = match c.strip_prefix(':') {
            Some(r) => (true, r),
            None => (false, c),
        };
        let (right, dashes) = match rest.strip_suffix(':') {
            Some(r) => (true, r),
            None => (false, rest),
        };
        if dashes.is_empty() || !dashes.bytes().all(|b| b == b'-') {
            return None;
        }
        align.push(match (left, right) {
            (true, true) => Align::Center,
            (false, true) => Align::Right,
            _ => Align::Left,
        });
    }
    (!align.is_empty()).then_some(align)
}

/// Delar en pipetabellrad i celler enligt GFM: `\|` blir litteralt `|` (även i
/// backticks), oescapat `|` delar alltid celler och `<br>`/`<br/>` blir radbrytning.
fn split_pipe_row(line: &str) -> Vec<String> {
    let s = line.trim();
    if s.is_empty() {
        return Vec::new();
    }
    let mut cells = Vec::new();
    let mut cur = String::new();
    let mut leading_pipe = false;
    let mut ended_with_pipe = false;
    let mut chars = s.chars().peekable();
    let mut first = true;
    while let Some(c) = chars.next() {
        if c == '\\' {
            match chars.peek() {
                Some('|') => {
                    chars.next();
                    cur.push('|');
                    ended_with_pipe = false;
                }
                Some('\\') => {
                    chars.next();
                    cur.push('\\');
                    cur.push('\\');
                    ended_with_pipe = false;
                }
                _ => {
                    cur.push('\\');
                    ended_with_pipe = false;
                }
            }
        } else if c == '|' {
            if first {
                leading_pipe = true;
            } else {
                cells.push(replace_br(cur.trim()));
                cur.clear();
                ended_with_pipe = true;
            }
        } else {
            cur.push(c);
            ended_with_pipe = false;
        }
        first = false;
    }
    if !ended_with_pipe && (!cur.is_empty() || !leading_pipe) {
        cells.push(replace_br(cur.trim()));
    }
    cells
}

fn replace_br(s: &str) -> String {
    let mut out = String::with_capacity(s.len());
    let mut rest = s;
    while let Some(pos) = rest.find('<') {
        out.push_str(&rest[..pos]);
        let after = &rest[pos + 1..];
        if let Some(len) = br_tag_len(after) {
            out.push('\n');
            rest = &after[len..];
        } else {
            out.push('<');
            rest = after;
        }
    }
    out.push_str(rest);
    out
}

fn br_tag_len(s: &str) -> Option<usize> {
    let b = s.as_bytes();
    if b.len() < 3 || !b[..2].eq_ignore_ascii_case(b"br") {
        return None;
    }
    let mut i = 2;
    while i < b.len() && b[i].is_ascii_whitespace() {
        i += 1;
    }
    if i < b.len() && b[i] == b'/' {
        i += 1;
        while i < b.len() && b[i].is_ascii_whitespace() {
            i += 1;
        }
    }
    (i < b.len() && b[i] == b'>').then_some(i + 1)
}

fn normalize_row(mut row: Vec<String>, cols: usize) -> Vec<String> {
    row.truncate(cols);
    row.resize_with(cols, String::new);
    row
}

// --- Ritade tabeller (box-drawing och ASCII) samt diagram ---

const BOX_TOP_L: &str = "┌┍┎┏╔╒╓╭";
const BOX_TOP_J: &str = "┬┭┮┯┰┱┲┳╦╤╥";
const BOX_TOP_R: &str = "┐┑┒┓╗╕╖╮";
const BOX_MID_L: &str = "├┝┞┟┠┡┢┣╠╞╟";
const BOX_MID_J: &str = "┼┽┾┿╀╁╂╃╄╅╆╇╈╉╊╋╬╪╫";
const BOX_MID_R: &str = "┤┥┦┧┨┩┪┫╣╡╢";
const BOX_BOT_L: &str = "└┕┖┗╚╘╙╰";
const BOX_BOT_J: &str = "┴┵┶┷┸┹┺┻╩╧╨";
const BOX_BOT_R: &str = "┘┙┚┛╝╛╜╯";

fn is_box_drawing(c: char) -> bool {
    ('\u{2500}'..='\u{257F}').contains(&c)
}

pub fn has_box_drawing(line: &str) -> bool {
    line.chars().any(is_box_drawing)
}

fn is_box_horiz(c: char) -> bool {
    matches!(c, '─' | '━' | '═')
}

fn is_box_vert(c: char) -> bool {
    matches!(c, '│' | '┃' | '║')
}

fn parse_drawn_table(lines: &[&str]) -> Option<(Block, usize)> {
    parse_box_table(lines)
        .or_else(|| parse_ascii_table(lines))
        .or_else(|| parse_borderless_box_table(lines))
}

fn box_border_cols(line: &str, left: &str, join: &str, right: &str) -> Option<usize> {
    let s = line.trim();
    let mut chars = s.chars();
    let first = chars.next()?;
    let last = chars.next_back()?;
    if !left.contains(first) || !right.contains(last) {
        return None;
    }
    let mut cols = 0;
    let mut seg = 0;
    for c in chars {
        if is_box_horiz(c) {
            seg += 1;
        } else if join.contains(c) {
            if seg == 0 {
                return None;
            }
            cols += 1;
            seg = 0;
        } else {
            return None;
        }
    }
    if seg == 0 {
        return None;
    }
    cols += 1;
    (cols >= 2).then_some(cols)
}

fn is_box_top_border(line: &str) -> bool {
    box_border_cols(line, BOX_TOP_L, BOX_TOP_J, BOX_TOP_R).is_some()
}

fn is_partial_box_border(line: &str) -> bool {
    let s = line.trim();
    let mut chars = s.chars();
    let Some(first) = chars.next() else {
        return false;
    };
    (BOX_MID_L.contains(first) || BOX_BOT_L.contains(first))
        && chars.all(|c| {
            is_box_horiz(c)
                || BOX_MID_J.contains(c)
                || BOX_BOT_J.contains(c)
                || BOX_MID_R.contains(c)
                || BOX_BOT_R.contains(c)
        })
}

/// Terminal columns of a character: enough for CJK, emoji and combining marks.
/// A wrong guess only makes a row fail to match, so the table stays as code.
fn display_width(c: char) -> usize {
    match c {
        '\u{300}'..='\u{36f}' | '\u{200b}'..='\u{200f}' | '\u{fe00}'..='\u{fe0f}' => 0,
        '\u{1100}'..='\u{115f}'
        | '\u{2e80}'..='\u{a4cf}'
        | '\u{ac00}'..='\u{d7a3}'
        | '\u{f900}'..='\u{faff}'
        | '\u{fe30}'..='\u{fe4f}'
        | '\u{ff00}'..='\u{ff60}'
        | '\u{ffe0}'..='\u{ffe6}'
        | '\u{1f300}'..='\u{1faff}'
        | '\u{20000}'..='\u{3fffd}' => 2,
        _ => 1,
    }
}

/// Display columns of the border's joins and corners.
fn join_columns(border: &str) -> Vec<usize> {
    border
        .chars()
        .enumerate()
        .filter(|&(_, c)| !is_box_horiz(c) && !matches!(c, '-' | '=' | ' '))
        .map(|(i, _)| i)
        .collect()
}

/// Splits a row only where the border has its joins, so that a separator inside a
/// value stays in the value. `None` if the row does not line up with the border.
fn split_at_columns(
    line: &str,
    joins: &[usize],
    is_sep: fn(char) -> bool,
    incomplete: bool,
) -> Option<Vec<String>> {
    let mut cells = vec![String::new()];
    let mut joins = joins.iter().peekable();
    let mut col = 0;
    for c in line.chars() {
        match joins.peek() {
            Some(&&join) if col >= join => {
                if col != join || !is_sep(c) {
                    return None;
                }
                joins.next();
                cells.push(String::new());
            }
            _ => cells.last_mut()?.push(c),
        }
        col += display_width(c);
    }
    if joins.peek().is_some() && !incomplete {
        return None;
    }
    Some(cells.iter().map(|c| c.trim().to_string()).collect())
}

/// Cells of a row with outer borders. Rows with too many cells are split by the
/// border's columns; if that fails they are returned as they are, too long.
fn fit_row(
    cells: Vec<String>,
    line: &str,
    joins: &[usize],
    is_sep: fn(char) -> bool,
    incomplete: bool,
) -> Vec<String> {
    let cols = joins.len() - 1;
    if cells.len() <= cols {
        return cells;
    }
    let Some(mut split) = split_at_columns(line.trim(), joins, is_sep, incomplete) else {
        return cells;
    };
    split.remove(0);
    if split.len() > cols && split.last().is_some_and(String::is_empty) {
        split.pop();
    }
    split
}

fn parse_box_content(line: &str, allow_unclosed: bool) -> Option<Vec<String>> {
    let s = line.trim();
    let mut chars = s.chars();
    if !is_box_vert(chars.next()?) {
        return None;
    }
    let rest = chars.as_str();
    let inner = match rest.strip_suffix(is_box_vert) {
        Some(inner) => inner,
        None if allow_unclosed => rest,
        None => return None,
    };
    Some(
        inner
            .split(is_box_vert)
            .map(|c| c.trim().to_string())
            .collect(),
    )
}

fn parse_box_table(lines: &[&str]) -> Option<(Block, usize)> {
    let cols = box_border_cols(lines.first()?, BOX_TOP_L, BOX_TOP_J, BOX_TOP_R)?;
    let joins = join_columns(lines[0].trim());
    let mut groups: Vec<Vec<Vec<String>>> = Vec::new();
    let mut cur: Vec<Vec<String>> = Vec::new();
    let mut consumed = 1;

    while consumed < lines.len() {
        let line = lines[consumed];
        let is_last = consumed + 1 == lines.len();
        if box_border_cols(line, BOX_BOT_L, BOX_BOT_J, BOX_BOT_R) == Some(cols) {
            if !cur.is_empty() {
                groups.push(std::mem::take(&mut cur));
            }
            consumed += 1;
            break;
        } else if box_border_cols(line, BOX_MID_L, BOX_MID_J, BOX_MID_R) == Some(cols) {
            if cur.is_empty() {
                break;
            }
            groups.push(std::mem::take(&mut cur));
            consumed += 1;
        } else if let Some(cells) = parse_box_content(line, is_last) {
            cur.push(fit_row(cells, line, &joins, is_box_vert, is_last));
            consumed += 1;
        } else if is_last && is_partial_box_border(line) {
            consumed += 1;
            break;
        } else {
            break;
        }
    }
    if !cur.is_empty() {
        groups.push(cur);
    }
    if groups.is_empty() {
        return None;
    }
    // Om nästa rad har box-drawing men inte inleder en ny tabell är det ett diagram.
    if let Some(&next) = lines.get(consumed)
        && has_box_drawing(next)
        && !is_box_top_border(next)
    {
        return None;
    }
    Some((
        build_drawn_table(cols, groups, &lines[..consumed], true),
        consumed,
    ))
}

fn box_borderless_cols(line: &str) -> Option<usize> {
    let s = line.trim();
    let mut cols = 0;
    let mut seg = 0;
    for c in s.chars() {
        if is_box_horiz(c) {
            seg += 1;
        } else if BOX_MID_J.contains(c) {
            if seg == 0 {
                return None;
            }
            cols += 1;
            seg = 0;
        } else {
            return None;
        }
    }
    if seg == 0 {
        return None;
    }
    cols += 1;
    (cols >= 2).then_some(cols)
}

fn parse_borderless_box_content(line: &str) -> Option<Vec<String>> {
    let s = line.trim();
    if s.is_empty()
        || !s.chars().any(is_box_vert)
        || s.starts_with(is_box_vert)
        || s.ends_with(is_box_vert)
    {
        return None;
    }
    Some(s.split(is_box_vert).map(|c| c.trim().to_string()).collect())
}

fn parse_borderless_box_table(lines: &[&str]) -> Option<(Block, usize)> {
    if lines.len() < 2 {
        return None;
    }
    let cols = box_borderless_cols(lines[1])?;
    let joins = join_columns(lines[1].trim_end());
    let fit = |cells: Vec<String>, line: &str, incomplete: bool| {
        if cells.len() <= cols {
            return cells;
        }
        split_at_columns(line.trim_end(), &joins, is_box_vert, incomplete).unwrap_or(cells)
    };
    let header = fit(parse_borderless_box_content(lines[0])?, lines[0], false);
    if header.len() < cols {
        return None;
    }
    let mut groups: Vec<Vec<Vec<String>>> = vec![vec![header]];
    let mut cur: Vec<Vec<String>> = Vec::new();
    let mut consumed = 2;
    while consumed < lines.len() {
        let line = lines[consumed];
        if box_borderless_cols(line) == Some(cols) {
            if cur.is_empty() {
                break;
            }
            groups.push(std::mem::take(&mut cur));
            consumed += 1;
        } else if let Some(cells) = parse_borderless_box_content(line) {
            cur.push(fit(cells, line, consumed + 1 == lines.len()));
            consumed += 1;
        } else {
            break;
        }
    }
    if !cur.is_empty() {
        groups.push(cur);
    }
    if let Some(&next) = lines.get(consumed)
        && has_box_drawing(next)
        && !is_box_top_border(next)
    {
        return None;
    }
    Some((
        build_drawn_table(cols, groups, &lines[..consumed], true),
        consumed,
    ))
}

fn ascii_border_cols(line: &str) -> Option<usize> {
    let s = line.trim();
    let inner = s.strip_prefix('+')?.strip_suffix('+')?;
    let mut cols = 0;
    let mut fill = None;
    for seg in inner.split('+') {
        let first = *seg.as_bytes().first()?;
        if first != b'-' && first != b'=' {
            return None;
        }
        if let Some(f) = fill {
            if f != first {
                return None;
            }
        } else {
            fill = Some(first);
        }
        if !seg.bytes().all(|b| b == first) {
            return None;
        }
        cols += 1;
    }
    (cols >= 2).then_some(cols)
}

fn is_partial_ascii_border(line: &str) -> bool {
    let s = line.trim();
    s.starts_with('+') && s.bytes().all(|b| matches!(b, b'+' | b'-' | b'='))
}

fn parse_ascii_content(line: &str, allow_unclosed: bool) -> Option<Vec<String>> {
    let s = line.trim();
    let rest = s.strip_prefix('|')?;
    let inner = match rest.strip_suffix('|') {
        Some(inner) => inner,
        None if allow_unclosed => rest,
        None => return None,
    };
    Some(inner.split('|').map(|c| c.trim().to_string()).collect())
}

fn parse_ascii_table(lines: &[&str]) -> Option<(Block, usize)> {
    let cols = ascii_border_cols(lines.first()?)?;
    let joins = join_columns(lines[0].trim());
    let mut groups: Vec<Vec<Vec<String>>> = Vec::new();
    let mut cur: Vec<Vec<String>> = Vec::new();
    let mut consumed = 1;

    while consumed < lines.len() {
        let line = lines[consumed];
        let is_last = consumed + 1 == lines.len();
        if ascii_border_cols(line) == Some(cols) {
            if cur.is_empty() {
                break;
            }
            groups.push(std::mem::take(&mut cur));
            consumed += 1;
        } else if let Some(cells) = parse_ascii_content(line, is_last) {
            cur.push(fit_row(cells, line, &joins, |c| c == '|', is_last));
            consumed += 1;
        } else if is_last && is_partial_ascii_border(line) {
            consumed += 1;
            break;
        } else {
            break;
        }
    }
    if !cur.is_empty() {
        groups.push(cur);
    }
    if groups.is_empty() {
        return None;
    }
    Some((
        build_drawn_table(cols, groups, &lines[..consumed], false),
        consumed,
    ))
}

fn build_drawn_table(
    cols: usize,
    groups: Vec<Vec<Vec<String>>>,
    raw: &[&str],
    box_drawn: bool,
) -> Block {
    // Never drop text: a row that does not fit leaves the whole table as code.
    if groups.iter().flatten().any(|row| row.len() > cols) {
        return block(Kind::Code, raw.join("\n"));
    }
    let header = groups.len() >= 2;
    let rows = match groups.len() {
        1 => groups
            .into_iter()
            .next()
            .unwrap()
            .into_iter()
            .map(|r| normalize_row(r, cols))
            .collect(),
        2 => {
            let mut it = groups.into_iter();
            let head = merge_group(it.next().unwrap(), cols);
            let body = it.next().unwrap();
            let mut rows = Vec::with_capacity(1 + body.len());
            rows.push(head);
            for line in body {
                let row = normalize_row(line, cols);
                // In box tables an empty first cell continues a wrapped row.
                // In ASCII tables it is a real value.
                let wrapped = box_drawn
                    && rows.len() > 1
                    && row[0].is_empty()
                    && row.iter().any(|c| !c.is_empty());
                match rows.last_mut() {
                    Some(above) if wrapped => {
                        *above = merge_group(vec![std::mem::take(above), row], cols);
                    }
                    _ => rows.push(row),
                }
            }
            rows
        }
        _ => groups.into_iter().map(|g| merge_group(g, cols)).collect(),
    };
    let tbl = Table {
        header,
        rows,
        align: vec![Align::Left; cols],
    };
    table_block(tbl, raw)
}

fn merge_group(group: Vec<Vec<String>>, cols: usize) -> Vec<String> {
    let mut merged = vec![String::new(); cols];
    for line in group {
        for (dst, cell) in merged.iter_mut().zip(line) {
            if !cell.is_empty() {
                if !dst.is_empty() {
                    dst.push(' ');
                }
                dst.push_str(&cell);
            }
        }
    }
    merged
}

/// Sammanhängande rader (minst 2) med box-drawing-tecken som inte är en tabell
/// (diagram, filträd) samlas i ett kodblock så att kolumnerna linjerar.
fn box_drawing_run(lines: &[&str]) -> Option<usize> {
    if !has_box_drawing(lines.first()?) {
        return None;
    }
    let mut n = 1;
    while n < lines.len() {
        let bridges_diagram =
            is_diagram_arrow(lines[n]) && lines.get(n + 1).is_some_and(|l| has_box_drawing(l));
        if has_box_drawing(lines[n]) || bridges_diagram {
            n += 1;
        } else {
            break;
        }
    }
    (n >= 2).then_some(n)
}

fn is_diagram_arrow(line: &str) -> bool {
    let s = line.trim();
    !s.is_empty()
        && s.chars()
            .all(|c| matches!(c, '▼' | '▲' | '▾' | '▴' | '↓' | '↑'))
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

/// Strips trailing `#L12`, `#L12-L20`, `:12`, or `:12:3` line references from a file link.
fn strip_line_suffix(s: &str) -> &str {
    let s = s.split('#').next().unwrap_or(s);
    let mut parts = s.rsplitn(3, ':');
    let last = parts.next().unwrap_or("");
    if !last.is_empty()
        && last.chars().all(|c| c.is_ascii_digit())
        && let Some(prev) = parts.next()
    {
        if !prev.is_empty() && prev.chars().all(|c| c.is_ascii_digit()) {
            if let Some(head) = parts.next()
                && !head.is_empty()
            {
                return head;
            }
        } else if !prev.is_empty()
            && !(prev.len() == 1 && prev.chars().all(|c| c.is_ascii_alphabetic()))
        {
            // Keep Windows drive letters like `C:`.
            return &s[..s.len() - last.len() - 1];
        }
    }
    s
}

fn percent_decode(input: &str) -> String {
    let bytes = input.as_bytes();
    let mut out = Vec::with_capacity(bytes.len());
    let mut i = 0;
    while i < bytes.len() {
        if bytes[i] == b'%'
            && i + 2 < bytes.len()
            && let (Some(hi), Some(lo)) = (hex_val(bytes[i + 1]), hex_val(bytes[i + 2]))
        {
            out.push((hi << 4) | lo);
            i += 3;
            continue;
        }
        out.push(bytes[i]);
        i += 1;
    }
    String::from_utf8_lossy(&out).into_owned()
}

fn hex_val(b: u8) -> Option<u8> {
    match b {
        b'0'..=b'9' => Some(b - b'0'),
        b'a'..=b'f' => Some(b - b'a' + 10),
        b'A'..=b'F' => Some(b - b'A' + 10),
        _ => None,
    }
}

fn is_web_url(url: &str) -> bool {
    let lower = url.to_ascii_lowercase();
    lower.starts_with("http://") || lower.starts_with("https://") || lower.starts_with("mailto:")
}

/// Resolves a `file://` URL or relative/absolute file path against `workdir`.
pub fn parse_file_target(
    url: &str,
    workdir: Option<&std::path::Path>,
) -> Option<std::path::PathBuf> {
    let trimmed = url.trim();
    if trimmed.is_empty() || is_web_url(trimmed) {
        return None;
    }
    let raw = if let Some(rest) = trimmed
        .strip_prefix("file://")
        .or_else(|| trimmed.strip_prefix("FILE://"))
    {
        let stripped = strip_line_suffix(rest);
        let decoded = percent_decode(stripped);
        // On Windows, `file:///C:/path` has a leading slash before the drive letter.
        let win_candidate = decoded.strip_prefix('/').unwrap_or(&decoded);
        let bytes = win_candidate.as_bytes();
        let path_str = if bytes.len() >= 3 && bytes[0].is_ascii_alphabetic() && bytes[1] == b':' {
            win_candidate
        } else {
            decoded.as_str()
        };
        return Some(std::path::PathBuf::from(path_str));
    } else {
        strip_line_suffix(trimmed)
    };
    let decoded = percent_decode(raw);
    let p = std::path::Path::new(&decoded);
    if p.is_absolute() {
        Some(p.to_path_buf())
    } else {
        workdir.map(|wd| wd.join(p))
    }
}

/// Classifies markdown links and auto-links bare `http://`/`https://` URLs:
/// - Web URLs (`http://`, `https://`, `mailto:`) stay clickable.
/// - File links stay clickable ONLY when `can_open_local` is true and the file exists on disk.
/// - Non-openable file links are turned into bold inline code badges (`` **`label`** ``)
///   so they do not look like dead blue links.
/// - Fenced code blocks and inline backtick spans are left untouched.
pub fn prepare_links(
    text: &str,
    workdir: Option<&std::path::Path>,
    can_open_local: bool,
) -> String {
    let mut out = String::with_capacity(text.len());
    let mut in_fence = false;
    for (idx, line) in text.split('\n').enumerate() {
        if idx > 0 {
            out.push('\n');
        }
        let trimmed = line.trim_start();
        if trimmed.starts_with("```") || trimmed.starts_with("~~~") {
            in_fence = !in_fence;
            out.push_str(line);
            continue;
        }
        if in_fence {
            out.push_str(line);
            continue;
        }
        out.push_str(&prepare_links_line(line, workdir, can_open_local));
    }
    out
}

fn prepare_links_line(
    line: &str,
    workdir: Option<&std::path::Path>,
    can_open_local: bool,
) -> String {
    let mut out = String::with_capacity(line.len());
    let bytes = line.as_bytes();
    let mut i = 0;
    while i < bytes.len() {
        // Skip inline code spans untouched.
        if bytes[i] == b'`' {
            let start = i;
            let mut ticks = 0;
            while i < bytes.len() && bytes[i] == b'`' {
                ticks += 1;
                i += 1;
            }
            let close = "`".repeat(ticks);
            if let Some(pos) = line[i..].find(&close) {
                let end = i + pos + ticks;
                out.push_str(&line[start..end]);
                i = end;
            } else {
                out.push_str(&line[start..i]);
            }
            continue;
        }
        // Explicit markdown link `[label](target)`.
        if bytes[i] == b'['
            && !(i > 0 && bytes[i - 1] == b'!')
            && let Some(label_end_rel) = line[i + 1..].find("](")
        {
            let label_start = i + 1;
            let label_end = label_start + label_end_rel;
            let target_start = label_end + 2;
            if let Some(target_end_rel) = line[target_start..].find(')') {
                let label = &line[label_start..label_end];
                let target = line[target_start..target_start + target_end_rel].trim();
                let next_i = target_start + target_end_rel + 1;
                if is_web_url(target)
                    || (can_open_local
                        && parse_file_target(target, workdir).is_some_and(|p| p.exists()))
                {
                    out.push_str(&line[i..next_i]);
                } else {
                    let clean_label = label.trim().trim_matches('`');
                    out.push_str("**`");
                    out.push_str(clean_label);
                    out.push_str("`**");
                }
                i = next_i;
                continue;
            }
        }
        // Auto-link bare http:// or https:// URLs.
        if (line[i..].starts_with("https://") || line[i..].starts_with("http://"))
            && !(i > 0 && (bytes[i - 1] == b'(' || bytes[i - 1] == b'<'))
        {
            let start = i;
            let mut end = i;
            while end < bytes.len() {
                let c = line[end..].chars().next().unwrap();
                if c.is_whitespace() || matches!(c, '<' | '>' | '"' | '\'') {
                    break;
                }
                end += c.len_utf8();
            }
            let mut url = &line[start..end];
            while let Some(last) = url.chars().last() {
                if matches!(last, '.' | ',' | ';' | ')' | ']') {
                    url = &url[..url.len() - last.len_utf8()];
                } else {
                    break;
                }
            }
            if url.len() > 8 {
                out.push('[');
                out.push_str(url);
                out.push_str("](");
                out.push_str(url);
                out.push(')');
                i = start + url.len();
                continue;
            }
        }
        let ch = line[i..].chars().next().unwrap();
        out.push(ch);
        i += ch.len_utf8();
    }
    out
}

/// Diff som block, för verktyg som ändrar filer (`old` → `new`).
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
    fn fences_close_only_on_a_matching_marker() {
        let blocks = parse("````md\r\n```rs\r\nx\r\n```\r\n````\r\n~~~\n```\n~~~\nslut");
        assert_eq!(kinds(&blocks), [Kind::Code, Kind::Code, Kind::Paragraph]);
        assert_eq!(blocks[0].text, "```rs\nx\n```");
        assert_eq!(blocks[1].text, "```");
        // Backticks on both sides of a word are inline code, not a fence.
        assert_eq!(kinds(&parse("```x``` here")), [Kind::Paragraph]);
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
        assert_eq!(diff("a", "b")[1].text, "+ b");
    }

    #[test]
    fn hashtag_without_space_is_not_a_heading() {
        assert_eq!(kinds(&parse("#123 är ett ärende")), [Kind::Paragraph]);
    }

    #[test]
    fn pipe_table_basic_align_inline_and_fallback() {
        let md = "\
| Namn | Antal | Pris |
|:-----|:-----:|-----:|
| **Äpple** | `3` | [12 kr](https://ex.se) |
| Päron | 1 |
| Körsbär | 5 | 40 kr | extra |";
        let blocks = parse(md);
        assert_eq!(kinds(&blocks), [Kind::Table]);
        assert_eq!(blocks[0].kind.id(), "table");
        assert_eq!(blocks[0].text, md);
        let t = blocks[0].table.as_ref().unwrap();
        assert!(t.header);
        assert_eq!(t.align, [Align::Left, Align::Center, Align::Right]);
        assert_eq!(
            t.rows,
            vec![
                vec!["Namn", "Antal", "Pris"],
                vec!["**Äpple**", "`3`", "[12 kr](https://ex.se)"],
                vec!["Päron", "1", ""],
                vec!["Körsbär", "5", "40 kr"],
            ]
        );
    }

    #[test]
    fn pipe_table_without_outer_pipes_indented_escaped_and_br() {
        let md = "\
  Kol A | Kol B
  --- | ---:
  a \\| b | rad1<br>rad2<br/>rad3<BR />rad4
  `x \\| y` | `m | n`";
        let blocks = parse(md);
        assert_eq!(kinds(&blocks), [Kind::Table]);
        let t = blocks[0].table.as_ref().unwrap();
        assert_eq!(t.align, [Align::Left, Align::Right]);
        assert_eq!(
            t.rows,
            vec![
                vec!["Kol A", "Kol B"],
                vec!["a | b", "rad1\nrad2\nrad3\nrad4"],
                // Oescapat `|` i backticks delar cellen enligt GFM (tredje cellen tappas).
                vec!["`x | y`", "`m"],
            ]
        );
    }

    #[test]
    fn pipe_table_ends_at_blank_or_other_block() {
        let md = "\
Inledning
| A | B |
|---|---|
| 1 | 2 |
# Rubrik
| C | D |
|---|---|
| 3 | 4 |
- punkt";
        let blocks = parse(md);
        assert_eq!(
            kinds(&blocks),
            [
                Kind::Paragraph,
                Kind::Table,
                Kind::Heading,
                Kind::Table,
                Kind::Bullet,
            ]
        );
        assert_eq!(blocks[0].text, "Inledning");
        assert_eq!(blocks[1].table.as_ref().unwrap().rows.len(), 2);
        assert_eq!(blocks[2].text, "Rubrik");
        assert_eq!(blocks[3].table.as_ref().unwrap().rows.len(), 2);
        assert_eq!(blocks[4].text, "-  punkt");
    }

    #[test]
    fn pipe_table_non_tables_stay_paragraphs() {
        // Olikt kolumnantal mellan rubrik och avgränsare.
        assert_eq!(
            kinds(&parse("| A | B |\n|---|---|---|\n| 1 | 2 |")),
            [Kind::Paragraph]
        );
        // Pipe i vanlig text utan avgränsarrad.
        assert_eq!(kinds(&parse("a | b\nc | d")), [Kind::Paragraph]);
        // Ensam `---` får inte skapa en enkolumnstabell.
        assert_eq!(kinds(&parse("En rad\n---")), [Kind::Paragraph]);
        assert_eq!(kinds(&parse("En rad\n:---:")), [Kind::Paragraph]);
        // En riktig enkolumnstabell med pipes fungerar.
        let one_col = parse("| Ensam |\n|-------|\n| värde |");
        assert_eq!(kinds(&one_col), [Kind::Table]);
        assert_eq!(
            one_col[0].table.as_ref().unwrap().rows,
            vec![vec!["Ensam"], vec!["värde"]]
        );
    }

    #[test]
    fn drawn_box_tables_variants_and_header_detection() {
        let light = "\
┌──────┬──────┐
│ År   │ Ort  │
├──────┼──────┤
│ 2025 │ Åre  │
│ 2026 │ Öre  │
└──────┴──────┘";
        let b = parse(light);
        assert_eq!(kinds(&b), [Kind::Table]);
        assert_eq!(b[0].text, light);
        let t = b[0].table.as_ref().unwrap();
        assert!(t.header);
        assert_eq!(
            t.rows,
            vec![vec!["År", "Ort"], vec!["2025", "Åre"], vec!["2026", "Öre"]]
        );

        // Utan inre linjer -> ingen rubrik, varje rad är en egen rad.
        let headless = "\
╭────┬────╮
│ a  │ 1  │
│ b  │ 2  │
╰────┴────╯";
        let b = parse(headless);
        assert_eq!(kinds(&b), [Kind::Table]);
        let t = b[0].table.as_ref().unwrap();
        assert!(!t.header);
        assert_eq!(t.rows, vec![vec!["a", "1"], vec!["b", "2"]]);

        // Kraftig (heavy) och dubbel (double) variant.
        let heavy = "\
┏━━━━┳━━━━┓
┃ A  ┃ B  ┃
┣━━━━╋━━━━┫
┃ 1  ┃ 2  ┃
┗━━━━┻━━━━┛";
        assert_eq!(kinds(&parse(heavy)), [Kind::Table]);

        let double = "\
╔════╦════╗
║ A  ║ B  ║
╠════╬════╣
║ 1  ║ 2  ║
╚════╩════╝";
        assert_eq!(kinds(&parse(double)), [Kind::Table]);

        // Ytterramlös boxtabell.
        let borderless = "\
 Namn │ Pris
──────┼──────
 Bok  │ 99
 Penna│ 15";
        let b = parse(borderless);
        assert_eq!(kinds(&b), [Kind::Table]);
        let t = b[0].table.as_ref().unwrap();
        assert!(t.header);
        assert_eq!(
            t.rows,
            vec![vec!["Namn", "Pris"], vec!["Bok", "99"], vec!["Penna", "15"],]
        );
    }

    #[test]
    fn drawn_ascii_table_and_wrapped_cells() {
        let ascii = "\
+--------+--------------+
| Nyckel | Beskrivning  |
+========+==============+
| foo    | första raden |
|        | fortsätter   |
+--------+--------------+
| bar    | ensam        |
+--------+--------------+";
        let b = parse(ascii);
        assert_eq!(kinds(&b), [Kind::Table]);
        let t = b[0].table.as_ref().unwrap();
        assert!(t.header);
        assert_eq!(
            t.rows,
            vec![
                vec!["Nyckel", "Beskrivning"],
                vec!["foo", "första raden fortsätter"],
                vec!["bar", "ensam"],
            ]
        );

        // Utan linjer mellan dataroderna blir varje innehållsrad en egen rad.
        let compact = "\
+------+------+
| Namn | Pris |
+------+------+
| Bok  | 99   |
| Penna| 15   |
+------+------+";
        let b = parse(compact);
        assert_eq!(kinds(&b), [Kind::Table]);
        let t = b[0].table.as_ref().unwrap();
        assert!(t.header);
        assert_eq!(
            t.rows,
            vec![vec!["Namn", "Pris"], vec!["Bok", "99"], vec!["Penna", "15"],]
        );
    }

    fn rows(md: &str) -> Vec<Vec<String>> {
        let blocks = parse(md);
        assert_eq!(kinds(&blocks), [Kind::Table], "{md}");
        blocks[0].table.clone().unwrap().rows
    }

    #[test]
    fn separators_inside_drawn_cells_are_kept() {
        let mysql = "\
+----+------+
| id | name |
+----+------+
| 1  | a|b  |
+----+------+";
        assert_eq!(rows(mysql)[1], ["1", "a|b"]);
        let boxed = "\
┌────┬──────┐
│ id │ name │
├────┼──────┤
│ 漢 │ a│b  │
└────┴──────┘";
        assert_eq!(rows(boxed)[1], ["漢", "a│b"]);
        let borderless = "\
 id │ name
────┼──────
 1  │ a│b";
        assert_eq!(rows(borderless)[1], ["1", "a│b"]);
        // The row that is still streaming may be incomplete.
        let top = "+----+------+\n| id | name |\n+----+------+\n";
        for tail in ["| 1  | a|b", "| 1  | a|b|", "| 1"] {
            let got = rows(&format!("{top}{tail}"));
            assert_eq!(got[1].len(), 2, "{tail}");
        }
        assert_eq!(rows(&format!("{top}| 1  | a|b"))[1], ["1", "a|b"]);
    }

    #[test]
    fn drawn_rows_that_do_not_fit_stay_as_code() {
        let ascii = "\
+----+------+
| id | name |
+----+------+
| 1000 | a|b |
| 2  | c    |
+----+------+";
        let boxed = "\
┌────┬──────┐
│ id │ name │
├────┼──────┤
│ 1000 │ a│b │
└────┴──────┘";
        for md in [ascii, boxed] {
            let blocks = parse(md);
            assert_eq!(kinds(&blocks), [Kind::Code]);
            assert_eq!(blocks[0].text, md);
            assert_eq!(kinds(&parse(&format!("```\n{md}\n```"))), [Kind::Code]);
        }
    }

    #[test]
    fn wrapped_box_cells_join_the_row_above() {
        let boxed = "\
┌──────┬───────────┐
│ Name │ Note      │
├──────┼───────────┤
│ a    │ long text │
│      │ continued │
└──────┴───────────┘";
        assert_eq!(
            rows(boxed),
            [["Name", "Note"], ["a", "long text continued"]]
        );
        let ascii = "\
+------+------+
| Name | Note |
+------+------+
| a    | one  |
|      | two  |
+------+------+";
        assert_eq!(rows(ascii), [["Name", "Note"], ["a", "one"], ["", "two"]]);
    }

    #[test]
    fn fenced_drawn_tables_vs_other_fences() {
        let fenced_empty = "\
```
┌───┬───┐
│ A │ B │
├───┼───┤
│ 1 │ 2 │
└───┴───┘
```";
        assert_eq!(kinds(&parse(fenced_empty)), [Kind::Table]);

        let fenced_text = "\
```text
+---+---+
| A | B |
+---+---+
| 1 | 2 |
+---+---+
```";
        assert_eq!(kinds(&parse(fenced_text)), [Kind::Table]);

        // Extra text i samma kodblock -> förblir kod.
        let with_extra = "\
```text
Rubrik:
+---+---+
| A | B |
+---+---+
```";
        assert_eq!(kinds(&parse(with_extra)), [Kind::Code]);

        // Annat språk -> förblir kod.
        let fenced_rust = "\
```rust
+---+---+
| A | B |
+---+---+
```";
        assert_eq!(kinds(&parse(fenced_rust)), [Kind::Code]);

        // Pipetabell i kodblock förblir alltid kod.
        let fenced_pipe = "\
```text
| A | B |
|---|---|
| 1 | 2 |
```";
        assert_eq!(kinds(&parse(fenced_pipe)), [Kind::Code]);

        // Två tabeller i samma kodblock -> inte en hel tabell, förblir kod.
        let two_tables = "\
```
+---+---+
| A | B |
+---+---+

+---+---+
| C | D |
+---+---+
```";
        assert_eq!(kinds(&parse(two_tables)), [Kind::Code]);
    }

    #[test]
    fn box_drawing_diagrams_and_trees_become_code() {
        let tree = "\
projekt/
├── src/
│   ├── main.rs
│   └── lib.rs
└── Cargo.toml";
        let blocks = parse(tree);
        assert_eq!(kinds(&blocks), [Kind::Paragraph, Kind::Code]);
        assert_eq!(blocks[0].text, "projekt/");
        assert!(blocks[1].text.starts_with("├── src/"));

        let diagram = "\
┌────────┐
│ Klient │
└───┬────┘
    │
    ▼
┌────────┐
│ Server │
└────────┘";
        let blocks = parse(diagram);
        assert_eq!(kinds(&blocks), [Kind::Code]);
        assert_eq!(blocks[0].text, diagram);

        let side_by_side = "\
┌───┐     ┌───┐
│ A │ ──► │ B │
└───┘     └───┘";
        assert_eq!(kinds(&parse(side_by_side)), [Kind::Code]);

        // En ensam rad med box-drawing-tecken förblir vanligt stycke.
        assert_eq!(kinds(&parse("Se ───► här")), [Kind::Paragraph]);
    }

    #[test]
    fn table_weights_sum_to_one_and_clamp_extremes() {
        // Svenska tecken räknas i tecken, inte byte ("åäö" == "abc").
        let equal = Table {
            header: true,
            rows: vec![vec!["åäö".into(), "abc".into()]],
            align: vec![Align::Left, Align::Left],
        };
        let w = equal.weights();
        assert_eq!(w.len(), 2);
        assert!((w[0] - 0.5).abs() < 1e-5);
        assert!((w[1] - 0.5).abs() < 1e-5);

        // En jättelång kolumn får inte trycka ihop korta kolumner till noll.
        let extreme = Table {
            header: true,
            rows: vec![
                vec!["ID".into(), "Beskrivning".into()],
                vec!["1".into(), "väldigt ".repeat(80)],
            ],
            align: vec![Align::Left, Align::Left],
        };
        let w = extreme.weights();
        assert!((w.iter().sum::<f32>() - 1.0).abs() < 1e-5);
        assert!(w[1] > w[0]);
        assert!(w[0] >= 0.14);

        // Ett långt odelbart ord ger bredare kolumn än lika många tecken i korta ord.
        let word_bias = Table {
            header: false,
            rows: vec![vec![
                "a b c d e f g h i j".into(),
                "översättningsverktyg".into(),
            ]],
            align: vec![Align::Left, Align::Left],
        };
        let w = word_bias.weights();
        assert!((w.iter().sum::<f32>() - 1.0).abs() < 1e-5);
        assert!(w[1] > w[0]);

        assert_eq!(
            Table {
                header: false,
                rows: vec![],
                align: vec![],
            }
            .weights(),
            Vec::<f32>::new()
        );
    }

    #[test]
    fn min_chars_keeps_words_and_short_cells_whole() {
        let table = |cells: &[&str]| Table {
            header: true,
            rows: vec![cells.iter().map(|c| c.to_string()).collect()],
            align: vec![Align::Left; cells.len()],
        };
        let t = table(&[
            "Åtgärder för gränssnittet",
            "**12 ms**",
            "`cargo test` körs alltid",
            "[dokumentationen](https://example.com/a/very/long/path)",
            "https://example.com/a/very/long/path",
            "",
        ]);
        assert_eq!(t.min_chars(), [12, 5, 6, 15, 18, 0]);
        // Markers inside code are text.
        assert_eq!(table(&["`a**b`"]).min_chars(), [4]);
        // The longest of all rows and lines counts.
        let t = parse("| A |\n|---|\n| Tid<br>Gränssnitt |\n| x |");
        assert_eq!(t[0].table.as_ref().unwrap().min_chars(), [10]);
    }

    #[test]
    fn streaming_becomes_table_early_and_never_panics_on_any_prefix() {
        // Pipe: tabell så fort rubrik + avgränsare finns.
        assert_eq!(kinds(&parse("| År | Ämne |\n|---|---|\n")), [Kind::Table]);

        // Ritad: tabell så fort toppram + en innehållsrad finns.
        assert_eq!(kinds(&parse("┌───┬───┐\n│ Å │ Ö │")), [Kind::Table]);
        assert_eq!(kinds(&parse("+---+---+\n| Å | Ö |")), [Kind::Table]);

        let samples = [
            "Text\n| År | Ämne |\n|:---|---:|\n| 2026 | **Översikt**<br>`a \\| b` |\n\nSlut",
            "┌──────┬─────────┐\n│ Namn │ Förkl.  │\n├──────┼─────────┤\n│ Åke  │ rad ett │\n│      │ rad två │\n├──────┼─────────┤\n│ Örjan│ klar    │\n└──────┴─────────┘",
            "```text\n+------+------+\n| År   | Stad |\n+======+======+\n| 2026 | Gävle|\n+------+------+\n```",
            "├── mapp/\n│   └── fil_åäö.rs\n└── slut",
        ];
        for sample in samples {
            for (idx, _) in sample.char_indices() {
                let blocks = parse(&sample[..idx]);
                for b in &blocks {
                    if let Some(t) = &b.table {
                        let cols = t.align.len();
                        for row in &t.rows {
                            assert_eq!(row.len(), cols);
                        }
                        let w = t.weights();
                        assert_eq!(w.len(), cols);
                        if cols > 0 {
                            assert!((w.iter().sum::<f32>() - 1.0).abs() < 1e-4);
                        }
                    }
                }
            }
            let _ = parse(sample);
        }
    }

    #[test]
    fn prepare_links_handles_web_files_and_code() {
        let dir = std::env::temp_dir().join(format!("sc-links-test-{}", uuid::Uuid::new_v4()));
        std::fs::create_dir_all(&dir).unwrap();
        let file = dir.join("note.md");
        std::fs::write(&file, "hi").unwrap();
        let file_url = format!("file:///{}", file.display().to_string().replace('\\', "/"));

        // Web links and bare URLs remain clickable.
        assert_eq!(
            prepare_links("See https://example.com/a.", None, false),
            "See [https://example.com/a](https://example.com/a)."
        );
        assert_eq!(
            prepare_links("[docs](https://example.com)", None, false),
            "[docs](https://example.com)"
        );

        // File link stays clickable ONLY when can_open_local && exists.
        let md = format!("Open [note.md]({file_url})");
        assert_eq!(prepare_links(&md, Some(&dir), true), md);
        assert_eq!(prepare_links(&md, Some(&dir), false), "Open **`note.md`**");
        assert_eq!(
            prepare_links("[gone.rs](src/gone.rs)", Some(&dir), true),
            "**`gone.rs`**"
        );

        // Code spans and fences stay untouched.
        let code = "Use `https://example.com` and\n```\n[a](b.rs)\n```";
        assert_eq!(prepare_links(code, Some(&dir), false), code);

        let _ = std::fs::remove_dir_all(&dir);
    }
}
