#![cfg(unix)]

use sc_adapters::usage::probe_local;
use sc_core::Provider;
use std::{fs, os::unix::fs::PermissionsExt, process::Command};

#[test]
fn local_usage_only_invokes_haiku_on_request() {
    // Run in a child so CLI overrides and CODEX_HOME never leak to other tests.
    if let Some(marker) = std::env::var_os("SC_USAGE_FIXTURE") {
        let free = probe_local(false).unwrap();
        assert!(!std::path::Path::new(&marker).exists());
        assert_eq!(free.len(), 2);
        assert_eq!(free[0].0, Provider::Codex);
        assert_eq!(free[0].1[0].used_percent, 42.);
        assert_eq!(free[1].0, Provider::Antigravity);
        assert_eq!(free[1].1[0].used_percent, 75.);
        let all = probe_local(true).unwrap();
        assert_eq!(all[2].0, Provider::Claude);
        assert_eq!(all[2].1[0].used_percent, 25.);
        assert!(
            fs::read_to_string(marker)
                .unwrap()
                .contains("--model haiku")
        );
        return;
    }
    let dir = tempfile::tempdir().unwrap();
    let root = dir.path();
    let sessions = root.join("sessions/2026/12/21");
    fs::create_dir_all(&sessions).unwrap();
    fs::write(
        sessions.join("rollout-test.jsonl"),
        r#"{"type":"token_count","rate_limits":{"primary":{"used_percent":10,"window_minutes":300}}}
{"type":"token_count","rate_limits":{"primary":{"used_percent":42,"window_minutes":300}}}
"#,
    )
    .unwrap();
    fs::write(sessions.join("unrelated.jsonl"), "{}").unwrap();
    let fake = |name: &str, script: &str| {
        let path = root.join(name);
        fs::write(&path, format!("#!/bin/sh\n{script}\n")).unwrap();
        fs::set_permissions(&path, fs::Permissions::from_mode(0o700)).unwrap();
        path
    };
    let agy = fake(
        "agy",
        r#"test "$*" = "usage --json" || exit 1
echo '{"command":{"data":{"groups":[{"name":"Gemini","buckets":[{"window":"weekly","remaining_fraction":0.25}]}]}}}'"#,
    );
    let claude = fake(
        "claude",
        r#"echo "$*" > "$SC_USAGE_FIXTURE"
echo '{"type":"rate_limit_event","rate_limit_info":{"unifiedWindows":{"five_hour":{"utilization":0.25}}}}'"#,
    );
    let result = Command::new(std::env::current_exe().unwrap())
        .env("SC_USAGE_FIXTURE", root.join("args"))
        .env("CODEX_HOME", root)
        .env("SIMPLECODING_CLAUDE_PATH", claude)
        .env("SIMPLECODING_AGY_PATH", agy)
        .status()
        .unwrap();
    assert!(result.success());
}
