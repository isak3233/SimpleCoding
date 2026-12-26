use super::Phone;
use anyhow::{Context, Result};
use semver::Version;
use serde::Deserialize;
use std::{
    sync::mpsc,
    time::{Duration, Instant},
};

#[derive(Deserialize)]
struct Source {
    url: String,
    version: String,
}
impl Source {
    fn load() -> Self {
        #[cfg(debug_assertions)]
        if let Ok(bytes) =
            std::fs::read("/data/local/tmp/simplecoding-e2e-update.json").or_else(|_| {
                std::fs::read(
                    "/data/data/io.github.isak3233.simplecoding/files/simplecoding-e2e-update.json",
                )
            })
            && let Ok(source) = serde_json::from_slice(&bytes)
        {
            return source;
        }
        Self {
            url: "https://api.github.com/repos/isak3233/SimpleCoding/releases/latest".into(),
            version: env!("CARGO_PKG_VERSION").into(),
        }
    }
}
#[derive(Deserialize)]
struct Release {
    tag_name: String,
    assets: Vec<Asset>,
}
#[derive(Deserialize)]
struct Asset {
    name: String,
    browser_download_url: String,
}
fn newer(tag: &str, current: &str) -> Result<Option<Version>> {
    let version = Version::parse(tag.strip_prefix('v').context("Invalid release tag")?)?;
    Ok(version
        .cmp_precedence(&Version::parse(current)?)
        .is_gt()
        .then_some(version))
}
fn get(url: &str) -> Result<ureq::Body> {
    // ring builds with the NDK alone. rustls deprecated it for lack of post-quantum support.
    #[allow(deprecated)]
    let _ = rustls::crypto::ring::default_provider().install_default();
    let config = ureq::Agent::config_builder()
        .user_agent("SimpleCoding-Android")
        .https_only(!cfg!(debug_assertions))
        .timeout_global(Some(Duration::from_secs(300)))
        .build();
    Ok(ureq::Agent::new_with_config(config)
        .get(url)
        .call()?
        .into_body())
}
fn check() -> Result<Option<(Version, String)>> {
    let source = Source::load();
    let release: Release = get(&source.url)?.read_json()?;
    let Some(version) = newer(&release.tag_name, &source.version)? else {
        return Ok(None);
    };
    let asset = release
        .assets
        .into_iter()
        .find(|a| a.name == "simplecoding-android-arm64.apk")
        .context("Android APK unavailable")?;
    Ok(Some((version, asset.browser_download_url)))
}
enum Event {
    Checked(Option<(Version, String)>),
    #[cfg(target_os = "android")]
    Progress(String),
    Done(String),
}
pub struct Updater {
    next: Instant,
    url: String,
    job: Option<mpsc::Receiver<Result<Event>>>,
}
impl Updater {
    pub fn new() -> Self {
        Self {
            next: Instant::now()
                + if cfg!(test) {
                    Duration::from_secs(3600)
                } else {
                    Duration::ZERO
                },
            url: String::new(),
            job: None,
        }
    }
    /// I tester: ingen sökning på nätet.
    #[cfg(test)]
    pub fn postpone(&mut self) {
        self.next = Instant::now() + Duration::from_secs(3600);
    }
    pub fn start(&mut self, w: &Phone, install: bool) {
        if self.job.is_some() {
            return;
        }
        let (tx, rx) = mpsc::channel();
        self.job = Some(rx);
        let url = self.url.clone();
        w.set_busy(true);
        w.set_notice(
            if install {
                "Preparing update…"
            } else {
                "Checking for updates…"
            }
            .into(),
        );
        if !install {
            self.next = Instant::now() + Duration::from_secs(21600)
        }
        std::thread::spawn(move || {
            let result = if install {
                #[cfg(target_os = "android")]
                {
                    super::installer::install(&url, |p| {
                        let _ = tx.send(Ok(Event::Progress(p)));
                    })
                    .map(Event::Done)
                }
                #[cfg(not(target_os = "android"))]
                {
                    Ok(Event::Done(url))
                }
            } else {
                check().map(Event::Checked)
            };
            let _ = tx.send(result);
        });
    }
    pub fn poll(&mut self, w: &Phone) {
        if Instant::now() >= self.next {
            self.start(w, false)
        }
        let Some(rx) = &self.job else { return };
        // Coalesce progress notifications between UI frames. The final event is always last.
        if let Some(event) = rx.try_iter().last() {
            let status = match event {
                #[cfg(target_os = "android")]
                Ok(Event::Progress(p)) => {
                    w.set_notice(p.into());
                    return;
                }
                Ok(Event::Checked(Some((version, url)))) => {
                    self.url = url;
                    w.set_upgrade(format!("Update to {version}").into());
                    String::new()
                }
                Ok(Event::Checked(None)) => {
                    w.set_upgrade("".into());
                    "Up to date".into()
                }
                Ok(Event::Done(s)) => s,
                Err(e) => format!("Update failed: {e}"),
            };
            w.set_notice(status.into());
            w.set_busy(false);
            self.job = None;
        }
    }
}
#[cfg(target_os = "android")]
pub fn download(url: &str, path: &std::path::Path, progress: impl Fn(String)) -> Result<()> {
    use std::io::{Read, Write};
    let mut body = get(url)?;
    let total = body.content_length();
    let mut reader = body.as_reader();
    let mut file = std::fs::File::create(path)?;
    let mut buf = vec![0; 65536];
    let mut size = 0u64;
    loop {
        let n = reader.read(&mut buf)?;
        if n == 0 {
            break;
        }
        file.write_all(&buf[..n])?;
        size += n as u64;
        progress(match total {
            Some(n) if n > 0 => format!("Downloading {}%", 100 * size / n),
            _ => format!("Downloading {} KiB", size / 1024),
        });
    }
    anyhow::ensure!(
        size > 0 && total.is_none_or(|n| n == size),
        "Incomplete download"
    );
    Ok(())
}
#[test]
fn release_order() {
    for (tag, current, expected) in [
        ("v1.10.0", "1.9.9", true),
        ("v1.0.0", "1.0.0-rc.2", true),
        ("v1.0.0+build", "1.0.0", false),
        ("v0.9.0", "1.0.0", false),
    ] {
        assert_eq!(newer(tag, current).unwrap().is_some(), expected)
    }
    assert!(newer("vnext", "1.0.0").is_err());
}
