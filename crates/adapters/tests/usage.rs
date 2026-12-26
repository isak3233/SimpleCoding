#![cfg(unix)]

use sc_adapters::parse::unix_from_rfc3339;
use sc_adapters::usage::{probe, probe_local, probe_one, probe_with};
use sc_core::Provider;
use std::{fs, os::unix::fs::PermissionsExt, path::Path, process::Command};

fn write_fake(dir: &Path, name: &str, body: &str) -> std::path::PathBuf {
    let path = dir.join(name);
    fs::write(&path, format!("#!/bin/sh\n{body}\n")).unwrap();
    fs::set_permissions(&path, fs::Permissions::from_mode(0o755)).unwrap();
    path
}

fn run_isolated(test_name: &str, envs: &[(&str, &std::ffi::OsStr)]) {
    let mut cmd = Command::new(std::env::current_exe().unwrap());
    cmd.args(["--exact", test_name, "--nocapture"])
        .env("SC_USAGE_CHILD", "1")
        .env("SIMPLECODING_NO_SHELL_PATH", "1")
        // Inga riktiga inloggningar: annars svarar leverantörernas API:er före låtsas-CLI:erna.
        .env("CLAUDE_CONFIG_DIR", "/nonexistent")
        .env("CODEX_HOME", "/nonexistent");
    for (k, v) in envs {
        cmd.env(k, v);
    }
    let status = cmd.status().unwrap();
    assert!(status.success(), "{test_name} child failed: {status}");
}

#[test]
fn probe_local_reads_direct_values_from_all_three_clis() {
    if std::env::var_os("SC_USAGE_CHILD").is_some() {
        let marker = std::env::var_os("SC_CLAUDE_ARGS").unwrap();
        let before = sc_core::now();
        let readings = probe_local();
        let after = sc_core::now();
        assert_eq!(readings.len(), 3);

        let claude = readings
            .iter()
            .find(|r| r.provider == Provider::Claude)
            .unwrap();
        assert!(claude.at >= before && claude.at <= after);
        let cw = claude.result.as_ref().unwrap();
        assert_eq!(cw.len(), 2);
        assert_eq!(cw[0].name, "5 hours");
        assert_eq!(cw[0].used_percent, 43.0);
        assert_eq!(
            cw[0].resets_at,
            unix_from_rfc3339("2026-12-22T04:40:00+00:00")
        );
        assert_eq!(cw[1].name, "Week");
        assert_eq!(cw[1].used_percent, 67.0);

        let args = fs::read_to_string(&marker).unwrap();
        assert!(args.contains("/usage"), "claude args: {args}");
        assert!(!args.contains("--model"), "claude args: {args}");

        let codex = readings
            .iter()
            .find(|r| r.provider == Provider::Codex)
            .unwrap();
        assert!(codex.at >= before && codex.at <= after);
        let xw = codex.result.as_ref().unwrap();
        assert_eq!(xw.len(), 2);
        assert_eq!(xw[0].name, "5 hours");
        assert_eq!(xw[0].used_percent, 12.0);
        assert_eq!(xw[0].resets_at, Some(1_797_925_874));
        assert_eq!(xw[1].name, "Week");
        assert_eq!(xw[1].used_percent, 88.0);
        assert_eq!(xw[1].resets_at, Some(1_798_331_801));

        let agy = readings
            .iter()
            .find(|r| r.provider == Provider::Antigravity)
            .unwrap();
        assert!(agy.at >= before && agy.at <= after);
        let aw = agy.result.as_ref().unwrap();
        assert_eq!(aw.len(), 1);
        assert_eq!(aw[0].name, "Gemini · Week");
        assert!((aw[0].used_percent - 75.0).abs() < 0.01);
        return;
    }

    let dir = tempfile::tempdir().unwrap();
    let root = dir.path();
    let args_file = root.join("claude.args");

    let claude = write_fake(
        root,
        "claude",
        r#"printf '%s' "$*" > "$SC_CLAUDE_ARGS"
printf '%s\n' '{"type":"system","subtype":"init","session_id":"s1"}'
printf '%s\n' '{"type":"assistant","message":{"content":[{"type":"text","text":"usage"}]},"usage_report":{"session":{},"rate_limits":{"limits":[{"kind":"weekly_all","group":"weekly","percent":67,"resets_at":"2026-12-23T21:00:00+00:00","scope":null},{"kind":"session","group":"session","percent":43,"resets_at":"2026-12-22T04:40:00+00:00","scope":null}]}}}'
printf '%s\n' '{"type":"result","subtype":"success","is_error":false}'"#,
    );

    // Waits for id:2 and fails without replying if stdin closes before the reply is sent.
    let codex = write_fake(
        root,
        "codex",
        r#"test "$1" = "app-server" || exit 1
seen1=0
while IFS= read -r line; do
  case "$line" in
    *'"id":1'*)
      seen1=1
      printf '%s\n' '{"id":1,"result":{"userAgent":"fake"}}'
      ;;
    *'"id":2'*)
      test "$seen1" = 1 || exit 1
      ( sleep 0.15; printf '%s\n' '{"id":2,"result":{"rateLimits":{"limitId":"codex","primary":{"usedPercent":12,"windowDurationMins":300,"resetsAt":1797925874},"secondary":{"usedPercent":88,"windowDurationMins":10080,"resetsAt":1798331801}}}}' ) &
      reply_pid=$!
      if ! IFS= read -r _; then
        kill "$reply_pid" 2>/dev/null
        exit 1
      fi
      ;;
  esac
done
exit 1"#,
    );

    let agy = write_fake(
        root,
        "agy",
        r#"test "$*" = "usage --json" || exit 1
printf '%s\n' '{"command":{"data":{"groups":[{"name":"Gemini Models","buckets":[{"window":"weekly","remaining_fraction":0.25}]}]}}}'"#,
    );

    run_isolated(
        "probe_local_reads_direct_values_from_all_three_clis",
        &[
            ("SC_CLAUDE_ARGS", args_file.as_os_str()),
            ("CODEX_HOME", root.as_os_str()),
            ("SIMPLECODING_CLAUDE_PATH", claude.as_os_str()),
            ("SIMPLECODING_CODEX_PATH", codex.as_os_str()),
            ("SIMPLECODING_AGY_PATH", agy.as_os_str()),
        ],
    );
}

#[test]
fn codex_falls_back_to_sessions_and_old_claude_gives_update_message() {
    if std::env::var_os("SC_USAGE_CHILD").is_some() {
        let readings = probe_local();
        assert_eq!(readings.len(), 3);

        let claude = readings
            .iter()
            .find(|r| r.provider == Provider::Claude)
            .unwrap();
        assert_eq!(
            claude.result.as_ref().unwrap_err(),
            "Update Claude Code to see its quota here."
        );

        let codex = readings
            .iter()
            .find(|r| r.provider == Provider::Codex)
            .unwrap();
        assert_eq!(
            codex.at,
            unix_from_rfc3339("2026-12-21T20:15:10.500Z").unwrap()
        );
        let xw = codex.result.as_ref().unwrap();
        assert_eq!(xw.len(), 2);
        // Primary reset time is in the past -> 0% and None.
        assert_eq!(xw[0].name, "5 hours");
        assert_eq!(xw[0].used_percent, 0.0);
        assert_eq!(xw[0].resets_at, None);
        // Secondary reset time is in the future -> preserved.
        assert_eq!(xw[1].name, "Week");
        assert_eq!(xw[1].used_percent, 34.0);
        assert_eq!(xw[1].resets_at, Some(4_000_000_000));

        let agy = readings
            .iter()
            .find(|r| r.provider == Provider::Antigravity)
            .unwrap();
        assert_eq!(agy.result.as_ref().unwrap()[0].used_percent, 50.0);
        return;
    }

    let dir = tempfile::tempdir().unwrap();
    let root = dir.path();

    // Old Claude Code without usage_report.
    let claude = write_fake(
        root,
        "claude",
        r#"printf '%s\n' '{"type":"assistant","message":{"content":[{"type":"text","text":"unknown command"}]}}'
printf '%s\n' '{"type":"result","subtype":"success","is_error":false}'"#,
    );

    // Codex app-server fails -> must fall back to session rollout files.
    let codex = write_fake(root, "codex", "exit 1");

    let agy = write_fake(
        root,
        "agy",
        r#"printf '%s\n' '{"command":{"data":{"groups":[{"name":"Gemini","buckets":[{"window":"weekly","remaining_fraction":0.5}]}]}}}'"#,
    );

    let sessions = root.join("sessions/2026/12/21");
    fs::create_dir_all(&sessions).unwrap();
    let older = sessions.join("rollout-2026-12-21T20-15-10.jsonl");
    fs::write(
        &older,
        r#"{"timestamp":"2026-12-21T20:15:10.500Z","type":"event_msg","payload":{"type":"token_count","rate_limits":{"primary":{"used_percent":62,"window_minutes":300,"resets_at":1000},"secondary":{"used_percent":34,"window_minutes":10080,"resets_at":4000000000}}}}
"#,
    )
    .unwrap();
    let newer = sessions.join("rollout-2026-12-22T02-56-10.jsonl");
    fs::write(
        &newer,
        r#"{"timestamp":"2026-12-22T02:56:10.333Z","type":"event_msg","payload":{"type":"token_count","rate_limits":{"primary":null,"secondary":null}}}
"#,
    )
    .unwrap();
    // Ensure newer file strictly has a newer mtime than older file.
    assert!(
        Command::new("touch")
            .args(["-t", "202612212015"])
            .arg(&older)
            .status()
            .unwrap()
            .success()
    );
    assert!(
        Command::new("touch")
            .args(["-t", "202612220256"])
            .arg(&newer)
            .status()
            .unwrap()
            .success()
    );

    run_isolated(
        "codex_falls_back_to_sessions_and_old_claude_gives_update_message",
        &[
            ("CODEX_HOME", root.as_os_str()),
            ("SIMPLECODING_CLAUDE_PATH", claude.as_os_str()),
            ("SIMPLECODING_CODEX_PATH", codex.as_os_str()),
            ("SIMPLECODING_AGY_PATH", agy.as_os_str()),
        ],
    );
}

#[test]
fn a_fast_reading_arrives_before_the_slowest_is_done() {
    if std::env::var_os("SC_USAGE_CHILD").is_some() {
        let go = std::path::PathBuf::from(std::env::var_os("SC_GO").unwrap());
        let mut order = Vec::new();
        probe(&[Provider::Claude, Provider::Antigravity], |reading| {
            // Claude väntar på filen, så Antigravity måste ha kommit först.
            if reading.provider == Provider::Antigravity {
                fs::write(&go, "").unwrap();
            }
            assert!(reading.result.is_ok(), "{reading:?}");
            order.push(reading.provider);
        });
        assert_eq!(order, [Provider::Antigravity, Provider::Claude]);
        return;
    }

    let dir = tempfile::tempdir().unwrap();
    let root = dir.path();
    let go = root.join("go");
    let claude = write_fake(
        root,
        "claude",
        r#"n=0; while [ ! -f "$SC_GO" ]; do [ $n -lt 200 ] || exit 1; sleep 0.05; n=$((n+1)); done
printf '%s\n' '{"type":"assistant","usage_report":{"rate_limits":{"limits":[{"kind":"session","group":"session","percent":1,"resets_at":null,"scope":null}]}}}'"#,
    );
    let agy = write_fake(
        root,
        "agy",
        r#"printf '%s\n' '{"command":{"data":{"groups":[{"name":"Gemini","buckets":[{"window":"weekly","remaining_fraction":0.5}]}]}}}'"#,
    );
    run_isolated(
        "a_fast_reading_arrives_before_the_slowest_is_done",
        &[
            ("SC_GO", go.as_os_str()),
            ("SIMPLECODING_CLAUDE_PATH", claude.as_os_str()),
            ("SIMPLECODING_AGY_PATH", agy.as_os_str()),
        ],
    );
}

#[test]
fn a_panicking_probe_still_gives_an_error_reading() {
    let mut readings = Vec::new();
    probe_with(
        &[Provider::Codex],
        |provider| {
            if provider == Provider::Codex {
                panic!("boom");
            }
            probe_one(provider)
        },
        |reading| readings.push(reading),
    );
    assert_eq!(readings.len(), 1);
    assert_eq!(
        readings[0].result.as_ref().unwrap_err(),
        "Could not read quota from Codex."
    );
}
