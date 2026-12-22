//! Parkopplade telefoner på VM:en: lista, ta bort och byt token. Nycklarna läggs dit av
//! `pair_phone`.
// Knapparna i Settings kommer i ett senare steg.
#![allow(dead_code)]

use crate::pair_phone::field;
use crate::vm_setup;
use sc_core::config::RemoteTarget;
use ssh_key::{HashAlg, PublicKey};

const PREFIX: &str = "simplecoding-phone-";
const LIST: &str = r#"set -eu
keys="$HOME/.ssh/authorized_keys"
[ ! -e "$keys" ] || LC_ALL=C sed -n '/simplecoding-phone-/p' "$keys""#;

#[derive(Debug, Clone, PartialEq)]
pub struct Phone {
    pub comment: String,
    /// `2026-12-22 14:05` (UTC), eller bara datumet för äldre nycklar.
    pub created: Option<String>,
    /// Åtta tecken att visa. Samma som slutet av kommentaren för nyare nycklar.
    pub short: String,
    /// Hela fingeravtrycket (`SHA256:…`). Det är det som `revoke` vill ha.
    pub fingerprint: String,
    key: String,
}

#[derive(Debug, Clone, PartialEq)]
pub struct NewToken {
    /// Spara i `RemoteTarget::token`, som efter en installation.
    pub token: String,
    /// `false`: tjänsterna på VM:en måste startas om för hand innan den nya token gäller.
    pub restarted: bool,
}

fn created(comment: &str) -> Option<String> {
    let text = comment.strip_prefix(PREFIX)?;
    let digits = |s: &str, shape: &str| {
        s.len() == shape.len()
            && s.bytes().zip(shape.bytes()).all(|(b, x)| match x {
                b'0' => b.is_ascii_digit(),
                x => b == x,
            })
    };
    let date = text.get(..10).filter(|d| digits(d, "0000-00-00"))?;
    match text.get(10..16).filter(|t| digits(t, "T00-00")) {
        Some(time) => Some(format!("{date} {}", time[1..].replace('-', ":"))),
        None => Some(date.into()),
    }
}

/// Samma villkor som `revoke_phone.sh`: nyckeln följs av kommentaren och inget mer.
fn phone(line: &str) -> Option<Phone> {
    let words: Vec<_> = line.split_ascii_whitespace().collect();
    let [.., kind @ "ssh-ed25519", key, comment] = words.as_slice() else {
        return None;
    };
    if words[0].starts_with('#') || !comment.starts_with(PREFIX) {
        return None;
    }
    let print = PublicKey::from_openssh(&format!("{kind} {key}"))
        .ok()?
        .fingerprint(HashAlg::Sha256);
    Some(Phone {
        comment: comment.to_string(),
        created: created(comment),
        short: print.as_bytes()[..4]
            .iter()
            .map(|b| format!("{b:02x}"))
            .collect(),
        fingerprint: print.to_string(),
        key: key.to_string(),
    })
}

fn list_with(run: impl FnOnce(&str) -> Result<String, String>) -> Result<Vec<Phone>, String> {
    Ok(run(LIST)?.lines().filter_map(phone).collect())
}

fn flag(output: &str, prefix: &str) -> Result<bool, String> {
    match field(output, prefix)? {
        "1" => Ok(true),
        "0" => Ok(false),
        _ => Err("Invalid response from VM.".into()),
    }
}

fn revoke_with(
    fingerprint: &str,
    mut run: impl FnMut(&str) -> Result<String, String>,
) -> Result<bool, String> {
    let phones = list_with(&mut run)?;
    let mut found = phones.iter().filter(|p| p.fingerprint == fingerprint);
    let (Some(phone), None) = (found.next(), found.next()) else {
        return Err("The phone's key does not match exactly one phone line on the VM.".into());
    };
    // Nyckeln är avkodad base64 och kan inte innehålla citattecken.
    let script = include_str!("revoke_phone.sh")
        .replace('\r', "")
        .replace("@KEY@", &phone.key);
    flag(&run(&script)?, "SC_CLOSED=")
}

fn change_token_with(run: impl FnOnce(&str) -> Result<String, String>) -> Result<NewToken, String> {
    let out = run(&include_str!("change_token.sh").replace('\r', ""))?;
    let token = field(&out, "SC_TOKEN=")?;
    if token.len() != 64 || !token.bytes().all(|c| c.is_ascii_hexdigit()) {
        return Err("Invalid token response from VM.".into());
    }
    Ok(NewToken {
        token: token.into(),
        restarted: flag(&out, "SC_RESTARTED=")?,
    })
}

pub fn list(t: &RemoteTarget) -> Result<Vec<Phone>, String> {
    list_with(|s| vm_setup::ssh(t, s))
}

/// Tar bort en telefons nyckel och stänger dess anslutning. `false`: nyckeln är borta, men
/// det gick inte att bekräfta att en redan öppen anslutning stängdes. Stänger även andra
/// SSH-anslutningar utan terminal; datorns egen tunnel ansluter igen av sig själv.
pub fn revoke(t: &RemoteTarget, fingerprint: &str) -> Result<bool, String> {
    revoke_with(fingerprint, |s| vm_setup::ssh(t, s))
}

/// Byter daemonens och synkserverns token. Stoppar alla agenter på VM:en, och alla andra
/// telefoner och datorer måste få den nya token. Används efter `revoke`.
pub fn change_token(t: &RemoteTarget) -> Result<NewToken, String> {
    change_token_with(|s| vm_setup::ssh(t, s))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn created_from_old_and_new_comments() {
        for (comment, expected) in [
            (
                "simplecoding-phone-2026-12-22T14-05-0a1b2c3d",
                Some("2026-12-22 14:05"),
            ),
            ("simplecoding-phone-2026-07-01", Some("2026-07-01")),
            ("simplecoding-phone-mine", None),
            ("simplecoding-phone-åäöåäöåäö", None),
        ] {
            assert_eq!(created(comment).as_deref(), expected);
        }
    }

    #[cfg(target_os = "linux")]
    mod scripts {
        use super::*;
        use ssh_key::{PrivateKey, private::Ed25519Keypair};
        use std::os::unix::fs::{PermissionsExt, symlink};
        use std::path::Path;
        use std::process::{Child, Command};
        use std::{fs, thread};

        /// Bara stubbarna får se eller stoppa processer. Utan `ps` här skulle riktiga
        /// anslutningar kunna stängas.
        fn home() -> tempfile::TempDir {
            let tmp = tempfile::tempdir().unwrap();
            stub(tmp.path(), "ps", "exit 1");
            for cmd in ["systemctl", "pkill", "pgrep", "nohup"] {
                stub(tmp.path(), cmd, "exit 1");
            }
            stub(tmp.path(), "sleep", "exec /usr/bin/sleep 0.2");
            fs::create_dir(tmp.path().join(".ssh")).unwrap();
            tmp
        }

        fn stub(home: &Path, cmd: &str, body: &str) {
            let path = home.join(cmd);
            fs::write(&path, format!("#!/bin/sh\n{body}\n")).unwrap();
            fs::set_permissions(path, fs::Permissions::from_mode(0o700)).unwrap();
        }

        fn sh(home: &Path, script: &str) -> Result<String, String> {
            assert!(home.join("ps").exists() && home.join("pkill").exists());
            let out = Command::new("sh")
                .args(["-c", script])
                .env_clear()
                .env("HOME", home)
                .env("PATH", format!("{}:/usr/bin:/bin", home.display()))
                .output()
                .unwrap();
            if !out.status.success() {
                return Err(String::from_utf8_lossy(&out.stderr).into_owned());
            }
            Ok(String::from_utf8(out.stdout).unwrap())
        }

        fn key(seed: u8) -> String {
            PrivateKey::from(Ed25519Keypair::from_seed(&[seed; 32]))
                .public_key()
                .to_openssh()
                .unwrap()
                .trim()
                .to_string()
        }

        fn mode(path: &Path) -> u32 {
            fs::metadata(path).unwrap().permissions().mode() & 0o777
        }

        const OLD: &str = "simplecoding-phone-2026-07-01";

        #[test]
        fn revokes_one_of_two_phones_with_the_same_comment() {
            let tmp = home();
            let home = tmp.path();
            assert_eq!(list_with(|s| sh(home, s)).unwrap(), []);
            let file = home.join(".ssh/authorized_keys");
            let options = r#"restrict,port-forwarding,command="/bin/false""#;
            // Ogiltig UTF-8, CR, tabbar och en sista rad utan radslut ska överleva orörda.
            let mut before = format!("# mine \t\n{} me@laptop\r\n", key(1)).into_bytes();
            before.extend(b"# caf\xe9\n\n");
            let first = format!("{options} {} {OLD}\n", key(2));
            let after = format!(
                "\n{options} {} {OLD}\n#{} {OLD}\n{} my {OLD}\n{} last",
                key(3),
                key(2),
                key(4),
                key(5)
            );
            let all = [&before[..], first.as_bytes(), after.as_bytes()].concat();
            fs::write(&file, &all).unwrap();
            fs::set_permissions(&file, fs::Permissions::from_mode(0o644)).unwrap();

            let phones = list_with(|s| sh(home, s)).unwrap();
            assert_eq!(phones.len(), 2);
            assert_eq!(phones[0].comment, phones[1].comment);
            assert_eq!(phones[0].created.as_deref(), Some("2026-07-01"));
            assert_ne!(phones[0].short, phones[1].short);
            assert!(phones[0].fingerprint.starts_with("SHA256:"));

            // Kommentaren eller en annan nyckels fingeravtryck räcker inte.
            let mine = PublicKey::from_openssh(&key(1)).unwrap();
            let mine = mine.fingerprint(HashAlg::Sha256).to_string();
            for bad in [OLD, &phones[0].short, &mine, ""] {
                assert!(revoke_with(bad, |s| sh(home, s)).is_err());
            }
            assert_eq!(fs::read(&file).unwrap(), all);

            // `ps` går inte att använda: nyckeln tas bort men anslutningen är obekräftad.
            assert!(!revoke_with(&phones[0].fingerprint, |s| sh(home, s)).unwrap());
            assert_eq!(
                fs::read(&file).unwrap(),
                [&before[..], after.as_bytes()].concat()
            );
            assert_eq!(mode(&file), 0o600);
            assert_eq!(fs::read_dir(home.join(".ssh")).unwrap().count(), 1);
            assert_eq!(list_with(|s| sh(home, s)).unwrap(), phones[1..]);
        }

        #[test]
        fn refuses_links_and_keys_on_several_lines() {
            let tmp = home();
            let home = tmp.path();
            let file = home.join(".ssh/authorized_keys");
            let line = format!("restrict {} {OLD}\n", key(2));
            let print = phone(&line).unwrap().fingerprint;
            for extra in [line.clone(), format!("{} me@laptop\n", key(2))] {
                let all = format!("{line}{extra}");
                fs::write(&file, &all).unwrap();
                assert!(revoke_with(&print, |s| sh(home, s)).is_err());
                assert_eq!(fs::read_to_string(&file).unwrap(), all);
            }
            let real = home.join("real");
            fs::rename(&file, &real).unwrap();
            fs::write(&real, &line).unwrap();
            symlink(&real, &file).unwrap();
            let e = revoke_with(&print, |s| sh(home, s)).unwrap_err();
            assert!(e.contains("symbolic link"), "{e}");
            assert_eq!(fs::read_to_string(&real).unwrap(), line);
            assert_eq!(fs::read_dir(home.join(".ssh")).unwrap().count(), 1);
        }

        fn sleeper() -> Child {
            Command::new("/usr/bin/sleep").arg("60").spawn().unwrap()
        }

        #[test]
        fn closes_only_other_connections_without_a_terminal() {
            let tmp = home();
            let home = tmp.path();
            let file = home.join(".ssh/authorized_keys");
            let line = format!("restrict {} {OLD}\n", key(2));
            fs::write(&file, &line).unwrap();
            let print = phone(&line).unwrap().fingerprint;
            // Telefon, telefon (nyare OpenSSH), terminal, annat program, egen anslutning.
            let mut children: Vec<_> = (0..5).map(|_| sleeper()).collect();
            let pid: Vec<_> = children.iter().map(Child::id).collect();
            stub(
                home,
                "ps",
                &format!(
                    r#"me=$(id -un)
case "$*" in
    *ppid=*) [ "$4" = {own} ] && echo 1 || echo " {own}";;
    *) printf '%s\n' " {} sshd: $me" "{} sshd-session: $me@notty" "{} sshd: $me@pts/0" "{} vim sshd: $me" "{own} sshd: $me@notty";;
esac"#,
                    pid[0],
                    pid[1],
                    pid[2],
                    pid[3],
                    own = pid[4]
                ),
            );
            let rest = children.split_off(2);
            // Någon måste ta hand om de stoppade processerna, annars finns de kvar som zombier.
            let reapers: Vec<_> = children
                .into_iter()
                .map(|mut c| thread::spawn(move || c.wait().unwrap()))
                .collect();
            let closed = revoke_with(&print, |s| sh(home, s));
            for mut child in rest {
                let alive = child.try_wait().unwrap().is_none();
                child.kill().unwrap();
                child.wait().unwrap();
                assert!(alive);
            }
            assert!(closed.unwrap());
            for r in reapers {
                assert!(!r.join().unwrap().success());
            }
        }

        #[test]
        fn a_reused_pid_is_not_killed() {
            let tmp = home();
            let home = tmp.path();
            let line = format!("restrict {} {OLD}\n", key(2));
            let print = phone(&line).unwrap().fingerprint;
            // Struntar i TERM. `listed`: finns kvar bland anslutningarna efteråt.
            for listed in [true, false] {
                fs::write(home.join(".ssh/authorized_keys"), &line).unwrap();
                let _ = fs::remove_file(home.join("calls"));
                let ready = home.join("ready");
                let _ = fs::remove_file(&ready);
                let mut stubborn = Command::new("/bin/sh")
                    .args(["-c", "trap '' TERM; : > \"$0\"; exec /usr/bin/sleep 60"])
                    .arg(&ready)
                    .spawn()
                    .unwrap();
                while !ready.exists() {
                    thread::sleep(std::time::Duration::from_millis(5));
                }
                let mut own = sleeper();
                stub(
                    home,
                    "ps",
                    &format!(
                        r#"me=$(id -un)
case "$*" in
    *ppid=*) [ "$4" = {own} ] && echo 1 || echo " {own}"; exit;;
esac
echo x >> "$HOME/calls"
echo " {own} sshd: $me@notty"
[ {listed} = false ] && [ "$(wc -l < "$HOME/calls")" -gt 2 ] || echo " {pid} sshd: $me""#,
                        own = own.id(),
                        pid = stubborn.id(),
                    ),
                );
                let closed = revoke_with(&print, |s| sh(home, s));
                let alive = stubborn.try_wait().unwrap().is_none();
                for child in [&mut stubborn, &mut own] {
                    let _ = child.kill();
                    child.wait().unwrap();
                }
                closed.unwrap();
                assert_eq!(alive, !listed);
            }
        }

        fn installed(home: &Path) -> std::path::PathBuf {
            let config = home.join(".config/simplecoding");
            fs::create_dir_all(&config).unwrap();
            fs::create_dir_all(home.join(".local/bin")).unwrap();
            for name in ["daemon", "server"] {
                stub(
                    &home.join(".local/bin"),
                    &format!("simplecoding-{name}"),
                    "",
                );
                fs::write(
                    config.join(format!("{name}.env")),
                    format!("SIMPLECODING_TOKEN=old\nSIMPLECODING_LISTEN=127.0.0.1:1\nSIMPLECODING_DB=/a b/{name}"),
                )
                .unwrap();
            }
            config
        }

        #[test]
        fn changes_the_token_and_restarts_both_services() {
            let tmp = home();
            let home = tmp.path();
            stub(
                home,
                "systemctl",
                r#"echo "$*" >> "$HOME/calls"; echo "$XDG_RUNTIME_DIR" > "$HOME/xdg""#,
            );
            assert!(change_token_with(|s| sh(home, s)).is_err());
            let config = installed(home);
            let new = change_token_with(|s| sh(home, s)).unwrap();
            assert!(new.restarted);
            let uid = Command::new("id").arg("-u").output().unwrap().stdout;
            let runtime = format!("/run/user/{}", String::from_utf8(uid).unwrap().trim());
            if Path::new(&runtime).is_dir() {
                assert_eq!(
                    fs::read_to_string(home.join("xdg")).unwrap().trim(),
                    runtime
                );
            }
            for name in ["daemon", "server"] {
                let file = config.join(format!("{name}.env"));
                assert_eq!(
                    fs::read_to_string(&file).unwrap().trim_end(),
                    format!(
                        "SIMPLECODING_TOKEN={}\nSIMPLECODING_LISTEN=127.0.0.1:1\nSIMPLECODING_DB=/a b/{name}",
                        new.token
                    )
                );
                assert_eq!(mode(&file), 0o600);
                assert!(
                    fs::read_to_string(home.join("calls"))
                        .unwrap()
                        .contains(&format!("restart simplecoding-{name}.service"))
                );
            }
            assert_eq!(fs::read_dir(&config).unwrap().count(), 2);
            assert_ne!(change_token_with(|s| sh(home, s)).unwrap().token, new.token);

            // En misslyckad omstart får inte tappa bort den nya token.
            stub(home, "systemctl", r#"[ "$2" = cat ]"#);
            let new = change_token_with(|s| sh(home, s)).unwrap();
            assert!(!new.restarted);
            assert!(
                fs::read_to_string(config.join("daemon.env"))
                    .unwrap()
                    .contains(&new.token)
            );

            let daemon = config.join("daemon.env");
            fs::rename(&daemon, home.join("real")).unwrap();
            symlink(home.join("real"), &daemon).unwrap();
            let server = fs::read(config.join("server.env")).unwrap();
            assert!(change_token_with(|s| sh(home, s)).is_err());
            assert_eq!(fs::read(config.join("server.env")).unwrap(), server);
        }

        #[test]
        fn restarts_without_systemd() {
            let tmp = home();
            let home = tmp.path();
            let config = installed(home);
            fs::write(config.join("daemon.log"), "").unwrap();
            fs::set_permissions(config.join("daemon.log"), fs::Permissions::from_mode(0o644))
                .unwrap();
            stub(
                home,
                "nohup",
                r#"echo "$1 $SIMPLECODING_TOKEN $SIMPLECODING_DB" >> "$HOME/started"; exec /usr/bin/sleep 2"#,
            );
            let new = change_token_with(|s| sh(home, s)).unwrap();
            assert!(new.restarted);
            let started = fs::read_to_string(home.join("started")).unwrap();
            for name in ["daemon", "server"] {
                assert!(started.contains(&format!(
                    "/.local/bin/simplecoding-{name} {} /a b/{name}\n",
                    new.token
                )));
                assert_eq!(mode(&config.join(format!("{name}.log"))), 0o600);
            }
            // En gammal process som inte dör godtar fortfarande den gamla token.
            stub(home, "pgrep", "exit 0");
            assert!(!change_token_with(|s| sh(home, s)).unwrap().restarted);
        }
    }
}
