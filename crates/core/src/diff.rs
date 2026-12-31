//! Tolkar `git diff` för en fil till rader med gamla och nya radnummer.

/// Längre rader än så kapas i vyn (minifierade filer).
pub const MAX_LINE_CHARS: usize = 2000;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Kind {
    Context,
    Add,
    Del,
    /// Börjar ett nytt stycke av filen.
    Hunk,
    /// Besked om filen, t.ex. att den är binär.
    Note,
    /// I hela filen: här har rader tagits bort.
    Removed,
}

impl Kind {
    pub fn id(self) -> &'static str {
        match self {
            Kind::Context => "ctx",
            Kind::Add => "add",
            Kind::Del => "del",
            Kind::Hunk => "hunk",
            Kind::Note => "note",
            Kind::Removed => "removed",
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Line {
    pub kind: Kind,
    pub old: Option<u32>,
    pub new: Option<u32>,
    pub text: String,
}

impl Line {
    fn note(kind: Kind, text: impl Into<String>) -> Line {
        Line {
            kind,
            old: None,
            new: None,
            text: text.into(),
        }
    }
}

/// Tabbar blir blanksteg, så att bredden kan räknas i tecken.
fn shown(text: &str) -> String {
    let mut out = String::new();
    for (count, c) in text.chars().enumerate() {
        if count >= MAX_LINE_CHARS || out.len() >= 4 * MAX_LINE_CHARS {
            out.push('…');
            break;
        }
        match c {
            '\t' => out.push_str("    "),
            c if c.is_control() => out.push(' '),
            c => out.push(c),
        }
    }
    out
}

/// `@@ -12,7 +14,9 @@ fn name` som (12, 7, 14, 9, "fn name").
fn hunk_header(line: &str) -> Option<(u32, u32, u32, u32, &str)> {
    let rest = line.strip_prefix("@@ -")?;
    let (ranges, context) = rest.split_once(" @@")?;
    let (old, new) = ranges.split_once(" +")?;
    let range = |r: &str| -> Option<(u32, u32)> {
        match r.split_once(',') {
            Some((start, len)) => Some((start.parse().ok()?, len.parse().ok()?)),
            None => Some((r.parse().ok()?, 1)),
        }
    };
    let ((a, b), (c, d)) = (range(old)?, range(new)?);
    Some((a, b, c, d, context.trim()))
}

pub fn parse(diff: &str) -> Vec<Line> {
    let mut out = Vec::new();
    // Radnummer och antal rader som återstår av stycket. Innehållet får börja med `+++`.
    let (mut old, mut new, mut old_left, mut new_left) = (0u32, 0u32, 0u32, 0u32);
    for raw in diff.lines() {
        let raw = raw.strip_suffix('\r').unwrap_or(raw);
        if old_left > 0 || new_left > 0 {
            let mut chars = raw.chars();
            let sign = chars.next().unwrap_or(' ');
            let text = shown(chars.as_str());
            match sign {
                '+' => {
                    out.push(Line {
                        kind: Kind::Add,
                        old: None,
                        new: Some(new),
                        text,
                    });
                    new = new.saturating_add(1);
                    new_left = new_left.saturating_sub(1);
                    continue;
                }
                '-' => {
                    out.push(Line {
                        kind: Kind::Del,
                        old: Some(old),
                        new: None,
                        text,
                    });
                    old = old.saturating_add(1);
                    old_left = old_left.saturating_sub(1);
                    continue;
                }
                ' ' => {
                    out.push(Line {
                        kind: Kind::Context,
                        old: Some(old),
                        new: Some(new),
                        text,
                    });
                    old = old.saturating_add(1);
                    new = new.saturating_add(1);
                    old_left = old_left.saturating_sub(1);
                    new_left = new_left.saturating_sub(1);
                    continue;
                }
                '\\' => {
                    out.push(Line::note(Kind::Note, "No newline at end of file"));
                    continue;
                }
                // Stycket var kortare än rubriken sa.
                _ => (old_left, new_left) = (0, 0),
            }
        }
        if let Some((a, b, c, d, context)) = hunk_header(raw) {
            (old, old_left, new, new_left) = (a, b, c, d);
            let range = match d {
                0 if c == 0 => "Removed lines".to_string(),
                0 => format!("Removed after line {c}"),
                1 => format!("Line {c}"),
                _ => format!("Lines {c}–{}", c.saturating_add(d - 1)),
            };
            let title = if context.is_empty() {
                range
            } else {
                format!("{range}  ·  {}", shown(context))
            };
            out.push(Line::note(Kind::Hunk, title));
        } else if raw.starts_with('\\') {
            out.push(Line::note(Kind::Note, "No newline at end of file"));
        } else if let Some(path) = raw.strip_prefix("rename from ") {
            out.push(Line::note(
                Kind::Note,
                format!("Renamed from {}", shown(path)),
            ));
        } else if let Some(mode) = raw.strip_prefix("new mode ") {
            out.push(Line::note(
                Kind::Note,
                format!("File mode changed to {mode}"),
            ));
        } else if raw.starts_with("Binary files ") || raw.starts_with("GIT binary patch") {
            out.push(Line::note(Kind::Note, "Binary file: no preview."));
        } else if ![
            "diff --git ",
            "index ",
            "--- ",
            "+++ ",
            "old mode ",
            "new file mode ",
            "deleted file mode ",
            "rename to ",
            "similarity index ",
            "dissimilarity index ",
        ]
        .iter()
        .any(|header| raw.starts_with(header))
            && !raw.is_empty()
        {
            out.push(Line::note(Kind::Note, shown(raw)));
        }
    }
    out
}

/// Den nuvarande filen: borttagna rader blir ett märke där de stod. Förutsätter en diff
/// med hela filen som sammanhang.
pub fn whole_file(lines: Vec<Line>) -> Vec<Line> {
    let deleted = lines.iter().any(|l| l.kind == Kind::Del)
        && !lines
            .iter()
            .any(|l| matches!(l.kind, Kind::Add | Kind::Context));
    if deleted {
        return vec![Line::note(
            Kind::Note,
            "This file was deleted, so there is no current version. See Changes.",
        )];
    }
    let mut out = Vec::new();
    let mut removed = 0usize;
    let flush = |out: &mut Vec<Line>, removed: &mut usize| {
        if *removed > 0 {
            let s = if *removed == 1 { "" } else { "s" };
            out.push(Line::note(
                Kind::Removed,
                format!("{removed} line{s} removed here"),
            ));
            *removed = 0;
        }
    };
    for line in lines {
        match line.kind {
            Kind::Del => removed += 1,
            Kind::Hunk => {}
            _ => {
                flush(&mut out, &mut removed);
                out.push(line);
            }
        }
    }
    flush(&mut out, &mut removed);
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    const DIFF: &str = "diff --git a/a.rs b/a.rs\nindex 111..222 100644\n--- a/a.rs\n+++ b/a.rs\n\
        @@ -1,4 +1,4 @@ fn main()\n one\r\n-two\r\n--- not a header\n+TWO\n+++ also content\n\tfour\n\
        @@ -20 +20,0 @@\n-gone\n\\ No newline at end of file\n";

    fn brief(lines: &[Line]) -> Vec<(&str, Option<u32>, Option<u32>, &str)> {
        lines
            .iter()
            .map(|l| (l.kind.id(), l.old, l.new, l.text.as_str()))
            .collect()
    }

    #[test]
    fn numbers_lines_and_keeps_content_that_looks_like_headers() {
        let lines = parse(&DIFF.replace("\n\tfour", "\n \tfour"));
        assert_eq!(
            brief(&lines),
            [
                ("hunk", None, None, "Lines 1–4  ·  fn main()"),
                ("ctx", Some(1), Some(1), "one"),
                ("del", Some(2), None, "two"),
                ("del", Some(3), None, "-- not a header"),
                ("add", None, Some(2), "TWO"),
                ("add", None, Some(3), "++ also content"),
                ("ctx", Some(4), Some(4), "    four"),
                ("hunk", None, None, "Removed after line 20"),
                ("del", Some(20), None, "gone"),
                ("note", None, None, "No newline at end of file"),
            ]
        );
    }

    #[test]
    fn whole_file_marks_where_lines_were_removed() {
        let lines = whole_file(parse(&DIFF.replace("\n\tfour", "\n \tfour")));
        let kinds: Vec<_> = lines.iter().map(|l| l.kind.id()).collect();
        assert_eq!(
            kinds,
            ["ctx", "removed", "add", "add", "ctx", "removed", "note"]
        );
        assert_eq!(lines[1].text, "2 lines removed here");
        assert_eq!(lines[5].text, "1 line removed here");

        let gone = whole_file(parse("@@ -1,2 +0,0 @@\n-a\n-b\n"));
        assert_eq!(gone.len(), 1);
        assert!(gone[0].text.contains("deleted"));
    }

    #[test]
    fn headers_become_notes_and_long_lines_are_cut() {
        let lines =
            parse("diff --git a/x b/y\nsimilarity index 100%\nrename from x\nrename to y\n");
        assert_eq!(brief(&lines), [("note", None, None, "Renamed from x")]);
        let binary = parse("diff --git a/p b/p\nBinary files a/p and b/p differ\n");
        assert_eq!(binary[0].text, "Binary file: no preview.");
        let long = parse(&format!("@@ -0,0 +1 @@\n+{}\n", "å".repeat(5000)));
        assert_eq!(long[1].text.chars().count(), MAX_LINE_CHARS + 1);
    }
}
