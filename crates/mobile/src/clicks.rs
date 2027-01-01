//! Clicks the phone UI for real: the message box, the chat panel, the chat
//! settings sheet and the project notes.
//! The other tests call the same code but would not notice a control that does
//! nothing when it is tapped.

use super::*;
use i_slint_core::accessibility::AccessibleStringProperty;
use i_slint_core::item_tree::{ItemRc, ItemTreeRc};
use i_slint_core::items::AccessibleRole;
use i_slint_core::window::{PopupWindowLocation, WindowInner};
use sc_core::protocol::{
    ComputerCapabilities, ComputerInfo, ComputerProject, ComputerProvider, ComputerWorkflow,
};
use slint::platform::{PointerEventButton, WindowEvent};
use std::cell::RefCell;
use std::rc::Rc;

/// An element's place in the window: left, top, width and height.
type Area = (f32, f32, f32, f32);

/// The middles of the elements whose accessible label matches, in the window.
/// With `popup`, looks in the popup that is open instead of in the window.
fn labelled(w: &Phone, popup: bool, matches: impl Fn(&str) -> bool) -> Vec<(f32, f32)> {
    areas(w, popup, matches)
        .into_iter()
        .map(|(x, y, width, height)| (x + width / 2.0, y + height / 2.0))
        .collect()
}

fn areas(w: &Phone, popup: bool, matches: impl Fn(&str) -> bool) -> Vec<Area> {
    fn find(
        item: &ItemRc,
        tree: &ItemTreeRc,
        matches: &impl Fn(&str) -> bool,
        out: &mut Vec<Area>,
    ) {
        // The text inside a panel's row is marked as not worth reading.
        if item.is_accessible()
            && item.accessible_role() != AccessibleRole::None
            && item
                .accessible_string_property(AccessibleStringProperty::Label)
                .is_some_and(|l| matches(&l))
        {
            let area = item.geometry();
            let at = item.map_to_item_tree(area.origin, tree);
            if area.size.width > 0.0 && area.size.height > 0.0 {
                out.push((at.x, at.y, area.size.width, area.size.height));
            }
        }
        let mut child = item.first_child();
        while let Some(next) = child {
            find(&next, tree, matches, out);
            child = next.next_sibling();
        }
    }

    let inner = WindowInner::from_pub(w.window());
    let mut out = Vec::new();
    if popup {
        let popups = inner.active_popups();
        if let Some(open) = popups.last()
            && let PopupWindowLocation::ChildWindow(at) = &open.location
        {
            let root = ItemRc::new_root(open.component.clone());
            find(&root, &open.component, &matches, &mut out);
            for found in &mut out {
                *found = (found.0 + at.x, found.1 + at.y, found.2, found.3);
            }
        }
    } else {
        let tree = inner.component();
        find(&ItemRc::new_root(tree.clone()), &tree, &matches, &mut out);
    }
    // A button and the text inside it can carry the same label; the button,
    // found first, stays.
    let middle = |a: &Area| (a.0 + a.2 / 2.0, a.1 + a.3 / 2.0);
    out.dedup_by(|b, a| {
        let (a, b) = (middle(a), middle(b));
        (a.0 - b.0).abs() < 1.0 && (a.1 - b.1).abs() < 1.0
    });
    out
}

/// Lets timers run and the layout settle.
fn settle(w: &Phone) {
    for _ in 0..3 {
        std::thread::sleep(std::time::Duration::from_millis(60));
        slint::platform::update_timers_and_animations();
        let _ = w.window().take_snapshot().unwrap();
    }
}

fn click(w: &Phone, (x, y): (f32, f32)) {
    // Far enough apart in time not to count as a double click.
    std::thread::sleep(std::time::Duration::from_millis(500));
    let position = slint::LogicalPosition::new(x, y);
    let button = PointerEventButton::Left;
    let window = w.window();
    window.dispatch_event(WindowEvent::PointerMoved { position });
    window.dispatch_event(WindowEvent::PointerPressed { position, button });
    window.dispatch_event(WindowEvent::PointerReleased { position, button });
    settle(w);
}

/// Taps the one element with this label.
fn tap(w: &Phone, label: &str) {
    let found = labelled(w, false, |l| l == label);
    assert_eq!(found.len(), 1, "elements labelled {label:?}: {found:?}");
    click(w, found[0]);
}

type Calls = Rc<RefCell<Vec<(String, i32)>>>;

/// A phone with the callbacks of these sheets wired to the app as `lib.rs` does.
struct Clicked {
    w: Phone,
    app: Rc<RefCell<App>>,
    calls: Calls,
    _rx: tokio::sync::mpsc::UnboundedReceiver<ClientMsg>,
    _dir: tempfile::TempDir,
}

impl Clicked {
    fn new() -> Self {
        slint::platform::set_platform(Box::new(crate::screenshot::Headless)).unwrap();
        let w = Phone::new().unwrap();
        w.show().unwrap();
        w.window().set_size(slint::LogicalSize::new(412.0, 915.0));
        w.set_online(true);
        let dir = tempfile::tempdir().unwrap();
        let runtime = tokio::runtime::Runtime::new().unwrap();
        let (link, rx) = network::Link::test(&runtime);
        let mut app = App::new(
            Settings::default(),
            dir.path().join("settings.json"),
            runtime,
        );
        app.link = Some(link);
        let app = Rc::new(RefCell::new(app));
        let calls = Calls::default();

        let (a, weak) = (app.clone(), w.as_weak());
        w.on_open_config(move || {
            let w = weak.unwrap();
            a.borrow_mut().show_config(&w);
            w.set_cfg_open(true);
        });
        let (a, weak, seen) = (app.clone(), w.as_weak(), calls.clone());
        w.on_pick(move |field, index| {
            seen.borrow_mut().push((field.to_string(), index));
            a.borrow_mut().pick(&weak.unwrap(), &field, index).unwrap();
        });
        let (a, weak) = (app.clone(), w.as_weak());
        w.on_open_notes_tab(move |tab| {
            let w = weak.unwrap();
            a.borrow_mut().notes_tab = tab;
            w.set_notes_open(true);
            a.borrow_mut().refresh_notes(&w);
        });
        let (a, weak) = (app.clone(), w.as_weak());
        w.on_select_notes_tab(move |tab| {
            a.borrow_mut().notes_tab = tab;
            a.borrow_mut().show_notes(&weak.unwrap());
        });
        // The rest only need to be seen to be called.
        let log = |name: &'static str| {
            let seen = calls.clone();
            move || seen.borrow_mut().push((name.to_string(), 0))
        };
        w.on_send(log("send"));
        w.on_stop(log("stop"));
        w.on_continue_chat(log("continue"));
        w.on_pick_image(log("image"));
        w.on_start_voice(log("voice"));
        w.on_open_branch_sheet(log("branch"));
        w.on_archive_current(log("archive"));
        let seen = calls.clone();
        w.on_archive_chat(move |_, archived| {
            seen.borrow_mut()
                .push(("archive chat".into(), archived.into()));
        });
        let seen = calls.clone();
        w.on_request_delete(move |id| {
            seen.borrow_mut().push((format!("delete {id}"), 0));
        });
        Self {
            w,
            app,
            calls,
            _rx: rx,
            _dir: dir,
        }
    }

    /// Opens an idle chat of the VM.
    fn open_chat(&self) -> Uuid {
        let chat = session("/demo/project", 0, "", false);
        let id = chat.session_id;
        self.app
            .borrow_mut()
            .open(&self.w, chat::Chat::new(chat, None, None));
        settle(&self.w);
        id
    }

    /// The callbacks called since the last time.
    fn called(&self) -> Vec<String> {
        std::mem::take(&mut *self.calls.borrow_mut())
            .into_iter()
            .map(|(name, _)| name)
            .collect()
    }

    /// Taps the chat's settings line and changes Model, Effort, Mode and Workflow.
    fn change_all_settings(&self) {
        let w = &self.w;
        let line = labelled(w, false, |l| l.starts_with("Chat settings:"));
        assert_eq!(line.len(), 1, "the settings line");
        click(w, line[0]);
        assert!(w.get_cfg_open(), "the sheet opens");

        // Model, Effort and Workflow are the sheet's three lists, in that order.
        for (list, field) in ["model", "effort", "workflow"].into_iter().enumerate() {
            let model = match field {
                "model" => w.get_cfg_models(),
                "effort" => w.get_cfg_efforts(),
                _ => w.get_cfg_workflows(),
            };
            let wanted = model.row_data(1).unwrap_or_else(|| panic!("no {field}"));
            let boxes = combo_boxes(w);
            assert_eq!(boxes.len(), 3, "the three lists");
            click(w, boxes[list]);
            let row = labelled(w, true, |l| l == wanted.as_str());
            assert_eq!(row.len(), 1, "{field}: {wanted}");
            click(w, row[0]);
            assert_eq!(
                std::mem::take(&mut *self.calls.borrow_mut()),
                [(field.to_string(), 1)]
            );
            let shown = match field {
                "model" => w.get_cfg_model(),
                "effort" => w.get_cfg_effort(),
                _ => w.get_cfg_workflow(),
            };
            assert_eq!(shown, 1, "{field} is chosen");
        }

        let modes = w.get_cfg_modes();
        let other = (w.get_cfg_mode() + 1) % modes.row_count() as i32;
        let name = modes.row_data(other as usize).unwrap();
        tap(w, &format!("Mode {name}"));
        assert_eq!(
            std::mem::take(&mut *self.calls.borrow_mut()),
            [("mode".to_string(), other)]
        );
        assert_eq!(w.get_cfg_mode(), other, "the mode is chosen");
        assert!(w.get_cfg_open(), "the sheet stays open");
    }
}

/// The lists of the settings sheet, from the top.
fn combo_boxes(w: &Phone) -> Vec<(f32, f32)> {
    fn find(item: &ItemRc, tree: &ItemTreeRc, out: &mut Vec<(f32, f32)>) {
        if item.is_accessible() && item.accessible_role() == AccessibleRole::Combobox {
            let area = item.geometry();
            let at = item.map_to_item_tree(area.origin, tree);
            out.push((at.x + area.size.width / 2.0, at.y + area.size.height / 2.0));
        }
        let mut child = item.first_child();
        while let Some(next) = child {
            find(&next, tree, out);
            child = next.next_sibling();
        }
    }
    let tree = WindowInner::from_pub(w.window()).component();
    let mut out = Vec::new();
    find(&ItemRc::new_root(tree.clone()), &tree, &mut out);
    out.sort_by(|a, b| a.1.total_cmp(&b.1));
    out
}

#[test]
fn the_settings_of_a_vm_chat_change_by_tapping() {
    let t = Clicked::new();
    let chat = session("/demo/project", 0, "", false);
    let id = chat.session_id;
    {
        let mut a = t.app.borrow_mut();
        a.daemon = vec![chat.clone()];
        a.render(&t.w);
        a.open(&t.w, chat::Chat::new(chat, None, None));
    }
    settle(&t.w);
    t.change_all_settings();
    assert!(t.app.borrow().settings.pending.contains_key(&id));
}

#[test]
fn the_settings_of_a_computer_chat_change_by_tapping() {
    let t = Clicked::new();
    let computer = Uuid::new_v4();
    let workflow = ComputerWorkflow {
        id: "review".into(),
        name: "Review".into(),
    };
    let chat = session("/demo/project", 0, "", false);
    {
        let mut a = t.app.borrow_mut();
        a.computers.hosts = vec![ComputerInfo {
            computer_id: computer,
            name: "Studio".into(),
            online: true,
            last_seen: 0,
            capabilities: ComputerCapabilities {
                projects: vec![ComputerProject {
                    project_id: computer,
                    name: "Demo".into(),
                    path: "/demo/project".into(),
                    workflows: vec![workflow],
                    standalone: false,
                }],
                providers: vec![ComputerProvider {
                    provider: Provider::Claude,
                    installed: true,
                    models: vec!["claude-opus-5-6".into()],
                    model_names: vec!["Opus 5.6".into()],
                    default_model: Some("claude-opus-5-6".into()),
                    default_effort: Some("high".into()),
                    model_efforts: Default::default(),
                }],
                can_configure: true,
                ..Default::default()
            },
        }];
        a.computers.current = Some(computer);
        a.open(&t.w, chat::Chat::new(chat, None, None));
    }
    settle(&t.w);
    t.change_all_settings();
}

#[test]
fn roadmap_and_fixes_open_their_sheet() {
    let t = Clicked::new();
    let w = &t.w;
    let chat = session("/demo/project", 0, "", false);
    t.app
        .borrow_mut()
        .open(w, chat::Chat::new(chat, None, None));
    w.set_show_notes_buttons(true);
    settle(w);
    for (button, tab, other, other_tab) in
        [("Roadmap", 0, "FIXES.md", 1), ("Fixes", 1, "ROADMAP.md", 0)]
    {
        assert!(
            labelled(w, false, |l| l == button).is_empty(),
            "in the panel"
        );
        tap(w, "Chat menu");
        tap(w, button);
        assert!(!w.get_sheet_open(), "{button} closes the panel");
        assert!(w.get_notes_open(), "{button} opens the sheet");
        assert_eq!(w.get_notes_tab(), tab);
        tap(w, other);
        assert_eq!(w.get_notes_tab(), other_tab, "{other}");
        tap(w, "Close");
        assert!(!w.get_notes_open());
    }
}

#[test]
fn the_buttons_of_the_message_box_do_what_they_say() {
    let t = Clicked::new();
    let w = &t.w;
    t.open_chat();

    tap(w, "Attach image");
    assert_eq!(t.called(), ["image"]);
    tap(w, "Voice input");
    assert_eq!(t.called(), ["voice"]);
    w.set_voice_recording(true);
    settle(w);
    tap(w, "Stop voice input");
    assert_eq!(t.called(), ["voice"]);
    w.set_voice_recording(false);

    // Nothing to send: the button is there but does nothing.
    settle(w);
    tap(w, "Send");
    assert!(t.called().is_empty());
    let place = labelled(w, false, |l| l == "Send");

    w.set_draft("Hello".into());
    settle(w);
    tap(w, "Send");
    assert_eq!(t.called(), ["send"]);

    w.set_running(true);
    settle(w);
    tap(w, "Queue");
    assert_eq!(t.called(), ["send"]);

    w.set_draft("".into());
    settle(w);
    assert_eq!(labelled(w, false, |l| l == "Stop"), place, "nothing jumps");
    tap(w, "Stop");
    assert_eq!(t.called(), ["stop"]);

    w.set_running(false);
    w.set_can_continue(true);
    settle(w);
    assert_eq!(labelled(w, false, |l| l == "Continue"), place);
    tap(w, "Continue");
    assert_eq!(t.called(), ["continue"]);

    w.set_sending(true);
    settle(w);
    assert_eq!(labelled(w, false, |l| l == "Sending\u{2026}"), place);
    tap(w, "Sending\u{2026}");
    assert!(t.called().is_empty());
}

#[test]
fn every_row_of_the_chat_panel_works() {
    let t = Clicked::new();
    let w = &t.w;
    let id = t.open_chat();
    w.set_show_notes_buttons(true);
    w.set_git_is_repo(true);
    w.set_git_branch("main".into());
    w.set_chat_can_archive(true);
    w.set_chat_can_delete(true);
    w.set_roadmap_open_count(3);
    settle(w);
    let choose = |label: &str| {
        tap(w, "Chat menu");
        assert!(w.get_sheet_open(), "the panel opens");
        tap(w, label);
        assert!(!w.get_sheet_open(), "{label} closes the panel");
    };

    choose("Roadmap");
    assert!(w.get_notes_open());
    assert_eq!(w.get_notes_tab(), 0);
    w.set_notes_open(false);
    settle(w);
    choose("Fixes");
    assert_eq!(w.get_notes_tab(), 1);
    w.set_notes_open(false);
    settle(w);
    t.called();
    choose("Git branch");
    assert_eq!(t.called(), ["branch"]);

    choose("Side agent");
    assert!(w.get_show_note(), "the side agent opens");
    tap(w, "Close side agent");
    assert!(!w.get_show_note());
    // While it works, the chat shows it and a tap opens it.
    w.set_side_working(true);
    settle(w);
    tap(w, "Side agent working");
    assert!(w.get_show_note());
    choose("Side agent");
    assert!(!w.get_show_note(), "the row closes it as well");
    w.set_side_working(false);
    settle(w);

    t.called();
    choose("Archive");
    assert_eq!(t.called(), ["archive"]);
    choose("Delete");
    assert_eq!(t.called(), [format!("delete {id}")]);
    w.set_chat_archived(true);
    settle(w);
    choose("Unarchive");
    assert_eq!(t.called(), ["archive"]);

    // The x, a tap above the panel and the back button close it.
    choose("Close");
    tap(w, "Chat menu");
    click(w, (200.0, 60.0));
    assert!(!w.get_sheet_open(), "the scrim closes the panel");
    tap(w, "Chat menu");
    w.window().dispatch_event(WindowEvent::KeyPressed {
        text: slint::platform::Key::Back.into(),
    });
    settle(w);
    assert!(!w.get_sheet_open(), "back closes the panel");
    assert_eq!(w.get_page(), 3, "and stays in the chat");
    assert!(t.called().is_empty());

    // Without a connection only what is on the phone can be opened.
    w.set_online(false);
    settle(w);
    tap(w, "Chat menu");
    for label in ["Git branch", "Unarchive", "Delete"] {
        tap(w, label);
        assert!(w.get_sheet_open(), "{label} is off");
    }
    assert!(t.called().is_empty());
}

#[test]
fn the_chat_panel_shows_only_what_the_chat_has() {
    let t = Clicked::new();
    let w = &t.w;
    t.open_chat();
    let shown = |label: &str| !labelled(w, false, |l| l == label).is_empty();
    w.set_show_notes_buttons(false);
    w.set_git_is_repo(false);
    w.set_chat_can_delete(false);
    // A computer's chat has no side agent.
    w.set_computer("Studio".into());
    settle(w);
    tap(w, "Chat menu");
    assert!(shown("Archive"));
    for label in ["Roadmap", "Fixes", "Git branch", "Side agent", "Delete"] {
        assert!(!shown(label), "{label}");
    }
    tap(w, "Close");

    // With nothing to offer there is no menu; one thing is enough for it.
    w.set_chat_can_archive(false);
    settle(w);
    assert!(!shown("Chat menu"));
    w.set_show_notes_buttons(true);
    settle(w);
    tap(w, "Chat menu");
    assert!(shown("Roadmap"));
    assert!(!shown("Archive"));
}

#[test]
fn the_chat_list_panel_only_archives_and_deletes() {
    let t = Clicked::new();
    let w = &t.w;
    w.set_page(1);
    w.set_show_notes_buttons(true);
    w.set_git_is_repo(true);
    w.set_sheet_chat_id("one".into());
    w.set_sheet_title("Fix offline sync".into());
    w.set_sheet_can_delete(true);
    for (label, call) in [("Archive", "archive chat"), ("Delete", "delete one")] {
        w.set_sheet_open(true);
        settle(w);
        for other in ["Roadmap", "Fixes", "Git branch", "Side agent"] {
            assert!(labelled(w, false, |l| l == other).is_empty(), "{other}");
        }
        tap(w, label);
        assert!(!w.get_sheet_open());
        assert_eq!(t.called(), [call]);
    }
}

#[test]
fn a_long_message_never_goes_under_the_buttons() {
    let t = Clicked::new();
    let w = &t.w;
    t.open_chat();
    let field = || {
        let found = areas(w, false, |l| l == "Message");
        assert_eq!(found.len(), 1, "the message field");
        found[0]
    };
    let long = "A fairly long line of text that has to wrap on a phone.\n".repeat(30);
    for (width, height) in [(360.0, 720.0), (412.0, 915.0), (360.0, 430.0)] {
        w.window().set_size(slint::LogicalSize::new(width, height));
        w.set_draft("".into());
        settle(w);
        let (.., empty) = field();
        w.set_draft(long.as_str().into());
        settle(w);
        let (left, top, across, tall) = field();
        assert!(tall > empty, "it grows: {empty} to {tall}");
        assert!(tall <= empty * 6.0 + 1.0, "six lines at most: {tall}");
        assert!(left >= 0.0 && left + across <= width);
        for button in ["Attach image", "Voice input", "Send"] {
            let found = areas(w, false, |l| l == button);
            assert_eq!(found.len(), 1, "{button}");
            let (_, y, across, down) = found[0];
            assert!(
                top + tall <= y,
                "{button} at {y} under text to {}",
                top + tall
            );
            assert!(across >= 44.0 && down >= 44.0, "{button} is large enough");
            assert!(y + down <= height, "{button} is on the screen");
        }
    }
}

fn press(w: &Phone, key: impl Into<slint::SharedString>) {
    let text = key.into();
    w.window()
        .dispatch_event(WindowEvent::KeyPressed { text: text.clone() });
    w.window().dispatch_event(WindowEvent::KeyReleased { text });
    settle(w);
}

#[test]
fn enter_sends_and_shift_enter_breaks_the_line() {
    let t = Clicked::new();
    let w = &t.w;
    t.open_chat();
    tap(w, "Message");
    press(w, "a");
    let shift = slint::platform::Key::Shift;
    w.window()
        .dispatch_event(WindowEvent::KeyPressed { text: shift.into() });
    press(w, slint::platform::Key::Return);
    w.window()
        .dispatch_event(WindowEvent::KeyReleased { text: shift.into() });
    press(w, "b");
    assert_eq!(w.get_draft(), "a\nb");
    assert!(t.called().is_empty());
    press(w, slint::platform::Key::Return);
    assert_eq!(t.called(), ["send"]);
    assert_eq!(w.get_draft(), "a\nb", "the app empties the field");
}

#[test]
fn a_new_chat_has_the_keyboard_in_the_message_field() {
    let t = Clicked::new();
    let w = &t.w;
    w.set_draft_open(true);
    w.set_page(3);
    settle(w);
    press(w, "h");
    assert_eq!(w.get_draft(), "h");
}
