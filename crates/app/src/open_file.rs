//! Öppnar en lokal fil i systemets standardprogram, utan att någonsin köra den.

use std::path::Path;

/// Filtyper vars standardåtgärd är att köra, installera eller montera något.
const RUNS: &[&str] = &[
    // Windows
    "ahk",
    "appinstaller",
    "application",
    "appref-ms",
    "appx",
    "appxbundle",
    "au3",
    "bat",
    "chm",
    "cmd",
    "com",
    "cpl",
    "diagcab",
    "exe",
    "gadget",
    "hlp",
    "hta",
    "inf",
    "jar",
    "js",
    "jse",
    "library-ms",
    "lnk",
    "msc",
    "msi",
    "msix",
    "msixbundle",
    "msp",
    "msu",
    "pif",
    "ps1",
    "ps1xml",
    "psm1",
    "reg",
    "scf",
    "scr",
    "sct",
    "settingcontent-ms",
    "url",
    "vb",
    "vbe",
    "vbs",
    "website",
    "ws",
    "wsc",
    "wsf",
    "wsh",
    "xll",
    // Linux och macOS
    "app",
    "appimage",
    "bash",
    "bin",
    "command",
    "csh",
    "deb",
    "desktop",
    "dmg",
    "fish",
    "flatpakref",
    "img",
    "iso",
    "ksh",
    "out",
    "pkg",
    "rpm",
    "run",
    "sh",
    "tool",
    "vhd",
    "vhdx",
    "webloc",
    "zsh",
];

/// Tolkas av ett installerat program som Windows oftast startar vid dubbelklick.
const RUNS_ON_WINDOWS: &[&str] = &["lua", "php", "pl", "py", "pyw", "pyz", "rb", "tcl"];

fn extension(path: &Path) -> String {
    let name = path.file_name().unwrap_or_default().to_string_lossy();
    // Windows bortser från punkter och blanksteg sist i namnet: "x.exe. " är "x.exe".
    let name = name.trim_end_matches(['.', ' ']);
    name.rsplit_once('.')
        .map(|(_, ext)| ext.to_lowercase())
        .unwrap_or_default()
}

fn has_run_extension(path: &Path) -> bool {
    let ext = extension(path);
    RUNS.contains(&ext.as_str()) || cfg!(windows) && RUNS_ON_WINDOWS.contains(&ext.as_str())
}

#[cfg(unix)]
fn has_run_bit(path: &Path) -> bool {
    use std::os::unix::fs::PermissionsExt;
    std::fs::metadata(path).is_ok_and(|m| m.is_file() && m.permissions().mode() & 0o111 != 0)
}

#[cfg(not(unix))]
fn has_run_bit(_path: &Path) -> bool {
    false
}

/// Om filen ska visas i filhanteraren i stället för att öppnas. Länkar följs: det är
/// målet som öppnas.
pub fn runs_when_opened(path: &Path) -> bool {
    let target = path.canonicalize().unwrap_or_else(|_| path.to_path_buf());
    has_run_extension(path) || has_run_extension(&target) || has_run_bit(&target)
}

#[derive(Debug, PartialEq, Eq)]
pub enum Opened {
    Opened,
    /// Visades i filhanteraren, eftersom filen skulle ha körts.
    Revealed,
}

/// Öppnar en fil eller mapp som finns. Filer som skulle köras visas i filhanteraren.
pub fn open_local(path: &Path) -> std::io::Result<Opened> {
    let reveal = path.is_file() && runs_when_opened(path);
    spawn_os_open(&path.display().to_string(), reveal)?;
    Ok(if reveal {
        Opened::Revealed
    } else {
        Opened::Opened
    })
}

/// Explorer förstår inte `\\?\`-formen som `canonicalize` ger, och vill ha bakstreck.
#[cfg_attr(not(windows), allow(dead_code))]
fn explorer_path(path: &str) -> String {
    let path = path.replace('/', "\\");
    match path.strip_prefix(r"\\?\UNC\") {
        Some(share) => format!(r"\\{share}"),
        None => path.strip_prefix(r"\\?\").unwrap_or(&path).to_string(),
    }
}

pub fn spawn_os_open(target: &str, reveal_only: bool) -> std::io::Result<()> {
    #[cfg(windows)]
    let mut cmd = {
        use std::os::windows::process::CommandExt;
        let mut c = std::process::Command::new("explorer");
        if ["http://", "https://", "mailto:"]
            .iter()
            .any(|scheme| target.to_ascii_lowercase().starts_with(scheme))
        {
            c.arg(target);
        } else {
            // Explorer delar ociterade argument vid komman. Ett Windowsnamn kan inte
            // innehålla citattecken.
            let path = explorer_path(target).replace('"', "");
            let select = if reveal_only { "/select," } else { "" };
            c.raw_arg(format!("{select}\"{path}\""));
        }
        c
    };
    #[cfg(not(windows))]
    let mut cmd = if cfg!(target_os = "macos") {
        let mut c = std::process::Command::new("open");
        if reveal_only {
            c.arg("-R");
        }
        c.arg(target);
        c
    } else {
        let mut c = std::process::Command::new("xdg-open");
        let folder = Path::new(target).parent().filter(|_| reveal_only);
        match folder {
            Some(folder) => c.arg(folder),
            None => c.arg(target),
        };
        c
    };
    sc_adapters::process::clean_env(&mut cmd);
    sc_adapters::process::hide_console(&mut cmd);
    cmd.spawn().map(|_| ())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn files_that_would_run_are_never_opened() {
        for name in [
            "a.exe",
            "a.BAT",
            "a.cmd",
            "a.ps1",
            "a.sh",
            "a.vbs",
            "a.js",
            "a.lnk",
            "a.desktop",
            "a.msi",
            "a.scr",
            "a.hta",
            "a.jar",
            "a.url",
            "a.reg",
            "a.AppImage",
            "a.command",
            "notes.txt.exe",
            "a.exe.",
            "a.exe ",
            "a.txt:b.exe",
            "dir/.sh",
        ] {
            assert!(runs_when_opened(Path::new(name)), "{name}");
        }
        for name in [
            "a.rs",
            "a.md",
            "a.txt",
            "a.json",
            "a.ts",
            "a.png",
            "a.html",
            "Makefile",
            "a.exe.txt",
            "Cargo.lock",
            ".gitignore",
        ] {
            assert!(!runs_when_opened(Path::new(name)), "{name}");
        }
        assert_eq!(runs_when_opened(Path::new("tool.py")), cfg!(windows));
    }

    #[cfg(unix)]
    #[test]
    fn links_and_executable_files_are_never_opened() {
        use std::os::unix::fs::PermissionsExt;
        let dir = tempfile::tempdir().unwrap();
        let script = dir.path().join("script");
        std::fs::write(&script, "#!/bin/sh\n").unwrap();
        assert!(!runs_when_opened(&script));
        std::fs::set_permissions(&script, std::fs::Permissions::from_mode(0o755)).unwrap();
        assert!(runs_when_opened(&script));
        let link = dir.path().join("readme.txt");
        std::os::unix::fs::symlink(&script, &link).unwrap();
        assert!(runs_when_opened(&link));
    }

    #[test]
    fn explorer_gets_a_plain_windows_path() {
        assert_eq!(explorer_path(r"\\?\C:\a b\x,y.txt"), r"C:\a b\x,y.txt");
        assert_eq!(explorer_path(r"\\?\UNC\srv\share\f"), r"\\srv\share\f");
        assert_eq!(explorer_path("C:/a/b.rs"), r"C:\a\b.rs");
    }
}
