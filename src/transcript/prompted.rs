//! The long texts that Hermes makes of `/plan`, `/learn`, `/init` and of the call of a skill, and what the user wrote for
//! them. Hermes stores the whole text, and says the short one only for a skill, once its turn has begun.
//!
//! What a person wrote is never hidden. So a text that isn't what Hermes makes stays as it is, and so does all that is
//! before or after it.

use std::ops::Range;

/// How such a text looks: what it starts with, what is right before and after the words of the user, and its end.
struct Form {
    command: &'static str,
    start: &'static str,
    before: &'static str,
    after: &'static str,
    /// What the words are if the user wrote none.
    none: &'static str,
    end: &'static str,
}

const FORMS: [Form; 2] = [
    Form {
        command: "/plan",
        start: "[/plan — plan mode]\n\n",
        before: "\nTask to plan:\n",
        after: "\n\nWrite the plan for an implementer with zero context",
        none: "",
        end: "do not start executing in this turn.",
    },
    Form {
        command: "/learn",
        start: "[/learn] The user wants you to learn a reusable skill from the request below, and save it.\n\n",
        before: "THE REQUEST:\n",
        after: "\n\nThe request is open-ended and may mix two kinds of content",
        none: "the workflow we just went through in this conversation — review the steps taken and distill them \
               into a reusable skill",
        end: "list of reference files it can load on demand.",
    },
];

const INIT: &str = "[/init] The user wants you to ";
/// The end of the text without any words of the user.
const INIT_END: &str = "Flat and scannable — no deep nesting.";
const INIT_NOTES: &str = "\n\nUSER NOTES — honor these while authoring (they override the defaults above where they \
                          conflict):\n";

const SKILL: &str = "[IMPORTANT: The user has invoked the \"";
const SKILL_WORDS: &str = "The user has provided the following instruction alongside the skill invocation: ";
const SKILL_NOTE: &str = "\n\n[Runtime note:";

/// The text with the command as the user typed it, if Hermes has made it from one.
pub(super) fn as_typed(text: &str) -> Option<String> {
    let (place, typed) = FORMS.iter().find_map(|form| form.find(text)).or_else(|| init(text))?;
    Some(format!("{}{typed}{}", &text[..place.start], &text[place.end..]))
}

/// The same for the call of a skill that waits in the queue, whose text has nothing else.
pub(super) fn skill_as_typed(text: &str) -> Option<String> {
    let name = text.strip_prefix(SKILL)?.split_once('"')?.0.trim();
    let words = text.rfind(SKILL_WORDS).map(|index| &text[index + SKILL_WORDS.len()..]);
    let words = words.map(|it| it.split_once(SKILL_NOTE).map_or(it, |(words, _)| words));
    let slash = if name.starts_with('/') { "" } else { "/" };
    (!name.is_empty())
        .then(|| format!("{slash}{name} {}", words.unwrap_or_default().trim()).trim_end().to_owned())
}

/// Where a part begins that Hermes may have joined with others.
fn part(text: &str, start: &str) -> Option<usize> {
    let mut places = text.match_indices(start).map(|(index, _)| index);
    places.find(|index| *index == 0 || text[..*index].ends_with("\n\n"))
}

impl Form {
    fn find(&self, text: &str) -> Option<(Range<usize>, String)> {
        let start = part(text, self.start)?;
        // The words can have any of the marks, so they go up to the last ones.
        let end = text.rfind(self.end)? + self.end.len();
        let whole = text.get(start..end)?;
        let words = whole.find(self.before).and_then(|before| {
            let (from, to) = (before + self.before.len(), whole.rfind(self.after)?);
            whole.get(from..to)
        });
        let words = words.map(str::trim).filter(|words| *words != self.none).unwrap_or_default();
        Some((start..end, format!("{} {words}", self.command).trim_end().to_owned()))
    }
}

fn init(text: &str) -> Option<(Range<usize>, String)> {
    let start = part(text, INIT)?;
    // The words are the last thing in it, and can have any of the marks.
    if let Some((before, words)) = text.split_once(INIT_NOTES)
        && before.len() > start
        && before.ends_with(INIT_END)
    {
        return Some((start..text.len(), format!("/init {}", words.trim())));
    }
    let end = text.rfind(INIT_END)? + INIT_END.len();
    text.get(start..end)?;
    Some((start..end, "/init".to_owned()))
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::random::{self, letters};
    use proptest::prelude::*;

    fn plan(task: &str) -> String {
        let task = match task {
            "" => "No explicit task was given with /plan — infer the task from the current conversation.\n"
                .into(),
            task => format!("Task to plan:\n{task}\n"),
        };
        format!(
            "[/plan — plan mode]\n\nFor this turn, you are in PLAN MODE.\n\n{task}\nWrite the plan for an implementer \
             with zero context for the codebase.\n- After saving the plan, reply briefly —\n  but \
             do not start executing in this turn."
        )
    }

    fn learn(request: &str) -> String {
        format!(
            "{}THE REQUEST:\n{request}\n\nThe request is open-ended and may mix two kinds of content, in any \
             order.\n\nWhen done, tell the user the skill name, and the list of reference files it can load on demand.",
            FORMS[1].start
        )
    }

    fn init(notes: &str) -> String {
        let notes = if notes.is_empty() { String::new() } else { format!("{INIT_NOTES}{notes}") };
        format!(
            "{INIT}generate an AGENTS.md file for the project at: /srv/app\n\nQuality bar\n  {INIT_END}{notes}"
        )
    }

    #[test]
    fn shows_what_the_user_typed() {
        let typed = |text: &str| as_typed(text).unwrap();
        assert_eq!(typed(&plan("fix it\n\nand test it")), "/plan fix it\n\nand test it");
        assert_eq!(typed(&plan("")), "/plan");
        assert_eq!(typed(&learn("the docs in /srv")), "/learn the docs in /srv");
        assert_eq!(typed(&learn(FORMS[1].none)), "/learn");
        assert_eq!(typed(&init("")), "/init");
        assert_eq!(typed(&init("use tabs")), "/init use tabs");
        assert_eq!(typed(&format!("one\n\n{}\n\ntwo", plan("x"))), "one\n\n/plan x\n\ntwo");
        assert_eq!(
            typed(&plan("x\n\nWrite the plan for an implementer with zero context")).lines().count(),
            3
        );
        for text in
            ["", "/plan x", "[/plan — plan mode]\n\nwhat is this?", "so [/init] The user wants you to go"]
        {
            assert_eq!(as_typed(text), None, "{text}");
        }
    }

    #[test]
    fn shows_the_call_of_a_skill() {
        let skill = |words: &str| {
            format!("{SKILL}work\" skill, indicating they want you to follow it.]\n\n# Work\n\nSteps{words}")
        };
        assert_eq!(skill_as_typed(&skill("")).unwrap(), "/work");
        let words = format!("\n\n{SKILL_WORDS}fix it{SKILL_NOTE} x]");
        assert_eq!(skill_as_typed(&skill(&words)).unwrap(), "/work fix it");
        assert_eq!(skill_as_typed("[IMPORTANT: Background process 1 ended]"), None);
    }

    proptest! {
        #[test]
        fn loses_no_words(words in random::text(&["\n\n", "[/plan — plan mode]\n\n", "THE REQUEST:\n", INIT_END, INIT])) {
            as_typed(&words);
            skill_as_typed(&format!("{SKILL}{words}"));
            for whole in [plan(&words), learn(&words), init(&words)] {
                if let Some(short) = as_typed(&whole) {
                    prop_assert!(letters(&short).contains(&letters(words.trim())), "{short:?}");
                }
            }
        }
    }
}
