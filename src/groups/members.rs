//! Changes which agents are in a group: the dialog for it, and the call.
//!
//! Hermes takes a whole new list, and only while nothing goes on in the group. It keeps what an agent wrote and did when
//! the agent leaves, and an agent that comes back goes on with that. Agents of other machines can be chosen only when a
//! group is made: Hermes neither takes one in later nor lets one go, so no permission is given or taken back here.

use super::{
    Groups, LEAST, MOST,
    agents::{join, not_seated},
    change::{Failure, failure},
    new::{agent_list, agent_row},
    reason,
    rooms::{Member, RoomKey, RoomRef, members},
    setup::Calls,
};
use crate::{
    ask,
    chat::Status,
    ids::{EventId, MemberId, ProfileId},
    room::outbox::Stage,
    theme::{Theme, loader, title_tooltip},
    words,
};
use anyhow::{Result, anyhow};
use gpui::{App, Context, Entity, SharedString, Task, Window, div, prelude::*, rems};
use gpui_kit::component::{
    Disableable, Sizable, WindowExt,
    button::{Button, ButtonVariants},
};
use serde_json::{Value, json};

/// What the user wants to be different, so that it can be tried again on what the group is then.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct Choice {
    leaving: Vec<MemberId>,
    joining: Vec<ProfileId>,
}

/// The agents that the user saw in the group, and those that it should have, as Hermes writes them.
#[derive(Clone, Debug, PartialEq)]
pub struct Wanted {
    before: Vec<Value>,
    after: Vec<Value>,
    pub choice: Choice,
}

/// Whether Hermes can change the agents of its groups, from the answer of `groups.capabilities`.
pub(super) fn can_change(capabilities: &Value) -> bool {
    capabilities["methods"].as_array().is_some_and(|all| all.iter().any(|it| it == "groups.members.update"))
}

fn ids(members: &[Value]) -> Vec<&str> {
    members.iter().map(|member| member["member_id"].as_str().unwrap_or_default()).collect()
}

fn members_of(room: &Value) -> &[Value] {
    room["members"].as_array().map(Vec::as_slice).unwrap_or_default()
}

async fn state<C: Calls>(gateway: &C, key: &RoomKey) -> Result<Value> {
    gateway.call("groups.state", json!({"profile": key.profile, "room_id": key.id})).await
}

/// Gives a room its new agents, and returns the room. Any message changes its `revision`, so that is asked for right
/// before. What counts is that the agents are still those that the user saw.
pub(super) async fn change<C: Calls>(
    gateway: &C,
    key: &RoomKey,
    event: &EventId,
    wanted: &Wanted,
) -> Result<Value, Failure> {
    // Nothing was sent yet, so nothing has changed.
    let room = state(gateway, key).await.map_err(Failure::Refused)?["room"].take();
    if ids(members_of(&room)) == ids(&wanted.after) {
        return Ok(room);
    }
    if members_of(&room) != wanted.before {
        return Err(Failure::Refused(anyhow!(
            "Its agents were changed elsewhere meanwhile. Look at them again."
        )));
    }
    let params = json!({
        "profile": key.profile, "room_id": key.id, "event_id": event, "expected_revision": room["revision"],
        "members": wanted.after,
    });
    let mut answer = gateway.call("groups.members.update", params).await.map_err(failure)?;
    let room = answer["room"].take();
    if room["room_id"] == *key.id && ids(members_of(&room)) == ids(&wanted.after) {
        Ok(room)
    } else {
        Err(Failure::Unclear)
    }
}

/// What became of a change without a clear answer. It isn't sent again: the user can do that.
pub(super) async fn look<C: Calls>(gateway: &C, key: &RoomKey, wanted: &Wanted) -> Result<Value, Failure> {
    let room = state(gateway, key).await.map_err(|_| Failure::Unclear)?["room"].take();
    if ids(members_of(&room)) == ids(&wanted.after) { Ok(room) } else { Err(Failure::Kept) }
}

/// Why Hermes refuses other agents, if the reason is about that.
pub(super) fn why(code: &str) -> Option<&'static str> {
    Some(match code {
        "room_membership_busy" => {
            "Its agents aren't done yet. Wait for them, or stop them in the group, and then try again."
        }
        "room_membership_conflict" => "Something new was written there at the same moment. Try again.",
        "room_membership_lead" => {
            "The agent that leads the group can't leave it. Let another one lead it first."
        }
        "room_membership_identity" => {
            "Hermes keeps the name of an agent that left, and one of the new ones would need the same."
        }
        "room_membership_peer" => PEERS,
        _ => return None,
    })
}

const PEERS: &str = "Agents of other machines can only be chosen when a group is made.";

/// An agent in the dialog.
#[derive(Clone, Debug)]
struct Row {
    profile: ProfileId,
    /// As Hermes has it, if it is in the group. What stays must not be changed.
    seat: Option<Value>,
    is_picked: bool,
    /// Why this can't be changed: in a few words, and in a sentence.
    fixed: Option<(String, String)>,
}

/// What the dialog shows, from the answers of `groups.state` and `groups.capabilities`. `shown` are the profiles that
/// can be chosen, and `machine_of` names the machine of an agent of another one.
fn rows(
    state: &Value,
    capabilities: &Value,
    shown: &[ProfileId],
    choice: &Choice,
    machine_of: impl Fn(&str) -> String,
) -> Vec<Row> {
    let context = &state["context"];
    let lead = context["lead_member_id"].as_str().filter(|_| context["routing"] == "lead");
    let mut rows: Vec<Row> = Vec::new();
    for seat in members_of(&state["room"]) {
        let target = &seat["target"];
        let id = seat["member_id"].as_str().unwrap_or_default();
        let fixed = if target["kind"] == "peer" {
            let machine = machine_of(target["installation_id"].as_str().unwrap_or_default());
            let why = format!("It is on {machine}. Hermes can't let agents of other machines leave a group.");
            Some((format!("On {machine}"), why))
        } else {
            let why = "It leads this group. Let another agent lead it first.";
            (lead == Some(id)).then(|| ("Leads the group".to_owned(), why.to_owned()))
        };
        rows.push(Row {
            profile: ProfileId::new(seat["profile"].as_str().unwrap_or_default()),
            seat: Some(seat.clone()),
            is_picked: fixed.is_some() || !choice.leaving.iter().any(|it| **it == *id),
            fixed,
        });
    }
    let is_local = |row: &Row| row.seat.as_ref().is_some_and(|seat| seat["target"]["kind"] != "peer");
    let own: Vec<_> = rows.iter().filter(|row| is_local(row)).map(|row| row.profile.clone()).collect();
    let seats = capabilities["seatable_profiles"].as_array();
    for profile in shown.iter().filter(|profile| !own.contains(profile)) {
        let can_join = seats.is_none_or(|seats| seats.iter().any(|seat| *seat == **profile));
        rows.push(Row {
            profile: profile.clone(),
            seat: None,
            is_picked: can_join && choice.joining.contains(profile),
            fixed: (!can_join).then(|| ("Can't take part in groups".to_owned(), not_seated(profile))),
        });
    }
    rows
}

fn choice(rows: &[Row]) -> Choice {
    let left = rows.iter().filter(|row| !row.is_picked).filter_map(|row| row.seat.as_ref());
    let joining = rows.iter().filter(|row| row.is_picked && row.seat.is_none());
    Choice {
        leaving: left.map(|seat| MemberId::new(seat["member_id"].as_str().unwrap_or_default())).collect(),
        joining: joining.map(|row| row.profile.clone()).collect(),
    }
}

/// What to ask Hermes for. The agents that stay come first, exactly as they are.
fn wanted(rows: &[Row], machine: &str) -> Wanted {
    let before: Vec<_> = rows.iter().filter_map(|row| row.seat.clone()).collect();
    let picked = || rows.iter().filter(|row| row.is_picked);
    let mut after: Vec<_> = picked().filter_map(|row| row.seat.clone()).collect();
    for row in picked().filter(|row| row.seat.is_none()) {
        // The names of those that leave stay theirs too.
        let gone = before.iter().filter(|seat| !after.contains(seat));
        let all: Vec<_> = after.iter().chain(gone).cloned().collect();
        after.push(join(&row.profile, machine, &all));
    }
    Wanted { before, after, choice: choice(rows) }
}

/// What this choice means, or how many agents there can be.
fn meaning(rows: &[Row]) -> String {
    let count = rows.iter().filter(|row| row.is_picked).count();
    let named = |is_wanted: fn(&&Row) -> bool| {
        let names = rows.iter().filter(is_wanted).map(|row| row.profile.to_string());
        names.collect::<Vec<_>>()
    };
    let leaving = named(|row| !row.is_picked && row.seat.is_some());
    let joining = named(|row| row.is_picked && row.seat.is_none());
    if count < LEAST {
        return format!("A group has at least {LEAST} agents.");
    }
    let left = match &leaving[..] {
        [] => None,
        [one] => Some(format!("{one} leaves. What it wrote stays, but it doesn't answer here any more.")),
        more => Some(format!(
            "{} leave. What they wrote stays, but they don't answer here any more.",
            words::names(more)
        )),
    };
    let joined = match &joining[..] {
        [] => None,
        [one] => Some(format!("{one} joins, and gets the last messages to read.")),
        more => Some(format!("{} join, and get the last messages to read.", words::names(more))),
    };
    let changes = left.into_iter().chain(joined).collect::<Vec<_>>();
    match changes.is_empty() {
        true => format!("Choose {LEAST} to {MOST} agents. They see what the others say."),
        false => changes.join(" "),
    }
}

/// Why nothing can be changed at the moment. `is_sending` says that a message of the user isn't in the group yet: who
/// is asked by it would change with the agents.
fn obstacle(status: Option<Status>, is_sending: bool) -> Option<&'static str> {
    match status {
        _ if is_sending => Some("Your last message isn't in the group yet. This has to wait for it."),
        Some(Status::Working | Status::Running) => {
            Some("Its agents are working. This has to wait until they are done, or you stop them.")
        }
        Some(Status::Waiting) => Some("An agent needs your answer in the group first."),
        Some(Status::Idle) | None => None,
    }
}

struct Editor {
    groups: Entity<Groups>,
    room: RoomRef,
    choice: Choice,
    /// It is missing while Hermes is being asked.
    rows: Option<Result<Vec<Row>, SharedString>>,
    asking: Task<()>,
}

/// Opens the dialog, with what the user wanted before if that didn't work.
pub(super) fn open(groups: Entity<Groups>, room: RoomRef, choice: Choice, window: &mut Window, cx: &mut App) {
    let editor = cx.new(|cx| {
        cx.observe(&groups, |_, _, cx| cx.notify()).detach();
        let mut editor = Editor { groups, room, choice, rows: None, asking: Task::ready(()) };
        editor.ask(cx);
        editor
    });
    ask::show("Change agents", editor, window, cx);
}

impl Editor {
    fn ask(&mut self, cx: &mut Context<Self>) {
        self.rows = None;
        cx.notify();
        let home = match self.groups.read(cx).home_of(&self.room.room.id) {
            Ok(home) => home,
            Err(problem) => return self.rows = Some(Err(format!("{problem}.").into())),
        };
        let key = home.room.key.clone();
        self.asking = cx.spawn(async move |this, cx| {
            let capabilities = home.gateway.call("groups.capabilities", json!({"profile": key.profile}));
            let answers = futures::try_join!(state(&home.gateway, &key), capabilities);
            this.update(cx, |this, cx| {
                this.rows = Some(match answers {
                    Ok((state, capabilities)) => {
                        // Whether its agents work may be older in the list.
                        this.groups.update(cx, |groups, cx| groups.take_state(&key, &state, cx));
                        let groups = this.groups.read(cx);
                        let machine_of = |installation: &str| {
                            let name = groups.name_of_installation(installation);
                            name.map_or("another machine".into(), |name| name.to_string())
                        };
                        let shown = groups.shown_on(&key.machine);
                        Ok(rows(&state, &capabilities, &shown, &this.choice, machine_of))
                    }
                    Err(error) => Err(reason(&error).into()),
                });
                cx.notify();
            })
            .ok();
        });
    }

    fn toggle(&mut self, index: usize, cx: &mut Context<Self>) {
        if let Some(Ok(rows)) = &mut self.rows
            && let Some(row) = rows.get_mut(index)
        {
            row.is_picked = !row.is_picked;
            self.choice = choice(rows);
            cx.notify();
        }
    }

    /// Why it can't be saved now.
    fn obstacle(&self, cx: &App) -> Option<String> {
        let groups = self.groups.read(cx);
        let id = &self.room.room.id;
        if let Err(problem) = groups.home_of(id) {
            return Some(format!("{problem}."));
        }
        if groups.changes.is_going(id) {
            return Some("This group is being changed already.".into());
        }
        let status = groups.statuses.get(id).copied();
        let is_sending = groups.outbox.get(id).is_some_and(|it| !matches!(it.stage, Stage::Arrived(_)));
        obstacle(status, is_sending).map(str::to_owned)
    }

    fn save(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let Some(Ok(rows)) = &self.rows else { return };
        let groups = self.groups.clone();
        let home = groups.read(cx).name_of(&self.room.room.machine).unwrap_or_default();
        let wanted = wanted(rows, &home);
        groups.update(cx, |groups, cx| groups.change_agents(&self.room, wanted, cx));
        window.close_dialog(cx);
    }

    fn row(
        &self,
        index: usize,
        row: &Row,
        is_full: bool,
        theme: Theme,
        cx: &mut Context<Self>,
    ) -> impl IntoElement + use<> {
        let full = || format!("A group has at most {MOST} agents");
        let (about, why) = match &row.fixed {
            Some((about, why)) => (Some(about.clone()), Some(why.clone())),
            None if is_full && !row.is_picked => (Some(full()), Some(full())),
            None => (None, None),
        };
        let can_click = why.is_none();
        agent_row(index, &row.profile, row.is_picked, false, about.map(Into::into), can_click, theme)
            .when(can_click, |row| row.on_click(cx.listener(move |this, _, _, cx| this.toggle(index, cx))))
            .when_some(why, |row, why| row.tooltip(title_tooltip(why.into())))
    }
}

impl Render for Editor {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let theme = Theme::of(cx);
        let groups = self.groups.read(cx);
        let name = groups.title_of(&self.room);
        // The box has its size before the answer comes.
        let expected = rems(1.875 * groups.expected_rows(&self.room.room) as f32);
        let has_others = groups.machines.len() > 1;
        let obstacle = self.obstacle(cx);
        // The rows have space around them for the pointer, and their content starts below the title.
        let list = agent_list(window).mx_neg_2();
        let (list, about, can_save) = match &self.rows {
            Some(Ok(rows)) => {
                let count = rows.iter().filter(|row| row.is_picked).count();
                let is_same = choice(rows) == Choice::default();
                let can_save = (LEAST..=MOST).contains(&count) && !is_same && obstacle.is_none();
                let peers = (has_others && is_same).then(|| div().child(PEERS));
                let obstacle = obstacle.map(|it| div().text_color(theme.warning).child(it));
                let about = div().flex().flex_col().gap_1().child(meaning(rows)).children(obstacle.or(peers));
                let list = list.children(
                    rows.iter()
                        .enumerate()
                        .map(|(index, row)| self.row(index, row, count >= MOST, theme, cx)),
                );
                (list, about, can_save)
            }
            Some(Err(error)) => {
                let again = Button::new("ask-again").small().outline().label("Try again");
                let again = again.on_click(cx.listener(|this, _, _, cx| this.ask(cx)));
                let error = div().px_2().text_color(theme.error).child(error.clone());
                let error = div().flex().flex_col().items_start().gap_3().child(error);
                (list.min_h(expected).child(error.child(div().px_2().child(again))), div(), false)
            }
            None => {
                let wait = div().flex().items_center().justify_center().h(expected);
                (list.child(wait.child(loader(16., theme.muted))), div(), false)
            }
        };
        // The text mostly has this space, so that the buttons stay where they are.
        let about = div().min_h(rems(3.75)).text_xs().text_color(theme.muted).child(about);
        let close = Button::new("close").small().outline().label("Cancel");
        let save = Button::new("save-agents").small().primary().label("Save").disabled(!can_save);
        div()
            .flex()
            .flex_col()
            .gap_3()
            .pt_2()
            .text_sm()
            .text_color(theme.text)
            .child(
                div()
                    .id("group")
                    .truncate()
                    .text_color(theme.muted)
                    .tooltip(title_tooltip(name.clone()))
                    .child(name),
            )
            .child(list)
            .child(about)
            .child(
                div()
                    .flex()
                    .justify_end()
                    .gap_2()
                    .child(close.on_click(|_, window, cx| window.close_dialog(cx)))
                    .child(save.on_click(cx.listener(|this, _, window, cx| this.save(window, cx)))),
            )
    }
}

/// Who joined and who left with an event of the log, in a few words.
pub fn what_changed(payload: &Value) -> String {
    let (before, after) = (members(&payload["previous_members"]), members(&payload["members"]));
    let missing = |all: &[Member], others: &[Member]| {
        let all = all.iter().filter(|it| !others.iter().any(|other| other.id == it.id));
        words::names(&all.map(|it| it.called.to_string()).collect::<Vec<_>>())
    };
    let parts = [(missing(&after, &before), "joined"), (missing(&before, &after), "left")];
    let parts = parts.iter().filter(|(names, _)| !names.is_empty());
    let text = parts.map(|(names, what)| format!("{names} {what}")).collect::<Vec<_>>().join(", ");
    if text.is_empty() { "Other agents take part now".into() } else { text }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{gateway::Refusal, groups::rooms::tests::two_machines};
    use futures::executor::block_on;
    use std::cell::RefCell;

    /// Gives these answers, and remembers what it was asked.
    struct Fake(RefCell<Vec<Result<Value>>>, RefCell<Vec<(String, Value)>>);

    impl Fake {
        fn new(answers: impl IntoIterator<Item = Result<Value>>) -> Self {
            let mut answers: Vec<_> = answers.into_iter().collect();
            answers.reverse();
            Self(answers.into(), RefCell::default())
        }

        fn asked(&self) -> Vec<String> {
            self.1.borrow().iter().map(|(method, _)| method.clone()).collect()
        }
    }

    impl Calls for Fake {
        async fn call(&self, method: &str, params: Value) -> Result<Value> {
            self.1.borrow_mut().push((method.to_owned(), params));
            self.0.borrow_mut().pop().expect("nothing more should be asked")
        }
    }

    fn local(profile: &str) -> Value {
        join(&ProfileId::new(profile), "Home", &[])
    }

    fn room(members: &[Value]) -> Value {
        json!({"room": {"room_id": "room-1", "revision": 7, "latest_seq": 6, "members": members}})
    }

    fn key() -> RoomKey {
        crate::groups::rooms::tests::room().key
    }

    fn lose() -> Result<Value> {
        Err(anyhow!("The connection to Hermes was lost."))
    }

    fn refuse(reason: &str) -> Result<Value> {
        let data = json!({"reason": reason});
        Err(Refusal { code: 4001, message: "A sentence.".into(), data }.into())
    }

    /// `work` leaves, and `shop` joins.
    fn swap() -> Wanted {
        let before = vec![local("default"), local("work")];
        Wanted { before, after: vec![local("default"), local("shop")], choice: Choice::default() }
    }

    fn names(rows: &[Row]) -> Vec<(&str, bool, bool)> {
        rows.iter().map(|row| (&*row.profile, row.is_picked, row.fixed.is_some())).collect()
    }

    fn rows_of(state: &Value, choice: &Choice) -> Vec<Row> {
        let shown = ["default", "work", "shop", "garden"].map(ProfileId::new);
        let capabilities = json!({"seatable_profiles": ["default", "work", "shop"]});
        rows(state, &capabilities, &shown, choice, |_| "Server".into())
    }

    #[test]
    fn asks_for_the_whole_list_once() {
        let wanted = swap();
        let fake = Fake::new([Ok(room(&wanted.before)), Ok(room(&wanted.after))]);
        let changed = block_on(change(&fake, &key(), &"e".into(), &wanted)).unwrap();
        assert_eq!(members_of(&changed), wanted.after);
        assert_eq!(fake.asked(), ["groups.state", "groups.members.update"]);
        let params = json!({
            "profile": "work", "room_id": "room-1", "event_id": "e", "expected_revision": 7, "members": wanted.after,
        });
        assert_eq!(fake.1.borrow()[1].1, params);
    }

    #[test]
    fn changes_only_what_the_user_saw() {
        let wanted = swap();
        let ask = |answers: Vec<Result<Value>>| {
            let fake = Fake::new(answers);
            let result = block_on(change(&fake, &key(), &"e".into(), &wanted));
            (result, fake.asked().len())
        };
        // Somebody else let another one join, or did the same already.
        let others = [local("default"), local("work"), local("research")];
        assert!(matches!(ask(vec![Ok(room(&others))]), (Err(Failure::Refused(_)), 1)));
        assert!(matches!(ask(vec![Ok(room(&wanted.after))]), (Ok(_), 1)));
        assert!(matches!(ask(vec![lose()]), (Err(Failure::Refused(_)), 1)), "nothing was sent");
        let busy = ask(vec![Ok(room(&wanted.before)), refuse("room_membership_busy")]);
        assert!(matches!(busy, (Err(Failure::Refused(_)), 2)));
        for unclear in [lose(), refuse("storage_unavailable"), Ok(json!({})), Ok(room(&wanted.before))] {
            let result = ask(vec![Ok(room(&wanted.before)), unclear]);
            assert!(matches!(result, (Err(Failure::Unclear), 2)), "{result:?}");
        }
    }

    #[test]
    fn looks_after_a_lost_answer_and_sends_nothing() {
        let wanted = swap();
        let ask = |answer| {
            let fake = Fake::new([answer]);
            let result = block_on(look(&fake, &key(), &wanted));
            assert_eq!(fake.asked(), ["groups.state"]);
            result
        };
        assert!(ask(Ok(room(&wanted.after))).is_ok());
        assert!(matches!(ask(Ok(room(&wanted.before))), Err(Failure::Kept)));
        assert!(matches!(ask(lose()), Err(Failure::Unclear)));
    }

    #[test]
    fn some_agents_stay() {
        let mut state =
            json!({"room": two_machines(), "context": {"routing": "lead", "lead_member_id": "default"}});
        let choice = Choice { leaving: vec!["default".into(), "hermes-server".into()], joining: vec![] };
        let all = rows_of(&state, &choice);
        let expected = [
            ("default", true, true),
            ("default", true, true),
            ("work", false, false),
            ("shop", false, false),
            ("garden", false, true),
        ];
        assert_eq!(names(&all), expected, "the lead, the one of the server, and one that can't take part");
        assert_eq!(all[1].fixed.as_ref().unwrap().0, "On Server");
        // Without the lead choosing, it is one of them.
        state["context"]["routing"] = "everyone".into();
        assert_eq!(names(&rows_of(&state, &choice))[0], ("default", false, false));
    }

    #[test]
    fn keeps_those_that_stay_as_they_are() {
        let mut state = json!({"room": two_machines()});
        let odd =
            json!({"member_id": "work", "profile": "work", "handle": "notes", "display_name": "The one"});
        state["room"]["members"].as_array_mut().unwrap().push(odd.clone());
        let choice =
            Choice { leaving: vec!["default".into()], joining: vec!["shop".into(), "garden".into()] };
        let rows = rows_of(&state, &choice);
        let wanted = wanted(&rows, "Home");
        assert_eq!(wanted.before, members_of(&state["room"]));
        assert_eq!(wanted.after[..2], [wanted.before[1].clone(), odd]);
        assert_eq!(ids(&wanted.after), ["hermes-server", "work", "shop"]);
        assert_eq!(wanted.after[2]["display_name"], "shop · Home", "as in a new group of several machines");
        // The one that can't take part isn't asked for again.
        assert_eq!(wanted.choice, Choice { joining: vec!["shop".into()], ..choice });
        let Choice { leaving, joining } = super::choice(&rows_of(&state, &Choice::default()));
        assert!(leaving.is_empty() && joining.is_empty());
    }

    #[test]
    fn an_agent_that_comes_back_has_its_old_name() {
        // An agent of the server is called hermes, so the one of this machine can't be.
        let peer = json!({"member_id": "hermes", "profile": "default", "handle": "hermes", "target": {"kind": "peer"}});
        let work =
            json!({"member_id": "Work", "profile": "work", "handle": "Work", "target": {"kind": "peer"}});
        let default = join(&"default".into(), "Home", std::slice::from_ref(&peer));
        assert_eq!((&default["member_id"], &default["handle"]), (&json!("default"), &json!("hermes-agent")));
        let own = join(&"work".into(), "Home", &[peer.clone(), work.clone()]);
        assert_eq!((&own["member_id"], &own["handle"]), (&json!("work-agent"), &json!("work-agent")));
        assert_eq!(join(&"default".into(), "Home", &[peer, work, own]), default);
        let expected = json!({"member_id": "all", "profile": "all", "handle": "all-agent",
            "target": {"kind": "local", "profile": "all"}});
        assert_eq!(local("all"), expected);
    }

    #[test]
    fn says_what_a_choice_means() {
        let state = room(&[local("default"), local("work"), local("research")]);
        let say = |leaving: &[&str], joining: &[&str]| {
            let leaving = leaving.iter().copied().map(MemberId::new).collect();
            let joining = joining.iter().copied().map(ProfileId::new).collect();
            meaning(&rows_of(&state, &Choice { leaving, joining }))
        };
        assert_eq!(say(&[], &[]), "Choose 2 to 6 agents. They see what the others say.");
        assert_eq!(
            say(&["work"], &["shop"]),
            "work leaves. What it wrote stays, but it doesn't answer here any more. shop joins, and gets the last \
             messages to read."
        );
        assert_eq!(say(&["work", "research"], &[]), "A group has at least 2 agents.");
        assert!(
            say(&["work", "research"], &["shop"]).starts_with("work and research leave. What they wrote")
        );
    }

    #[test]
    fn waits_for_the_agents_and_for_the_user() {
        assert_eq!(obstacle(Some(Status::Idle), false), None);
        assert_eq!(obstacle(None, false), None, "Hermes refuses it if it has to");
        assert!(obstacle(Some(Status::Idle), true).is_some());
        assert!(obstacle(Some(Status::Working), false).unwrap().contains("working"));
        assert!(obstacle(Some(Status::Waiting), false).unwrap().contains("answer"));
        assert!(can_change(&json!({"methods": ["groups.members.update"]})) && !can_change(&json!({})));
    }

    #[test]
    fn says_who_came_and_went() {
        let changed = |before: &[Value], after: &[Value]| {
            what_changed(&json!({"previous_members": before, "members": after}))
        };
        let (one, two, three) = (local("default"), local("work"), local("shop"));
        assert_eq!(
            changed(&[one.clone(), two.clone()], &[one.clone(), three.clone()]),
            "shop joined, work left"
        );
        assert_eq!(changed(std::slice::from_ref(&one), &[one.clone(), two, three]), "work and shop joined");
        assert_eq!(what_changed(&Value::Null), "Other agents take part now");
    }
}
