//! The speech models: which files each voice language needs, and how they get onto disk.
//!
//! Downloads run on their own low-priority thread, one per model. A partial file is kept and
//! resumed, everything is checked against a pinned size and SHA-256, and the finished model
//! directory appears with one rename. A lock file keeps two app instances apart.

use std::fs::{File, OpenOptions, TryLockError};
use std::io::{BufReader, Read, Write};
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};
use std::sync::Mutex;
use std::time::Duration;

use sc_core::config::VoiceLanguage;
use sha2::{Digest, Sha256};

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ModelId {
    /// NVIDIA Parakeet TDT 0.6B v3. Picks the language itself; sherpa-onnx cannot lock it.
    Parakeet,
    /// KBLab's Whisper small, trained on Swedish.
    Swedish,
    /// OpenAI Whisper small, English only.
    English,
}

const ALL: [ModelId; 3] = [ModelId::Parakeet, ModelId::Swedish, ModelId::English];

pub struct RemoteFile {
    /// Name on disk.
    pub name: &'static str,
    pub url: &'static str,
    pub size: u64,
    pub sha256: &'static str,
}

pub enum Source {
    /// A `.tar.bz2` holding the model files.
    Archive(RemoteFile),
    /// The model files one by one.
    Files(&'static [RemoteFile]),
}

pub struct ModelSpec {
    pub dir: &'static str,
    pub source: Source,
    /// Files that must be in `dir` for the model to be usable.
    pub required: &'static [&'static str],
}

const WHISPER_FILES: &[&str] = &["encoder.int8.onnx", "decoder.int8.onnx", "tokens.txt"];

macro_rules! swedish_url {
    ($file:literal) => {
        concat!(
            "https://huggingface.co/elbehiry/sherpa-onnx-kb-whisper/resolve/",
            "3dc687bc17625d69f210c6ce1643ee29862f04e6/",
            $file
        )
    };
}

macro_rules! english_url {
    ($file:literal) => {
        concat!(
            "https://huggingface.co/csukuangfj/sherpa-onnx-whisper-small.en/resolve/",
            "d9533f69affd85061aee349af7fea5cb2996dbbe/",
            $file
        )
    };
}

static PARAKEET: ModelSpec = ModelSpec {
    dir: "sherpa-onnx-nemo-parakeet-tdt-0.6b-v3-int8",
    source: Source::Archive(RemoteFile {
        name: "sherpa-onnx-nemo-parakeet-tdt-0.6b-v3-int8.tar.bz2",
        url: "https://github.com/k2-fsa/sherpa-onnx/releases/download/asr-models/sherpa-onnx-nemo-parakeet-tdt-0.6b-v3-int8.tar.bz2",
        size: 488_140_948,
        sha256: "45894326b0394a80b928be7f80dad937e94275acd0ebbd8de356c95f4d539f9d",
    }),
    required: &[
        "encoder.int8.onnx",
        "decoder.int8.onnx",
        "joiner.int8.onnx",
        "tokens.txt",
    ],
};

static SWEDISH: ModelSpec = ModelSpec {
    dir: "sherpa-onnx-kb-whisper-small-int8",
    source: Source::Files(&[
        RemoteFile {
            name: "encoder.int8.onnx",
            url: swedish_url!("kb-whisper-small-encoder.int8.onnx"),
            size: 112_445_397,
            sha256: "67577057134a15d6d2fc13ffa07e20ff11bfbf8f1a52509c8897e62e30f7c077",
        },
        RemoteFile {
            name: "decoder.int8.onnx",
            url: swedish_url!("kb-whisper-small-decoder.int8.onnx"),
            size: 262_434_151,
            sha256: "93b2a1ba1934feb2588c01d2f20992c259d1d68128ceebe9edbe8c64cc127a08",
        },
        RemoteFile {
            name: "tokens.txt",
            url: swedish_url!("kb-whisper-small-tokens.txt"),
            size: 816_730,
            sha256: "b34b360dbb493e781e479794586d661700670d65564001f23024971d1f2fa126",
        },
    ]),
    required: WHISPER_FILES,
};

static ENGLISH: ModelSpec = ModelSpec {
    dir: "sherpa-onnx-whisper-small.en-int8",
    source: Source::Files(&[
        RemoteFile {
            name: "encoder.int8.onnx",
            url: english_url!("small.en-encoder.int8.onnx"),
            size: 112_442_483,
            sha256: "8bdac288f369aa94ee2194059238c465ed82ea9d47ee8fa4a8c0a891873e462f",
        },
        RemoteFile {
            name: "decoder.int8.onnx",
            url: english_url!("small.en-decoder.int8.onnx"),
            size: 262_223_042,
            sha256: "710ccf890e10f3faa15f51ec346081a2723c9f3adb6e4da81c6573a5a6f877fb",
        },
        RemoteFile {
            name: "tokens.txt",
            url: english_url!("small.en-tokens.txt"),
            size: 835_554,
            sha256: "306cd27f03c1a714eca7108e03d66b7dc042abe8c258b44c199a7ed9838dd930",
        },
    ]),
    required: WHISPER_FILES,
};

impl ModelId {
    pub fn for_language(language: VoiceLanguage) -> Self {
        match language {
            VoiceLanguage::Auto => ModelId::Parakeet,
            VoiceLanguage::Swedish => ModelId::Swedish,
            VoiceLanguage::English => ModelId::English,
        }
    }

    pub fn spec(self) -> &'static ModelSpec {
        match self {
            ModelId::Parakeet => &PARAKEET,
            ModelId::Swedish => &SWEDISH,
            ModelId::English => &ENGLISH,
        }
    }

    pub fn dir(self) -> PathBuf {
        models_root().join(self.spec().dir)
    }
}

impl ModelSpec {
    /// Bytes to fetch.
    pub fn download_bytes(&self) -> u64 {
        match &self.source {
            Source::Archive(file) => file.size,
            Source::Files(files) => files.iter().map(|f| f.size).sum(),
        }
    }

    /// The directory is only ever created by a rename of verified content, so this only has to
    /// catch files that have gone missing or been emptied since.
    pub fn is_ready(&self, dir: &Path) -> bool {
        self.required
            .iter()
            .all(|name| std::fs::metadata(dir.join(name)).is_ok_and(|m| m.is_file() && m.len() > 0))
    }
}

pub fn models_root() -> PathBuf {
    sc_core::data_dir().join("models")
}

/// Where a model is on its way to disk.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub enum ModelState {
    #[default]
    NotStarted,
    /// Percent of the download, 0 to 100.
    Downloading(u8),
    Unpacking,
    Ready,
    Failed(String),
}

impl ModelState {
    /// Short text for Settings and the status line.
    pub fn label(&self) -> String {
        match self {
            ModelState::NotStarted => "Speech model not downloaded yet".into(),
            ModelState::Downloading(pct) => format!("Downloading speech model ({pct}%)…"),
            ModelState::Unpacking => "Unpacking speech model…".into(),
            ModelState::Ready => "Speech model ready".into(),
            ModelState::Failed(reason) => format!("Speech model failed: {reason}"),
        }
    }
}

struct Slot {
    state: ModelState,
    running: bool,
}

const IDLE: Slot = Slot {
    state: ModelState::NotStarted,
    running: false,
};

static SLOTS: Mutex<[Slot; 3]> = Mutex::new([IDLE; 3]);

fn index(id: ModelId) -> usize {
    ALL.iter().position(|m| *m == id).unwrap_or(0)
}

/// Current state of one model, also when nothing has been started in this run.
pub fn state(id: ModelId) -> ModelState {
    let (slot_state, running) = {
        let slots = SLOTS.lock().unwrap();
        let slot = &slots[index(id)];
        (slot.state.clone(), slot.running)
    };
    if running {
        slot_state
    } else if id.spec().is_ready(&id.dir()) {
        ModelState::Ready
    } else if slot_state == ModelState::Ready {
        ModelState::NotStarted
    } else {
        slot_state
    }
}

/// Starts fetching `id` unless it is ready or already on its way. `wanted` is asked while
/// downloading; once it says no, the download stops and keeps what it has.
pub fn ensure_started(id: ModelId, wanted: fn(ModelId) -> bool) {
    {
        let mut slots = SLOTS.lock().unwrap();
        let slot = &mut slots[index(id)];
        if slot.running {
            return;
        }
        if id.spec().is_ready(&id.dir()) {
            slot.state = ModelState::Ready;
            return;
        }
        slot.running = true;
        slot.state = ModelState::Downloading(0);
    }
    let set = move |state: ModelState| SLOTS.lock().unwrap()[index(id)].state = state;
    let spawned = std::thread::Builder::new()
        .name("voice-model".into())
        .spawn(move || {
            lower_thread_priority();
            let result = std::panic::catch_unwind(|| {
                install(id.spec(), &models_root(), &|| !wanted(id), &mut |state| {
                    set(state)
                })
            });
            let mut slots = SLOTS.lock().unwrap();
            let slot = &mut slots[index(id)];
            slot.running = false;
            slot.state = match result {
                Ok(Ok(())) => ModelState::Ready,
                Ok(Err(Stop::Cancelled)) => ModelState::NotStarted,
                Ok(Err(Stop::Failed(e))) => ModelState::Failed(e),
                Err(_) => ModelState::Failed("the download stopped unexpectedly".into()),
            };
        });
    if let Err(e) = spawned {
        let mut slots = SLOTS.lock().unwrap();
        slots[index(id)] = Slot {
            state: ModelState::Failed(e.to_string()),
            running: false,
        };
    }
}

fn lower_thread_priority() {
    #[cfg(windows)]
    {
        #[link(name = "kernel32")]
        unsafe extern "system" {
            fn GetCurrentThread() -> isize;
            fn SetThreadPriority(thread: isize, priority: i32) -> i32;
        }
        const THREAD_PRIORITY_BELOW_NORMAL: i32 = -1;
        unsafe {
            SetThreadPriority(GetCurrentThread(), THREAD_PRIORITY_BELOW_NORMAL);
        }
    }
}

#[derive(Debug, PartialEq, Eq)]
pub enum Stop {
    Cancelled,
    Failed(String),
}

fn fail(what: &str, e: impl std::fmt::Display) -> Stop {
    Stop::Failed(format!("{what}: {e}"))
}

/// Downloads, verifies and installs a model under `root`.
pub fn install(
    spec: &ModelSpec,
    root: &Path,
    cancelled: &dyn Fn() -> bool,
    report: &mut dyn FnMut(ModelState),
) -> Result<(), Stop> {
    let dir = root.join(spec.dir);
    if spec.is_ready(&dir) {
        return Ok(());
    }
    std::fs::create_dir_all(root).map_err(|e| fail("could not create the models folder", e))?;

    // Held until this function returns; the system drops it if the app dies.
    let lock = OpenOptions::new()
        .create(true)
        .truncate(false)
        .write(true)
        .open(root.join(format!("{}.lock", spec.dir)))
        .map_err(|e| fail("could not create the lock file", e))?;
    loop {
        match lock.try_lock() {
            Ok(()) => break,
            Err(TryLockError::WouldBlock) => {
                if cancelled() {
                    return Err(Stop::Cancelled);
                }
                std::thread::sleep(Duration::from_millis(500));
            }
            Err(TryLockError::Error(e)) => return Err(fail("could not lock the model", e)),
        }
    }
    // Another instance may have finished while we waited.
    if spec.is_ready(&dir) {
        return Ok(());
    }

    let total = spec.download_bytes().max(1);
    let percent = |bytes: u64| (bytes.saturating_mul(100) / total).min(100) as u8;
    let staging = root.join(format!("{}.extracting", spec.dir));
    let ready_dir = match &spec.source {
        Source::Archive(file) => {
            let part = root.join(format!("{}.part", file.name));
            fetch(file, &part, cancelled, &mut |n| {
                report(ModelState::Downloading(percent(n)));
            })?;
            report(ModelState::Unpacking);
            let _ = std::fs::remove_dir_all(&staging);
            unpack(&part, &staging)?;
            let nested = staging.join(spec.dir);
            if spec.is_ready(&nested) {
                nested
            } else if spec.is_ready(&staging) {
                staging.clone()
            } else {
                let _ = std::fs::remove_dir_all(&staging);
                let _ = std::fs::remove_file(&part);
                return Err(Stop::Failed("the archive is missing model files".into()));
            }
        }
        Source::Files(files) => {
            let download = root.join(format!("{}.download", spec.dir));
            std::fs::create_dir_all(&download)
                .map_err(|e| fail("could not create the download folder", e))?;
            let mut before = 0u64;
            for file in *files {
                let target = download.join(file.name);
                // Only a verified file gets its final name, so an earlier run's is good.
                if std::fs::metadata(&target).is_ok_and(|m| m.len() == file.size) {
                    before += file.size;
                    continue;
                }
                let part = download.join(format!("{}.part", file.name));
                fetch(file, &part, cancelled, &mut |n| {
                    report(ModelState::Downloading(percent(before + n)));
                })?;
                std::fs::rename(&part, &target)
                    .map_err(|e| fail("could not save a model file", e))?;
                before += file.size;
            }
            download
        }
    };
    let _ = std::fs::remove_dir_all(&dir);
    retry_rename(&ready_dir, &dir, |from, to| std::fs::rename(from, to))
        .map_err(|e| fail("could not install the model", e))?;
    // Kept until here, so that a failed install does not cost another download.
    if let Source::Archive(file) = &spec.source {
        let _ = std::fs::remove_file(root.join(format!("{}.part", file.name)));
    }
    let _ = std::fs::remove_dir_all(&staging);
    Ok(())
}

/// Windows denies a rename while antivirus still scans the new files, so it is tried again.
fn retry_rename(
    from: &Path,
    to: &Path,
    mut rename: impl FnMut(&Path, &Path) -> std::io::Result<()>,
) -> std::io::Result<()> {
    for attempt in 1..RENAME_ATTEMPTS {
        match rename(from, to) {
            Ok(()) => return Ok(()),
            Err(_) => std::thread::sleep(Duration::from_millis(200 * u64::from(attempt))),
        }
    }
    rename(from, to)
}

const RENAME_ATTEMPTS: u32 = 5;

/// Streams the archive through bzip2 and tar, so it is never held in memory.
fn unpack(archive: &Path, into: &Path) -> Result<(), Stop> {
    let file = File::open(archive).map_err(|e| fail("could not open the archive", e))?;
    let reader = bzip2_rs::DecoderReader::new(BufReader::new(file));
    std::fs::create_dir_all(into).map_err(|e| fail("could not create the unpack folder", e))?;
    tar::Archive::new(reader).unpack(into).map_err(|e| {
        let _ = std::fs::remove_dir_all(into);
        fail("could not unpack the model", e)
    })
}

fn sha256_of(path: &Path) -> std::io::Result<String> {
    let mut file = File::open(path)?;
    let mut hasher = Sha256::new();
    let mut buf = vec![0u8; 256 * 1024];
    loop {
        let n = file.read(&mut buf)?;
        if n == 0 {
            break;
        }
        hasher.update(&buf[..n]);
    }
    Ok(hasher
        .finalize()
        .iter()
        .map(|b| format!("{b:02x}"))
        .collect())
}

/// Completes `part` from where it ends, then checks it. `progress` gets the bytes on disk.
fn fetch(
    file: &RemoteFile,
    part: &Path,
    cancelled: &dyn Fn() -> bool,
    progress: &mut dyn FnMut(u64),
) -> Result<(), Stop> {
    const ATTEMPTS: u32 = 3;
    let mut last_error = String::new();
    for attempt in 1..=ATTEMPTS {
        if cancelled() {
            return Err(Stop::Cancelled);
        }
        let mut have = std::fs::metadata(part).map(|m| m.len()).unwrap_or(0);
        if have > file.size {
            let _ = std::fs::remove_file(part);
            have = 0;
        }
        if have < file.size
            && let Err(e) = curl_append(file.url, part, have, cancelled, progress)
        {
            let Stop::Failed(message) = e else {
                return Err(e);
            };
            last_error = message;
            // A server that refuses to resume would refuse every time.
            if last_error.contains("(33)") || last_error.contains("416") {
                let _ = std::fs::remove_file(part);
            }
            if attempt < ATTEMPTS {
                std::thread::sleep(Duration::from_secs(2 * u64::from(attempt)));
            }
            continue;
        }
        let size = std::fs::metadata(part).map(|m| m.len()).unwrap_or(0);
        if size < file.size {
            last_error = "the download ended early".into();
            continue;
        }
        progress(size);
        let hash = sha256_of(part).map_err(|e| fail("could not check the download", e))?;
        if size == file.size && hash == file.sha256 {
            return Ok(());
        }
        let _ = std::fs::remove_file(part);
        last_error = "the downloaded file is corrupt".into();
    }
    Err(Stop::Failed(last_error))
}

/// We write the file ourselves: a `curl` left behind by a closed app only has a broken pipe.
fn curl_append(
    url: &str,
    part: &Path,
    from: u64,
    cancelled: &dyn Fn() -> bool,
    progress: &mut dyn FnMut(u64),
) -> Result<(), Stop> {
    let mut out = OpenOptions::new()
        .create(true)
        .append(true)
        .open(part)
        .map_err(|e| fail("could not write the download", e))?;
    let mut cmd = Command::new("curl");
    // Gives up on a connection that stands still for a minute.
    cmd.args(["-fsSL", "--speed-limit", "1000", "--speed-time", "60"]);
    if from > 0 {
        cmd.args(["-C", &from.to_string()]);
    }
    cmd.arg(url)
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped());
    sc_adapters::process::clean_env(&mut cmd);
    #[cfg(windows)]
    {
        use std::os::windows::process::CommandExt;
        const CREATE_NO_WINDOW: u32 = 0x0800_0000;
        const BELOW_NORMAL_PRIORITY_CLASS: u32 = 0x0000_4000;
        cmd.creation_flags(CREATE_NO_WINDOW | BELOW_NORMAL_PRIORITY_CLASS);
    }
    let mut child = cmd.spawn().map_err(|e| fail("could not run curl", e))?;
    let mut stdout = child
        .stdout
        .take()
        .ok_or_else(|| Stop::Failed("no output from curl".into()))?;

    let mut buf = vec![0u8; 64 * 1024];
    let mut have = from;
    let copied = loop {
        if cancelled() {
            break Err(Stop::Cancelled);
        }
        match stdout.read(&mut buf) {
            Ok(0) => break Ok(()),
            Ok(n) => {
                if let Err(e) = out.write_all(&buf[..n]) {
                    break Err(fail("could not write the download", e));
                }
                have += n as u64;
                progress(have);
            }
            Err(e) => break Err(fail("the download broke off", e)),
        }
    };
    if copied.is_err() {
        let _ = child.kill();
    }
    drop(stdout);
    let mut errors = String::new();
    if let Some(mut stderr) = child.stderr.take() {
        let _ = stderr.read_to_string(&mut errors);
    }
    let status = child.wait().map_err(|e| fail("curl failed", e))?;
    copied?;
    if status.success() {
        Ok(())
    } else {
        Err(Stop::Failed(format!(
            "download failed: {}",
            errors.trim().lines().last().unwrap_or("curl error")
        )))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn leak(text: String) -> &'static str {
        Box::leak(text.into_boxed_str())
    }

    /// A model served from local files through `file://`, so no test touches the network.
    fn local_spec(source: &Path, content: &[u8], sha256: Option<&str>) -> ModelSpec {
        std::fs::write(source, content).unwrap();
        let mut hasher = Sha256::new();
        hasher.update(content);
        let real: String = hasher
            .finalize()
            .iter()
            .map(|b| format!("{b:02x}"))
            .collect();
        let url = format!(
            "file:///{}",
            source
                .display()
                .to_string()
                .replace('\\', "/")
                .trim_start_matches('/')
        );
        let files = Box::leak(Box::new([RemoteFile {
            name: "model.onnx",
            url: leak(url),
            size: content.len() as u64,
            sha256: leak(sha256.map_or(real, str::to_string)),
        }]));
        ModelSpec {
            dir: "test-model",
            source: Source::Files(files),
            required: &["model.onnx"],
        }
    }

    #[test]
    fn a_denied_rename_is_tried_again() {
        let denied = || std::io::Error::from(std::io::ErrorKind::PermissionDenied);
        let (from, to) = (Path::new("from"), Path::new("to"));
        let mut calls = 0;
        let result = retry_rename(from, to, |_, _| {
            calls += 1;
            if calls < 3 { Err(denied()) } else { Ok(()) }
        });
        assert!(result.is_ok());
        assert_eq!(calls, 3);
        calls = 0;
        assert!(
            retry_rename(from, to, |_, _| {
                calls += 1;
                Err(denied())
            })
            .is_err()
        );
        assert_eq!(calls, RENAME_ATTEMPTS);
    }

    /// `test-model/model.onnx`, holding "model", as a `.tar.bz2`.
    const ARCHIVE: &[u8] = &[
        0x42, 0x5a, 0x68, 0x39, 0x31, 0x41, 0x59, 0x26, 0x53, 0x59, 0x77, 0xc4, 0xcc, 0x99, 0x00,
        0x00, 0x7a, 0xfd, 0x80, 0xc9, 0x80, 0x00, 0x02, 0x40, 0x03, 0xf7, 0x00, 0x00, 0x08, 0x66,
        0x07, 0x9e, 0x40, 0x08, 0x08, 0x20, 0x00, 0x54, 0x32, 0xa6, 0x86, 0x9a, 0x0d, 0x30, 0x41,
        0xa1, 0xea, 0x7a, 0x09, 0x25, 0x1e, 0xa0, 0xd3, 0x4d, 0x00, 0x00, 0x1f, 0x7b, 0x12, 0x64,
        0x20, 0xd9, 0xd0, 0x84, 0x4b, 0xac, 0x2b, 0x31, 0x8c, 0x2a, 0x40, 0x86, 0x06, 0x3c, 0x81,
        0x73, 0x89, 0xd8, 0x46, 0x8c, 0x22, 0x82, 0xfd, 0xae, 0xd7, 0x88, 0xb4, 0xe9, 0xf1, 0xa9,
        0x67, 0x85, 0x6b, 0xdb, 0x51, 0x0f, 0xa8, 0xe5, 0x51, 0xfa, 0xba, 0x04, 0x90, 0x2c, 0x2e,
        0xe4, 0x8a, 0x70, 0xa1, 0x20, 0xef, 0x89, 0x99, 0x32,
    ];

    #[test]
    fn a_failed_install_keeps_the_downloaded_archive() {
        let tmp = tempfile::tempdir().unwrap();
        let mut spec = local_spec(&tmp.path().join("source"), ARCHIVE, None);
        let Source::Files(files) = spec.source else {
            unreachable!()
        };
        spec.source = Source::Archive(RemoteFile {
            name: "model.tar.bz2",
            ..files[0]
        });
        let root = tmp.path().join("models");
        std::fs::create_dir_all(&root).unwrap();
        // A file where the model's folder belongs makes the last rename fail.
        std::fs::write(root.join("test-model"), "in the way").unwrap();
        // Windows would replace the file, unless it is held open.
        let mut held = OpenOptions::new();
        held.read(true);
        #[cfg(windows)]
        std::os::windows::fs::OpenOptionsExt::share_mode(&mut held, 0);
        let held = held.open(root.join("test-model")).unwrap();
        let part = root.join("model.tar.bz2.part");
        assert!(install(&spec, &root, &|| false, &mut |_| {}).is_err());
        assert!(part.exists());

        drop(held);
        std::fs::remove_file(root.join("test-model")).unwrap();
        install(&spec, &root, &|| false, &mut |_| {}).unwrap();
        assert!(root.join("test-model/model.onnx").exists());
        assert!(!part.exists());
    }

    #[test]
    fn resumes_a_partial_download_and_installs_it() {
        let tmp = tempfile::tempdir().unwrap();
        let content: Vec<u8> = (0..200_000u32).map(|i| (i % 251) as u8).collect();
        let spec = local_spec(&tmp.path().join("source"), &content, None);
        let root = tmp.path().join("models");
        let download = root.join("test-model.download");
        std::fs::create_dir_all(&download).unwrap();
        std::fs::write(download.join("model.onnx.part"), &content[..50_000]).unwrap();

        let mut states = Vec::new();
        install(&spec, &root, &|| false, &mut |s| states.push(s)).unwrap();

        let installed = std::fs::read(root.join("test-model/model.onnx")).unwrap();
        assert_eq!(installed, content);
        assert!(!download.exists());
        // Progress starts where the partial file ended, not at zero.
        assert!(matches!(states.first(), Some(ModelState::Downloading(p)) if *p >= 25));
        assert_eq!(states.last(), Some(&ModelState::Downloading(100)));
    }

    #[test]
    fn never_installs_a_file_with_the_wrong_hash() {
        let tmp = tempfile::tempdir().unwrap();
        let spec = local_spec(&tmp.path().join("source"), b"tampered", Some("00"));
        let root = tmp.path().join("models");
        let result = install(&spec, &root, &|| false, &mut |_| {});
        assert!(matches!(result, Err(Stop::Failed(e)) if e.contains("corrupt")));
        assert!(!root.join("test-model").exists());
        assert!(!root.join("test-model.download/model.onnx.part").exists());
    }

    #[test]
    fn cancelling_keeps_the_partial_file_for_next_time() {
        let tmp = tempfile::tempdir().unwrap();
        let spec = local_spec(&tmp.path().join("source"), b"0123456789", None);
        let root = tmp.path().join("models");
        let part = root.join("test-model.download/model.onnx.part");
        std::fs::create_dir_all(part.parent().unwrap()).unwrap();
        std::fs::write(&part, b"0123").unwrap();
        let result = install(&spec, &root, &|| true, &mut |_| {});
        assert_eq!(result, Err(Stop::Cancelled));
        assert_eq!(std::fs::read(&part).unwrap(), b"0123");
    }

    #[test]
    fn each_language_has_its_own_model() {
        assert_eq!(
            ModelId::for_language(VoiceLanguage::Auto),
            ModelId::Parakeet
        );
        for id in ALL {
            let spec = id.spec();
            assert!(spec.download_bytes() > 100_000_000);
            if let Source::Files(files) = &spec.source {
                for name in spec.required {
                    assert!(files.iter().any(|f| f.name == *name));
                }
            }
        }
    }
}
