//! Types for ids, so that one can't stand in the place of another.
//!
//! Each can be read as the text that it is, but no text becomes one by itself: `new` is only for where the text comes
//! in, such as an answer of Hermes. In files and in what goes to Hermes, they are plain texts.

use gpui::SharedString;
use serde::{Deserialize, Serialize};
use std::{borrow::Borrow, fmt, ops::Deref};

macro_rules! ids {
    ($($(#[$about:meta])* $name:ident,)*) => {$(
        $(#[$about])*
        #[derive(Clone, Default, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize)]
        #[serde(transparent)]
        pub struct $name(SharedString);

        impl $name {
            pub fn new(text: impl Into<SharedString>) -> Self {
                Self(text.into())
            }
        }

        impl Deref for $name {
            type Target = str;

            fn deref(&self) -> &str {
                &self.0
            }
        }

        /// Finds it in a map by its text.
        impl Borrow<str> for $name {
            fn borrow(&self) -> &str {
                &self.0
            }
        }

        impl fmt::Debug for $name {
            fn fmt(&self, output: &mut fmt::Formatter<'_>) -> fmt::Result {
                fmt::Debug::fmt(&self.0, output)
            }
        }

        impl fmt::Display for $name {
            fn fmt(&self, output: &mut fmt::Formatter<'_>) -> fmt::Result {
                output.write_str(&self.0)
            }
        }

        /// The app itself has to say what a text is, with `new`.
        #[cfg(test)]
        impl From<&str> for $name {
            fn from(text: &str) -> Self {
                Self::new(text)
            }
        }
    )*};
}

macro_rules! texts {
    ($($name:ident)*) => {$(
        impl $name {
            /// For what is shown.
            pub fn text(&self) -> SharedString {
                self.0.clone()
            }
        }
    )*};
}

ids! {
    /// A profile of a machine, by its name.
    ProfileId,
    /// What Hermes calls a chat. The runs of routines are chats too.
    ChatId,
    /// What Hermes calls a routine. Its runs have ids of their own.
    RoutineId,
    /// What Hermes calls a group.
    RoomId,
    /// An agent in a group. It isn't its profile, since two can have the same one on two machines.
    MemberId,
    /// A machine that a Hermes has saved, by the name that only this Hermes knows.
    ConnectionId,
    /// A message in a group. The app makes it, and Hermes takes a message with the same one only once.
    EventId,
    /// The same for a message in a chat.
    SubmissionId,
    /// What Hermes calls a message in a chat once it has it.
    AdmissionId,
    /// A question of Hermes that the user or the app answers.
    RequestId,
    /// What Hermes calls a question on the side that it works on.
    TaskId,
    /// What Hermes calls a task on its kanban board.
    KanbanId,
    /// A terminal, by a name that the app made up. What Hermes calls its shell is a secret, and stays with the connection.
    TerminalId,
}

texts!(ProfileId ChatId RoomId);

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{
        chat::resend::Resend,
        groups::Unfinished,
        layout::Layout,
        store::{save_dismissed_sign_ins, save_hidden_profiles},
        tiles::TabRef,
    };
    use serde::de::DeserializeOwned;
    use serde_json::json;
    use std::collections::HashMap;

    /// What is read from this file is written the same again.
    fn stays<T: Serialize + DeserializeOwned>(file: &str) {
        let read: T = serde_json::from_str(file).unwrap();
        assert_eq!(serde_json::to_string(&read).unwrap(), file);
    }

    /// The same for what this function saves.
    fn stays_for<T: Serialize + DeserializeOwned>(_: fn(T), file: &str) {
        stays::<T>(file);
    }

    #[test]
    fn an_id_is_a_plain_text() {
        let id = ChatId::new("a/1 é");
        assert_eq!(json!({"session_id": id}), json!({"session_id": "a/1 é"}));
        assert_eq!((id.to_string(), format!("{id:?}")), ("a/1 é".to_owned(), "\"a/1 é\"".to_owned()));
        assert_eq!(HashMap::from([(id, 1)]).get("a/1 é"), Some(&1), "a map finds it by its text");
    }

    /// Without its line ends and spaces, each is what the version before the types has written.
    #[test]
    fn the_files_of_earlier_versions_stay_the_same() {
        // All three files with the arrangement of the tabs.
        stays::<Layout<TabRef>>(concat!(
            r#"{"root":{"Tile":{"id":0,"tabs":["#,
            r#"{"key":{"machine":"m","profile":"default","id":"c1"},"title":"A chat"},"#,
            r#"{"room":{"machine":"m","profile":"work","id":"r1"},"title":"A group"},"#,
            r#"{"routine":{"machine":"m","profile":"work","id":"j1"},"title":"A routine"},"#,
            r#"{"key":{"machine":"m","profile":"default","id":""},"title":"New chat"}"#,
            r#"],"active":1}},"active":0,"next_id":1}"#,
        ));
        // resends.json
        stays::<Vec<Resend>>(concat!(
            r#"[{"chat":{"machine":"m","profile":"default","id":"c1"},"title":"A chat","row":0,"#,
            r#""waiting":{"id":"a1","is_over":false},"revision":4,"#,
            r#""message":{"submission_id":"s1","text":"Hi"},"#,
            r#""files":[{"name":"a.txt","file":"f1"}],"is_whole":true,"is_edited":true,"sent_at":5.5}]"#,
        ));
        // groups.json
        let groups = concat!(
            r#"{"plans":[{"room":"r1","name":"A group","members":[{"member_id":"m1"}],"#,
            r#""home":{"machine":"m","profile":"default"},"authority":"i1","#,
            r#""guests":[{"place":{"machine":"n","profile":"work"},"member":"m2","installation":"i2","#,
            r#""digest":"d"}],"made_at":1.5,"invited":["m2"],"is_given_up":false}],"#,
            r#""unsent":{"r1":{"event":"e1","payload":{"text":"Hi"},"after":3,"is_held":true,"files":0,"#,
            r#""sent_at":2.5,"room":{"room":{"machine":"m","profile":"default","id":"r1"},"title":"A group"}}},"#,
            r#""seated":{"r1/m2":3.5},"renamed":{"r1":[4.5,1.5]}}"#,
        );
        stays::<Unfinished>(groups);
        let (read, is_whole) = Unfinished::read(groups.as_bytes());
        assert_eq!((serde_json::to_string(&read).unwrap(), is_whole), (groups.to_owned(), true));
        stays_for(save_hidden_profiles, r#"[["m","work"]]"#);
        stays_for(save_dismissed_sign_ins, r#"[["m","anthropic","work"]]"#);
    }
}
