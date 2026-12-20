use sc_core::protocol::{ClientMsg, DirEntry, ServerMsg};
use std::{fs, io, path::PathBuf};

pub(super) fn request(msg: ClientMsg) -> ServerMsg {
    match read(msg) {
        Ok(dir) => dir,
        Err(e) => ServerMsg::Dir {
            path: String::new(),
            parent: None,
            entries: vec![],
            error: Some(e.to_string()),
        },
    }
}

fn read(msg: ClientMsg) -> io::Result<ServerMsg> {
    let path = match msg {
        ClientMsg::ListDir { path } => path
            .filter(|p| !p.trim().is_empty())
            .map(PathBuf::from)
            .or_else(sc_core::config::home_dir)
            .or_else(std::env::home_dir)
            .ok_or_else(|| io::Error::other("Home directory unavailable"))?,
        ClientMsg::MakeDir { path } => {
            fs::create_dir(&path)?;
            path.into()
        }
        _ => unreachable!(),
    }
    .canonicalize()?;
    let mut entries = vec![];
    for item in fs::read_dir(&path)? {
        let Ok(item) = item else { continue };
        let Ok(ft) = item.file_type() else { continue };
        if !ft.is_dir() {
            continue;
        }
        let Ok(name) = item.file_name().into_string() else {
            continue;
        };
        entries.push(DirEntry {
            hidden: name.starts_with('.'),
            name,
            is_dir: true,
            git: false,
        });
    }
    entries.sort_by_cached_key(|e| (e.name.to_lowercase(), e.name.clone()));
    entries.truncate(500);
    for entry in &mut entries {
        entry.git = path.join(&entry.name).join(".git").exists();
    }
    Ok(ServerMsg::Dir {
        path: path
            .to_str()
            .ok_or_else(|| io::Error::other("Invalid UTF-8 path"))?
            .into(),
        parent: path.parent().map(|p| p.display().to_string()),
        entries,
        error: None,
    })
}
