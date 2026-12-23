//! Finds out whether a chat is the run of a routine. Its first message is then what the routine says, and not one
//! of the user. To send it again would take it out of the run, and wouldn't run the routine.

use super::ChatView;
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
    /// Whether the last message is what a routine says, if that is known.
    fn is_instruction(self, is_first: bool) -> Option<bool> {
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
        self.origin.is_instruction(self.transcript.has_one_question())
    }

    /// Asks Hermes about it, unless it doesn't matter for this chat.
    pub(super) fn find_origin(&mut self, cx: &mut Context<Self>) {
        let Some(session) = self.session.clone().filter(|_| self.is_instruction().is_none()) else { return };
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

    #[test]
    fn only_the_first_message_of_a_run_is_an_instruction() {
        assert_eq!(Origin::Run.is_instruction(true), Some(true));
        assert_eq!(Origin::Run.is_instruction(false), Some(false), "the user went on with it");
        assert_eq!(Origin::Chat.is_instruction(true), Some(false));
        assert_eq!(Origin::Unknown.is_instruction(true), None);
        assert_eq!(Origin::Unknown.is_instruction(false), Some(false));
    }
}
