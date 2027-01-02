//! What the small cards of the board leave out about a task, and the tab Today needs: `src/today.rs`. It is in the whole
//! cards of the board, and in the details of a task.

use crate::{
    ids::{ChatId, KanbanId},
    transcript::{list, one_line, string},
};
use gpui::SharedString;
use serde_json::Value;
use url::Url;

/// Hermes cuts what the last run said after so many characters, if it isn't asked for the details of a task.
const CUT: usize = 200;

/// The longest address that is opened with a click.
const MOST_ADDRESS: usize = 2000;

#[derive(Clone, Debug, Default, PartialEq)]
pub struct Facts {
    /// The chat that handed the task out.
    pub chat: Option<ChatId>,
    /// When it was done, by the clock of its machine. A task that is opened again loses it.
    pub done_at: Option<f64>,
    /// Until when it waits.
    pub until: Option<f64>,
    /// How often it was blocked for the same kind of reason.
    pub times: i64,
    /// What went wrong the last time that Hermes tried it.
    pub failure: String,
    pub link: Link,
}

/// The first web address in the result of a task.
#[derive(Clone, Debug, Default, PartialEq)]
pub enum Link {
    #[default]
    None,
    To(SharedString),
    /// Only the start of the result is known. The address can be behind it, or go on there.
    Unknown,
}

/// A task that has to be done before another one.
#[derive(Clone, Debug, PartialEq)]
pub struct Before {
    pub id: KanbanId,
    pub title: String,
    pub is_done: bool,
}

fn time(task: &Value, key: &str) -> Option<f64> {
    task[key].as_f64().filter(|at| at.is_finite() && *at > 0.)
}

impl Facts {
    /// Reads a card of the board. `None` if it is a small one, which says nothing of all this.
    pub fn parse(card: &Value) -> Option<Self> {
        card.get("session_id")?;
        let link = link(string(card, "latest_summary"), string(card, "result"));
        Some(Self { link, ..Self::of(card) })
    }

    /// The same from the details of a task, in which nothing is cut.
    pub fn of(task: &Value) -> Self {
        let some = |key: &str| Some(string(task, key).trim()).filter(|it| !it.is_empty());
        Self {
            chat: some("session_id").map(|id| ChatId::new(id.to_owned())),
            done_at: time(task, "completed_at"),
            until: time(task, "scheduled_until"),
            times: task["block_recurrences"].as_i64().unwrap_or(0),
            failure: some("last_failure_error").unwrap_or_default().to_owned(),
            link: [string(task, "latest_summary"), string(task, "result")]
                .into_iter()
                .find_map(first_address)
                .map_or(Link::None, |(url, _)| Link::To(url)),
        }
    }
}

impl Before {
    /// Reads them from the details of a task. One that Hermes says nothing about isn't there.
    pub fn parse(answer: &Value) -> Vec<Self> {
        let before = |id: &Value| {
            let id = id.as_str()?;
            let task = list(&answer["link_tasks"]).find(|task| string(task, "id") == id)?;
            Some(Self {
                id: KanbanId::new(id.to_owned()),
                title: one_line(string(task, "title")),
                is_done: matches!(string(task, "status"), "done" | "archived"),
            })
        };
        list(&answer["links"]["parents"]).filter_map(before).collect()
    }
}

/// Looks first in what the last run said, which the board cuts, and then in the whole result.
fn link(summary: &str, result: &str) -> Link {
    let is_cut = summary.chars().count() == CUT;
    match first_address(summary) {
        Some((url, is_last)) if !(is_cut && is_last) => Link::To(url),
        None if !is_cut && result.is_empty() => Link::None,
        _ => match first_address(result) {
            Some((url, _)) => Link::To(url),
            None if is_cut => Link::Unknown,
            None => Link::None,
        },
    }
}

/// The first address of a page on the web in a text, and whether the text ends with it. All of it is there, since a click on
/// it opens what the tooltip shows.
fn first_address(text: &str) -> Option<(SharedString, bool)> {
    let mut rest = text;
    loop {
        let start = rest.match_indices("://").find_map(|(index, _)| {
            let before = &rest[..index];
            ["https", "http"].iter().find_map(|scheme| {
                let start = index.checked_sub(scheme.len())?;
                // `xhttp` is none.
                let is_start =
                    before.get(..start)?.chars().next_back().is_none_or(|it| !it.is_alphanumeric());
                (before.get(start..)?.eq_ignore_ascii_case(scheme) && is_start).then_some(start)
            })
        })?;
        let found = &rest[start..];
        let is_end = |it: char| {
            it.is_whitespace()
                || it.is_control()
                || "<>\"`|\\^{}“”«»".contains(it)
                || crate::chat::is_hidden(it)
        };
        let end = found.find(is_end).unwrap_or(found.len());
        let address = without_end(&found[..end]);
        let url = Url::parse(address).ok().filter(|url| {
            matches!(url.scheme(), "http" | "https") && url.has_host() && address.len() <= MOST_ADDRESS
        });
        if let Some(url) = url {
            return Some((String::from(url).into(), end == found.len()));
        }
        // All letters of the scheme are there, so this is a place where a text can be cut.
        rest = &found["http".len()..];
    }
}

/// What stands behind an address in a sentence doesn't belong to it. A bracket does if it is opened in it.
fn without_end(mut address: &str) -> &str {
    while let Some(last) = address.chars().next_back() {
        let count = |sign: char| address.chars().filter(|it| *it == sign).count();
        let is_end = match last {
            ')' => count(')') > count('('),
            ']' => count(']') > count('['),
            _ => ".,;:!?'*_~…。，、".contains(last),
        };
        // A link of Markdown has its address in brackets, and more can come right behind them.
        if !is_end {
            break;
        }
        address = &address[..address.len() - last.len_utf8()];
    }
    match address.find("](").or_else(|| address.find(")[").or_else(|| address.find(")("))) {
        Some(end) => without_end(&address[..end]),
        None => address,
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::random;
    use proptest::prelude::*;
    use serde_json::json;

    fn address(text: &str) -> Option<String> {
        first_address(text).map(|(url, _)| url.to_string())
    }

    #[test]
    fn only_a_whole_task_has_them() {
        assert_eq!(Facts::parse(&json!({"id": "t_1", "title": "Mow"})), None);
        // Hermes knows of no chat, which is something else than not to say it.
        assert_eq!(Facts::parse(&json!({"id": "t_1", "session_id": null})), Some(Facts::default()));
        let task = json!({"session_id": "chat-a", "completed_at": 90, "scheduled_until": 0, "block_recurrences": 2,
            "last_failure_error": " It broke ", "result": "See https://a.example/x."});
        let facts = Facts {
            chat: Some("chat-a".into()),
            done_at: Some(90.),
            until: None,
            times: 2,
            failure: "It broke".into(),
            link: Link::To("https://a.example/x".into()),
        };
        assert_eq!(Facts::parse(&task), Some(facts));
        // Hermes never writes these, and nothing is guessed from them.
        let odd = json!({"session_id": 7, "completed_at": "now", "block_recurrences": "x", "result": ["a"]});
        assert_eq!(Facts::parse(&odd), Some(Facts::default()));
    }

    #[test]
    fn finds_the_first_address_of_a_page() {
        for (text, url) in [
            ("It is at https://a.example/b?c=d#e, and http://b.example.", "https://a.example/b?c=d#e"),
            ("([the page](https://a.example/b))", "https://a.example/b"),
            ("See <HTTPS://A.example/B>", "https://a.example/B"),
            ("https://a.example/Plant_(green) grows", "https://a.example/Plant_(green)"),
            ("**https://a.example**", "https://a.example/"),
            ("http:// and https://a.example", "https://a.example/"),
            ("xhttps://b.example https://a.example", "https://a.example/"),
            ("[https://a.example](https://b.example)", "https://a.example/"),
        ] {
            assert_eq!(address(text).as_deref(), Some(url), "{text}");
        }
        for text in
            ["", "http://", "file:///etc/passwd", "javascript://a.example", "ftp://a.example", "a.example"]
        {
            assert_eq!(address(text), None, "{text}");
        }
    }

    #[test]
    fn an_address_hides_nothing() {
        // What the tooltip shows is what opens: no letters that change the direction, and no other letters that look the same.
        assert_eq!(address("https://a.example/\u{202e}gpj.exe").as_deref(), Some("https://a.example/"));
        assert_eq!(address("https://аpple.example").as_deref(), Some("https://xn--pple-43d.example/"));
        assert_eq!(address(&format!("https://a.example/{}", "x".repeat(3000))), None);
    }

    /// Hermes cuts the texts on its cards anywhere, also in an address.
    #[test]
    fn a_cut_address_is_not_opened() {
        let start = "x".repeat(CUT - 20) + " ";
        let cut = |end: &str| format!("{start}{end}").chars().take(CUT).collect::<String>();
        assert_eq!(link(&cut("https://a.example/long/way"), ""), Link::Unknown);
        assert_eq!(link(&cut("no address, but more text"), ""), Link::Unknown);
        let whole = Link::To("https://a.example/long/way".into());
        assert_eq!(link(&cut("https://a.example/long/way"), "At https://a.example/long/way"), whole);
        let first = format!("https://b.example {}", "x".repeat(CUT));
        let first = first.chars().take(CUT).collect::<String>();
        assert_eq!(link(&first, ""), Link::To("https://b.example/".into()));
        assert_eq!(
            (link("Short", ""), link("Short", "https://b.example")),
            (Link::None, Link::To("https://b.example/".into()))
        );
    }

    #[test]
    fn reads_what_comes_before() {
        let answer = json!({"links": {"parents": ["t_1", "t_2", "t_3", 4]}, "link_tasks": [
            {"id": "t_1", "title": "Dig", "status": "done"}, {"id": "t_2", "title": "Rake\nit", "status": "ready"}]});
        let before = Before::parse(&answer).into_iter().map(|it| (it.title, it.is_done)).collect::<Vec<_>>();
        assert_eq!(before, [("Dig".to_owned(), true), ("Rake it".to_owned(), false)]);
        assert!(Before::parse(&json!(null)).is_empty());
    }

    const MARKS: &[&str] = &["https://", "http://", "HTTPS://", "a.example", "/", ")", "](", ").", ". ", "?"];

    proptest! {
        #[test]
        fn random_results_never_panic(text in random::text(MARKS), other in random::text(MARKS)) {
            if let Some((url, _)) = first_address(&text) {
                prop_assert!(url.starts_with("http://") || url.starts_with("https://"));
                prop_assert!(Url::parse(&url).is_ok_and(|it| it.has_host()));
            }
            link(&text, &other);
        }
    }
}
