//! What a message answers, if the user replied to a certain one of the chat: `reply_to` in `agent/reply_quote.py` of
//! Hermes. Its model gets the excerpt before the words of the user, and the rows keep it.

use crate::{
    refs::{self, Part},
    transcript::{Entry, Item, one_line, string},
};
use serde_json::{Value, json};
use std::collections::HashSet;

/// The most characters of an excerpt. The official app sends as many.
const MOST: usize = 240;

#[derive(Clone, Copy, Debug, PartialEq)]
pub enum Author {
    Hermes,
    User,
}

#[derive(Clone, Debug, PartialEq)]
pub struct Quote {
    pub author: Author,
    /// The start of the message, with its line ends but no empty lines. Hermes puts it on one line for its model.
    pub excerpt: String,
    /// The message, by its row. Without one, it had none yet.
    row: Option<i64>,
    /// What an app calls the message.
    message: String,
}

impl Quote {
    /// Quotes an entry of the chat, if somebody wrote it.
    pub fn of(entry: &Entry) -> Option<Self> {
        let (author, excerpt) = words_of(&entry.item)?;
        // Hermes takes no quote without the name of a message.
        Some(Self { author, excerpt, row: entry.row, message: format!("entry-{}", entry.key) })
    }

    /// Reads what Hermes stored or gets. What isn't a quote for Hermes is none here either.
    pub fn parse(value: &Value) -> Option<Self> {
        let author = match string(value, "author") {
            "assistant" => Author::Hermes,
            "user" => Author::User,
            _ => return None,
        };
        let excerpt = cut(string(value, "excerpt"));
        let row = value["row_id"].as_i64().filter(|row| *row > 0);
        let message = string(value, "message_id").to_owned();
        let is_whole = !excerpt.is_empty() && (row.is_some() || !message.is_empty());
        is_whole.then_some(Self { author, excerpt, row, message })
    }

    /// What Hermes gets.
    pub fn wire(&self) -> Value {
        let author = match self.author {
            Author::Hermes => "assistant",
            Author::User => "user",
        };
        let mut value = json!({"author": author, "excerpt": self.excerpt});
        if !self.message.is_empty() {
            value["message_id"] = self.message.as_str().into();
        }
        if let Some(row) = self.row {
            value["row_id"] = row.into();
        }
        value
    }

    /// Who wrote it and the excerpt, without the signs of Markdown, which would only be noise in one line.
    pub fn line(&self) -> String {
        let author = match self.author {
            Author::Hermes => "Hermes",
            Author::User => "You",
        };
        format!("{author}: {}", self.plain())
    }

    /// The excerpt without the signs of Markdown.
    pub fn plain(&self) -> String {
        if self.author == Author::User {
            return one_line(&self.excerpt);
        }
        let is_sign = |word: &&str| {
            word.chars().all(|it| "#|>".contains(it))
                || word.trim_matches([':', '-', '|']).is_empty() && word.len() > 2
        };
        let mut plain = String::new();
        let mut is_after_title = false;
        // The cells of a table say little in one line, so they are there only if nothing else is.
        let is_table = |line: &str| line.starts_with('|');
        let has_more = self.excerpt.lines().any(|line| !is_table(line));
        for line in self.excerpt.lines().filter(|line| !has_more || !is_table(line)) {
            let text = without_italics(&line.replace("**", "")).replace('`', "");
            let text = text.split_whitespace().filter(|word| !is_sign(word)).collect::<Vec<_>>().join(" ");
            if text.is_empty() {
                continue;
            }
            if !plain.is_empty() {
                plain.push_str(if is_after_title { " · " } else { " " });
            }
            plain.push_str(&text);
            is_after_title = line.starts_with('#') || line.starts_with("**") && line.ends_with("**");
        }
        if plain.is_empty() { one_line(&self.excerpt) } else { plain }
    }

    /// The place of the message among `entries`, which are those before the reply. If its row isn't known, only the
    /// words can say which it is, and only if no other message has the same.
    pub fn find(&self, entries: &[Entry]) -> Option<usize> {
        if let Some(row) = self.row {
            let is_it = |entry: &Entry| entry.row == Some(row) && author_of(&entry.item) == Some(self.author);
            return entries.iter().rposition(is_it);
        }
        // The official app has it on one line.
        let own = one_line(&self.excerpt);
        let is_it = |entry: &Entry| {
            words_of(&entry.item)
                .is_some_and(|(author, words)| author == self.author && one_line(&words) == own)
        };
        let mut found = entries.iter().enumerate().filter(|(_, entry)| is_it(entry));
        let (index, _) = found.next()?;
        found.next().is_none().then_some(index)
    }
}

fn author_of(item: &Item) -> Option<Author> {
    match item {
        Item::User(_) | Item::Said(_) => Some(Author::User),
        Item::Assistant(_) => Some(Author::Hermes),
        _ => None,
    }
}

/// Who wrote it, and the start of it. The names of its files stand for a message without words.
fn words_of(item: &Item) -> Option<(Author, String)> {
    let author = author_of(item)?;
    let (files, words) = match item {
        Item::User(text) | Item::Said(text) => refs::split_message(text),
        Item::Assistant(text) => {
            let (mut files, mut words) = (Vec::new(), Vec::new());
            for part in refs::split_reply(text, false) {
                match part {
                    Part::Text(text) => words.push(text),
                    Part::File(path) | Part::Remote(path) => files.push(path),
                }
            }
            (files, words.join(" "))
        }
        _ => return None,
    };
    let names = || files.iter().map(|path| refs::name(path)).collect::<Vec<_>>().join(", ");
    let excerpt = cut(&if words.trim().is_empty() { names() } else { words });
    (!excerpt.is_empty()).then_some((author, excerpt))
}

/// The start of a text of Hermes in one line, without the signs of Markdown.
pub fn plain(text: &str) -> String {
    Quote { author: Author::Hermes, excerpt: cut(text), row: None, message: String::new() }.plain()
}

/// The start of a text, without empty lines.
fn cut(text: &str) -> String {
    let lines = text.lines().map(one_line).filter(|line| !line.is_empty());
    let mut start = lines.collect::<Vec<_>>().join("\n");
    if start.chars().count() > MOST
        && let Some((end, _)) = start.char_indices().nth(MOST - 1)
    {
        start.truncate(end);
        start.push('…');
    }
    start
}

/// Takes the stars away that stand around words. One of a product or a name such as `*.rs` has no partner, and stays.
fn without_italics(line: &str) -> String {
    let chars = line.chars().collect::<Vec<_>>();
    let mut signs = HashSet::new();
    let mut open = None;
    for (index, _) in chars.iter().enumerate().filter(|(_, it)| **it == '*') {
        let before = index.checked_sub(1).and_then(|it| chars.get(it));
        let after = chars.get(index + 1);
        let is_start = before.is_none_or(|it| it.is_whitespace() || "([\"'“".contains(*it));
        if is_start && after.is_some_and(|it| it.is_alphanumeric() || "`\"'“(¿¡".contains(*it)) {
            open = Some(index);
        } else if before.is_some_and(|it| !it.is_whitespace() && !"*/".contains(*it))
            && after.is_none_or(|it| !it.is_alphanumeric() && *it != '*')
            && let Some(start) = open.take()
        {
            signs.extend([start, index]);
        }
    }
    chars.into_iter().enumerate().filter(|(index, _)| !signs.contains(index)).map(|(_, it)| it).collect()
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::random;
    use proptest::prelude::*;

    fn entry(key: u64, row: Option<i64>, item: Item) -> Entry {
        Entry { key, item, row, quote: None, is_start: false }
    }

    fn hermes(text: &str) -> Item {
        Item::Assistant(text.into())
    }

    #[test]
    fn quotes_what_somebody_wrote() {
        let quote = |item| Quote::of(&entry(3, Some(7), item));
        let it = quote(hermes("Two\n\nlines\nMEDIA:/a/plan.pdf")).unwrap();
        assert_eq!((it.author, &*it.excerpt), (Author::Hermes, "Two\nlines"));
        let wire =
            json!({"author": "assistant", "excerpt": "Two\nlines", "message_id": "entry-3", "row_id": 7});
        assert_eq!(it.wire(), wire);
        assert_eq!(quote(hermes("MEDIA:/a/plan.pdf")).unwrap().excerpt, "plan.pdf");
        let own = quote(Item::User("@file:/srv/a.txt\n\nRead it".into())).unwrap();
        assert_eq!((own.author, &*own.excerpt), (Author::User, "Read it"));
        assert_eq!(quote(Item::Notice("Stopped".into())), None);
        assert_eq!(quote(hermes(" \n")), None);
    }

    /// Hermes refuses the whole message for a quote that it can't read, and stores none of those.
    #[test]
    fn reads_only_what_hermes_takes() {
        let whole = json!({"author": "user", "excerpt": " Hi \n you ", "row_id": 4});
        let it = Quote::parse(&whole).unwrap();
        assert_eq!((&*it.excerpt, it.row, it.wire()["message_id"].is_null()), ("Hi\nyou", Some(4), true));
        assert_eq!(Quote::parse(&it.wire()), Some(it));
        for (key, value) in [
            ("author", json!("system")),
            ("excerpt", json!(" ")),
            ("row_id", json!(0)),
            ("row_id", json!(true)),
        ] {
            let mut broken = whole.clone();
            broken[key] = value;
            assert_eq!(Quote::parse(&broken), None, "{broken}");
        }
        assert_eq!(Quote::parse(&Value::Null), None);
    }

    #[test]
    fn finds_the_message_or_none() {
        let entries = [
            entry(1, Some(1), Item::User("Yes".into())),
            entry(2, Some(2), Item::Thinking("Yes".into())),
            entry(3, Some(2), hermes("Yes")),
            entry(4, Some(3), Item::User("Yes".into())),
            entry(5, None, hermes("No")),
        ];
        let quote = |index: usize| Quote::of(&entries[index]).unwrap();
        assert_eq!([0, 2, 3, 4].map(|index| quote(index).find(&entries)), [0, 2, 3, 4].map(Some));
        assert_eq!(quote(3).find(&entries[..3]), None, "it isn't loaded, and another one has the same words");
        let nameless = |index| Quote { row: None, ..quote(index) };
        assert_eq!(nameless(2).find(&entries), Some(2), "the only one of Hermes");
        assert_eq!(nameless(0).find(&entries), None, "two have these words");
        let lines = [entry(1, None, hermes("Two\n\nlines"))];
        let official = json!({"author": "assistant", "excerpt": "Two lines", "message_id": "m"});
        assert_eq!(Quote::parse(&official).unwrap().find(&lines), Some(0));
    }

    #[test]
    fn a_line_has_no_signs() {
        let line = |text: &str| Quote::of(&entry(1, None, hermes(text))).unwrap().line();
        assert_eq!(line("## Plan\n\nIt is **each `row`**, a - b"), "Hermes: Plan · It is each row, a - b");
        assert_eq!(line("**Plan**\nOne\ntwo"), "Hermes: Plan · One two");
        assert_eq!(line("Say: *Não como carne.*"), "Hermes: Say: Não como carne.");
        assert_eq!(line("***So*, 2*3 * 4** in `*.rs` or `src/*`"), "Hermes: So, 2*3 * 4 in *.rs or src/*");
        assert_eq!(line("| A | B |\n|---|---|\n| 1 | 2 |"), "Hermes: A B 1 2");
        assert_eq!(line("## Two\n\n| A | B |\n|---|---|\n| 1 | 2 |\n\nBoth fit."), "Hermes: Two · Both fit.");
        assert_eq!(line("```"), "Hermes: ```");
        let own = Quote::of(&entry(1, None, Item::User("Use `x` # now".into()))).unwrap();
        assert_eq!(own.line(), "You: Use `x` # now");
        let own = Quote::of(&entry(1, None, Item::User("One\ntwo".into()))).unwrap();
        assert_eq!(own.line(), "You: One two");
    }

    proptest! {
        #[test]
        fn an_excerpt_is_the_start_of_the_text(text in random::text(&["**", "*", "\n", "#", "|", "MEDIA:/a.png", "@file:/b"])) {
            let text = text.repeat(12);
            let line = one_line(&text);
            let excerpt = cut(&text);
            prop_assert!(excerpt.chars().count() <= MOST);
            prop_assert_eq!(cut(&excerpt), &*excerpt, "it is cut only once");
            let excerpt = excerpt.replace('\n', " ");
            match excerpt.strip_suffix('…').filter(|_| excerpt != line) {
                Some(start) => prop_assert!(line.starts_with(start) && start.chars().count() == MOST - 1),
                None => prop_assert_eq!(&excerpt, &line),
            }
            prop_assert_eq!(without_italics(&line).replace('*', ""), line.replace('*', ""));
            for item in [hermes(&text), Item::User(text)] {
                if let Some(quote) = Quote::of(&entry(1, None, item)) {
                    prop_assert!(!quote.line().contains('\n'));
                    prop_assert_eq!(Quote::parse(&quote.wire()), Some(quote));
                }
            }
        }
    }
}
