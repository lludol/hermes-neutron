//! Makes a group, also one with agents of several machines.
//!
//! The machine with the group has to be allowed to ask each agent that is on another one. That one gives a
//! grant for exactly this group and this agent, and the app carries it over. A grant is a secret: it is only
//! ever in the memory of the app, for as long as the two calls take. If the machine with the group has saved the other one,
//! it gets the grant there by itself, and the app never has it.
//!
//! Before anything is made, a plan of it is saved, without any grant. If that fails, nothing is made. Whatever ends the work in between, such
//! as a lost connection or the end of the app, the plan says what may be left, and `clean` removes it. To take
//! grants back, none of them has to be known: Hermes takes back all that it gave before for the same group and
//! agent, together with the one that it is shown.

use super::rooms::Room;
use crate::{
    api::Session,
    chat::Line,
    gateway::{Gateway, Refusal},
    ids::{ConnectionId, MemberId, ProfileId, RoomId},
};
use anyhow::{Error, Result, anyhow};
use gpui::{BackgroundExecutor, SharedString};
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use std::{collections::HashMap, sync::Arc};

/// For how long a grant lets the group ask its agent, and for how long the group can renew it on its own, in
/// seconds.
const GRANT_TIME: u64 = 24 * 60 * 60;
const RENEWAL_TIME: u64 = 30 * GRANT_TIME;

/// After this time, no grant works any more that the app carried over, and nothing is left to take back.
const MAX_AGE: f64 = RENEWAL_TIME as f64;

/// How many rooms are listed at once.
pub const LIST_LIMIT: usize = 500;

/// Something that answers calls: the connection to a machine.
pub trait Calls {
    fn call(&self, method: &str, params: Value) -> impl Future<Output = Result<Value>>;
}

impl Calls for Arc<Gateway> {
    async fn call(&self, method: &str, params: Value) -> Result<Value> {
        Gateway::call(self, method, params).await
    }
}

/// The connection to a machine, and what opens another one.
#[derive(Clone)]
pub struct Connection {
    pub gateway: Arc<Gateway>,
    pub session: Session,
    pub background: BackgroundExecutor,
}

impl Calls for Connection {
    async fn call(&self, method: &str, params: Value) -> Result<Value> {
        if !matches!(method, "groups.peer.reachable" | "groups.peer.seat") {
            return self.gateway.call(method, params).await;
        }
        // Hermes has to reach other machines for these, which takes minutes, and answers one after the other on each
        // connection. So each has one of its own, which ends with it, also if nobody waits for it any more.
        let (session, method) = (self.session.clone(), method.to_owned());
        let answer = self.background.spawn(async move {
            // Nothing was sent then. The reason stays out of it, since the address has a ticket in it.
            let line = Line::open(&session).await;
            let mut line = line.map_err(|_| anyhow!("The machine with the group can't be reached."))?;
            line.reach(&method, params).await
        });
        answer.await
    }
}

/// A profile of a machine.
#[derive(Clone, Debug, PartialEq, Eq, Hash, Serialize, Deserialize)]
pub struct Place {
    pub machine: SharedString,
    pub profile: ProfileId,
}

/// What a group is made of. It has no secret.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct Plan {
    /// It is made once, so that a second try can't make another group.
    pub room: RoomId,
    pub name: String,
    pub members: Vec<Value>,
    pub home: Place,
    /// The installation of Hermes at home.
    pub authority: String,
    pub guests: Vec<Guest>,
    /// In seconds since the Unix epoch.
    pub made_at: f64,
    /// The guests, by their member, whose machines may have given a grant. It is saved before they are asked.
    #[serde(default)]
    pub invited: Vec<MemberId>,
    /// The user was told that there is no group, so nothing of it may stay.
    #[serde(default)]
    pub is_given_up: bool,
}

/// An agent of another machine.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct Guest {
    pub place: Place,
    pub member: MemberId,
    pub installation: String,
    pub digest: String,
    /// The machine that is saved at home, if it joins over that. Otherwise it joins over its public address.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub saved: Option<ConnectionId>,
}

impl Plan {
    /// Whether nothing can be left of it. Over a machine that is saved at home, Hermes renews the grant by itself, so
    /// that one never ends with time.
    pub fn is_over(&self, now: f64) -> bool {
        self.guests.iter().all(|guest| guest.saved.is_none()) && now - self.made_at > MAX_AGE
    }

    pub fn machines(&self) -> impl Iterator<Item = &SharedString> {
        self.guests.iter().map(|guest| &guest.place.machine).chain([&self.home.machine])
    }
}

/// The connections to the machines of a plan.
pub type Machines<C> = HashMap<SharedString, C>;

#[derive(Debug)]
pub enum Failure {
    /// Hermes didn't answer, so the group may be there. The same plan can be tried again.
    Unknown(Error),
    /// There is no group.
    Refused(Error),
    /// The group couldn't be completed. It was taken back, unless that `is_left` to do. The plan on the disk says so only
    /// if it `is_noted`.
    Undone { error: Error, guest: Option<Place>, is_left: bool, is_noted: bool },
}

/// A plan isn't on the disk, for this reason.
#[derive(Debug)]
pub struct Unsaved(pub String);

impl std::fmt::Display for Unsaved {
    fn fmt(&self, output: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(output, "Can't save the group on this computer: {}.", self.0)
    }
}

impl std::error::Error for Unsaved {}

/// Makes the group, and lets it ask its agents on other machines. This starts no work and costs nothing.
/// `save` keeps the plan before each step that can leave something behind. Without it, the step isn't done.
pub async fn make<C: Calls>(
    plan: &mut Plan,
    machines: &Machines<C>,
    save: impl AsyncFn(&Plan) -> Result<(), Unsaved>,
) -> Result<Room, Failure> {
    let lost = || anyhow!("The connection to Hermes was lost.");
    let home = machines.get(&plan.home.machine).ok_or_else(|| Failure::Unknown(lost()))?;
    // A group without guests is whole at once, so nothing has to be cleaned up.
    if !plan.guests.is_empty() {
        save(plan).await.map_err(|error| Failure::Refused(error.into()))?;
    }
    let params = json!({
        "profile": plan.home.profile, "room_id": plan.room, "name": plan.name, "members": plan.members,
    });
    let answer = match home.call("groups.create", params).await {
        Ok(answer) => answer,
        Err(error) if error.is::<Refusal>() => return Err(Failure::Refused(error)),
        Err(error) if plan.guests.is_empty() => return Err(Failure::Unknown(error)),
        // It may be there without its guests, which nobody could use.
        Err(error) => return Err(undo(plan, machines, save, error, None).await),
    };
    let room = Room::parse(&plan.home.machine, &plan.home.profile, &answer["room"]);
    let Some(room) = room.filter(|room| room.key.id == plan.room) else {
        let error = anyhow!("Hermes gave an answer that makes no sense.");
        return Err(undo(plan, machines, save, error, None).await);
    };
    for guest in plan.guests.clone() {
        let result = match (&guest.saved, machines.get(&guest.place.machine)) {
            (Some(connection), _) => {
                plan.invited.push(guest.member.clone());
                match save(plan).await {
                    // Hermes can fail after it got a grant, so whatever it answers, there may be one.
                    Ok(()) => seat_saved(home, &room, &guest.member, connection, true).await,
                    Err(error) => {
                        plan.invited.retain(|member| *member != guest.member);
                        Err(error.into())
                    }
                }
            }
            (None, Some(lender)) => {
                plan.invited.push(guest.member.clone());
                let invitation = match save(plan).await {
                    Ok(()) => invite(lender, &guest, &room.key.id, &room.authority, room.epoch).await,
                    Err(error) => Err(error.into()),
                };
                match invitation {
                    Ok(invitation) => register(home, &room, &guest, &invitation, true).await,
                    Err(error) => {
                        // Who refuses or wasn't asked gives nothing, so there is nothing to take back.
                        if error.is::<Refusal>() || error.is::<Unsaved>() {
                            plan.invited.retain(|member| *member != guest.member);
                        }
                        Err(error)
                    }
                }
            }
            (None, None) => Err(lost()),
        };
        if let Err(error) = result {
            return Err(undo(plan, machines, save, error, Some(guest.place)).await);
        }
    }
    Ok(room)
}

async fn undo<C: Calls>(
    plan: &mut Plan,
    machines: &Machines<C>,
    save: impl AsyncFn(&Plan) -> Result<(), Unsaved>,
    error: Error,
    guest: Option<Place>,
) -> Failure {
    plan.is_given_up = true;
    // It is taken back in any case. That is what the user was told, and an older plan is on the disk.
    let is_noted = save(plan).await.is_ok();
    let is_left = !remove(plan, machines).await;
    Failure::Undone { error, guest, is_left, is_noted }
}

/// Lets a room ask an agent on another machine. If it `is_first`, the room couldn't ask it before. Otherwise
/// it gets a fresh grant, and the old one stays until then.
pub async fn seat<C: Calls>(home: &C, lender: &C, room: &Room, guest: &Guest, is_first: bool) -> Result<()> {
    let invitation = invite(lender, guest, &room.key.id, &room.authority, room.epoch).await?;
    register(home, room, guest, &invitation, is_first).await
}

/// The same over a machine that is saved at home. Hermes does all of it, and renews the grant by itself later.
pub async fn seat_saved<C: Calls>(
    home: &C,
    room: &Room,
    member: &MemberId,
    connection: &ConnectionId,
    is_first: bool,
) -> Result<()> {
    let params = json!({
        "profile": room.key.profile, "room_id": room.key.id, "member_id": member, "connection_id": connection,
    });
    match home.call("groups.peer.seat", params).await {
        Ok(answer) if answer["registered"] == true => Ok(()),
        Ok(_) => Err(anyhow!("Hermes didn't add the agent.")),
        Err(error) if !error.is::<Refusal>() && is_first => {
            // The machine may have gone away since, but only an agent that was added has a route over it.
            let is_it = |route: &Value| route["connection_id"] == **connection;
            if has_route(home, room, member, is_it).await { Ok(()) } else { Err(error) }
        }
        Err(error) => Err(error),
    }
}

/// Carries a grant to the machine with the room.
async fn register<C: Calls>(
    home: &C,
    room: &Room,
    guest: &Guest,
    invitation: &Value,
    is_first: bool,
) -> Result<()> {
    let (catalog, endpoint) = (&invitation["catalog"], &invitation["endpoint"]);
    let is_right = catalog["installation_id"] == guest.installation.as_str()
        && catalog["catalog_digest"] == guest.digest.as_str()
        && invitation["target_profile"] == *guest.place.profile
        && endpoint["url"].as_str().is_some_and(|url| !url.is_empty());
    if !is_right {
        return Err(Changed.into());
    }
    let params = json!({
        "profile": room.key.profile, "room_id": room.key.id, "member_id": guest.member,
        "target_url": endpoint["url"], "target_profile": invitation["target_profile"],
        "grant": invitation["grant"], "catalog": catalog,
    });
    let answer = home.call("groups.peer.register", params).await;
    match answer {
        Ok(answer) if answer["registered"] == true => Ok(()),
        Ok(_) => Err(anyhow!("Hermes didn't add the agent.")),
        // Only the answer may be lost. An agent that was there before proves nothing about the new grant.
        Err(error) if !error.is::<Refusal>() && is_first && is_seated(home, room, &guest.member).await => {
            Ok(())
        }
        Err(error) => Err(error),
    }
}

/// The agent isn't what it was when the group was planned.
#[derive(Debug)]
pub struct Changed;

impl std::fmt::Display for Changed {
    fn fmt(&self, output: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        output.write_str("The agent has other abilities now. Choose it again.")
    }
}

impl std::error::Error for Changed {}

async fn invite<C: Calls>(
    lender: &C,
    guest: &Guest,
    room: &RoomId,
    authority: &str,
    epoch: u64,
) -> Result<Value> {
    let mut params = json!({
        "profile": guest.place.profile, "room_id": room, "member_id": guest.member,
        "home_install_id": authority, "authority_gateway_id": authority, "authority_epoch": epoch.max(1),
        "ttl_seconds": GRANT_TIME, "status_ttl_seconds": RENEWAL_TIME,
    });
    let mut answer = lender.call("groups.peer.invite", params.clone()).await;
    // An older Hermes doesn't renew grants.
    if let Err(error) = &answer
        && error.downcast_ref::<Refusal>().is_some_and(|refusal| refusal.message == "invalid_params")
    {
        params.as_object_mut().map(|params| params.remove("status_ttl_seconds"));
        answer = lender.call("groups.peer.invite", params).await;
    }
    let answer = answer?;
    match answer["grant"].as_str() {
        Some(grant) if !grant.is_empty() => Ok(answer),
        _ => Err(anyhow!("Hermes gave no permission for the agent.")),
    }
}

async fn is_seated<C: Calls>(home: &C, room: &Room, member: &MemberId) -> bool {
    has_route(home, room, member, |route| route["status"] == "ready").await
}

/// Whether the room can ask an agent in a way that `is_it`.
async fn has_route<C: Calls>(
    home: &C,
    room: &Room,
    member: &MemberId,
    is_it: impl Fn(&Value) -> bool,
) -> bool {
    let params = json!({"profile": room.key.profile, "room_id": room.key.id});
    let Ok(state) = home.call("groups.state", params).await else { return false };
    let mut routes = state["driver_status"]["peer_routes"].as_array().into_iter().flatten();
    routes.any(|route| route["member_id"] == **member && is_it(route))
}

/// Takes everything back that there may be of a group. Returns whether nothing is left.
pub async fn remove<C: Calls>(plan: &Plan, machines: &Machines<C>) -> bool {
    let mut is_clean = true;
    // The grants come first: without them, the group can't ask anybody any more, whatever else fails.
    for guest in plan.guests.iter().filter(|guest| plan.invited.contains(&guest.member)) {
        is_clean &= match machines.get(&guest.place.machine) {
            Some(lender) => revoke(lender, plan, guest).await.is_ok(),
            None => false,
        };
    }
    let Some(home) = machines.get(&plan.home.machine) else { return false };
    match find(home, plan).await {
        Ok(None) => is_clean,
        Ok(Some(_)) => {
            let params = json!({
                "profile": plan.home.profile, "room_id": plan.room, "cancel_id": format!("undo-{}", plan.room),
            });
            is_clean & home.call("groups.disband", params).await.is_ok()
        }
        Err(_) => false,
    }
}

/// Takes all grants back that a machine gave for an agent of the group. A new one is needed to name them.
async fn revoke<C: Calls>(lender: &C, plan: &Plan, guest: &Guest) -> Result<()> {
    // The first owner of a room has it for the first time.
    let invitation = invite(lender, guest, &plan.room, &plan.authority, 1).await?;
    let params = json!({"profile": guest.place.profile, "grant": invitation["grant"]});
    lender.call("groups.peer.revoke", params).await.map(drop)
}

/// Looks for the group. Hermes doesn't say in a clear way that a single one isn't there.
async fn find<C: Calls>(home: &C, plan: &Plan) -> Result<Option<Value>> {
    let rooms = list(home, "groups.list", json!({"profile": plan.home.profile})).await?;
    Ok(rooms.0.into_iter().find(|room| room["room_id"] == *plan.room))
}

/// Reads all pages of a list of rooms, and the profiles whose rooms couldn't be read.
pub async fn list<C: Calls>(
    gateway: &C,
    method: &str,
    mut params: Value,
) -> Result<(Vec<Value>, Vec<ProfileId>)> {
    let (mut rooms, mut unread) = (Vec::new(), Vec::new());
    params["limit"] = LIST_LIMIT.into();
    let mut offset = 0;
    loop {
        params["offset"] = offset.into();
        let answer = gateway.call(method, params.clone()).await?;
        rooms.extend(answer["rooms"].as_array().cloned().unwrap_or_default());
        let names = answer["unread_profiles"].as_array().into_iter().flatten().filter_map(Value::as_str);
        unread.extend(names.map(ProfileId::new));
        match answer["next_offset"].as_u64() {
            Some(next) if next > offset => offset = next,
            _ => return Ok((rooms, unread)),
        }
    }
}

/// Deals with a plan that the app didn't get to the end of. Returns whether it is done, and there is no more
/// need for the plan. A complete group stays, unless the user was told that there is none, and so does one that
/// somebody uses.
pub async fn clean<C: Calls>(plan: &Plan, machines: &Machines<C>) -> bool {
    let Some(home) = machines.get(&plan.home.machine) else { return false };
    match find(home, plan).await {
        Ok(None) => return remove(plan, machines).await,
        Ok(Some(_)) => {}
        Err(_) => return false,
    }
    if !plan.is_given_up {
        let params = json!({"profile": plan.home.profile, "room_id": plan.room});
        let Ok(state) = home.call("groups.state", params).await else { return false };
        let routes = state["driver_status"]["peer_routes"].as_array().cloned().unwrap_or_default();
        // Whether it can be reached just now says nothing about that.
        let is_seated = |guest: &Guest| routes.iter().any(|route| route["member_id"] == *guest.member);
        if plan.guests.iter().all(is_seated) {
            return true;
        }
    }
    let params = json!({"profile": plan.home.profile, "room_id": plan.room, "since_seq": 0, "limit": 100});
    let Ok(log) = home.call("groups.log", params).await else { return false };
    let mut events = log["events"].as_array().into_iter().flatten();
    if events.any(|event| event["kind"] == "message.user") {
        return true;
    }
    remove(plan, machines).await
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{config::Config, gateway};
    use async_io::Timer;
    use async_tungstenite::tungstenite::{Message, accept};
    use futures::{FutureExt, executor::block_on, select_biased};
    use std::{
        cell::RefCell,
        io::{BufRead, BufReader, Read, Write},
        net::TcpListener,
        rc::Rc,
        sync::{Mutex, mpsc},
        thread,
        time::Duration,
    };

    /// Two machines that remember what is there, in the way that Hermes does.
    #[derive(Default)]
    struct World {
        rooms: Vec<String>,
        registered: bool,
        messages: bool,
        /// Grants that work, by their number.
        grants: Vec<u64>,
        count: u64,
        calls: Vec<String>,
        /// Calls that fail: their name, and whether the machine did them and only the answer is lost.
        failing: Vec<(&'static str, Fail)>,
        /// The saved machine over which the agent joined.
        link: Option<Value>,
        /// The login on the server may never lend its agents.
        refuses_all: bool,
        digest: &'static str,
    }

    #[derive(Clone, Copy, Debug, PartialEq)]
    enum Fail {
        Refuse(&'static str),
        /// Hermes has got a grant by then.
        RefuseLate(&'static str),
        /// The call doesn't arrive, or its answer doesn't.
        Lose {
            is_done: bool,
        },
    }

    #[derive(Clone)]
    struct Fake(Rc<RefCell<World>>);

    impl Calls for Fake {
        async fn call(&self, method: &str, params: Value) -> Result<Value> {
            let mut world = self.0.borrow_mut();
            world.calls.push(method.to_owned());
            let fail = world.failing.iter().position(|(name, _)| *name == method);
            let fail = fail.map(|index| world.failing.remove(index).1);
            if let Some(Fail::Refuse(message)) = fail {
                return Err(Refusal { code: 4001, message: message.into(), data: Value::Null }.into());
            }
            if world.refuses_all && method.starts_with("groups.peer.") {
                return Err(
                    Refusal { code: 4001, message: "permission_denied".into(), data: Value::Null }.into()
                );
            }
            let lost = || Err(anyhow!("The connection to Hermes was lost."));
            if let Some(Fail::RefuseLate(message)) = fail {
                world.count += 1;
                let count = world.count;
                world.grants.push(count);
                return Err(Refusal { code: 4001, message: message.into(), data: Value::Null }.into());
            }
            if fail == Some(Fail::Lose { is_done: false }) {
                return lost();
            }
            let room = params["room_id"].as_str().unwrap_or_default().to_owned();
            let answer = match method {
                "groups.create" => {
                    if !world.rooms.contains(&room) {
                        world.rooms.push(room.clone());
                    }
                    json!({"room": {"room_id": room, "name": params["name"], "members": params["members"],
                        "authority_gateway_id": "install:home", "authority_epoch": 1, "updated_at": 1.}})
                }
                "groups.list" => {
                    json!({"rooms": world.rooms.iter().map(|id| json!({"room_id": id})).collect::<Vec<_>>()})
                }
                "groups.disband" => {
                    world.rooms.retain(|it| *it != room);
                    json!({"tombstone": {}})
                }
                "groups.peer.invite" => {
                    assert!(params["authority_epoch"] == 1 && params["member_id"] == "hermes-server");
                    world.count += 1;
                    let count = world.count;
                    world.grants.push(count);
                    json!({"grant": format!("secret-{count}"), "target_profile": "default",
                        "catalog": {"installation_id": "install:server", "catalog_digest": world.digest},
                        "endpoint": {"url": "https://server.example"}})
                }
                "groups.peer.revoke" => {
                    let grant = params["grant"].as_str().unwrap().strip_prefix("secret-").unwrap();
                    let last: u64 = grant.parse().unwrap();
                    world.grants.retain(|it| *it > last);
                    world.registered = false;
                    json!({"revoked": true})
                }
                "groups.peer.seat" => {
                    let names: Vec<_> = params.as_object().unwrap().keys().map(String::as_str).collect();
                    assert_eq!(names, ["profile", "room_id", "member_id", "connection_id"]);
                    world.count += 1;
                    let count = world.count;
                    world.grants.push(count);
                    (world.registered, world.link) = (true, Some(params["connection_id"].clone()));
                    json!({"registered": true, "mode": "relay"})
                }
                "groups.peer.register" => {
                    world.registered = true;
                    json!({"registered": true})
                }
                "groups.state" => {
                    let mut routes = [json!({"member_id": "hermes-server", "status": "ready"})];
                    if let Some(link) = &world.link {
                        // Its machine went away right after it joined.
                        routes[0]["status"] = "offline".into();
                        routes[0]["connection_id"] = link.clone();
                    }
                    let routes = if world.registered { &routes[..] } else { &[] };
                    json!({"driver_status": {"peer_routes": routes}})
                }
                "groups.log" => {
                    let kind = if world.messages { "message.user" } else { "room.created" };
                    json!({"events": [{"kind": kind}]})
                }
                other => panic!("{other}"),
            };
            if fail.is_some() { lost() } else { Ok(answer) }
        }
    }

    fn plan(has_guest: bool) -> Plan {
        let place = |machine: &'static str| Place { machine: machine.into(), profile: "default".into() };
        let guest = Guest {
            place: place("server"),
            member: "hermes-server".into(),
            installation: "install:server".into(),
            digest: "d1".into(),
            saved: None,
        };
        Plan {
            room: "room-1".into(),
            name: "Both".into(),
            members: vec![json!({"member_id": "default", "profile": "default"})],
            home: place("home"),
            authority: "install:home".into(),
            guests: if has_guest { vec![guest] } else { vec![] },
            made_at: 0.,
            invited: vec![],
            is_given_up: false,
        }
    }

    /// The same if the agent joins over a machine that is saved at home.
    fn saved_plan() -> Plan {
        let mut plan = plan(true);
        plan.guests[0].saved = Some("nas".into());
        plan
    }

    /// Makes the group, and returns the plan as it is on the disk then.
    fn try_to_make(plan: &Plan, machines: &Machines<Fake>) -> (Result<Room, Failure>, Plan) {
        let saved = RefCell::new(plan.clone());
        let save = async |plan: &Plan| {
            *saved.borrow_mut() = plan.clone();
            Ok(())
        };
        let result = block_on(make(&mut plan.clone(), machines, save));
        (result, saved.into_inner())
    }

    fn world(failing: &[(&'static str, Fail)]) -> (Rc<RefCell<World>>, Machines<Fake>) {
        let world = World { failing: failing.to_vec(), digest: "d1", ..World::default() };
        let world = Rc::new(RefCell::new(world));
        let machines = ["home", "server"].map(|name| (name.into(), Fake(world.clone())));
        (world, machines.into_iter().collect())
    }

    const LOST: Fail = Fail::Lose { is_done: false };
    const UNHEARD: Fail = Fail::Lose { is_done: true };

    #[test]
    fn makes_a_group_of_two_machines() {
        let (world, machines) = world(&[]);
        let room = try_to_make(&plan(true), &machines).0.unwrap();
        assert_eq!((&*room.key.machine, &*room.key.profile, &*room.key.id), ("home", "default", "room-1"));
        let world = world.borrow();
        assert_eq!(world.calls, ["groups.create", "groups.peer.invite", "groups.peer.register"]);
        assert!(world.registered && world.grants == [1]);
    }

    #[test]
    fn makes_a_group_over_a_saved_machine() {
        let (world, machines) = world(&[]);
        let (room, saved) = try_to_make(&saved_plan(), &machines);
        assert_eq!(&*room.unwrap().key.id, "room-1");
        assert_eq!(
            world.borrow().calls,
            ["groups.create", "groups.peer.seat"],
            "no grant passes through the app"
        );
        assert!(world.borrow().registered && saved.invited == ["hermes-server".into()]);
    }

    #[test]
    fn a_failed_seat_over_a_saved_machine_leaves_nothing() {
        let ways = [
            vec![("groups.peer.seat", Fail::Refuse("sign_in_required"))],
            vec![("groups.peer.seat", Fail::RefuseLate("peer_unreachable"))],
            vec![("groups.peer.seat", LOST)],
            // It worked, but nobody can say so.
            vec![("groups.peer.seat", UNHEARD), ("groups.state", LOST)],
        ];
        for failing in ways {
            let (world, machines) = world(&failing);
            let (result, saved) = try_to_make(&saved_plan(), &machines);
            assert!(matches!(result, Err(Failure::Undone { is_left: false, .. })), "{failing:?}: {result:?}");
            assert!(!format!("{result:?}").contains("secret-"));
            assert!(saved.is_given_up && saved.invited == ["hermes-server".into()], "{failing:?}");
            let world = world.borrow();
            assert!(world.rooms.is_empty() && world.grants.is_empty(), "{failing:?}");
        }

        // What can't be taken back now is on the disk for later.
        let failing = [("groups.peer.seat", Fail::RefuseLate("unreachable")), ("groups.peer.revoke", LOST)];
        let (world, machines) = world(&failing);
        let (result, saved) = try_to_make(&saved_plan(), &machines);
        assert!(matches!(result, Err(Failure::Undone { is_left: true, .. })), "{result:?}");
        assert!(!world.borrow().grants.is_empty());
        assert!(block_on(clean(&saved, &machines)) && world.borrow().grants.is_empty());
    }

    #[test]
    fn only_the_answer_of_a_seat_was_lost() {
        let (fake, machines) = world(&[("groups.peer.seat", UNHEARD)]);
        assert!(try_to_make(&saved_plan(), &machines).0.is_ok());
        assert_eq!(fake.borrow().rooms, ["room-1"]);

        // That proves nothing if the agent was there before, or joined in another way.
        let room = Room { authority: "install:home".into(), epoch: 1, ..crate::groups::rooms::tests::room() };
        for (link, is_first) in [(json!("nas"), false), (json!("other"), true), (Value::Null, true)] {
            let (fake, machines) = world(&[("groups.peer.seat", LOST)]);
            (fake.borrow_mut().registered, fake.borrow_mut().link) = (true, Some(link.clone()));
            let (member, connection) = ("hermes-server".into(), "nas".into());
            let seat = seat_saved(&machines["home"], &room, &member, &connection, is_first);
            assert!(block_on(seat).is_err(), "{link} {is_first}");
        }
    }

    #[test]
    fn asks_for_no_seat_that_it_could_not_save() {
        let (world, machines) = world(&[]);
        let count = RefCell::new(0);
        let save = async |_: &Plan| match count.replace_with(|it| *it + 1) {
            1 => Err(Unsaved("the disk is full".into())),
            _ => Ok(()),
        };
        let mut plan = saved_plan();
        let result = block_on(make(&mut plan, &machines, save));
        assert!(matches!(result, Err(Failure::Undone { is_left: false, .. })), "{result:?}");
        assert!(plan.invited.is_empty() && world.borrow().rooms.is_empty() && world.borrow().count == 0);
    }

    #[test]
    fn an_older_plan_can_still_be_read() {
        let mut old = serde_json::to_value(saved_plan()).unwrap();
        old["guests"][0].as_object_mut().unwrap().remove("saved");
        assert_eq!(serde_json::from_value::<Plan>(old.clone()).unwrap(), plan(true));
        // An older version of the app reads a plan without saved machines too.
        assert_eq!(serde_json::to_value(plan(true)).unwrap(), old);
        let new = saved_plan();
        assert_eq!(serde_json::from_value::<Plan>(serde_json::to_value(&new).unwrap()).unwrap(), new);
    }

    #[test]
    fn a_second_try_makes_no_second_group() {
        let (world, machines) = world(&[("groups.create", UNHEARD)]);
        let plan = plan(false);
        assert!(matches!(try_to_make(&plan, &machines).0, Err(Failure::Unknown(_))));
        assert!(try_to_make(&plan, &machines).0.is_ok());
        assert_eq!(world.borrow().rooms, ["room-1"]);
        let (_, machines) = super::tests::world(&[("groups.create", Fail::Refuse("invalid_params"))]);
        assert!(matches!(try_to_make(&plan, &machines).0, Err(Failure::Refused(_))));
    }

    #[test]
    fn a_failure_half_way_leaves_nothing() {
        let ways = [
            vec![("groups.create", LOST)],
            vec![("groups.create", UNHEARD)],
            vec![("groups.peer.invite", Fail::Refuse("room_link_unavailable"))],
            vec![("groups.peer.invite", UNHEARD)],
            vec![("groups.peer.register", Fail::Refuse("peer_unreachable"))],
            vec![("groups.peer.register", LOST)],
        ];
        for failing in ways {
            let (world, machines) = world(&failing);
            let result = try_to_make(&plan(true), &machines).0;
            let name = failing[0].0;
            assert!(matches!(result, Err(Failure::Undone { is_left: false, .. })), "{name}: {result:?}");
            let world = world.borrow();
            assert!(world.rooms.is_empty() && world.grants.is_empty() && !world.registered, "{name}");
            let said = format!("{result:?}");
            assert!(!said.contains("secret-"), "{said}");
        }
        // The server has another version since the plan was made.
        let (world, machines) = world(&[]);
        world.borrow_mut().digest = "d2";
        let result = try_to_make(&plan(true), &machines).0;
        assert!(matches!(result, Err(Failure::Undone { error, .. }) if error.is::<Changed>()));
        assert!(world.borrow().rooms.is_empty() && world.borrow().grants.is_empty());
    }

    #[test]
    fn only_the_answer_was_lost() {
        let (world, machines) = world(&[("groups.peer.register", UNHEARD)]);
        assert!(try_to_make(&plan(true), &machines).0.is_ok());
        assert_eq!(world.borrow().rooms, ["room-1"]);
    }

    #[test]
    fn finishes_the_cleaning_later() {
        // The connection is lost right after the failure, so that nothing can be taken back.
        let failing = [
            ("groups.peer.register", LOST),
            ("groups.state", LOST),
            ("groups.peer.revoke", LOST),
            ("groups.disband", LOST),
        ];
        let (world, machines) = world(&failing);
        let (result, plan) = try_to_make(&plan(true), &machines);
        assert!(matches!(result, Err(Failure::Undone { is_left: true, .. })));
        assert!(!world.borrow().rooms.is_empty() && !world.borrow().grants.is_empty());

        let only_home = machines.iter().filter(|(name, _)| **name == "home");
        let only_home = only_home.map(|(name, fake)| (name.clone(), fake.clone())).collect();
        assert!(!block_on(clean(&plan, &only_home)), "the server has to be there too");
        assert!(world.borrow().rooms.is_empty() && !world.borrow().grants.is_empty());
        assert!(block_on(clean(&plan, &machines)));
        assert!(world.borrow().rooms.is_empty() && world.borrow().grants.is_empty());
        // It is right too if there is nothing.
        assert!(block_on(clean(&plan, &machines)));
    }

    /// All arrived but the last answer, and then nothing could be taken back.
    fn given_up() -> (Rc<RefCell<World>>, Machines<Fake>, Plan) {
        let failing = [
            ("groups.peer.register", UNHEARD),
            ("groups.state", LOST),
            ("groups.peer.revoke", LOST),
            ("groups.list", LOST),
        ];
        let (world, machines) = world(&failing);
        let (result, plan) = try_to_make(&plan(true), &machines);
        assert!(matches!(result, Err(Failure::Undone { is_left: true, .. })));
        assert!(world.borrow().registered && world.borrow().rooms == ["room-1"]);
        (world, machines, plan)
    }

    #[test]
    fn removes_a_complete_group_that_was_given_up() {
        let (world, machines, plan) = given_up();
        assert!(block_on(clean(&plan, &machines)));
        assert!(world.borrow().rooms.is_empty() && world.borrow().grants.is_empty());

        // Somebody found it in another app meanwhile, and uses it.
        let (world, machines, plan) = given_up();
        world.borrow_mut().messages = true;
        assert!(block_on(clean(&plan, &machines)));
        assert_eq!(world.borrow().rooms, ["room-1"]);
    }

    #[test]
    fn nothing_is_left_if_no_grant_was_given() {
        let (world, machines) = world(&[]);
        world.borrow_mut().refuses_all = true;
        let (result, saved) = try_to_make(&plan(true), &machines);
        assert!(matches!(result, Err(Failure::Undone { is_left: false, .. })), "{result:?}");
        assert!(world.borrow().rooms.is_empty() && saved.invited.is_empty());

        // The app ended before it asked for a grant, so only the home machine is needed.
        world.borrow_mut().rooms.push("room-1".into());
        assert!(block_on(clean(&plan(true), &machines)));
        assert!(world.borrow().rooms.is_empty());
    }

    #[test]
    fn a_grant_is_on_the_disk_before_it_is_asked_for() {
        let (world, machines) = world(&[]);
        let calls = RefCell::new(Vec::new());
        let save = async |plan: &Plan| {
            calls.borrow_mut().push((plan.invited.len(), world.borrow().calls.len(), world.borrow().count));
            Ok(())
        };
        block_on(make(&mut plan(true), &machines, save)).unwrap();
        assert_eq!(calls.into_inner(), [(0, 0, 0), (1, 1, 0)], "the plan comes before the group too");
    }

    /// Makes the group while the disk takes the plan only `good` times: then a file is in the place of the folder.
    fn make_with_a_bad_disk(
        good: usize,
        machines: &Machines<Fake>,
    ) -> (Result<Room, Failure>, Option<Value>) {
        let root = std::env::temp_dir().join(format!("hermes-neutron-test-{}", uuid::Uuid::new_v4()));
        let (state, aside) = (root.join("state"), root.join("aside"));
        std::fs::create_dir_all(&state).unwrap();
        let count = RefCell::new(0);
        let save = async |plan: &Plan| {
            let index = count.replace_with(|it| *it + 1);
            if index == good {
                std::fs::rename(&state, &aside).unwrap();
                std::fs::write(&state, "").unwrap();
            }
            let text = json!({"plans": [plan]}).to_string();
            let unfinished = crate::groups::Unfinished::read(text.as_bytes()).0;
            let file = Some(state.join("groups.json"));
            crate::store::save_unfinished_groups(file, unfinished).await.map_err(Unsaved)
        };
        let result = block_on(make(&mut plan(true), machines, save));
        let text = std::fs::read(aside.join("groups.json")).ok();
        std::fs::remove_dir_all(root).unwrap();
        (result, text.map(|text| serde_json::from_slice::<Value>(&text).unwrap()["plans"][0].clone()))
    }

    #[test]
    fn makes_nothing_that_it_could_not_save() {
        let (world, machines) = world(&[]);
        let (result, saved) = make_with_a_bad_disk(0, &machines);
        let Err(Failure::Refused(error)) = result else { panic!("{result:?}") };
        assert!(error.to_string().starts_with("Can't save the group on this computer: "), "{error}");
        assert!(world.borrow().calls.is_empty() && saved.is_none());

        // The group is there by then, so it is taken back, and nobody was asked for a grant.
        let (result, saved) = make_with_a_bad_disk(1, &machines);
        let Err(Failure::Undone { error, is_left: false, is_noted: false, .. }) = result else {
            panic!("{result:?}")
        };
        assert!(error.is::<Unsaved>());
        assert!(world.borrow().rooms.is_empty() && world.borrow().count == 0);
        assert_eq!(saved.unwrap()["invited"], json!([]));
    }

    #[test]
    fn says_what_is_left_and_not_saved() {
        // Hermes gives the grant, and then nothing can be taken back or saved.
        let failing = [("groups.peer.register", LOST), ("groups.state", LOST), ("groups.peer.revoke", LOST)];
        let (world, machines) = world(&failing);
        let (result, saved) = make_with_a_bad_disk(2, &machines);
        assert!(matches!(result, Err(Failure::Undone { is_left: true, is_noted: false, .. })), "{result:?}");
        // What is on the disk is enough to do it after a restart.
        let saved = serde_json::from_value::<Plan>(saved.unwrap()).unwrap();
        assert!(!world.borrow().grants.is_empty() && saved.invited == ["hermes-server".into()]);
        assert!(block_on(clean(&saved, &machines)) && world.borrow().grants.is_empty());
    }

    #[test]
    fn an_old_seat_does_not_prove_a_new_grant() {
        for is_first in [true, false] {
            let (world, machines) = world(&[("groups.peer.register", UNHEARD)]);
            let guest = &plan(true).guests[0];
            let room =
                Room { authority: "install:home".into(), epoch: 1, ..crate::groups::rooms::tests::room() };
            let result = block_on(seat(&machines["home"], &machines["server"], &room, guest, is_first));
            assert_eq!(result.is_ok(), is_first);
            assert!(world.borrow().registered);
        }
    }

    #[test]
    fn keeps_what_is_complete_or_used() {
        for (registered, messages) in [(true, false), (false, true)] {
            let (world, machines) = world(&[]);
            world.borrow_mut().rooms.push("room-1".into());
            (world.borrow_mut().registered, world.borrow_mut().messages) = (registered, messages);
            assert!(block_on(clean(&plan(true), &machines)));
            assert_eq!(world.borrow().rooms, ["room-1"]);
        }
    }

    #[test]
    fn a_plan_has_no_secret_and_ends() {
        let plan = plan(true);
        let saved = serde_json::to_string(&plan).unwrap();
        assert_eq!(serde_json::from_str::<Plan>(&saved).unwrap(), plan);
        assert!(!saved.contains("grant"));
        assert!(!plan.is_over(20. * 86400.) && plan.is_over(31. * 86400.));
        assert_eq!(plan.machines().collect::<Vec<_>>(), ["server", "home"]);
    }

    /// A Hermes that answers one after the other on each connection. It says what comes, and which connection ends,
    /// with its number. Methods for groups wait until `may_answer`.
    fn hermes() -> (String, mpsc::Receiver<(usize, String)>, mpsc::Sender<()>) {
        let listener = TcpListener::bind("127.0.0.1:0").unwrap();
        let url = format!("http://{}", listener.local_addr().unwrap());
        let (told, heard) = mpsc::channel();
        let (may_answer, waits) = mpsc::channel();
        let waits = Arc::new(Mutex::new(waits));
        thread::spawn(move || {
            let mut count = 0;
            for stream in listener.incoming() {
                let mut stream = stream.unwrap();
                let mut start = [0; 8];
                while stream.peek(&mut start).unwrap() < start.len() {}
                if start.starts_with(b"POST") {
                    let mut request = BufReader::new(&stream);
                    let (mut line, mut length) = (String::new(), 0);
                    while line != "\r\n" {
                        line.clear();
                        request.read_line(&mut line).unwrap();
                        if let Some(value) = line.to_lowercase().strip_prefix("content-length:") {
                            length = value.trim().parse().unwrap();
                        }
                    }
                    request.read_exact(&mut vec![0; length]).unwrap();
                    let body = r#"{"ticket": "secret-ticket"}"#;
                    let length = body.len();
                    let head = "HTTP/1.1 200 OK\r\nConnection: close\r\nContent-Type: application/json";
                    write!(stream, "{head}\r\nContent-Length: {length}\r\n\r\n{body}").unwrap();
                    continue;
                }
                count += 1;
                let (number, told, waits) = (count, told.clone(), waits.clone());
                // The third one is refused.
                if number == 3 {
                    continue;
                }
                thread::spawn(move || {
                    let mut socket = accept(stream).unwrap();
                    while let Ok(message) = socket.read() {
                        let Ok(request) = serde_json::from_str::<Value>(message.to_text().unwrap()) else {
                            break;
                        };
                        let method = request["method"].as_str().unwrap();
                        told.send((number, method.to_owned())).unwrap();
                        if method.starts_with("groups.peer.") {
                            waits.lock().unwrap().recv().unwrap();
                        }
                        let answer = json!({"id": request["id"], "result": {"registered": true}});
                        if socket.send(Message::text(answer.to_string())).is_err() {
                            break;
                        }
                    }
                    told.send((number, "end".into())).ok();
                });
            }
        });
        (url, heard, may_answer)
    }

    #[test]
    fn a_slow_machine_holds_up_no_chat() {
        let (url, heard, may_answer) = hermes();
        let next = || heard.recv_timeout(Duration::from_secs(5)).unwrap();
        let config = Config { url: url.clone(), username: "demo".into(), password: "demo".into() };
        let background = gpui_platform::background_executor();
        let socket = format!("{}/api/ws", url.replacen("http", "ws", 1));
        let (gateway, _events, driver) = block_on(gateway::connect(&socket)).unwrap();
        background.spawn(driver).detach();
        let home =
            Connection { gateway, session: Session::new(config, None), background: background.clone() };
        let start = |method: &'static str| {
            let home = home.clone();
            background.spawn(async move { home.call(method, json!({})).await })
        };
        let chat = || {
            let answer = home.gateway.call("prompt.submit", json!({})).fuse();
            let timeout = FutureExt::fuse(Timer::after(Duration::from_secs(5)));
            futures::pin_mut!(answer, timeout);
            block_on(async {
                select_biased! { answer = answer => answer.is_ok(), _ = timeout => false }
            })
        };

        let seat = start("groups.peer.seat");
        assert_eq!(next(), (2, "groups.peer.seat".into()));
        assert!(chat(), "a message waits for the seat");
        assert_eq!(next(), (1, "prompt.submit".into()));
        may_answer.send(()).unwrap();
        assert_eq!(block_on(seat).unwrap()["registered"], true);
        assert_eq!(next(), (2, "end".into()), "its connection isn't needed any more");

        // If it can't be opened, nothing is sent, and the error has no ticket.
        let error = format!("{:?}", block_on(start("groups.peer.seat")).unwrap_err());
        assert!(
            error.starts_with("The machine with the group can't be reached.") && !error.contains("ticket")
        );

        // Nobody waits for the answer any more.
        let asking = start("groups.peer.reachable");
        assert_eq!(next(), (4, "groups.peer.reachable".into()));
        assert!(chat(), "a message waits for the question");
        assert_eq!(next(), (1, "prompt.submit".into()));
        drop(asking);
        may_answer.send(()).unwrap();
        assert_eq!(next(), (4, "end".into()));

        block_on(home.call("groups.state", json!({}))).unwrap();
        assert_eq!(next(), (1, "groups.state".into()), "all else goes over the usual connection");
    }

    #[test]
    fn a_plan_over_a_saved_machine_is_never_over() {
        // Hermes renews such a grant by itself.
        assert!(!saved_plan().is_over(400. * 86400.));
        let mut both = saved_plan();
        both.guests.extend(plan(true).guests);
        assert!(!both.is_over(400. * 86400.) && plan(true).is_over(31. * 86400.));
    }
}
