//! Push mot en låtsad Google på 127.0.0.1. Nyckeln skapas när testet körs.

use super::*;
use crate::push::{Device, Kind};
use base64::Engine as _;
use base64::engine::general_purpose::URL_SAFE_NO_PAD;
use sc_core::protocol::PushClientConfig;
use serde_json::{Value, json};
use std::io::{Read, Write};
use std::os::unix::fs::PermissionsExt;
use std::sync::LazyLock;
use std::time::{Duration, Instant};

static KEY: LazyLock<String> = LazyLock::new(|| {
    let out = std::process::Command::new("openssl")
        .args(["genpkey", "-algorithm", "RSA"])
        .args(["-pkeyopt", "rsa_keygen_bits:2048"])
        .output()
        .expect("openssl is needed for this test");
    assert!(out.status.success());
    String::from_utf8(out.stdout).unwrap()
});

#[derive(Clone)]
struct Google {
    url: String,
    /// (sökväg, huvud, kropp)
    seen: Arc<Mutex<Vec<(String, String, String)>>>,
    /// Svaret på en sändning.
    reply: Arc<Mutex<(u16, String)>>,
}

impl Google {
    fn start() -> Google {
        let listener = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
        let google = Google {
            url: format!("http://{}", listener.local_addr().unwrap()),
            seen: Default::default(),
            reply: Arc::new(Mutex::new((200, "{}".into()))),
        };
        let shared = google.clone();
        std::thread::spawn(move || {
            for stream in listener.incoming() {
                let mut stream = stream.unwrap();
                let mut data = Vec::new();
                let mut buf = [0; 4096];
                let (head, body) = loop {
                    let n = stream.read(&mut buf).unwrap();
                    data.extend_from_slice(&buf[..n]);
                    let text = String::from_utf8_lossy(&data).into_owned();
                    if let Some((head, body)) = text.split_once("\r\n\r\n") {
                        let length: usize = head
                            .to_lowercase()
                            .lines()
                            .find_map(|l| l.strip_prefix("content-length:")?.trim().parse().ok())
                            .unwrap_or(0);
                        if body.len() >= length || n == 0 {
                            break (head.to_string(), body.to_string());
                        }
                    }
                    assert!(n > 0, "request cut off");
                };
                let path = head.split(' ').nth(1).unwrap().to_string();
                let (status, reply) = if path == "/token" {
                    (
                        200,
                        r#"{"access_token":"access-1","expires_in":3600}"#.into(),
                    )
                } else {
                    shared.reply.lock().unwrap().clone()
                };
                shared.seen.lock().unwrap().push((path, head, body));
                let _ = write!(
                    stream,
                    "HTTP/1.1 {status} X\r\ncontent-length: {}\r\nconnection: close\r\n\r\n{reply}",
                    reply.len()
                );
            }
        });
        google
    }

    fn count(&self, path: &str) -> usize {
        let seen = self.seen.lock().unwrap();
        seen.iter().filter(|r| r.0.contains(path)).count()
    }

    /// Väntar på `n` sändningar och returnerar deras `message`.
    fn sent(&self, n: usize) -> Vec<Value> {
        wait_for(|| self.count("messages:send") >= n);
        let seen = self.seen.lock().unwrap();
        seen.iter()
            .filter(|r| r.0.contains("messages:send"))
            .map(|r| serde_json::from_str::<Value>(&r.2).unwrap()["message"].clone())
            .collect()
    }

    fn kinds(&self, n: usize) -> Vec<String> {
        self.sent(n)
            .iter()
            .map(|m| m["data"]["kind"].as_str().unwrap().to_string())
            .collect()
    }
}

fn wait_for(mut ready: impl FnMut() -> bool) {
    let until = Instant::now() + Duration::from_secs(20);
    while !ready() {
        assert!(Instant::now() < until, "timed out");
        std::thread::sleep(Duration::from_millis(10));
    }
}

fn write_config(data: &Path, mode: u32) {
    let dir = data.join("firebase");
    std::fs::create_dir_all(&dir).unwrap();
    let services = json!({
        "project_info": {"project_number": "123", "project_id": "demo-project"},
        "client": [{
            "client_info": {"mobilesdk_app_id": "1:123:android:abc",
                "android_client_info": {"package_name": "io.github.isak3233.simplecoding"}},
            "api_key": [{"current_key": "public-key"}],
        }],
    });
    std::fs::write(dir.join("google-services.json"), services.to_string()).unwrap();
    let account = json!({
        "client_email": "push@demo-project.iam.gserviceaccount.com",
        "private_key_id": "kid-1",
        "private_key": KEY.as_str(),
        "token_uri": "https://attacker.example/token",
    });
    let path = dir.join("service-account.json");
    std::fs::write(&path, account.to_string()).unwrap();
    std::fs::set_permissions(&path, std::fs::Permissions::from_mode(mode)).unwrap();
}

struct Setup {
    daemon: Arc<Daemon>,
    data: PathBuf,
    google: Google,
}

fn setup() -> Setup {
    fake_agents();
    let data = tmp("push");
    write_config(&data, 0o600);
    let daemon = Daemon::new(&data, None).unwrap();
    let google = Google::start();
    daemon.push.set_base(&google.url);
    Setup {
        daemon,
        data,
        google,
    }
}

fn device(token: &str) -> Device {
    Device {
        token: token.into(),
        approval: true,
        plan: true,
        run: true,
    }
}

impl Setup {
    fn register(&self, device: &Device) {
        let log = self.daemon.log.lock().unwrap();
        log.register_device(device, None).unwrap();
    }
    fn tokens(&self) -> Vec<String> {
        let devices = self.daemon.log.lock().unwrap().devices().unwrap();
        devices.into_iter().map(|d| d.token).collect()
    }
    /// Startar och väntar tills turen är slut.
    fn run(&self, run: RunSpec) -> RunStatus {
        let id = run.session_id;
        let mut rx = self.daemon.tx.subscribe();
        self.daemon.start(run).unwrap();
        self.done(&mut rx, id)
    }
    /// Svarar ja på varje fråga.
    fn done(&self, rx: &mut broadcast::Receiver<ServerMsg>, id: Uuid) -> RunStatus {
        let until = Instant::now() + Duration::from_secs(20);
        loop {
            assert!(Instant::now() < until, "timed out");
            match rx.try_recv() {
                Ok(ServerMsg::Event {
                    session_id,
                    event: AgentEvent::ApprovalRequested { request },
                    ..
                }) if session_id == id => {
                    let answer = sc_core::ApprovalAnswer::new(request.id, true, false);
                    let runs = self.daemon.runs.lock().unwrap();
                    runs[&id].handle.answer(answer, "Test");
                }
                Ok(ServerMsg::Done {
                    session_id, status, ..
                }) if session_id == id => return status,
                Ok(_) => {}
                Err(_) => std::thread::sleep(Duration::from_millis(5)),
            }
        }
    }
}

#[test]
fn chats_push_questions_and_results_without_their_text() {
    let s = setup();
    s.register(&device("phone-1"));
    assert_eq!(s.run(spec("APPROVAL ALLOW")), RunStatus::Done);
    assert_eq!(s.google.kinds(2), ["approval", "done"]);

    let messages = s.google.sent(2);
    assert_eq!(messages[0]["token"], "phone-1");
    assert_eq!(
        messages[0]["android"],
        json!({"priority":"HIGH","ttl":"3600s"})
    );
    assert_eq!(messages[1]["android"]["ttl"], "86400s");
    let data = messages[0]["data"].as_object().unwrap();
    assert_eq!(
        data.keys().collect::<Vec<_>>(),
        ["kind", "session_id", "title"]
    );
    assert_eq!(data["title"], "APPROVAL ALLOW");
    for message in &messages {
        let text = message.to_string();
        assert!(!text.contains("gh --version") && !text.contains("hej från VM"));
    }
    // En åtkomsttoken räcker för båda.
    assert_eq!(s.google.count("/token"), 1);
    assert_eq!(s.google.count("/v1/projects/demo-project/messages:send"), 2);
    {
        let seen = s.google.seen.lock().unwrap();
        assert!(seen[1].1.contains("Bearer access-1"));
    }

    // Sido- och sammanfattningsturer och avbrutna turer ger ingen notis.
    let mut side = spec("side");
    side.edits_only = true;
    s.run(side);
    let mut hidden = spec("summary");
    hidden.hidden = true;
    s.run(hidden);
    let stopped = spec("SOV");
    let id = stopped.session_id;
    let mut rx = s.daemon.tx.subscribe();
    s.daemon.start(stopped).unwrap();
    s.daemon.cancel(id);
    assert_eq!(s.done(&mut rx, id), RunStatus::Cancelled);
    // Kön skickas i ordning, så nästa notis visar att inget kom emellan.
    s.run(spec("QUOTA"));
    assert_eq!(s.google.kinds(3)[2..], ["failed"]);
}

#[test]
fn a_plan_pushes_once_and_switches_choose_the_phones() {
    let s = setup();
    s.register(&Device {
        approval: false,
        run: false,
        ..device("plans")
    });
    s.register(&Device {
        plan: false,
        ..device("rest")
    });
    let mut plan = spec("EXITPLAN");
    plan.mode = sc_core::RunMode::Plan;
    assert_eq!(s.run(plan), RunStatus::Done);
    let messages = s.google.sent(2);
    let got: Vec<_> = messages
        .iter()
        .map(|m| {
            (
                m["token"].as_str().unwrap(),
                m["data"]["kind"].as_str().unwrap(),
            )
        })
        .collect();
    assert_eq!(got, [("plans", "plan"), ("rest", "done")]);

    // Samma fråga två gånger ger en notis. Antigravitys färdiga plan är en klar tur.
    let id = s
        .daemon
        .log
        .lock()
        .unwrap()
        .0
        .query_row("SELECT session_id FROM sessions", [], |r| {
            r.get::<_, String>(0)
        });
    let id = Uuid::parse_str(&id.unwrap()).unwrap();
    s.daemon.notify(id, Kind::Plan, Some("same"));
    s.daemon.notify(id, Kind::Plan, Some("same"));
    s.daemon.notify_finished(id, RunStatus::Done, true, false);
    s.daemon.notify_finished(id, RunStatus::Error, false, false);
    assert_eq!(s.google.kinds(5)[2..], ["plan", "plan", "failed"]);
    // En omstart upprepar inget.
    let again = Daemon::new(&s.data, None).unwrap();
    again.push.set_base(&s.google.url);
    again.resume();
    std::thread::sleep(Duration::from_millis(200));
    assert_eq!(s.google.count("messages:send"), 5);
}

#[test]
fn a_queued_message_that_starts_at_once_holds_the_notification() {
    let s = setup();
    s.register(&device("phone"));
    let dir = tmp("push-queue");
    let mut run = spec("DIES");
    run.workdir = dir.display().to_string();
    let id = run.session_id;
    s.daemon.start(run).unwrap();
    s.daemon
        .change(ClientMsg::QueueAdd {
            session_id: id,
            text: "after".into(),
            source: sc_core::queue::Source::User,
            id: None,
            attachments: Vec::new(),
        })
        .unwrap();
    std::fs::write(dir.join("go"), "").unwrap();
    wait_for(|| s.daemon.running().is_empty());
    assert_eq!(s.google.kinds(1), ["done"]);
    std::thread::sleep(Duration::from_millis(200));
    assert_eq!(s.google.count("messages:send"), 1);
}

#[test]
fn failures_at_google_leave_the_run_alone_and_gone_phones_are_forgotten() {
    let s = setup();
    s.register(&device("phone"));
    *s.google.reply.lock().unwrap() = (500, "{}".into());
    assert_eq!(s.run(spec("one")), RunStatus::Done);
    // Två omförsök, sedan ger den upp.
    s.google.sent(3);
    std::thread::sleep(Duration::from_millis(100));
    assert_eq!(s.google.count("messages:send"), 3);
    assert_eq!(s.tokens(), ["phone"]);

    let gone = r#"{"error":{"details":[{"errorCode":"UNREGISTERED"}]}}"#;
    *s.google.reply.lock().unwrap() = (404, gone.into());
    s.run(spec("two"));
    wait_for(|| s.tokens().is_empty());
}

#[test]
fn the_config_and_test_replies_never_hold_the_key() {
    let s = setup();
    let addr = {
        let listener = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
        let addr = listener.local_addr().unwrap().to_string();
        listener.set_nonblocking(true).unwrap();
        let served = s.daemon.clone();
        std::thread::spawn(move || {
            let rt = tokio::runtime::Runtime::new().unwrap();
            rt.block_on(async move {
                let listener = tokio::net::TcpListener::from_std(listener).unwrap();
                axum::serve(listener, router(served, "hemlig"))
                    .await
                    .unwrap();
            });
        });
        addr
    };
    let mut ws = connect(&addr, "hemlig").unwrap();
    let secret = KEY.lines().nth(2).unwrap();
    let mut ask = |msg: &ClientMsg| {
        send(&mut ws, msg);
        let reply = recv(&mut ws);
        let text = serde_json::to_string(&reply).unwrap();
        assert!(!text.contains(secret) && !text.contains("PRIVATE KEY"));
        reply
    };
    let public = PushClientConfig {
        project_id: "demo-project".into(),
        app_id: "1:123:android:abc".into(),
        api_key: "public-key".into(),
        sender_id: "123".into(),
    };
    assert_eq!(
        ask(&ClientMsg::PushConfig),
        ServerMsg::PushConfig {
            config: Some(public),
            reason: None
        }
    );
    send(
        &mut connect(&addr, "hemlig").unwrap(),
        &ClientMsg::PushRegister {
            token: "old".into(),
            approval: true,
            plan: true,
            run: true,
            replaces: None,
        },
    );
    wait_for(|| s.tokens() == ["old"]);
    let test = ClientMsg::PushTest {
        token: "old".into(),
    };
    assert_eq!(ask(&test), ServerMsg::PushTested { error: None });
    *s.google.reply.lock().unwrap() = (403, KEY.clone());
    let ServerMsg::PushTested { error: Some(error) } = ask(&test) else {
        panic!()
    };
    assert!(error.contains("403"), "{error}");

    for (mode, broken) in [(0o640, false), (0o604, false), (0o600, true)] {
        write_config(&s.data, mode);
        if broken {
            let path = s.data.join("firebase/service-account.json");
            std::fs::write(path, KEY.as_str()).unwrap();
        }
        let ServerMsg::PushConfig {
            config: None,
            reason: Some(reason),
        } = ask(&ClientMsg::PushConfig)
        else {
            panic!("{mode:o}")
        };
        assert_eq!(reason.contains("chmod 600"), !broken, "{reason}");
    }
    std::fs::remove_dir_all(s.data.join("firebase")).unwrap();
    assert!(matches!(
        ask(&ClientMsg::PushConfig),
        ServerMsg::PushConfig { config: None, .. }
    ));
}

#[test]
fn the_token_request_is_a_signed_jwt_for_google() {
    let s = setup();
    let reply = s.daemon.push.test("phone");
    assert_eq!(reply, ServerMsg::PushTested { error: None });
    let body = s.google.seen.lock().unwrap()[0].2.clone();
    let jwt = body.split_once("&assertion=").unwrap().1;
    assert!(body.starts_with("grant_type=urn%3Aietf%3Aparams%3Aoauth%3Agrant-type%3Ajwt-bearer"));
    let parts: Vec<_> = jwt.split('.').collect();
    let decode = |i: usize| URL_SAFE_NO_PAD.decode(parts[i]).unwrap();
    let header: Value = serde_json::from_slice(&decode(0)).unwrap();
    let claims: Value = serde_json::from_slice(&decode(1)).unwrap();
    assert_eq!(header, json!({"alg":"RS256","typ":"JWT","kid":"kid-1"}));
    assert_eq!(claims["iss"], "push@demo-project.iam.gserviceaccount.com");
    assert_eq!(claims["aud"], "https://oauth2.googleapis.com/token");
    assert_eq!(
        claims["scope"],
        "https://www.googleapis.com/auth/firebase.messaging"
    );
    let iat = claims["iat"].as_i64().unwrap();
    assert_eq!(claims["exp"].as_i64().unwrap(), iat + 3600);
    assert!((sc_core::now() - iat).abs() < 60);

    let der: String = KEY.lines().filter(|l| !l.starts_with("-----")).collect();
    let der = base64::engine::general_purpose::STANDARD
        .decode(der)
        .unwrap();
    let pair = ring::signature::RsaKeyPair::from_pkcs8(&der).unwrap();
    ring::signature::UnparsedPublicKey::new(
        &ring::signature::RSA_PKCS1_2048_8192_SHA256,
        pair.public().as_ref(),
    )
    .verify(format!("{}.{}", parts[0], parts[1]).as_bytes(), &decode(2))
    .unwrap();
}

#[test]
fn phones_are_capped_and_a_new_token_replaces_the_old() {
    let s = setup();
    for i in 0..25 {
        s.register(&device(&format!("t{i}")));
    }
    assert_eq!(s.tokens().len(), 20);
    assert!(!s.tokens().contains(&"t4".to_string()));
    let log = s.daemon.log.lock().unwrap();
    log.register_device(&device("new"), Some("t24")).unwrap();
    log.register_device(&device("new"), None).unwrap();
    assert!(log.register_device(&device("a b"), None).is_err());
    drop(log);
    let tokens = s.tokens();
    assert_eq!(tokens.len(), 20);
    assert!(tokens.contains(&"new".to_string()) && !tokens.contains(&"t24".to_string()));
}

#[test]
fn an_active_computer_holds_the_notification_until_it_has_been_idle() {
    let s = setup();
    s.register(&device("phone"));
    s.daemon.push.set_hold(Duration::from_secs(3));
    let started = Instant::now();
    s.daemon.push.active(0);
    s.run(spec("APPROVAL ALLOW"));
    // Frågan besvarades, så bara den klara turen är kvar.
    assert_eq!(s.google.kinds(1), ["done"]);
    assert!(started.elapsed() >= Duration::from_secs(3));
    std::thread::sleep(Duration::from_millis(200));
    assert_eq!(s.google.count("messages:send"), 1);
}

#[test]
fn a_chat_that_runs_again_is_not_reported_as_finished() {
    let s = setup();
    s.register(&device("phone"));
    s.daemon.push.set_hold(Duration::from_secs(3));
    s.daemon.push.active(0);
    let first = spec("one");
    let id = first.session_id;
    s.run(first);
    let mut again = spec("SOV");
    again.session_id = id;
    s.daemon.start(again).unwrap();
    // En annan chats tur visar när väntan är slut.
    s.run(spec("QUOTA"));
    assert_eq!(s.google.kinds(1), ["failed"]);
    std::thread::sleep(Duration::from_millis(200));
    assert_eq!(s.google.count("messages:send"), 1);
    s.daemon.cancel(id);
}

#[test]
fn no_done_push_while_helpers_run_but_errors_and_later_report_notify() {
    let s = setup();
    s.register(&device("phone"));
    let _ = s
        .daemon
        .usage
        .probe
        .set(Arc::new(|provider| sc_adapters::usage::Reading {
            provider,
            at: sc_core::now(),
            result: Err("probe unavailable".into()),
        }));
    let run = spec("hej");
    let id = run.session_id;
    let store = sc_store::Store::open(&s.data.join("simplecoding.db")).unwrap();
    let project = sc_core::Project::new(&run.workdir, sc_core::Target::Local);
    store.upsert_project(&project).unwrap();
    let mut session = sc_core::Session::new(&project, sc_core::Provider::Claude);
    session.id = id;
    store.upsert_session(&session).unwrap();
    let mut task = sc_core::Task {
        id: Uuid::new_v4(),
        session_id: id,
        provider: sc_core::Provider::Codex,
        model: None,
        prompt: "helper work".into(),
        workdir: run.workdir.clone(),
        worktree: None,
        status: RunStatus::Running,
        result: String::new(),
        log: String::new(),
        created_at: 1,
        updated_at: 1,
    };
    store.upsert_task(&task).unwrap();
    store
        .add_task_request(&sc_store::TaskRequest {
            task_id: task.id,
            spec: run.clone(),
            trusted: false,
            timeout: Duration::from_secs(60),
        })
        .unwrap();

    // Ledarens tur slutar Done medan hjälpagenten kör: ingen "done"-notis.
    assert_eq!(s.run(run.clone()), RunStatus::Done);
    std::thread::sleep(Duration::from_millis(200));
    assert_eq!(s.google.count("messages:send"), 0);

    // Fel (t.ex. kvot) notisar fortfarande även om hjälpagenten kör.
    let mut err_run = spec("QUOTA");
    err_run.session_id = id;
    assert_eq!(s.run(err_run), RunStatus::Error);
    assert_eq!(s.google.kinds(1), ["failed"]);

    // När hjälpagenten är klar och kvotstoppet borta notisar rapportturen som vanligt.
    store.clear_quota_state(id).unwrap();
    store.remove_task_request(task.id).unwrap();
    task.status = RunStatus::Done;
    task.result = "all good".into();
    store.upsert_task(&task).unwrap();
    s.daemon.poll_task_reports();
    wait_for(|| s.daemon.running().is_empty());
    assert_eq!(s.google.kinds(2), ["failed", "done"]);
}
