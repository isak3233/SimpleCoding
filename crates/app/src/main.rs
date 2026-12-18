// Inget konsolfönster på Windows i release.
#![cfg_attr(not(debug_assertions), windows_subsystem = "windows")]

use sc_core::{Provider, RunRequest};
use slint::{ModelRc, SharedString, VecModel};
use std::rc::Rc;

slint::include_modules!();

fn strings(items: &[&str]) -> ModelRc<SharedString> {
    ModelRc::new(VecModel::from(
        items
            .iter()
            .map(|s| SharedString::from(*s))
            .collect::<Vec<_>>(),
    ))
}

fn message(from_user: bool, author: &str, text: &str) -> ChatMessage {
    ChatMessage {
        from_user,
        author: author.into(),
        text: text.into(),
    }
}

fn main() -> Result<(), slint::PlatformError> {
    let window = MainWindow::new()?;
    window.set_chats(strings(&["Ny chat"]));
    window.set_providers(strings(&Provider::ALL.map(Provider::label)));
    window.set_targets(strings(&["Lokalt", "VM (inte konfigurerad)"]));

    let messages = Rc::new(VecModel::from(vec![message(
        false,
        "SimpleCoding",
        "Skelettläge: inget skickas till någon AI än. Skicka något för att se vilket kommando som skulle köras.",
    )]));
    window.set_messages(messages.clone().into());

    let weak = window.as_weak();
    window.on_send(move |text| {
        let text = text.trim().to_string();
        let Some(window) = weak.upgrade() else { return };
        if text.is_empty() {
            return;
        }
        let provider = Provider::ALL[window.get_provider_index().clamp(0, 2) as usize];
        let yolo = window.get_yolo();
        let adapter = sc_adapters::adapter(provider);
        let request = RunRequest {
            prompt: text.clone(),
            yolo,
            ..Default::default()
        };
        let mut specs = vec![adapter.run_command(&request)];
        if window.get_remote_control() {
            specs.extend(adapter.remote_control_command("SimpleCoding", yolo));
        }
        let commands: Vec<String> = specs
            .iter()
            .map(|c| format!("{} {}", c.program, c.args.join(" ")))
            .collect();
        messages.push(message(true, "Du", &text));
        let reply = format!("Skulle kört:\n{}", commands.join("\n"));
        messages.push(message(false, provider.label(), &reply));
    });

    window.run()
}
