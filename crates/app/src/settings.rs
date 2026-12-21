use crate::{
    App, MainWindow,
    app::{post, with_app},
    vm_setup,
};
use sc_core::config::{self, RemoteTarget};
use slint::{ModelRc, SharedString, VecModel};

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
    app.window.set_editing(false);
    if changed {
        app.window.set_sync_status(Default::default());
        crate::sync::start_with(app, true);
    }
    Ok(())
}

fn edit(app: &mut App, i: i32) {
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
    std::thread::spawn(move || {
        let result = vm_setup::folders(&t, &path);
        post(move |a| {
            let w = &a.window;
            w.set_busy(false);
            w.set_success(false);
            match result {
                Ok((cwd, names)) => {
                    w.set_cwd(cwd.into());
                    w.set_folders(model(names));
                    w.set_feedback("".into());
                }
                Err(e) => w.set_feedback(
                    format!("{e}\nCancel and paste the VM path, for example /home/user/project.")
                        .into(),
                ),
            }
        });
    });
}

pub fn wire(w: &MainWindow) {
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
    w.on_edit_vm(|i| {
        with_app(|a| edit(a, i));
    });
    w.on_remove_vm(|i| {
        with_app(|a| {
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
}
