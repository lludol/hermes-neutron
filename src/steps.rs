//! What a subagent has done so far, read from the log that Hermes writes about it. It knows nothing of the UI or of the
//! connection.
//!
//! Hermes gives only the end of the log, so what was there before is kept as long as the two still overlap.

/// One line of the log, or two for a tool: that it started, and what it gave back. Hermes makes each a single line, and
/// shortens it.
#[derive(Clone, Debug, PartialEq)]
pub enum Step {
    /// What the subagent has to do.
    Task(String),
    Text(String),
    Thought(String),
    Tool {
        name: String,
        /// What it works on.
        input: String,
        /// There is none as long as it runs.
        result: Option<Outcome>,
    },
    /// Why the subagent ended early.
    Error(String),
}

#[derive(Clone, Debug, PartialEq)]
pub struct Outcome {
    pub text: String,
    pub has_failed: bool,
}

#[derive(Default)]
pub struct Log {
    lines: Vec<String>,
    steps: Vec<Step>,
    /// Hermes didn't give the first lines.
    pub starts_late: bool,
}

/// What changed in the steps.
#[derive(Debug, PartialEq)]
pub enum Change {
    Nothing,
    /// The steps from this one on are others.
    From(usize),
    /// None of them has to do with what was there before.
    All,
}

impl Log {
    pub fn steps(&self) -> &[Step] {
        &self.steps
    }

    /// Takes over what Hermes answered. If it `is_cut`, that is only the end of the log.
    pub fn read(&mut self, text: &str, is_cut: bool) -> Change {
        // The first line can begin anywhere then, and the last one can still be written.
        let text = if is_cut { text.split_once('\n').map_or("", |(_, rest)| rest) } else { text };
        let Some((text, _)) = text.rsplit_once('\n') else { return Change::Nothing };
        let new = text.split('\n').map(str::to_owned).collect::<Vec<_>>();
        let known = (0..self.lines.len()).find(|start| new.starts_with(&self.lines[*start..]));
        let is_same = match known {
            Some(start) => {
                self.lines.truncate(start);
                true
            }
            None => {
                // Too much was written meanwhile, or the subagent was sent off again.
                self.lines.clear();
                self.starts_late = is_cut;
                false
            }
        };
        self.lines.extend(new);
        let steps = steps(&self.lines);
        let old = std::mem::replace(&mut self.steps, steps);
        let first = old.iter().zip(&self.steps).take_while(|(old, new)| old == new).count();
        match is_same || old.is_empty() {
            false => Change::All,
            true if first == old.len() && first == self.steps.len() => Change::Nothing,
            true => Change::From(first),
        }
    }
}

fn steps(lines: &[String]) -> Vec<Step> {
    let mut steps: Vec<Step> = Vec::new();
    for line in lines {
        let Some((role, text)) = parts(line) else {
            // Before the first step, these are the title of the log.
            if let Some(last) = steps.last_mut() {
                last.add(line);
            }
            continue;
        };
        match role {
            "user" => steps.push(Step::Task(text.strip_prefix("kickoff: ").unwrap_or(text).to_owned())),
            // It has the task once more.
            "start" => {}
            "think" => steps.push(Step::Thought(text.to_owned())),
            "tool" => {
                let call = text.strip_prefix("-> ").unwrap_or(text);
                let (name, input) = call.split_once('(').unwrap_or((call, ""));
                let input = input.strip_suffix(')').unwrap_or(input).to_owned();
                steps.push(Step::Tool { name: name.to_owned(), input, result: None });
            }
            "result" => {
                let (what, text) = text.split_once(':').unwrap_or((text, ""));
                let (name, state) = what.split_once(' ').unwrap_or((what, ""));
                let has_failed = state.starts_with("ERROR");
                let outcome = Some(Outcome { text: text.trim().to_owned(), has_failed });
                // Tools can run beside each other.
                let waiting = steps.iter_mut().find_map(|step| match step {
                    Step::Tool { name: it, result: result @ None, .. } if it == name => Some(result),
                    _ => None,
                });
                match waiting {
                    Some(result) => *result = outcome,
                    None => steps.push(Step::Tool {
                        name: name.to_owned(),
                        input: String::new(),
                        result: outcome,
                    }),
                }
            }
            // How it ended is said by Hermes besides, and all but the reason is only for programs.
            "final" => {
                if let Some((_, error)) = text.split_once("error: ").filter(|_| text.starts_with("end ")) {
                    steps.push(Step::Error(error.to_owned()));
                }
            }
            _ => steps.push(Step::Text(text.to_owned())),
        }
    }
    steps
}

/// The role and the text of a line such as `09:12:44 assistant| Done`.
fn parts(line: &str) -> Option<(&str, &str)> {
    let (time, rest) = line.split_at_checked(9)?;
    let is_time = time.bytes().enumerate().all(|(index, it)| match index {
        2 | 5 => it == b':',
        8 => it == b' ',
        _ => it.is_ascii_digit(),
    });
    let (role, text) = rest.split_once('|').filter(|_| is_time)?;
    Some((role.trim_end(), text.strip_prefix(' ').unwrap_or(text)))
}

impl Step {
    fn add(&mut self, line: &str) {
        let text = match self {
            Self::Task(text) | Self::Text(text) | Self::Thought(text) | Self::Error(text) => text,
            Self::Tool { result: Some(outcome), .. } => &mut outcome.text,
            Self::Tool { input, .. } => input,
        };
        text.push('\n');
        text.push_str(line);
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::random::{self, letters};
    use proptest::prelude::*;

    const HEAD: &str = "=== Hermes subagent live transcript ===\ndelegation: d-1   task: 0\ngoal: Look\n\
        started: 2026-01-02 09:00:00\n(append-only; streams while the subagent runs)\n====\n\
        09:00:00 user     | kickoff: Look | context: Be quick\n09:00:01 start    | Look\n";

    fn tool(name: &str, input: &str, result: Option<(&str, bool)>) -> Step {
        let result = result.map(|(text, has_failed)| Outcome { text: text.into(), has_failed });
        Step::Tool { name: name.into(), input: input.into(), result }
    }

    #[test]
    fn reads_all_kinds_of_lines() {
        let mut log = Log::default();
        let text = "09:00:02 think    | Where is it?\n09:00:03 tool     | -> terminal(ls (all))\n\
            09:00:03 tool     | -> read_file(a.txt)\n09:00:04 result   | read_file ERROR 0.1s: No file: a.txt\n\
            09:00:05 result   | terminal ok 2.0s: a | b\n09:00:06 assistant| It is **here** …(+9 chars)\n\
            09:00:07 final    | status=failed duration=7s summary: No\n\
            09:00:07 final    | end status=failed exit_reason=error error: The model is gone\n";
        assert_eq!(log.read(&format!("{HEAD}{text}"), false), Change::From(0));
        let expected = [
            Step::Task("Look | context: Be quick".into()),
            Step::Thought("Where is it?".into()),
            tool("terminal", "ls (all)", Some(("a | b", false))),
            tool("read_file", "a.txt", Some(("No file: a.txt", true))),
            Step::Text("It is **here** …(+9 chars)".into()),
            Step::Error("The model is gone".into()),
        ];
        assert_eq!(log.steps(), expected);
        assert!(!log.starts_late);
    }

    #[test]
    fn says_which_steps_changed() {
        let mut log = Log::default();
        let first = format!("{HEAD}09:00:03 tool     | -> terminal(ls)\n");
        log.read(&first, false);
        assert_eq!(log.read(&first, false), Change::Nothing);
        // The last line is still being written.
        assert_eq!(log.read(&format!("{first}09:00:04 resu"), false), Change::Nothing);
        let second = format!("{first}09:00:04 result   | terminal ok: a\n09:00:05 assistant| Done\n");
        assert_eq!(log.read(&second, false), Change::From(1));
        assert_eq!(log.steps().len(), 3);
        assert_eq!(log.read("", false), Change::Nothing, "a log that was emptied");
        assert_eq!(log.steps().len(), 3);
    }

    #[test]
    fn keeps_what_hermes_does_not_give_any_more() {
        let mut log = Log::default();
        let line = |index: usize| format!("09:00:{index:02} assistant| Text {index}\n");
        let part =
            |lines: std::ops::Range<usize>| format!("half a line\n{}", lines.map(line).collect::<String>());
        log.read(&format!("{HEAD}{}", (2..10).map(line).collect::<String>()), false);
        assert_eq!(log.read(&part(6..14), true), Change::From(9));
        assert_eq!((log.steps().len(), log.starts_late), (13, false));
        // Too much was written since then.
        assert_eq!(log.read(&part(20..24), true), Change::All);
        assert_eq!((log.steps().len(), log.starts_late), (4, true));
        // The subagent was sent off again.
        assert_eq!(log.read(HEAD, false), Change::All);
        assert_eq!((log.steps().len(), log.starts_late), (1, false));
    }

    proptest! {
        /// Wherever Hermes cuts its log, nothing panics, and what is read in two parts is the same as all at once.
        #[test]
        fn loses_nothing(
            texts in proptest::collection::vec(random::text(&["|", "(", ")", ": ", "09:00:00 tool     | ", "-> ", " ok"]), 1..8),
            split in any::<proptest::sample::Index>(),
            cut in any::<proptest::sample::Index>(),
        ) {
            let roles = ["think", "assistant", "tool", "result"];
            let lines = texts.iter().enumerate().map(|(index, text)| {
                format!("09:00:{index:02} {:<9}| {}\n", roles[index % 4], text.replace(['\n', '\r'], " "))
            });
            let lines = lines.collect::<Vec<_>>();
            let whole = lines.concat();
            let mut at_once = Log::default();
            at_once.read(&whole, false);
            let shown = at_once.steps().iter().map(|step| match step {
                Step::Tool { name, input, result } => format!("{name}{input}{}", result.as_ref().map_or("", |it| &it.text)),
                Step::Task(text) | Step::Text(text) | Step::Thought(text) | Step::Error(text) => text.clone(),
            });
            let shown = letters(&shown.collect::<String>());
            let texts = texts.iter().enumerate().filter(|(index, _)| index % 4 < 2);
            for (_, text) in texts {
                prop_assert!(shown.contains(&letters(text)));
            }

            let split = split.index(lines.len());
            let mut parts = Log::default();
            parts.read(&lines[..=split].concat(), false);
            let from = lines[..split].concat().len();
            // The cut is before a line that is known.
            let cut = whole.floor_char_boundary(cut.index(from + 1));
            parts.read(&format!("\n{}", &whole[cut..]), true);
            if cut == from || split == 0 {
                prop_assert_eq!(parts.steps(), at_once.steps());
            }
            let mut anywhere = Log::default();
            anywhere.read(&whole[cut..], true);
        }
    }
}
