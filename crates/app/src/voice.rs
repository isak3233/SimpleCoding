//! Built-in real-time streaming speech-to-text for desktop (Swedish & English).
//!
//! - Uses embedded `sherpa-onnx`. With the voice language on Automatic it runs NVIDIA Parakeet
//!   TDT 0.6B v3, which picks the language itself. Parakeet cannot be locked to a language, so
//!   Swedish uses KB-Whisper small and English uses Whisper small.en (all INT8).
//! - The model for the chosen language is downloaded in the background after start into
//!   `<data_dir>/models/` (see [`models`]); the loaded recognizer is kept for the next dictation.
//! - Uses a constant-time streaming pipeline (`StreamingSession`):
//!   - 100 ms 16 kHz mono PCM capture (`winmm` `waveIn*` on Windows; `pw-record`/`arecord`/`rec` on Unix).
//!   - Adaptive RMS voice activity detection with 200 ms pre-roll so word onsets are never clipped.
//!   - Short pauses (800 ms) commit the completed utterance and KEEP RECORDING until explicit Stop.
//!   - Partial decode runs every ~250 ms on only the active speech segment so words appear live and
//!     preliminary words refine in place. A slower model is asked less often.
//!   - Continuous speech longer than 10 s applies LocalAgreement + token-timestamp window trimming
//!     so latency stays flat no matter how long the user speaks.
//! - Never triggers Windows Voice Typing (`Win+H`).
//! - Power users / tests may still override the backend via `SIMPLECODING_STT_CMD`.

mod models;

use models::ModelId;
pub use models::ModelState;

use sc_core::config::VoiceLanguage;
use std::collections::VecDeque;
use std::path::Path;
use std::process::Command;
use std::sync::atomic::{AtomicBool, AtomicU8, Ordering};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

pub const SAMPLE_RATE: u32 = 16_000;
const CHUNK_SAMPLES: usize = (SAMPLE_RATE as usize) / 10; // 100 ms
const FRAME_SAMPLES: usize = (SAMPLE_RATE as usize) / 50; // 20 ms
const PREROLL_SAMPLES: usize = (SAMPLE_RATE as usize) / 5; // 200 ms
const MIN_DECODE_SAMPLES: usize = (SAMPLE_RATE as usize) * 3 / 10; // 300 ms
const DECODE_STEP_SAMPLES: usize = (SAMPLE_RATE as usize) / 5; // 200 ms
const PAUSE_COMMIT_MS: u32 = 800;
const WINDOW_CAP_SAMPLES: usize = (SAMPLE_RATE as usize) * 10; // 10 s max active window
const KEEP_TAIL_SAMPLES: usize = (SAMPLE_RATE as usize) * 2; // Keep last 2 s uncommitted
const MIN_KEEP_WORDS: usize = 3;
/// Without token timestamps the window cannot be cut between words, so the whole utterance is
/// committed here, before Whisper's 30 s limit.
const UNTIMED_CAP_SAMPLES: usize = (SAMPLE_RATE as usize) * 25;
/// Whisper only decodes the first 30 s of a buffer, so for its models an utterance is committed
/// here at the latest.
const WHISPER_CAP_SAMPLES: usize = (SAMPLE_RATE as usize) * 28;

static LANGUAGE: AtomicU8 = AtomicU8::new(0);
/// Only the running app downloads on its own, never tests or screenshots.
static AUTO_DOWNLOAD: AtomicBool = AtomicBool::new(false);
type Loaded = (ModelId, Arc<sherpa_onnx::OfflineRecognizer>);
static RECOGNIZER: Mutex<Option<Loaded>> = Mutex::new(None);
/// Held while a model is read into memory, so that it only happens once at a time.
static LOADING: Mutex<()> = Mutex::new(());

pub fn language() -> VoiceLanguage {
    match LANGUAGE.load(Ordering::Acquire) {
        1 => VoiceLanguage::Swedish,
        2 => VoiceLanguage::English,
        _ => VoiceLanguage::Auto,
    }
}

fn current_model() -> ModelId {
    ModelId::for_language(language())
}

fn is_wanted(id: ModelId) -> bool {
    current_model() == id
}

/// Applies the voice language. A new one frees the old recognizer and, in the running app,
/// starts fetching the model it needs.
pub fn set_language(language: VoiceLanguage) {
    let value = match language {
        VoiceLanguage::Auto => 0,
        VoiceLanguage::Swedish => 1,
        VoiceLanguage::English => 2,
    };
    if LANGUAGE.swap(value, Ordering::AcqRel) == value {
        return;
    }
    // A dictation in progress keeps its own handle until it ends.
    RECOGNIZER.lock().unwrap().take();
    if AUTO_DOWNLOAD.load(Ordering::Acquire) {
        models::ensure_started(current_model(), is_wanted);
    }
}

/// Fetches the model for the chosen language a little after the app has started.
pub fn start_background_downloads() {
    if find_custom_stt_cmd().is_some() {
        return;
    }
    AUTO_DOWNLOAD.store(true, Ordering::Release);
    std::thread::spawn(|| {
        std::thread::sleep(Duration::from_secs(5));
        models::ensure_started(current_model(), is_wanted);
    });
}

/// How far the model for `language` has come. Cheap enough to poll every second.
pub fn model_state(language: VoiceLanguage) -> ModelState {
    models::state(ModelId::for_language(language))
}

/// Fetches the model for the saved language again after a failed download.
pub fn retry_model_download() {
    models::ensure_started(current_model(), is_wanted);
}

/// What Settings → Voice shows about the speech model.
#[derive(Debug, PartialEq)]
pub struct ModelView {
    pub size: String,
    pub state: String,
    pub note: &'static str,
    /// Share of the download, 0 to 1; negative when nothing is being fetched.
    pub progress: f32,
    pub failed: bool,
    pub can_retry: bool,
}

/// `selected` is the language picked in Settings, which may not be saved yet. Only the saved
/// one can be retried, so that nothing large is fetched for a choice that is thrown away.
pub fn model_view(state: ModelState, selected: VoiceLanguage, saved: VoiceLanguage) -> ModelView {
    let unsaved = ModelId::for_language(selected) != ModelId::for_language(saved);
    let failed = matches!(state, ModelState::Failed(_));
    let note = match state {
        ModelState::Failed(_) if unsaved => "Press Save to try again.",
        ModelState::NotStarted if unsaved => "It is downloaded after you press Save.",
        ModelState::NotStarted => {
            "It is downloaded in the background, or when you first use the microphone."
        }
        _ => "",
    };
    ModelView {
        size: format!(
            "Download size: {} MB",
            (model_download_bytes(selected) + 500_000) / 1_000_000
        ),
        progress: match state {
            ModelState::Downloading(percent) => f32::from(percent.min(100)) / 100.0,
            ModelState::Unpacking => 1.0,
            _ => -1.0,
        },
        state: state.label(),
        note,
        failed,
        can_retry: failed && !unsaved,
    }
}

/// Download size of the model for `language`, in bytes.
pub fn model_download_bytes(language: VoiceLanguage) -> u64 {
    ModelId::for_language(language).spec().download_bytes()
}

#[derive(Debug, Clone, Default)]
pub struct DecodeResult {
    pub text: String,
    pub tokens: Vec<String>,
    pub timestamps: Vec<f32>,
}

/// Joins an existing input prefix and transcribed speech with clean single spacing.
pub fn join_voice_text(prefix: &str, text: &str) -> String {
    let t = text.trim();
    if t.is_empty() {
        return prefix.to_string();
    }
    if prefix.trim().is_empty() {
        t.to_string()
    } else if prefix.ends_with(char::is_whitespace) {
        format!("{prefix}{t}")
    } else {
        format!("{prefix} {t}")
    }
}

/// Composes committed utterances and the currently refining live utterance.
pub fn compose_transcript(committed: &str, live: &str) -> String {
    join_voice_text(committed, live)
}

fn find_custom_stt_cmd() -> Option<String> {
    std::env::var("SIMPLECODING_STT_CMD")
        .ok()
        .map(|s| s.trim().to_string())
        .filter(|s| !s.is_empty())
}

/// Pure, unit-testable streaming VAD + LocalAgreement + window-capping state machine.
pub struct StreamingSession {
    pub committed: String,
    pub active: Vec<f32>,
    preroll: VecDeque<f32>,
    pub in_speech: bool,
    pub silence_ms: u32,
    noise_floor: f32,
    prev_words: Vec<String>,
    last_decode_samples: usize,
    /// Audio that came after the pause that ended an utterance.
    pending: Vec<f32>,
    /// New audio needed before the next partial decode.
    decode_step: usize,
    /// The longest `active` may grow before it is committed.
    max_active: usize,
    /// The cap cut through speech, so what follows the commit still belongs to it.
    cut_in_speech: bool,
}

impl Default for StreamingSession {
    fn default() -> Self {
        Self::new()
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum StreamAction {
    None,
    DecodePartial,
    CommitUtterance,
}

impl StreamingSession {
    pub fn new() -> Self {
        Self {
            committed: String::new(),
            active: Vec::new(),
            preroll: VecDeque::with_capacity(PREROLL_SAMPLES),
            in_speech: false,
            silence_ms: 0,
            noise_floor: 0.004,
            prev_words: Vec::new(),
            last_decode_samples: 0,
            pending: Vec::new(),
            decode_step: DECODE_STEP_SAMPLES,
            max_active: usize::MAX,
            cut_in_speech: false,
        }
    }

    /// A session for `id`'s model: Whisper needs its utterances capped.
    fn for_model(id: ModelId) -> Self {
        let mut session = Self::new();
        if id != ModelId::Parakeet {
            session.max_active = WHISPER_CAP_SAMPLES;
        }
        session
    }

    /// Spaces the partial decodes so that a slow model spends at most about half the time on them.
    pub fn set_decode_cost(&mut self, took: Duration) {
        let samples = (took.as_secs_f32() * 2.0 * SAMPLE_RATE as f32) as usize;
        self.decode_step = samples.max(DECODE_STEP_SAMPLES);
    }

    fn rms(samples: &[f32]) -> f32 {
        if samples.is_empty() {
            return 0.0;
        }
        let sum_sq: f32 = samples.iter().map(|s| s * s).sum();
        (sum_sq / samples.len() as f32).sqrt()
    }

    /// Feeds 16 kHz mono f32 PCM samples (`[-1.0, 1.0]`) and returns the next streaming action.
    pub fn push_samples(&mut self, samples: &[f32]) -> StreamAction {
        let mut saw_commit = false;
        let mut input = std::mem::take(&mut self.pending);
        input.extend_from_slice(samples);
        for (index, frame) in input.chunks(FRAME_SAMPLES).enumerate() {
            let energy = Self::rms(frame);
            let frame_ms = ((frame.len() as u32) * 1000) / SAMPLE_RATE;
            let threshold = (self.noise_floor * 2.8).clamp(0.010, 0.045);
            let speech = energy > threshold;

            if !self.in_speech {
                if speech {
                    self.in_speech = true;
                    self.silence_ms = 0;
                    self.active.extend(self.preroll.drain(..));
                    self.active.extend_from_slice(frame);
                } else {
                    // Gently adapt the background noise floor downward/upward during silence.
                    self.noise_floor = (self.noise_floor * 0.96 + energy * 0.04).clamp(0.002, 0.02);
                    for &s in frame {
                        if self.preroll.len() >= PREROLL_SAMPLES {
                            self.preroll.pop_front();
                        }
                        self.preroll.push_back(s);
                    }
                }
            } else {
                self.active.extend_from_slice(frame);
                if speech {
                    self.silence_ms = 0;
                } else {
                    self.silence_ms = self.silence_ms.saturating_add(frame_ms);
                    if self.silence_ms >= PAUSE_COMMIT_MS {
                        saw_commit = true;
                        let used = (index * FRAME_SAMPLES + frame.len()).min(input.len());
                        self.pending = input[used..].to_vec();
                        break;
                    }
                }
            }
            if self.active.len() >= self.max_active {
                saw_commit = true;
                self.cut_in_speech = self.silence_ms == 0;
                let used = (index * FRAME_SAMPLES + frame.len()).min(input.len());
                self.pending = input[used..].to_vec();
                break;
            }
        }

        if saw_commit {
            return StreamAction::CommitUtterance;
        }
        if self.in_speech
            && self.active.len() >= MIN_DECODE_SAMPLES
            && self.active.len() >= self.last_decode_samples + self.decode_step
        {
            return StreamAction::DecodePartial;
        }
        StreamAction::None
    }

    /// Applies a partial decode result, optionally committing a stable agreed prefix when
    /// continuous speech exceeds the 10-second sliding window cap. Returns the full transcript.
    pub fn apply_partial(&mut self, decoded: &DecodeResult) -> String {
        self.last_decode_samples = self.active.len();
        let words: Vec<String> = decoded
            .text
            .split_whitespace()
            .map(str::to_string)
            .collect();

        let timed =
            !decoded.timestamps.is_empty() && decoded.tokens.len() == decoded.timestamps.len();
        if !timed && self.active.len() > UNTIMED_CAP_SAMPLES && !words.is_empty() {
            return self.commit_active(&decoded.text);
        }
        if timed && self.active.len() > WINDOW_CAP_SAMPLES && !words.is_empty() {
            // Find the longest common prefix with the previous partial (LocalAgreement).
            let common = self
                .prev_words
                .iter()
                .zip(words.iter())
                .take_while(|(a, b)| a == b)
                .count();
            let max_by_count = words.len().saturating_sub(MIN_KEEP_WORDS);
            let commit_words = common.min(max_by_count);

            if commit_words > 0 {
                let cut_sample = sample_offset_for_words(
                    &decoded.tokens,
                    &decoded.timestamps,
                    commit_words,
                    self.active.len(),
                );
                let max_cut = self.active.len().saturating_sub(KEEP_TAIL_SAMPLES);
                let cut = cut_sample.min(max_cut);
                if cut > 0 {
                    let agreed = words[..commit_words].join(" ");
                    self.committed = join_voice_text(&self.committed, &agreed);
                    self.active.drain(..cut);
                    self.last_decode_samples = self.active.len();
                    let remaining = words[commit_words..].join(" ");
                    self.prev_words = words[commit_words..].to_vec();
                    return compose_transcript(&self.committed, &remaining);
                }
            }
        }

        self.prev_words = words;
        compose_transcript(&self.committed, &decoded.text)
    }

    /// Commits the active speech utterance (after a short pause) and resets only the active
    /// buffer so recording continues seamlessly. Returns the committed transcript.
    pub fn commit_active(&mut self, final_text: &str) -> String {
        self.committed = join_voice_text(&self.committed, final_text);
        self.active.clear();
        self.active.shrink_to_fit();
        self.preroll.clear();
        self.prev_words.clear();
        self.in_speech = std::mem::take(&mut self.cut_in_speech);
        self.silence_ms = 0;
        self.last_decode_samples = 0;
        self.committed.clone()
    }
}

/// Estimates the PCM sample index immediately after `word_count` words using token timestamps.
fn sample_offset_for_words(
    tokens: &[String],
    timestamps: &[f32],
    word_count: usize,
    total_samples: usize,
) -> usize {
    if word_count == 0 || total_samples == 0 {
        return 0;
    }
    if tokens.is_empty() || timestamps.is_empty() || tokens.len() != timestamps.len() {
        // Fallback: keep roughly the trailing 2 s window.
        return total_samples.saturating_sub(KEEP_TAIL_SAMPLES);
    }
    let mut words_seen = 0usize;
    let mut prev_started = false;
    for (i, tok) in tokens.iter().enumerate() {
        let starts_word = tok.starts_with(' ') || tok.starts_with('▁') || !prev_started;
        if starts_word && !tok.trim().is_empty() {
            if words_seen == word_count {
                let ts_secs = timestamps[i].max(0.0);
                let sample = (ts_secs * SAMPLE_RATE as f32) as usize;
                return sample.min(total_samples);
            }
            words_seen += 1;
            prev_started = true;
        }
    }
    let last_ts = timestamps.last().copied().unwrap_or(0.0).max(0.0);
    ((last_ts * SAMPLE_RATE as f32) as usize).min(total_samples)
}

/// Writes mono 16-bit PCM samples as a standard 44-byte RIFF/WAV file.
pub fn write_pcm16_wav(path: &Path, samples: &[i16]) -> Result<(), String> {
    let data_bytes = (samples.len() * 2) as u32;
    let mut buf = Vec::with_capacity(44 + data_bytes as usize);
    buf.extend_from_slice(b"RIFF");
    buf.extend_from_slice(&(36 + data_bytes).to_le_bytes());
    buf.extend_from_slice(b"WAVE");
    buf.extend_from_slice(b"fmt ");
    buf.extend_from_slice(&16u32.to_le_bytes());
    buf.extend_from_slice(&1u16.to_le_bytes()); // PCM
    buf.extend_from_slice(&1u16.to_le_bytes()); // mono
    buf.extend_from_slice(&SAMPLE_RATE.to_le_bytes());
    buf.extend_from_slice(&(SAMPLE_RATE * 2).to_le_bytes()); // byte rate
    buf.extend_from_slice(&2u16.to_le_bytes()); // block align
    buf.extend_from_slice(&16u16.to_le_bytes()); // bits per sample
    buf.extend_from_slice(b"data");
    buf.extend_from_slice(&data_bytes.to_le_bytes());
    for &s in samples {
        buf.extend_from_slice(&s.to_le_bytes());
    }
    std::fs::write(path, buf).map_err(|e| format!("Could not write audio file: {e}"))
}

pub enum VoiceEvent {
    Status(String),
    Partial(String),
    Error(String),
    Stopped(String),
}

pub struct Recording {
    stop: Arc<AtomicBool>,
    worker: Option<std::thread::JoinHandle<()>>,
}

impl Recording {
    pub fn request_stop(&self) {
        self.stop.store(true, Ordering::Release);
    }

    pub fn join(mut self) {
        self.stop.store(true, Ordering::Release);
        if let Some(t) = self.worker.take() {
            let _ = t.join();
        }
    }
}

/// Waits for the model, joining a download that is already running.
fn wait_for_model(
    id: ModelId,
    stop: &AtomicBool,
    emit: &mut dyn FnMut(VoiceEvent),
) -> Result<(), String> {
    models::ensure_started(id, is_wanted);
    let mut shown = ModelState::Ready;
    loop {
        match models::state(id) {
            ModelState::Ready => return Ok(()),
            ModelState::Failed(reason) => return Err(ModelState::Failed(reason).label()),
            state => {
                if state == ModelState::NotStarted {
                    models::ensure_started(id, is_wanted);
                } else if state != shown {
                    emit(VoiceEvent::Status(format!(
                        "{} Recording starts when it is ready.",
                        state.label()
                    )));
                    shown = state;
                }
            }
        }
        if stop.load(Ordering::Acquire) {
            return Err("Cancelled.".into());
        }
        if !is_wanted(id) {
            return Err("The voice language changed. Click the microphone again.".into());
        }
        std::thread::sleep(Duration::from_millis(200));
    }
}

fn recognizer_config(id: ModelId, dir: &Path) -> sherpa_onnx::OfflineRecognizerConfig {
    let path = |name: &str| Some(dir.join(name).display().to_string());
    let threads = std::thread::available_parallelism()
        .map(|n| (n.get() / 2).clamp(2, 4) as i32)
        .unwrap_or(2);
    let mut cfg = sherpa_onnx::OfflineRecognizerConfig::default();
    cfg.model_config.tokens = path("tokens.txt");
    cfg.model_config.num_threads = threads;
    let language = match id {
        ModelId::Parakeet => {
            cfg.model_config.transducer = sherpa_onnx::OfflineTransducerModelConfig {
                encoder: path("encoder.int8.onnx"),
                decoder: path("decoder.int8.onnx"),
                joiner: path("joiner.int8.onnx"),
            };
            cfg.model_config.model_type = Some("nemo_transducer".into());
            return cfg;
        }
        ModelId::Swedish => "sv",
        ModelId::English => "en",
    };
    cfg.model_config.whisper = sherpa_onnx::OfflineWhisperModelConfig {
        encoder: path("encoder.int8.onnx"),
        decoder: path("decoder.int8.onnx"),
        language: Some(language.into()),
        task: Some("transcribe".into()),
        tail_paddings: -1,
        // Only the Swedish export has the attention outputs that timestamps need.
        enable_token_timestamps: id == ModelId::Swedish,
        enable_segment_timestamps: false,
    };
    cfg
}

fn create_recognizer(id: ModelId, dir: &Path) -> Result<sherpa_onnx::OfflineRecognizer, String> {
    sherpa_onnx::OfflineRecognizer::create(&recognizer_config(id, dir))
        .ok_or_else(|| "Could not initialize speech recognizer.".to_string())
}

fn load_recognizer(stop: &AtomicBool, emit: &mut dyn FnMut(VoiceEvent)) -> Result<Loaded, String> {
    let id = current_model();
    let cached = || match RECOGNIZER.lock().unwrap().as_ref() {
        Some((loaded, rec)) if *loaded == id => Some((id, rec.clone())),
        _ => None,
    };
    if let Some(rec) = cached() {
        return Ok(rec);
    }
    wait_for_model(id, stop, emit)?;
    let _loading = LOADING.lock().unwrap_or_else(|e| e.into_inner());
    if let Some(rec) = cached() {
        return Ok(rec);
    }
    // Free another language's model before reading this one.
    RECOGNIZER.lock().unwrap().take();
    emit(VoiceEvent::Status("Loading speech model…".into()));
    let recognizer = Arc::new(create_recognizer(id, &id.dir())?);
    let mut cache = RECOGNIZER.lock().unwrap();
    if is_wanted(id) {
        *cache = Some((id, recognizer.clone()));
    }
    Ok((id, recognizer))
}

fn decode_sherpa(rec: &sherpa_onnx::OfflineRecognizer, samples: &[f32]) -> DecodeResult {
    if samples.is_empty() {
        return DecodeResult::default();
    }
    let stream = rec.create_stream();
    // Whisper otherwise stops at 6 tokens per second, which cuts off Swedish. Parakeet ignores it.
    stream.set_option("max_tokens_per_second", "20");
    stream.accept_waveform(SAMPLE_RATE as i32, samples);
    rec.decode(&stream);
    match stream.get_result() {
        Some(res) => DecodeResult {
            text: res.text.trim().to_string(),
            tokens: res.tokens,
            timestamps: res.timestamps.unwrap_or_default(),
        },
        None => DecodeResult::default(),
    }
}

#[cfg(windows)]
fn spawn_windows_wave_in(
    tx: std::sync::mpsc::Sender<Vec<f32>>,
    stop: Arc<AtomicBool>,
) -> Option<std::thread::JoinHandle<()>> {
    #[repr(C)]
    struct WaveFormatEx {
        w_format_tag: u16,
        n_channels: u16,
        n_samples_per_sec: u32,
        n_avg_bytes_per_sec: u32,
        n_block_align: u16,
        w_bits_per_sample: u16,
        cb_size: u16,
    }
    #[repr(C)]
    struct WaveHdr {
        lp_data: *mut u8,
        dw_buffer_length: u32,
        dw_bytes_recorded: u32,
        dw_user: usize,
        dw_flags: u32,
        dw_loops: u32,
        lp_next: *mut WaveHdr,
        reserved: usize,
    }
    #[link(name = "winmm")]
    unsafe extern "system" {
        fn waveInOpen(
            phwi: *mut isize,
            u_device_id: u32,
            pwfx: *const WaveFormatEx,
            dw_callback: usize,
            dw_instance: usize,
            fdw_open: u32,
        ) -> u32;
        fn waveInPrepareHeader(hwi: isize, pwh: *mut WaveHdr, cbwh: u32) -> u32;
        fn waveInUnprepareHeader(hwi: isize, pwh: *mut WaveHdr, cbwh: u32) -> u32;
        fn waveInAddBuffer(hwi: isize, pwh: *mut WaveHdr, cbwh: u32) -> u32;
        fn waveInStart(hwi: isize) -> u32;
        fn waveInReset(hwi: isize) -> u32;
        fn waveInClose(hwi: isize) -> u32;
    }
    const WAVE_MAPPER: u32 = u32::MAX;
    const WAVE_FORMAT_PCM: u16 = 1;
    const WHDR_DONE: u32 = 0x0000_0001;

    let (ready_tx, ready_rx) = std::sync::mpsc::channel::<bool>();
    let handle = std::thread::spawn(move || {
        let fmt = WaveFormatEx {
            w_format_tag: WAVE_FORMAT_PCM,
            n_channels: 1,
            n_samples_per_sec: SAMPLE_RATE,
            n_avg_bytes_per_sec: SAMPLE_RATE * 2,
            n_block_align: 2,
            w_bits_per_sample: 16,
            cb_size: 0,
        };
        let mut hwi: isize = 0;
        if unsafe { waveInOpen(&mut hwi, WAVE_MAPPER, &fmt, 0, 0, 0) } != 0 || hwi == 0 {
            let _ = ready_tx.send(false);
            return;
        }
        const BUF_COUNT: usize = 4;
        const BUF_BYTES: usize = CHUNK_SAMPLES * 2; // 100 ms chunks
        let mut bufs: Vec<Box<[u8]>> = (0..BUF_COUNT)
            .map(|_| vec![0u8; BUF_BYTES].into_boxed_slice())
            .collect();
        let mut hdrs: Vec<WaveHdr> = bufs
            .iter_mut()
            .map(|b| WaveHdr {
                lp_data: b.as_mut_ptr(),
                dw_buffer_length: BUF_BYTES as u32,
                dw_bytes_recorded: 0,
                dw_user: 0,
                dw_flags: 0,
                dw_loops: 0,
                lp_next: std::ptr::null_mut(),
                reserved: 0,
            })
            .collect();
        let hdr_size = std::mem::size_of::<WaveHdr>() as u32;
        for hdr in &mut hdrs {
            unsafe {
                let _ = waveInPrepareHeader(hwi, hdr, hdr_size);
                let _ = waveInAddBuffer(hwi, hdr, hdr_size);
            }
        }
        if unsafe { waveInStart(hwi) } != 0 {
            for hdr in &mut hdrs {
                unsafe {
                    let _ = waveInUnprepareHeader(hwi, hdr, hdr_size);
                }
            }
            unsafe {
                let _ = waveInClose(hwi);
            }
            let _ = ready_tx.send(false);
            return;
        }
        let _ = ready_tx.send(true);
        while !stop.load(Ordering::Acquire) {
            for hdr in &mut hdrs {
                if (hdr.dw_flags & WHDR_DONE) != 0 {
                    let n = (hdr.dw_bytes_recorded as usize) / 2;
                    if n > 0 {
                        let slice =
                            unsafe { std::slice::from_raw_parts(hdr.lp_data as *const u8, n * 2) };
                        let mut out = Vec::with_capacity(n);
                        for pair in slice.as_chunks::<2>().0 {
                            out.push(f32::from(i16::from_le_bytes(*pair)) / 32768.0);
                        }
                        if tx.send(out).is_err() {
                            stop.store(true, Ordering::Release);
                            break;
                        }
                    }
                    hdr.dw_bytes_recorded = 0;
                    hdr.dw_flags &= !WHDR_DONE;
                    unsafe {
                        let _ = waveInAddBuffer(hwi, hdr, hdr_size);
                    }
                }
            }
            std::thread::sleep(std::time::Duration::from_millis(15));
        }
        unsafe {
            let _ = waveInReset(hwi);
            for hdr in &mut hdrs {
                let _ = waveInUnprepareHeader(hwi, hdr, hdr_size);
            }
            let _ = waveInClose(hwi);
        }
    });
    if ready_rx.recv().unwrap_or(false) {
        Some(handle)
    } else {
        let _ = handle.join();
        None
    }
}

#[cfg(not(windows))]
type UnixCapture = (
    std::thread::JoinHandle<()>,
    Arc<Mutex<Option<std::process::Child>>>,
);

#[cfg(not(windows))]
fn spawn_unix_capture(
    tx: std::sync::mpsc::Sender<Vec<f32>>,
    stop: Arc<AtomicBool>,
) -> Option<UnixCapture> {
    let candidates: &[(&str, &[&str])] = &[
        (
            "pw-record",
            &["--format", "s16", "--rate", "16000", "--channels", "1", "-"],
        ),
        (
            "arecord",
            &["-f", "S16_LE", "-r", "16000", "-c", "1", "-t", "raw", "-"],
        ),
        (
            "rec",
            &[
                "-q", "-t", "raw", "-e", "signed", "-b", "16", "-r", "16000", "-c", "1", "-",
            ],
        ),
    ];
    for (prog, base_args) in candidates {
        if let Some(found) = sc_adapters::discover::find(prog) {
            let mut cmd = Command::new(&found.path);
            cmd.args(&found.prefix_args)
                .args(*base_args)
                .stdin(std::process::Stdio::null())
                .stdout(std::process::Stdio::piped())
                .stderr(std::process::Stdio::null());
            if let Ok(mut child) = cmd.spawn() {
                let stdout = child.stdout.take();
                let child_arc = Arc::new(Mutex::new(Some(child)));
                let thread = std::thread::spawn(move || {
                    use std::io::Read;
                    let Some(mut out) = stdout else { return };
                    let mut buf = [0u8; CHUNK_SAMPLES * 2];
                    let mut carry: Option<u8> = None;
                    while !stop.load(Ordering::Acquire) {
                        let Ok(n) = out.read(&mut buf) else { break };
                        if n == 0 {
                            break;
                        }
                        let mut samples = Vec::with_capacity(n / 2 + 1);
                        let mut i = 0;
                        if let Some(b0) = carry.take() {
                            samples.push(f32::from(i16::from_le_bytes([b0, buf[0]])) / 32768.0);
                            i = 1;
                        }
                        while i + 1 < n {
                            samples.push(
                                f32::from(i16::from_le_bytes([buf[i], buf[i + 1]])) / 32768.0,
                            );
                            i += 2;
                        }
                        if i < n {
                            carry = Some(buf[i]);
                        }
                        if !samples.is_empty() && tx.send(samples).is_err() {
                            break;
                        }
                    }
                });
                return Some((thread, child_arc));
            }
        }
    }
    None
}

fn transcribe_custom_cmd(wav: &Path, samples: &[f32], cmd_str: &str) -> Result<String, String> {
    let pcm: Vec<i16> = samples
        .iter()
        .map(|&s| (s.clamp(-1.0, 1.0) * 32767.0) as i16)
        .collect();
    write_pcm16_wav(wav, &pcm)?;
    let mut cmd = if cmd_str.contains("{file}") {
        let expanded = cmd_str.replace("{file}", &wav.display().to_string());
        if cfg!(windows) {
            let mut c = Command::new("cmd");
            c.args(["/C", &expanded]);
            c
        } else {
            let mut c = Command::new("sh");
            c.args(["-c", &expanded]);
            c
        }
    } else {
        let mut c = Command::new(cmd_str);
        if cmd_str.to_ascii_lowercase().contains("whisper-cli") {
            c.args(["-f", &wav.display().to_string(), "--no-timestamps"]);
        } else {
            c.arg(wav);
        }
        c
    };
    sc_adapters::process::clean_env(&mut cmd);
    sc_adapters::process::hide_console(&mut cmd);
    let out = cmd
        .output()
        .map_err(|e| format!("Could not run speech-to-text: {e}"))?;
    if !out.status.success() {
        return Err(format!(
            "Transcription failed: {}",
            String::from_utf8_lossy(&out.stderr).trim()
        ));
    }
    Ok(String::from_utf8_lossy(&out.stdout).trim().to_string())
}

/// Starts continuous real-time streaming dictation on a background thread.
/// Emits `VoiceEvent::Status`, live `VoiceEvent::Partial` updates, `VoiceEvent::Error`, and a
/// final `VoiceEvent::Stopped` with the complete transcript.
pub fn start_streaming(mut emit: impl FnMut(VoiceEvent) + Send + 'static) -> Recording {
    let stop = Arc::new(AtomicBool::new(false));
    let worker_stop = stop.clone();
    let worker = std::thread::spawn(move || {
        let custom_cmd = find_custom_stt_cmd();
        let recognizer = if custom_cmd.is_none() {
            match load_recognizer(&worker_stop, &mut emit) {
                Ok(r) => Some(r),
                Err(e) => {
                    if !worker_stop.load(Ordering::Acquire) {
                        emit(VoiceEvent::Error(e));
                    }
                    emit(VoiceEvent::Stopped(String::new()));
                    return;
                }
            }
        } else {
            None
        };

        if worker_stop.load(Ordering::Acquire) {
            emit(VoiceEvent::Stopped(String::new()));
            return;
        }

        let (tx, rx) = std::sync::mpsc::channel::<Vec<f32>>();
        let cap_stop = worker_stop.clone();
        #[cfg(windows)]
        let Some(cap_thread) = spawn_windows_wave_in(tx, cap_stop) else {
            emit(VoiceEvent::Error(
                "No microphone available or recording could not start.".into(),
            ));
            emit(VoiceEvent::Stopped(String::new()));
            return;
        };
        #[cfg(not(windows))]
        let Some((cap_thread, cap_child)) = spawn_unix_capture(tx, cap_stop) else {
            emit(VoiceEvent::Error(
                "No microphone recorder found (install PipeWire pw-record, arecord, or sox rec)."
                    .into(),
            ));
            emit(VoiceEvent::Stopped(String::new()));
            return;
        };

        emit(VoiceEvent::Status(
            "Listening — speak now (click Stop when done).".into(),
        ));

        let temp_wav = std::env::temp_dir().join(format!("sc-voice-{}.wav", uuid::Uuid::new_v4()));
        // A custom command has no known limit.
        let mut session = match &recognizer {
            Some((id, _)) => StreamingSession::for_model(*id),
            None => StreamingSession::new(),
        };
        let decode_fn = |samples: &[f32]| -> DecodeResult {
            if let Some((_, rec)) = &recognizer {
                decode_sherpa(rec, samples)
            } else if let Some(cmd) = &custom_cmd {
                DecodeResult {
                    text: transcribe_custom_cmd(&temp_wav, samples, cmd).unwrap_or_default(),
                    tokens: Vec::new(),
                    timestamps: Vec::new(),
                }
            } else {
                DecodeResult::default()
            }
        };

        while !worker_stop.load(Ordering::Acquire) {
            match rx.recv_timeout(std::time::Duration::from_millis(80)) {
                Ok(mut chunk) => {
                    // Coalesce any queued audio chunks so decoding always uses the freshest audio.
                    while let Ok(more) = rx.try_recv() {
                        chunk.extend(more);
                    }
                    let mut action = session.push_samples(&chunk);
                    loop {
                        let full = match action {
                            StreamAction::None => break,
                            StreamAction::DecodePartial => {
                                let started = Instant::now();
                                let res = decode_fn(&session.active);
                                session.set_decode_cost(started.elapsed());
                                session.apply_partial(&res)
                            }
                            StreamAction::CommitUtterance => {
                                let res = decode_fn(&session.active);
                                session.commit_active(&res.text)
                            }
                        };
                        if !worker_stop.load(Ordering::Acquire) && !full.is_empty() {
                            emit(VoiceEvent::Partial(full));
                        }
                        if action != StreamAction::CommitUtterance {
                            break;
                        }
                        // Whatever followed the pause.
                        action = session.push_samples(&[]);
                    }
                }
                Err(std::sync::mpsc::RecvTimeoutError::Timeout) => {}
                Err(std::sync::mpsc::RecvTimeoutError::Disconnected) => break,
            }
        }

        worker_stop.store(true, Ordering::Release);
        #[cfg(not(windows))]
        if let Some(mut child) = cap_child.lock().unwrap().take() {
            let _ = child.kill();
            let _ = child.wait();
        }
        let _ = cap_thread.join();
        let mut rest = Vec::new();
        while let Ok(more) = rx.try_recv() {
            rest.extend(more);
        }
        while session.push_samples(&rest) == StreamAction::CommitUtterance {
            let res = decode_fn(&session.active);
            session.commit_active(&res.text);
            rest.clear();
        }

        let final_text = if session.in_speech && !session.active.is_empty() {
            let res = decode_fn(&session.active);
            session.commit_active(&res.text)
        } else {
            session.committed
        };
        let _ = std::fs::remove_file(&temp_wav);
        emit(VoiceEvent::Stopped(final_text));
    });
    Recording {
        stop,
        worker: Some(worker),
    }
}

#[cfg(test)]
mod tests {
    #[test]
    fn model_view_follows_the_state_and_the_unsaved_choice() {
        use super::{ModelState, VoiceLanguage, model_view};
        let saved = VoiceLanguage::Auto;
        let view = model_view(ModelState::Downloading(40), saved, saved);
        assert!((view.progress - 0.4).abs() < 1e-6 && !view.failed && view.note.is_empty());
        assert!(view.size.starts_with("Download size: ") && view.size.ends_with(" MB"));
        let view = model_view(ModelState::Failed("offline".into()), saved, saved);
        assert!(view.failed && view.can_retry && view.state.contains("offline"));
        assert!(view.progress < 0.0);
        // A choice that is not saved is never fetched from here.
        let view = model_view(
            ModelState::Failed("offline".into()),
            VoiceLanguage::Swedish,
            saved,
        );
        assert!(view.failed && !view.can_retry);
        let view = model_view(ModelState::NotStarted, VoiceLanguage::English, saved);
        assert_eq!(view.note, "It is downloaded after you press Save.");
        assert!(model_view(ModelState::Ready, saved, saved).note.is_empty());
    }

    use super::*;

    /// 16 kHz mono WAV with 16-bit or float samples.
    fn read_wav(path: &Path) -> Vec<f32> {
        let bytes = std::fs::read(path).unwrap();
        let (mut at, mut format) = (12, 0);
        while at + 8 <= bytes.len() {
            let size = u32::from_le_bytes(bytes[at + 4..at + 8].try_into().unwrap()) as usize;
            let body = &bytes[at + 8..(at + 8 + size).min(bytes.len())];
            match &bytes[at..at + 4] {
                b"fmt " => format = body[0],
                b"data" if format == 3 => {
                    let samples = body.as_chunks::<4>().0.iter();
                    return samples.map(|b| f32::from_le_bytes(*b)).collect();
                }
                b"data" => {
                    let samples = body.as_chunks::<2>().0.iter();
                    return samples
                        .map(|b| f32::from(i16::from_le_bytes(*b)) / 32768.0)
                        .collect();
                }
                _ => {}
            }
            at += 8 + size + size % 2;
        }
        panic!("no audio in {}", path.display());
    }

    /// Manual: downloads the models and transcribes WAV files with them. Set
    /// `SIMPLECODING_DATA_DIR` to a scratch folder, `SC_VOICE_WAVS` to a `;` separated list of
    /// files and `SC_VOICE_MODELS` to any of `auto,sv,en`.
    #[test]
    #[ignore = "downloads hundreds of MB and needs speech recordings"]
    fn real_models() {
        assert!(std::env::var_os("SIMPLECODING_DATA_DIR").is_some());
        let wavs = std::env::var("SC_VOICE_WAVS").unwrap_or_default();
        let models = std::env::var("SC_VOICE_MODELS").unwrap_or_else(|_| "auto,sv,en".into());
        for name in models.split(',') {
            let id = ModelId::for_language(VoiceLanguage::from(name.to_string()));
            let started = Instant::now();
            let mut last = String::new();
            models::install(id.spec(), &models::models_root(), &|| false, &mut |state| {
                let label = state.label();
                let step = !label.contains('%') || label.contains("0%") || label.contains("5%");
                if label != last && step {
                    println!("{label}");
                    last = label;
                }
            })
            .unwrap();
            println!("{name}: model on disk after {:?}", started.elapsed());
            let started = Instant::now();
            let rec = create_recognizer(id, &id.dir()).unwrap();
            println!("{name}: loaded in {:?}", started.elapsed());
            for wav in wavs.split(';').filter(|w| !w.is_empty()) {
                let samples = read_wav(Path::new(wav));
                let seconds = samples.len() as f32 / SAMPLE_RATE as f32;
                let started = Instant::now();
                let res = decode_sherpa(&rec, &samples);
                let whole = started.elapsed().as_secs_f32();
                let started = Instant::now();
                decode_sherpa(
                    &rec,
                    &samples[..samples.len().min(SAMPLE_RATE as usize * 2)],
                );
                let short = started.elapsed().as_secs_f32();
                println!(
                    "{name}: {wav}\n  {seconds:.1}s audio, {whole:.2}s decode (first 2 s: {short:.2}s), {} timestamps / {} tokens\n  {}",
                    res.timestamps.len(),
                    res.tokens.len(),
                    res.text
                );
                // The same audio through the streaming pipeline, in 100 ms pieces.
                let mut session = StreamingSession::for_model(id);
                let mut partials = 0;
                let silence = vec![0.0; SAMPLE_RATE as usize];
                for chunk in samples.chunks(CHUNK_SAMPLES).chain([&silence[..]]) {
                    match session.push_samples(chunk) {
                        StreamAction::None => {}
                        StreamAction::DecodePartial => {
                            let started = Instant::now();
                            let res = decode_sherpa(&rec, &session.active);
                            session.set_decode_cost(started.elapsed());
                            session.apply_partial(&res);
                            partials += 1;
                        }
                        StreamAction::CommitUtterance => {
                            let res = decode_sherpa(&rec, &session.active);
                            session.commit_active(&res.text);
                        }
                    }
                }
                println!("  streamed ({partials} partials): {}", session.committed);
            }
        }
    }

    #[test]
    fn writes_valid_pcm16_wav_header() {
        let path = std::env::temp_dir().join(format!("sc-wav-test-{}.wav", uuid::Uuid::new_v4()));
        let samples = vec![0i16, 1000, -1000, 500];
        write_pcm16_wav(&path, &samples).unwrap();
        let bytes = std::fs::read(&path).unwrap();
        let _ = std::fs::remove_file(&path);
        assert_eq!(&bytes[0..4], b"RIFF");
        assert_eq!(&bytes[8..12], b"WAVE");
        assert_eq!(&bytes[12..16], b"fmt ");
        assert_eq!(bytes.len(), 44 + samples.len() * 2);
        assert_eq!(
            u32::from_le_bytes(bytes[24..28].try_into().unwrap()),
            SAMPLE_RATE
        );
        assert_eq!(
            u32::from_le_bytes(bytes[40..44].try_into().unwrap()),
            (samples.len() * 2) as u32
        );
    }

    #[test]
    fn join_voice_text_preserves_existing_prefix() {
        assert_eq!(join_voice_text("", "Hej världen"), "Hej världen");
        assert_eq!(join_voice_text("Draft", "Hej"), "Draft Hej");
        assert_eq!(join_voice_text("Draft ", "Hej"), "Draft Hej");
        assert_eq!(join_voice_text("Draft\n", "Hej"), "Draft\nHej");
        assert_eq!(join_voice_text("Draft", "   "), "Draft");
    }

    #[test]
    fn vad_commits_on_pause_and_keeps_recording() {
        let mut s = StreamingSession::new();
        let silence = vec![0.0f32; CHUNK_SAMPLES];
        let speech = vec![0.15f32; CHUNK_SAMPLES];

        // Initial silence triggers nothing.
        assert_eq!(s.push_samples(&silence), StreamAction::None);
        assert!(!s.in_speech);

        // 500 ms speech -> enters speech and asks for partial decode.
        for _ in 0..3 {
            let _ = s.push_samples(&speech);
        }
        assert!(s.in_speech);
        assert_eq!(s.push_samples(&speech), StreamAction::DecodePartial);

        // 800 ms silence -> commits utterance cleanly and resets active buffer for next sentence.
        let mut committed = false;
        for _ in 0..10 {
            if s.push_samples(&silence) == StreamAction::CommitUtterance {
                committed = true;
                break;
            }
        }
        assert!(committed);
        let text = s.commit_active("Hej på dig.");
        assert_eq!(text, "Hej på dig.");
        assert!(!s.in_speech);
        assert!(s.active.is_empty());

        // Next utterance appends seamlessly.
        for _ in 0..4 {
            let _ = s.push_samples(&speech);
        }
        assert!(s.in_speech);
        let text = s.commit_active("Hur mår du?");
        assert_eq!(text, "Hej på dig. Hur mår du?");
    }

    #[test]
    fn speech_after_a_pause_in_the_same_chunk_is_kept() {
        let mut s = StreamingSession::new();
        let speech = vec![0.15f32; SAMPLE_RATE as usize];
        let mut chunk = speech.clone();
        chunk.extend(vec![0.0f32; SAMPLE_RATE as usize]);
        chunk.extend(&speech);
        assert_eq!(s.push_samples(&chunk), StreamAction::CommitUtterance);
        s.commit_active("First.");
        assert_eq!(s.push_samples(&[]), StreamAction::DecodePartial);
        assert!(s.active.len() >= SAMPLE_RATE as usize);
    }

    #[test]
    fn a_slow_model_is_asked_less_often() {
        let mut s = StreamingSession::new();
        let speech = vec![0.15f32; CHUNK_SAMPLES * 5];
        assert_eq!(s.push_samples(&speech), StreamAction::DecodePartial);
        s.set_decode_cost(Duration::from_secs(1));
        s.apply_partial(&DecodeResult::default());
        assert_eq!(s.push_samples(&speech), StreamAction::None);
    }

    #[test]
    fn untimed_text_is_committed_whole_before_the_model_limit() {
        let mut s = StreamingSession::new();
        s.in_speech = true;
        s.active = vec![0.1f32; (SAMPLE_RATE as usize) * 26];
        let res = DecodeResult {
            text: "one two three".into(),
            ..Default::default()
        };
        assert_eq!(s.apply_partial(&res), "one two three");
        assert_eq!(s.committed, "one two three");
        assert!(s.active.is_empty());
    }

    #[test]
    fn a_whisper_utterance_is_cut_before_thirty_seconds_without_losing_audio() {
        let second = SAMPLE_RATE as usize;
        // Every sample is its own, so that loss and repetition both show.
        let audio: Vec<f32> = (0..second * 70).map(|i| 0.1 + i as f32 * 1e-7).collect();
        for id in [ModelId::Swedish, ModelId::English] {
            let mut s = StreamingSession::for_model(id);
            let mut decoded = Vec::new();
            // One large chunk: the cap holds whatever the spacing of the decodes.
            let mut action = s.push_samples(&audio);
            while action == StreamAction::CommitUtterance {
                assert!(s.active.len() <= WHISPER_CAP_SAMPLES);
                decoded.extend_from_slice(&s.active);
                s.commit_active("part");
                action = s.push_samples(&[]);
            }
            decoded.extend_from_slice(&s.active);
            assert_eq!(s.committed, "part part");
            assert!(decoded == audio, "{id:?}");
        }
        // Parakeet takes longer buffers.
        let mut s = StreamingSession::for_model(ModelId::Parakeet);
        assert_eq!(s.push_samples(&audio), StreamAction::DecodePartial);
    }

    #[test]
    fn local_agreement_trims_active_window_over_ten_seconds() {
        let mut s = StreamingSession::new();
        s.in_speech = true;
        s.active = vec![0.1f32; (SAMPLE_RATE as usize) * 11];

        let words_a = DecodeResult {
            text: "one two three four five six seven".into(),
            tokens: vec![
                "▁one".into(),
                "▁two".into(),
                "▁three".into(),
                "▁four".into(),
                "▁five".into(),
                "▁six".into(),
                "▁seven".into(),
            ],
            timestamps: vec![0.5, 1.5, 3.0, 4.5, 6.0, 7.5, 9.0],
        };
        let _ = s.apply_partial(&words_a);
        assert!(s.committed.is_empty());

        let words_b = DecodeResult {
            text: "one two three four five six seven eight".into(),
            tokens: vec![
                "▁one".into(),
                "▁two".into(),
                "▁three".into(),
                "▁four".into(),
                "▁five".into(),
                "▁six".into(),
                "▁seven".into(),
                "▁eight".into(),
            ],
            timestamps: vec![0.5, 1.5, 3.0, 4.5, 6.0, 7.5, 9.0, 10.0],
        };
        let full = s.apply_partial(&words_b);
        assert_eq!(full, "one two three four five six seven eight");
        assert_eq!(s.committed, "one two three four five");
        assert!(s.active.len() < (SAMPLE_RATE as usize) * 11);
    }
}
