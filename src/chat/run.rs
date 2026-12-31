//! Finds out whether a chat is the run of a routine. Its first message is then what the routine says, and not one
//! of the user. To send it again would take it out of the run, and wouldn't run the routine.

use super::ChatView;
use crate::transcript::Transcript;
use gpui::{AppContext, Context};

#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub(super) enum Origin {
    /// Until Hermes says it, nothing is offered that would be wrong for a run.
    #[default]
    Unknown,
    /// The user began it.
    Chat,
    Run,
}

impl Origin {
    /// Whether the last message is what a routine says, if that is known. A chat that `has_older` rows isn't read to
    /// its start, so the only message that is here came after the first one. Without any, it can be the first.
    fn is_instruction(self, chat: &Transcript, has_older: bool) -> Option<bool> {
        let is_first = match chat.count_questions() {
            0 => true,
            1 => !has_older,
            _ => false,
        };
        match self {
            _ if !is_first => Some(false),
            Self::Unknown => None,
            Self::Chat => Some(false),
            Self::Run => Some(true),
        }
    }
}

impl ChatView {
    pub(super) fn is_instruction(&self) -> Option<bool> {
        self.origin.is_instruction(&self.transcript, self.older.is_some())
    }

    /// Whether the message at `index` is surely not what a routine says.
    pub(super) fn is_of_user(&self, index: usize) -> bool {
        self.origin == Origin::Chat || self.older.is_some() || !self.transcript.is_first_question(index)
    }

    /// Asks Hermes about it, unless it doesn't matter for this chat, or not yet.
    pub(super) fn find_origin(&mut self, cx: &mut Context<Self>) {
        let is_needed = self.is_instruction().is_none()
            || self.origin == Origin::Unknown
                && self.older.is_none()
                && self.transcript.count_questions() > 0;
        let Some(session) = self.session.clone().filter(|_| is_needed) else { return };
        let (profile, id) = (self.key.profile.clone(), self.session_id.clone());
        let asking = cx.background_spawn(async move { session.run(|client| client.is_run(&profile, &id)) });
        self.finding = Some(cx.spawn(async move |this, cx| {
            // Without an answer, the next connection asks again.
            let Ok(is_run) = asking.await else { return };
            this.update(cx, |this, cx| {
                this.origin = if is_run { Origin::Run } else { Origin::Chat };
                this.redraw(cx);
            })
            .ok();
        }));
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::{Value, json};

    fn user(text: &str) -> Value {
        json!({"role": "user", "text": text})
    }

    fn reply() -> Value {
        json!({"role": "assistant", "text": "Done."})
    }

    fn chat(rows: &[Value]) -> Transcript {
        let mut chat = Transcript::default();
        chat.replace(rows);
        chat
    }

    #[test]
    fn only_the_first_message_of_a_run_is_an_instruction() {
        let start = chat(&[user("Check the shop"), reply()]);
        assert_eq!(Origin::Run.is_instruction(&start, false), Some(true));
        assert_eq!(Origin::Chat.is_instruction(&start, false), Some(false));
        assert_eq!(Origin::Unknown.is_instruction(&start, false), None);
        // The user went on with it.
        let whole = chat(&[user("Check the shop"), reply(), user("And yesterday?")]);
        assert_eq!(Origin::Run.is_instruction(&whole, false), Some(false));
        assert_eq!(Origin::Unknown.is_instruction(&whole, false), Some(false));
    }

    #[test]
    fn knows_the_first_message() {
        let whole = chat(&[reply(), user("Check the shop"), reply(), user("And yesterday?")]);
        let is_first = |index| whole.is_first_question(index);
        assert!(is_first(1) && !is_first(3));
    }

    #[test]
    fn a_message_after_older_rows_is_not_the_instruction() {
        let mut long = chat(&[reply(), user("And yesterday?")]);
        assert_eq!(Origin::Run.is_instruction(&long, true), Some(false));
        assert_eq!(Origin::Unknown.is_instruction(&long, true), Some(false));
        // The older rows come, with the start of the run at last.
        long.prepend(&[reply()]);
        assert_eq!(Origin::Run.is_instruction(&long, true), Some(false));
        long.prepend(&[user("Check the shop"), reply()]);
        assert_eq!(Origin::Run.is_instruction(&long, false), Some(false));
        // The run did so much that its instruction isn't here yet.
        let mut failed = chat(&[reply()]);
        assert_eq!(Origin::Run.is_instruction(&failed, true), Some(true));
        failed.prepend(&[user("Check the shop")]);
        assert_eq!(Origin::Run.is_instruction(&failed, false), Some(true));
    }
}
