//! What goes on in a group chat now, and who a message reaches.

use crate::{
    chat::Status,
    effect::{self, Fact},
    groups::{
        rooms::{self, Member},
        saved,
    },
    ids::{ConnectionId, MemberId},
};
use serde_json::Value;
use std::{collections::HashMap, ops::Range};

/// The answer of `groups.state`.
#[derive(Debug, Default)]
pub struct State {
    pub epoch: u64,
    pub latest_seq: u64,
    pub status: Option<Status>,
    pub activity: Vec<Activity>,
    pub decisions: Vec<Decision>,
    /// How many times a discussion can be continued. An older Hermes can't.
    pub most_continues: u64,
    /// Hermes says when something changes, so it is hardly ever asked.
    pub has_events: bool,
    routes: HashMap<MemberId, Route>,
    links: HashMap<MemberId, Link>,
    routing: Routing,
    /// Why the last try to start the agents failed.
    pub error: Option<String>,
}

/// What a member does now.
#[derive(Clone, Debug, PartialEq)]
pub struct Activity {
    pub member: MemberId,
    pub is_waiting: bool,
    pub is_stopping: bool,
    pub tool: Option<String>,
    pub started_at: Option<f64>,
}

/// What the user has to decide before a member goes on.
#[derive(Clone, Debug, PartialEq)]
pub struct Decision {
    pub member: MemberId,
    pub task: String,
    /// The try that the answer is for.
    pub generation: u64,
    pub kind: Asked,
}

#[derive(Clone, Debug, PartialEq)]
pub enum Asked {
    Approval {
        request: String,
        command: String,
        description: String,
        /// What it does, as far as Hermes says so.
        facts: Vec<Fact>,
        /// Whether it shows what it would allow.
        can_allow: bool,
    },
    /// A turn may not have ended well, and is only tried again if the user wants that.
    Retry,
    /// Something that this app doesn't know.
    Other,
}

impl Decision {
    /// Names it, so that an answer reaches only what the user saw.
    pub fn id(&self) -> String {
        let request = match &self.kind {
            Asked::Approval { request, .. } => request,
            _ => "",
        };
        format!("{}/{}/{}/{request}", self.member, self.task, self.generation)
    }

    fn parse(action: &Value) -> Self {
        let text = |value: &Value| value.as_str().unwrap_or_default().to_owned();
        let kind = match action["kind"].as_str() {
            Some("approval") => {
                let approval = &action["approval"];
                let request = text(&action["request_id"]);
                let (command, description) = (text(&approval["command"]), text(&approval["description"]));
                let can_allow = can_allow(&request, approval);
                Asked::Approval { request, command, description, facts: effect::facts(approval), can_allow }
            }
            Some("retry") => Asked::Retry,
            _ => Asked::Other,
        };
        let generation = action["execution_generation"].as_u64().unwrap_or(0);
        Self {
            member: MemberId::new(text(&action["member_id"])),
            task: text(&action["task_id"]),
            generation,
            kind,
        }
    }
}

/// Whether an approval is for this request only, and shows all that it would allow. Otherwise the user can
/// only refuse.
fn can_allow(request: &str, approval: &Value) -> bool {
    let is_same = |id: &Value| id.as_str().is_none_or(|id| id.is_empty() || id == request);
    let is_offered =
        approval["choices"].as_array().is_some_and(|choices| choices.iter().any(|choice| choice == "once"));
    let command = approval["command"].as_str().unwrap_or_default().trim();
    let has_description = approval["description"].as_str().is_some_and(|text| !text.trim().is_empty());
    // A label such as `<tool> (…)` is no command. What it stands for is in the description.
    let label = command.strip_prefix('<').and_then(|rest| rest.split_once("> ("));
    let is_label = label.is_some_and(|(name, _)| !name.is_empty() && !name.contains('>'));
    // Hermes wants to know which of several routines to save, and takes no such answer from a group.
    // For an agent on another machine it leaves the list out, and only its own two lines tell then.
    let title = approval["description"].as_str().unwrap_or_default().lines().next().unwrap_or_default();
    let count = title.strip_prefix("Schedule these ").and_then(|rest| rest.strip_suffix(" jobs:"));
    let has_choice = approval["jobs"].as_array().is_some_and(|jobs| !jobs.is_empty())
        || command.starts_with("<cronjob_manage> (schedule ")
            && count.is_some_and(|count| count.parse::<u32>().is_ok());
    !request.is_empty()
        && !has_choice
        && is_same(&approval["request_id"])
        && is_same(&approval["prompt_id"])
        && is_offered
        && !command.is_empty()
        && (!is_label || has_description)
}

/// Whether the machine with the room can reach a member on another one.
#[derive(Clone, Copy, Debug, PartialEq)]
pub enum Route {
    Ready,
    /// It was never connected to the room.
    Missing,
    /// The permission to ask it ran out.
    Expired,
    Unreachable,
}

/// How Hermes reaches a member over a machine that it has saved. It keeps the permission for that itself.
#[derive(Clone, Debug, PartialEq)]
pub struct Link {
    pub connection: ConnectionId,
    /// What Hermes calls the reason, if the member can't be asked now.
    pub reason: String,
    /// How many questions wait for its machine.
    pub queued: u64,
}

impl Link {
    /// Why the member can't be asked now, and what helps. `home` is the name of the machine with the room.
    pub fn text(&self, name: &str, route: Route, home: &str) -> String {
        if route == Route::Expired {
            return format!("{name} can't answer. {}.", saved::problem(&self.reason, home));
        }
        let waiting = match self.queued {
            0 => "What you ask it waits until then".to_owned(),
            1 => "One question waits for it".to_owned(),
            count => format!("{count} questions wait for it"),
        };
        match saved::is_away(&self.reason) {
            true => format!("{name} answers when its machine is back. {waiting}."),
            // The machine is there, but somebody has to change something on it.
            false => format!("{name} can't answer. {}. {waiting}.", saved::problem(&self.reason, home)),
        }
    }
}

/// Who answers a message that names nobody.
#[derive(Clone, Debug, Default, PartialEq)]
enum Routing {
    #[default]
    Everyone,
    Lead(String),
    /// Hermes picks somebody.
    Auto,
}

impl State {
    pub fn parse(answer: &Value) -> Self {
        let (room, driver, context) = (&answer["room"], &answer["driver_status"], &answer["context"]);
        let array = |value: &Value| value.as_array().cloned().unwrap_or_default();
        let activity = array(&driver["member_activity"]).into_iter().filter_map(|activity| {
            Some(Activity {
                member: MemberId::new(activity["member_id"].as_str()?),
                is_waiting: activity["status"] == "queued",
                is_stopping: activity["status"] == "stopping",
                tool: activity["tool"].as_str().and_then(rooms::clean),
                started_at: activity["started_at"].as_f64(),
            })
        });
        let routes = array(&driver["peer_routes"]).into_iter().filter_map(|route| {
            let status = match route["status"].as_str()? {
                // Hermes connects before each question, which is no problem yet.
                "ready" | "connecting" => Route::Ready,
                "needs_reauthorization" | "needs_attention" => Route::Expired,
                _ => Route::Unreachable,
            };
            Some((MemberId::new(route["member_id"].as_str()?), status))
        });
        let links = array(&driver["peer_routes"]).into_iter().filter_map(|route| {
            let link = Link {
                connection: ConnectionId::new(
                    route["connection_id"].as_str().filter(|it| !it.is_empty())?.to_owned(),
                ),
                reason: route["reason"].as_str().unwrap_or_default().to_owned(),
                queued: route["queued"].as_u64().unwrap_or(0),
            };
            Some((MemberId::new(route["member_id"].as_str()?), link))
        });
        let routing = match (context["routing"].as_str(), context["lead_member_id"].as_str()) {
            (Some("lead"), Some(lead)) => Routing::Lead(lead.to_owned()),
            (Some("auto"), _) => Routing::Auto,
            _ => Routing::Everyone,
        };
        Self {
            epoch: room["authority_epoch"].as_u64().unwrap_or(0),
            latest_seq: room["latest_seq"].as_u64().unwrap_or(0),
            status: driver.is_object().then(|| rooms::status(answer)),
            activity: activity.collect(),
            decisions: array(&driver["pending_actions"]).iter().map(Decision::parse).collect(),
            most_continues: driver["max_continues"].as_u64().unwrap_or(0),
            has_events: answer["change_events"] == true,
            routes: routes.collect(),
            links: links.collect(),
            routing,
            error: driver["last_error"].as_str().and_then(rooms::clean),
        }
    }

    pub fn route(&self, member: &Member) -> Route {
        match member.peer {
            None => Route::Ready,
            Some(_) => self.routes.get(&member.id).copied().unwrap_or(Route::Missing),
        }
    }

    /// The saved machine over which a member joined.
    pub fn link(&self, member: &MemberId) -> Option<&Link> {
        self.links.get(member)
    }

    /// Who will answer a message, in a few words. Each answer costs money. Whom a message names can ask others
    /// in its answer. Hermes lets somebody choose only for a new thread, and asks all agents in any other.
    pub fn audience(&self, members: &[Member], text: &str, is_new_thread: bool) -> String {
        let mentioned = mentioned(members, text);
        let name = |id: &str| members.iter().find(|it| *it.id == *id).map(|it| it.called.to_string());
        match (&mentioned[..], if is_new_thread { &self.routing } else { &Routing::Everyone }) {
            ([], Routing::Lead(lead)) if name(lead).is_some() => {
                format!("{} chooses who answers", name(lead).unwrap_or_default())
            }
            ([], Routing::Auto) => "Hermes chooses who answers".into(),
            ([one], _) => format!("Only {} is asked at first", one.called),
            (some, _) if some.is_empty() || some.len() == members.len() => match members.len() {
                2 => "Both agents are asked".into(),
                count => format!("All {count} agents are asked"),
            },
            (some, _) => format!("{} of {} agents are asked at first", some.len(), members.len()),
        }
    }
}

/// Whom a mention in a message names.
#[derive(Debug, PartialEq)]
pub enum Named<'a> {
    Everyone,
    Handle(&'a Member),
    /// By the name of its profile.
    Profile(&'a Member),
}

/// What names somebody in a message, and where it stands, as Hermes reads it.
pub fn mentions<'a>(members: &'a [Member], text: &str) -> Vec<(Range<usize>, Named<'a>)> {
    let is_same = |one: &str, other: &str| one.to_lowercase() == other.to_lowercase();
    // A member on the machine of the room can be called by its profile too, if nobody else can.
    let aliases = |member: &Member| match (&member.peer, &*member.profile) {
        (Some(_), _) => vec![],
        (None, "default") => vec!["default".to_owned(), "hermes".to_owned()],
        (None, profile) => vec![profile.to_owned()],
    };
    let find = |name: &str| {
        if is_same(name, "all") || is_same(name, "everyone") {
            return Some(Named::Everyone);
        }
        let by_handle = members.iter().find(|member| is_same(&member.handle, name));
        by_handle.map(Named::Handle).or_else(|| {
            let has_alias = |member: &&Member| aliases(member).iter().any(|alias| is_same(alias, name));
            let mut found = members.iter().filter(has_alias);
            let first = found.next();
            first.filter(|_| found.next().is_none()).map(Named::Profile)
        })
    };
    let named = text.match_indices('@').filter_map(|(index, _)| {
        let rest = &text[index + 1..];
        let name = &rest[..rest.find(|it| !is_in_handle(it)).unwrap_or(rest.len())];
        let is_name = name.starts_with(|it: char| it.is_ascii_alphanumeric());
        Some((index..index + 1 + name.len(), find(name).filter(|_| is_name)?))
    });
    named.collect()
}

/// Whether Hermes takes a letter after an `@` as a part of the name.
pub fn is_in_handle(letter: char) -> bool {
    letter.is_ascii_alphanumeric() || "._:-".contains(letter)
}

/// The members that a message asks, as Hermes reads it. There are none if it asks nobody in particular.
pub fn mentioned<'a>(members: &'a [Member], text: &str) -> Vec<&'a Member> {
    let named = mentions(members, text);
    if named.iter().any(|(_, named)| *named == Named::Everyone) {
        return members.iter().collect();
    }
    let is_named = |member: &&Member| {
        let is_it =
            |named: &Named| matches!(named, Named::Handle(it) | Named::Profile(it) if it.id == member.id);
        named.iter().any(|(_, named)| is_it(named))
    };
    members.iter().filter(is_named).collect()
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::groups::rooms::tests::room;
    use serde_json::json;

    fn approval(change: Value) -> Decision {
        let mut action = json!({
            "kind": "approval", "member_id": "default", "task_id": "t", "execution_generation": 2,
            "request_id": "r1", "approval": {"request_id": "r1", "command": "rm -r build",
                "description": "Deletes files", "choices": ["once", "deny"]},
        });
        for (name, value) in change.as_object().unwrap() {
            match name.as_str() {
                "request_id" => action["request_id"] = value.clone(),
                name => action["approval"][name] = value.clone(),
            }
        }
        Decision::parse(&action)
    }

    #[test]
    fn allows_only_what_it_shows() {
        let is_allowed = |change: Value| match approval(change).kind {
            Asked::Approval { can_allow, .. } => can_allow,
            other => panic!("{other:?}"),
        };
        assert!(is_allowed(json!({})) && is_allowed(json!({"prompt_id": "r1"})));
        assert!(is_allowed(json!({"command": "<deploy> (shop)"})), "the description says what it does");
        let routine = json!({"command": "<cronjob_manage> (schedule \"News\")",
            "description": "Schedule \"News\" (every day): Read the news"});
        assert!(is_allowed(routine), "one routine can be allowed");
        let wrong = [
            json!({"command": ""}),
            json!({"command": " \n"}),
            json!({"command": "<deploy> (shop)", "description": ""}),
            json!({"choices": ["deny"]}),
            json!({"choices": null}),
            json!({"request_id": ""}),
            json!({"request_id": "r2"}),
            json!({"prompt_id": "r2"}),
            json!({"jobs": [{"index": 1, "name": "News"}, {"index": 2, "name": "Tea"}]}),
            json!({"command": "<cronjob_manage> (schedule \"News\")",
                "description": "Schedule these 2 jobs:\n1. \"News\"\n2. \"Tea\""}),
        ];
        for change in wrong {
            assert!(!is_allowed(change.clone()), "{change}");
        }
        assert_ne!(approval(json!({})).id(), approval(json!({"request_id": "r2"})).id());
    }

    #[test]
    fn reads_what_the_members_do() {
        let state = State::parse(&json!({
            "room": {"authority_epoch": 3, "latest_seq": 191}, "change_events": true,
            "driver_status": {
                "working": true, "blocked": false, "counts": {}, "max_continues": 5, "last_error": null,
                "pending_actions": [{"kind": "retry", "member_id": "default", "task_id": "t", "execution_generation": 1}],
                "member_activity": [
                    {"member_id": "default", "status": "running", "tool": "terminal", "started_at": 5.},
                    {"member_id": "hermes-server", "status": "queued"}],
                "peer_routes": [{"room_id": "room-1", "member_id": "hermes-server", "status": "needs_reauthorization"}],
            },
        }));
        assert_eq!((state.epoch, state.latest_seq, state.most_continues), (3, 191, 5));
        assert!(state.has_events && state.status == Some(Status::Waiting));
        assert_eq!(state.decisions[0].kind, Asked::Retry);
        assert_eq!(state.activity[0].tool.as_deref(), Some("terminal"));
        assert!(!state.activity[0].is_waiting && state.activity[1].is_waiting);
        let members = room().members;
        assert_eq!(
            members.iter().map(|it| state.route(it)).collect::<Vec<_>>(),
            [Route::Ready, Route::Expired]
        );

        // The room is there, but nothing can work in it.
        let state = State::parse(&json!({"room": {"latest_seq": 1}}));
        assert!(state.status.is_none() && state.most_continues == 0 && !state.has_events);
        assert_eq!(state.route(&members[1]), Route::Missing);
    }

    #[test]
    fn reads_how_a_saved_machine_is() {
        let members = room().members;
        let state = |route: Value| State::parse(&json!({"driver_status": {"peer_routes": [route]}}));
        let read = |status: &str, reason: &str, queued: u64| {
            let route = json!({"member_id": "hermes-server", "status": status, "reason": reason,
                "connection_id": "nas", "queued": queued});
            let state = state(route);
            let (route, link) = (state.route(&members[1]), state.link(&members[1].id).cloned().unwrap());
            assert_eq!(link.connection, "nas".into());
            (route, link.text("Ana", route, "Home"))
        };
        for status in ["ready", "connecting"] {
            assert_eq!(read(status, "", 0).0, Route::Ready, "{status}");
        }
        let away =
            (Route::Unreachable, "Ana answers when its machine is back. 2 questions wait for it.".into());
        assert_eq!(read("offline", "unreachable", 2), away);
        let (route, text) = read("offline", "execution_policy_unsupported", 0);
        assert_eq!(route, Route::Unreachable);
        assert!(text.starts_with("Ana can't answer. Its approvals are off"), "{text}");
        let text = "Ana can't answer. Sign in to its machine again in Hermes on Home.";
        assert_eq!(read("needs_attention", "sign_in_required", 0), (Route::Expired, text.into()));

        // One that joined over an address has none.
        let old = state(json!({"member_id": "hermes-server", "status": "unavailable"}));
        assert!(old.link(&members[1].id).is_none() && old.route(&members[1]) == Route::Unreachable);
    }

    #[test]
    fn says_who_is_asked() {
        let members = room().members;
        let ids =
            |text: &str| mentioned(&members, text).iter().map(|it| it.id.to_string()).collect::<Vec<_>>();
        assert_eq!(ids("Hi @hermes-server, and you?"), ["hermes-server"]);
        assert_eq!(ids("@HERMES go"), ["default"]);
        assert_eq!(ids("@default go"), ["default"], "the profile of the one on the room's machine");
        assert_eq!(ids("@all @hermes"), ["default", "hermes-server"]);
        // Hermes takes the point as a part of the name.
        assert_eq!(ids("mail me at a@b.c, @hermes."), [""; 0]);

        let text = "Ask @Hermes-Server, @default and me@b.c, or @all.";
        let found = mentions(&members, text).into_iter().map(|(range, named)| (&text[range], named));
        let expected =
            [("@Hermes-Server", Named::Handle(&members[1])), ("@default", Named::Profile(&members[0]))];
        assert_eq!(found.collect::<Vec<_>>(), expected, "the point is a part of the last one");

        let audience = |context: &Value, text: &str, is_new_thread: bool| {
            State::parse(&json!({"room": {}, "context": context})).audience(&members, text, is_new_thread)
        };
        let auto = json!({"routing": "auto"});
        let lead = json!({"routing": "lead", "lead_member_id": "default"});
        assert_eq!(audience(&auto, "Hi", true), "Hermes chooses who answers");
        assert_eq!(audience(&lead, "Hi", true), "Hermes · Home chooses who answers");
        // Nobody chooses for a thread that goes on.
        for context in [&Value::Null, &auto, &lead] {
            assert_eq!(audience(context, "Hi", false), "Both agents are asked", "{context}");
        }
        assert_eq!(audience(&Value::Null, "Hi", true), "Both agents are asked");
        for is_new_thread in [true, false] {
            let audience = |text: &str| audience(&lead, text, is_new_thread);
            assert_eq!(audience("@hermes-server"), "Only Hermes · Server is asked at first");
            assert_eq!(audience("@all"), "Both agents are asked");
        }
    }
}
