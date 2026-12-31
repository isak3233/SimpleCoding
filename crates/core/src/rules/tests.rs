use super::*;

struct Temp {
    dir: PathBuf,
    roots: Roots,
    project: PathBuf,
}

impl Temp {
    fn new() -> Temp {
        let dir = std::env::temp_dir().join(format!("sc-rules-{}", Uuid::new_v4()));
        let project = dir.join("project");
        std::fs::create_dir_all(&project).unwrap();
        Temp {
            roots: Roots::under(&dir.join("home")),
            dir,
            project,
        }
    }

    fn call(&self, op: RuleOp) -> RuleReply {
        handle(&self.roots, op, |p| Ok(PathBuf::from(p)))
    }

    fn project(&self) -> Option<&Path> {
        Some(&self.project)
    }
}

impl Drop for Temp {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.dir);
    }
}

fn id(file: RuleFile) -> RuleId {
    file.into()
}

#[test]
fn the_allowlist_maps_to_the_files_the_agents_read() {
    let t = Temp::new();
    let h = t.dir.join("home");
    let p = &t.project;
    let expected = [
        (RuleFile::ClaudeGlobal, h.join(".claude").join("CLAUDE.md")),
        (RuleFile::CodexGlobal, h.join(".codex").join("AGENTS.md")),
        (
            RuleFile::CodexGlobalOverride,
            h.join(".codex").join("AGENTS.override.md"),
        ),
        (RuleFile::GeminiGlobal, h.join(".gemini").join("GEMINI.md")),
        (
            RuleFile::GeminiGlobalAgents,
            h.join(".gemini").join("AGENTS.md"),
        ),
        (
            RuleFile::GeminiConfig,
            h.join(".gemini").join("config").join("GEMINI.md"),
        ),
        (
            RuleFile::GeminiConfigAgents,
            h.join(".gemini").join("config").join("AGENTS.md"),
        ),
        (RuleFile::ClaudeProject, p.join("CLAUDE.md")),
        (
            RuleFile::ClaudeProjectDir,
            p.join(".claude").join("CLAUDE.md"),
        ),
        (RuleFile::ClaudeLocal, p.join("CLAUDE.local.md")),
        (RuleFile::AgentsProject, p.join("AGENTS.md")),
        (
            RuleFile::AgentsProjectOverride,
            p.join("AGENTS.override.md"),
        ),
        (RuleFile::GeminiProject, p.join("GEMINI.md")),
        (
            RuleFile::GeminiProjectDir,
            p.join(".agents").join("GEMINI.md"),
        ),
        (
            RuleFile::AgentsProjectDir,
            p.join(".agents").join("AGENTS.md"),
        ),
    ];
    assert_eq!(expected.len(), RuleFile::ALL.len());
    for (file, path) in expected {
        assert_eq!(path_for(&t.roots, &id(file), t.project()).unwrap(), path);
        assert_eq!(RuleFile::from_id(file.id()), Some(file));
        assert_eq!(
            serde_json::to_value(file).unwrap().as_str(),
            Some(file.id())
        );
    }
}

#[test]
fn only_listed_files_and_known_accounts_can_be_addressed() {
    let t = Temp::new();
    // Ett okänt namn, och en sökväg, går inte att ens tolka.
    for bad in [
        r#"{"op":"read","file":"../../secret"}"#,
        r#"{"op":"read","file":"/etc/passwd"}"#,
        r#"{"op":"read","file":"ssh_key"}"#,
        r#"{"op":"read","path":"CLAUDE.md"}"#,
    ] {
        assert!(serde_json::from_str::<RuleOp>(bad).is_err(), "{bad}");
    }
    for account in ["../x", "a/b", "", "UPPER", ".."] {
        let bad = RuleId {
            file: RuleFile::ClaudeGlobal,
            account: Some(account.into()),
        };
        assert!(read(&t.roots, &bad, None).is_err(), "{account:?}");
    }
    // Ett konto utan mapp skapas inte av en skrivning.
    let missing = RuleId {
        file: RuleFile::CodexGlobal,
        account: Some("work".into()),
    };
    assert!(save(&t.roots, &missing, None, "x", None).is_err());
    // Projektfiler kräver ett projekt som finns, och har inga konton.
    assert!(read(&t.roots, &id(RuleFile::ClaudeProject), None).is_err());
    let relative = Path::new("relative");
    assert!(read(&t.roots, &id(RuleFile::ClaudeProject), Some(relative)).is_err());
    let with_account = RuleId {
        file: RuleFile::ClaudeProject,
        account: Some("work".into()),
    };
    assert!(read(&t.roots, &with_account, t.project()).is_err());
    // Kopior går bara att adressera med sina egna namn.
    std::fs::create_dir_all(&t.roots.copies).unwrap();
    std::fs::write(t.dir.join("secret.md"), "secret").unwrap();
    for name in [
        "../secret.md",
        "..\\secret.md",
        "secret.md",
        "claude_global.x.1.a/../../../secret.md",
    ] {
        assert!(read_copy(&t.roots, name).is_err(), "{name}");
        assert!(delete_copy(&t.roots, name).is_err(), "{name}");
    }
    assert!(t.dir.join("secret.md").exists());
}

#[test]
fn create_edit_delete_needs_the_version_that_was_read() {
    let t = Temp::new();
    let file = id(RuleFile::ClaudeGlobal);
    assert_eq!(read(&t.roots, &file, None).unwrap(), RuleText::default());
    let saved = save(&t.roots, &file, None, "one\n", None).unwrap();
    assert_eq!(saved.content, "one\n");
    // Att skapa igen, när den redan finns, är en konflikt.
    assert_eq!(
        save(&t.roots, &file, None, "two\n", None),
        Err(WriteError::Changed)
    );
    let path = path_for(&t.roots, &file, None).unwrap();
    std::fs::write(&path, "changed elsewhere\n").unwrap();
    for result in [
        save(&t.roots, &file, None, "two\n", saved.version.as_deref()).map(drop),
        delete(&t.roots, &file, None, saved.version.as_deref().unwrap()),
    ] {
        assert_eq!(result, Err(WriteError::Changed));
    }
    assert_eq!(
        std::fs::read_to_string(&path).unwrap(),
        "changed elsewhere\n"
    );
    let now = read(&t.roots, &file, None).unwrap();
    delete(&t.roots, &file, None, now.version.as_deref().unwrap()).unwrap();
    assert!(!path.exists());
    // En borttagen fil kan inte sparas över med den gamla versionen.
    assert_eq!(
        save(&t.roots, &file, None, "x", now.version.as_deref()),
        Err(WriteError::Changed)
    );
    // Inga temporära filer blir kvar.
    assert_eq!(std::fs::read_dir(&t.roots.claude).unwrap().count(), 0);
}

#[test]
fn line_endings_and_bom_are_kept() {
    let t = Temp::new();
    let file = id(RuleFile::AgentsProject);
    let path = t.project.join("AGENTS.md");
    for (old, new, expected) in [
        ("\u{feff}a\r\nb\r\n", "a\nc\n", "\u{feff}a\r\nc\r\n"),
        ("a\r\nb\r\n", "a\r\nc\n", "a\r\nc\r\n"),
        ("a\nb\n", "a\r\nc\r\n", "a\nc\n"),
        ("\u{feff}a\n", "b\n", "\u{feff}b\n"),
    ] {
        std::fs::write(&path, old).unwrap();
        let read = read(&t.roots, &file, t.project()).unwrap();
        assert!(!read.content.contains('\r') && !read.content.starts_with('\u{feff}'));
        save(&t.roots, &file, t.project(), new, read.version.as_deref()).unwrap();
        assert_eq!(
            std::fs::read(&path).unwrap(),
            expected.as_bytes(),
            "{old:?}"
        );
    }
}

#[test]
fn size_and_encoding_limits() {
    let t = Temp::new();
    let file = id(RuleFile::GeminiProject);
    let path = t.project.join("GEMINI.md");
    assert!(matches!(
        save(
            &t.roots,
            &file,
            t.project(),
            &"x".repeat(MAX_BYTES + 1),
            None
        ),
        Err(WriteError::Failed(_))
    ));
    assert!(!path.exists());
    for content in [vec![b'x'; MAX_BYTES + 1], vec![0xff, 0xfe, 0x00]] {
        std::fs::write(&path, &content).unwrap();
        assert!(read(&t.roots, &file, t.project()).is_err());
        assert!(
            save(&t.roots, &file, t.project(), "x", Some(&version(&content))).is_err(),
            "a file that cannot be shown must not be replaced"
        );
        assert_eq!(std::fs::read(&path).unwrap(), content);
        let listed = list(&t.roots, t.project());
        let entry = listed.iter().find(|e| e.id == file).unwrap();
        assert!(entry.exists && entry.problem.is_some());
    }
    assert!(RuleFile::GeminiProject.size_warning(24_001).is_some());
    assert!(RuleFile::AgentsProject.size_warning(100).is_none());
    assert!(RuleFile::ClaudeProject.size_warning(60_000).is_none());
}

#[test]
fn a_read_only_file_or_blocked_folder_is_refused() {
    let t = Temp::new();
    let file = id(RuleFile::ClaudeProject);
    let saved = save(&t.roots, &file, t.project(), "keep\n", None).unwrap();
    let path = t.project.join("CLAUDE.md");
    let set_readonly = |on: bool| {
        let mut p = std::fs::metadata(&path).unwrap().permissions();
        #[allow(clippy::permissions_set_readonly_false)]
        p.set_readonly(on);
        std::fs::set_permissions(&path, p).unwrap();
    };
    set_readonly(true);
    let result = save(
        &t.roots,
        &file,
        t.project(),
        "new\n",
        saved.version.as_deref(),
    );
    set_readonly(false);
    assert!(matches!(result, Err(WriteError::Failed(m)) if m.contains("read-only")));
    assert_eq!(std::fs::read_to_string(&path).unwrap(), "keep\n");
    // En fil där en mapp behövs.
    std::fs::write(t.project.join(".claude"), "not a folder").unwrap();
    let nested = id(RuleFile::ClaudeProjectDir);
    assert!(save(&t.roots, &nested, t.project(), "x", None).is_err());
    // En mapp där filen ska ligga.
    std::fs::create_dir(t.project.join("GEMINI.md")).unwrap();
    let dir = id(RuleFile::GeminiProject);
    assert!(read(&t.roots, &dir, t.project()).is_err());
    assert!(save(&t.roots, &dir, t.project(), "x", None).is_err());
}

#[cfg(unix)]
#[test]
fn a_folder_without_write_permission_is_reported() {
    use std::os::unix::fs::PermissionsExt;
    let t = Temp::new();
    let locked = t.roots.codex.clone();
    std::fs::create_dir_all(&locked).unwrap();
    std::fs::set_permissions(&locked, std::fs::Permissions::from_mode(0o500)).unwrap();
    let result = save(&t.roots, &id(RuleFile::CodexGlobal), None, "x", None);
    std::fs::set_permissions(&locked, std::fs::Permissions::from_mode(0o700)).unwrap();
    // root får skriva ändå.
    if result.is_ok() {
        return;
    }
    assert!(matches!(result, Err(WriteError::Failed(_))));
    assert!(!locked.join("AGENTS.md").exists());
}

/// Skapar en länk till en fil eller mapp. `false` om kontot inte får (Windows utan
/// utvecklarläge).
fn link(target: &Path, at: &Path, dir: bool) -> bool {
    #[cfg(unix)]
    {
        let _ = dir;
        std::os::unix::fs::symlink(target, at).is_ok()
    }
    #[cfg(windows)]
    {
        if dir {
            // En junction kräver inga särskilda rättigheter.
            std::process::Command::new("cmd")
                .args(["/C", "mklink", "/J"])
                .arg(at)
                .arg(target)
                .output()
                .is_ok_and(|o| o.status.success())
        } else {
            std::os::windows::fs::symlink_file(target, at).is_ok()
        }
    }
}

#[test]
fn links_leading_outside_are_refused() {
    let t = Temp::new();
    let outside = t.dir.join("outside");
    std::fs::create_dir_all(&outside).unwrap();
    std::fs::write(outside.join("CLAUDE.md"), "secret").unwrap();
    assert!(link(&outside, &t.project.join(".claude"), true));
    let nested = id(RuleFile::ClaudeProjectDir);
    assert!(read(&t.roots, &nested, t.project()).is_err());
    let expected = version(b"secret");
    assert!(save(&t.roots, &nested, t.project(), "x", Some(&expected)).is_err());
    assert!(delete(&t.roots, &nested, t.project(), &expected).is_err());
    assert_eq!(
        std::fs::read_to_string(outside.join("CLAUDE.md")).unwrap(),
        "secret"
    );
    // En länk till en mapp inuti projektet går bra.
    std::fs::create_dir_all(t.project.join("shared")).unwrap();
    assert!(link(
        &t.project.join("shared"),
        &t.project.join(".agents"),
        true
    ));
    save(
        &t.roots,
        &id(RuleFile::AgentsProjectDir),
        t.project(),
        "ok",
        None,
    )
    .unwrap();
    // En fillänk nekas, om den går att skapa här.
    if link(
        &outside.join("CLAUDE.md"),
        &t.project.join("CLAUDE.md"),
        false,
    ) {
        let file = id(RuleFile::ClaudeProject);
        assert!(read(&t.roots, &file, t.project()).is_err());
        assert!(save(&t.roots, &file, t.project(), "x", Some(&expected)).is_err());
        assert_eq!(
            std::fs::read_to_string(outside.join("CLAUDE.md")).unwrap(),
            "secret"
        );
    }
}

#[test]
fn accounts_have_their_own_global_files() {
    let t = Temp::new();
    for (provider, account) in [
        ("claude", "work"),
        ("antigravity", "home"),
        ("codex", "Bad"),
    ] {
        std::fs::create_dir_all(t.roots.accounts.join(provider).join(account)).unwrap();
    }
    let claude = RuleId {
        file: RuleFile::ClaudeGlobal,
        account: Some("work".into()),
    };
    let agy = RuleId {
        file: RuleFile::GeminiGlobal,
        account: Some("home".into()),
    };
    assert_eq!(
        path_for(&t.roots, &claude, None).unwrap(),
        t.roots
            .accounts
            .join("claude")
            .join("work")
            .join("CLAUDE.md")
    );
    assert_eq!(
        path_for(&t.roots, &agy, None).unwrap(),
        t.roots
            .accounts
            .join("antigravity")
            .join("home")
            .join(".gemini")
            .join("GEMINI.md")
    );
    save(&t.roots, &claude, None, "work rules", None).unwrap();
    let listed = list(&t.roots, None);
    assert!(listed.iter().any(|e| e.id == claude && e.exists));
    assert!(listed.iter().any(|e| e.id == agy && !e.exists));
    assert!(
        listed
            .iter()
            .all(|e| e.id.account.as_deref() != Some("Bad"))
    );
    assert!(listed.iter().all(|e| e.id.file.is_global()));
    // Synken rör bara standardkontot.
    assert!(globals(&t.roots).iter().all(|s| s.text.version.is_none()));
}

#[test]
fn kept_copies_are_listed_outside_the_rule_folders() {
    let t = Temp::new();
    let copy = keep_copy(&t.roots, RuleFile::CodexGlobal, "My VM!", "a\r\nb").unwrap();
    assert_eq!(copy.from, "my-vm");
    assert_eq!(read_copy(&t.roots, &copy.name).unwrap(), "a\nb");
    assert_eq!(
        keep_copy(&t.roots, RuleFile::CodexGlobal, "My VM!", "a\nb").unwrap(),
        copy
    );
    keep_copy(&t.roots, RuleFile::CodexGlobal, "My VM!", "other").unwrap();
    assert_eq!(copies(&t.roots).len(), 2);
    for root in [&t.roots.claude, &t.roots.codex, &t.roots.gemini] {
        assert!(!t.roots.copies.starts_with(root));
    }
    delete_copy(&t.roots, &copy.name).unwrap();
    assert_eq!(copies(&t.roots).len(), 1);
    assert!(read_copy(&t.roots, &copy.name).is_err());
}

#[test]
fn overwriting_a_changed_file_keeps_it_as_a_copy() {
    let t = Temp::new();
    let path = t.project.join("AGENTS.md");
    std::fs::write(&path, "theirs\r\n").unwrap();
    let reply = t.call(RuleOp::Save {
        id: RuleFile::AgentsProject.into(),
        project: Some(t.project.display().to_string()),
        content: "mine\n".into(),
        expected: Some("stale".into()),
        keep_theirs: true,
    });
    assert!(matches!(reply, RuleReply::Text { .. }), "{reply:?}");
    assert_eq!(std::fs::read(&path).unwrap(), b"mine\r\n");
    let kept = copies(&t.roots);
    assert_eq!(kept.len(), 1);
    assert_eq!(read_copy(&t.roots, &kept[0].name).unwrap(), "theirs\n");
}

#[test]
fn requests_answer_with_what_is_on_disk() {
    let t = Temp::new();
    let project = Some(t.project.display().to_string());
    let RuleReply::List { files, copies, .. } = t.call(RuleOp::List {
        project: project.clone(),
    }) else {
        panic!("expected a list");
    };
    assert_eq!(files.len(), RuleFile::ALL.len());
    assert!(files.iter().all(|f| !f.exists) && copies.is_empty());
    let save = |expected: Option<String>| RuleOp::Save {
        id: RuleFile::ClaudeProject.into(),
        project: project.clone(),
        content: "rules".into(),
        expected,
        keep_theirs: false,
    };
    let RuleReply::Text { text, .. } = t.call(save(None)) else {
        panic!("expected the text");
    };
    assert!(save(None).writes());
    assert!(matches!(
        t.call(save(None)),
        RuleReply::Error { changed: true, .. }
    ));
    let RuleReply::Text { text: gone, .. } = t.call(RuleOp::Delete {
        id: RuleFile::ClaudeProject.into(),
        project: project.clone(),
        expected: text.version.unwrap(),
    }) else {
        panic!("expected the text");
    };
    assert_eq!(gone.version, None);
    assert!(matches!(
        t.call(RuleOp::List {
            project: Some(t.dir.join("missing").display().to_string())
        }),
        RuleReply::Error { .. }
    ));
    // Alla meddelanden överlever en resa genom JSON.
    for op in [
        RuleOp::Globals,
        save(Some("v".into())),
        RuleOp::ReadCopy { name: "n".into() },
    ] {
        let wire = serde_json::to_string(&op).unwrap();
        assert_eq!(serde_json::from_str::<RuleOp>(&wire).unwrap(), op);
    }
    for reply in [
        t.call(RuleOp::List { project }),
        t.call(RuleOp::Globals),
        RuleReply::Done,
    ] {
        let wire = serde_json::to_string(&reply).unwrap();
        assert_eq!(serde_json::from_str::<RuleReply>(&wire).unwrap(), reply);
    }
}
