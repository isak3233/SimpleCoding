//! Selecting text across the whole chat: the model, without any UI.
//!
//! A selection is an anchor and a focus, each a position in the chat's data: a
//! message, a block in it (and for a table a cell), and a byte offset into the
//! text that block shows. Nothing here refers to what is on screen, so it holds
//! while text streams in and rows come and go, and it can cover messages that
//! are not shown at all. The views only ask which part of their own text is
//! selected (`span`), and copying reads the data (`copy_text`).
//!
//! `app/chat_select.rs` turns the pointer into positions and sets the highlights.

use std::collections::HashMap;
use std::ops::Range;
use uuid::Uuid;

/// One selectable text: a block of a message, or one cell of a table block.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub struct Spot {
    pub msg: Uuid,
    pub part: usize,
    /// Row and column, for a table.
    pub cell: Option<(usize, usize)>,
}

impl Spot {
    /// Reads the id a view carries: `sel:<message>:<part>`, and `:<row>:<column>`
    /// after it for a table cell.
    pub fn parse(id: &str) -> Option<Spot> {
        let mut fields = id.strip_prefix("sel:")?.split(':');
        let msg = Uuid::parse_str(fields.next()?).ok()?;
        let part = fields.next()?.parse().ok()?;
        let cell = match fields.next() {
            Some(row) => Some((row.parse().ok()?, fields.next()?.parse().ok()?)),
            None => None,
        };
        Some(Spot { msg, part, cell })
    }
}

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub struct Pos {
    pub spot: Spot,
    /// Bytes into the shown text of the spot.
    pub offset: usize,
}

/// The position of each message in the chat.
pub type Order = HashMap<Uuid, usize>;

type Key = (usize, usize, (usize, usize), usize);

fn key(order: &Order, pos: &Pos) -> Option<Key> {
    Some((
        *order.get(&pos.spot.msg)?,
        pos.spot.part,
        pos.spot.cell.unwrap_or_default(),
        pos.offset,
    ))
}

/// What a press selects by: a character, or a word or line for a double or triple click.
#[derive(Clone, Copy, PartialEq, Eq, Debug, Default)]
pub enum Unit {
    #[default]
    Char,
    Word,
    Line,
}

impl Unit {
    /// The range of `text` that a press at `offset` covers.
    pub fn around(self, text: &str, offset: usize) -> Range<usize> {
        let offset = text.floor_char_boundary(offset);
        match self {
            Unit::Char => offset..offset,
            Unit::Word => word_at(text, offset),
            Unit::Line => {
                let start = text[..offset].rfind('\n').map_or(0, |i| i + 1);
                let end = text[offset..].find('\n').map_or(text.len(), |i| offset + i);
                start..end
            }
        }
    }
}

/// The run of letters, of blanks or of other signs around `offset`.
fn word_at(text: &str, offset: usize) -> Range<usize> {
    let class = |c: char| match c {
        c if c.is_alphanumeric() || c == '_' => 0,
        '\n' => 1,
        c if c.is_whitespace() => 2,
        _ => 3,
    };
    // At the end of the text or of a line the character before counts.
    let at_end = matches!(text[offset..].chars().next(), None | Some('\n'));
    let offset = match text[..offset].chars().next_back() {
        Some(c) if at_end && c != '\n' => offset - c.len_utf8(),
        _ => offset,
    };
    let Some(here) = text[offset..].chars().next().map(class) else {
        return offset..offset;
    };
    let start = text[..offset]
        .char_indices()
        .rev()
        .take_while(|(_, c)| class(*c) == here)
        .last()
        .map_or(offset, |(i, _)| i);
    let end = text[offset..]
        .char_indices()
        .find(|(_, c)| class(*c) != here)
        .map_or(text.len(), |(i, _)| offset + i);
    start..end
}

/// Each end of the drag is a unit with a start and an end, which are the same
/// position when selecting by character.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub struct Selection {
    pub anchor: (Pos, Pos),
    pub focus: (Pos, Pos),
}

impl Selection {
    pub fn new(anchor: Pos) -> Selection {
        Selection {
            anchor: (anchor, anchor),
            focus: (anchor, anchor),
        }
    }

    /// The first and last selected positions. `None` when nothing is selected or
    /// an end points at a message that is gone.
    pub fn ends(&self, order: &Order) -> Option<(Pos, Pos)> {
        let first = |a: Pos, b: Pos| {
            Some(if key(order, &a)? <= key(order, &b)? {
                a
            } else {
                b
            })
        };
        let last = |a: Pos, b: Pos| {
            Some(if key(order, &a)? >= key(order, &b)? {
                a
            } else {
                b
            })
        };
        let start = first(self.anchor.0, self.focus.0)?;
        let end = last(self.anchor.1, self.focus.1)?;
        (key(order, &start)? < key(order, &end)?).then_some((start, end))
    }
}

/// The part of `spot`'s text inside the selection from `start` to `end`;
/// `usize::MAX` means all the way to the end of the text.
///
/// Within one table cell the selection is by character. As soon as it leaves the
/// cell it takes whole rows, so that the copy is still a table.
pub fn span(order: &Order, (start, end): (Pos, Pos), spot: Spot) -> Option<(usize, usize)> {
    let block = |s: Spot| Some((*order.get(&s.msg)?, s.part));
    let here = block(spot)?;
    let (first, last) = (block(start.spot)?, block(end.spot)?);
    if here < first || here > last {
        return None;
    }
    if let Some((row, _)) = spot.cell {
        if start.spot == end.spot {
            return (spot == start.spot).then_some((start.offset, end.offset));
        }
        let top = match start.spot.cell {
            Some((row, _)) if here == first => row,
            _ => 0,
        };
        let bottom = match end.spot.cell {
            Some((row, _)) if here == last => row,
            _ => usize::MAX,
        };
        return (top..=bottom).contains(&row).then_some((0, usize::MAX));
    }
    let from = if here == first { start.offset } else { 0 };
    let to = if here == last { end.offset } else { usize::MAX };
    (from < to).then_some((from, to))
}

/// What one block shows.
#[derive(Clone, Debug, PartialEq)]
pub enum Content {
    Text(String),
    Table {
        /// Whether the first row is a header.
        header: bool,
        /// 0 = left, 1 = center, 2 = right, per column.
        align: Vec<i32>,
        rows: Vec<Vec<String>>,
    },
}

#[derive(Clone, Debug, PartialEq)]
pub struct Part {
    pub part: usize,
    /// Follows the block before it on the next line, as the lines of a diff do.
    pub tight: bool,
    pub content: Content,
}

#[derive(Clone, Debug, PartialEq)]
pub struct Msg {
    pub id: Uuid,
    pub parts: Vec<Part>,
}

fn slice(text: &str, from: usize, to: usize) -> &str {
    let to = text.floor_char_boundary(to.min(text.len()));
    &text[text.floor_char_boundary(from.min(to))..to]
}

fn markdown_table(header: bool, align: &[i32], rows: &[Vec<String>], picked: &[usize]) -> String {
    let line = |cells: Vec<String>| format!("| {} |", cells.join(" | "));
    let row = |cells: &[String]| {
        line(
            cells
                .iter()
                .map(|c| c.replace('|', "\\|").replace('\n', " "))
                .collect(),
        )
    };
    let columns = rows.first().map_or(0, Vec::len);
    let head = match rows.first() {
        Some(cells) if header => row(cells),
        _ => line(vec![String::new(); columns]),
    };
    let rule = line(
        (0..columns)
            .map(|c| match align.get(c) {
                Some(1) => ":---:",
                Some(2) => "---:",
                _ => "---",
            })
            .map(String::from)
            .collect(),
    );
    let body = picked
        .iter()
        .filter(|&&r| !(header && r == 0))
        .map(|&r| row(&rows[r]));
    [head, rule]
        .into_iter()
        .chain(body)
        .collect::<Vec<_>>()
        .join("\n")
}

/// The selected text of `messages`, which are in chat order. Blocks and messages
/// are separated by a blank line; a table is written as a markdown table.
pub fn copy_text(order: &Order, ends: (Pos, Pos), messages: &[Msg]) -> String {
    let (start, end) = ends;
    let mut out = String::new();
    let mut last = None;
    for message in messages {
        for part in &message.parts {
            let spot = |cell| Spot {
                msg: message.id,
                part: part.part,
                cell,
            };
            let piece = match &part.content {
                Content::Text(text) => match span(order, ends, spot(None)) {
                    Some((from, to)) => slice(text, from, to).to_string(),
                    None => continue,
                },
                Content::Table {
                    header,
                    align,
                    rows,
                } => {
                    let one_cell = start.spot == end.spot
                        && start.spot.msg == message.id
                        && start.spot.part == part.part;
                    if one_cell {
                        let cell = start
                            .spot
                            .cell
                            .and_then(|(r, c)| rows.get(r).and_then(|row| row.get(c)));
                        match cell {
                            Some(text) => slice(text, start.offset, end.offset).to_string(),
                            None => continue,
                        }
                    } else {
                        let picked: Vec<usize> = (0..rows.len())
                            .filter(|&r| span(order, ends, spot(Some((r, 0)))).is_some())
                            .collect();
                        if picked.is_empty() {
                            continue;
                        }
                        markdown_table(*header, align, rows, &picked)
                    }
                }
            };
            if piece.is_empty() {
                continue;
            }
            if !out.is_empty() {
                let tight = part.tight && last == Some(message.id);
                out.push_str(if tight { "\n" } else { "\n\n" });
            }
            out.push_str(&piece);
            last = Some(message.id);
        }
    }
    out.trim_matches('\n').to_string()
}

#[cfg(test)]
mod tests {
    use super::*;

    fn id(n: u128) -> Uuid {
        Uuid::from_u128(n)
    }

    fn order(ids: &[u128]) -> Order {
        ids.iter().enumerate().map(|(i, n)| (id(*n), i)).collect()
    }

    fn pos(msg: u128, part: usize, offset: usize) -> Pos {
        Pos {
            spot: Spot {
                msg: id(msg),
                part,
                cell: None,
            },
            offset,
        }
    }

    fn cell(msg: u128, part: usize, row: usize, col: usize, offset: usize) -> Pos {
        let mut p = pos(msg, part, offset);
        p.spot.cell = Some((row, col));
        p
    }

    fn drag(from: Pos, to: Pos) -> Selection {
        Selection {
            anchor: (from, from),
            focus: (to, to),
        }
    }

    fn text(part: usize, text: &str) -> Part {
        Part {
            part,
            tight: false,
            content: Content::Text(text.into()),
        }
    }

    fn table(part: usize) -> Part {
        let row = |a: &str, b: &str| vec![a.to_string(), b.to_string()];
        Part {
            part,
            tight: false,
            content: Content::Table {
                header: true,
                align: vec![0, 2],
                rows: vec![row("Name", "Size"), row("a|b", "1"), row("second", "2")],
            },
        }
    }

    fn msg(n: u128, parts: Vec<Part>) -> Msg {
        Msg { id: id(n), parts }
    }

    fn copy(order: &Order, selection: Selection, messages: &[Msg]) -> String {
        selection
            .ends(order)
            .map(|ends| copy_text(order, ends, messages))
            .unwrap_or_default()
    }

    #[test]
    fn ids_are_read_back() {
        let spot = Spot::parse(&format!("sel:{}:3", id(7))).unwrap();
        assert_eq!((spot.msg, spot.part, spot.cell), (id(7), 3, None));
        let spot = Spot::parse(&format!("sel:{}:1:2:4", id(7))).unwrap();
        assert_eq!(spot.cell, Some((2, 4)));
        assert_eq!(Spot::parse(""), None);
        assert_eq!(Spot::parse("sel::0"), None);
    }

    #[test]
    fn both_directions_give_the_same_text() {
        let order = order(&[1]);
        let messages = [msg(1, vec![text(0, "Hello world")])];
        let (a, b) = (pos(1, 0, 6), pos(1, 0, 11));
        assert_eq!(copy(&order, drag(a, b), &messages), "world");
        assert_eq!(copy(&order, drag(b, a), &messages), "world");
        assert_eq!(copy(&order, drag(a, a), &messages), "");
    }

    #[test]
    fn across_messages_in_chat_order() {
        // The ids do not sort the way the chat does.
        let order = order(&[9, 3, 5]);
        let messages = [
            msg(9, vec![text(0, "first one"), text(1, "and more")]),
            msg(3, vec![text(0, "middle")]),
            msg(5, vec![text(0, "last words")]),
        ];
        let up = drag(pos(5, 0, 4), pos(9, 0, 6));
        assert_eq!(
            copy(&order, up, &messages),
            "one\n\nand more\n\nmiddle\n\nlast"
        );
        let ends = up.ends(&order).unwrap();
        let spot = |msg, part| pos(msg, part, 0).spot;
        assert_eq!(span(&order, ends, spot(9, 0)), Some((6, usize::MAX)));
        assert_eq!(span(&order, ends, spot(3, 0)), Some((0, usize::MAX)));
        assert_eq!(span(&order, ends, spot(5, 0)), Some((0, 4)));
    }

    #[test]
    fn a_table_is_characters_in_a_cell_and_rows_beyond_it() {
        let order = order(&[1]);
        let messages = [msg(1, vec![text(0, "Before"), table(1), text(2, "After")])];
        // Within a cell.
        let inside = drag(cell(1, 1, 2, 0, 0), cell(1, 1, 2, 0, 3));
        assert_eq!(copy(&order, inside, &messages), "sec");
        // From one cell to another: whole rows under the header.
        let rows = drag(cell(1, 1, 2, 1, 1), cell(1, 1, 1, 0, 2));
        assert_eq!(
            copy(&order, rows, &messages),
            "| Name | Size |\n| --- | ---: |\n| a\\|b | 1 |\n| second | 2 |"
        );
        // From the paragraph before into the first row of the table.
        let into = drag(pos(1, 0, 3), cell(1, 1, 1, 0, 1));
        assert_eq!(
            copy(&order, into, &messages),
            "ore\n\n| Name | Size |\n| --- | ---: |\n| a\\|b | 1 |"
        );
        // Through the whole table.
        let through = drag(pos(1, 0, 0), pos(1, 2, 5));
        assert_eq!(
            copy(&order, through, &messages),
            "Before\n\n| Name | Size |\n| --- | ---: |\n| a\\|b | 1 |\n| second | 2 |\n\nAfter"
        );
        let ends = into.ends(&order).unwrap();
        assert!(span(&order, ends, cell(1, 1, 1, 1, 0).spot).is_some());
        assert!(span(&order, ends, cell(1, 1, 2, 0, 0).spot).is_none());
    }

    #[test]
    fn code_keeps_lines_and_indentation() {
        let order = order(&[1]);
        let code = "fn a() {\n    b();\n}";
        let diff = |part, line: &str| Part {
            part,
            tight: true,
            content: Content::Text(line.into()),
        };
        let messages = [msg(
            1,
            vec![
                text(0, code),
                text(1, "-old"),
                diff(2, "+new"),
                diff(3, " x"),
            ],
        )];
        let all = drag(pos(1, 0, 0), pos(1, 3, usize::MAX));
        assert_eq!(
            copy(&order, all, &messages),
            "fn a() {\n    b();\n}\n\n-old\n+new\n x"
        );
    }

    #[test]
    fn appended_text_is_not_selected() {
        let order = order(&[1, 2]);
        let selection = drag(pos(1, 0, 0), pos(2, 0, 4));
        let before = [msg(1, vec![text(0, "Ask")]), msg(2, vec![text(0, "Work")])];
        let after = [
            msg(1, vec![text(0, "Ask")]),
            msg(2, vec![text(0, "Working on it"), text(1, "more")]),
        ];
        assert_eq!(copy(&order, selection, &before), "Ask\n\nWork");
        assert_eq!(copy(&order, selection, &after), "Ask\n\nWork");
    }

    #[test]
    fn removed_messages() {
        let selection = drag(pos(1, 0, 0), pos(3, 0, 1));
        let messages = [msg(1, vec![text(0, "a")]), msg(3, vec![text(0, "c")])];
        // One in the middle is gone: the rest is still selected.
        assert_eq!(copy(&order(&[1, 3]), selection, &messages), "a\n\nc");
        // An end is gone: nothing is.
        assert_eq!(selection.ends(&order(&[1, 2])), None);
    }

    #[test]
    fn words_and_lines() {
        let text = "let a_b = 1;\n  second line";
        let word = |offset| &text[Unit::Word.around(text, offset)];
        assert_eq!(word(5), "a_b");
        assert_eq!(word(12), ";");
        assert_eq!(word(13), "  ");
        assert_eq!(word(text.len()), "line");
        assert_eq!(&text[Unit::Line.around(text, 17)], "  second line");
        assert_eq!(&text[Unit::Line.around(text, 2)], "let a_b = 1;");
        // An offset inside a character is moved to its start.
        assert_eq!(Unit::Word.around("é", 1), 0..2);
    }
}
