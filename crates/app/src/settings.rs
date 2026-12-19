//! Inställningar som text i UI:t.

use sc_core::config::RemoteTarget;

/// En rad per target: `namn ssh-värd [daemonport]`.
pub fn targets_to_text(targets: &[RemoteTarget]) -> String {
    targets
        .iter()
        .map(|t| {
            if t.daemon_port == 7879 {
                format!("{} {}", t.name, t.ssh_host)
            } else {
                format!("{} {} {}", t.name, t.ssh_host, t.daemon_port)
            }
        })
        .collect::<Vec<_>>()
        .join("\n")
}

pub fn targets_from_text(text: &str) -> Result<Vec<RemoteTarget>, String> {
    let mut out: Vec<RemoteTarget> = Vec::new();
    for (n, line) in text.lines().enumerate() {
        let parts: Vec<&str> = line.split_whitespace().collect();
        if parts.is_empty() || parts[0].starts_with('#') {
            continue;
        }
        if parts.len() < 2 || parts.len() > 3 {
            return Err(format!(
                "Line {}: enter `name ssh-host [daemon-port]`",
                n + 1
            ));
        }
        let daemon_port = match parts.get(2) {
            Some(p) => p
                .parse()
                .map_err(|_| format!("Line {}: invalid port {p}", n + 1))?,
            None => 7879,
        };
        if out.iter().any(|t| t.name == parts[0]) {
            return Err(format!("Line {}: duplicate name {}", n + 1, parts[0]));
        }
        out.push(RemoteTarget {
            name: parts[0].into(),
            ssh_host: parts[1].into(),
            daemon_port,
            local_port: 0,
            token: None,
        });
    }
    Ok(out)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn targets_round_trip_through_text() {
        let t = targets_from_text("oracle opc@1.2.3.4\n\n# kommentar\nvm2 vm2 7000").unwrap();
        assert_eq!(t.len(), 2);
        assert_eq!(t[1].daemon_port, 7000);
        assert_eq!(targets_from_text(&targets_to_text(&t)).unwrap(), t);
        assert!(targets_from_text("bara-namn").is_err());
        assert!(targets_from_text("a h\na h2").is_err());
    }
}
