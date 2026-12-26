use crate::{
    App, MainWindow,
    app::{post, with_app},
    phones, vm_setup,
};
use sc_core::config::{self, RemoteTarget};
use slint::{ModelRc, SharedString, VecModel};
use std::sync::atomic::{AtomicU64, Ordering};

/// Numret på mappväljarens senaste SSH-anrop. Svar på äldre anrop slängs.
static FOLDER_REQUEST: AtomicU64 = AtomicU64::new(0);

pub fn model(names: impl IntoIterator<Item = String>) -> ModelRc<SharedString> {
    ModelRc::new(VecModel::from(
        names
            .into_iter()
            .map(SharedString::from)
            .collect::<Vec<_>>(),
    ))
}

pub fn refresh(app: &App) {
    app.window.set_sync_vm(
        app.config
            .sync_target()
            .map_or("", |t| t.name.as_str())
            .into(),
    );
    app.window.set_vm_list(model(
        app.config
            .targets
            .iter()
            .map(|t| format!("{}  ·  {}", t.name, t.ssh_host)),
    ));
}

fn change_target(c: &mut config::Config, index: i32, target: Option<RemoteTarget>) {
    if let Some(t) = target {
        if t.sync {
            for other in &mut c.targets {
                other.sync = false;
            }
        }
        if index < 0 {
            c.targets.push(t)
        } else {
            c.targets[index as usize] = t
        }
    } else {
        c.targets.remove(index as usize);
    }
}

fn persist(app: &mut App, index: i32, target: Option<RemoteTarget>) -> Result<(), String> {
    persist_target(app, index, target, true, true)
}

fn persist_target(
    app: &mut App,
    index: i32,
    target: Option<RemoteTarget>,
    close_editor: bool,
    restart_sync: bool,
) -> Result<(), String> {
    let mut c = app.config.clone();
    change_target(&mut c, index, target);
    config::save(&c).map_err(|e| format!("Could not save VM settings: {e}"))?;
    let changed = app.config.sync_target() != c.sync_target();
    for old in &app.config.targets {
        if c.target(&old.name) != Some(old) && !app.has_runs_on(&old.name) {
            app.remote.forget(&old.name);
        }
    }
    app.config = c;
    crate::remote::refresh_relay(app);
    app.refresh_targets();
    app.window.set_agent_target(0);
    app.refresh_cli();
    refresh(app);
    app.window.set_settings_message("VM settings saved.".into());
    if close_editor {
        app.window.set_editing(false);
    }
    if changed {
        app.window.set_sync_status(Default::default());
        if restart_sync {
            crate::sync::start_with(app, true);
        }
    }
    Ok(())
}

fn edit(app: &mut App, i: i32) {
    close_phones(app);
    let w = &app.window;
    let t = app.config.targets.get(i as usize);
    let config = config::home_dir()
        .and_then(|h| std::fs::read_to_string(h.join(".ssh/config")).ok())
        .unwrap_or_default();
    w.set_aliases(model(vm_setup::aliases(&config)));
    w.set_vm_index(i);
    w.set_vm_name(t.map_or("", |t| &t.name).into());
    w.set_host(t.map_or("", |t| &t.ssh_host).into());
    w.set_identity(
        t.and_then(|t| t.identity_file.as_deref())
            .unwrap_or_default()
            .into(),
    );
    w.set_vm_sync(t.is_some_and(|t| t.sync));
    w.set_saved_sync(w.get_vm_sync());
    w.set_port(t.map_or(7879, |t| t.daemon_port).to_string().into());
    w.set_feedback("".into());
    w.set_saved_host(w.get_host());
    w.set_saved_name(w.get_vm_name());
    w.set_saved_identity(w.get_identity());
    w.set_saved_port(w.get_port());
    w.set_editing(true);
    w.set_vm_update_label("Checking VM service…".into());
    w.set_vm_update_supported(false);
    w.set_vm_update_button(Default::default());
    if i >= 0 {
        crate::remote::vm_update(app, sc_core::protocol::UpdateAction::Status);
    }
}

fn action_vm(app: &mut App, action: &str) -> Result<(), String> {
    let w = &app.window;
    let i = w.get_vm_index();
    let old = app.config.targets.get(i as usize);
    let mut t = RemoteTarget {
        name: w.get_vm_name().trim().into(),
        ssh_host: w.get_host().trim().into(),
        identity_file: Some(w.get_identity().trim().to_owned()).filter(|s| !s.is_empty()),
        daemon_port: w
            .get_port()
            .trim()
            .parse()
            .ok()
            .filter(|p| *p > 0)
            .ok_or("Enter a port between 1 and 65535.")?,
        sync: w.get_vm_sync(),
        sync_port: old.map_or(7878, |t| t.sync_port),
        local_port: old.map_or(0, |t| t.local_port),
        token: old.and_then(|t| t.token.clone()),
    };
    if t.ssh_host != "-" || action != "save" {
        vm_setup::command(&t)?;
    }
    if action != "test"
        && (t.name.is_empty()
            || app
                .config
                .targets
                .iter()
                .enumerate()
                .any(|(j, x)| j != i as usize && x.name == t.name))
    {
        return Err("Enter a unique VM name.".into());
    }
    if action == "save" {
        return persist(app, i, Some(t));
    }
    if action == "pair" {
        if old != Some(&t) {
            return Err("Save the VM before pairing.".into());
        }
        w.set_busy(true);
        w.set_feedback("Creating a phone key…".into());
        std::thread::spawn(move || {
            let result = crate::pair_phone::pair(&t);
            post(move |a| {
                let w = &a.window;
                w.set_busy(false);
                match result {
                    Ok((code, pixels)) => {
                        w.set_feedback("".into());
                        w.set_pair_qr(slint::Image::from_rgb8(pixels));
                        w.set_pair_code(code.into());
                    }
                    Err(e) => w.set_feedback(e.into()),
                }
            });
        });
        return Ok(());
    }
    let install = action == "install";
    if install && app.has_runs_on(&t.name) {
        return Err(
            "A chat is running on this VM. Updating restarts the daemon and stops it; wait or stop it first."
                .into(),
        );
    }
    w.set_busy(true);
    w.set_feedback(
        if install {
            "Installing or updating the daemon and sync server…"
        } else {
            "Testing SSH… "
        }
        .into(),
    );
    std::thread::spawn(move || {
        let result = if install {
            vm_setup::install(t.daemon_port, t.sync_port, |s| vm_setup::ssh(&t, s))
                .map(|token| t.token = Some(token))
        } else {
            vm_setup::ssh(&t, "echo ok").and_then(|s| {
                if s.trim() == "ok" {
                    Ok(())
                } else {
                    Err(format!("Unexpected SSH response: {s}"))
                }
            })
        };
        post(move |a| {
            a.window.set_busy(false);
            let result = result.and_then(|_| {
                if install {
                    a.remote.forget(&t.name);
                    t.sync |= a
                        .config
                        .sync_target()
                        .is_none_or(|other| other.name == t.name);
                    let restart_sync = a.config.sync_target() == Some(&t);
                    persist(a, i, Some(t))?;
                    if restart_sync {
                        crate::sync::start_with(a, true);
                    }
                    a.window.set_settings_message(
                        "Daemon and sync server installed or updated. VM saved.".into(),
                    );
                    Ok(())
                } else {
                    Ok(())
                }
            });
            a.window.set_success(result.is_ok());
            a.window.set_feedback(
                result
                    .err()
                    .unwrap_or_else(|| "OK · SSH connected".into())
                    .into(),
            );
        });
    });
    Ok(())
}

fn browse(app: &mut App, i: i32, name: &str) {
    let w = &app.window;
    if i == 0 {
        if let Some(path) = rfd::FileDialog::new().pick_folder() {
            w.set_folder_path(path.to_string_lossy().as_ref().into());
        }
        return;
    }
    if i > 0 {
        w.set_picker_index(i - 1);
        w.set_cwd("".into());
        w.set_folders(Default::default());
    }
    let Some(t) = app
        .config
        .targets
        .get(w.get_picker_index() as usize)
        .cloned()
    else {
        return;
    };
    let path = if i > 0 {
        String::new()
    } else {
        format!("{}/{}", w.get_cwd().trim_end_matches('/'), name)
    };
    w.set_picking(true);
    w.set_busy(true);
    w.set_feedback("Loading folders…".into());
    let hint = "\nCancel and paste the VM path, for example /home/user/project.";
    request_folders(move || vm_setup::folders(&t, &path).map_err(|e| format!("{e}{hint}")));
}

fn make_folder(app: &mut App, name: &str) {
    let w = &app.window;
    let Some(t) = app
        .config
        .targets
        .get(w.get_picker_index() as usize)
        .cloned()
    else {
        return;
    };
    let cwd = w.get_cwd().to_string();
    if !w.get_picking() || w.get_busy() || cwd.is_empty() {
        return;
    }
    let name = name.to_owned();
    w.set_busy(true);
    w.set_feedback("Creating folder…".into());
    request_folders(move || vm_setup::make_folder(&t, &cwd, &name));
}

/// Kör anropet utanför UI-tråden och visar mappen det svarar med.
fn request_folders(run: impl FnOnce() -> Result<(String, Vec<String>), String> + Send + 'static) {
    let request = FOLDER_REQUEST.fetch_add(1, Ordering::Relaxed) + 1;
    std::thread::spawn(move || {
        let result = run();
        post(move |a| {
            if request != FOLDER_REQUEST.load(Ordering::Relaxed) {
                return;
            }
            let w = &a.window;
            w.set_busy(false);
            if !w.get_picking() {
                return;
            }
            w.set_success(false);
            match result {
                Ok((cwd, names)) => {
                    w.set_cwd(cwd.into());
                    w.set_folders(model(names));
                    w.set_feedback("".into());
                }
                Err(e) => w.set_feedback(e.into()),
            }
        });
    });
}

fn phone_rows(list: Vec<phones::Phone>) -> ModelRc<crate::PhoneRow> {
    ModelRc::new(VecModel::from(
        list.into_iter()
            .map(|p| crate::PhoneRow {
                created: p.created.unwrap_or_else(|| "Unknown date".into()).into(),
                short: p.short.into(),
                fingerprint: p.fingerprint.into(),
                comment: p.comment.into(),
            })
            .collect::<Vec<_>>(),
    ))
}

fn close_phones(app: &mut App) {
    app.phones_gen = app.phones_gen.wrapping_add(1);
    let w = &app.window;
    w.set_phones_open(false);
    w.set_phones_busy(false);
    w.set_phones_busy_text("".into());
    w.set_phones_feedback("".into());
    w.set_phones_success(false);
    w.set_phone_rows(Default::default());
    w.set_removing_phone_fp("".into());
    w.set_removing_phone_short("".into());
    w.set_removing_phone_created("".into());
    w.set_confirming_token(false);
}

fn current_saved_target(app: &App) -> Result<(i32, RemoteTarget), String> {
    let i = app.window.get_vm_index();
    let t = app
        .config
        .targets
        .get(i as usize)
        .cloned()
        .ok_or("Save the VM before managing phones.")?;
    if t.ssh_host == "-" || t.ssh_host.is_empty() {
        return Err("Save the VM with an SSH host first.".into());
    }
    Ok((i, t))
}

fn phones_still_open(app: &App, seq: u64, index: i32, target: &RemoteTarget) -> bool {
    app.window.get_phones_open()
        && app.phones_gen == seq
        && app.window.get_vm_index() == index
        && app
            .config
            .targets
            .get(index as usize)
            .is_some_and(|cur| cur.name == target.name && cur.ssh_host == target.ssh_host)
}

fn fetch_phones(app: &mut App, index: i32, target: RemoteTarget, keep_feedback: bool) {
    app.phones_gen = app.phones_gen.wrapping_add(1);
    let seq = app.phones_gen;
    let w = &app.window;
    w.set_phones_open(true);
    w.set_phones_busy(true);
    w.set_phones_busy_text("Loading paired phones…".into());
    if !keep_feedback {
        w.set_phones_feedback("".into());
        w.set_phones_success(false);
    }
    std::thread::spawn(move || {
        let result = phones::list(&target);
        post(move |a| {
            if !phones_still_open(a, seq, index, &target) {
                return;
            }
            show_phone_list(&a.window, result, keep_feedback);
        });
    });
}

/// `keep_feedback`: ett meddelande om en borttagning får inte bytas mot ett listfel.
pub(crate) fn show_phone_list(
    w: &crate::MainWindow,
    result: Result<Vec<phones::Phone>, String>,
    keep_feedback: bool,
) {
    w.set_phones_busy(false);
    match result {
        Ok(list) => w.set_phone_rows(phone_rows(list)),
        Err(e) => {
            if !keep_feedback || w.get_phones_feedback().is_empty() {
                w.set_phones_success(false);
                w.set_phones_feedback(e.into());
            }
        }
    }
}

fn open_phones(app: &mut App) {
    let (i, t) = match current_saved_target(app) {
        Ok(v) => v,
        Err(e) => {
            app.window.set_feedback(e.into());
            return;
        }
    };
    app.window.set_phone_rows(Default::default());
    fetch_phones(app, i, t, false);
}

#[derive(Debug, PartialEq)]
pub(crate) enum RemoveResult {
    Revoked(bool),
    TokenChanged(phones::NewToken),
}

fn remove_phone_with(
    change_token: bool,
    revoke: impl FnOnce() -> Result<bool, String>,
    rotate: impl FnOnce() -> Result<phones::NewToken, String>,
) -> Result<RemoveResult, String> {
    let closed = revoke()?;
    if !change_token {
        return Ok(RemoveResult::Revoked(closed));
    }
    match rotate() {
        Ok(new_token) => Ok(RemoveResult::TokenChanged(new_token)),
        Err(e) => Err(format!("Phone removed, but could not change token: {e}")),
    }
}

fn find_target_index(targets: &[RemoteTarget], target: &RemoteTarget) -> Option<usize> {
    targets
        .iter()
        .position(|x| x.name == target.name)
        .or_else(|| {
            targets
                .iter()
                .position(|x| x.ssh_host == target.ssh_host && x.daemon_port == target.daemon_port)
        })
}

/// Sparar den nya token på VM:en så snart den kommer tillbaka — även om tjänsterna inte
/// startades om eller panelen stängts under tiden, så att datorn inte blir utelåst.
fn store_new_token(
    app: &mut App,
    target: &RemoteTarget,
    new_token: &phones::NewToken,
) -> Result<(), String> {
    let Some(idx) = find_target_index(&app.config.targets, target) else {
        return Err("VM was removed from settings before the new token could be saved.".into());
    };
    let mut updated = app.config.targets[idx].clone();
    updated.token = Some(new_token.token.clone());
    app.remote.forget(&updated.name);
    persist_target(app, idx as i32, Some(updated), false, new_token.restarted)
}

pub(crate) fn apply_change_token(
    app: &mut App,
    seq: u64,
    index: i32,
    target: &RemoteTarget,
    new_token: &phones::NewToken,
    removed: bool,
) -> bool {
    let saved = store_new_token(app, target, new_token);
    let still_open = phones_still_open(app, seq, index, target);
    let (ok, message) = match saved {
        Err(e) => (false, e),
        Ok(()) if !new_token.restarted => (
            false,
            "Token changed, but the services did not restart. Restart them on the VM.".into(),
        ),
        Ok(()) if removed => (
            true,
            "Phone removed and token changed. Agents on the VM were stopped; send a message to continue a chat."
                .into(),
        ),
        Ok(()) => (
            true,
            "Token changed. Agents on the VM were stopped; send a message to continue a chat."
                .into(),
        ),
    };
    if still_open {
        show_phone_message(&app.window, ok, message);
    } else if !ok {
        app.status(message);
    }
    still_open
}

fn show_phone_message(w: &crate::MainWindow, ok: bool, message: String) {
    w.set_phones_busy(false);
    w.set_phones_success(ok);
    w.set_phones_feedback(message.into());
}

/// Visar utfallet av en borttagning (`removing`) eller ett tokenbyte. Fel visas i statusraden
/// om panelen har stängts. `true`: ladda om listan.
pub(crate) fn finish_phone_action(
    app: &mut App,
    seq: u64,
    index: i32,
    target: &RemoteTarget,
    removing: bool,
    result: Result<RemoveResult, String>,
) -> bool {
    let still_open = phones_still_open(app, seq, index, target);
    let (ok, message, refresh) = match result {
        Ok(RemoveResult::TokenChanged(new_token)) => {
            return apply_change_token(app, seq, index, target, &new_token, removing);
        }
        Ok(RemoveResult::Revoked(true)) => (true, "Phone removed.".into(), true),
        Ok(RemoveResult::Revoked(false)) => (
            false,
            "The key is removed, but an open connection may still be active. Change the token to shut it out."
                .into(),
            true,
        ),
        Err(e) if !removing => (false, format!("Could not change token: {e}"), false),
        Err(e) if e.starts_with("Phone removed, ") => (false, e, true),
        Err(e) if !still_open => (false, format!("Could not remove phone: {e}"), false),
        Err(e) => (false, e, false),
    };
    if still_open {
        show_phone_message(&app.window, ok, message);
    } else if !ok {
        app.status(message);
    }
    still_open && refresh
}

/// Kör `work` på en egen tråd medan panelen visar `busy`.
fn run_phone_action(
    app: &mut App,
    busy: &str,
    removing: bool,
    work: impl FnOnce(&RemoteTarget) -> Result<RemoveResult, String> + Send + 'static,
) {
    let (i, t) = match current_saved_target(app) {
        Ok(v) => v,
        Err(e) => {
            app.window.set_phones_success(false);
            app.window.set_phones_feedback(e.into());
            return;
        }
    };
    app.phones_gen = app.phones_gen.wrapping_add(1);
    let seq = app.phones_gen;
    let w = &app.window;
    w.set_phones_busy(true);
    w.set_phones_busy_text(busy.into());
    w.set_phones_feedback("".into());
    w.set_phones_success(false);
    std::thread::spawn(move || {
        let result = work(&t);
        post(move |a| {
            if finish_phone_action(a, seq, i, &t, removing, result) {
                fetch_phones(a, i, t, true);
            }
        });
    });
}

fn remove_phone(app: &mut App, fingerprint: String, change_token: bool) {
    let busy = if change_token {
        "Removing phone and changing token…"
    } else {
        "Removing phone…"
    };
    run_phone_action(app, busy, true, move |t| {
        remove_phone_with(
            change_token,
            || phones::revoke(t, &fingerprint),
            || phones::change_token(t),
        )
    });
}

fn change_token(app: &mut App) {
    run_phone_action(app, "Changing token…", false, |t| {
        phones::change_token(t).map(RemoveResult::TokenChanged)
    });
}

pub fn wire(w: &MainWindow) {
    w.on_test_notification(crate::desktop::send_test);
    w.on_open_phones(|| {
        with_app(open_phones);
    });
    w.on_close_phones(|| {
        with_app(close_phones);
    });
    w.on_refresh_phones(|| {
        with_app(|a| {
            if let Ok((i, t)) = current_saved_target(a) {
                fetch_phones(a, i, t, false);
            }
        });
    });
    w.on_remove_phone(|fp, change_token| {
        with_app(|a| remove_phone(a, fp.to_string(), change_token));
    });
    w.on_change_token(|| {
        with_app(change_token);
    });
    w.on_copy_pairing(|| {
        with_app(|a| {
            let w = &a.window;
            let result = crate::agents::copy_text(w.get_pair_code().to_string());
            w.set_copy_status(
                if result.is_ok() {
                    "Copied"
                } else {
                    "Clipboard unavailable"
                }
                .into(),
            );
        });
    });
    w.on_close_pairing(|| {
        with_app(|a| {
            a.window.set_pair_code(Default::default());
            a.window.set_pair_qr(Default::default());
            a.window.set_copy_status(Default::default());
        });
    });
    w.on_vm_install(|| {
        use sc_core::protocol::UpdateAction;
        with_app(|a| {
            let action = if a.window.get_vm_update_waiting() {
                UpdateAction::Cancel
            } else {
                UpdateAction::Install
            };
            crate::remote::vm_update(a, action);
        });
    });
    w.on_vm_set_automatic(|on| {
        with_app(|a| crate::remote::vm_update(a, sc_core::protocol::UpdateAction::Automatic(on)));
    });
    w.on_edit_vm(|i| {
        with_app(|a| edit(a, i));
    });
    w.on_remove_vm(|i| {
        with_app(|a| {
            close_phones(a);
            if let Err(e) = persist(a, i, None) {
                a.window.set_settings_message(e.into())
            }
        });
    });
    w.on_key_file(|| {
        if let Some(p) = rfd::FileDialog::new().pick_file() {
            with_app(|a| {
                a.window.set_identity(p.to_string_lossy().as_ref().into());
                a.window.set_feedback("".into());
            });
        }
    });
    w.on_vm_action(|action| {
        with_app(|a| {
            a.window.set_success(false);
            if let Err(e) = action_vm(a, &action) {
                a.window.set_feedback(e.into())
            }
        });
    });
    w.on_browse(|i, name| {
        with_app(|a| browse(a, i, &name));
    });
    w.on_make_folder(|name| {
        with_app(|a| make_folder(a, &name));
    });
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn switching_vm_moves_sync_and_preserves_custom_port() {
        let mut c = config::Config {
            targets: config::targets_from_text("one a\ntwo b").unwrap(),
            ..Default::default()
        };
        for index in [0, 1] {
            let mut t = c.targets[index].clone();
            t.sync = true;
            t.sync_port = 9999;
            change_target(&mut c, index as i32, Some(t));
            assert_eq!(c.targets.iter().filter(|t| t.sync).count(), 1);
            assert_eq!(c.sync_target(), Some(&c.targets[index]));
        }
        assert_eq!(c.targets[0].sync_port, 9999);
        change_target(&mut c, 1, None);
        assert!(c.sync_target().is_none());
    }

    #[test]
    fn revoke_failure_stops_before_changing_token() {
        let mut rotated = false;
        let err = remove_phone_with(
            true,
            || Err("ssh failed".into()),
            || {
                rotated = true;
                unreachable!()
            },
        )
        .unwrap_err();
        assert_eq!(err, "ssh failed");
        assert!(!rotated);

        assert_eq!(
            remove_phone_with(false, || Ok(false), || unreachable!()),
            Ok(RemoveResult::Revoked(false))
        );

        let token = phones::NewToken {
            token: "a".repeat(64),
            restarted: false,
        };
        assert_eq!(
            remove_phone_with(true, || Ok(true), || Ok(token.clone())),
            Ok(RemoveResult::TokenChanged(token))
        );
    }

    #[test]
    fn find_target_index_matches_name_then_host_and_port() {
        let targets = config::targets_from_text("one a 7879\ntwo b 8000").unwrap();
        assert_eq!(find_target_index(&targets, &targets[1]), Some(1));
        let mut renamed = targets[1].clone();
        renamed.name = "renamed".into();
        assert_eq!(find_target_index(&targets, &renamed), Some(1));
    }
}
