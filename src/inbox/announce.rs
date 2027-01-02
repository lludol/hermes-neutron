//! Which results of routines are new, and what a notification says of them. It knows neither the window nor
//! the desktop.

use super::mail::Item;
use crate::{chat::ChatKey, ids::ChatId};
use std::collections::HashSet;

/// What the inbox of a profile has had, to tell what comes new.
#[derive(Default)]
pub struct Heard {
    /// When the newest result so far was delivered, by the clock of its machine. There is none before the
    /// first list, which is only what was there.
    newest: Option<f64>,
    /// The runs that weren't over, so their results are yet to come.
    running: HashSet<ChatKey>,
}

impl Heard {
    /// Takes the next list, and returns the unread results that it has for the first time. A list that is read
    /// again brings nothing, also after a lost connection, unless something was delivered meanwhile.
    pub fn take(&mut self, items: &[Item]) -> Vec<Item> {
        let done = || items.iter().filter(|item| !item.is_running);
        let is_new = |item: &&Item| {
            let is_later = self.newest.is_some_and(|newest| item.delivered_at > newest);
            item.is_unread && (is_later || self.running.contains(&item.key))
        };
        let new = done().filter(is_new).cloned().collect();
        let newest = done().map(|item| item.delivered_at).fold(self.newest.unwrap_or(0.), f64::max);
        self.newest = Some(newest);
        self.running = items.iter().filter(|item| item.is_running).map(|item| item.key.clone()).collect();
        new
    }
}

/// What one notification is about.
#[derive(Debug, PartialEq)]
pub enum News {
    One(Item),
    Many(Vec<Item>),
}

/// The new results that wait a moment, so that those that come together are one notification.
#[derive(Default)]
pub struct Waiting {
    items: Vec<Item>,
    /// The sessions of all results that came. Two connections can lead to the same Hermes.
    told: HashSet<ChatId>,
}

impl Waiting {
    /// Takes new results, without those that the user sees. Returns whether a wait has to start.
    pub fn add(&mut self, new: Vec<Item>, is_seen: impl Fn(&ChatKey) -> bool) -> bool {
        let was_empty = self.items.is_empty();
        for item in new {
            if self.told.insert(item.key.id.clone()) && !is_seen(&item.key) {
                self.items.push(item);
            }
        }
        was_empty && !self.items.is_empty()
    }

    /// Ends the wait. `is_on` says whether the user wants notifications, and `is_news` whether a result is still
    /// unread and out of view. What is left out now doesn't come later.
    pub fn take(&mut self, is_on: bool, is_news: impl Fn(&Item) -> bool) -> Option<News> {
        let mut items = std::mem::take(&mut self.items);
        items.retain(|item| is_on && is_news(item));
        match items.len() {
            0 | 1 => items.pop().map(News::One),
            _ => Some(News::Many(items)),
        }
    }
}

/// About two lines of a notification.
const LENGTH: usize = 110;

/// The text of a failed run without the words at its start that say the same. Hermes adds them.
pub fn cause(preview: &str) -> &str {
    preview.split_once("' failed: ").map_or(preview, |(_, cause)| cause)
}

/// The title and the text of the notification of one result. `origin` has the names of the machine and the
/// profile, if there are several machines.
pub fn one(item: &Item, origin: Option<&str>, shows_text: bool, has_failed: bool) -> (String, String) {
    let text = match (shows_text, has_failed) {
        (false, false) => "New result".to_owned(),
        (false, true) => "Failed".to_owned(),
        (true, has_failed) => {
            let words = shorten(&plain(if has_failed { cause(&item.preview) } else { &item.preview }));
            match (has_failed, words.is_empty()) {
                (false, false) => words,
                (false, true) => "Finished without an answer".to_owned(),
                (true, false) => format!("Failed: {words}"),
                (true, true) => "Failed".to_owned(),
            }
        }
    };
    let text = match origin {
        Some(origin) => format!("{}\n{text}", harmless(origin)),
        None => text,
    };
    (harmless(&item.name), text)
}

/// The same for several results.
pub fn many(items: &[Item], shows_text: bool) -> (String, String) {
    let names: Vec<_> = items.iter().map(|item| harmless(&item.name)).collect();
    let names = if shows_text { shorten(&names.join(", ")) } else { String::new() };
    let title = match items.iter().filter(|item| item.has_failed).count() {
        0 => format!("{} new results", items.len()),
        failed => format!("{} new results, {failed} failed", items.len()),
    };
    (title, names)
}

/// The words of a result without the signs of Markdown and without addresses, which a desktop could make into
/// links.
fn plain(text: &str) -> String {
    let mut labels = String::new();
    let mut rest = text;
    // A link or a picture is only its label.
    while let Some(middle) = rest.find("](") {
        let (Some(start), Some(length)) = (rest[..middle].rfind('['), rest[middle..].find(')')) else {
            break;
        };
        labels.push_str(rest[..start].trim_end_matches('!'));
        labels.push_str(&rest[start + 1..middle]);
        rest = &rest[middle + length + 1..];
    }
    labels.push_str(rest);
    let text = labels.replace("**", "").replace("__", "").replace("~~", "").replace('`', "");
    let is_sign = |word: &str| {
        word.chars().all(|it| matches!(it, '#' | '|' | '*' | '>'))
            || word.len() > 2 && word.trim_matches('-').is_empty()
    };
    let words =
        text.split_whitespace().skip_while(|word| matches!(*word, "-" | "+")).filter(|word| !is_sign(word));
    let words = words.map(|word| {
        let lower = word.to_ascii_lowercase();
        let is_address = lower.contains("://") || lower.contains("www.") || lower.contains("mailto:");
        if is_address { "(link)" } else { word.trim_matches('*') }
    });
    harmless(&words.collect::<Vec<_>>().join(" "))
}

/// Without the signs that some desktops read as markup. Others would show them escaped, so look-alikes take
/// their place.
fn harmless(text: &str) -> String {
    let sign = |it| match it {
        '<' => '‹',
        '>' => '›',
        '&' => '＆',
        it if char::is_control(it) => ' ',
        it => it,
    };
    text.chars().map(sign).collect()
}

fn shorten(text: &str) -> String {
    let Some((end, _)) = text.char_indices().nth(LENGTH) else { return text.to_owned() };
    let start = &text[..end];
    let start = start.rsplit_once(' ').map_or(start, |(words, _)| words);
    format!("{}…", start.trim_end_matches([',', '.', ';', ':']))
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::inbox::mail::parse;
    use crate::random;
    use proptest::prelude::*;
    use serde_json::json;

    /// A result, unread and over, of a machine.
    fn item(machine: &'static str, id: &'static str, delivered_at: f64) -> Item {
        let answer = json!({"items": [{"session_id": id, "job_name": id.to_uppercase(), "job_id": "j",
            "delivered_at": delivered_at, "unread": true, "preview": "Done"}]});
        parse(&machine.into(), &"work".into(), &answer).remove(0)
    }

    fn read(mut item: Item) -> Item {
        item.is_unread = false;
        item
    }

    fn running(mut item: Item) -> Item {
        item.is_running = true;
        item
    }

    fn ids(items: &[Item]) -> Vec<&str> {
        items.iter().map(|item| &*item.key.id).collect()
    }

    #[test]
    fn what_was_there_is_not_new() {
        let mut heard = Heard::default();
        let old = [item("m", "a", 20.), item("m", "b", 10.)];
        assert_eq!(heard.take(&old), []);
        // Read again, as after a lost connection or a change.
        assert_eq!(heard.take(&old), []);
        assert_eq!(heard.take(&[read(old[0].clone()), old[1].clone()]), []);
        // Marked as unread again, or older ones that come into a full list.
        assert_eq!(heard.take(&old), []);
        assert_eq!(heard.take(&[old[1].clone(), item("m", "older", 5.)]), []);
        // A newer one that was deleted doesn't make an older one new.
        assert_eq!(heard.take(&old[1..]), []);
        assert_eq!(heard.take(&old), []);
        // All were deleted, and older ones come into the list that was full before.
        assert_eq!(heard.take(&[]), []);
        assert_eq!(heard.take(&[item("m", "older", 5.), item("m", "oldest", 1.)]), []);
    }

    #[test]
    fn what_comes_back_from_the_archive_is_not_new() {
        let mut heard = Heard::default();
        let (a, b) = (item("m", "a", 20.), item("m", "b", 10.));
        assert_eq!(heard.take(&[a.clone(), b.clone()]), []);
        // The newest one, and then all of them, were archived here or elsewhere, and come back unread.
        assert_eq!(heard.take(std::slice::from_ref(&b)), []);
        assert_eq!(heard.take(&[a.clone(), b.clone()]), []);
        assert_eq!(heard.take(&[]), []);
        assert_eq!(heard.take(&[a.clone(), b.clone()]), []);
        // One that was told before it was archived isn't told again either.
        let c = item("m", "c", 30.);
        assert_eq!(ids(&heard.take(&[c.clone(), a.clone(), b.clone()])), ["c"]);
        assert_eq!(heard.take(&[a.clone(), b.clone()]), []);
        assert_eq!(heard.take(&[c, a, b]), []);
    }

    #[test]
    fn finds_what_comes_later() {
        let mut heard = Heard::default();
        assert_eq!(heard.take(&[]), []);
        let a = item("m", "a", 10.);
        assert_eq!(ids(&heard.take(std::slice::from_ref(&a))), ["a"]);
        assert_eq!(heard.take(std::slice::from_ref(&a)), []);
        // Several came while there was no connection, and one of them was read elsewhere.
        let list = [item("m", "d", 40.), read(item("m", "c", 30.)), item("m", "b", 20.), a];
        assert_eq!(ids(&heard.take(&list)), ["d", "b"]);
        assert_eq!(heard.take(&list), []);
    }

    #[test]
    fn a_run_is_new_once_it_is_over() {
        let mut heard = Heard::default();
        let (a, b) = (item("m", "a", 10.), item("m", "b", 20.));
        // It already runs at the start, and another one is over.
        assert_eq!(heard.take(&[b.clone(), running(a.clone())]), []);
        assert_eq!(ids(&heard.take(&[b.clone(), a.clone()])), ["a"]);
        let c = item("m", "c", 30.);
        assert_eq!(heard.take(&[running(c.clone()), b.clone()]), []);
        assert_eq!(ids(&heard.take(&[c, b])), ["c"]);
    }

    #[test]
    fn what_comes_together_is_one() {
        let mut waiting = Waiting::default();
        let nothing = |_: &ChatKey| false;
        assert!(waiting.add(vec![item("m", "a", 1.)], nothing));
        assert!(!waiting.add(vec![item("other", "b", 1.)], nothing));
        // The same Hermes through a second connection, or the same result again.
        assert!(!waiting.add(vec![item("other", "a", 1.), item("m", "a", 1.)], nothing));
        let Some(News::Many(items)) = waiting.take(true, |_| true) else { panic!("two") };
        assert_eq!(ids(&items), ["a", "b"]);
        assert_eq!(waiting.take(true, |_| true), None);
        assert!(!waiting.add(vec![item("m", "a", 1.)], nothing));

        assert!(waiting.add(vec![item("m", "c", 1.)], nothing));
        assert_eq!(waiting.take(true, |_| true), Some(News::One(item("m", "c", 1.))));
    }

    #[test]
    fn leaves_out_what_is_seen_read_or_not_wanted() {
        let mut waiting = Waiting::default();
        let new = vec![item("m", "a", 1.), item("m", "b", 1.)];
        assert!(!waiting.add(new.clone(), |_| true), "in view");
        assert!(!waiting.add(new, |_| false), "it was seen once");

        assert!(waiting.add(vec![item("m", "c", 1.), item("m", "d", 1.)], |_| false));
        // One was read elsewhere while they waited.
        let news = waiting.take(true, |item| &*item.key.id != "c");
        assert_eq!(news, Some(News::One(item("m", "d", 1.))));

        // Turned off, and on again: what came meanwhile stays quiet.
        assert!(waiting.add(vec![item("m", "e", 1.)], |_| false));
        assert_eq!(waiting.take(false, |_| true), None);
        assert!(!waiting.add(vec![item("m", "e", 1.)], |_| false));
        assert!(waiting.add(vec![item("m", "f", 1.)], |_| false));
        assert!(waiting.take(true, |_| true).is_some());
    }

    #[test]
    fn says_it_in_plain_words() {
        assert_eq!(
            plain("## Today **two** `things`: [the <b>log</b>](https://x.example/a?b=1&c=2) - R&D"),
            "Today two things: the ‹b›log‹/b› - R＆D"
        );
        assert_eq!(
            plain("- See https://x.example and WWW.x.example ![chart](a.png) | --- |"),
            "See (link) and (link) chart"
        );
        assert_eq!(plain("a [broken](link and *more* ##"), "a [broken](link and more");
        let long = "word ".repeat(40);
        let short = shorten(long.trim());
        assert!(short.ends_with("word…") && short.chars().count() <= LENGTH + 1, "{short}");
    }

    #[test]
    fn words_of_a_notification() {
        let mut a = item("m", "a", 1.);
        a.name = "R&D <news>".into();
        assert_eq!(one(&a, None, true, false), ("R＆D ‹news›".into(), "Done".into()));
        assert_eq!(one(&a, Some("Home · work"), false, false).1, "Home · work\nNew result");
        a.preview = "⚠️ Cron 'R&D' failed: the login ran out.".into();
        assert_eq!(one(&a, None, true, true).1, "Failed: the login ran out.");
        assert_eq!(one(&a, None, false, true).1, "Failed");
        a.preview = "".into();
        assert_eq!(one(&a, None, true, false).1, "Finished without an answer");
        assert_eq!(one(&a, None, true, true).1, "Failed");
        let mut items = [a, item("m", "b", 1.)];
        assert_eq!(many(&items, true), ("2 new results".into(), "R＆D ‹news›, B".into()));
        assert_eq!(many(&items, false).1, "");
        items[1].has_failed = true;
        assert_eq!(many(&items, false), ("2 new results, 1 failed".into(), "".into()));
    }

    proptest! {
        #[test]
        fn a_notification_has_no_markup_and_no_address(
            text in random::text(&["[a](https://a.example)", "![", "**", "__", "~~", "www.a.example", "://", "- ", "# ", "&"]),
        ) {
            let words = plain(&text);
            prop_assert!(!words.contains(['<', '>', '&', '\n']) && !words.contains("://"), "{words:?}");
            let short = shorten(&words);
            prop_assert!(short.chars().count() <= LENGTH + 1);
            prop_assert!(words.starts_with(short.strip_suffix('…').unwrap_or(&short)));
            prop_assert!(short == words || words.chars().count() > LENGTH);
        }

        #[test]
        fn plain_words_stay(words in proptest::collection::vec("[a-zé日👍🏽.,:!?()]{1,8}", 0..20)) {
            prop_assert_eq!(plain(&words.join("\n")), words.join(" "));
        }
    }
}
