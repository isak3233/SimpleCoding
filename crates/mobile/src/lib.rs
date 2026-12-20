#[cfg(target_os = "android")]
mod camera;
mod chat;
#[cfg(target_os = "android")]
mod installer;
mod network;
#[cfg(any(test, target_os = "android"))]
mod qr;
mod sync;
mod update;
use anyhow::{Context, Result};
use chat::Chat;
use network::{Link, Update};
use sc_core::{
    Provider,
    pairing::Pairing,
    protocol::{ClientMsg, ServerMsg, SessionInfo},
};
use slint::{ComponentHandle, Model, ModelRc, SharedString, VecModel};
use std::{
    collections::HashMap,
    fs,
    io::Write,
    path::{Path, PathBuf},
    time::Duration,
};
use uuid::Uuid;
slint::include_modules!();

#[derive(Default, serde::Serialize, serde::Deserialize)]
struct Settings {
    pairing: Option<Pairing>,
    #[serde(default)]
    cache_id: Uuid,
    leaders: HashMap<Uuid, bool>,
}
impl Settings {
    fn save(&self, path: &Path) -> Result<()> {
        let tmp = path.with_extension("tmp");
        let mut options = fs::OpenOptions::new();
        options.write(true).create_new(true);
        #[cfg(unix)]
        {
            use std::os::unix::fs::OpenOptionsExt;
            options.mode(0o600);
        }
        if tmp.exists() {
            fs::remove_file(&tmp)?;
        }
        let mut file = options.open(&tmp)?;
        file.write_all(&serde_json::to_vec(self)?)?;
        file.sync_all()?;
        fs::rename(tmp, path)?;
        Ok(())
    }
}
fn session(folder: &str, agent: i32, model: &str, yolo: bool) -> SessionInfo {
    SessionInfo {
        session_id: Uuid::new_v4(),
        provider: Provider::ALL
            .get(agent as usize)
            .copied()
            .unwrap_or(Provider::Claude),
        workdir: folder.trim().into(),
        model: (!model.trim().is_empty()).then(|| model.trim().into()),
        title: String::new(),
        updated_at: sc_core::now(),
        running: false,
        last_seq: 0,
        conversation_id: None,
        yolo,
    }
}
fn basename(folder: &str) -> &str {
    Path::new(folder)
        .file_name()
        .and_then(|n| n.to_str())
        .unwrap_or(folder)
}
fn show_sessions(w: &Phone, mut sessions: Vec<SessionInfo>) -> Vec<SessionInfo> {
    let mut folders = Vec::new();
    for s in &sessions {
        let path = SharedString::from(&s.workdir);
        if !folders.contains(&path) {
            folders.push(path)
        }
    }
    sessions.sort_by_key(|s| folders.iter().position(|f| f.as_str() == s.workdir));
    let mut last = "";
    let mut rows = vec![];
    for s in &sessions {
        let age = sc_core::now().saturating_sub(s.updated_at);
        let time = match age {
            ..60 => "now".into(),
            60..3600 => format!("{}m ago", age / 60),
            3600..86400 => format!("{}h ago", age / 3600),
            _ => format!("{}d ago", age / 86400),
        };
        rows.push(Row {
            title: if s.title.is_empty() {
                "Untitled chat".into()
            } else {
                s.title.as_str().into()
            },
            detail: format!("{}   ·   {time}", s.provider.label()).into(),
            folder: if s.workdir == last {
                "".into()
            } else {
                basename(&s.workdir).into()
            },
            path: s.workdir.as_str().into(),
            active: s.running,
        });
        last = &s.workdir;
    }
    w.set_rows(ModelRc::from(rows.as_slice()));
    folders.insert(0, "Choose a recent folder".into());
    w.set_folders(ModelRc::from(folders.as_slice()));
    sessions
}
fn show_chat(w: &Phone, c: &mut Chat) {
    w.set_project(basename(&c.info.workdir).into());
    w.set_agent(c.info.provider.label().into());
    w.set_running(c.info.running || c.seq < c.info.last_seq);
    let model = w.get_bubbles();
    let rows = model
        .as_any()
        .downcast_ref::<VecModel<Bubble>>()
        .expect("mutable chat model");
    for (index, i) in c.items.iter().enumerate().skip(c.dirty_from) {
        let row = Bubble {
            label: i.label.as_str().into(),
            body: i.text.as_str().into(),
            error: i.error,
        };
        if index < rows.row_count() {
            rows.set_row_data(index, row)
        } else {
            rows.push(row)
        }
    }
    c.dirty_from = c.items.len();
}

struct App {
    settings: Settings,
    path: PathBuf,
    runtime: tokio::runtime::Runtime,
    link: Option<Link>,
    sessions: Vec<SessionInfo>,
    chat: Option<Chat>,
    daemon: Vec<SessionInfo>,
    cache: sync::Cache,
    updater: update::Updater,
}
impl App {
    fn cache_path(&self) -> PathBuf {
        self.path
            .with_file_name(format!("sync-{}.json", self.settings.cache_id))
    }
    fn connect(&mut self, w: &Phone, p: Pairing) {
        w.set_vm(p.name.as_str().into());
        w.set_online(false);
        w.set_problem("".into());
        let path = self.cache_path();
        self.cache = fs::read(&path)
            .ok()
            .and_then(|b| serde_json::from_slice(&b).ok())
            .unwrap_or_default();
        self.render(w);
        self.link = Some(Link::connect(&self.runtime, p, path));
    }
    fn render(&mut self, w: &Phone) {
        self.sessions = show_sessions(w, self.cache.merged(&self.daemon));
        let mut folders = vec![SharedString::from("Choose a recent folder")];
        for s in &self.daemon {
            let path = SharedString::from(&s.workdir);
            if !folders.contains(&path) {
                folders.push(path)
            }
        }
        w.set_folders(ModelRc::from(folders.as_slice()));
    }
    fn refresh(&self) {
        self.send(ClientMsg::Sessions);
        if let Some(link) = &self.link {
            let _ = link.refresh.try_send(());
        }
    }
    fn send(&self, msg: ClientMsg) {
        if let Some(l) = &self.link {
            let _ = l.send.send(msg);
        }
    }
    fn list(&mut self, w: &Phone) {
        self.chat = None;
        w.set_readonly("".into());
        w.set_page(1);
        w.set_draft("".into());
        w.set_bubbles(Default::default());
        self.send(ClientMsg::Sessions);
    }
    fn open(&mut self, w: &Phone, mut c: Chat) {
        if w.get_online() {
            self.send(c.attach())
        }
        w.set_bubbles(ModelRc::new(VecModel::default()));
        show_chat(w, &mut c);
        self.chat = Some(c);
        w.set_page(3);
    }
    fn poll(&mut self, w: &Phone) {
        self.updater.poll(w);
        let mut changed = false;
        while let Some(update) = self.link.as_ref().and_then(|l| l.updates.try_recv().ok()) {
            match update {
                Update::Synced(cache) => {
                    self.cache = cache;
                    w.set_sync_issue("".into());
                    self.render(w);
                }
                Update::SyncIssue(reason) => {
                    w.set_sync_issue(reason.into());
                    self.cache = Default::default();
                    self.render(w);
                }
                Update::Online => {
                    w.set_online(true);
                    w.set_problem("".into());
                    self.refresh();
                    if let Some(c) = &self.chat {
                        self.send(c.attach());
                    }
                }
                Update::Offline(reason) => {
                    w.set_online(false);
                    w.set_problem(reason.into());
                }
                Update::Data(ServerMsg::Sessions { sessions }) => {
                    if let Some(c) = &mut self.chat {
                        if let Some(s) = sessions.iter().find(|s| s.session_id == c.info.session_id)
                        {
                            c.info = s.clone();
                        } else {
                            c.info.running = false;
                        }
                        changed = true;
                    }
                    self.daemon = sessions;
                    self.render(w);
                }
                Update::Data(ServerMsg::Error { message }) => w.set_problem(message.into()),
                Update::Data(msg) => {
                    if let Some(c) = &mut self.chat {
                        c.apply(msg);
                        changed = true;
                    }
                }
            }
        }
        if changed && let Some(c) = &mut self.chat {
            show_chat(w, c)
        }
    }
}

#[cfg(target_os = "android")]
static RESUMED: std::sync::atomic::AtomicBool = std::sync::atomic::AtomicBool::new(false);
#[cfg(target_os = "android")]
#[unsafe(no_mangle)]
fn android_main(app: slint::android::AndroidApp) {
    use slint::android::android_activity::{MainEvent, PollEvent};
    let dir = app
        .internal_data_path()
        .expect("Private storage unavailable");
    camera::init(app.clone());
    slint::android::init_with_event_listener(app, |event| {
        if matches!(event, PollEvent::Main(MainEvent::Resume { .. })) {
            RESUMED.store(true, std::sync::atomic::Ordering::Relaxed);
            camera::active(true);
        } else if matches!(event, PollEvent::Main(MainEvent::Pause { .. })) {
            camera::active(false);
        }
    })
    .unwrap();
    run(dir).unwrap();
}

pub fn run(dir: PathBuf) -> Result<()> {
    use std::{cell::RefCell, rc::Rc};
    fs::create_dir_all(&dir)?;
    let path = dir.join("settings.json");
    let settings = if path.exists() {
        serde_json::from_slice(&fs::read(&path)?)
            .ok()
            .context("Invalid settings")?
    } else {
        Settings::default()
    };
    let w = Phone::new()?;
    #[cfg(target_os = "android")]
    let _scanner = camera::bind(&w);
    w.set_version(env!("CARGO_PKG_VERSION").into());
    #[cfg(not(target_os = "android"))]
    w.window().set_size(slint::LogicalSize::new(412., 915.));
    let mut app = App {
        settings,
        path,
        runtime: tokio::runtime::Runtime::new()?,
        link: None,
        sessions: vec![],
        chat: None,
        daemon: vec![],
        cache: Default::default(),
        updater: update::Updater::new(),
    };
    if let Some(p) = app.settings.pairing.clone() {
        app.connect(&w, p);
        w.set_page(1);
    }
    #[cfg(all(target_os = "android", debug_assertions))]
    let pairing_file = dir.join("e2e-pairing.txt");
    let state = Rc::new(RefCell::new(app));
    let access = {
        let weak = w.as_weak();
        move |f: &mut dyn FnMut(&mut App, &Phone) -> Result<()>| {
            if let Some(w) = weak.upgrade()
                && let Err(e) = f(&mut state.borrow_mut(), &w)
            {
                w.set_problem(e.to_string().into());
            }
        }
    };
    macro_rules! callback {
        ($name:ident, |$a:ident, $ui:ident $(, $arg:ident)*| $body:block) => {{
            let access = access.clone();
            w.$name(move |$($arg),*| access(&mut |$a, $ui| {
                $body
                Ok(())
            }));
        }};
    }
    callback!(on_check_update, |a, ui| {
        a.updater.start(ui, false);
    });
    callback!(on_install, |a, ui| {
        a.updater.start(ui, true);
    });
    callback!(on_connect, |a, ui, code| {
        let p = Pairing::decode(&code)?;
        a.settings.cache_id = Uuid::new_v4();
        a.settings.pairing = Some(p.clone());
        a.settings.save(&a.path)?;
        a.connect(ui, p);
        ui.set_page(1);
    });
    #[cfg(all(target_os = "android", debug_assertions))]
    if w.get_page() == 0
        && let Ok(code) = fs::read_to_string(&pairing_file)
    {
        fs::remove_file(pairing_file)?;
        w.invoke_connect(code.into());
    }
    callback!(on_forget, |a, ui| {
        let cache = a.cache_path();
        a.settings = Settings::default();
        a.settings.save(&a.path)?;
        a.link = None;
        a.cache = Default::default();
        a.daemon.clear();
        ui.set_sync_issue("".into());
        for path in [cache.with_extension("partial"), cache] {
            if path.exists() {
                fs::remove_file(path)?;
            }
        }
        a.sessions = show_sessions(ui, vec![]);
        ui.set_online(false);
        ui.set_problem("".into());
        ui.set_vm("".into());
        ui.set_page(0);
    });
    callback!(on_refresh, |a, ui| {
        if ui.get_online() {
            a.refresh()
        } else if let Some(p) = a.settings.pairing.clone() {
            a.connect(ui, p)
        }
    });
    callback!(on_open_chat, |a, ui, index| {
        if let Some(s) = a.sessions.get(index as usize) {
            if !a.daemon.iter().any(|d| d.session_id == s.session_id) {
                let (note, bubbles) = a.cache.history(s.session_id);
                #[cfg(debug_assertions)]
                println!(
                    "e2e: opened synced chat {} with {} messages",
                    s.session_id,
                    bubbles.len()
                );
                ui.set_readonly(note.into());
                ui.set_project(basename(&s.workdir).into());
                ui.set_running(false);
                ui.set_agent(s.provider.label().into());
                ui.set_bubbles(ModelRc::from(bubbles.as_slice()));
                ui.set_page(3);
                return Ok(());
            }
            let leader = a
                .settings
                .leaders
                .get(&s.session_id)
                .copied()
                .unwrap_or(true);
            a.open(ui, Chat::new(s.clone(), leader));
        }
    });
    callback!(on_create, |a, ui, folder, agent, model, leader, full| {
        anyhow::ensure!(!folder.trim().is_empty(), "Enter a project folder");
        let s = session(&folder, agent, &model, full);
        a.settings.leaders.insert(s.session_id, leader);
        a.settings.save(&a.path)?;
        a.open(ui, Chat::new(s, leader));
    });
    callback!(on_send, |a, ui| {
        let prompt = ui.get_draft();
        if let Some(c) = &a.chat
            && !prompt.trim().is_empty()
            && !ui.get_running()
            && ui.get_online()
        {
            a.send(c.start(prompt.to_string()));
            ui.set_running(true);
            ui.set_draft("".into());
        }
    });
    callback!(on_stop, |a, ui| {
        if let Some(c) = &a.chat
            && ui.get_online()
        {
            a.send(ClientMsg::Cancel {
                session_id: c.info.session_id,
            })
        }
    });
    callback!(on_back, |a, ui| {
        if ui.get_page() > 1 {
            a.list(ui)
        } else {
            slint::quit_event_loop()?
        }
    });
    let timer = slint::Timer::default();
    timer.start(
        slint::TimerMode::Repeated,
        Duration::from_millis(50),
        move || {
            access(&mut |a, w| {
                #[cfg(target_os = "android")]
                if RESUMED.swap(false, std::sync::atomic::Ordering::Relaxed)
                    && let Some(p) = a.settings.pairing.clone()
                {
                    a.connect(w, p)
                }
                a.poll(w);
                Ok(())
            })
        },
    );
    w.run()?;
    Ok(())
}

#[cfg(not(target_os = "android"))]
mod screenshot;
#[cfg(not(target_os = "android"))]
pub use screenshot::screenshots;
