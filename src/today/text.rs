//! What the tab Today says about a task, in a few words. It knows nothing of the UI.

use crate::{
    ago::{time_of_day, when},
    board::{known::Found, plain},
    ids::KanbanId,
};
use jiff::{Timestamp, tz::TimeZone};

/// The most of a reason that is drawn. Two lines never need more.
const MOST_REASON: usize = 600;

/// Why a task is blocked, in the words of this app.
pub fn kind(found: &Found) -> &'static str {
    // The kind is the one of the last worker that said something, and stays when Hermes itself gives up later.
    let kind = if found.task.is_some_and(|task| task.has_failed) { "" } else { &*found.brief.kind };
    match kind {
        "needs_input" => "Waits for your answer",
        "capability" => "Can't do this itself",
        "transient" => "Temporary problem",
        _ => "Blocked",
    }
}

/// The start of what the agent wrote when it stopped, or of the error if Hermes stopped it.
pub fn reason(found: &Found) -> String {
    let Some(task) = found.task else { return String::new() };
    let why = plain(&with_ends(&task.why));
    let why = if why.is_empty() { plain(&with_ends(&task.facts.failure)) } else { why };
    why.chars().take(MOST_REASON).collect()
}

/// Puts a dot between parts that would run into each other in one line, such as the items of a list.
fn with_ends(text: &str) -> String {
    let (mut whole, mut is_after_blank) = (String::new(), false);
    // Only the start is shown, and a text can have any length.
    for line in text.lines().take(20) {
        let begins = line.trim_start();
        if begins.is_empty() {
            is_after_blank = true;
            continue;
        }
        let rest = begins.trim_start_matches(|it: char| it.is_ascii_digit());
        let is_item = ["- ", "* ", "+ "].iter().any(|it| begins.starts_with(it))
            || rest.len() < begins.len() && rest.starts_with(". ");
        let is_open = whole.trim_end_matches(['*', '_', '`']).ends_with(char::is_alphanumeric);
        if (is_item || is_after_blank) && is_open {
            whole.push_str(" ·");
        }
        whole.push_str(if whole.is_empty() { "" } else { "\n" });
        whole.push_str(line);
        is_after_blank = false;
    }
    whole
}

/// What a task waits for, if that is known. `title_of_open` gives the title of a task of the same board that isn't done, or
/// says that it is done or isn't there.
pub fn waits_for(
    found: &Found,
    title_of_open: impl Fn(&KanbanId) -> Option<Option<String>>,
    now: Timestamp,
    zone: &TimeZone,
) -> Option<String> {
    match &*found.brief.status {
        "ready" => Some("Starts soon".into()),
        "scheduled" => until(found.facts?.until?, now, zone),
        "todo" => {
            let open = found.task?.before.iter().find_map(|before| match title_of_open(&before.id) {
                Some(title) => title,
                None => (!before.is_done).then(|| before.title.clone()),
            });
            open.filter(|title| !title.is_empty()).map(|title| format!("After “{title}”"))
        }
        // The app doesn't know this state, and only says what Hermes calls it.
        _ => found.brief.card.word.as_ref().map(|it| it.to_string()),
    }
}

/// A time that is over says nothing: Hermes can have put the task off once more.
fn until(at: f64, now: Timestamp, zone: &TimeZone) -> Option<String> {
    let at = Timestamp::from_second(at as i64).ok().filter(|at| *at > now)?;
    let text = when(at, now, zone);
    Some(if text.starts_with("Today") {
        format!("Until {}", time_of_day(at, zone))
    } else {
        format!("Until {}", text.replacen("Tomorrow", "tomorrow", 1))
    })
}

/// The first sentence of a result in one line, without the signs of Markdown. A title before it says too little.
pub fn first_sentence(text: &str) -> String {
    let is_title = |line: &str| {
        let line = line.trim();
        line.starts_with('#') || line.starts_with("**") && line.trim_end_matches(':').ends_with("**")
    };
    let has_words = |line: &&str| line.chars().any(char::is_alphanumeric);
    let mut lines = text.lines().filter(has_words);
    let Some(first) = lines.next() else { return String::new() };
    let line = if is_title(first) { lines.find(|line| !is_title(line)).unwrap_or(first) } else { first };
    let line = plain(line);
    let mut from = 0;
    while let Some((index, sign)) = line[from..].char_indices().find(|(_, it)| ".!?。！？".contains(*it)) {
        let end = from + index + sign.len_utf8();
        from = end;
        let last = line[..end - sign.len_utf8()].split_whitespace().next_back().unwrap_or_default();
        // `3.`, `e.g.` and `Dr. Hill` aren't the end of one.
        let is_short = sign == '.' && (last.chars().count() < 3 || last.contains('.'));
        let is_wide = !sign.is_ascii();
        let next = line[end..].chars().next();
        if is_wide || !is_short && next.is_none_or(char::is_whitespace) {
            return line[..end].to_owned();
        }
    }
    line
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::random;
    use proptest::prelude::*;

    #[test]
    fn the_first_sentence_says_what_came_out() {
        for (text, sentence) in [
            ("Six beds are planned. Three are sown.", "Six beds are planned."),
            ("# Result\n\n**Six** beds are `planned`.\nMore", "Six beds are planned."),
            ("**Done**\n- Two tools fit! They cost nothing.", "Two tools fit!"),
            ("It costs 3.50 a month, e.g. for Dr. Hill. Good.", "It costs 3.50 a month, e.g. for Dr. Hill."),
            ("See [the plan](https://a.example/b.c). Then go", "See the plan."),
            ("完成了。还有更多。", "完成了。"),
            ("No end", "No end"),
            ("# Only a title", "Only a title"),
            ("1. Dig\n2. Sow", "1. Dig"),
            ("", ""),
            ("---\n\n***", ""),
        ] {
            assert_eq!(first_sentence(text), sentence, "{text}");
        }
    }

    #[test]
    fn says_until_when_only_if_that_is_to_come() {
        let (zone, now) = (TimeZone::UTC, "2026-07-01T12:00:00Z".parse::<Timestamp>().unwrap());
        let until = |hours: i64| until((now.as_second() + hours * 3600) as f64, now, &zone);
        assert_eq!(until(2).as_deref(), Some("Until 14:00"));
        assert_eq!(until(22).as_deref(), Some("Until tomorrow at 10:00"));
        assert_eq!(until(50).as_deref(), Some("Until Fri 3 Jul at 14:00"));
        assert_eq!((until(0), until(-1)), (None, None));
        assert_eq!(super::until(f64::MAX, now, &zone), None);
    }

    const MARKS: &[&str] =
        &["# ", "**", "- ", "1. ", ". ", "! ", "。", "`", "[a](https://a.example)", "|", "---"];

    #[test]
    fn the_items_of_a_reason_stay_apart() {
        for (text, line) in [
            (
                "Which one?\n\n- **Green** fits\n- Blue is *easier*\n\nTell me",
                "Which one? Green fits · Blue is easier · Tell me",
            ),
            ("1. Green\n2. Blue", "1. Green · 2. Blue"),
            // Some break their lines at a width.
            ("The mail account\nrefuses it", "The mail account refuses it"),
            ("\n \n", ""),
        ] {
            assert_eq!(plain(&with_ends(text)), line, "{text:?}");
        }
    }

    proptest! {
        #[test]
        fn random_reasons_lose_no_letter(text in random::text(MARKS)) {
            // What is behind the first lines isn't shown.
            let start = text.lines().take(20).collect::<Vec<_>>().join("\n");
            let letters = |text: &str| random::letters(text).replace('·', "");
            prop_assert_eq!(letters(&with_ends(&text)), letters(&start));
        }

        #[test]
        fn random_results_give_one_line(text in random::text(MARKS)) {
            let sentence = first_sentence(&text);
            prop_assert!(!sentence.contains('\n'));
            // Nothing in it is made up.
            let all = random::letters(&text);
            prop_assert!(sentence.chars().filter(|it| it.is_alphanumeric()).all(|it| all.contains(it)));
        }
    }
}
