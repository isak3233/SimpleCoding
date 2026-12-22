use crate::{discover, parse};
use sc_core::{LimitWindow, Provider as P};

pub const CLAUDE_PROBE: &str = "Reply with just: ok";

/// Claude consumes quota, so only run it for an explicit check.
pub fn probe_local(with_claude: bool) -> Result<Vec<(P, Vec<LimitWindow>)>, String> {
    // Keep both CLI timeouts inside the daemon's overall deadline.
    std::thread::scope(|scope| {
        let claude = with_claude.then(|| scope.spawn(probe_claude));
        let mut out = Vec::new();
        if let Some(w) = parse::codex_latest_limits() {
            out.push((P::Codex, w));
        }
        if let Some(agy) = discover::find("agy")
            && let Some(text) = discover::output(&agy, &["usage", "--json"], 20)
        {
            out.push((P::Antigravity, parse::agy_usage(&text)));
        }
        if let Some(job) = claude
            && let Some(windows) = job.join().map_err(|_| "Claude probe failed")??
        {
            out.push((P::Claude, windows));
        }
        Ok(out)
    })
}

fn probe_claude() -> Result<Option<Vec<LimitWindow>>, String> {
    let Some(claude) = discover::find("claude") else {
        return Ok(None);
    };
    let dir = tempfile::tempdir().map_err(|e| e.to_string())?;
    let mut cmd = std::process::Command::new(&claude.path);
    crate::process::clean_env(&mut cmd)
        .args(&claude.prefix_args)
        .args([
            "-p",
            // Mappen är tom, men Claude läser även `.mcp.json` i föräldrar som /tmp.
            "--setting-sources=user",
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
        .current_dir(dir.path());
    crate::process::hide_console(&mut cmd);
    Ok(
        discover::run_with_timeout(&mut cmd, std::time::Duration::from_secs(20)).and_then(|text| {
            text.lines()
                .rev()
                .find(|line| line.contains("rate_limit_event"))
                .map(parse::claude_limits_line)
        }),
    )
}
