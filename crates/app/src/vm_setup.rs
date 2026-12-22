use sc_core::config::RemoteTarget;
use std::process::Command;

pub fn aliases(config: &str) -> Vec<String> {
    let mut names = Vec::new();
    for line in config.lines() {
        let mut words = line
            .split('#')
            .next()
            .unwrap()
            .split(|c: char| c.is_whitespace() || c == '=')
            .filter(|s| !s.is_empty());
        if words.next().is_some_and(|s| s.eq_ignore_ascii_case("host")) {
            for name in words {
                let name = name.trim_matches('"');
                if !name.contains(['*', '?', '!', '[']) && !name.is_empty() {
                    names.push(name.to_owned());
                }
            }
        }
    }
    names.sort();
    names.dedup();
    names
}

pub fn command(t: &RemoteTarget) -> Result<Command, String> {
    if t.ssh_host.is_empty()
        || t.ssh_host.starts_with('-')
        || t.ssh_host.contains(char::is_whitespace)
    {
        return Err("Enter an SSH alias or user@host.".into());
    }
    let mut cmd = Command::new("ssh");
    if let Some(key) = &t.identity_file {
        cmd.arg("-i").arg(key);
    }
    sc_adapters::process::hide_console(&mut cmd);
    Ok(cmd)
}

/// Det enda som inloggningsskalet tolkar. Skrivet så att sh, zsh, fish och csh läser det
/// likadant: enkla citattecken utan radbrytning, `\` eller `!`. Skriptet kommer på stdin,
/// så det syns inte heller i processlistan. Det läses klart innan något körs, så att inget
/// program i skriptet kan äta upp resten.
const RUN_STDIN: &str = r#"/bin/sh -c 'eval "$(cat)"'"#;

/// Kör ett POSIX-skript på VM:en, vilket inloggningsskal användaren än har.
pub fn ssh(t: &RemoteTarget, script: &str) -> Result<String, String> {
    let mut cmd = command(t)?;
    cmd.args([
        "-o",
        "BatchMode=yes",
        "-o",
        "ConnectTimeout=8",
        "--",
        &t.ssh_host,
        RUN_STDIN,
    ]);
    let out = with_stdin(cmd, script).map_err(|e| format!("Cannot start SSH: {e}"))?;
    if !out.status.success() {
        return Err(format!(
            "SSH failed ({}): {}",
            out.status,
            String::from_utf8_lossy(&out.stderr).trim()
        ));
    }
    String::from_utf8(out.stdout).map_err(|_| "Expected UTF-8 output from SSH.".into())
}

fn with_stdin(mut cmd: Command, text: &str) -> std::io::Result<std::process::Output> {
    use std::{io::Write, process::Stdio};
    let mut child = cmd
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()?;
    let pipe = child.stdin.take();
    std::thread::scope(|s| {
        // Egen tråd: ssh kan skriva mycket på stderr innan det läser. Bryts anslutningen
        // säger slutstatusen och stderr mer än skrivfelet.
        s.spawn(move || pipe.map(|mut p| p.write_all(text.as_bytes())));
        child.wait_with_output()
    })
}

pub fn folders(t: &RemoteTarget, path: &str) -> Result<(String, Vec<String>), String> {
    list_folders(path, |script| ssh(t, script))
}

fn list_folders(
    path: &str,
    run: impl FnOnce(&str) -> Result<String, String>,
) -> Result<(String, Vec<String>), String> {
    let dir = if path.is_empty() {
        "\"$HOME\"".into()
    } else {
        format!("'{}'", path.replace('\'', "'\"'\"'"))
    };
    let output = run(&format!(
        r#"CDPATH=; cd {dir} && printf '%s\0' "$PWD" && find . -mindepth 1 -maxdepth 1 -type d -print0"#
    ))?;
    let mut entries = output.split_terminator('\0');
    let cwd = entries
        .next()
        .filter(|s| s.starts_with('/'))
        .ok_or("Invalid folder response.")?;
    let mut names = entries
        .filter_map(|s| s.strip_prefix("./").map(String::from))
        .collect::<Vec<_>>();
    names.sort();
    Ok((cwd.into(), names))
}

pub fn install(
    port: u16,
    sync_port: u16,
    mut run: impl FnMut(&str) -> Result<String, String>,
) -> Result<String, String> {
    if port == 0 || sync_port == 0 || port == sync_port {
        return Err("Use different, nonzero ports for the daemon and sync server.".into());
    }
    let arch = match run("uname -m")?.trim() {
        "x86_64" => "x64",
        "aarch64" | "arm64" => "arm64",
        other => return Err(format!("Unsupported architecture: {other}")),
    };
    // En Windows-checkout med core.autocrlf ger CRLF, som bash på VM:en inte tål.
    let script = include_str!("install.sh")
        .replace('\r', "")
        .replace("@ARCH@", arch)
        .replace("@SYNC_PORT@", &sync_port.to_string())
        .replace("@PORT@", &port.to_string());
    let token = run(&script)?;
    let token = token.trim();
    if token.len() != 64 || !token.bytes().all(|c| c.is_ascii_hexdigit()) {
        return Err("Invalid installation response.".into());
    }
    Ok(token.into())
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn config_hosts() {
        assert_eq!(
            aliases("Host * build dev? !skip # abc\nhOSt=lab build\n HostName example"),
            ["build", "lab"]
        );
    }
    #[cfg(unix)]
    #[test]
    fn scripts_run_under_sh_whatever_the_login_shell_is() {
        // Tecken som fish eller csh tolkar inom enkla citattecken.
        assert!(!RUN_STDIN.contains(['\\', '!', '\n']));
        let mut tested = 0;
        for shell in ["sh", "bash", "dash", "zsh", "fish", "csh", "tcsh"] {
            let run = |script: &str| {
                let mut cmd = Command::new(shell);
                cmd.args(["-c", RUN_STDIN]);
                with_stdin(cmd, script)
            };
            let script = r#"set -eu
list="a b"
n=0; for x in $list; do n=$((n+1)); done
cat
printf '%s|%s\n' "$n" 'it'"'"'s \ !'
tr '\0' ' ' < /proc/$$/cmdline 2>/dev/null | grep -c SECRET || true
exit 3 # SECRET
"#;
            let Ok(out) = run(script) else { continue };
            tested += 1;
            assert_eq!(out.status.code(), Some(3), "{shell}");
            assert_eq!(
                String::from_utf8(out.stdout).unwrap(),
                "2|it's \\ !\n0\n",
                "{shell}"
            );
        }
        assert!(tested >= 1);
        // Mer än en pipe rymmer, åt båda hållen.
        let mut cmd = Command::new("sh");
        cmd.args(["-c", RUN_STDIN]);
        let big = format!("printf %s '{}'", "x".repeat(300_000));
        assert_eq!(with_stdin(cmd, &big).unwrap().stdout.len(), 300_000);
    }

    #[test]
    fn browse_quoted_folder() {
        let (cwd, names) = list_folders("/home/dev's files", |script| {
            assert!(script.contains(r#"cd '/home/dev'"'"'s files'"#));
            Ok("/home/dev's files\0./two words\0./src\0".into())
        })
        .unwrap();
        assert_eq!(cwd, "/home/dev's files");
        assert_eq!(names, ["src", "two words"]);
        assert!(list_folders("", |_| Err("SSH unavailable".into())).is_err());
    }

    #[test]
    fn fake_install() {
        for (cpu, asset) in [("x86_64", "x64"), ("aarch64", "arm64")] {
            let token = install(9000, 9001, |s| {
                if s == "uname -m" {
                    return Ok(cpu.into());
                }
                assert!(s.contains(&format!("simplecoding-vm-linux-{asset}.tar.gz")));
                assert!(s.contains("127.0.0.1:9000"));
                assert!(s.contains("127.0.0.1:9001"));
                assert!(s.contains("simplecoding-daemon simplecoding-server"));
                assert!(!s.contains('\r'));
                Ok("a".repeat(64))
            })
            .unwrap();
            assert_eq!(token.len(), 64);
        }
        assert!(install(7879, 7878, |_| Ok("unknown".into())).is_err());
    }

    #[cfg(target_os = "linux")]
    #[test]
    fn install_and_update_existing_services() {
        use std::{fs, os::unix::fs::PermissionsExt};
        let tmp = tempfile::tempdir().unwrap();
        let home = tmp.path();
        let stub = |cmd: &str, body: &str| {
            let path = home.join(cmd);
            fs::write(&path, format!("#!/bin/sh\n{body}\n")).unwrap();
            fs::set_permissions(path, fs::Permissions::from_mode(0o700)).unwrap();
        };
        stub("curl", r#"cp "$HOME/release" "$6""#);
        stub("systemctl", r#"echo "$*" >> "$HOME/calls""#);
        for cmd in ["loginctl", "sleep", "nohup", "pkill", "pgrep"] {
            stub(cmd, "exit 0");
        }
        let release = |version| {
            fs::write(home.join("simplecoding-daemon"), "daemon").unwrap();
            fs::write(home.join("simplecoding-server"), version).unwrap();
            assert!(
                Command::new("tar")
                    .current_dir(home)
                    .args([
                        "-czf",
                        "release",
                        "simplecoding-daemon",
                        "simplecoding-server"
                    ])
                    .status()
                    .unwrap()
                    .success()
            );
        };
        let run = || {
            install(9010, 9011, |script| {
                if script == "uname -m" {
                    return Ok("aarch64".into());
                }
                let out = Command::new("sh")
                    .args(["-c", script])
                    .env_clear()
                    .env("HOME", home)
                    .env("TMPDIR", home)
                    .env("USER", "fake")
                    .env("PATH", format!("{}:/usr/bin:/bin", home.display()))
                    .output()
                    .unwrap();
                if !out.status.success() {
                    return Err(String::from_utf8_lossy(&out.stderr).into_owned());
                }
                Ok(String::from_utf8(out.stdout).unwrap())
            })
        };
        release("first");
        let token = run().unwrap();
        let envfile = home.join(".config/simplecoding/server.env");
        assert_eq!(
            fs::metadata(&envfile).unwrap().permissions().mode() & 0o777,
            0o600
        );
        assert_eq!(
            fs::read_to_string(&envfile).unwrap(),
            format!(
                "SIMPLECODING_TOKEN={token}\nSIMPLECODING_LISTEN=127.0.0.1:9011\nSIMPLECODING_DB={}/.local/share/simplecoding-server/sync.db\n",
                home.display()
            )
        );
        let unit = home.join(".config/systemd/user/simplecoding-server.service");
        assert!(
            fs::read_to_string(&unit)
                .unwrap()
                .contains("EnvironmentFile=%h/.config/simplecoding/server.env")
        );
        assert!(fs::read_to_string(&unit).unwrap().contains("UMask=0077"));
        let data = home.join(".local/share/simplecoding-server");
        assert_eq!(
            fs::metadata(&data).unwrap().permissions().mode() & 0o777,
            0o700
        );
        fs::write(&unit, "# hand-written").unwrap();
        let db = home.join(".local/share/simplecoding-server/sync.db");
        fs::write(&db, "history").unwrap();
        let calls = home.join("calls");
        fs::write(&calls, "").unwrap();
        assert_eq!(run().unwrap(), token);
        assert!(!fs::read_to_string(&calls).unwrap().contains("restart"));
        release("second");
        assert_eq!(run().unwrap(), token);
        assert_eq!(
            fs::read_to_string(home.join(".local/bin/simplecoding-server")).unwrap(),
            "second"
        );
        assert_eq!(fs::read_to_string(&unit).unwrap(), "# hand-written");
        assert_eq!(fs::read_to_string(db).unwrap(), "history");
        let log = fs::read_to_string(calls).unwrap();
        assert!(log.contains("restart simplecoding-server.service"));
        assert!(!log.contains("restart simplecoding-daemon.service"));
        fs::remove_file(envfile).unwrap();
        assert!(run().unwrap_err().contains("Partial installation"));
    }
}
