//! Which sign-in a new one replaces. Hermes adds the new one after the broken one, which would stay the first in its
//! list, and has no command that replaces it. So the dialog shows both steps in one line.

use crate::{
    api::{Request, Session, escape},
    aside::About,
    ids::ProfileId,
    routines::calls::{Answer, send},
};
use futures::future::{Either, select};
use gpui::Task;
use serde_json::Value;
use std::time::Duration;
use ureq::http::Method;

/// Removing a sign-in of the other providers also clears and blocks other things on the machine.
const PROVIDER: &str = "anthropic";

/// How the command of Hermes ends that signs in to it.
const ADD: &str = "auth add anthropic --type oauth";

/// Sign-ins that Hermes made itself. It only borrows the one of Claude Code, which must never be removed.
const OWN: [&str; 2] = ["manual:hermes_pkce", "hermes_pkce"];

/// How long the user waits for the command. After that, it is the one that only signs in.
pub const PATIENCE: Duration = Duration::from_secs(10);

/// The sign-ins that a new one replaces. Nothing else of what Hermes says about them is kept.
#[derive(Clone, Debug, PartialEq)]
pub enum Old {
    Nothing,
    These(Vec<String>),
    /// Hermes didn't say, or has several and none of them is known to be broken.
    Unknown,
}

/// What the dialog shows for a profile.
#[derive(Debug, PartialEq)]
pub struct Step {
    pub command: String,
    pub note: Option<String>,
}

/// What comes before `ADD`, such as `hermes -p work `. It is used again for the second part, so there is nothing in it
/// that a shell takes for more than words.
fn start(command: &str) -> Option<&str> {
    let is_plain = |it: char| it.is_ascii_alphanumeric() || " -_./".contains(it);
    command.strip_suffix(ADD).filter(|start| start.ends_with(' ') && start.chars().all(is_plain))
}

/// Whether the app can make a command of this one that also removes the old sign-in.
pub fn is_replaceable(command: &str) -> bool {
    start(command).is_some()
}

fn is_id(id: &str) -> bool {
    id.len() == 6 && id.bytes().all(|it| matches!(it, b'0'..=b'9' | b'a'..=b'f'))
}

/// The command of Hermes, and what removes the old sign-ins once the new one worked.
pub fn step(command: &str, old: &Old) -> Step {
    let plain = |note| Step { command: command.to_owned(), note };
    let Some(start) = start(command) else { return plain(None) };
    match old {
        Old::Nothing => plain(None),
        Old::These(ids) if !ids.is_empty() && ids.iter().all(|id| is_id(id)) => {
            let remove = ids.iter().map(|id| format!(" && {start}auth remove {PROVIDER} {id}"));
            let them = if ids.len() == 1 { "sign-in" } else { "sign-ins" };
            Step {
                command: format!("{command}{}", remove.collect::<String>()),
                note: Some(format!("Signs in again, and removes the old {them} if that worked.")),
            }
        }
        Old::These(_) | Old::Unknown => plain(Some(format!(
            "Signs in again. The old sign-in stays, and “{start}auth list {PROVIDER}” shows all of them."
        ))),
    }
}

/// Finds the old sign-ins in the answer of Hermes.
fn find(answer: &Value) -> Old {
    let Some(providers) = answer["providers"].as_array() else { return Old::Unknown };
    let entries = providers.iter().filter(|it| it["provider"] == PROVIDER);
    let entries = entries.flat_map(|it| it["entries"].as_array().into_iter().flatten()).collect::<Vec<_>>();
    let is_own = |it: &&Value| it["auth_type"] == "oauth" && OWN.iter().any(|source| it["source"] == *source);
    let mut own = entries.iter().copied().filter(is_own).collect::<Vec<_>>();
    match own.len() {
        0 => return Old::Nothing,
        1 => {}
        _ => own.retain(|it| it["last_status"] == "dead"),
    }
    // Hermes removes the first one with the id.
    let is_only = |id: &&str| is_id(id) && entries.iter().filter(|it| it["id"] == **id).count() == 1;
    let ids = own.iter().map(|it| it["id"].as_str().filter(is_only).map(str::to_owned));
    match ids.collect::<Option<Vec<_>>>() {
        Some(ids) if !ids.is_empty() => Old::These(ids),
        _ => Old::Unknown,
    }
}

/// Asks Hermes for the sign-ins of a profile, until `timeout`. The rest of the answer has parts of tokens in it, and is
/// forgotten here.
pub async fn ask(session: Session, profile: &ProfileId, timeout: Task<()>) -> Old {
    let path = format!("/api/credentials/pool?profile={}", escape(profile));
    let request = Request { method: Method::GET, path, body: None, patience: Some(PATIENCE) };
    let answer = session.aside(About::SignIns, move |session| match send(session, &request) {
        Answer::Said(200, answer) => find(&answer),
        _ => Old::Unknown,
    });
    match select(answer, timeout).await {
        Either::Left((Ok(old), _)) => old,
        _ => Old::Unknown,
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    const WORK: &str = "hermes -p work auth add anthropic --type oauth";

    fn entry(id: &str, source: &str, last_status: Option<&str>) -> Value {
        json!({"index": 1, "id": id, "label": "anthropic-oauth-1", "auth_type": "oauth", "source": source,
            "last_status": last_status, "token_preview": "sk-a...1234"})
    }

    fn found(entries: Vec<Value>) -> Old {
        let other =
            json!({"provider": "nous", "entries": [entry("aaaaaa", "manual:hermes_pkce", Some("dead"))]});
        find(&json!({"providers": [other, {"provider": "anthropic", "entries": entries}]}))
    }

    fn these(ids: &[&str]) -> Old {
        Old::These(ids.iter().map(|id| id.to_string()).collect())
    }

    #[test]
    fn the_only_one_is_replaced() {
        for source in OWN {
            assert_eq!(found(vec![entry("067781", source, None)]), these(&["067781"]));
        }
        let mut key = entry("bbbbbb", "manual", Some("dead"));
        key["auth_type"] = "api_key".into();
        let mut odd = entry("cccccc", "manual:hermes_pkce", Some("dead"));
        odd["auth_type"] = "api_key".into();
        let claude = entry("dddddd", "claude_code", Some("dead"));
        let others = vec![key, odd, claude, entry("eeeeee", "manual:dashboard_pkce", Some("dead"))];
        assert_eq!(found(others.clone()), Old::Nothing);
        let all = [others, vec![entry("067781", "manual:hermes_pkce", Some("exhausted"))]].concat();
        assert_eq!(found(all), these(&["067781"]));
    }

    #[test]
    fn of_several_only_those_that_are_dead() {
        let own = |id, status| entry(id, "manual:hermes_pkce", status);
        assert_eq!(found(vec![own("aaaaaa", None), own("bbbbbb", Some("dead"))]), these(&["bbbbbb"]));
        let two = vec![own("aaaaaa", Some("dead")), own("bbbbbb", Some("ok")), own("cccccc", Some("dead"))];
        assert_eq!(found(two), these(&["aaaaaa", "cccccc"]));
        assert_eq!(found(vec![own("aaaaaa", None), own("bbbbbb", Some("exhausted"))]), Old::Unknown);
    }

    #[test]
    fn an_answer_that_is_not_clear_replaces_nothing() {
        for answer in
            [json!(null), json!([]), json!({}), json!({"providers": "none"}), json!({"detail": "No"})]
        {
            assert_eq!(find(&answer), Old::Unknown, "{answer}");
        }
        for answer in [json!({"providers": []}), json!({"providers": [{"provider": "anthropic"}]})] {
            assert_eq!(find(&answer), Old::Nothing, "{answer}");
        }
        for id in ["", "1", "06778", "0677811", "06778A", "06778g", "067 81", "$(id)", "０67781", "é6778"] {
            assert_eq!(found(vec![entry(id, "hermes_pkce", None)]), Old::Unknown, "{id}");
        }
        let mut number = entry("", "hermes_pkce", None);
        number["id"] = 67781.into();
        assert_eq!(found(vec![number]), Old::Unknown);
        // Hermes would remove the first one, which is that of Claude Code.
        let twice = vec![entry("067781", "claude_code", None), entry("067781", "hermes_pkce", None)];
        assert_eq!(found(twice), Old::Unknown);
    }

    #[test]
    fn the_command_removes_the_old_one_after_the_new_one() {
        let one = step("hermes auth add anthropic --type oauth", &these(&["067781"]));
        let command = "hermes auth add anthropic --type oauth && hermes auth remove anthropic 067781";
        assert_eq!(one.command, command);
        assert_eq!(one.note.unwrap(), "Signs in again, and removes the old sign-in if that worked.");
        let two = step(WORK, &these(&["067781", "abcdef"]));
        let remove = "hermes -p work auth remove anthropic";
        assert_eq!(two.command, format!("{WORK} && {remove} 067781 && {remove} abcdef"));
        assert!(two.note.unwrap().contains("the old sign-ins"));
    }

    #[test]
    fn otherwise_the_command_stays_as_it_is() {
        assert_eq!(step(WORK, &Old::Nothing), Step { command: WORK.into(), note: None });
        let bad_ids = [these(&[]), these(&["067781; id"]), these(&["067781", "ABCDEF"]), these(&["1"])];
        for old in bad_ids.into_iter().chain([Old::Unknown]) {
            let Step { command, note } = step(WORK, &old);
            assert_eq!(command, WORK, "{old:?}");
            assert!(note.unwrap().contains("“hermes -p work auth list anthropic”"), "{old:?}");
        }
    }

    #[test]
    fn a_command_that_the_app_does_not_know_stays_as_it_is() {
        let commands = [
            "",
            "auth add anthropic --type oauth",
            "hermes portal",
            "hermes auth add nous --type oauth",
            "hermes auth add anthropic",
            "hermes auth add anthropic --type oauth ",
            "hermes auth add anthropic --type oauth --no-browser",
            "hermes auth add anthropic --type OAuth",
            "hermes-auth add anthropic --type oauth",
            "hermes;auth add anthropic --type oauth",
            "id; hermes auth add anthropic --type oauth",
            "id && hermes auth add anthropic --type oauth",
            "hermes -p $(id) auth add anthropic --type oauth",
            "hermes -p `id` auth add anthropic --type oauth",
            "hermes -p 'a b' auth add anthropic --type oauth",
            "hermes -p a\nid auth add anthropic --type oauth",
            "hermes -p \u{202e} auth add anthropic --type oauth",
            "# hermes auth add anthropic --type oauth",
        ];
        for command in commands {
            assert!(!is_replaceable(command), "{command}");
            for old in [these(&["067781"]), Old::Unknown] {
                assert_eq!(step(command, &old), Step { command: command.into(), note: None });
            }
        }
    }
}
