//! Group chats as Hermes lists them, and who takes part in them.
//!
//! A room belongs to one machine, which keeps its log and runs all turns. Its members are profiles of that
//! machine, or of others, which it asks over a link between the two. The room is stored in one profile, which
//! doesn't have to be a member.

use crate::{
    chat::{ChatKey, Status, is_hidden},
    theme::profile_hue,
};
use gpui::SharedString;
use serde::{Deserialize, Serialize};
use serde_json::Value;
use std::collections::HashMap;

/// More of a name says nothing.
const MAX_NAME: usize = 80;

/// A room that can be opened. The field has another name than the one of a chat, so that a saved tab says what
/// it is.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct RoomRef {
    /// The profile is the one whose store has the room.
    pub room: ChatKey,
    pub title: SharedString,
}

#[derive(Clone, Debug, PartialEq)]
pub struct Room {
    pub key: ChatKey,
    pub name: SharedString,
    pub members: Vec<Member>,
    /// The installation of Hermes that has the room, and how often that changed.
    pub authority: String,
    pub epoch: u64,
    pub updated_at: f64,
    /// The number of its last event.
    pub latest: u64,
}

impl Room {
    /// Reads a room of the answer to a question about `profile`.
    pub fn parse(machine: &SharedString, profile: &str, room: &Value) -> Option<Self> {
        let id = room["room_id"].as_str().filter(|id| !id.is_empty())?;
        if room["disbanded_at"].is_number() {
            return None;
        }
        // Only the list of all rooms says whose store has it.
        let profile = room["profile"].as_str().unwrap_or(profile);
        let key = ChatKey {
            machine: machine.clone(),
            profile: profile.to_owned().into(),
            id: id.to_owned().into(),
        };
        Some(Self {
            key,
            name: clean(text(room, "name")).unwrap_or_else(|| "Group without a name".into()).into(),
            members: members(&room["members"]),
            authority: text(room, "authority_gateway_id").to_owned(),
            epoch: room["authority_epoch"].as_u64().unwrap_or(0),
            updated_at: room["updated_at"].as_f64().unwrap_or(0.),
            latest: room["latest_seq"].as_u64().unwrap_or(0),
        })
    }

    /// Names the room for what the app remembers of it, however it was found.
    pub fn seen_key(&self) -> ChatKey {
        let machine = self.authority.clone().into();
        ChatKey { machine, profile: SharedString::default(), id: self.key.id.clone() }
    }

    pub fn to_ref(&self) -> RoomRef {
        RoomRef { room: self.key.clone(), title: self.name.clone() }
    }

    /// A room that no list has, but the user wrote a message to it that wasn't sent.
    pub fn lost(at: RoomRef) -> Self {
        let authority = String::new();
        Self {
            key: at.room,
            name: at.title,
            members: Vec::new(),
            authority,
            epoch: 0,
            updated_at: 0.,
            latest: 0,
        }
    }

    /// Every other room has members.
    pub fn is_lost(&self) -> bool {
        self.members.is_empty() && self.authority.is_empty()
    }

    pub fn has_peers(&self) -> bool {
        self.members.iter().any(|member| member.peer.is_some())
    }

    pub fn member(&self, id: &str) -> Option<&Member> {
        self.members.iter().find(|member| member.id == id)
    }
}

/// Who takes part. Only the id names one: several can have the same profile, on different machines.
#[derive(Clone, Debug, PartialEq)]
pub struct Member {
    pub id: String,
    pub profile: SharedString,
    /// What a message calls it after an `@`.
    pub handle: SharedString,
    pub name: SharedString,
    /// What names only this one: its name, or its handle if another one has the same name.
    pub called: SharedString,
    /// The installation of Hermes that it is on, if that isn't the one with the room.
    pub peer: Option<Peer>,
    pub hue: f32,
    /// What is on its picture, which no other member has.
    pub initials: SharedString,
}

#[derive(Clone, Debug, PartialEq)]
pub struct Peer {
    pub installation: String,
    /// What the machine could do when the member was added.
    pub digest: String,
}

fn text<'a>(value: &'a Value, name: &str) -> &'a str {
    value[name].as_str().unwrap_or_default()
}

/// A name on one line, without anything that can't be seen. There is none if nothing is left.
pub fn clean(name: &str) -> Option<String> {
    let name: String = name.chars().map(|it| if it.is_whitespace() { ' ' } else { it }).collect();
    let name: String = name.chars().filter(|it| !is_hidden(*it)).collect();
    let name = name.split_whitespace().collect::<Vec<_>>().join(" ");
    if name.chars().count() > MAX_NAME {
        let start: String = name.chars().take(MAX_NAME - 1).collect();
        return Some(format!("{}…", start.trim_end()));
    }
    (!name.is_empty()).then_some(name)
}

/// Reads who takes part, and chooses their looks.
pub fn members(rows: &Value) -> Vec<Member> {
    let rows = rows.as_array().into_iter().flatten();
    let mut members: Vec<_> = rows.filter_map(member).collect();
    let names: Vec<_> = members.iter().map(|it| it.name.to_lowercase()).collect();
    for (member, name) in members.iter_mut().zip(&names) {
        if names.iter().filter(|it| *it == name).count() > 1 {
            member.called = format!("@{}", member.handle).into();
        }
    }
    let hues = spread(&members.iter().map(|it| profile_hue(&it.id)).collect::<Vec<_>>());
    let initials = initials(&members.iter().map(|it| &*it.called).collect::<Vec<_>>());
    for (member, (hue, initials)) in members.iter_mut().zip(hues.into_iter().zip(initials)) {
        (member.hue, member.initials) = (hue, initials.into());
    }
    members
}

fn member(row: &Value) -> Option<Member> {
    let profile = text(row, "profile");
    // Older rooms only name the profile.
    let id = Some(text(row, "member_id")).filter(|it| !it.is_empty()).unwrap_or(profile);
    if id.is_empty() {
        return None;
    }
    let handle = clean(text(row, "handle")).unwrap_or_else(|| profile.to_owned());
    let name = clean(text(row, "display_name")).or(clean(profile)).unwrap_or(handle.clone());
    let target = &row["target"];
    let peer = (target["kind"] == "peer").then(|| Peer {
        installation: text(target, "installation_id").to_owned(),
        digest: text(target, "capability_digest").to_owned(),
    });
    Some(Member {
        id: id.to_owned(),
        profile: profile.to_owned().into(),
        handle: handle.into(),
        called: name.clone().into(),
        name: name.into(),
        peer,
        hue: 0.,
        initials: SharedString::default(),
    })
}

/// Moves hues apart that are too close. Each keeps its own if it can, so that an agent mostly has the same
/// color everywhere.
fn spread(hues: &[f32]) -> Vec<f32> {
    let least = match hues.len() {
        0..=3 => 0.25,
        // As far as the middle of the largest gap always is.
        count => 1. / (2. * (count - 1) as f32),
    };
    let distance = |one: f32, other: f32| {
        let distance = (one - other).abs();
        distance.min(1. - distance)
    };
    let mut taken: Vec<f32> = Vec::new();
    for hue in hues {
        let is_free = taken.iter().all(|it| distance(*it, *hue) >= least);
        taken.push(if is_free { *hue } else { middle_of_gap(&taken) });
    }
    taken
}

/// The hue that is as far as possible from all others.
fn middle_of_gap(taken: &[f32]) -> f32 {
    let mut sorted = taken.to_vec();
    sorted.sort_by(f32::total_cmp);
    let next = sorted.iter().skip(1).copied().chain(sorted.first().map(|first| first + 1.));
    let gaps = sorted.iter().copied().zip(next);
    let largest = gaps.max_by(|one, other| (one.1 - one.0).total_cmp(&(other.1 - other.0)));
    largest.map_or(0., |(start, end)| (start + end) / 2. % 1.)
}

/// One or two letters for each name, and numbers if that doesn't tell them apart.
fn initials(names: &[&str]) -> Vec<String> {
    let first = |name: &str| {
        let words = name.split(|it: char| !it.is_alphanumeric()).filter(|word| !word.is_empty());
        let letters: String = words.take(2).filter_map(|word| word.chars().next()).collect();
        letters.to_uppercase().chars().take(2).collect::<String>()
    };
    let start = |name: &str| {
        let mut letters = name.chars().filter(|it| it.is_alphanumeric());
        let first = letters.next().into_iter().flat_map(char::to_uppercase);
        first.chain(letters.next()).take(2).collect::<String>()
    };
    let is_right = |initials: &[String]| {
        let is_unique = |(index, it): (usize, &String)| !it.is_empty() && !initials[..index].contains(it);
        initials.iter().enumerate().all(is_unique)
    };
    let ways = [names.iter().map(|it| first(it)).collect(), names.iter().map(|it| start(it)).collect()];
    let found = ways.into_iter().find(|it: &Vec<String>| is_right(it));
    found.unwrap_or_else(|| (1..=names.len()).map(|number| number.to_string()).collect())
}

/// Puts the rooms of all machines into one list, the most recent first. Two connections can lead to the same
/// room: then the one counts that knows its latest owner, and among these a machine that `is_connected`.
pub fn merge<'a>(
    rooms: impl Iterator<Item = &'a Room>,
    is_connected: impl Fn(&SharedString) -> bool,
) -> Vec<Room> {
    let rank = |room: &Room| (room.epoch, is_connected(&room.key.machine));
    let mut merged: HashMap<SharedString, &Room> = HashMap::new();
    for room in rooms {
        merged
            .entry(room.key.id.clone())
            .and_modify(|known| {
                let is_newer = room.updated_at > known.updated_at;
                if rank(room) > rank(known) || rank(room) == rank(known) && is_newer {
                    *known = room;
                }
            })
            .or_insert(room);
    }
    let mut rooms: Vec<_> = merged.into_values().cloned().collect();
    sort(&mut rooms);
    rooms
}

/// The most recent first.
pub fn sort(rooms: &mut [Room]) {
    rooms.sort_by(|a, b| b.updated_at.total_cmp(&a.updated_at).then_with(|| a.key.id.cmp(&b.key.id)));
}

/// What goes on in a room, from the answer of `groups.state`.
pub fn status(state: &Value) -> Status {
    let driver = &state["driver_status"];
    let count = |name: &str| driver["counts"][name].as_u64().unwrap_or(0);
    let is_asking = driver["pending_actions"].as_array().is_some_and(|actions| !actions.is_empty());
    // It is blocked too while a task is being stopped, which ends on its own.
    let is_blocked = driver["blocked"] == true && (count("indeterminate") > 0 || count("stopping") == 0);
    let is_active = driver["member_activity"].as_array().is_some_and(|members| !members.is_empty());
    if is_asking || is_blocked {
        Status::Waiting
    } else if driver["working"] == true || is_active {
        Status::Working
    } else {
        Status::Idle
    }
}

#[cfg(test)]
pub mod tests {
    use super::*;
    use serde_json::json;

    /// Two agents with the same profile on two machines, in a room that a third profile has.
    pub fn two_machines() -> Value {
        json!({
            "room_id": "room-1", "name": "Home and server", "profile": "work",
            "authority_gateway_id": "install:home", "authority_epoch": 1, "revision": 1,
            "created_at": 100., "updated_at": 900., "latest_seq": 191,
            "members": [
                {"member_id": "default", "profile": "default", "handle": "hermes",
                    "display_name": "Hermes · Home", "target": {"kind": "local", "profile": "default"}},
                {"member_id": "hermes-server", "profile": "default", "handle": "hermes-server",
                    "display_name": "Hermes · Server", "target": {"kind": "peer", "peer_id": "install:server",
                    "installation_id": "install:server", "capability_digest": "d1", "profile": "default"}},
            ],
        })
    }

    pub fn room() -> Room {
        Room::parse(&"home".into(), "default", &two_machines()).unwrap()
    }

    fn distance(one: f32, other: f32) -> f32 {
        (one - other).abs().min(1. - (one - other).abs())
    }

    #[test]
    fn tells_two_agents_with_the_same_profile_apart() {
        let room = room();
        // Later calls have to name the profile that has the room, and not the one of the members.
        assert_eq!((&*room.key.profile, &*room.key.id), ("work", "room-1"));
        assert!(room.has_peers());
        let [home, server] = &room.members[..] else { panic!("{:?}", room.members) };
        assert_eq!((&*home.profile, &*server.profile), ("default", "default"));
        assert_eq!((&*home.name, &*server.name), ("Hermes · Home", "Hermes · Server"));
        assert_eq!((&*home.initials, &*server.initials), ("HH", "HS"));
        assert!(distance(home.hue, server.hue) >= 0.25);
        assert_eq!(server.peer.as_ref().unwrap().installation, "install:server");
        assert_eq!(room.member("hermes-server").unwrap().handle, "hermes-server");
        assert!(home.peer.is_none() && room.member("work").is_none());
    }

    #[test]
    fn tells_two_agents_with_the_same_name_apart() {
        let mut row = two_machines();
        for member in row["members"].as_array_mut().unwrap() {
            member.as_object_mut().unwrap().remove("display_name");
        }
        let room = Room::parse(&"home".into(), "work", &row).unwrap();
        let [home, server] = &room.members[..] else { panic!("{:?}", room.members) };
        assert_eq!((&*home.name, &*server.name), ("default", "default"));
        assert_eq!((&*home.called, &*server.called), ("@hermes", "@hermes-server"));
        assert_eq!((&*home.initials, &*server.initials), ("H", "HS"));
        assert_eq!(&*self::room().members[1].called, "Hermes · Server");
    }

    #[test]
    fn hues_are_far_apart() {
        for count in 2..=6_usize {
            let least = if count <= 3 { 0.25 } else { 0.5 / (count - 1) as f32 };
            for start in 0..40 {
                let close: Vec<_> = (0..count).map(|it| (start * 9 + it) as f32 / 360.).collect();
                let hues = spread(&close);
                assert_eq!(hues[0], close[0]);
                for (index, hue) in hues.iter().enumerate() {
                    let nearest = hues[..index].iter().map(|it| distance(*it, *hue)).fold(1., f32::min);
                    assert!(nearest >= least - 0.001, "{hues:?}");
                }
            }
        }
        assert_eq!(spread(&[0.1, 0.5]), [0.1, 0.5], "what is far apart stays");
    }

    #[test]
    fn pictures_differ() {
        let of = |names: &[&str]| initials(names).join(" ");
        assert_eq!(of(&["work", "research"]), "W R");
        assert_eq!(of(&["work", "writer"]), "Wo Wr");
        assert_eq!(of(&["Hermes · Home", "Hermes · Hut"]), "1 2");
        assert_eq!(of(&["same", "same", "…"]), "1 2 3");
        assert_eq!(of(&["ß", "été"]), "SS É");
    }

    #[test]
    fn names_hide_nothing() {
        assert_eq!(clean(" a\u{202e}b\n\u{200b} c ").unwrap(), "ab c");
        assert_eq!(clean("\u{200b}\n"), None);
        let long = clean(&"x".repeat(500)).unwrap();
        assert!(long.chars().count() == MAX_NAME && long.ends_with("x…"));
        let rows = json!([{"profile": "p", "display_name": "\u{200b}"}, {"handle": "nobody"}, 3]);
        let members = members(&rows);
        assert_eq!(members.len(), 1);
        assert_eq!((&*members[0].id, &*members[0].name, &*members[0].handle), ("p", "p", "p"));
    }

    #[test]
    fn shows_a_room_once() {
        let there = |machine: &'static str, epoch, updated_at| {
            let room = room();
            let key = ChatKey { machine: machine.into(), ..room.key };
            Room { key, epoch, updated_at, ..room }
        };
        let pick = |rooms: &[Room]| {
            let merged = merge(rooms.iter(), |machine| *machine != "off");
            assert_eq!(merged.len(), 1);
            merged[0].key.machine.to_string()
        };
        assert_eq!(pick(&[there("a", 1, 5.), there("b", 1, 9.)]), "b");
        assert_eq!(pick(&[there("a", 1, 5.), there("off", 1, 9.)]), "a");
        // Another machine took the room over, so the old one has an old copy.
        assert_eq!(pick(&[there("off", 2, 1.), there("a", 1, 9.)]), "off");

        let mut other = there("a", 1, 7.);
        other.key.id = "room-2".into();
        let merged = merge([there("a", 1, 5.), other].iter(), |_| true);
        assert_eq!(merged.iter().map(|room| &*room.key.id).collect::<Vec<_>>(), ["room-2", "room-1"]);
        assert_eq!(there("a", 1, 5.).seen_key(), there("b", 1, 9.).seen_key());
    }

    #[test]
    fn leaves_out_what_is_no_room() {
        let parse = |change: Value| {
            let mut row = two_machines();
            row.as_object_mut().unwrap().extend(change.as_object().unwrap().clone());
            Room::parse(&"m".into(), "default", &row)
        };
        assert!(parse(json!({"disbanded_at": 5.})).is_none() && parse(json!({"room_id": null})).is_none());
        // An older Hermes lists the rooms of one profile, and doesn't name it.
        assert_eq!(&*parse(json!({"profile": null})).unwrap().key.profile, "default");
        assert_eq!(&*parse(json!({"name": "\u{200b}"})).unwrap().name, "Group without a name");
    }

    #[test]
    fn knows_what_goes_on() {
        let status = |driver: Value| status(&json!({"driver_status": driver}));
        assert_eq!(status(Value::Null), Status::Idle);
        assert_eq!(status(json!({"working": true, "pending_actions": []})), Status::Working);
        assert_eq!(
            status(json!({"member_activity": [{"member_id": "a", "status": "queued"}]})),
            Status::Working
        );
        let asks = json!({"working": true, "pending_actions": [{"kind": "approval"}]});
        assert_eq!(status(asks), Status::Waiting);
        let stopping = json!({"working": true, "blocked": true, "counts": {"stopping": 1}});
        assert_eq!(status(stopping), Status::Working, "a stop that goes on needs nobody");
        let lost = json!({"blocked": true, "counts": {"stopping": 1, "indeterminate": 1}});
        assert_eq!(status(lost), Status::Waiting);
    }
}
