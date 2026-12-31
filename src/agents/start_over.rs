//! Puts the permanent chat of an agent into the archive, so that the next message makes a new one.
//!
//! Hermes takes the title from a chat that the user archives, and shows it like any other. It doesn't refuse that while
//! it works in the chat. So the app looks first, and archives only what it has just looked at. After an answer that
//! says nothing, only the title says what is true.

use super::{
    Permanent,
    find::{Found, is_one_of, question, read},
};
use crate::{
    ago::day_and_year,
    api::{Change, Version, is_outdated},
    gateway::{Refusal, is_unknown},
    ids::{ChatId, ProfileId},
    sidebar::reason,
    transcript::list,
    work,
};
use anyhow::{Error, Result};
use jiff::civil::Date;
use serde_json::{Value, json};
use std::time::Duration;

/// How many times the app looks at the chat anew, if it changed right before it was archived.
const TRIES: usize = 3;

/// The pauses before each look at what became of a request without a clear answer. It may still be on its way.
const LOOKS: [u64; 4] = [0, 2, 5, 10];

/// How many old chats of an agent can have the name of one day.
const MOST_NAMES: usize = 50;

/// Hermes refuses a longer title.
const MAX_TITLE: usize = 100;

/// What the steps need of the Hermes that has the agent.
pub trait Hermes {
    async fn call(&self, method: &'static str, params: Value) -> Result<Value>;
    /// What goes on in a chat, as `session.resume` says it.
    async fn state(&self, chat: &ChatId) -> Result<Value>;
    async fn version(&self, chat: &ChatId) -> Result<Result<Version, String>>;
    /// Asks once.
    async fn archive(&self, chat: &ChatId, version: &Version) -> Result<Change>;
    async fn rename(&self, chat: &ChatId, title: &str) -> Result<Change>;
    async fn title(&self, chat: &ChatId) -> Result<String>;
    async fn pause(&self, pause: Duration);
}

#[derive(Debug, PartialEq)]
pub enum Outcome {
    /// The chat with this id is in the archive.
    Archived(ChatId),
    /// The agent works, waits for the user, or has a message that isn't answered.
    Busy,
    /// The agent has another chat than the one of the question, or none.
    Another,
    /// Nothing was archived, and why.
    Failed(String),
    /// Hermes may still do it. As far as it says, nothing was archived.
    Unclear,
}

/// What to tell the user about an error.
fn why(error: &Error) -> String {
    error.downcast_ref::<Refusal>().map_or_else(|| error.to_string(), |refusal| reason(&refusal.message))
}

/// Whether nothing goes on in a chat, by its `state`. It isn't known if Hermes doesn't say it.
fn is_idle(state: &Value) -> Option<bool> {
    let is_running = state["running"].as_bool()?;
    let has_any =
        ["pending", "prompts", "open_requests"].iter().any(|name| list(&state[*name]).next().is_some());
    Some(!is_running && !has_any)
}

/// Whether subagents of a chat work, which Hermes doesn't count as its turn.
async fn has_subagents(hermes: &impl Hermes, profile: &ProfileId, ids: &[&str]) -> Result<bool> {
    match hermes.call("subagent.roster", json!({"profile": profile})).await {
        Ok(answer) => {
            let work = work::overview(&answer);
            Ok(work.iter().any(|(id, counts)| ids.contains(&&**id) && counts.subagents > 0))
        }
        // An older Hermes can't say it.
        Err(error) if is_unknown(&error) => Ok(false),
        Err(error) => Err(error),
    }
}

/// Archives the permanent chat of a profile, if it is still the one that the user was asked about.
pub async fn archive(hermes: &impl Hermes, profile: &ProfileId, chat: &Permanent) -> Outcome {
    let mut refusal = String::new();
    for _ in 0..TRIES {
        match archive_once(hermes, profile, chat).await {
            Ok(outcome) => return outcome,
            // It changed after the look at it, so that look counts for nothing.
            Err(outdated) => refusal = outdated,
        }
    }
    Outcome::Failed(reason(&refusal))
}

/// The same with one look at the chat. The error is that this look was too old.
async fn archive_once(
    hermes: &impl Hermes,
    profile: &ProfileId,
    chat: &Permanent,
) -> Result<Outcome, String> {
    let failed = |error: Error| Ok(Outcome::Failed(why(&error)));
    let answer = match hermes.call("session.list", question(profile)).await {
        Ok(answer) => answer,
        Err(error) => return failed(error),
    };
    let id = match read(&answer) {
        Found::Chat(id) if is_one_of(&answer, &[&*chat.owner, &*chat.id]) => ChatId::new(id),
        Found::Chat(_) | Found::None => return Ok(Outcome::Another),
        Found::Unclear => return Ok(Outcome::Failed("Hermes didn't say which chat it is.".into())),
    };
    // It comes before the look at what goes on, so that a turn that begins after that makes it old.
    let version = match hermes.version(&id).await {
        Ok(Ok(version)) => version,
        Ok(Err(refusal)) => return Ok(Outcome::Failed(reason(&refusal))),
        Err(error) => return failed(error),
    };
    match hermes.state(&id).await.map(|state| is_idle(&state)) {
        Ok(Some(true)) => {}
        Ok(Some(false)) => return Ok(Outcome::Busy),
        Ok(None) => return Ok(Outcome::Failed("Hermes didn't say whether it still works in it.".into())),
        Err(error) => return failed(error),
    }
    match has_subagents(hermes, profile, &[&*id, &*chat.owner, &*chat.id]).await {
        Ok(false) => {}
        Ok(true) => return Ok(Outcome::Busy),
        Err(error) => return failed(error),
    }
    let refusal = match hermes.archive(&id, &version).await {
        Ok(Err(refusal)) if is_outdated(&refusal) => return Err(refusal),
        Ok(Err(refusal)) => Some(refusal),
        Ok(Ok(())) => None,
        Err(_) => return Ok(settle(hermes, profile, chat, id).await),
    };
    // Hermes can fail after it did it, and an old one can archive the chat and leave it to the agent.
    match (has_left(hermes, profile, chat).await, refusal) {
        (Some(true), _) | (None, None) => Ok(Outcome::Archived(id)),
        (_, Some(refusal)) => Ok(Outcome::Failed(reason(&refusal))),
        (Some(false), None) => Ok(Outcome::Failed("Hermes still has it as the chat of this agent.".into())),
    }
}

/// Finds out what became of a request without a clear answer. It isn't sent again.
async fn settle(hermes: &impl Hermes, profile: &ProfileId, chat: &Permanent, id: ChatId) -> Outcome {
    for pause in LOOKS {
        hermes.pause(Duration::from_secs(pause)).await;
        if has_left(hermes, profile, chat).await == Some(true) {
            return Outcome::Archived(id);
        }
    }
    Outcome::Unclear
}

/// Whether this isn't the chat of the agent any more. There is nothing if Hermes doesn't prove it.
async fn has_left(hermes: &impl Hermes, profile: &ProfileId, chat: &Permanent) -> Option<bool> {
    let answer = hermes.call("session.list", question(profile)).await.ok()?;
    match read(&answer) {
        Found::Chat(_) => Some(!is_one_of(&answer, &[&*chat.owner, &*chat.id])),
        Found::None => Some(true),
        Found::Unclear => None,
    }
}

/// How an old chat of an agent is called. `count` is there for the second one of a day and those after it.
fn title(name: &str, today: Date, count: usize) -> String {
    let count = if count > 1 { format!(" ({count})") } else { String::new() };
    let end = format!(" until {}{count}", day_and_year(today));
    let space = MAX_TITLE.saturating_sub(end.chars().count());
    let name = match name.char_indices().nth(space) {
        // The last letter makes space for the sign.
        Some(_) => {
            let cut = name.char_indices().nth(space.saturating_sub(1)).map_or(name.len(), |(place, _)| place);
            format!("{}…", name[..cut].trim_end())
        }
        None => name.to_owned(),
    };
    name + &end
}

/// Names a chat that was the one of an agent, which has no title any more. Returns the name if it has
/// one now.
pub async fn give_name(hermes: &impl Hermes, chat: &ChatId, name: &str, today: Date) -> Option<String> {
    for count in 1..=MOST_NAMES {
        let title = title(name, today, count);
        match hermes.rename(chat, &title).await {
            Ok(Ok(())) => return Some(title),
            Ok(Err(refusal)) if refusal.contains("already in use") => {}
            // It had none, so any title is this one.
            Ok(Err(_)) | Err(_) => {
                return hermes.title(chat).await.ok().filter(|title| !title.is_empty());
            }
        }
    }
    None
}

#[cfg(test)]
mod tests {
    use super::{super::TITLE, *};
    use crate::random;
    use anyhow::{anyhow, bail};
    use proptest::prelude::*;
    use std::cell::{Cell, RefCell};

    /// A Hermes with the chats of one profile, by their ids and titles, and all that it was asked to change.
    struct Fake {
        chats: RefCell<Vec<(&'static str, String)>>,
        state: RefCell<Value>,
        roster: Option<Value>,
        /// What it says to each request to archive, after which the last one goes on.
        archives: RefCell<Vec<Answer>>,
        /// It does what it lost the answer to only at this look.
        late: Cell<Option<usize>>,
        renames: Answer,
        asked: RefCell<Vec<String>>,
        looks: Cell<usize>,
        lists: Option<Value>,
        /// The chat begins a turn when somebody archives it too late.
        begins_turn: bool,
    }

    #[derive(Clone, Copy, PartialEq)]
    enum Answer {
        Yes,
        No(&'static str),
        /// It does it, and the answer is lost.
        Lost,
        /// Neither the request nor an answer arrives.
        Nothing,
    }

    impl Default for Fake {
        fn default() -> Self {
            Self {
                chats: RefCell::new(vec![("tip", TITLE.to_owned()), ("other", "Roof".to_owned())]),
                state: RefCell::new(json!({"running": false, "pending": [], "prompts": []})),
                roster: Some(json!({"sessions": []})),
                archives: RefCell::new(vec![Answer::Yes]),
                late: Cell::new(None),
                renames: Answer::Yes,
                asked: RefCell::new(Vec::new()),
                looks: Cell::new(0),
                lists: None,
                begins_turn: false,
            }
        }
    }

    impl Fake {
        fn title_of(&self, id: &str) -> String {
            self.chats.borrow().iter().find(|chat| chat.0 == id).unwrap().1.clone()
        }

        fn set_title(&self, id: &str, title: &str) {
            let mut chats = self.chats.borrow_mut();
            chats.iter_mut().find(|chat| chat.0 == id).unwrap().1 = title.to_owned();
        }

        fn run(&self) -> Outcome {
            let asked = Permanent { owner: "root".into(), id: "tip".into(), ..other() };
            futures::executor::block_on(archive(self, &"garden".into(), &asked))
        }

        fn count(&self, what: &str) -> usize {
            self.asked.borrow().iter().filter(|it| it.starts_with(what)).count()
        }

        fn name(&self) -> bool {
            let today = Date::constant(2026, 12, 30);
            futures::executor::block_on(give_name(self, &"tip".into(), "Moss", today)).is_some()
        }
    }

    fn other() -> Permanent {
        Permanent { owner: "x".into(), id: "x".into(), preview: Default::default(), updated_at: None }
    }

    impl Hermes for Fake {
        async fn call(&self, method: &'static str, _: Value) -> Result<Value> {
            if method == "subagent.roster" {
                let unknown = || Refusal { code: -32601, message: "unknown".into(), data: Value::Null };
                return self.roster.clone().ok_or_else(|| unknown().into());
            }
            assert_eq!(method, "session.list");
            self.looks.set(self.looks.get() + 1);
            if self.late.get() == Some(self.looks.get()) {
                self.set_title("tip", "");
            }
            if let Some(answer) = &self.lists {
                return Ok(answer.clone());
            }
            let chats = self.chats.borrow();
            let rows = chats.iter().filter(|chat| chat.1 == TITLE);
            let rows = rows.map(|(id, title)| {
                let owner = if *id == "tip" { "root" } else { id };
                json!({"id": owner, "session_id": owner, "resolved_id": id, "title": title})
            });
            Ok(json!({"sessions": rows.collect::<Vec<_>>()}))
        }

        async fn state(&self, chat: &ChatId) -> Result<Value> {
            assert_eq!(&**chat, "tip");
            Ok(self.state.borrow().clone())
        }

        async fn version(&self, _: &ChatId) -> Result<Result<Version, String>> {
            Ok(Ok(Version::any()))
        }

        async fn archive(&self, chat: &ChatId, _: &Version) -> Result<Change> {
            self.asked.borrow_mut().push(format!("archive {}", &**chat));
            let mut answers = self.archives.borrow_mut();
            let answer = if answers.len() > 1 { answers.remove(0) } else { answers[0] };
            if self.begins_turn {
                self.state.borrow_mut()["running"] = true.into();
            }
            if matches!(answer, Answer::Yes | Answer::Lost) {
                self.set_title("tip", "");
            }
            match answer {
                Answer::Yes => Ok(Ok(())),
                Answer::No(refusal) => Ok(Err(refusal.into())),
                Answer::Lost | Answer::Nothing => bail!("The connection is gone."),
            }
        }

        async fn rename(&self, chat: &ChatId, title: &str) -> Result<Change> {
            self.asked.borrow_mut().push(format!("rename {title}"));
            if self.chats.borrow().iter().any(|chat| chat.1 == title) {
                return Ok(Err(format!("Title '{title}' is already in use by session other")));
            }
            if matches!(self.renames, Answer::Yes | Answer::Lost) {
                self.set_title(chat, title);
            }
            match self.renames {
                Answer::Yes => Ok(Ok(())),
                Answer::No(refusal) => Ok(Err(refusal.into())),
                Answer::Lost | Answer::Nothing => Err(anyhow!("The connection is gone.")),
            }
        }

        async fn title(&self, chat: &ChatId) -> Result<String> {
            Ok(self.title_of(chat))
        }

        async fn pause(&self, _: Duration) {}
    }

    #[test]
    fn archives_the_chat_of_the_question() {
        let hermes = Fake::default();
        assert_eq!(hermes.run(), Outcome::Archived("tip".into()));
        assert_eq!(*hermes.asked.borrow(), ["archive tip"]);
        // An older Hermes doesn't know what goes on besides the turns.
        let hermes = Fake { roster: None, ..Fake::default() };
        assert_eq!(hermes.run(), Outcome::Archived("tip".into()));
        // A command that runs in the background can be a server that never ends.
        let roster = Some(json!({"sessions": [{"session_id": "root", "subagents": 0, "background": 1}]}));
        assert_eq!(Fake { roster, ..Fake::default() }.run(), Outcome::Archived("tip".into()));
    }

    #[test]
    fn archives_nothing_while_the_agent_is_not_done() {
        let states = [
            json!({"running": true}),
            json!({"running": false, "pending": [{"status": "queued"}]}),
            json!({"running": false, "pending": [{"status": "started"}]}),
            json!({"running": false, "pending": [{"status": "unknown"}]}),
            json!({"running": false, "prompts": [{"id": "p"}]}),
            json!({"running": false, "pending": [], "open_requests": [{"id": "r"}]}),
        ];
        for state in states {
            let hermes = Fake { state: RefCell::new(state.clone()), ..Fake::default() };
            assert_eq!(hermes.run(), Outcome::Busy, "{state}");
            assert_eq!(hermes.count("archive"), 0);
        }
        let roster = Some(json!({"sessions": [{"session_id": "root", "subagents": 1}]}));
        let hermes = Fake { roster, ..Fake::default() };
        assert_eq!((hermes.run(), hermes.count("archive")), (Outcome::Busy, 0));
        let hermes = Fake { state: RefCell::new(json!({})), ..Fake::default() };
        assert!(matches!(hermes.run(), Outcome::Failed(_)), "what isn't known isn't idle");
        assert_eq!(hermes.count("archive"), 0);
    }

    #[test]
    fn archives_no_other_chat() {
        let hermes = Fake::default();
        hermes.set_title("tip", "");
        assert_eq!((hermes.run(), hermes.count("archive")), (Outcome::Another, 0), "it has none");
        hermes.set_title("other", TITLE);
        assert_eq!((hermes.run(), hermes.count("archive")), (Outcome::Another, 0));
        for lists in [json!({}), json!({"sessions": [{"id": "other", "title": "Roof"}]})] {
            let hermes = Fake { lists: Some(lists), ..Fake::default() };
            assert!(matches!(hermes.run(), Outcome::Failed(_)), "the answer proves nothing");
            assert_eq!(hermes.count("archive"), 0);
        }
    }

    #[test]
    fn looks_again_if_the_chat_changed_meanwhile() {
        let conflict = Answer::No("revision_conflict");
        let hermes = Fake { archives: RefCell::new(vec![conflict, Answer::Yes]), ..Fake::default() };
        assert_eq!((hermes.run(), hermes.count("archive")), (Outcome::Archived("tip".into()), 2));
        let archives = || RefCell::new(vec![conflict]);
        let hermes = Fake { archives: archives(), begins_turn: true, ..Fake::default() };
        assert_eq!((hermes.run(), hermes.count("archive")), (Outcome::Busy, 1), "a turn began");
        let hermes = Fake { archives: archives(), ..Fake::default() };
        assert!(matches!(hermes.run(), Outcome::Failed(_)));
        assert_eq!(hermes.count("archive"), TRIES);
    }

    #[test]
    fn an_unclear_answer_is_looked_at_and_never_sent_again() {
        let run = |answer, late| {
            let hermes = Fake { archives: RefCell::new(vec![answer]), ..Fake::default() };
            hermes.late.set(late);
            (hermes.run(), hermes.count("archive"))
        };
        assert_eq!(run(Answer::Lost, None), (Outcome::Archived("tip".into()), 1));
        assert_eq!(run(Answer::Nothing, Some(4)), (Outcome::Archived("tip".into()), 1), "Hermes is slow");
        assert_eq!(run(Answer::Nothing, None), (Outcome::Unclear, 1));
        // Its disk can fail after it did it.
        assert_eq!(run(Answer::No("error 500"), Some(2)), (Outcome::Archived("tip".into()), 1));
        let refused = Outcome::Failed("Another login owns it.".into());
        assert_eq!(run(Answer::No("permission_denied"), None), (refused, 1));
    }

    #[test]
    fn the_old_chat_gets_a_name_that_is_free() {
        let hermes = Fake::default();
        hermes.set_title("tip", "");
        assert!(hermes.name());
        assert_eq!(hermes.title_of("tip"), "Moss until 30 Dec 2026");
        hermes.set_title("tip", "");
        hermes.set_title("other", "Moss until 30 Dec 2026");
        assert!(hermes.name());
        assert_eq!(hermes.title_of("tip"), "Moss until 30 Dec 2026 (2)");
    }

    #[test]
    fn a_name_that_failed_is_not_tried_blindly() {
        for (renames, is_named) in
            [(Answer::Lost, true), (Answer::Nothing, false), (Answer::No("not_found"), false)]
        {
            let hermes = Fake { renames, ..Fake::default() };
            hermes.set_title("tip", "");
            assert_eq!((hermes.name(), hermes.count("rename")), (is_named, 1));
        }
    }

    #[test]
    fn a_long_name_is_cut() {
        let today = Date::constant(2026, 12, 30);
        let long = title(&"é".repeat(200), today, 2);
        assert_eq!(long.chars().count(), MAX_TITLE);
        assert!(long.ends_with("é… until 30 Dec 2026 (2)"));
        let fits = "a".repeat(MAX_TITLE - " until 30 Dec 2026".len());
        assert_eq!(title(&fits, today, 1), format!("{fits} until 30 Dec 2026"));
    }

    proptest! {
        #[test]
        fn any_name_fits(name in random::text(&["Moss ", "until ", "(2)"]), count in 1..MOST_NAMES) {
            let today = Date::constant(2026, 12, 30);
            for name in [name.clone(), name.repeat(20)] {
                let title = title(&name, today, count);
                prop_assert!(title.chars().count() <= MAX_TITLE);
                let start = title.split(" until 30 Dec 2026").next().unwrap_or_default();
                prop_assert!(name.starts_with(start.trim_end_matches('…')));
            }
        }
    }
}
