use crate::{discover, parse};
use sc_core::{LimitWindow, Provider as P};

pub const CLAUDE_PROBE: &str = "Reply with just: ok";

/// Claude consumes quota, so only run it for an explicit check.
pub fn probe_local(with_claude: bool) -> Result<Vec<(P, Vec<LimitWindow>)>, String> {
    let mut out = Vec::new();
    if let Some(w) = parse::codex_latest_limits() {
        out.push((P::Codex, w));
    }
    if let Some(agy) = discover::find("agy")
        && let Some(text) = discover::output(&agy, &["usage", "--json"], 20)
    {
        out.push((P::Antigravity, parse::agy_usage(&text)));
    }
    if with_claude && let Some(claude) = discover::find("claude") {
        let dir = tempfile::tempdir().map_err(|e| e.to_string())?;
        let mut cmd = std::process::Command::new(&claude.path);
        cmd.args(&claude.prefix_args)
            .args([
                "-p",
                "--output-format",
                "stream-json",
                "--verbose",
                "--model",
                "haiku",
                "--effort",
                "low",
                "--",
                CLAUDE_PROBE,
            ])
            .current_dir(dir.path())
            .stdin(std::process::Stdio::null())
            .stderr(std::process::Stdio::null());
        crate::process::hide_console(&mut cmd);
        if let Ok(o) = cmd.output() {
            let text = String::from_utf8_lossy(&o.stdout);
            if let Some(line) = text.lines().rev().find(|l| l.contains("rate_limit_event")) {
                out.push((P::Claude, parse::claude_limits_line(line)));
            }
        }
    }
    Ok(out)
}
