//! Push-notiser när appen inte körs. VM:en skickar dem genom Firebase; här hålls valen,
//! token skickas till VM:en och en tryckt notis öppnar sin chat. Java-delen
//! (`io.github.isak3233.simplecoding.Push`) nås genom [`Platform`], så att allt utom JNI
//! går att testa.

use crate::{App, Phone};
use sc_core::protocol::{ClientMsg, PushClientConfig};
use std::time::{Duration, Instant};
use uuid::Uuid;

const NOT_SET_UP: &str = "Not set up on the VM";
const BLOCKED: &str = "Blocked in Android settings";

/// Det Java kan. Utan det (på datorn, eller om klassen saknas) finns inga notiser.
pub trait Platform {
    fn available(&mut self) -> bool {
        false
    }
    fn configure(&mut self, _config: &PushClientConfig) {}
    /// Tom tills Firebase har svarat.
    fn token(&mut self) -> String {
        String::new()
    }
    fn error(&mut self) -> String {
        String::new()
    }
    fn disable(&mut self) {}
    fn allowed(&mut self) -> bool {
        false
    }
    fn ask_permission(&mut self) {}
    /// Chatten för en tryckt notis, en gång. Annars tom.
    fn take_opened(&mut self) -> String {
        String::new()
    }
    fn clear(&mut self, _session: Uuid) {}
}

#[cfg(not(target_os = "android"))]
fn platform() -> Box<dyn Platform> {
    struct Unavailable;
    impl Platform for Unavailable {}
    Box::new(Unavailable)
}

#[cfg(target_os = "android")]
pub use android::init;
#[cfg(target_os = "android")]
use android::platform;

/// Valen, sparade i telefonen. `token` är den senast registrerade.
#[derive(Debug, Clone, PartialEq, serde::Serialize, serde::Deserialize)]
#[serde(default)]
pub struct Prefs {
    pub enabled: bool,
    pub approval: bool,
    pub plan: bool,
    pub run: bool,
    pub token: Option<String>,
}
impl Default for Prefs {
    fn default() -> Self {
        Prefs {
            enabled: false,
            approval: true,
            plan: true,
            run: true,
            token: None,
        }
    }
}

/// Vad VM:en har svarat på den här anslutningen.
#[derive(Debug, Default, PartialEq)]
enum Vm {
    #[default]
    Unknown,
    Ready,
    /// Inte inställt, eller en äldre daemon.
    NotSetUp,
}

pub struct State {
    pub platform: Box<dyn Platform>,
    vm: Vm,
    /// Registrerad på den här anslutningen.
    sent: Option<ClientMsg>,
    next_token: Instant,
    next_check: Instant,
    blocked: bool,
    /// Notisen som tryckts, tills dess chat går att öppna.
    opened: Option<Uuid>,
    /// Chattlistan har kommit sedan anslutningen eller trycket.
    listed: bool,
    /// Datorlistan har kommit sedan anslutningen eller trycket.
    computers_listed: bool,
    /// Anslutna datorer vars chattlista ännu inte kommit.
    pending_computers: std::collections::HashSet<Uuid>,
}
impl Default for State {
    fn default() -> Self {
        State {
            platform: platform(),
            vm: Default::default(),
            sent: None,
            next_token: Instant::now(),
            next_check: Instant::now(),
            blocked: false,
            opened: None,
            listed: false,
            computers_listed: false,
            pending_computers: Default::default(),
        }
    }
}

impl App {
    /// Visar valen och det korta läget i Settings.
    pub(super) fn show_push(&mut self, w: &Phone) {
        let available = self.push.platform.available();
        let prefs = &self.settings.push;
        w.set_push_available(available);
        w.set_push_on(prefs.enabled);
        w.set_push_approval(prefs.approval);
        w.set_push_plan(prefs.plan);
        w.set_push_run(prefs.run);
        let status = if !prefs.enabled {
            ""
        } else if self.push.blocked {
            BLOCKED
        } else if self.push.vm == Vm::NotSetUp {
            NOT_SET_UP
        } else {
            ""
        };
        w.set_push_status(status.into());
    }

    /// En ny anslutning: VM:en får frågan och registreringen igen.
    pub(super) fn push_reset(&mut self) {
        self.push.vm = Vm::Unknown;
        self.push.sent = None;
        self.push.listed = false;
        self.push.computers_listed = false;
        self.push.pending_computers.clear();
    }

    pub(super) fn push_online(&mut self, w: &Phone) {
        self.push_reset();
        if self.settings.push.enabled && self.push.platform.available() {
            self.send(ClientMsg::PushConfig);
        }
        self.push_resumed();
        if let Some(id) = w.get_chat_id().parse().ok().filter(|_| w.get_page() == 3) {
            self.push.platform.clear(id);
        }
        self.show_push(w);
    }

    /// Appen syns igen: en notis kan ha tryckts och tillståndet ändrats.
    pub(super) fn push_resumed(&mut self) {
        self.push.next_check = Instant::now();
    }

    pub(super) fn push_config(&mut self, w: &Phone, config: Option<PushClientConfig>) {
        if !self.settings.push.enabled {
            return;
        }
        match config {
            Some(config) => {
                self.push.platform.configure(&config);
                self.push.vm = Vm::Ready;
                self.push.next_token = Instant::now();
            }
            None => self.push.vm = Vm::NotSetUp,
        }
        self.show_push(w);
    }

    /// En äldre daemon känner inte till meddelandena.
    pub(super) fn push_unknown(&mut self, w: &Phone) {
        self.push.vm = Vm::NotSetUp;
        self.show_push(w);
    }

    pub(super) fn push_tested(&mut self, w: &Phone, error: Option<String>) {
        let failed = error.is_some();
        let message = error.unwrap_or_else(|| "Test sent".into());
        self.show_toast(w, &message, "", failed, Duration::from_secs(4), None);
    }

    /// Registrerar när token finns eller har bytts, och när valen har ändrats.
    fn push_register(&mut self) -> anyhow::Result<()> {
        let prefs = &self.settings.push;
        if !prefs.enabled || self.push.vm != Vm::Ready || self.link.is_none() {
            return Ok(());
        }
        let token = self.push.platform.token();
        if token.is_empty() {
            return Ok(());
        }
        let message = ClientMsg::PushRegister {
            replaces: prefs.token.clone().filter(|old| *old != token),
            token: token.clone(),
            approval: prefs.approval,
            plan: prefs.plan,
            run: prefs.run,
        };
        let same = matches!(&self.push.sent, Some(ClientMsg::PushRegister { token: t, approval, plan, run, .. })
            if *t == token && (*approval, *plan, *run) == (prefs.approval, prefs.plan, prefs.run));
        if same {
            return Ok(());
        }
        self.send(message.clone());
        self.push.sent = Some(message);
        if self.settings.push.token.as_ref() != Some(&token) {
            self.settings.push.token = Some(token);
            self.settings.save(&self.path)?;
        }
        Ok(())
    }

    pub(super) fn push_toggle(&mut self, w: &Phone, on: bool) -> anyhow::Result<()> {
        self.settings.push.enabled = on;
        self.push.vm = Vm::Unknown;
        self.push.sent = None;
        if on {
            self.push.platform.ask_permission();
            if w.get_online() {
                self.send(ClientMsg::PushConfig);
            }
        } else {
            if let Some(token) = self.settings.push.token.take() {
                self.send(ClientMsg::PushUnregister { token });
            }
            self.push.platform.disable();
            self.push.blocked = false;
        }
        self.push.next_check = Instant::now() + Duration::from_secs(1);
        self.settings.save(&self.path)?;
        self.show_push(w);
        Ok(())
    }

    /// `kind`: 0 frågor om lov, 1 planer, 2 klara turer.
    pub(super) fn push_kind(&mut self, w: &Phone, kind: i32, on: bool) -> anyhow::Result<()> {
        let prefs = &mut self.settings.push;
        match kind {
            0 => prefs.approval = on,
            1 => prefs.plan = on,
            _ => prefs.run = on,
        }
        self.settings.save(&self.path)?;
        self.push_register()?;
        self.show_push(w);
        Ok(())
    }

    pub(super) fn push_test(&mut self, w: &Phone) {
        let token = self.push.platform.token();
        if self.push.vm == Vm::Ready && !token.is_empty() {
            self.send(ClientMsg::PushTest { token });
            return;
        }
        let error = self.push.platform.error();
        let message = match error.as_str() {
            _ if self.push.vm == Vm::NotSetUp => NOT_SET_UP,
            "" => "Not ready yet",
            e => e,
        };
        self.show_toast(w, message, "", true, Duration::from_secs(4), None);
    }

    /// Byte eller glömska av VM: den gamla ska sluta skicka. Länken lever en stund till,
    /// så att avregistreringen hinner iväg om VM:en går att nå.
    pub(super) fn push_leave(&mut self) {
        let Some(token) = self.settings.push.token.take() else {
            return;
        };
        self.send(ClientMsg::PushUnregister { token });
        // Även om den gamla inte nås slutar dess token att gälla.
        self.push.platform.disable();
        self.push_reset();
        if let Some(link) = self.link.take() {
            self.runtime.spawn(async move {
                tokio::time::sleep(Duration::from_secs(5)).await;
                drop(link);
            });
        }
    }

    /// Körs ofta; gör själv något bara då och då.
    pub(super) fn push_poll(&mut self, w: &Phone) -> anyhow::Result<()> {
        let now = Instant::now();
        if now >= self.push.next_check {
            self.push.next_check = now + Duration::from_secs(1);
            if self.push.platform.available() {
                let opened = self.push.platform.take_opened();
                if let Ok(id) = Uuid::parse_str(&opened) {
                    self.push.opened = Some(id);
                    // En färsk lista, ifall chatten är ny.
                    self.push.listed = false;
                    self.push.computers_listed = false;
                    self.push.pending_computers.clear();
                    if w.get_online() {
                        self.send(ClientMsg::Sessions);
                        self.send(ClientMsg::ListComputers);
                    }
                }
                let blocked = self.settings.push.enabled && !self.push.platform.allowed();
                if blocked != self.push.blocked {
                    self.push.blocked = blocked;
                    self.show_push(w);
                }
            }
        }
        if now >= self.push.next_token && self.push.vm == Vm::Ready {
            // Tätt tills token finns, sedan bara för att märka ett byte.
            let wait = if self.push.sent.is_some() { 60 } else { 2 };
            self.push.next_token = now + Duration::from_secs(wait);
            self.push_register()?;
        }
        Ok(())
    }

    /// Chattlistan har kommit: nu går det att säga om den tryckta chatten finns.
    pub(super) fn push_listed(&mut self, w: &Phone) {
        self.push.listed = true;
        self.push_open(w);
    }

    pub(super) fn push_computers(&mut self, w: &Phone, hosts: &[sc_core::protocol::ComputerInfo]) {
        self.push.computers_listed = true;
        self.push.pending_computers = hosts
            .iter()
            .filter(|h| h.online)
            .map(|h| h.computer_id)
            .collect();
        self.push_open(w);
    }

    pub(super) fn push_computer_sessions(&mut self, w: &Phone, computer_id: Uuid) {
        self.push.pending_computers.remove(&computer_id);
        self.push_open(w);
    }

    pub(super) fn push_open(&mut self, w: &Phone) {
        if self.settings.pairing.is_none() {
            self.push.opened = None;
            return;
        }
        if !w.get_online() || w.get_starting() {
            return;
        }
        let Some(id) = self.push.opened else {
            return;
        };
        if self.is_hidden(id) {
            self.push.opened = None;
            return;
        }
        let live = self.daemon.iter().any(|s| s.session_id == id)
            || self.computers.owner(id).is_some_and(|h| h.online);
        if live {
            self.push.opened = None;
            self.push.platform.clear(id);
            // Stänger det som är öppet, även en datorchatt.
            self.list(w);
            self.open_chat(w, id);
            return;
        }
        if self.push.listed && self.push.computers_listed && self.push.pending_computers.is_empty()
        {
            self.push.opened = None;
            if self.sessions.iter().any(|s| s.session_id == id) {
                self.push.platform.clear(id);
                self.list(w);
                self.open_chat(w, id);
            }
        }
    }
}

#[cfg(target_os = "android")]
mod android {
    use super::*;
    use anyhow::Result;
    use jni::{
        JNIEnv, JavaVM,
        objects::{JClass, JObject, JString, JValue},
    };
    use slint::android::AndroidApp;
    use std::cell::RefCell;

    const CLASS: &str = "io.github.isak3233.simplecoding.Push";

    thread_local! { static ACTIVITY: RefCell<Option<AndroidApp>> = const { RefCell::new(None) }; }

    pub fn init(app: AndroidApp) {
        ACTIVITY.with_borrow_mut(|a| *a = Some(app));
    }

    pub(super) fn platform() -> Box<dyn Platform> {
        Box::new(Java {
            app: ACTIVITY.with_borrow(Clone::clone),
            found: None,
        })
    }

    struct Java {
        app: Option<AndroidApp>,
        found: Option<bool>,
    }

    impl Java {
        /// Kör `f` med klassen och aktiviteten. Javas undantag rensas alltid.
        fn call<T>(
            &self,
            f: impl FnOnce(&mut JNIEnv, &JClass, &JObject) -> Result<T>,
        ) -> Option<T> {
            let app = self.app.as_ref()?;
            // AndroidApp håller en global referens till aktiviteten under hela anropet.
            let vm = unsafe { JavaVM::from_raw(app.vm_as_ptr().cast()) }.ok()?;
            let mut env = vm.attach_current_thread().ok()?;
            let activity = unsafe { JObject::from_raw(app.activity_as_ptr().cast()) };
            let result = env.with_local_frame(16, |env| -> Result<T> {
                // FindClass ser inte appens klasser från en egen tråd.
                let loader = env
                    .call_method(
                        &activity,
                        "getClassLoader",
                        "()Ljava/lang/ClassLoader;",
                        &[],
                    )?
                    .l()?;
                let name = env.new_string(CLASS)?;
                let class = env
                    .call_method(
                        &loader,
                        "loadClass",
                        "(Ljava/lang/String;)Ljava/lang/Class;",
                        &[(&name).into()],
                    )?
                    .l()?;
                f(env, &JClass::from(class), &activity)
            });
            if env.exception_check().unwrap_or(false) {
                let _ = env.exception_clear();
            }
            result.ok()
        }

        /// En statisk metod med bara en `Context` eller `Activity` som svarar med text.
        fn text(&self, method: &str, argument: &str) -> String {
            self.call(|env, class, activity| {
                let signature = format!("({argument})Ljava/lang/String;");
                let value = env
                    .call_static_method(class, method, signature, &[activity.into()])?
                    .l()?;
                if value.is_null() {
                    return Ok(String::new());
                }
                Ok(env.get_string(&JString::from(value))?.into())
            })
            .unwrap_or_default()
        }
    }

    const CONTEXT: &str = "Landroid/content/Context;";
    const ACTIVITY_TYPE: &str = "Landroid/app/Activity;";

    impl Platform for Java {
        fn available(&mut self) -> bool {
            if self.found.is_none() {
                self.found = Some(self.call(|_, _, _| Ok(())).is_some());
            }
            self.found == Some(true)
        }
        fn configure(&mut self, config: &PushClientConfig) {
            self.call(|env, class, activity| {
                let project = env.new_string(&config.project_id)?;
                let app = env.new_string(&config.app_id)?;
                let key = env.new_string(&config.api_key)?;
                let sender = env.new_string(&config.sender_id)?;
                let s = "Ljava/lang/String;";
                env.call_static_method(
                    class,
                    "configure",
                    format!("({CONTEXT}{s}{s}{s}{s})V"),
                    &[
                        activity.into(),
                        (&project).into(),
                        (&app).into(),
                        (&key).into(),
                        (&sender).into(),
                    ],
                )?;
                Ok(())
            });
        }
        fn token(&mut self) -> String {
            self.text("token", CONTEXT)
        }
        fn error(&mut self) -> String {
            self.text("error", CONTEXT)
        }
        fn disable(&mut self) {
            self.call(|env, class, activity| {
                env.call_static_method(
                    class,
                    "disable",
                    format!("({CONTEXT})V"),
                    &[activity.into()],
                )?;
                Ok(())
            });
        }
        fn allowed(&mut self) -> bool {
            self.call(|env, class, activity| {
                Ok(env
                    .call_static_method(
                        class,
                        "allowed",
                        format!("({CONTEXT})Z"),
                        &[activity.into()],
                    )?
                    .z()?)
            })
            .unwrap_or(false)
        }
        fn ask_permission(&mut self) {
            self.call(|env, class, activity| {
                env.call_static_method(
                    class,
                    "askPermission",
                    format!("({ACTIVITY_TYPE})V"),
                    &[activity.into()],
                )?;
                Ok(())
            });
        }
        fn take_opened(&mut self) -> String {
            self.text("takeOpened", ACTIVITY_TYPE)
        }
        fn clear(&mut self, session: Uuid) {
            self.call(|env, class, activity| {
                let id = env.new_string(session.to_string())?;
                env.call_static_method(
                    class,
                    "clear",
                    format!("({CONTEXT}Ljava/lang/String;)V"),
                    &[activity.into(), JValue::from(&id)],
                )?;
                Ok(())
            });
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{Settings, network::Link};
    use sc_core::pairing::Pairing;
    use std::{cell::RefCell, rc::Rc};

    #[derive(Default)]
    struct Java {
        token: String,
        opened: String,
        allowed: bool,
        calls: Vec<String>,
    }
    struct Fake(Rc<RefCell<Java>>);
    impl Platform for Fake {
        fn available(&mut self) -> bool {
            true
        }
        fn configure(&mut self, config: &PushClientConfig) {
            let call = format!("configure {}", config.project_id);
            self.0.borrow_mut().calls.push(call);
        }
        fn token(&mut self) -> String {
            self.0.borrow().token.clone()
        }
        fn disable(&mut self) {
            self.0.borrow_mut().calls.push("disable".into());
        }
        fn allowed(&mut self) -> bool {
            self.0.borrow().allowed
        }
        fn ask_permission(&mut self) {
            self.0.borrow_mut().calls.push("ask".into());
        }
        fn take_opened(&mut self) -> String {
            std::mem::take(&mut self.0.borrow_mut().opened)
        }
        fn clear(&mut self, session: Uuid) {
            self.0.borrow_mut().calls.push(format!("clear {session}"));
        }
    }

    fn config() -> Option<PushClientConfig> {
        Some(PushClientConfig {
            project_id: "demo".into(),
            app_id: "a".into(),
            api_key: "k".into(),
            sender_id: "1".into(),
        })
    }

    #[test]
    fn registers_reregisters_and_opens_a_tapped_chat() {
        slint::platform::set_platform(Box::new(crate::screenshot::Headless)).unwrap();
        let w = Phone::new().unwrap();
        let tmp = tempfile::tempdir().unwrap();
        let path = tmp.path().join("settings.json");
        let runtime = tokio::runtime::Runtime::new().unwrap();
        let mut a = App::new(Settings::default(), path.clone(), runtime);
        let java = Rc::new(RefCell::new(Java {
            allowed: true,
            ..Default::default()
        }));
        a.push.platform = Box::new(Fake(java.clone()));
        let (link, mut rx) = Link::test(&a.runtime);
        a.link = Some(link);
        a.settings.pairing = Some(Pairing {
            v: 1,
            name: "test".into(),
            host: "127.0.0.1".into(),
            ssh_port: 22,
            user: "test".into(),
            daemon_port: 1,
            sync_port: 2,
            token: "test".into(),
            key: String::new(),
            host_key: String::new(),
        });
        w.set_online(true);
        let mut sent = move || {
            let mut all = vec![];
            while let Ok(m) = rx.try_recv() {
                all.push(m);
            }
            all
        };
        let register = |token: &str, run, replaces: Option<&str>| ClientMsg::PushRegister {
            token: token.into(),
            approval: true,
            plan: true,
            run,
            replaces: replaces.map(Into::into),
        };

        // Av: ingenting frågas.
        a.push_online(&w);
        assert!(sent().is_empty());
        a.push_toggle(&w, true).unwrap();
        assert_eq!(sent(), [ClientMsg::PushConfig]);
        assert_eq!(java.borrow().calls, ["ask"]);
        a.push_config(&w, config());
        a.push_poll(&w).unwrap();
        assert!(sent().is_empty(), "no token yet");
        java.borrow_mut().token = "one".into();
        a.push.next_token = Instant::now();
        a.push_poll(&w).unwrap();
        a.push.next_token = Instant::now();
        a.push_poll(&w).unwrap();
        assert_eq!(sent(), [register("one", true, None)]);
        java.borrow_mut().token = "two".into();
        a.push.next_token = Instant::now();
        a.push_poll(&w).unwrap();
        assert_eq!(sent(), [register("two", true, Some("one"))]);
        a.push_kind(&w, 2, false).unwrap();
        assert_eq!(sent(), [register("two", false, None)]);
        let saved: Settings = serde_json::from_slice(&std::fs::read(&path).unwrap()).unwrap();
        assert_eq!(saved.push.token.as_deref(), Some("two"));
        assert!(saved.push.enabled && !saved.push.run);

        java.borrow_mut().allowed = false;
        a.push_resumed();
        a.push_poll(&w).unwrap();
        assert_eq!(w.get_push_status(), BLOCKED);
        java.borrow_mut().allowed = true;
        a.push_resumed();
        a.push_poll(&w).unwrap();
        assert_eq!(w.get_push_status(), "");
        a.push_config(&w, None);
        assert_eq!(w.get_push_status(), NOT_SET_UP);

        // Ett tryck före anslutningen väntar på listan.
        let chat = crate::session("/repo", 0, "", false);
        let id = chat.session_id;
        java.borrow_mut().calls.clear();
        java.borrow_mut().opened = "not a uuid".into();
        a.push_resumed();
        a.push_poll(&w).unwrap();
        assert!(a.push.opened.is_none());
        java.borrow_mut().opened = id.to_string();
        w.set_online(false);
        a.push_reset();
        a.push_resumed();
        a.push_poll(&w).unwrap();
        assert_eq!(a.push.opened, Some(id));
        w.set_online(true);
        a.daemon = vec![chat];
        a.render(&w);
        a.push_listed(&w);
        assert_eq!(w.get_chat_id(), id.to_string().as_str());
        assert!(java.borrow().calls.contains(&format!("clear {id}")));
        // En chat som inte finns glöms när alla listor har kommit.
        a.push.opened = Some(Uuid::new_v4());
        a.push_computers(&w, &[]);
        a.push_listed(&w);
        assert!(a.push.opened.is_none());
        assert_eq!(w.get_chat_id(), id.to_string().as_str());

        // Ett tryck på en datorchatt väntar på både VM- och datorlistorna.
        let pc_id = Uuid::new_v4();
        let pc_chat = crate::session("C:\\repo", 0, "", false);
        let pc_chat_id = pc_chat.session_id;
        let host = sc_core::protocol::ComputerInfo {
            computer_id: pc_id,
            name: "WorkPC".into(),
            capabilities: Default::default(),
            online: true,
            last_seen: 0,
        };
        a.push.opened = Some(pc_chat_id);
        a.push.listed = false;
        a.push.computers_listed = false;
        a.push.pending_computers.clear();
        a.push_listed(&w);
        assert_eq!(a.push.opened, Some(pc_chat_id));
        a.computers.hosts = vec![host.clone()];
        a.push_computers(&w, &[host]);
        assert_eq!(a.push.opened, Some(pc_chat_id));
        a.computers.sessions.insert(pc_id, vec![pc_chat]);
        a.render(&w);
        a.push_computer_sessions(&w, pc_id);
        assert!(a.push.opened.is_none());
        assert_eq!(w.get_chat_id(), pc_chat_id.to_string().as_str());
        assert_eq!(a.computers.current, Some(pc_id));
        assert!(java.borrow().calls.contains(&format!("clear {pc_chat_id}")));
        sent();

        a.push_toggle(&w, false).unwrap();
        assert_eq!(
            sent(),
            [ClientMsg::PushUnregister {
                token: "two".into()
            }]
        );
        assert!(java.borrow().calls.contains(&"disable".to_string()));
        assert!(a.settings.push.token.is_none());

        // Ett nytt VM: det gamla avregistreras.
        a.settings.push.token = Some("two".into());
        a.push_leave();
        assert!(a.link.is_none());
        assert_eq!(
            sent(),
            [ClientMsg::PushUnregister {
                token: "two".into()
            }]
        );
    }
}
