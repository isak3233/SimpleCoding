//! Översätter en `RunRequest` till respektive CLI:s kommandorad.
//! Prompten skickas alltid som ett eget argument, aldrig via ett skal.

use sc_core::{AgentAdapter, CommandSpec, Provider, RunRequest};

pub struct Claude;
pub struct Codex;
pub struct Antigravity;

pub fn adapter(provider: Provider) -> Box<dyn AgentAdapter> {
    match provider {
        Provider::Claude => Box::new(Claude),
        Provider::Codex => Box::new(Codex),
        Provider::Antigravity => Box::new(Antigravity),
    }
}

fn args(list: &[&str]) -> Vec<String> {
    list.iter().map(|s| s.to_string()).collect()
}

fn push_option(args: &mut Vec<String>, flag: &str, value: &Option<String>) {
    if let Some(v) = value {
        args.push(flag.into());
        args.push(v.clone());
    }
}

impl AgentAdapter for Claude {
    fn provider(&self) -> Provider {
        Provider::Claude
    }

    fn run_command(&self, r: &RunRequest) -> CommandSpec {
        let mut a = args(&["-p", "--output-format", "stream-json", "--verbose"]);
        push_option(&mut a, "--model", &r.model);
        push_option(&mut a, "--resume", &r.resume);
        if r.yolo {
            a.push("--dangerously-skip-permissions".into());
        }
        if let Some(path) = &r.mcp_config {
            a.push("--mcp-config".into());
            a.push(path.display().to_string());
        }
        // `--` krävs: --mcp-config tar flera värden och prompten kan börja med '-'.
        a.push("--".into());
        a.push(r.prompt.clone());
        CommandSpec {
            program: "claude",
            args: a,
        }
    }

    fn remote_control_command(&self, name: &str, yolo: bool) -> Option<CommandSpec> {
        let mut a = args(&["--remote-control", name]);
        if yolo {
            a.push("--dangerously-skip-permissions".into());
        }
        Some(CommandSpec {
            program: "claude",
            args: a,
        })
    }
}

impl AgentAdapter for Codex {
    fn provider(&self) -> Provider {
        Provider::Codex
    }

    fn run_command(&self, r: &RunRequest) -> CommandSpec {
        let mut a = args(&["exec"]);
        if r.resume.is_some() {
            a.push("resume".into());
        }
        a.extend(args(&["--json", "--skip-git-repo-check"]));
        push_option(&mut a, "--model", &r.model);
        if r.yolo {
            a.push("--dangerously-bypass-approvals-and-sandbox".into());
        }
        a.push("--".into());
        if let Some(id) = &r.resume {
            a.push(id.clone());
        }
        a.push(r.prompt.clone());
        CommandSpec {
            program: "codex",
            args: a,
        }
    }

    /// Codex fjärrstyrning är en bakgrundsdaemon, inte bunden till en session.
    fn remote_control_command(&self, _name: &str, _yolo: bool) -> Option<CommandSpec> {
        Some(CommandSpec {
            program: "codex",
            args: args(&["remote-control", "start"]),
        })
    }
}

impl AgentAdapter for Antigravity {
    fn provider(&self) -> Provider {
        Provider::Antigravity
    }

    fn run_command(&self, r: &RunRequest) -> CommandSpec {
        let mut a = args(&["--output-format", "stream-json"]);
        push_option(&mut a, "--model", &r.model);
        push_option(&mut a, "--conversation", &r.resume);
        if r.yolo {
            a.push("--dangerously-skip-permissions".into());
        }
        // `-p` tar prompten som sitt värde.
        a.push("-p".into());
        a.push(r.prompt.clone());
        CommandSpec {
            program: "agy",
            args: a,
        }
    }

    fn remote_control_command(&self, _name: &str, yolo: bool) -> Option<CommandSpec> {
        let mut a = args(&["--remote-control"]);
        if yolo {
            a.push("--dangerously-skip-permissions".into());
        }
        Some(CommandSpec {
            program: "agy",
            args: a,
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const SKIP_FLAGS: [&str; 2] = [
        "--dangerously-skip-permissions",
        "--dangerously-bypass-approvals-and-sandbox",
    ];

    fn has_skip_flag(spec: &CommandSpec) -> bool {
        spec.args.iter().any(|a| SKIP_FLAGS.contains(&a.as_str()))
    }

    #[test]
    fn yolo_controls_the_skip_flag_for_every_provider() {
        for p in Provider::ALL {
            for yolo in [false, true] {
                let r = RunRequest {
                    prompt: "hej".into(),
                    yolo,
                    ..Default::default()
                };
                assert_eq!(has_skip_flag(&adapter(p).run_command(&r)), yolo, "{p:?}");
            }
        }
    }

    #[test]
    fn prompt_is_last_argument_even_if_it_looks_like_a_flag() {
        for p in Provider::ALL {
            let r = RunRequest {
                prompt: "--help".into(),
                ..Default::default()
            };
            let spec = adapter(p).run_command(&r);
            assert_eq!(spec.args.last().unwrap(), "--help", "{p:?}");
        }
    }

    #[test]
    fn codex_resume_puts_id_before_prompt() {
        let r = RunRequest {
            prompt: "mer".into(),
            resume: Some("abc".into()),
            ..Default::default()
        };
        let spec = Codex.run_command(&r);
        assert_eq!(spec.args[..2], ["exec", "resume"]);
        assert!(
            spec.args
                .ends_with(&["--".into(), "abc".into(), "mer".into()])
        );
    }
}
