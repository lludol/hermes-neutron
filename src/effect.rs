//! What an approval does beyond its command: who gets something, from which account, whether it can be undone, and
//! where it runs. Only Hermes 1.1.0 says so, and the card says no more than that.

use crate::{chat::visible, theme::Theme};
use gpui::{Div, div, prelude::*, rems};
use serde_json::Value;

const UNKNOWN: &str = "Hermes doesn't know";

/// One line of the card.
#[derive(Clone, Debug, PartialEq)]
pub struct Fact {
    /// What the text is about. It is empty if the text says so itself.
    label: &'static str,
    text: String,
    /// The user has to see this before they agree.
    is_warning: bool,
}

impl Fact {
    pub fn new(label: &'static str, text: impl Into<String>) -> Self {
        Self { label, text: text.into(), is_warning: false }
    }

    pub fn warning(label: &'static str, text: impl Into<String>) -> Self {
        Self { is_warning: true, ..Self::new(label, text) }
    }
}

/// Reads what Hermes says about an approval.
pub fn facts(approval: &Value) -> Vec<Fact> {
    let mut facts = Vec::new();
    let effect = &approval["effect"];
    if effect.is_object() {
        let label = match effect["action"].as_str() {
            Some("send") => "Sends to",
            Some("draft") => "Draft for",
            Some("delete") => "Deletes in",
            _ => "Recipients",
        };
        facts.push(Fact::new(label, names(&effect["recipients"]).unwrap_or(UNKNOWN.into())));
        facts.push(Fact::new("Account", line(&effect["account"]).unwrap_or(UNKNOWN.into())));
        // It can be a file that goes out too, or somebody else who gets it.
        facts.extend(names(&effect["unreadable"]).map(|names| Fact::warning("Hermes didn't read", names)));
        facts.push(match effect["reversible"].as_bool() {
            Some(true) => Fact::new("", "Can be undone"),
            Some(false) => Fact::warning("", "Can't be undone"),
            None => Fact::warning("", "Hermes doesn't know whether this can be undone"),
        });
    }
    facts.extend(line(&approval["runs_on"]).map(|place| {
        let (label, place) = match &*place {
            "device" => ("Runs on", "your computer"),
            "local" => ("Runs on", "the machine of Hermes"),
            "ssh" => ("Runs on", "another machine, over SSH"),
            "docker" => ("Runs in", "a Docker container"),
            "modal" | "managed_modal" | "daytona" | "vercel_sandbox" => ("Runs in", "a cloud sandbox"),
            other => ("Runs in", other),
        };
        if approval["boundary"]["availability"] == "unavailable" {
            return Fact::warning(label, format!("{place}, which can't be reached now"));
        }
        Fact { is_warning: place == "your computer", ..Fact::new(label, place) }
    }));
    facts
}

/// A text of Hermes on one line, so that it can't look like another one of the card.
fn line(value: &Value) -> Option<String> {
    let text = value.as_str()?.split_whitespace().collect::<Vec<_>>().join(" ");
    (!text.is_empty()).then(|| visible(&text))
}

fn names(list: &Value) -> Option<String> {
    let names: Vec<_> = list.as_array()?.iter().filter_map(line).collect();
    (!names.is_empty()).then(|| names.join(", "))
}

/// Shows them below each other, if there are any.
pub fn rows(facts: &[Fact], theme: Theme) -> Option<Div> {
    let rows = facts.iter().map(|fact| {
        let color = if fact.is_warning { theme.warning } else { theme.text };
        let label = div().flex_none().text_color(theme.muted).child(fact.label);
        div()
            .flex()
            // In a narrow tile, the text goes below its label, so that an address stays on one line.
            .flex_wrap()
            .gap_x_2()
            .when(!fact.label.is_empty(), |row| row.child(label))
            .child(div().flex_1().flex_basis(rems(9.)).min_w_0().text_color(color).child(fact.text.clone()))
    });
    (!facts.is_empty()).then(|| div().flex().flex_col().gap_1().children(rows.collect::<Vec<_>>()))
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    fn says(approval: Value) -> Vec<String> {
        let facts = facts(&approval).into_iter();
        let mark = |is_warning| if is_warning { "! " } else { "" };
        facts
            .map(|it| format!("{}{} {}", mark(it.is_warning), it.label, it.text).replace("  ", " "))
            .collect()
    }

    #[test]
    fn says_who_gets_what() {
        let effect = json!({"action": "send", "recipients": ["ana@example.com", "bo@example.com"],
            "account": "me@example.com", "reversible": false, "unreadable": ["offer.pdf"]});
        assert_eq!(
            says(json!({"effect": effect})),
            [
                "Sends to ana@example.com, bo@example.com",
                "Account me@example.com",
                "! Hermes didn't read offer.pdf",
                "! Can't be undone"
            ]
        );
        let effect = json!({"action": "draft", "recipients": ["ana@example.com"], "account": "me@example.com",
            "reversible": true, "unreadable": []});
        let expected = ["Draft for ana@example.com", "Account me@example.com", " Can be undone"];
        assert_eq!(says(json!({"effect": effect})), expected);
    }

    #[test]
    fn never_guesses() {
        // An older Hermes says nothing, and neither does the card.
        assert!(says(json!({"command": "ls"})).is_empty());
        assert!(says(json!({"effect": null, "runs_on": null, "boundary": {}})).is_empty());
        let unknown = "Hermes doesn't know";
        let effect = json!({"action": "post", "recipients": [], "account": null, "reversible": null, "unreadable": []});
        assert_eq!(
            says(json!({"effect": effect})),
            [
                format!("Recipients {unknown}"),
                format!("Account {unknown}"),
                format!("!  {unknown} whether this can be undone").replace("  ", " ")
            ]
        );
    }

    #[test]
    fn says_where_it_runs() {
        let runs = |place: &str| says(json!({"runs_on": place})).concat();
        assert_eq!(runs("device"), "! Runs on your computer");
        assert_eq!(runs("local"), "Runs on the machine of Hermes");
        assert_eq!(runs("docker"), "Runs in a Docker container");
        assert_eq!(runs("podman"), "Runs in podman");
        let gone = json!({"runs_on": "device", "boundary": {"availability": "unavailable"}});
        assert_eq!(says(gone), ["! Runs on your computer, which can't be reached now"]);
    }

    #[test]
    fn a_name_cannot_look_like_another_line() {
        let effect = json!({"action": "send", "recipients": ["a@example.com\nCan be undone", "b\u{202e}c"]});
        assert_eq!(says(json!({"effect": effect}))[0], "Sends to a@example.com Can be undone, b\\u{202e}c");
    }
}
