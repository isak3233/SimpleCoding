//! Clicks the phone UI for real: the chat settings sheet and the project notes.
//! The other tests call the same code but would not notice a control that does
//! nothing when it is tapped.

use super::*;
use i_slint_core::accessibility::AccessibleStringProperty;
use i_slint_core::item_tree::{ItemRc, ItemTreeRc};
use i_slint_core::window::{PopupWindowLocation, WindowInner};
use sc_core::protocol::{
    ComputerCapabilities, ComputerInfo, ComputerProject, ComputerProvider, ComputerWorkflow,
};
use slint::platform::{PointerEventButton, WindowEvent};
use std::cell::RefCell;
use std::rc::Rc;

/// The middles of the elements whose accessible label matches, in the window.
/// With `popup`, looks in the popup that is open instead of in the window.
fn labelled(w: &Phone, popup: bool, matches: impl Fn(&str) -> bool) -> Vec<(f32, f32)> {
    fn find(
        item: &ItemRc,
        tree: &ItemTreeRc,
        matches: &impl Fn(&str) -> bool,
        out: &mut Vec<(f32, f32)>,
    ) {
        if item.is_accessible()
            && item
                .accessible_string_property(AccessibleStringProperty::Label)
                .is_some_and(|l| matches(&l))
        {
            let area = item.geometry();
            let at = item.map_to_item_tree(area.origin, tree);
            if area.size.width > 0.0 && area.size.height > 0.0 {
                out.push((at.x + area.size.width / 2.0, at.y + area.size.height / 2.0));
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
                *found = (found.0 + at.x, found.1 + at.y);
            }
        }
    } else {
        let tree = inner.component();
        find(&ItemRc::new_root(tree.clone()), &tree, &matches, &mut out);
    }
    // A button and the text inside it can carry the same label.
    out.dedup();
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
        Self {
            w,
            app,
            calls,
            _rx: rx,
            _dir: dir,
        }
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
    use i_slint_core::items::AccessibleRole;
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
        tap(w, button);
        assert!(w.get_notes_open(), "{button} opens the sheet");
        assert_eq!(w.get_notes_tab(), tab);
        tap(w, other);
        assert_eq!(w.get_notes_tab(), other_tab, "{other}");
        tap(w, "Close");
        assert!(!w.get_notes_open());
    }
}
