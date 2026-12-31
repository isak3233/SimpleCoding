//! Skrivfältets knapp: när Send byts mot Continue (dator och telefon).

/// Det Continue skickar, den vanliga vägen.
pub const CONTINUE_PROMPT: &str = "Continue where you left off.";

/// Chattens läge, utan det som står i fältet (det och mikrofonen kontrollerar UI:t).
#[derive(Debug, Clone, Copy, Default)]
pub struct ContinueState {
    /// Chatten har minst ett meddelande att fortsätta från.
    pub has_history: bool,
    /// Agenten, eller en hjälpagent som chatten väntar på, arbetar.
    pub working: bool,
    /// Ett fråge-, plan- eller godkännandekort väntar på svar.
    pub awaiting_answer: bool,
    /// Det går inte att skicka just nu (offline, skrivskyddad chatt …).
    pub blocked: bool,
}

impl ContinueState {
    pub fn offers_continue(self) -> bool {
        self.has_history && !self.working && !self.awaiting_answer && !self.blocked
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn continue_needs_an_idle_chat_with_something_to_continue() {
        let idle = ContinueState {
            has_history: true,
            ..Default::default()
        };
        assert!(idle.offers_continue());
        assert!(!ContinueState::default().offers_continue(), "new chat");
        for state in [
            ContinueState {
                working: true,
                ..idle
            },
            ContinueState {
                awaiting_answer: true,
                ..idle
            },
            ContinueState {
                blocked: true,
                ..idle
            },
        ] {
            assert!(!state.offers_continue(), "{state:?}");
        }
    }
}
