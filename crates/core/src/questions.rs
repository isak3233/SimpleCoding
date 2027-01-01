//! The question flow: an agent ends its reply with a ```questions block (see
//! `workflow_text::QUESTION_PROTOCOL`). The apps show the questions one at a time with buttons
//! and send the answers as the next message.

use serde_json::Value;

#[derive(Debug, Clone, PartialEq)]
pub struct Choice {
    pub label: String,
    pub description: String,
}

#[derive(Debug, Clone, PartialEq)]
pub struct Question {
    pub header: String,
    pub text: String,
    pub options: Vec<Choice>,
    pub multi: bool,
}

/// An ongoing question flow in a chat.
#[derive(Debug, Clone, PartialEq)]
pub struct Flow {
    pub questions: Vec<Question>,
    pub index: usize,
    /// One answer per question (empty = not answered yet).
    pub answers: Vec<String>,
    /// Chosen options of the multi-select question on screen.
    pub picked: Vec<usize>,
}

const FENCE: &str = "```questions";

fn str_of(v: &Value) -> String {
    v.as_str().unwrap_or_default().trim().to_string()
}

fn choice(v: &Value) -> Option<Choice> {
    let c = match v {
        Value::String(s) => Choice {
            label: s.trim().to_string(),
            description: String::new(),
        },
        Value::Object(_) => Choice {
            label: str_of(&v["label"]),
            description: str_of(&v["description"]),
        },
        _ => return None,
    };
    (!c.label.is_empty()).then_some(c)
}

fn question(v: &Value) -> Option<Question> {
    let text = str_of(&v["question"]);
    if text.is_empty() {
        return None;
    }
    Some(Question {
        header: str_of(&v["header"]),
        text,
        options: v["options"]
            .as_array()
            .into_iter()
            .flatten()
            .filter_map(choice)
            .take(8)
            .collect(),
        multi: v["multi"].as_bool().or(v["multiSelect"].as_bool()) == Some(true),
    })
}

/// Where the question block starts and ends in the text (byte indexes), if there is one.
fn block_range(text: &str) -> Option<(usize, usize, usize, usize)> {
    let start = text.rfind(FENCE)?;
    let body_start = start + FENCE.len();
    let rel_end = text[body_start..].find("```")?;
    let body_end = body_start + rel_end;
    Some((start, body_start, body_end, body_end + 3))
}

/// The questions in a reply. Also takes `{"questions": [...]}` (Claude's AskUserQuestion format).
pub fn parse(text: &str) -> Vec<Question> {
    let Some((_, from, to, _)) = block_range(text) else {
        return Vec::new();
    };
    let Ok(v) = serde_json::from_str::<Value>(text[from..to].trim()) else {
        return Vec::new();
    };
    let list = if v.is_array() { &v } else { &v["questions"] };
    list.as_array()
        .into_iter()
        .flatten()
        .filter_map(question)
        .take(6)
        .collect()
}

/// The text without the question block (it is shown as a question flow instead).
pub fn strip(text: &str) -> String {
    match block_range(text) {
        Some((start, _, _, end)) if !parse(text).is_empty() => {
            let mut s = text[..start].trim_end().to_string();
            let rest = text[end..].trim();
            if !rest.is_empty() {
                s.push_str("\n\n");
                s.push_str(rest);
            }
            s
        }
        _ => text.to_string(),
    }
}

impl Flow {
    pub fn new(questions: Vec<Question>) -> Option<Flow> {
        (!questions.is_empty()).then(|| Flow {
            answers: vec![String::new(); questions.len()],
            questions,
            index: 0,
            picked: Vec::new(),
        })
    }

    pub fn current(&self) -> &Question {
        &self.questions[self.index]
    }

    fn advance(&mut self) -> bool {
        self.picked.clear();
        if self.index + 1 < self.questions.len() {
            self.index += 1;
            if let Some(q) = self.questions.get(self.index) {
                let answer = &self.answers[self.index];
                self.picked = q
                    .options
                    .iter()
                    .enumerate()
                    .filter(|(_, o)| answer.split(", ").any(|a| a == o.label))
                    .map(|(i, _)| i)
                    .collect();
            }
            false
        } else {
            true
        }
    }

    /// Chooses an option. Returns `true` when every question is answered.
    pub fn pick(&mut self, option: usize) -> bool {
        let q = self.current().clone();
        if option >= q.options.len() {
            return false;
        }
        if q.multi {
            if let Some(pos) = self.picked.iter().position(|p| *p == option) {
                self.picked.remove(pos);
            } else {
                self.picked.push(option);
            }
            return false;
        }
        self.answers[self.index] = q.options[option].label.clone();
        self.advance()
    }

    /// An own answer, or "Next" for a multi-select question.
    pub fn next(&mut self, text: &str) -> bool {
        let q = self.current().clone();
        let text = text.trim();
        self.answers[self.index] = if !text.is_empty() {
            text.to_string()
        } else if q.multi {
            let mut picked = self.picked.clone();
            picked.sort();
            picked
                .iter()
                .map(|i| q.options[*i].label.clone())
                .collect::<Vec<_>>()
                .join(", ")
        } else {
            return false;
        };
        if self.answers[self.index].is_empty() {
            return false;
        }
        self.advance()
    }

    pub fn back(&mut self) {
        if self.index > 0 {
            self.index -= 1;
            self.picked.clear();
        }
    }

    /// The first (recommended) option for every unanswered question.
    pub fn recommended(&mut self) {
        for (q, a) in self.questions.iter().zip(self.answers.iter_mut()) {
            if a.is_empty()
                && let Some(first) = q.options.first()
            {
                *a = first.label.clone();
            }
        }
        self.index = self.questions.len() - 1;
    }

    #[cfg(test)]
    pub fn complete(&self) -> bool {
        self.answers.iter().all(|a| !a.is_empty())
    }

    /// The message sent back to the agent.
    pub fn answer_text(&self) -> String {
        let mut s = String::from("My answers:\n");
        for (i, (q, a)) in self.questions.iter().zip(&self.answers).enumerate() {
            let a = if a.is_empty() { "(no answer)" } else { a };
            s.push_str(&format!("{}. {} → {}\n", i + 1, q.text, a));
        }
        s.trim_end().to_string()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const REPLY: &str = "I need two decisions.\n\n```questions\n[{\"question\":\"Database?\",\"header\":\"DB\",\"options\":[{\"label\":\"SQLite\",\"description\":\"Recommended\"},\"Postgres\"]},{\"question\":\"Which platforms?\",\"options\":[\"Linux\",\"Windows\",\"macOS\"],\"multi\":true}]\n```\n";

    #[test]
    fn questions_are_parsed_and_hidden_from_the_text() {
        let q = parse(REPLY);
        assert_eq!(q.len(), 2);
        assert_eq!(q[0].options[0].description, "Recommended");
        assert_eq!(q[0].options[1].label, "Postgres");
        assert!(q[1].multi);
        assert_eq!(strip(REPLY), "I need two decisions.");
        assert_eq!(strip("no block"), "no block");
        assert!(parse("```questions\nnot json\n```").is_empty());
    }

    #[test]
    fn flow_collects_answers() {
        let mut f = Flow::new(parse(REPLY)).unwrap();
        assert!(!f.pick(1));
        assert_eq!(f.index, 1);
        assert!(!f.pick(0));
        assert!(!f.pick(2));
        assert!(f.next(""));
        assert_eq!(
            f.answer_text(),
            "My answers:\n1. Database? → Postgres\n2. Which platforms? → Linux, macOS"
        );
    }

    #[test]
    fn recommended_fills_every_open_question() {
        let mut f = Flow::new(parse(REPLY)).unwrap();
        f.recommended();
        assert!(f.complete());
        assert!(f.answer_text().contains("→ SQLite"));
        assert!(f.answer_text().contains("→ Linux"));
        let mut g = Flow::new(parse(REPLY)).unwrap();
        assert!(!g.next("   "));
        assert!(!g.next("MySQL"));
        assert_eq!(g.answers[0], "MySQL");
    }
}
