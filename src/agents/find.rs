//! Finds the permanent chat of an agent, or makes it for the first message.
//!
//! It is known by its exact title, and there is never a second one. So it is only made if Hermes just proved that there
//! is none. If two make it at once, Hermes lets only one have the title, and the other one takes that chat.

use super::TITLE;
use crate::{gateway::Refusal, ids::ProfileId, transcript::string};
use anyhow::{Error, Result, anyhow, bail};
use serde_json::{Value, json};

const UNCLEAR: &str =
    "Hermes didn't say whether this agent has its chat already, so the app didn't make one.";

/// Which chat has the title.
#[derive(Debug, PartialEq)]
pub(super) enum Found {
    Chat(String),
    None,
    /// The answer proves nothing.
    Unclear,
}

/// The row of the chat that has the title.
fn row(answer: &Value) -> Option<&Value> {
    // After a compression, the first part has the title.
    let is_it = |row: &&Value| match row["root_title"].as_str().filter(|title| !title.is_empty()) {
        Some(title) => title == TITLE,
        None => row["title"] == TITLE,
    };
    answer["sessions"].as_array()?.iter().find(is_it)
}

/// All ids of a chat, the one to open first.
fn ids(row: &Value) -> impl Iterator<Item = &str> {
    ["resolved_id", "session_id", "id"].into_iter().map(|name| string(row, name)).filter(|id| !id.is_empty())
}

/// Whether the chat that has the title is known by one of these ids.
pub(super) fn is_one_of(answer: &Value, known: &[&str]) -> bool {
    row(answer).is_some_and(|row| ids(row).any(|id| known.contains(&id)))
}

/// What to ask to find the chat of a profile that has the title.
pub(super) fn question(profile: &ProfileId) -> Value {
    json!({"profile": profile, "title": TITLE, "limit": 200, "include_hidden": true})
}

pub(super) fn read(answer: &Value) -> Found {
    let Some(rows) = answer["sessions"].as_array() else { return Found::Unclear };
    match row(answer) {
        Some(row) => ids(row).next().map_or(Found::Unclear, |id| Found::Chat(id.to_owned())),
        None if rows.is_empty() => Found::None,
        // An older Hermes gives its last chats, whatever title it is asked for.
        None => Found::Unclear,
    }
}

/// Whether somebody else has the title.
fn is_taken(error: &Error) -> bool {
    error.downcast_ref::<Refusal>().is_some_and(|refusal| {
        refusal.code == 4022
            || refusal.message.contains("already in use")
            || refusal.message.contains("admission_conflict")
    })
}

/// Gives the snapshot of the permanent chat. `creation` is what a new chat of this profile is made with. `call` asks
/// Hermes for a method. The flag says whether the chat was there before.
pub async fn find_or_make(
    call: impl AsyncFn(&'static str, Value) -> Result<Value>,
    profile: &ProfileId,
    mut creation: Value,
) -> Result<(Value, bool)> {
    let look_up = async || call("session.list", question(profile)).await.map(|answer| read(&answer));
    let take = async |id: String| {
        let params = json!({"session_id": id, "profile": profile, "omit_messages": true});
        call("session.resume", params).await.map(|snapshot| (snapshot, true))
    };
    match look_up().await {
        Ok(Found::Chat(id)) => return take(id).await,
        Ok(Found::None) => {}
        Ok(Found::Unclear) => bail!(UNCLEAR),
        Err(error) => bail!("{UNCLEAR} {error}"),
    }
    creation["title"] = TITLE.into();
    creation["hidden"] = true.into();
    creation["follow_profile_config"] = true.into();
    let snapshot = match call("session.create", creation).await {
        Ok(snapshot) => snapshot,
        Err(error) if is_taken(&error) => match look_up().await {
            Ok(Found::Chat(id)) => return take(id).await,
            _ => return Err(error),
        },
        // It may be there now, which the next try finds.
        Err(error) => return Err(error),
    };
    let params = json!({"session_id": snapshot["session_id"], "profile": profile, "title": TITLE});
    let error = match call("session.title", params).await {
        Ok(_) => return Ok((snapshot, false)),
        Err(error) => error,
    };
    // A newer Hermes gives the title together with the chat, and has no such method. And somebody else can have made
    // the chat meanwhile. Only the list says what is true.
    match look_up().await {
        Ok(Found::Chat(id)) => {
            let (chat, _) = take(id).await?;
            let was_there = chat["session_id"] != snapshot["session_id"];
            Ok((chat, was_there))
        }
        _ => Err(anyhow!("Hermes didn't give the new chat its name. {error}")),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::{cell::RefCell, task::Poll};

    /// A Hermes with the chats of one profile, by their titles, and all that it was asked.
    #[derive(Default)]
    struct Hermes {
        chats: RefCell<Vec<(String, String)>>,
        asked: RefCell<Vec<&'static str>>,
        /// It titles new chats itself, and has no `session.title`.
        is_new: bool,
        ignores_title: bool,
        /// Somebody else makes the chat right before this app does.
        is_raced: bool,
        fails: Option<&'static str>,
    }

    async fn pause() {
        let mut is_over = false;
        futures::future::poll_fn(|cx| {
            cx.waker().wake_by_ref();
            if std::mem::replace(&mut is_over, true) { Poll::Ready(()) } else { Poll::Pending }
        })
        .await;
    }

    fn refusal(code: i64, message: &str) -> Error {
        Refusal { code, message: message.into(), data: Value::Null }.into()
    }

    impl Hermes {
        fn with(chats: &[(&str, &str)]) -> Self {
            let chats = chats.iter().map(|(id, title)| (id.to_string(), title.to_string())).collect();
            Self { chats: RefCell::new(chats), ..Self::default() }
        }

        fn has_title(&self) -> bool {
            self.chats.borrow().iter().any(|chat| chat.1 == TITLE)
        }

        async fn answer(&self, method: &'static str, params: Value) -> Result<Value> {
            self.asked.borrow_mut().push(method);
            // Another request can come between two of them.
            pause().await;
            if self.fails == Some(method) {
                bail!("The connection is gone.");
            }
            match method {
                "session.list" => {
                    let chats = self.chats.borrow();
                    let chats =
                        chats.iter().filter(|it| self.ignores_title || params["title"] == it.1.as_str());
                    let rows = chats.map(|(id, title)| json!({"id": id, "resolved_id": id, "title": title}));
                    Ok(json!({"sessions": rows.collect::<Vec<_>>()}))
                }
                "session.create" => {
                    assert!(params["hidden"] == true && params["follow_profile_config"] == true);
                    if self.is_raced && !self.has_title() {
                        self.chats.borrow_mut().push(("theirs".into(), TITLE.into()));
                    }
                    if self.is_new && self.has_title() {
                        return Err(refusal(-32000, "admission_conflict"));
                    }
                    let id = format!("made-{}", self.chats.borrow().len());
                    let title = if self.is_new { TITLE } else { "" };
                    self.chats.borrow_mut().push((id.clone(), title.into()));
                    Ok(json!({"session_id": id}))
                }
                "session.title" if self.is_new => Err(refusal(-32601, "unknown method")),
                "session.title" => {
                    if self.has_title() {
                        return Err(refusal(4022, "Title 'Bot Chat' is already in use by session theirs"));
                    }
                    let mut chats = self.chats.borrow_mut();
                    let chat = chats.iter_mut().find(|chat| params["session_id"] == chat.0.as_str());
                    chat.unwrap().1 = TITLE.into();
                    Ok(json!({}))
                }
                _ => Ok(json!({"session_id": params["session_id"], "is_old": true})),
            }
        }

        async fn send(&self) -> Result<(String, bool)> {
            let call = async |method, params| self.answer(method, params).await;
            let creation = json!({"request_id": "r", "profile": "garden"});
            let (snapshot, was_there) = find_or_make(call, &"garden".into(), creation).await?;
            Ok((snapshot["session_id"].as_str().unwrap().to_owned(), was_there))
        }

        fn run(&self) -> Result<(String, bool)> {
            futures::executor::block_on(self.send())
        }

        fn titled(&self) -> usize {
            self.chats.borrow().iter().filter(|chat| chat.1 == TITLE).count()
        }

        fn has_made(&self) -> bool {
            self.asked.borrow().contains(&"session.create")
        }
    }

    #[test]
    fn takes_the_chat_that_is_there() {
        let hermes = Hermes::with(&[("other", "Roof"), ("old", TITLE)]);
        assert_eq!(hermes.run().unwrap(), ("old".into(), true));
        assert!(!hermes.has_made());
        // Only the first part of a compressed chat has the title.
        let row = json!({"id": "root", "resolved_id": "tip", "title": "Bot Chat #2", "root_title": TITLE});
        assert_eq!(read(&json!({"sessions": [row]})), Found::Chat("tip".into()));
        let branch = json!({"id": "a", "title": TITLE, "root_title": "Roof"});
        assert_eq!(read(&json!({"sessions": [branch]})), Found::Unclear);
    }

    #[test]
    fn makes_one_if_there_is_none() {
        for is_new in [false, true] {
            let hermes = Hermes { is_new, ..Hermes::with(&[("other", "Roof")]) };
            assert_eq!(hermes.run().unwrap(), ("made-1".into(), false));
            assert_eq!(hermes.titled(), 1);
            assert_eq!(hermes.run().unwrap(), ("made-1".into(), true), "the next one finds it");
            assert_eq!(hermes.titled(), 1);
        }
    }

    #[test]
    fn makes_none_if_the_answer_proves_nothing() {
        // An old server ignores the title.
        let hermes = Hermes { ignores_title: true, ..Hermes::with(&[("other", "Roof")]) };
        assert_eq!(hermes.run().unwrap_err().to_string(), UNCLEAR);
        assert!(!hermes.has_made());
        // But it may have named the chat among the others.
        let hermes = Hermes { ignores_title: true, ..Hermes::with(&[("other", "Roof"), ("old", TITLE)]) };
        assert_eq!(hermes.run().unwrap(), ("old".into(), true));
        let hermes = Hermes { fails: Some("session.list"), ..Hermes::default() };
        assert!(hermes.run().unwrap_err().to_string().starts_with(UNCLEAR));
        assert!(!hermes.has_made());
        assert_eq!(
            [json!({}), json!({"sessions": null})].map(|it| read(&it)),
            [Found::Unclear, Found::Unclear]
        );
        assert_eq!(read(&json!({"sessions": [{"title": TITLE}]})), Found::Unclear, "it has no id");
    }

    #[test]
    fn two_at_once_get_the_same_chat() {
        for is_new in [false, true] {
            let hermes = Hermes { is_new, ..Hermes::default() };
            let both = futures::executor::block_on(async { futures::join!(hermes.send(), hermes.send()) });
            assert_eq!(both.0.unwrap().0, both.1.unwrap().0);
            assert_eq!(hermes.titled(), 1);
            let hermes = Hermes { is_new, is_raced: true, ..Hermes::default() };
            assert_eq!(hermes.run().unwrap(), ("theirs".into(), true), "another app was faster");
            assert_eq!(hermes.titled(), 1);
        }
    }

    #[test]
    fn a_failure_makes_nothing_more() {
        let hermes = Hermes { fails: Some("session.create"), ..Hermes::default() };
        assert!(hermes.run().is_err());
        assert_eq!(hermes.asked.borrow().iter().filter(|it| **it == "session.create").count(), 1);
        // Without its name, nothing is sent to it, or nobody would find it again.
        let hermes = Hermes { fails: Some("session.title"), ..Hermes::default() };
        assert!(hermes.run().unwrap_err().to_string().starts_with("Hermes didn't give"));
    }
}
