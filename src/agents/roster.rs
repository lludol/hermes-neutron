//! The agents of a machine, as `profiles.list` gives them. An agent is a profile with one permanent chat.

use crate::{
    ids::{ChatId, ProfileId},
    joined, refs,
    transcript::string,
};
use gpui::SharedString;
use serde_json::Value;
use std::{cmp::Ordering, collections::HashMap, time::Instant};

/// What Hermes calls the permanent chat of each agent. The chat is known by it, and never by a saved id.
pub const TITLE: &str = "Bot Chat";

/// The part of a profile where the official app keeps how its agent looks.
const LOOKS: &str = "hermes-bots";

/// The permanent chat of an agent.
#[derive(Clone, Debug, PartialEq)]
pub struct Permanent {
    /// It stays the same when Hermes compresses the chat.
    pub owner: ChatId,
    /// The one to open, which changes then.
    pub id: ChatId,
    pub preview: SharedString,
    pub updated_at: Option<f64>,
}

#[derive(Clone, Debug, PartialEq)]
pub enum Talk {
    /// Hermes doesn't say it, such as for a profile that it doesn't serve now.
    Unknown,
    /// Nobody has written to the agent yet.
    None,
    Chat(Permanent),
}

#[derive(Clone, Debug, PartialEq)]
pub struct Agent {
    pub profile: ProfileId,
    pub name: SharedString,
    pub has_photo: bool,
    /// It is another one after the look of the agent changed, if Hermes says so.
    pub look: SharedString,
    pub talk: Talk,
}

impl Agent {
    pub fn chat(&self) -> Option<&Permanent> {
        match &self.talk {
            Talk::Chat(chat) => Some(chat),
            Talk::Unknown | Talk::None => None,
        }
    }

    fn parse(row: &Value) -> Option<Self> {
        let profile = ProfileId::new(row["name"].as_str().filter(|name| !name.is_empty())?.to_owned());
        let title = one_line(string(&row["ui_meta"][LOOKS], "title"));
        let names = [title, one_line(string(row, "display_name"))];
        let name = names.into_iter().find(|name| !name.is_empty()).unwrap_or_else(|| profile.to_string());
        let talk = match row.get("canonical_session") {
            None => Talk::Unknown,
            Some(Value::Null) => Talk::None,
            Some(chat) => Permanent::parse(chat).map_or(Talk::Unknown, Talk::Chat),
        };
        let look = match &row["ui_meta_revisions"][LOOKS] {
            Value::Null => String::new(),
            revision => revision.to_string(),
        };
        let has_photo = row["has_avatar"] == true;
        Some(Self { profile, name: name.into(), has_photo, look: look.into(), talk })
    }
}

impl Permanent {
    fn parse(chat: &Value) -> Option<Self> {
        let id = |name: &str| chat[name].as_str().filter(|id| !id.is_empty()).map(str::to_owned);
        let owner = id("id").or_else(|| id("resolved_id"))?;
        let resolved = id("resolved_id").unwrap_or_else(|| owner.clone());
        let updated_at = chat["last_active"].as_f64().or_else(|| chat["started_at"].as_f64());
        Some(Self {
            owner: ChatId::new(owner),
            id: ChatId::new(resolved),
            preview: preview(string(chat, "preview")).into(),
            updated_at: updated_at.filter(|time| *time > 0.),
        })
    }
}

/// The last message on one line. One of another agent begins with its name.
fn preview(text: &str) -> String {
    match crate::dm::Letter::parse(text) {
        Some(letter) => format!("{}: {}", letter.name, one_line(&letter.text)),
        None => refs::summary(refs::authored_preview(joined::preview(text))),
    }
}

fn one_line(text: &str) -> String {
    text.split_whitespace().collect::<Vec<_>>().join(" ")
}

/// The agents of the answer of `profiles.list`. There are none if this Hermes knows no permanent chats.
pub fn parse(answer: &Value) -> Option<Vec<Agent>> {
    let rows = answer["profiles"].as_array()?;
    rows.iter()
        .any(|row| row.get("canonical_session").is_some())
        .then(|| rows.iter().filter_map(Agent::parse).collect())
}

/// Leaves the chats of those agents as they were `known` that `started_over` after Hermes was asked for the `new` list.
/// It can still have the old chat.
pub fn keep_newer(
    new: &mut [Agent],
    known: &[Agent],
    started_over: &HashMap<ProfileId, Instant>,
    asked_at: Instant,
) {
    let is_old = |agent: &&mut Agent| started_over.get(&agent.profile).is_some_and(|time| *time >= asked_at);
    for agent in new.iter_mut().filter(is_old) {
        if let Some(known) = known.iter().find(|known| known.profile == agent.profile) {
            agent.talk = known.talk.clone();
        }
    }
}

/// The one with the last message comes first. Those without one come after them, by their names.
pub fn order(one: (Option<f64>, &str), other: (Option<f64>, &str)) -> Ordering {
    let time = |time: Option<f64>| time.unwrap_or(0.);
    time(other.0).total_cmp(&time(one.0)).then_with(|| one.1.to_lowercase().cmp(&other.1.to_lowercase()))
}

/// The profile that agents of the same machine call by a handle: its name, and `hermes` for the default one, as long as
/// no profile has that name.
pub fn profile_of(handle: &str, profiles: &[ProfileId]) -> Option<ProfileId> {
    let find = |name: &str| profiles.iter().find(|profile| profile.eq_ignore_ascii_case(name)).cloned();
    find(handle).or_else(|| find("default").filter(|_| handle.eq_ignore_ascii_case("hermes")))
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;
    use std::time::Duration;

    fn agent(row: Value) -> Agent {
        Agent::parse(&row).unwrap()
    }

    #[test]
    fn an_agent_is_called_as_the_user_named_it() {
        let named = json!({"name": "garden", "display_name": "Garden", "ui_meta": {LOOKS: {"title": " Moss  Green "}}});
        assert_eq!(agent(named).name, "Moss Green");
        let empty = json!({"name": "garden", "display_name": "Garden", "ui_meta": {LOOKS: {"title": " "}}});
        assert_eq!(agent(empty).name, "Garden");
        assert_eq!(agent(json!({"name": "garden", "ui_meta": null})).name, "garden");
        assert_eq!(Agent::parse(&json!({"name": ""})), None);
        assert_eq!(Agent::parse(&json!({})), None);
    }

    #[test]
    fn what_hermes_leaves_out_is_not_known() {
        let talk = |row: Value| agent(row).talk;
        assert_eq!(talk(json!({"name": "a"})), Talk::Unknown);
        assert_eq!(talk(json!({"name": "a", "canonical_session": null})), Talk::None);
        assert_eq!(talk(json!({"name": "a", "canonical_session": {}})), Talk::Unknown, "it names no chat");
        let chat = json!({"id": "root", "resolved_id": "tip", "preview": "The  beds\nare ready", "last_active": 7.5});
        let chat = agent(json!({"name": "a", "canonical_session": chat})).chat().cloned().unwrap();
        assert_eq!((&*chat.owner, &*chat.id), ("root", "tip"));
        assert_eq!((&*chat.preview, chat.updated_at), ("The beds are ready", Some(7.5)));
        // Before it was ever compressed.
        let chat = agent(json!({"name": "a", "canonical_session": {"id": "root"}})).chat().cloned().unwrap();
        assert_eq!((&*chat.owner, &*chat.id, chat.updated_at), ("root", "root", None));
    }

    #[test]
    fn a_letter_says_who_wrote_it() {
        let chat = json!({"id": "a", "preview": "Message from 🤖 Moss (@garden): The beds\nare ready"});
        let chat = agent(json!({"name": "a", "canonical_session": chat})).chat().cloned().unwrap();
        assert_eq!(chat.preview, "Moss: The beds are ready");
    }

    #[test]
    fn an_older_hermes_has_no_agents() {
        assert_eq!(parse(&json!({"profiles": [{"name": "default"}, {"name": "garden"}]})), None);
        assert_eq!(parse(&json!({})), None);
        let one = json!({"profiles": [{"name": "default", "canonical_session": null}, {"name": "garden"}]});
        assert_eq!(parse(&one).unwrap().len(), 2);
    }

    #[test]
    fn a_late_list_does_not_bring_the_old_chat_back() {
        let list = |id: Value| {
            let chat = |id: &Value| if id.is_null() { Value::Null } else { json!({"id": id}) };
            let rows = [("garden", chat(&id)), ("shed", chat(&"b".into()))];
            let rows = rows.map(|(name, chat)| json!({"name": name, "canonical_session": chat}));
            parse(&json!({"profiles": rows})).unwrap()
        };
        let before = Instant::now();
        let over = before + Duration::from_secs(1);
        let after = over + Duration::from_secs(1);
        let started_over = HashMap::from([("garden".into(), over)]);
        let take = |new: Value, asked_at| {
            let mut new = list(new);
            keep_newer(&mut new, &list(Value::Null), &started_over, asked_at);
            assert_eq!(&*new[1].chat().unwrap().id, "b", "the others are as Hermes says");
            new[0].chat().map(|chat| chat.id.to_string())
        };
        assert_eq!(take("old".into(), before), None);
        assert_eq!(take("old".into(), over), None);
        // The next message made it.
        assert_eq!(take("new".into(), after), Some("new".into()));
    }

    #[test]
    fn the_last_message_comes_first() {
        let mut all = [(None, "Zoe"), (Some(3.), "Ada"), (None, "bo"), (Some(9.), "Cy")];
        all.sort_by(|one, other| order(*one, *other));
        assert_eq!(all.map(|it| it.1), ["Cy", "Ada", "bo", "Zoe"]);
    }

    #[test]
    fn finds_who_a_handle_is() {
        let profiles: Vec<ProfileId> = vec!["default".into(), "garden".into()];
        assert_eq!(profile_of("garden", &profiles), Some("garden".into()));
        assert_eq!(profile_of("hermes", &profiles), Some("default".into()));
        assert_eq!(profile_of("default", &profiles), Some("default".into()));
        assert_eq!(profile_of("kitchen", &profiles), None);
        // A profile can have that name.
        let profiles: Vec<ProfileId> = vec!["default".into(), "hermes".into()];
        assert_eq!(profile_of("hermes", &profiles), Some("hermes".into()));
    }
}
