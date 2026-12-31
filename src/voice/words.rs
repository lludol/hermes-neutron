//! What is read aloud of an answer, and how dictated text goes into the message box.

use crate::refs::Fence;
use std::ops::Range;

/// The first piece is short, so that the voice starts soon. In bytes.
const FIRST: usize = 240;

/// The others are longer, so that the voice keeps its melody. What Hermes sends back for one stays far below what the
/// app reads of an answer.
const MOST: usize = 600;

/// A rest that is shorter goes with the piece before it.
const LEAST: usize = 40;

/// The text of an answer without what nobody wants to hear: code, the rows of tables, addresses, paths and the marks of
/// Markdown. Hermes itself leaves out more, such as hashes. Each line is a paragraph.
pub fn spoken(text: &str) -> String {
    let mut fence = Fence::default();
    let lines = text.lines().filter(|line| !fence.covers(line)).collect::<Vec<_>>();
    let mut spoken = Vec::new();
    let mut is_in_table = false;
    for (index, line) in lines.iter().enumerate() {
        is_in_table &= line.contains('|');
        if is_in_table {
            continue;
        }
        // Only what the columns are about is said.
        is_in_table = line.contains('|') && lines.get(index + 1).is_some_and(|next| is_rule_of_table(next));
        let line = match is_in_table {
            true => {
                let cells = line.split('|').map(str::trim).filter(|it| !it.is_empty());
                sentence(&cells.collect::<Vec<_>>().join(", "))
            }
            false => sentence(without_mark(line)),
        };
        spoken.extend(line);
    }
    spoken.join("\n")
}

/// Whether a line is the one below the titles of a table.
fn is_rule_of_table(line: &str) -> bool {
    line.contains('-') && line.contains('|') && line.chars().all(|it| "|-: \t".contains(it))
}

/// A line without what makes it a title, a quote or an item of a list.
fn without_mark(line: &str) -> &str {
    let line = line.trim_start().trim_start_matches(['>', ' ']).trim_start_matches('#').trim_start();
    let item = ["- ", "* ", "+ "].iter().find_map(|mark| line.strip_prefix(mark)).unwrap_or(line);
    let box_ = ["[ ] ", "[x] ", "[X] "].iter().find_map(|mark| item.trim_start().strip_prefix(mark));
    box_.unwrap_or(item)
}

/// A line as it is said, with a sign at its end that makes the voice pause.
fn sentence(line: &str) -> Option<String> {
    let line = without_links(line);
    let words = line.split_whitespace().filter_map(word).collect::<Vec<_>>();
    // An address that is gone can leave the dot behind it.
    let line = words.join(" ").replace(" .", ".").replace(" ,", ",");
    let line = line.trim_end_matches([':', ' ']);
    if !line.chars().any(char::is_alphanumeric) {
        return None;
    }
    let is_closed = line.trim_end_matches(['"', '”', '’', ')', ']']).ends_with(is_end) || line.ends_with(',');
    Some(if is_closed { line.to_owned() } else { format!("{line}.") })
}

/// A word without its marks, unless it is something that would be spelled.
fn word(word: &str) -> Option<String> {
    let is_mark = |it: char| matches!(it, '`' | '*' | '~' | '\\') || is_picture(it);
    let word = word.chars().filter(|it| !is_mark(*it)).collect::<String>();
    // Between two words, it belongs to a name.
    let core = word.trim_matches('_');
    let start = core.trim_start_matches(['(', '[', '<', '"', '“']);
    let is_path = (start.starts_with('/') || start.starts_with("~/")) && start.len() > 2;
    let is_silent =
        ["http://", "https://", "MEDIA:", "::preview{"].iter().any(|it| start.starts_with(it)) || is_path;
    if is_silent {
        let end = start.chars().next_back().filter(|it| is_end(*it) || *it == ',');
        return end.map(String::from);
    }
    Some(core.to_owned()).filter(|it| !it.is_empty())
}

/// Whether a letter is a small picture, or changes how one looks.
fn is_picture(letter: char) -> bool {
    matches!(letter as u32, 0x1f000..=0x1faff | 0x2600..=0x27bf | 0xfe0f | 0x200d | 0xe0020..=0xe007f)
}

fn is_end(letter: char) -> bool {
    matches!(letter, '.' | '!' | '?' | '…' | '。' | '！' | '？')
}

/// The text of the links, without where they lead to, and nothing of images.
fn without_links(line: &str) -> String {
    let mut text = String::with_capacity(line.len());
    let mut rest = line;
    while let Some((before, after)) = rest.split_once('[') {
        let Some((name, target)) = link(after) else {
            text.push_str(before);
            text.push('[');
            rest = after;
            continue;
        };
        match before.strip_suffix('!') {
            Some(before) => text.push_str(before),
            None => text.extend([before, name]),
        }
        rest = target;
    }
    text.push_str(rest);
    text
}

/// The name of a link whose `[` is before this, and what is after the link.
fn link(text: &str) -> Option<(&str, &str)> {
    let (name, after) = text.split_once("](")?;
    // Another one begins before.
    if name.contains('[') {
        return None;
    }
    let mut depth = 1;
    let end = after.char_indices().find(|(_, letter)| {
        depth += i32::from(*letter == '(') - i32::from(*letter == ')');
        depth == 0
    });
    let (end, _) = end?;
    Some((name, &after[end + 1..]))
}

/// Cuts a text into what is asked for at once. They end where a sentence does, if there is one that isn't too long.
pub fn pieces(text: &str) -> Vec<String> {
    let mut pieces: Vec<String> = Vec::new();
    let mut piece = String::new();
    for part in sentences(text) {
        let most = if pieces.is_empty() { FIRST } else { MOST };
        if !piece.is_empty() && piece.len() + 1 + part.len() > most {
            pieces.push(std::mem::take(&mut piece));
        }
        if !piece.is_empty() {
            piece.push(' ');
        }
        piece.push_str(part);
    }
    match pieces.last_mut().filter(|_| piece.len() < LEAST) {
        Some(last) if !piece.is_empty() => last.extend([" ", &piece]),
        Some(_) => {}
        None if piece.is_empty() => {}
        None => pieces.push(piece),
    }
    pieces
}

/// The sentences of a text, of which none is longer than a piece.
fn sentences(text: &str) -> Vec<&str> {
    let mut sentences = Vec::new();
    for line in text.lines() {
        let mut start = 0;
        let mut was_end = false;
        for (index, letter) in line.char_indices() {
            if was_end && letter.is_whitespace() {
                split_long(&line[start..index], &mut sentences);
                start = index;
            }
            was_end = is_end(letter) || was_end && matches!(letter, '"' | '”' | '’' | ')');
        }
        split_long(&line[start..], &mut sentences);
    }
    sentences
}

fn split_long<'a>(sentence: &'a str, sentences: &mut Vec<&'a str>) {
    let mut rest = sentence.trim();
    while rest.len() > MOST {
        let most = rest.floor_char_boundary(MOST);
        let end = rest[..most].rfind(char::is_whitespace).filter(|end| *end > 0).unwrap_or(most);
        sentences.push(rest[..end].trim_end());
        rest = rest[end..].trim_start();
    }
    if !rest.is_empty() {
        sentences.push(rest);
    }
}

/// What to put at the cursor of a text for something that was said, with the spaces that it needs there.
pub fn insertion(text: &str, cursor: usize, said: &str) -> (Range<usize>, String) {
    let cursor = text.floor_char_boundary(cursor);
    let (before, after) = text.split_at(cursor);
    let is_open = |it: char| it.is_whitespace() || "([{\"“‘'/@#".contains(it);
    let mut new = String::new();
    if before.chars().next_back().is_some_and(|it| !is_open(it)) {
        new.push(' ');
    }
    new.push_str(said.trim());
    if after.chars().next().is_some_and(|it| it.is_alphanumeric() || "([{“‘@#".contains(it)) {
        new.push(' ');
    }
    (cursor..cursor, new)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn code_and_addresses_are_not_read() {
        let text = "Look at this:\n\n```rust\nfn main() {}\n```\n\nIt is on [the page](https://a.example/x_(y)). \
                    See https://a.example/b, too.\n![A cat](cat.png)\nMEDIA:/srv/a.png\nThe log is in /var/log/x.log.";
        let said = "Look at this.\nIt is on the page. See, too.\nThe log is in.";
        assert_eq!(spoken(text), said);
        assert_eq!(spoken("```\nonly code\n```"), "");
        assert_eq!(spoken("```\nstill open"), "");
        assert_eq!(spoken("---\n***"), "");
    }

    #[test]
    fn marks_are_not_read() {
        let text = "## The plan 🎉\n- **First**, run `cargo test`\n- [x] _Then_ rest!\n> A quote\n1. One";
        assert_eq!(spoken(text), "The plan.\nFirst, run cargo test.\nThen rest!\nA quote.\n1. One.");
        assert_eq!(spoken("The name is snake_case, 3 / 4 of it."), "The name is snake_case, 3 / 4 of it.");
    }

    #[test]
    fn only_the_titles_of_a_table_are_read() {
        let text = "Prices:\n\n| Model | Price |\n|---|---:|\n| A | 1 |\n| B | 2 |\n\nThat is all.";
        assert_eq!(spoken(text), "Prices.\nModel, Price.\nThat is all.");
        assert_eq!(spoken("Use a | b here."), "Use a | b here.", "a line that isn't one");
    }

    #[test]
    fn the_first_piece_is_short() {
        let sentence = "This is a sentence with quite a few words in it.";
        let text = [sentence; 40].join(" ");
        let pieces = pieces(&text);
        assert!(pieces[0].len() <= FIRST && pieces[1].len() > FIRST);
        assert!(pieces.iter().all(|it| it.starts_with("This") && it.ends_with("it.")));
        assert_eq!(pieces.join(" "), text);
        assert!(super::pieces("").is_empty());
        assert_eq!(super::pieces("Hi."), ["Hi."]);
    }

    #[test]
    fn dictated_text_gets_its_spaces() {
        let insert = |text: &str, cursor, said| {
            let (range, new) = insertion(text, cursor, said);
            let mut text = text.to_owned();
            text.replace_range(range, &new);
            text
        };
        assert_eq!(insert("", 0, " Hello there. "), "Hello there.");
        assert_eq!(insert("One", 3, "two"), "One two");
        assert_eq!(insert("One three", 4, "two"), "One two three");
        assert_eq!(insert("One.", 3, "two"), "One two.");
        assert_eq!(insert("(", 1, "two"), "(two");
        assert_eq!(insert("One\n", 4, "Two"), "One\nTwo");
    }

    mod with_random_texts {
        use super::*;
        use crate::random::{self, letters};
        use proptest::prelude::*;

        const MARKS: &[&str] = &[
            "|",
            "|---|",
            "- ",
            "# ",
            "> ",
            "[x] ",
            "**",
            "_",
            "](",
            "![",
            "https://a.b",
            "MEDIA:/a",
            ". ",
            "! ",
            "~~~",
        ];

        proptest! {
            #[test]
            fn nothing_of_a_piece_is_lost(text in random::text(MARKS), count in 1usize..60) {
                let text = text.repeat(count);
                let pieces = pieces(&text);
                prop_assert_eq!(letters(&pieces.concat()), letters(&text));
                prop_assert!(pieces.iter().all(|it| it.len() <= MOST + LEAST + 1 && !it.trim().is_empty()));
            }

            #[test]
            fn plain_words_are_all_read(words in "[a-zß日é]{1,9}( [a-zß日é]{1,9}){0,20}") {
                prop_assert_eq!(spoken(&words), format!("{words}."));
            }

            #[test]
            fn any_answer_can_be_read(text in random::text(MARKS)) {
                let spoken = spoken(&text);
                prop_assert!(spoken.lines().all(|it| it.chars().any(char::is_alphanumeric)));
            }

            #[test]
            fn what_was_written_stays((text, cursor) in random::with_cursor(random::text(MARKS)), said in "[a-z ]{0,9}") {
                let (range, new) = insertion(&text, cursor, &said);
                prop_assert_eq!(&range, &(cursor..cursor));
                prop_assert_eq!(new.trim(), said.trim());
            }
        }
    }
}
