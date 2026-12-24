//! SimpleCodings egna mappar (0700) och filer (0600) på Unix. På Windows ärvs
//! rättigheterna från användarens profil, så där skapas de bara.

use std::io::{Result, Write};
use std::path::{Path, PathBuf};

/// Skapar mappen (och saknade föräldrar) som privat. Befintliga mappar rörs inte.
pub fn create_dir(dir: &Path) -> Result<()> {
    let mut builder = std::fs::DirBuilder::new();
    builder.recursive(true);
    #[cfg(unix)]
    std::os::unix::fs::DirBuilderExt::mode(&mut builder, 0o700);
    builder.create(dir)
}

/// Som `create_dir`, men stänger även en befintlig mapp. Bara för mappar som är våra.
pub fn own_dir(dir: &Path) -> Result<()> {
    create_dir(dir)?;
    if crate::config::home_dir().is_none_or(|home| home != dir) {
        restrict(dir, 0o700);
    }
    Ok(())
}

fn restrict(path: &Path, mode: u32) {
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        let _ = std::fs::set_permissions(path, std::fs::Permissions::from_mode(mode));
    }
    #[cfg(not(unix))]
    let _ = (path, mode);
}

fn options() -> std::fs::OpenOptions {
    let mut options = std::fs::OpenOptions::new();
    options.write(true).create(true);
    #[cfg(unix)]
    std::os::unix::fs::OpenOptionsExt::mode(&mut options, 0o600);
    options
}

/// Skriver en fil som aldrig, inte ens medan den skrivs, kan läsas av andra.
pub fn write(path: &Path, contents: impl AsRef<[u8]>) -> Result<()> {
    let mut file = options().truncate(true).open(path)?;
    restrict(path, 0o600);
    file.write_all(contents.as_ref())
}

/// Anropas före SQLite, som ger `-wal` och `-shm` samma rättigheter som databasen.
/// Fel ignoreras här; SQLite ger ett bättre felmeddelande när den öppnar filen.
pub fn database(path: &Path) {
    if path == Path::new(":memory:") {
        return;
    }
    // Bara en ny fil öppnas: att stänga en befintlig släpper SQLites lås i hela processen.
    let _ = options().create_new(true).open(path);
    for suffix in ["", "-wal", "-shm", "-journal"] {
        let mut name = path.as_os_str().to_owned();
        name.push(suffix);
        let file = PathBuf::from(name);
        if file.exists() {
            restrict(&file, 0o600);
        }
    }
}

#[cfg(all(test, unix))]
mod tests {
    use super::*;
    use std::os::unix::fs::PermissionsExt;

    fn mode(path: &Path) -> u32 {
        std::fs::metadata(path).unwrap().permissions().mode() & 0o777
    }

    #[test]
    fn new_paths_are_private_and_old_ones_are_tightened() {
        let root = std::env::temp_dir().join(format!("sc-private-{}", uuid::Uuid::new_v4()));
        let parent = root.join("parent");
        std::fs::create_dir_all(&parent).unwrap();
        std::fs::set_permissions(&parent, std::fs::Permissions::from_mode(0o755)).unwrap();
        let dir = parent.join("data");
        create_dir(&dir).unwrap();
        assert_eq!(mode(&dir), 0o700);
        std::fs::set_permissions(&dir, std::fs::Permissions::from_mode(0o755)).unwrap();
        create_dir(&dir).unwrap();
        assert_eq!(mode(&dir), 0o755);
        own_dir(&dir).unwrap();
        assert_eq!((mode(&dir), mode(&parent)), (0o700, 0o755));

        for name in ["a.db", "a.db-wal", "a.db-shm", "mcp.json"] {
            std::fs::write(dir.join(name), "old").unwrap();
            std::fs::set_permissions(dir.join(name), std::fs::Permissions::from_mode(0o644))
                .unwrap();
        }
        database(&dir.join("a.db"));
        database(&dir.join("new.db"));
        write(&dir.join("mcp.json"), "new").unwrap();
        for name in ["a.db", "a.db-wal", "a.db-shm", "new.db", "mcp.json"] {
            assert_eq!(mode(&dir.join(name)), 0o600, "{name}");
        }
        assert_eq!(std::fs::read_to_string(dir.join("a.db")).unwrap(), "old");
        assert_eq!(
            std::fs::read_to_string(dir.join("mcp.json")).unwrap(),
            "new"
        );
        std::fs::remove_dir_all(root).unwrap();
    }
}
