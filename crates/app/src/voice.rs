//! Voice-to-text input helper for desktop.
//!
//! - If `SIMPLECODING_STT_CMD` is configured (or `whisper-cli` / `whisper` is installed alongside
//!   an audio recorder), records a temporary WAV file and transcribes it on stop.
//! - On Windows without a local STT binary, triggers native Windows Voice Typing (`Win+H`)
//!   directly into the focused chat input box (zero setup, works in Swedish & English).

use std::path::{Path, PathBuf};
use std::process::Command;

pub struct Recording {
    #[cfg(not(windows))]
    child: std::process::Child,
    wav: PathBuf,
    stt_cmd: Option<String>,
}

pub enum StartResult {
    Recording(Recording),
    #[cfg_attr(not(windows), allow(dead_code))]
    NativeTriggered(&'static str),
    Unavailable(String),
}

fn find_whisper() -> Option<String> {
    if let Ok(custom) = std::env::var("SIMPLECODING_STT_CMD")
        && !custom.trim().is_empty()
    {
        return Some(custom);
    }
    for bin in ["whisper-cli", "whisper"] {
        if let Some(p) = sc_adapters::discover::find(bin) {
            return Some(p.path.display().to_string());
        }
    }
    None
}

#[cfg(windows)]
fn trigger_windows_voice_typing() -> bool {
    #[repr(C)]
    #[derive(Clone, Copy)]
    struct KeybdInput {
        w_vk: u16,
        w_scan: u16,
        dw_flags: u32,
        time: u32,
        dw_extra_info: usize,
    }
    #[repr(C)]
    #[derive(Clone, Copy)]
    union InputUnion {
        ki: KeybdInput,
        _pad: [u64; 4],
    }
    #[repr(C)]
    #[derive(Clone, Copy)]
    struct Input {
        kind: u32,
        u: InputUnion,
    }
    const INPUT_KEYBOARD: u32 = 1;
    const KEYEVENTF_KEYUP: u32 = 0x0002;
    const VK_LWIN: u16 = 0x5B;
    const VK_H: u16 = 0x48;

    #[link(name = "user32")]
    unsafe extern "system" {
        fn SendInput(count: u32, inputs: *const Input, size: i32) -> u32;
    }

    let key = |vk: u16, flags: u32| Input {
        kind: INPUT_KEYBOARD,
        u: InputUnion {
            ki: KeybdInput {
                w_vk: vk,
                w_scan: 0,
                dw_flags: flags,
                time: 0,
                dw_extra_info: 0,
            },
        },
    };
    let seq = [
        key(VK_LWIN, 0),
        key(VK_H, 0),
        key(VK_H, KEYEVENTF_KEYUP),
        key(VK_LWIN, KEYEVENTF_KEYUP),
    ];
    let sent = unsafe {
        SendInput(
            seq.len() as u32,
            seq.as_ptr(),
            std::mem::size_of::<Input>() as i32,
        )
    };
    sent == seq.len() as u32
}

#[cfg(windows)]
fn mci_send(cmd: &str) -> Result<(), String> {
    #[link(name = "winmm")]
    unsafe extern "system" {
        fn mciSendStringW(cmd: *const u16, ret: *mut u16, ret_len: u32, cb: usize) -> u32;
    }
    let wide: Vec<u16> = cmd.encode_utf16().chain(std::iter::once(0)).collect();
    let code = unsafe { mciSendStringW(wide.as_ptr(), std::ptr::null_mut(), 0, 0) };
    if code == 0 {
        Ok(())
    } else {
        Err(format!("Microphone error ({code})"))
    }
}

pub fn start() -> StartResult {
    let stt = find_whisper();
    if let Some(stt_cmd) = stt {
        let wav = std::env::temp_dir().join(format!("sc-voice-{}.wav", uuid::Uuid::new_v4()));
        #[cfg(windows)]
        {
            if mci_send("open new type waveaudio alias scvoice").is_ok()
                && mci_send(
                    "set scvoice time format ms bitspersample 16 channels 1 samplespersec 16000",
                )
                .is_ok()
                && mci_send("record scvoice").is_ok()
            {
                return StartResult::Recording(Recording {
                    wav,
                    stt_cmd: Some(stt_cmd),
                });
            }
            let _ = mci_send("close scvoice");
        }
        #[cfg(not(windows))]
        {
            let candidates: &[(&str, &[&str])] = &[
                ("arecord", &["-f", "S16_LE", "-r", "16000", "-c", "1"]),
                ("rec", &["-r", "16000", "-c", "1"]),
                ("pw-record", &["--rate", "16000", "--channels", "1"]),
            ];
            for (prog, base_args) in candidates {
                if let Some(found) = sc_adapters::discover::find(prog) {
                    let mut cmd = Command::new(&found.path);
                    cmd.args(&found.prefix_args)
                        .args(*base_args)
                        .arg(&wav)
                        .stdin(std::process::Stdio::null())
                        .stdout(std::process::Stdio::null())
                        .stderr(std::process::Stdio::null());
                    if let Ok(child) = cmd.spawn() {
                        return StartResult::Recording(Recording {
                            child,
                            wav,
                            stt_cmd: Some(stt_cmd),
                        });
                    }
                }
            }
        }
    }
    #[cfg(windows)]
    {
        if trigger_windows_voice_typing() {
            return StartResult::NativeTriggered("Windows Voice Typing active — speak now.");
        }
    }
    StartResult::Unavailable(
        "Install whisper-cli (with a microphone recorder) or set SIMPLECODING_STT_CMD.".into(),
    )
}

pub fn stop_and_transcribe(
    #[cfg_attr(windows, allow(unused_mut))] mut rec: Recording,
) -> Result<String, String> {
    #[cfg(windows)]
    {
        let _ = mci_send("stop scvoice");
        let save_cmd = format!("save scvoice \"{}\"", rec.wav.display());
        let saved = mci_send(&save_cmd);
        let _ = mci_send("close scvoice");
        saved?;
    }
    #[cfg(not(windows))]
    {
        let _ = rec.child.kill();
        let _ = rec.child.wait();
    }
    let result = transcribe(&rec.wav, rec.stt_cmd.as_deref());
    let _ = std::fs::remove_file(&rec.wav);
    result
}

fn transcribe(wav: &Path, stt_cmd: Option<&str>) -> Result<String, String> {
    let cmd_str = stt_cmd.ok_or("No speech-to-text command configured")?;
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
    let text = String::from_utf8_lossy(&out.stdout).trim().to_string();
    if text.is_empty() {
        Err("No speech detected.".into())
    } else {
        Ok(text)
    }
}
