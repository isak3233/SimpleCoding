//! Push-notiser till telefonen via Firebase Cloud Messaging (HTTP v1), för när appen inte
//! körs. Inställningen ligger bara här på VM:en, i `firebase/` under daemonens datamapp:
//! `google-services.json` och `service-account.json`. Se `docs/PUSH.md`.
//!
//! Tjänstekontots nyckel får aldrig loggas, skickas till en klient eller hamna i ett fel.
//! Därför byggs alla fel här av egna texter och statuskoder, aldrig av filernas innehåll.

use super::*;
use base64::Engine as _;
use base64::engine::general_purpose::{STANDARD, URL_SAFE_NO_PAD};
use ring::signature::RsaKeyPair;
use sc_core::protocol::PushClientConfig;
use serde_json::{Value, json};
use std::collections::VecDeque;
use std::sync::OnceLock;
use std::sync::mpsc::{SyncSender, sync_channel};
use std::time::{Duration, Instant};

const PACKAGE: &str = "io.github.isak3233.simplecoding";
/// Filens `token_uri` används aldrig: nyckeln får inte kunna skickas någon annanstans.
const TOKEN_URL: &str = "https://oauth2.googleapis.com/token";
const SEND_URL: &str = "https://fcm.googleapis.com";
const SCOPE: &str = "https://www.googleapis.com/auth/firebase.messaging";
const MAX_DEVICES: usize = 20;
const TITLE_LIMIT: usize = 100;

pub(super) const TABLE: &str = "CREATE TABLE IF NOT EXISTS push_devices(
    token TEXT PRIMARY KEY, approval INTEGER NOT NULL, plan INTEGER NOT NULL,
    run INTEGER NOT NULL, updated_at INTEGER NOT NULL)";

#[derive(Debug, Clone, Copy, PartialEq)]
pub(super) enum Kind {
    Approval,
    Plan,
    Done,
    Failed,
}

impl Kind {
    fn id(self) -> &'static str {
        match self {
            Kind::Approval => "approval",
            Kind::Plan => "plan",
            Kind::Done => "done",
            Kind::Failed => "failed",
        }
    }
    /// En fråga om lov är inte värd något efter en timme.
    fn ttl(self) -> &'static str {
        match self {
            Kind::Approval => "3600s",
            _ => "86400s",
        }
    }
}

#[derive(Debug, Clone, PartialEq)]
pub(super) struct Device {
    pub token: String,
    pub approval: bool,
    pub plan: bool,
    pub run: bool,
}

impl Device {
    fn wants(&self, kind: Kind) -> bool {
        match kind {
            Kind::Approval => self.approval,
            Kind::Plan => self.plan,
            Kind::Done | Kind::Failed => self.run,
        }
    }
}

fn valid_token(token: &str) -> bool {
    !token.is_empty() && token.len() <= 4096 && token.bytes().all(|b| b.is_ascii_graphic())
}

impl EventLog {
    pub(super) fn register_device(
        &self,
        device: &Device,
        replaces: Option<&str>,
    ) -> anyhow::Result<()> {
        anyhow::ensure!(valid_token(&device.token), "Invalid device token");
        let tx = self.0.unchecked_transaction()?;
        if let Some(old) = replaces {
            tx.execute("DELETE FROM push_devices WHERE token=?", [old])?;
        }
        tx.execute(
            "INSERT OR REPLACE INTO push_devices(token,approval,plan,run,updated_at)
             VALUES (?1,?2,?3,?4,unixepoch())",
            params![device.token, device.approval, device.plan, device.run],
        )?;
        tx.execute(
            "DELETE FROM push_devices WHERE rowid NOT IN
             (SELECT rowid FROM push_devices ORDER BY updated_at DESC, rowid DESC LIMIT ?)",
            [MAX_DEVICES as i64],
        )?;
        Ok(tx.commit()?)
    }

    pub(super) fn remove_device(&self, token: &str) -> rusqlite::Result<usize> {
        self.0
            .execute("DELETE FROM push_devices WHERE token=?", [token])
    }

    pub(super) fn devices(&self) -> rusqlite::Result<Vec<Device>> {
        let mut q = self
            .0
            .prepare("SELECT token,approval,plan,run FROM push_devices ORDER BY rowid")?;
        let rows = q.query_map([], |r| {
            Ok(Device {
                token: r.get(0)?,
                approval: r.get(1)?,
                plan: r.get(2)?,
                run: r.get(3)?,
            })
        })?;
        rows.collect()
    }

    /// Chattens titel. `None` för en borttagen eller okänd chat.
    fn title(&self, session: Uuid) -> Option<String> {
        self.0
            .query_row(
                "SELECT title FROM sessions WHERE session_id=? AND deleted_at IS NULL",
                [session.to_string()],
                |r| r.get::<_, String>(0),
            )
            .ok()
    }
}

/// Det som lästs ur de två filerna.
struct Firebase {
    client: PushClientConfig,
    email: String,
    key_id: String,
    key: RsaKeyPair,
}

fn read_json(path: &Path, missing: &'static str, invalid: &'static str) -> Result<Value, String> {
    let text = std::fs::read_to_string(path).map_err(|e| match e.kind() {
        std::io::ErrorKind::NotFound => missing.to_string(),
        _ => invalid.to_string(),
    })?;
    serde_json::from_str(&text).map_err(|_| invalid.to_string())
}

fn client_config(dir: &Path) -> Result<PushClientConfig, String> {
    const INVALID: &str = "google-services.json is not valid";
    let file = read_json(
        &dir.join("google-services.json"),
        "google-services.json is missing",
        INVALID,
    )?;
    let app = file["client"]
        .as_array()
        .and_then(|apps| {
            apps.iter().find(|a| {
                a["client_info"]["android_client_info"]["package_name"].as_str() == Some(PACKAGE)
            })
        })
        .ok_or_else(|| format!("google-services.json has no app named {PACKAGE}"))?;
    let text = |v: &Value| {
        v.as_str()
            .filter(|s| !s.is_empty())
            .map(str::to_string)
            .ok_or_else(|| INVALID.to_string())
    };
    let config = PushClientConfig {
        project_id: text(&file["project_info"]["project_id"])?,
        sender_id: text(&file["project_info"]["project_number"])?,
        app_id: text(&app["client_info"]["mobilesdk_app_id"])?,
        api_key: text(&app["api_key"][0]["current_key"])?,
    };
    // Hamnar i adressen till Google.
    let plain = |c: char| c.is_ascii_alphanumeric() || "-_.:".contains(c);
    if !config.project_id.chars().all(plain) {
        return Err(INVALID.into());
    }
    Ok(config)
}

fn private_key(pem: &str) -> Option<RsaKeyPair> {
    let body: String = pem
        .lines()
        .map(str::trim)
        .filter(|l| !l.starts_with("-----"))
        .collect();
    RsaKeyPair::from_pkcs8(&STANDARD.decode(body).ok()?).ok()
}

fn load(dir: &Path) -> Result<Firebase, String> {
    let client = client_config(dir)?;
    const INVALID: &str = "service-account.json is not a valid service account key";
    let path = dir.join("service-account.json");
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        if let Ok(meta) = std::fs::metadata(&path)
            && meta.permissions().mode() & 0o077 != 0
        {
            return Err(
                "service-account.json can be read by other users: run chmod 600 on it".into(),
            );
        }
    }
    let file = read_json(&path, "service-account.json is missing", INVALID)?;
    let (Some(email), Some(pem)) = (file["client_email"].as_str(), file["private_key"].as_str())
    else {
        return Err(INVALID.into());
    };
    Ok(Firebase {
        client,
        email: email.into(),
        key_id: file["private_key_id"].as_str().unwrap_or_default().into(),
        key: private_key(pem).ok_or(INVALID)?,
    })
}

/// Den signerade förfrågan om en åtkomsttoken (RS256).
fn assertion(firebase: &Firebase, now: i64) -> Result<String, String> {
    let header = json!({"alg": "RS256", "typ": "JWT", "kid": firebase.key_id});
    let claims = json!({
        "iss": firebase.email,
        "scope": SCOPE,
        "aud": TOKEN_URL,
        "iat": now,
        "exp": now + 3600,
    });
    let part = |v: &Value| URL_SAFE_NO_PAD.encode(v.to_string());
    let mut jwt = format!("{}.{}", part(&header), part(&claims));
    let mut signature = vec![0; firebase.key.public().modulus_len()];
    firebase
        .key
        .sign(
            &ring::signature::RSA_PKCS1_SHA256,
            &ring::rand::SystemRandom::new(),
            jwt.as_bytes(),
            &mut signature,
        )
        .map_err(|_| "Could not sign with the service account key")?;
    jwt.push('.');
    jwt.push_str(&URL_SAFE_NO_PAD.encode(signature));
    Ok(jwt)
}

fn agent() -> ureq::Agent {
    // Bygger utan C-kompilator för AWS; samma val som telefonen.
    #[allow(deprecated)]
    let _ = rustls::crypto::ring::default_provider().install_default();
    ureq::Agent::new_with_config(
        ureq::Agent::config_builder()
            .http_status_as_error(false)
            .https_only(!cfg!(test))
            .max_redirects(0)
            .timeout_global(Some(Duration::from_secs(10)))
            .build(),
    )
}

struct Access {
    /// Vilken nyckel den hämtades med.
    key: String,
    token: String,
    until: Instant,
}

#[derive(Debug, PartialEq)]
enum Outcome {
    Sent,
    /// Appen finns inte kvar på telefonen.
    Gone,
    Failed(String),
}

struct Job {
    kind: Kind,
    session: Uuid,
    title: String,
}

pub(super) struct Push {
    dir: PathBuf,
    /// Byts bara av testerna.
    urls: Mutex<(String, String)>,
    access: Mutex<Option<Access>>,
    queue: OnceLock<SyncSender<Job>>,
    /// Frågor som redan gett en notis.
    asked: Mutex<VecDeque<(Uuid, String)>>,
}

impl Push {
    pub(super) fn new(dir: PathBuf) -> Push {
        Push {
            dir,
            urls: Mutex::new((TOKEN_URL.into(), SEND_URL.into())),
            access: Default::default(),
            queue: Default::default(),
            asked: Default::default(),
        }
    }

    #[cfg(test)]
    pub(super) fn set_base(&self, base: &str) {
        *self.urls.lock().unwrap() = (format!("{base}/token"), base.into());
    }

    pub(super) fn client_config(&self) -> ServerMsg {
        match load(&self.dir) {
            Ok(firebase) => ServerMsg::PushConfig {
                config: Some(firebase.client),
                reason: None,
            },
            Err(reason) => {
                eprintln!("Push is not set up: {reason}");
                ServerMsg::PushConfig {
                    config: None,
                    reason: Some(reason),
                }
            }
        }
    }

    pub(super) fn test(&self, token: &str) -> ServerMsg {
        let result = load(&self.dir).and_then(|firebase| {
            if !valid_token(token) {
                return Err("Invalid device token".into());
            }
            let data = data(Kind::Done, Uuid::nil(), "Test notification");
            match self.send(&firebase, token, Kind::Done, &data) {
                Outcome::Sent => Ok(()),
                Outcome::Gone => Err("Google no longer knows this phone".into()),
                Outcome::Failed(e) => Err(e),
            }
        });
        ServerMsg::PushTested {
            error: result.err(),
        }
    }

    /// Högst två omförsök när Google är upptaget eller trasigt.
    fn post(
        &self,
        url: &str,
        content_type: &str,
        bearer: Option<&str>,
        body: &str,
    ) -> Result<(u16, String), String> {
        let agent = agent();
        let mut attempt = 0;
        loop {
            let mut request = agent.post(url).header("content-type", content_type);
            if let Some(token) = bearer {
                request = request.header("authorization", format!("Bearer {token}"));
            }
            let response = request.send(body).map_err(|_| "Could not reach Google")?;
            let status = response.status().as_u16();
            if (status == 429 || status >= 500) && attempt < 2 {
                attempt += 1;
                let wait = if cfg!(test) { 10 } else { 2000 };
                std::thread::sleep(Duration::from_millis(wait * attempt));
                continue;
            }
            let text = response.into_body().read_to_string().unwrap_or_default();
            return Ok((status, text));
        }
    }

    /// Sparas tills strax före den går ut.
    fn access_token(&self, firebase: &Firebase) -> Result<String, String> {
        let key = format!("{}/{}", firebase.email, firebase.key_id);
        let mut cached = self.access.lock().unwrap();
        if let Some(a) = cached.as_ref()
            && a.key == key
            && Instant::now() < a.until
        {
            return Ok(a.token.clone());
        }
        let url = self.urls.lock().unwrap().0.clone();
        let body = format!(
            "grant_type=urn%3Aietf%3Aparams%3Aoauth%3Agrant-type%3Ajwt-bearer&assertion={}",
            assertion(firebase, sc_core::now())?
        );
        let (status, text) = self.post(&url, "application/x-www-form-urlencoded", None, &body)?;
        if status != 200 {
            return Err(format!(
                "Google rejected the service account key ({status})"
            ));
        }
        let reply: Value = serde_json::from_str(&text).unwrap_or_default();
        let token = reply["access_token"]
            .as_str()
            .ok_or("Google sent no access token")?
            .to_string();
        let seconds = reply["expires_in"].as_u64().unwrap_or(3600).min(3600);
        *cached = Some(Access {
            key,
            token: token.clone(),
            until: Instant::now() + Duration::from_secs(seconds.saturating_sub(60)),
        });
        Ok(token)
    }

    fn send(&self, firebase: &Firebase, device: &str, kind: Kind, data: &Value) -> Outcome {
        let body = json!({"message": {
            "token": device,
            "data": data,
            "android": {"priority": "HIGH", "ttl": kind.ttl()},
        }})
        .to_string();
        let url = format!(
            "{}/v1/projects/{}/messages:send",
            self.urls.lock().unwrap().1,
            firebase.client.project_id
        );
        let result = self
            .access_token(firebase)
            .and_then(|access| self.post(&url, "application/json", Some(&access), &body));
        match result {
            Ok((200, _)) => Outcome::Sent,
            Ok((status, text)) if status == 404 || text.contains("UNREGISTERED") => Outcome::Gone,
            Ok((status, _)) => {
                if status == 401 {
                    *self.access.lock().unwrap() = None;
                }
                Outcome::Failed(format!("Google did not accept the notification ({status})"))
            }
            Err(e) => Outcome::Failed(e),
        }
    }

    /// Skickar till alla telefoner som vill ha den här sorten.
    fn deliver(&self, daemon: &std::sync::Weak<Daemon>, job: Job) {
        let Some(devices) = daemon
            .upgrade()
            .and_then(|d| d.log.lock().unwrap().devices().ok())
        else {
            return;
        };
        let devices: Vec<_> = devices.into_iter().filter(|d| d.wants(job.kind)).collect();
        if devices.is_empty() {
            return;
        }
        let firebase = match load(&self.dir) {
            Ok(f) => f,
            Err(e) => return eprintln!("Push: {e}"),
        };
        let data = data(job.kind, job.session, &job.title);
        for device in devices {
            match self.send(&firebase, &device.token, job.kind, &data) {
                Outcome::Sent => {}
                Outcome::Gone => {
                    if let Some(d) = daemon.upgrade() {
                        let _ = d.log.lock().unwrap().remove_device(&device.token);
                    }
                }
                Outcome::Failed(e) => eprintln!("Push: {e}"),
            }
        }
    }
}

/// Allt som går genom Google. Aldrig prompt, kod, kommandon eller meddelanden.
fn data(kind: Kind, session: Uuid, title: &str) -> Value {
    json!({
        "kind": kind.id(),
        "session_id": session.to_string(),
        "title": title.chars().take(TITLE_LIMIT).collect::<String>(),
    })
}

impl Daemon {
    /// Lägger en notis i kön. Väntar aldrig: en trasig push får inte fördröja en tur.
    pub(super) fn notify(self: &Arc<Self>, session: Uuid, kind: Kind, request: Option<&str>) {
        if let Some(request) = request {
            let mut asked = self.push.asked.lock().unwrap();
            let key = (session, request.to_string());
            if asked.contains(&key) {
                return;
            }
            asked.push_back(key);
            if asked.len() > 500 {
                asked.pop_front();
            }
        }
        let Some(title) = self.log.lock().unwrap().title(session) else {
            return;
        };
        let queue = self.push.queue.get_or_init(|| {
            let (queue, jobs) = sync_channel(64);
            let push = self.push.clone();
            let daemon = Arc::downgrade(self);
            std::thread::spawn(move || {
                for job in jobs {
                    push.deliver(&daemon, job);
                }
            });
            queue
        });
        let job = Job {
            kind,
            session,
            title,
        };
        if queue.try_send(job).is_err() {
            eprintln!("Push: too many notifications are waiting");
        }
    }

    /// En tur är slut och ingen ny har börjat. En avbruten har användaren själv stoppat.
    pub(super) fn notify_finished(
        self: &Arc<Self>,
        session: Uuid,
        status: RunStatus,
        planning: bool,
        quota: bool,
    ) {
        if !matches!(status, RunStatus::Done | RunStatus::Error) {
            return;
        }
        // Ligger något kvar utan att kvoten är slut kunde nästa meddelande inte starta.
        let stuck = !quota
            && self
                .log
                .lock()
                .unwrap()
                .queue(session)
                .is_ok_and(|q| !q.0.is_empty());
        let kind = if stuck || status == RunStatus::Error {
            Kind::Failed
        } else if planning {
            Kind::Plan
        } else {
            Kind::Done
        };
        self.notify(session, kind, None);
    }
}
