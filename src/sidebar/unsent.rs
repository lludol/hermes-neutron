//! The messages that Hermes may not have, and that no chat of the list leads to: it lists no chat without other
//! messages, and none that was deleted. One can also be in the archive, or of a profile that is hidden.

use super::{Row, Sidebar};
use crate::{
    chat::{
        ChatKey,
        resend::{Resend, Resends},
    },
    projects::Location,
    refs,
    seen::Reading,
    theme::profile_hue,
};
use gpui::Context;

impl Row {
    fn of_unsent(copy: &Resend) -> Self {
        let words = || refs::summary(copy.message["text"].as_str().unwrap_or_default()).into();
        Self {
            key: copy.chat.clone(),
            title: Some(copy.title.clone()).filter(|title| !title.is_empty()).unwrap_or_else(words),
            is_named: true,
            is_pinned: false,
            tag: None,
            text: String::new(),
            hue: profile_hue(&copy.chat.profile),
            updated_at: None,
            reading: Reading::default(),
            other_ids: Box::default(),
            location: Location::default(),
            snippet: None,
        }
    }
}

/// Those that the user has to decide about, without the ones that a row in the list has already.
fn unlisted(copies: &[Resend], is_listed: impl Fn(&ChatKey) -> bool) -> Vec<&Resend> {
    copies.iter().filter(|copy| copy.mark().is_some() && !is_listed(&copy.chat)).collect()
}

impl Sidebar {
    pub(super) fn list_unsent(&mut self, cx: &Context<Self>) {
        let listed = self.pins.iter().chain(&self.shown).filter_map(|index| self.rows.get(*index));
        // The row of an agent says it too.
        let listed = listed.chain(&self.permanent.rows);
        let is_listed = |key: &ChatKey| listed.clone().any(|row| row.key == *key);
        self.unsent = unlisted(Resends::all(cx), is_listed).into_iter().map(Row::of_unsent).collect();
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::chat::resend::Stage;

    fn copy(id: &str, title: &str, stage: Stage) -> Resend {
        let mut copy: Resend = serde_json::from_value(serde_json::json!({
            "chat": {"machine": "m", "profile": "p", "id": id}, "row": 4, "revision": 1,
            "message": {"submission_id": id, "text": "@file:/a.txt\n\nCompare the\noffers"},
            "files": [], "is_whole": true, "is_edited": false, "sent_at": null,
        }))
        .unwrap();
        (copy.title, copy.stage) = (title.to_owned().into(), stage);
        copy
    }

    #[test]
    fn every_message_that_waits_has_a_row() {
        let missing = Stage::Missing { is_settled: true };
        let copies = [
            copy("empty", "Roof", missing),
            copy("deleted", "", Stage::Gone),
            copy("start", "", Stage::Unclear),
            copy("listed", "", missing),
            copy("going", "", Stage::Going),
            copy("there", "", Stage::Old),
        ];
        let rows = unlisted(&copies, |key| key.id == "listed".into()).into_iter().map(Row::of_unsent);
        let rows = rows.map(|row| (row.key.id.to_string(), row.title.to_string())).collect::<Vec<_>>();
        let row = |id: &str, title: &str| (id.to_owned(), title.to_owned());
        // An earlier version saved no title.
        let words = "a.txt Compare the offers";
        assert_eq!(rows, [row("empty", "Roof"), row("deleted", words), row("start", words)]);
    }
}
