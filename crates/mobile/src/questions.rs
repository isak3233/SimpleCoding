//! An agent's questions on the phone: a card above the message field, one question at a
//! time. The rules for the flow are shared with the desktop (`sc_core::questions`).

use super::*;
use sc_core::Role;
use sc_core::questions::{self as flows, Flow, Question};
use std::borrow::Cow;
use std::time::Instant;

const FENCE: &str = "```questions";
/// How long sent answers may take to show up as a message before the card comes back.
const HOLD: Duration = Duration::from_secs(10);
const ASKED: &str = "*Asked you a question.*";
const WRITING: &str = "*Writing a question…*";
const UNREADABLE: &str = "*The agent asked questions that could not be read.*";

/// A reply as the chat shows it.
pub(super) struct Shown<'a> {
    pub text: Cow<'a, str>,
    /// False when there is only a placeholder, which is nothing to copy.
    pub copyable: bool,
}

impl<'a> Shown<'a> {
    pub(super) fn plain(text: &'a str) -> Self {
        Shown {
            text: text.into(),
            copyable: true,
        }
    }
}

#[derive(Default)]
struct Split {
    /// The text without any question block.
    rest: String,
    /// The body of the last finished block.
    block: Option<String>,
    /// A block has started and not ended.
    open: bool,
    /// Something was left out.
    cut: bool,
}

/// The marker and length of a code fence at the start of a line.
fn fence(line: &str) -> Option<(char, usize)> {
    let mark = line.chars().next().filter(|c| matches!(c, '`' | '~'))?;
    let len = line.chars().take_while(|c| *c == mark).count();
    (len >= 3).then_some((mark, len))
}

/// Takes the question blocks out of a reply. A block quoted inside another code block
/// is an example and stays.
fn split(text: &str, streaming: bool) -> Split {
    let mut out = Split::default();
    let mut code: Option<(char, usize)> = None;
    let mut body: Option<String> = None;
    for line in text.split_inclusive('\n') {
        let trimmed = line.trim();
        if let Some(mut b) = body.take() {
            if let Some(after) = trimmed.strip_prefix("```") {
                out.block = Some(b);
                out.rest.push_str(after.trim_start_matches('`'));
                out.rest.push('\n');
            } else if let Some(before) = trimmed.strip_suffix("```") {
                b.push_str(before.trim_end_matches('`'));
                out.block = Some(b);
            } else {
                b.push_str(line);
                body = Some(b);
            }
            continue;
        }
        if let Some((mark, len)) = code {
            if fence(trimmed).is_some_and(|(m, n)| m == mark && n >= len)
                && trimmed.chars().all(|c| c == mark)
            {
                code = None;
            }
            out.rest.push_str(line);
            continue;
        }
        // The block starts a line, or ends one.
        let start = line.find(FENCE).filter(|&at| {
            let after = &line[at + FENCE.len()..];
            let info = after.is_empty() || after.starts_with(char::is_whitespace);
            line[..at].trim().is_empty() && (info || after.starts_with(['[', '{']))
                || after.trim().is_empty() && !line[..at].ends_with('`')
        });
        if let Some(at) = start {
            out.cut = true;
            out.rest.push_str(&line[..at]);
            let after = line[at + FENCE.len()..].trim();
            match after.split_once("```") {
                Some((inside, tail)) => {
                    out.block = Some(inside.into());
                    out.rest.push_str(tail);
                }
                None => body = Some(format!("{after}\n")),
            }
            continue;
        }
        code = fence(trimmed);
        out.rest.push_str(line);
    }
    out.open = body.is_some();
    // The fence itself may be half written.
    if streaming && !out.open && !text.ends_with('\n') {
        let last = out.rest.rfind('\n').map_or(0, |i| i + 1);
        let line = &out.rest[last..];
        let partial = line.find('`').filter(|&at| {
            let tail = &line[at..];
            FENCE.starts_with(tail) && (line[..at].trim().is_empty() || tail.len() > 3)
        });
        if let Some(at) = partial {
            out.rest.truncate(last + at);
            out.cut = true;
            out.open = true;
        }
    }
    out
}

fn parse_block(body: &str) -> Vec<Question> {
    flows::parse(&format!("{FENCE}\n{body}\n```"))
}

/// The reply without the raw question block, also while it is still streaming in.
pub(super) fn shown(text: &str, streaming: bool) -> Shown<'_> {
    if !text.contains('`') {
        return Shown::plain(text);
    }
    let s = split(text, streaming);
    if !s.cut {
        return Shown::plain(text);
    }
    let rest = s.rest.trim();
    let readable = s.block.as_deref().map(|b| !parse_block(b).is_empty());
    let note = match (s.open, readable) {
        (true, _) if streaming => rest.is_empty().then_some(WRITING),
        (true, _) | (false, Some(false)) => Some(UNREADABLE),
        _ => rest.is_empty().then_some(ASKED),
    };
    let copyable = !rest.is_empty();
    let text = match note {
        Some(note) if rest.is_empty() => note.into(),
        Some(note) => format!("{rest}\n\n{note}").into(),
        None => rest.to_string().into(),
    };
    Shown { text, copyable }
}

/// The open questions of a chat: the latest reply asked them, the agent is not running
/// and no user message follows. Returns the reply too, which tells the questions apart.
pub(super) fn pending(c: &Chat) -> Option<(&str, Vec<Question>)> {
    if c.helper.is_some() || c.info.running || c.seq < c.info.last_seq {
        return None;
    }
    let last = c
        .items
        .iter()
        .rev()
        .find(|i| matches!(i.role, Role::User | Role::Assistant))?;
    if last.role != Role::Assistant || !last.text.contains(FENCE) {
        return None;
    }
    let questions = parse_block(&split(&last.text, false).block?);
    (!questions.is_empty()).then_some((last.text.as_str(), questions))
}

/// Whether a user message has come after the reply that asked.
fn answered(c: &Chat, reply: &str) -> bool {
    let mut user_after = false;
    for item in c.items.iter().rev() {
        match item.role {
            Role::User => user_after = true,
            Role::Assistant if item.text == reply => return user_after,
            _ => {}
        }
    }
    false
}

pub(super) struct Asked {
    reply: String,
    flow: Flow,
    /// What is written in the own answer field, per question.
    own: Vec<String>,
    /// A message was sent and has not shown up yet.
    sent: Option<Instant>,
}

impl Asked {
    fn new(reply: &str, questions: Vec<Question>) -> Option<Self> {
        let flow = Flow::new(questions)?;
        Some(Asked {
            reply: reply.into(),
            own: vec![String::new(); flow.questions.len()],
            flow,
            sent: None,
        })
    }

    /// The chosen options, joined as an answer.
    fn picks(&self) -> String {
        let mut picked = self.flow.picked.clone();
        picked.sort();
        let options = &self.flow.current().options;
        picked
            .iter()
            .filter_map(|&i| options.get(i))
            .map(|o| o.label.as_str())
            .collect::<Vec<_>>()
            .join(", ")
    }

    /// Marks a multi-select question's options from its answer.
    fn restore_picks(&mut self) {
        let i = self.flow.index;
        let q = &self.flow.questions[i];
        if q.multi {
            let answer = &self.flow.answers[i];
            self.flow.picked = (0..q.options.len())
                .filter(|&n| answer.split(", ").any(|a| a == q.options[n].label))
                .collect();
        }
    }

    /// Keeps what is chosen or written as the current question's answer.
    fn keep(&mut self) {
        let i = self.flow.index;
        let own = self.own[i].trim().to_string();
        if !own.is_empty() {
            self.flow.answers[i] = own;
        } else if self.flow.current().multi {
            self.flow.answers[i] = self.picks();
        }
    }

    /// Whether the current question has an answer without anything written.
    fn has_answer(&self) -> bool {
        let i = self.flow.index;
        if self.flow.current().multi {
            !self.flow.picked.is_empty()
        } else {
            !self.flow.answers[i].is_empty()
        }
    }

    /// Next or Send. Returns `true` when every question is answered.
    fn next(&mut self) -> bool {
        let i = self.flow.index;
        let mut text = self.own[i].clone();
        // A single choice made before, then Back or a failed send.
        if text.trim().is_empty() && !self.flow.current().multi {
            text = self.flow.answers[i].clone();
        }
        self.flow.next(&text)
    }
}

/// What the card shows, to leave it alone while nothing changes.
#[derive(Clone, PartialEq)]
pub(super) struct Card {
    chat: Uuid,
    reply: String,
    index: usize,
    picked: Vec<usize>,
    answer: String,
}

impl App {
    /// The open chat, if it has questions to answer.
    fn asking(&mut self, w: &Phone) -> Option<Uuid> {
        let c = self.chat.as_ref()?;
        let id = c.info.session_id;
        if self
            .questions
            .get(&id)
            .is_some_and(|a| answered(c, &a.reply))
        {
            self.questions.remove(&id);
        }
        if self.drafting || !w.get_readonly().is_empty() {
            return None;
        }
        // A chat that is still loading keeps its entry for later.
        let (reply, questions) = pending(c)?;
        if self.questions.get(&id).is_none_or(|a| a.reply != reply) {
            self.questions.insert(id, Asked::new(reply, questions)?);
        }
        let asked = self.questions.get_mut(&id)?;
        if asked.sent.is_some_and(|at| at.elapsed() < HOLD) {
            return None;
        }
        asked.sent = None;
        // After a send that failed, the window still says that the agent runs.
        w.set_running(false);
        Some(id)
    }

    pub(super) fn show_questions(&mut self, w: &Phone) {
        let Some((id, asked)) = self
            .asking(w)
            .and_then(|id| self.questions.get(&id).map(|a| (id, a)))
        else {
            if self.question_shown.take().is_some() {
                w.set_question(Default::default());
                w.set_question_own("".into());
            }
            return;
        };
        let i = asked.flow.index;
        let next = Card {
            chat: id,
            reply: asked.reply.clone(),
            index: i,
            picked: asked.flow.picked.clone(),
            answer: asked.flow.answers[i].clone(),
        };
        if self.question_shown.as_ref() == Some(&next) {
            return;
        }
        let q = asked.flow.current();
        let options: Vec<QuestionOption> = q
            .options
            .iter()
            .enumerate()
            .map(|(n, o)| QuestionOption {
                label: o.label.as_str().into(),
                description: o.description.as_str().into(),
                picked: asked.flow.picked.contains(&n) || (!q.multi && next.answer == o.label),
            })
            .collect();
        w.set_question(QuestionView {
            chat_id: id.to_string().into(),
            key: format!("{id}:{}", asked.reply).into(),
            header: q.header.as_str().into(),
            text: q.text.as_str().into(),
            index: i as i32,
            total: asked.flow.questions.len() as i32,
            multi: q.multi,
            answered: asked.has_answer(),
            options: ModelRc::from(options.as_slice()),
        });
        w.set_question_own(asked.own[i].as_str().into());
        self.question_shown = Some(next);
    }

    /// Does one step in the card and sends the answers when the last one is in.
    fn answer(&mut self, w: &Phone, step: impl FnOnce(&mut Asked) -> bool) -> Result<()> {
        let Some(asked) = self.asking(w).and_then(|id| self.questions.get_mut(&id)) else {
            return Ok(());
        };
        let done = step(asked);
        let result = if done {
            asked.restore_picks();
            let text = asked.flow.answer_text();
            self.send_answers(w, text)
        } else {
            Ok(())
        };
        self.show_questions(w);
        result
    }

    /// The normal send path. Images waiting in the composer stay there.
    fn send_answers(&mut self, w: &Phone, text: String) -> Result<()> {
        if !w.get_online() {
            return Ok(());
        }
        let images = std::mem::take(&mut self.pending_images);
        let thumbs = std::mem::take(&mut self.pending_thumbs);
        let result = self.send_text(w, text);
        self.pending_images = images;
        self.pending_thumbs = thumbs;
        self.sync_pending_images(w);
        result
    }

    pub(super) fn question_pick(&mut self, w: &Phone, option: usize) -> Result<()> {
        self.answer(w, |a| {
            let i = a.flow.index;
            if option >= a.flow.current().options.len() {
                return false;
            }
            a.own[i].clear();
            a.flow.pick(option)
        })
    }

    pub(super) fn question_next(&mut self, w: &Phone) -> Result<()> {
        self.answer(w, Asked::next)
    }

    pub(super) fn question_back(&mut self, w: &Phone) {
        // Back never sends.
        let _ = self.answer(w, |a| {
            a.keep();
            a.flow.back();
            a.restore_picks();
            false
        });
    }

    pub(super) fn question_recommended(&mut self, w: &Phone) -> Result<()> {
        self.answer(w, |a| {
            a.keep();
            a.flow.recommended();
            true
        })
    }

    pub(super) fn question_own(&mut self, text: &str) {
        let Some(id) = self.chat.as_ref().map(|c| c.info.session_id) else {
            return;
        };
        if let Some(a) = self.questions.get_mut(&id) {
            a.own[a.flow.index] = text.into();
        }
    }

    /// A message is on its way to the chat: its questions are answered, unless it fails.
    pub(super) fn question_sending(&mut self, id: Uuid) {
        if let Some(a) = self.questions.get_mut(&id) {
            a.sent = Some(Instant::now());
        }
    }

    /// The message did not get through: the card returns with its choices.
    pub(super) fn question_send_failed(&mut self) {
        if let Some(c) = &self.chat
            && let Some(a) = self.questions.get_mut(&c.info.session_id)
        {
            a.sent = None;
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use sc_core::AgentEvent as E;
    use tokio::sync::mpsc::UnboundedReceiver;

    const REPLY: &str = "I need two decisions.\n\n```questions\n[{\"question\":\"Database?\",\"header\":\"DB\",\"options\":[{\"label\":\"SQLite\",\"description\":\"One file\"},\"Postgres\"]},{\"question\":\"Platforms?\",\"options\":[\"Linux\",\"Windows\",\"macOS\"],\"multi\":true}]\n```\n";

    struct Test {
        w: Phone,
        a: App,
        rx: UnboundedReceiver<ClientMsg>,
        _dir: tempfile::TempDir,
    }

    fn setup() -> Test {
        slint::platform::set_platform(Box::new(crate::screenshot::Headless)).unwrap();
        let w = Phone::new().unwrap();
        w.set_online(true);
        let dir = tempfile::tempdir().unwrap();
        let runtime = tokio::runtime::Runtime::new().unwrap();
        let (link, rx) = network::Link::test(&runtime);
        let path = dir.path().join("settings.json");
        let mut a = App::new(Settings::default(), path, runtime);
        a.link = Some(link);
        Test {
            w,
            a,
            rx,
            _dir: dir,
        }
    }

    /// A finished VM chat whose agent said `reply`.
    fn chat(reply: &str) -> Chat {
        let mut c = Chat::new(session("/repo", 0, "", false), None, None);
        let id = c.info.session_id;
        event(&mut c, user("Build it"));
        event(&mut c, E::Text { text: reply.into() });
        c.apply(ServerMsg::Done {
            at: 0,
            session_id: id,
            seq: c.seq + 1,
            status: sc_core::RunStatus::Done,
        });
        c
    }

    fn user(text: &str) -> E {
        E::User {
            sender: None,
            during_work: false,
            text: text.into(),
        }
    }

    fn event(c: &mut Chat, event: E) {
        c.apply(ServerMsg::Event {
            at: 0,
            session_id: c.info.session_id,
            seq: c.seq + 1,
            event,
        });
    }

    impl Test {
        fn open(&mut self, c: Chat) {
            self.a.open(&self.w, c);
            self.a.show_questions(&self.w);
            self.sent();
        }
        /// An event reaches the open chat.
        fn receive(&mut self, e: E) {
            let c = self.a.chat.as_mut().unwrap();
            event(c, e);
            show_chat(&self.w, c);
            self.a.show_questions(&self.w);
        }
        fn card(&self) -> Option<QuestionView> {
            let q = self.w.get_question();
            (!q.chat_id.is_empty()).then_some(q)
        }
        fn picked(&self) -> Vec<bool> {
            let q = self.w.get_question();
            q.options.iter().map(|o| o.picked).collect()
        }
        fn write(&mut self, text: &str) {
            self.w.set_question_own(text.into());
            self.a.question_own(text);
        }
        fn sent(&mut self) -> Vec<ClientMsg> {
            std::iter::from_fn(|| self.rx.try_recv().ok()).collect()
        }
        fn prompts(&mut self) -> Vec<String> {
            self.sent()
                .into_iter()
                .filter_map(|m| match m {
                    ClientMsg::Start { run } | ClientMsg::StartPlan { run } => Some(run.prompt),
                    ClientMsg::ComputerSend { text, .. } => Some(text),
                    _ => None,
                })
                .collect()
        }
        fn bubble(&self, from_end: usize) -> Bubble {
            let m = self.w.get_bubbles();
            m.row_data(m.row_count() - 1 - from_end).unwrap()
        }
        fn shown_text(&self) -> String {
            let m = self.w.get_bubbles();
            m.iter()
                .flat_map(|b| {
                    let blocks: Vec<_> = b.blocks.iter().map(|b| b.text.to_string()).collect();
                    [b.body.to_string(), blocks.join("\n")]
                })
                .collect::<Vec<_>>()
                .join("\n")
        }
    }

    #[test]
    fn the_card_shows_the_first_question_and_never_the_raw_block() {
        let mut t = setup();
        t.open(chat(REPLY));
        let q = t.card().unwrap();
        assert_eq!((q.header.as_str(), q.text.as_str()), ("DB", "Database?"));
        assert_eq!((q.index, q.total, q.multi), (0, 2, false));
        assert_eq!(q.options.row_data(0).unwrap().description, "One file");
        assert_eq!(q.chat_id, t.w.get_chat_id());
        assert!(!t.shown_text().contains("questions"));
        // The copy button copies the text without the block.
        assert_eq!(t.bubble(1).body, "I need two decisions.");
        assert!(!t.w.get_can_continue(), "a question is waiting");
    }

    #[test]
    fn answering_single_multi_own_text_and_back() {
        let mut t = setup();
        t.open(chat(REPLY));
        t.a.question_pick(&t.w, 1).unwrap();
        assert_eq!(t.card().unwrap().index, 1);
        t.a.question_pick(&t.w, 2).unwrap();
        t.a.question_pick(&t.w, 0).unwrap();
        assert_eq!(t.picked(), [true, false, true]);
        // Back and forth keeps both the choice and the unconfirmed picks.
        t.a.question_back(&t.w);
        assert_eq!(t.picked(), [false, true]);
        t.a.question_next(&t.w).unwrap();
        assert_eq!(t.picked(), [true, false, true]);
        assert!(t.sent().is_empty());
        t.a.question_next(&t.w).unwrap();
        assert_eq!(
            t.prompts(),
            ["My answers:\n1. Database? → Postgres\n2. Platforms? → Linux, macOS"]
        );
        assert!(t.card().is_none());

        t.open(chat(REPLY));
        t.write("MariaDB");
        t.a.question_next(&t.w).unwrap();
        assert_eq!(t.w.get_question_own(), "");
        t.write("Android");
        t.a.question_back(&t.w);
        assert_eq!(t.w.get_question_own(), "MariaDB");
        t.a.question_next(&t.w).unwrap();
        assert_eq!(t.w.get_question_own(), "Android");
        t.a.question_next(&t.w).unwrap();
        assert_eq!(
            t.prompts(),
            ["My answers:\n1. Database? → MariaDB\n2. Platforms? → Android"]
        );
    }

    #[test]
    fn use_recommended_answers_what_is_open() {
        let mut t = setup();
        t.open(chat(REPLY));
        t.a.question_recommended(&t.w).unwrap();
        assert_eq!(
            t.prompts(),
            ["My answers:\n1. Database? → SQLite\n2. Platforms? → Linux"]
        );
    }

    #[test]
    fn a_failed_send_keeps_the_answers() {
        let mut t = setup();
        t.open(chat(REPLY));
        t.a.question_pick(&t.w, 1).unwrap();
        t.a.question_pick(&t.w, 1).unwrap();
        // Offline: nothing is sent and nothing is lost.
        t.w.set_online(false);
        t.a.question_next(&t.w).unwrap();
        assert!(t.sent().is_empty());
        assert_eq!(t.picked(), [false, true, false]);
        t.w.set_online(true);
        t.a.question_next(&t.w).unwrap();
        assert_eq!(t.prompts().len(), 1);
        assert!(t.card().is_none());
        // No reply from the VM: the card is back.
        t.a.sending_state.as_mut().unwrap().started -= HOLD;
        t.a.poll(&t.w);
        assert_eq!(t.picked(), [false, true, false]);
        assert!(!t.w.get_running());
        t.a.question_next(&t.w).unwrap();
        assert_eq!(
            t.prompts(),
            ["My answers:\n1. Database? → Postgres\n2. Platforms? → Windows"]
        );
    }

    #[test]
    fn answers_elsewhere_a_new_turn_and_an_ordinary_message_remove_the_card() {
        let mut t = setup();
        t.open(chat(REPLY));
        // From the desktop.
        t.receive(user("My answers:\n1. Database? → SQLite"));
        assert!(t.card().is_none());
        assert!(t.a.questions.is_empty());

        t.open(chat(REPLY));
        t.receive(E::Started {
            conversation_id: "next".into(),
        });
        assert!(t.card().is_none(), "a new turn");

        t.open(chat(REPLY));
        t.a.send_text(&t.w, "Something else".into()).unwrap();
        t.a.show_questions(&t.w);
        assert!(t.card().is_none());
        assert_eq!(t.prompts(), ["Something else"]);
    }

    #[test]
    fn a_refresh_keeps_the_choices_and_chats_never_share_them() {
        let mut t = setup();
        let first = chat(REPLY);
        let first_id = first.info.session_id;
        t.a.daemon = vec![first.info.clone()];
        t.open(first);
        t.a.question_pick(&t.w, 1).unwrap();
        t.a.question_pick(&t.w, 2).unwrap();
        // A harmless redraw, and a replay of the whole chat.
        let c = t.a.chat.as_mut().unwrap();
        show_chat(&t.w, c);
        t.a.show_questions(&t.w);
        assert_eq!(t.picked(), [false, false, true]);
        let c = t.a.chat.as_mut().unwrap();
        c.history(vec![]);
        t.a.show_questions(&t.w);
        assert!(t.card().is_none());
        let c = t.a.chat.as_mut().unwrap();
        event(c, user("Build it"));
        event(c, E::Text { text: REPLY.into() });
        c.info.running = false;
        t.a.show_questions(&t.w);
        assert_eq!(t.picked(), [false, false, true]);

        let other = chat("No questions here.");
        t.open(other);
        assert!(t.card().is_none());
        assert_ne!(t.w.get_chat_id().as_str(), first_id.to_string());

        let mut again = chat(REPLY);
        again.info.session_id = first_id;
        t.a.list(&t.w);
        t.open(again);
        assert_eq!(t.card().unwrap().index, 1);
        assert_eq!(t.picked(), [false, false, true]);
    }

    #[test]
    fn computer_chats_answer_to_the_computer() {
        let mut t = setup();
        t.a.computers.current = Some(Uuid::new_v4());
        t.open(chat(REPLY));
        t.a.question_recommended(&t.w).unwrap();
        assert!(matches!(
            t.sent().as_slice(),
            [ClientMsg::ComputerSend { text, .. }] if text.starts_with("My answers:")
        ));
    }

    #[test]
    fn helper_and_read_only_chats_have_no_card() {
        let mut t = setup();
        let mut helper = chat(REPLY);
        helper.helper = Some(chat::HelperChat {
            parent: Uuid::new_v4(),
            status: sc_core::RunStatus::Done,
            from: None,
        });
        t.open(helper);
        assert!(t.card().is_none());
        assert!(!t.shown_text().contains("```"));
        t.open(chat(REPLY));
        t.w.set_readonly("Read-only".into());
        t.a.show_questions(&t.w);
        assert!(t.card().is_none());
    }

    #[test]
    fn a_streaming_block_is_hidden_from_the_first_backtick() {
        let reply = "Pick one.\n\n```questions\n[{\"question\":\"A?\",\"options\":[\"B\"]}]\n```";
        let mut t = setup();
        t.open(Chat::new(session("/repo", 0, "", false), None, None));
        t.receive(user("Go"));
        for c in reply.chars() {
            t.receive(E::TextDelta { text: c.into() });
            let shown = t.shown_text();
            assert!(!shown.contains('`'), "{shown:?}");
            assert!(!shown.contains("options"), "{shown:?}");
        }
        assert!(t.card().is_none(), "still running");
        t.receive(E::Text { text: reply.into() });
        assert_eq!(t.bubble(0).body, "Pick one.");
    }

    #[test]
    fn only_question_blocks_are_hidden() {
        let text = |s: &str| shown(s, false).text.into_owned();
        for plain in [
            "Use a ```questions block at the end.",
            "````md\n```questions\n[]\n```\n````",
            "```rust\nlet a = 1;\n```",
            "Text\n```",
        ] {
            assert_eq!(text(plain), plain);
        }
        let only = "```questions\n[{\"question\":\"A?\"}]\n```";
        assert_eq!(text(only), ASKED);
        assert!(!shown(only, false).copyable);
        assert_eq!(
            text("Hi\n```questions\nnot json\n```"),
            format!("Hi\n\n{UNREADABLE}")
        );
        assert_eq!(text("Hi\n```questions\n[{"), format!("Hi\n\n{UNREADABLE}"));
        assert_eq!(text("Hi ```questions\n[{\"question\":\"A?\"}]```"), "Hi");
        assert_eq!(shown("Hi\n```ques", true).text, "Hi");
        assert_eq!(shown("```questions\n[{", true).text, WRITING);
    }
}
