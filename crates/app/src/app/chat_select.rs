//! The pointer and the keyboard side of the chat's selection (`crate::selection`).
//!
//! Every block of the chat is a `StyledText` or a read-only `TextInput` of its
//! own, and Slint cannot select across elements. So the selection is kept in
//! Rust, and the elements are only asked two things: which character is under a
//! point, and to highlight a range. Each one is found by its `accessible-id`,
//! which names its place in the chat's data (`Spot`).
//!
//! In `main.slint` a `SelectArea` over each text, and the chat's own empty
//! space, report the pointer in window coordinates. Highlights are set directly
//! on the elements, so dragging changes no model and rebuilds no row. New and
//! changed rows are painted again through `ChatSelect.stale`.
//!
//! Asking a text element where a point is goes through Slint's internal API
//! (`i-slint-core`, pinned in Cargo.toml): the public one has no way to do it.

use super::App;
use crate::selection::{self, Content, Msg, Order, Part, Pos, Selection, Spot, Unit};
use crate::{ChatClipboard, ChatLinks, ChatSelect, MainWindow, MdBlock, ui};
use i_slint_core::accessibility::AccessibleStringProperty;
use i_slint_core::item_tree::{ItemRc, ItemWeak};
use i_slint_core::items::{StyledTextItem, TextInput};
use i_slint_core::lengths::{LogicalPoint, RectLengths, ScaleFactor};
use i_slint_core::textlayout::sharedparley;
use i_slint_core::window::WindowInner;
use sc_core::{Role, Target};
use slint::platform::WindowEvent;
use slint::{ComponentHandle, Model};
use std::time::{Duration, Instant};
use uuid::Uuid;

/// A press this soon after the last one, at the same place, is a double click.
const MULTI_CLICK: Duration = Duration::from_millis(500);
/// How far the pointer moves before a press becomes a drag.
const DRAG_THRESHOLD: f32 = 3.0;

#[derive(Default)]
pub(crate) struct ChatSelection {
    /// The chat the selection is in.
    chat: Option<Uuid>,
    selection: Option<Selection>,
    unit: Unit,
    /// The text elements of the rows that exist now.
    elements: Vec<Element>,
    /// Rows have changed since `elements` was read.
    outdated: bool,
    press: Option<Press>,
    last_click: Option<(Instant, f32, f32, u8)>,
}

struct Press {
    x: f32,
    y: f32,
    dragged: bool,
    /// The link to open if the press turns out to be a click.
    link: Option<String>,
    /// The text the press began at. If its row goes away, so does the pointer grab.
    item: ItemWeak,
}

struct Element {
    item: ItemWeak,
    spot: Spot,
}

#[derive(Clone, Copy)]
struct Area {
    left: f32,
    top: f32,
    width: f32,
    height: f32,
}

impl Area {
    /// How far the point is from the area, down and across.
    fn distance(&self, x: f32, y: f32) -> (f32, f32) {
        let outside = |v: f32, from: f32, size: f32| (from - v).max(v - from - size).max(0.0);
        (
            outside(y, self.top, self.height),
            outside(x, self.left, self.width),
        )
    }
}

fn collect(item: &ItemRc, out: &mut Vec<Element>) {
    if item.is_accessible()
        && let Some(spot) = item
            .accessible_string_property(AccessibleStringProperty::Id)
            .and_then(|id| Spot::parse(&id))
    {
        out.push(Element {
            item: item.downgrade(),
            spot,
        });
    }
    let mut child = item.first_child();
    while let Some(next) = child {
        collect(&next, out);
        child = next.next_sibling();
    }
}

fn elements(window: &MainWindow) -> Vec<Element> {
    let mut out = Vec::new();
    let root = WindowInner::from_pub(window.window()).component();
    collect(&ItemRc::new_root(root), &mut out);
    out
}

fn area(item: &ItemRc) -> Area {
    let geometry = item.geometry();
    let origin = item.map_to_window(geometry.origin);
    Area {
        left: origin.x,
        top: origin.y,
        width: geometry.size.width,
        height: geometry.size.height,
    }
}

/// The text an element shows.
fn shown_text(item: &ItemRc) -> String {
    if let Some(styled) = item.downcast::<StyledTextItem>() {
        let styled = styled.as_pin_ref().text();
        i_slint_core::styled_text::get_raw_text(&styled).into_owned()
    } else if let Some(input) = item.downcast::<TextInput>() {
        input.as_pin_ref().text().into()
    } else {
        String::new()
    }
}

/// The byte offset into the element's text nearest the window point.
fn offset_at(window: &MainWindow, item: &ItemRc, x: f32, y: f32) -> usize {
    let area = area(item);
    if y < area.top {
        return 0;
    }
    if y >= area.top + area.height {
        return shown_text(item).len();
    }
    let local = LogicalPoint::new(
        (x - area.left).clamp(0.0, (area.width - 1.0).max(0.0)),
        y - area.top,
    );
    let adapter = WindowInner::from_pub(window.window()).window_adapter();
    if let Some(input) = item.downcast::<TextInput>() {
        return input
            .as_pin_ref()
            .byte_offset_for_position(local, &adapter, item)
            .0;
    }
    let Some(styled) = item.downcast::<StyledTextItem>() else {
        return 0;
    };
    let scale = ScaleFactor::new(window.window().scale_factor());
    sharedparley::byte_offset_under_cursor(
        scale,
        styled.as_pin_ref(),
        item,
        item.geometry().size_length(),
        local * scale,
        window.window(),
        adapter.renderer().text_layout_cache(),
    )
    .unwrap_or(0)
}

/// The link right under the window point.
fn link_in(window: &MainWindow, item: &ItemRc, x: f32, y: f32) -> Option<String> {
    let area = area(item);
    if area.distance(x, y) != (0.0, 0.0) {
        return None;
    }
    let styled = item.downcast::<StyledTextItem>()?;
    let adapter = WindowInner::from_pub(window.window()).window_adapter();
    let scale = ScaleFactor::new(window.window().scale_factor());
    sharedparley::link_under_cursor(
        scale,
        styled.as_pin_ref(),
        item,
        item.geometry().size_length(),
        LogicalPoint::new(x - area.left, y - area.top) * scale,
        window.window(),
        adapter.renderer().text_layout_cache(),
    )
}

/// Sets the element's highlight. The same range twice redraws nothing.
fn highlight(item: &ItemRc, (from, to): (usize, usize)) {
    let clamp = |v: usize| v.min(i32::MAX as usize) as i32;
    if let Some(styled) = item.downcast::<StyledTextItem>() {
        styled
            .as_pin_ref()
            .set_selection_offsets(clamp(from), clamp(to));
    } else if let Some(input) = item.downcast::<TextInput>() {
        // Not `set_selection_offsets`, which would also start a blinking cursor.
        let input = input.as_pin_ref();
        let text = input.text();
        let at = |v: usize| text.floor_char_boundary(v.min(text.len())) as i32;
        TextInput::FIELD_OFFSETS
            .anchor_position_byte_offset()
            .apply_pin(input)
            .set(at(from));
        TextInput::FIELD_OFFSETS
            .cursor_position_byte_offset()
            .apply_pin(input)
            .set(at(to));
    }
}

/// The nearest element to a point and the text position there.
fn hit(window: &MainWindow, elements: &[Element], x: f32, y: f32) -> Option<(ItemRc, Pos)> {
    // Past an edge of the chat, the selection stops at what can be seen there.
    let (top, bottom) = (
        window.invoke_chat_view_top(),
        window.invoke_chat_view_bottom(),
    );
    let y = y.clamp(top + 1.0, (bottom - 1.0).max(top + 1.0));
    let (item, spot, _) = elements
        .iter()
        .filter_map(|e| {
            let item = e.item.upgrade()?;
            let area = area(&item);
            (area.width > 0.0 && area.height > 0.0).then(|| (item, e.spot, area.distance(x, y)))
        })
        .min_by(|a, b| a.2.0.total_cmp(&b.2.0).then(a.2.1.total_cmp(&b.2.1)))?;
    let offset = offset_at(window, &item, x, y);
    Some((item, Pos { spot, offset }))
}

/// The unit of `item`'s text around `pos`, as its first and last position.
fn unit_at(unit: Unit, item: &ItemRc, pos: Pos) -> (Pos, Pos) {
    if unit == Unit::Char {
        return (pos, pos);
    }
    let range = unit.around(&shown_text(item), pos.offset);
    let at = |offset| Pos { offset, ..pos };
    (at(range.start), at(range.end))
}

fn styled_text(block: &slint::StyledText) -> String {
    i_slint_core::styled_text::get_raw_text(block).into_owned()
}

/// What a `Block` shows of `block`; `literal` as in the view.
fn part(part: usize, block: &MdBlock, literal: bool, previous: &str) -> Part {
    let kind = block.kind.as_str();
    let diff = |kind: &str| matches!(kind, "add" | "del" | "ctx");
    let content = match kind {
        "table" if !literal => {
            let rows: Vec<_> = block.table_rows.iter().collect();
            Content::Table {
                header: rows.first().is_some_and(|r| r.header),
                align: rows
                    .first()
                    .map(|r| r.cells.iter().map(|c| c.align).collect())
                    .unwrap_or_default(),
                rows: rows
                    .iter()
                    .map(|r| r.cells.iter().map(|c| styled_text(&c.styled)).collect())
                    .collect(),
            }
        }
        "text" | "p" | "li" | "quote" if !literal => Content::Text(styled_text(&block.styled)),
        _ => Content::Text(block.text.as_str().into()),
    };
    Part {
        part,
        tight: diff(kind) && diff(previous),
        content,
    }
}

fn parts<'a>(blocks: impl Iterator<Item = (MdBlock, bool)> + 'a) -> Vec<Part> {
    let mut previous = String::new();
    blocks
        .enumerate()
        .map(|(i, (block, literal))| {
            let out = part(i, &block, literal, &previous);
            previous = block.kind.into();
            out
        })
        .collect()
}

impl App {
    fn chat_order(&self) -> Order {
        self.current
            .and_then(|id| self.transcripts.get(&id))
            .map(|t| {
                t.items
                    .iter()
                    .enumerate()
                    .map(|(i, item)| (item.msg.id, i))
                    .collect()
            })
            .unwrap_or_default()
    }

    /// What the chat shows of the messages at `from..=to`, rows that are not on
    /// screen included. A folded tool row shows nothing.
    fn chat_document(&mut self, from: usize, to: usize) -> Vec<Msg> {
        let Some(id) = self.current else {
            return Vec::new();
        };
        let running = self.runs.contains_key(&id);
        let link_ctx = self
            .session(id)
            .map(|s| (s.workdir.clone(), s.target == Target::Local));
        let t = self.transcript(id);
        let wanted = |i: usize| (from..=to).contains(&i);
        let mut out = Vec::new();
        for row in sc_core::tools::group(&t.tool_entries(), running) {
            match row {
                sc_core::tools::Row::Single(i) if wanted(i) => {
                    let item = &t.items[i];
                    if item.msg.role == Role::Tool {
                        continue;
                    }
                    let chat = match &link_ctx {
                        Some((workdir, can_open)) => {
                            ui::chat_item_for(item, Some(std::path::Path::new(workdir)), *can_open)
                        }
                        None => ui::chat_item(item),
                    };
                    out.push(Msg {
                        id: item.msg.id,
                        parts: parts(chat.blocks.iter().map(|b| (b, false))),
                    });
                }
                sc_core::tools::Row::ToolRun(run) if t.expanded_runs.contains(&run.range.start) => {
                    for i in run.range.clone().filter(|&i| wanted(i)) {
                        let item = &t.items[i];
                        if !item.expanded {
                            continue;
                        }
                        let (blocks, detail) = ui::step_blocks(item);
                        let blocks = blocks.into_iter().map(|b| (b, true));
                        let detail = detail.into_iter().map(|b| (b, false));
                        out.push(Msg {
                            id: item.msg.id,
                            parts: parts(blocks.chain(detail)),
                        });
                    }
                }
                _ => {}
            }
        }
        out
    }

    /// The text of the selection, from the chat's data.
    pub fn selected_chat_text(&mut self) -> Option<String> {
        self.drop_selection_of_other_chat();
        let order = self.chat_order();
        let ends = self.selection.selection?.ends(&order)?;
        let from = *order.get(&ends.0.spot.msg)?;
        let to = *order.get(&ends.1.spot.msg)?;
        let document = self.chat_document(from, to);
        let text = selection::copy_text(&order, ends, &document);
        (!text.is_empty()).then_some(text)
    }

    /// Sets every element's highlight from the selection.
    fn paint_selection(&mut self) {
        let order = self.chat_order();
        let ends = self.selection.selection.and_then(|s| s.ends(&order));
        for element in &self.selection.elements {
            let Some(item) = element.item.upgrade() else {
                continue;
            };
            let range = ends.and_then(|ends| selection::span(&order, ends, element.spot));
            highlight(&item, range.unwrap_or_default());
        }
        self.window
            .global::<ChatSelect>()
            .set_active(ends.is_some());
    }

    /// Finds the elements again and paints them: rows have changed.
    pub fn chat_refresh_selection(&mut self) {
        self.drop_selection_of_other_chat();
        // A message that is gone takes the selection with it.
        if let Some(selection) = self.selection.selection {
            let order = self.chat_order();
            let gone = |pos: Pos| !order.contains_key(&pos.spot.msg);
            if gone(selection.anchor.0) || gone(selection.focus.0) {
                self.selection.selection = None;
            }
        }
        self.read_elements();
        self.paint_selection();
        let lost = self.selection.press.as_ref();
        if lost.is_some_and(|press| press.item.upgrade().is_none()) {
            self.chat_release();
        }
    }

    fn read_elements(&mut self) {
        self.selection.elements = elements(&self.window);
        self.selection.outdated = false;
    }

    /// The rows changed: paint them again if something is selected.
    pub(super) fn selection_changed_rows(&mut self) {
        self.selection.outdated = true;
        let global = self.window.global::<ChatSelect>();
        if global.get_active() {
            global.set_stale(true);
        }
    }

    pub(super) fn drop_selection_of_other_chat(&mut self) {
        if self.selection.chat == self.current {
            return;
        }
        self.clear_chat_selection();
        self.selection.chat = self.current;
    }

    pub fn clear_chat_selection(&mut self) {
        let had = self.selection.selection.take().is_some();
        self.selection.press = None;
        // A drag in the chat that is left would scroll the next one.
        self.window.global::<ChatSelect>().set_dragging(false);
        if had {
            self.read_elements();
            self.paint_selection();
        }
    }

    pub fn chat_press(&mut self, x: f32, y: f32, shift: bool) {
        self.drop_selection_of_other_chat();
        self.read_elements();
        let now = Instant::now();
        let clicks = match self.selection.last_click {
            Some((at, px, py, clicks))
                if now - at < MULTI_CLICK && (x - px).abs() < 4.0 && (y - py).abs() < 4.0 =>
            {
                clicks % 3 + 1
            }
            _ => 1,
        };
        self.selection.last_click = Some((now, x, y, clicks));
        let unit = match clicks {
            2 => Unit::Word,
            3 => Unit::Line,
            _ => Unit::Char,
        };
        let Some((item, pos)) = hit(&self.window, &self.selection.elements, x, y) else {
            self.selection.selection = None;
            self.selection.press = None;
            return;
        };
        let target = unit_at(unit, &item, pos);
        match self.selection.selection.as_mut() {
            // Shift keeps the anchor and moves the other end here.
            Some(selection) if shift => selection.focus = target,
            _ => {
                let mut selection = Selection::new(target.0);
                selection.anchor = target;
                selection.focus = target;
                self.selection.selection = Some(selection);
            }
        }
        self.selection.unit = unit;
        self.selection.press = Some(Press {
            x,
            y,
            dragged: false,
            link: link_in(&self.window, &item, x, y).filter(|_| unit == Unit::Char && !shift),
            item: item.downgrade(),
        });
        self.paint_selection();
    }

    pub fn chat_drag(&mut self, x: f32, y: f32) {
        let Some(press) = self.selection.press.as_mut() else {
            return;
        };
        if !press.dragged
            && (x - press.x).abs() < DRAG_THRESHOLD
            && (y - press.y).abs() < DRAG_THRESHOLD
        {
            return;
        }
        press.dragged = true;
        self.window.global::<ChatSelect>().set_dragging(true);
        let Some((item, pos)) = hit(&self.window, &self.selection.elements, x, y) else {
            return;
        };
        let focus = unit_at(self.selection.unit, &item, pos);
        if let Some(selection) = self.selection.selection.as_mut()
            && selection.focus != focus
        {
            selection.focus = focus;
            self.paint_selection();
        }
    }

    /// Ends a press. Returns the link to open if it was a click on one.
    pub fn chat_release(&mut self) -> Option<String> {
        self.window.global::<ChatSelect>().set_dragging(false);
        let press = self.selection.press.take()?;
        press.link.filter(|_| !press.dragged)
    }

    /// Ends a press that was taken away, which is no click.
    pub fn chat_cancel(&mut self) {
        self.chat_release();
    }

    pub fn chat_link_at(&mut self, x: f32, y: f32) -> bool {
        if self.selection.outdated || self.selection.elements.is_empty() {
            self.read_elements();
        }
        self.selection.elements.iter().any(|e| {
            e.item
                .upgrade()
                .is_some_and(|item| link_in(&self.window, &item, x, y).is_some())
        })
    }

    /// Selects the whole chat as it is now; what streams in later is not part of it.
    pub fn chat_select_all(&mut self) {
        self.drop_selection_of_other_chat();
        let count = self.chat_order().len();
        let document = self.chat_document(0, count);
        let ends = |msg: &Msg, part: &Part| {
            let spot = |cell| Spot {
                msg: msg.id,
                part: part.part,
                cell,
            };
            match &part.content {
                Content::Text(text) => {
                    (!text.is_empty()).then(|| (spot(None), 0, spot(None), text.len()))
                }
                Content::Table { rows, .. } => {
                    let row = rows.len().checked_sub(1)?;
                    let col = rows[row].len().checked_sub(1)?;
                    // Different cells even in a table with one, so that it is copied whole.
                    Some((spot(Some((0, 0))), 0, spot(Some((row, col + 1))), 0))
                }
            }
        };
        let mut all = document
            .iter()
            .flat_map(|m| m.parts.iter().filter_map(move |p| ends(m, p)));
        let first = all.next();
        let last = all.last().or(first);
        self.selection.selection = first.zip(last).map(|(first, last)| {
            let start = Pos {
                spot: first.0,
                offset: first.1,
            };
            let end = Pos {
                spot: last.2,
                offset: last.3,
            };
            Selection {
                anchor: (start, start),
                focus: (end, end),
            }
        });
        self.read_elements();
        self.paint_selection();
    }
}

/// Where a selectable text of the chat is, for tests and screenshots that drive
/// the pointer.
pub(crate) struct Shown {
    pub text: String,
    pub left: f32,
    pub top: f32,
    #[cfg_attr(not(test), expect(dead_code))]
    pub width: f32,
    #[cfg_attr(not(test), expect(dead_code))]
    pub height: f32,
    pub selected: bool,
}

/// The chat's selectable texts, in reading order.
pub(crate) fn shown_texts(window: &MainWindow) -> Vec<Shown> {
    elements(window)
        .iter()
        .filter_map(|e| {
            let item = e.item.upgrade()?;
            let area = area(&item);
            let selected = item
                .downcast::<StyledTextItem>()
                .map(|t| t.as_pin_ref().has_selection())
                .or_else(|| {
                    item.downcast::<TextInput>()
                        .map(|t| t.as_pin_ref().has_selection())
                })?;
            Some(Shown {
                text: shown_text(&item),
                left: area.left,
                top: area.top,
                width: area.width,
                height: area.height,
                selected,
            })
        })
        .collect()
}

/// Whether a key writes something. Keys such as Escape, Tab, the arrows and Page Up
/// are control characters or in the private use area.
fn is_text(key: &str) -> bool {
    key.chars()
        .next()
        .is_some_and(|c| !c.is_control() && !('\u{e000}'..='\u{f8ff}').contains(&c))
}

/// Connects the window's `ChatSelect` callbacks to the installed app.
pub fn wire(window: &MainWindow) {
    use super::with_app;
    let select = window.global::<ChatSelect>();
    let weak = window.as_weak();
    select.on_press(move |x, y, shift| {
        with_app(|a| a.chat_press(x, y, shift));
        // The keys go to the chat from here, not to the message field.
        if let Some(window) = weak.upgrade() {
            window.invoke_focus_chat();
        }
    });
    select.on_drag(|x, y| {
        with_app(|a| a.chat_drag(x, y));
    });
    let weak = window.as_weak();
    select.on_release(move || {
        let link = with_app(App::chat_release).flatten();
        if let Some((window, link)) = weak.upgrade().zip(link) {
            window.global::<ChatLinks>().invoke_open(link.into());
        }
    });
    select.on_cancel(|| {
        with_app(App::chat_cancel);
    });
    let weak = window.as_weak();
    select.on_type_in(move |text| {
        let Some(window) = weak.upgrade().filter(|_| is_text(&text)) else {
            return false;
        };
        // The same key again, now with the field focused, so that it does there
        // all that it would have done. The app is not borrowed here: the field
        // may ask it to paste an image.
        window.invoke_focus_input();
        window
            .window()
            .dispatch_event(WindowEvent::KeyPressed { text });
        true
    });
    select.on_link_at(|x, y| with_app(|a| a.chat_link_at(x, y)).unwrap_or(false));
    select.on_refresh(|| {
        with_app(App::chat_refresh_selection);
    });
    select.on_select_all(|| {
        with_app(App::chat_select_all);
    });
    let weak = window.as_weak();
    select.on_copy(move || {
        let text = with_app(App::selected_chat_text).flatten();
        match (weak.upgrade(), text) {
            (Some(window), Some(text)) => {
                window.global::<ChatClipboard>().invoke_copy(text.into());
                true
            }
            _ => false,
        }
    });
}
