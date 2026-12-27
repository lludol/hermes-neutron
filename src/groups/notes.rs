//! The purpose of a group and its notes, which all of its agents read before each answer.
//!
//! Hermes keeps only the last ones, and takes new ones without asking which were there before. So the app looks before
//! it saves, and never puts the words of one person silently in the place of those of another. It never sends who
//! answers (`routing` and `lead_member_id`), and Hermes leaves that as it is then.
//!
//! What the user typed stays here until it is saved or discarded, also if the dialog is closed.

use super::{
    Groups, Machine,
    change::{Change, Failure, Notice, event_at, failure, has_method, why},
    rooms::{RoomKey, RoomRef},
    setup::Calls,
};
use crate::{
    ask,
    ids::{EventId, RoomId},
    theme::{Theme, beside_text, loader, selectable},
    usage::words::grouped,
    words,
};
use anyhow::anyhow;
use gpui::{App, Context, Div, Entity, SharedString, Task, WeakEntity, Window, div, prelude::*, rems};
use gpui_kit::component::{
    Disableable, Sizable, WindowExt,
    button::{Button, ButtonVariants},
    dialog::DialogId,
    input::{InputEvent, Textarea, TextareaState},
    menu::{PopupMenu, PopupMenuItem},
};
use serde_json::{Value, json};

/// What Hermes takes: so many letters of a purpose, and so many bytes of notes.
const MAX_PURPOSE: usize = 500;
const MAX_NOTES: usize = 4 * 1024;

/// The most events that Hermes gives for one question.
const MAX_EVENTS: u64 = 500;

const KIND: &str = "room.context_set";

/// Whether the groups of a Hermes have a purpose and notes, from the answer of `groups.capabilities`.
pub(super) fn has_notes(capabilities: &Value) -> bool {
    has_method(capabilities, "groups.context")
}

#[derive(Clone, Debug, Default, PartialEq)]
struct Texts {
    purpose: String,
    notes: String,
}

impl Texts {
    /// As Hermes keeps them.
    fn new(purpose: &str, notes: &str) -> Self {
        let purpose = purpose.split_whitespace().collect::<Vec<_>>().join(" ");
        Self { purpose, notes: notes.replace("\r\n", "\n").trim().to_owned() }
    }

    /// There are none if Hermes doesn't say them. A group without any has empty ones.
    fn parse(context: &Value) -> Option<Self> {
        Some(Self::new(context["purpose"].as_str()?, context["notes"].as_str()?))
    }

    /// How many letters are too many in each of them.
    fn excess(&self) -> (usize, usize) {
        (excess(&self.purpose, MAX_PURPOSE, |_| 1), excess(&self.notes, MAX_NOTES, char::len_utf8))
    }
}

/// How many letters at the end have to go, so that the rest fits.
fn excess(text: &str, most: usize, size: impl Fn(char) -> usize) -> usize {
    let mut used = 0;
    let is_over = |letter| {
        used += size(letter);
        used > most
    };
    text.chars().map(is_over).filter(|it| *it).count()
}

fn too_long(excess: usize) -> Option<String> {
    let letters = if excess == 1 { "letter" } else { "letters" };
    (excess > 0).then(|| format!("Too long by {} {letters}", grouped(excess as u64)))
}

/// What to save, if `mine` was made from `base` and Hermes has `now`. Each text that only one of the two changed is
/// taken from there. There is nothing if both changed the same one.
fn merge(base: &Texts, mine: &Texts, now: &Texts) -> Option<Texts> {
    let one = |base: &String, mine: &String, now: &String| match () {
        _ if mine == base => Some(now.clone()),
        _ if now == base || now == mine => Some(mine.clone()),
        _ => None,
    };
    Some(Texts {
        purpose: one(&base.purpose, &mine.purpose, &now.purpose)?,
        notes: one(&base.notes, &mine.notes, &now.notes)?,
    })
}

/// The last try that may have arrived. Hermes takes the same event once.
type Sent = Option<(EventId, Texts)>;

#[derive(Debug)]
enum Saved {
    /// With the event, if there was something to save.
    Done(Option<Value>),
    /// Somebody else changed the same text, and nothing was saved.
    Differs(Texts),
    /// It was saved, and took the place of this, which came after the app had looked.
    Replaced(Texts),
}

async fn read<C: Calls>(gateway: &C, room: &RoomKey) -> Result<(Texts, u64), Failure> {
    let params = json!({"profile": room.profile, "room_id": room.id});
    let state = gateway.call("groups.state", params).await.map_err(Failure::Refused)?;
    let texts = Texts::parse(&state["context"]);
    let texts = texts.ok_or_else(|| Failure::Refused(anyhow!("Hermes doesn't say what they are now.")))?;
    Ok((texts, state["room"]["latest_seq"].as_u64().unwrap_or(0)))
}

/// Saves what the user changed, if nobody else did meanwhile.
async fn save<C: Calls>(
    gateway: &C,
    room: &RoomKey,
    base: &Texts,
    mine: &Texts,
    sent: &mut Sent,
) -> Result<Saved, Failure> {
    let (now, latest) = read(gateway, room).await?;
    let Some(wanted) = merge(base, mine, &now) else { return Ok(Saved::Differs(now)) };
    if wanted == now {
        return Ok(Saved::Done(None));
    }
    let event = match sent.take() {
        Some((event, texts)) if texts == wanted => event,
        _ => EventId::new(uuid::Uuid::new_v4().to_string()),
    };
    let params = json!({"profile": room.profile, "room_id": room.id, "event_id": event,
        "purpose": wanted.purpose, "notes": wanted.notes});
    let answer = match gateway.call("groups.context", params).await.map_err(failure) {
        Ok(answer) => answer,
        Err(error) => {
            if matches!(error, Failure::Unclear) {
                *sent = Some((event, wanted));
            }
            return Err(error);
        }
    };
    let saved = answer["event"].clone();
    let Some(seq) = saved["seq"].as_u64() else {
        *sent = Some((event, wanted));
        return Err(Failure::Unclear);
    };
    if seq <= latest {
        // An earlier try had arrived, and somebody took it back since.
        return Ok(Saved::Differs(now));
    }
    let between = seq - latest - 1;
    if between > 0 {
        let limit = between.min(MAX_EVENTS);
        let params = json!({"profile": room.profile, "room_id": room.id, "since_seq": seq - 1 - limit, "limit": limit});
        // If this fails, the texts are saved all the same.
        let page = gateway.call("groups.log", params).await.unwrap_or_default();
        let events = page["events"].as_array().into_iter().flatten().rev();
        let theirs = events.filter(|event| event["kind"] == KIND).find_map(|it| Texts::parse(&it["payload"]));
        if let Some(theirs) = theirs.filter(|theirs| *theirs != now && *theirs != wanted) {
            return Ok(Saved::Replaced(theirs));
        }
    }
    Ok(Saved::Done(Some(saved)))
}

/// Adds the item to the menu of a group, if its Hermes has notes. `is_fixed` says that nothing can be changed now.
pub(super) fn add_item(
    menu: PopupMenu,
    groups: &Entity<Groups>,
    room: &RoomRef,
    is_fixed: bool,
    cx: &App,
) -> PopupMenu {
    let (this, id) = (groups.read(cx), &room.room.id);
    let has_unsaved = this.has_unsaved_notes(id, cx);
    let mut machines =
        this.machines.iter().filter(|it| it.has_notes && it.rooms.iter().any(|it| it.key.id == *id));
    if machines.next().is_none() && !has_unsaved {
        return menu;
    }
    let is_changing = !matches!(this.changes.now(id), None | Some(Change::Notes));
    let label = if has_unsaved { "Purpose and notes (not saved)…" } else { "Purpose and notes…" };
    let (groups, room) = (groups.clone(), room.clone());
    // The user can always read and copy the own words.
    let item = PopupMenuItem::new(label).disabled(is_changing || is_fixed && !has_unsaved);
    menu.item(item.on_click(move |_, window, cx| open(&groups, &room, window, cx)))
}

fn open(groups: &Entity<Groups>, room: &RoomRef, window: &mut Window, cx: &mut App) {
    let id = &room.room.id;
    let kept = groups.read(cx).notes.get(id).filter(|notes| notes.read(cx).is_kept(cx)).cloned();
    let notes = kept.unwrap_or_else(|| {
        let notes = cx.new(|cx| Notes::new(groups, room.clone(), window, cx));
        groups.update(cx, |groups, _| groups.notes.insert(id.clone(), notes.clone()));
        notes
    });
    let title = format!("Purpose and notes of “{}”", groups.read(cx).title_of(room));
    let closed = notes.downgrade();
    let closed = move |cx: &mut App| _ = closed.update(cx, |notes, _| notes.dialog = None);
    let dialog = ask::show_until(title, notes.clone(), closed, window, cx);
    notes.update(cx, |notes, cx| {
        notes.dialog = Some(dialog);
        notes.load(window, cx);
    });
}

/// Whether a room goes with this machine: no other one is `leading` to it. If none is, it is the one where the room was.
fn is_last<'a>(
    machine: &SharedString,
    was_at: &SharedString,
    leading: impl Iterator<Item = &'a SharedString>,
) -> bool {
    let mut leading = leading.peekable();
    if leading.peek().is_none() { was_at == machine } else { leading.all(|it| it == machine) }
}

impl Groups {
    pub(super) fn has_unsaved_notes(&self, room: &RoomId, cx: &App) -> bool {
        self.notes.get(room).is_some_and(|notes| notes.read(cx).is_unsaved(cx))
    }

    /// The groups whose purpose or notes end with the app as the user wrote them, or with this machine.
    pub fn notes_only_here(&self, machine: Option<&SharedString>, cx: &App) -> Vec<SharedString> {
        let notes = self.notes.values().map(|notes| notes.read(cx)).filter(|notes| notes.is_only_here(cx));
        let goes = |room: &RoomRef| machine.is_none_or(|machine| self.goes_with(&room.room, machine));
        let mut titles =
            notes.filter(|it| goes(&it.room)).map(|it| self.title_of(&it.room)).collect::<Vec<_>>();
        titles.sort();
        titles
    }

    /// Whether nobody can get to a room without this machine.
    fn goes_with(&self, room: &RoomKey, machine: &SharedString) -> bool {
        let leads = |it: &&Machine| it.rooms.iter().any(|it| it.key.id == room.id);
        is_last(machine, &room.machine, self.machines.iter().filter(leads).map(|it| &it.id))
    }

    /// The user agreed that these go with the machine.
    pub(super) fn drop_notes(&mut self, machine: &SharedString, cx: &App) {
        let rooms = self.notes.values().map(|notes| notes.read(cx).room.room.clone());
        for room in rooms.filter(|room| self.goes_with(room, machine)).collect::<Vec<_>>() {
            self.notes.remove(&room.id);
            // What is being saved ends with them.
            self.changes.stop_notes(&room.id);
        }
    }
}

#[derive(Clone, Copy, PartialEq)]
enum Work {
    Load,
    Save,
}

/// What somebody else wrote.
struct Theirs {
    texts: Texts,
    /// The words of the user took its place already.
    is_replaced: bool,
}

/// Whether Hermes doesn't have what is in the fields.
fn differs(base: Option<&Texts>, theirs: Option<&Theirs>, mine: &Texts) -> bool {
    // What they wrote is there now, unless the words of the user have replaced it.
    let theirs = theirs.filter(|theirs| !theirs.is_replaced).map(|theirs| &theirs.texts);
    theirs.or(base).is_some_and(|now| now != mine)
}

/// The content of the dialog.
pub(super) struct Notes {
    groups: WeakEntity<Groups>,
    room: RoomRef,
    dialog: Option<DialogId>,
    purpose: Entity<TextareaState>,
    notes: Entity<TextareaState>,
    /// What the user began with, once that is known.
    base: Option<Texts>,
    /// The user has to choose first.
    theirs: Option<Theirs>,
    sent: Sent,
    work: Option<(Work, Task<()>)>,
    error: Option<SharedString>,
}

impl Notes {
    fn new(groups: &Entity<Groups>, room: RoomRef, window: &mut Window, cx: &mut Context<Self>) -> Self {
        let field =
            |rows: (usize, usize), hint: &'static str, window: &mut Window, cx: &mut Context<Self>| {
                let field =
                    cx.new(|cx| TextareaState::new(window, cx).auto_grow(rows.0, rows.1).placeholder(hint));
                cx.subscribe(&field, |_, _, event, cx| {
                    if matches!(event, InputEvent::Change) {
                        cx.notify();
                    }
                })
                .detach();
                field
            };
        // It says whether the machine is connected.
        cx.observe(groups, |_, _, cx| cx.notify()).detach();
        Self {
            groups: groups.downgrade(),
            room,
            dialog: None,
            purpose: field((2, 4), "What this group is for", window, cx),
            notes: field((6, 12), "What all agents should know, such as names and decisions", window, cx),
            base: None,
            theirs: None,
            sent: None,
            work: None,
            error: None,
        }
    }

    fn mine(&self, cx: &App) -> Texts {
        Texts::new(&self.purpose.read(cx).value(), &self.notes.read(cx).value())
    }

    /// Whether there are words here that Hermes doesn't have.
    fn is_unsaved(&self, cx: &App) -> bool {
        self.theirs.is_some() || self.base.as_ref().is_some_and(|base| *base != self.mine(cx))
    }

    /// Whether what the user wrote is nowhere else, also while it is being saved.
    fn is_only_here(&self, cx: &App) -> bool {
        differs(self.base.as_ref(), self.theirs.as_ref(), &self.mine(cx))
    }

    fn is_doing(&self, work: Work) -> bool {
        self.work.as_ref().is_some_and(|(it, _)| *it == work)
    }

    /// Whether this has to stay without its dialog.
    fn is_kept(&self, cx: &App) -> bool {
        self.is_unsaved(cx) || self.is_doing(Work::Save)
    }

    fn fill(&self, texts: &Texts, window: &mut Window, cx: &mut Context<Self>) {
        let old = self.mine(cx);
        // The cursor stays in a text that is the same.
        if old.purpose != texts.purpose {
            self.purpose.update(cx, |field, cx| field.set_value(texts.purpose.clone(), window, cx));
        }
        if old.notes != texts.notes {
            self.notes.update(cx, |field, cx| field.set_value(texts.notes.clone(), window, cx));
        }
    }

    /// Reads what Hermes has now. What the user changed stays.
    fn load(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if self.work.is_some() {
            return;
        }
        let home = self.groups.read_with(cx, |groups, _| groups.home_of(&self.room.room.id));
        let home = match home {
            Ok(Ok(home)) => home,
            Ok(Err(problem)) => return self.fail(format!("{problem}."), cx),
            Err(_) => return,
        };
        self.error = None;
        let task = cx.spawn_in(window, async move |this, cx| {
            let result = read(&home.gateway, &home.room.key).await;
            this.update_in(cx, |this, window, cx| {
                this.work = None;
                match result {
                    Ok((now, _)) => this.take(now, window, cx),
                    Err(Failure::Refused(error)) => {
                        this.fail(format!("Couldn't read them. {}", why(&error, &home.name, "")), cx);
                    }
                    Err(_) => {}
                }
                cx.notify();
            })
            .ok();
        });
        self.work = Some((Work::Load, task));
        cx.notify();
    }

    fn take(&mut self, now: Texts, window: &mut Window, cx: &mut Context<Self>) {
        let Some(base) = &self.base else {
            self.fill(&now, window, cx);
            self.base = Some(now);
            return self.purpose.update(cx, |field, cx| field.focus(window, cx));
        };
        if self.theirs.as_ref().is_some_and(|theirs| theirs.is_replaced) {
            return;
        }
        match merge(base, &self.mine(cx), &now) {
            Some(texts) => {
                self.fill(&texts, window, cx);
                (self.base, self.theirs) = (Some(now), None);
            }
            None => self.theirs = Some(Theirs { texts: now, is_replaced: false }),
        }
    }

    fn fail(&mut self, why: String, cx: &mut Context<Self>) {
        self.error = Some(why.into());
        cx.notify();
    }

    fn save(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let (Some(base), Some(groups)) = (self.base.clone(), self.groups.upgrade()) else { return };
        let mine = self.mine(cx);
        if self.work.is_some() || self.theirs.is_some() || mine == base || mine.excess() != (0, 0) {
            return;
        }
        let id = self.room.room.id.clone();
        let home = match groups.read(cx).home_of(&id) {
            Ok(home) => home,
            Err(problem) => return self.fail(format!("{problem}."), cx),
        };
        if !groups.update(cx, |groups, cx| groups.begin(&id, Change::Notes, cx)) {
            return self.fail("Hermes is still changing this group. Try again in a moment.".into(), cx);
        }
        self.error = None;
        let before = groups.read(cx).shown_at(&id).unwrap_or(home.room.updated_at);
        let before = (home.room.latest, before);
        let guests = words::names(&groups.read(cx).guests(&home.room));
        let mut sent = self.sent.take();
        let task = cx.spawn_in(window, async move |this, cx| {
            let key = &home.room.key;
            let result = save(&home.gateway, key, &base, &mine, &mut sent).await;
            this.update_in(cx, |this, window, cx| {
                (this.work, this.sent) = (None, sent);
                let mut is_done = false;
                match result {
                    Ok(Saved::Done(event)) => {
                        is_done = true;
                        this.base = Some(mine);
                        if let Some(event) = event {
                            groups.update(cx, |groups, _| groups.not_news(&key.id, before.1, event_at(before.0, &event)));
                        }
                    }
                    Ok(Saved::Differs(texts)) => this.theirs = Some(Theirs { texts, is_replaced: false }),
                    Ok(Saved::Replaced(texts)) => {
                        this.base = Some(mine);
                        this.theirs = Some(Theirs { texts, is_replaced: true });
                    }
                    Err(Failure::Refused(error)) => {
                        this.error =
                            Some(format!("Couldn't save it. {}", why(&error, &home.name, &guests)).into());
                    }
                    Err(_) => {
                        let text = "Hermes didn't answer, so it may be saved already. If you save again, the app \
                                    looks first.";
                        this.error = Some(text.into());
                    }
                }
                let notice = (!is_done && this.dialog.is_none()).then(|| {
                    let name = groups.read(cx).title_of(&this.room);
                    let text = format!(
                        "The purpose and notes of “{name}” aren't saved as you wrote them. What you wrote is still \
                         in its menu, under “Purpose and notes”."
                    );
                    Notice::Notes(text.into())
                });
                groups.update(cx, |groups, cx| groups.end(key, notice, cx));
                if is_done {
                    this.close(window, cx);
                }
                cx.notify();
            })
            .ok();
        });
        self.work = Some((Work::Save, task));
        cx.notify();
    }

    fn close(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if let Some(dialog) = self.dialog.take() {
            window.close_dialog_by_id(dialog, cx);
        }
    }

    /// The user has seen what somebody else wrote.
    fn choose(&mut self, is_mine: bool, window: &mut Window, cx: &mut Context<Self>) {
        let Some(Theirs { texts, is_replaced }) = self.theirs.take() else { return };
        if !is_mine {
            self.fill(&texts, window, cx);
        }
        if !is_replaced {
            self.base = Some(texts);
        }
        cx.notify();
    }

    fn discard(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if let Some(base) = self.base.clone() {
            self.fill(&base, window, cx);
        }
        self.error = None;
        cx.notify();
    }

    /// What somebody else wrote, where it isn't the same.
    fn other(&self, theirs: &Theirs, theme: Theme, cx: &mut Context<Self>) -> Div {
        let mine = self.mine(cx);
        let intro = match theirs.is_replaced {
            true => "Somebody else saved at the same moment, and what you wrote took the place of this:",
            false => "Somebody else changed this meanwhile, so nothing was saved. Now it is:",
        };
        let part = |id: &'static str, label: &'static str, text: &str, mine: &str| {
            let shown = if text.is_empty() { "Empty".to_owned() } else { text.to_owned() };
            (text != mine).then(|| {
                let label = div().text_xs().text_color(theme.muted).child(label);
                div().flex().flex_col().gap_1().child(label).child(selectable(id, shown))
            })
        };
        let parts = [
            part("their-purpose", "Purpose", &theirs.texts.purpose, &mine.purpose),
            part("their-notes", "Notes", &theirs.texts.notes, &mine.notes),
        ];
        let texts = div().id("theirs").max_h(rems(9.)).overflow_y_scroll().flex().flex_col().gap_2();
        let button = |id: &'static str, label: &'static str, is_mine| {
            let button = Button::new(id).small().outline().label(label);
            button.on_click(cx.listener(move |this, _, window, cx| this.choose(is_mine, window, cx)))
        };
        div()
            .flex()
            .flex_col()
            .gap_3()
            .p_3()
            .rounded_md()
            .border_1()
            .border_color(theme.warning)
            .child(intro)
            .child(texts.children(parts.into_iter().flatten()))
            .child(
                div().flex().flex_wrap().gap_2().child(button("keep-mine", "Keep mine", true)).child(button(
                    "take-theirs",
                    "Take theirs",
                    false,
                )),
            )
    }
}

impl Render for Notes {
    fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let theme = Theme::of(cx);
        let (is_loading, is_saving) = (self.is_doing(Work::Load), self.is_doing(Work::Save));
        let problem = self.groups.read_with(cx, |groups, _| groups.home_of(&self.room.room.id).err());
        let problem = problem.ok().flatten().filter(|_| self.work.is_none());
        let mine = self.mine(cx);
        let is_changed = self.base.as_ref().is_some_and(|base| *base != mine);
        let (purpose_excess, notes_excess) = mine.excess();
        let field = |label: &'static str, excess: usize, field: &Entity<TextareaState>| {
            let excess = too_long(excess).map(|excess| div().text_color(theme.error).child(excess));
            let label = div().flex().justify_between().gap_2().text_xs().text_color(theme.muted).child(label);
            let input = Textarea::new(field).disabled(is_saving);
            div().flex().flex_col().gap_1().child(label.children(excess)).child(input)
        };
        let fields = self.base.is_some().then(|| {
            div()
                .flex()
                .flex_col()
                .gap_3()
                .child(field("Purpose", purpose_excess, &self.purpose))
                .child(field("Notes", notes_excess, &self.notes))
        });
        let waiting = (self.base.is_none() && is_loading).then(|| {
            div().flex().items_center().justify_center().h(rems(12.)).child(loader(16., theme.muted))
        });
        let error = self.error.clone().or(problem.clone().map(|problem| format!("{problem}.").into()));
        let error = error.map(|error| div().text_color(theme.error).child(error));
        let theirs = self.theirs.as_ref().map(|theirs| self.other(theirs, theme, cx));
        let button = |id: &'static str, label: &'static str| Button::new(id).small().label(label);
        let discard = (is_changed && self.theirs.is_none()).then(|| {
            let button = button("discard-notes", "Discard changes").ghost().disabled(is_saving);
            button.on_click(cx.listener(|this, _, window, cx| this.discard(window, cx)))
        });
        let close = button("close-notes", "Close").outline();
        let close = close.on_click(cx.listener(|this, _, window, cx| this.close(window, cx)));
        let main = match self.base {
            Some(_) => {
                let is_right = is_changed && (purpose_excess, notes_excess) == (0, 0);
                let can_save = is_right && self.work.is_none() && self.theirs.is_none() && problem.is_none();
                let save = button("save-notes", "Save").primary();
                save.disabled(!can_save).on_click(cx.listener(|this, _, window, cx| this.save(window, cx)))
            }
            None => {
                let again = button("read-notes", "Try again").primary().disabled(is_loading);
                again.on_click(cx.listener(|this, _, window, cx| this.load(window, cx)))
            }
        };
        let saving = is_saving.then(|| {
            let sign = beside_text().child(loader(12., theme.accent));
            div().flex().gap_2().text_color(theme.muted).child(sign).child("Saving…")
        });
        div()
            .flex()
            .flex_col()
            .gap_3()
            .pt_2()
            .text_sm()
            .text_color(theme.text)
            .child(
                "All agents read both before each answer, from your next message on. A long text \
                 makes each answer cost more.",
            )
            .children(waiting)
            .children(fields)
            .children(theirs)
            // The buttons stay where they are when this comes.
            .child(div().min_h(rems(1.25)).children(saving).children(error))
            .child(
                div()
                    .flex()
                    .flex_wrap()
                    .items_center()
                    .justify_end()
                    .gap_2()
                    .children(discard)
                    .child(close)
                    .child(main),
            )
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{gateway::Refusal, groups::rooms, random};
    use anyhow::Result;
    use futures::executor::block_on;
    use proptest::prelude::*;
    use std::cell::RefCell;

    /// A Hermes with one group, in which others can save at certain times.
    #[derive(Default)]
    struct Fake {
        events: RefCell<Vec<Value>>,
        asked: RefCell<Vec<(String, Value)>>,
        /// Somebody saves this between the look and the save.
        between: RefCell<Option<Texts>>,
        /// The answer to the next save is lost.
        is_lost: RefCell<bool>,
        refuses: bool,
    }

    impl Fake {
        fn new(texts: &Texts) -> Self {
            let fake = Self::default();
            fake.put("first", texts);
            fake
        }

        fn put(&self, id: &str, texts: &Texts) -> Value {
            let mut events = self.events.borrow_mut();
            let payload = json!({"purpose": texts.purpose, "notes": texts.notes, "routing": "lead"});
            let event = json!({"seq": events.len() + 1, "event_id": id, "kind": KIND, "payload": payload});
            events.push(event.clone());
            event
        }

        fn now(&self) -> Texts {
            Texts::parse(&self.events.borrow().last().unwrap()["payload"]).unwrap()
        }

        fn saves(&self) -> Vec<Value> {
            let asked = self.asked.borrow();
            let saves = asked.iter().filter(|(method, _)| method == "groups.context");
            saves.map(|(_, params)| params.clone()).collect()
        }
    }

    impl Calls for Fake {
        async fn call(&self, method: &str, params: Value) -> Result<Value> {
            self.asked.borrow_mut().push((method.to_owned(), params.clone()));
            let count = self.events.borrow().len();
            match method {
                "groups.state" => {
                    let context = self.events.borrow()[count - 1]["payload"].clone();
                    Ok(json!({"room": {"latest_seq": count}, "context": context}))
                }
                "groups.log" => {
                    let since = params["since_seq"].as_u64().unwrap() as usize;
                    let end = count.min(since + params["limit"].as_u64().unwrap() as usize);
                    Ok(json!({"events": self.events.borrow()[since..end]}))
                }
                _ => {
                    if self.refuses {
                        let data = Value::Null;
                        return Err(Refusal { code: 4001, message: "invalid_params".into(), data }.into());
                    }
                    if let Some(texts) = self.between.take() {
                        self.put("between", &texts);
                    }
                    let id = params["event_id"].as_str().unwrap();
                    let old = self.events.borrow().iter().find(|event| event["event_id"] == id).cloned();
                    let event = old.unwrap_or_else(|| self.put(id, &Texts::parse(&params).unwrap()));
                    match self.is_lost.replace(false) {
                        true => Err(anyhow!("The connection to Hermes was lost.")),
                        false => Ok(json!({"context": event["payload"], "event": event})),
                    }
                }
            }
        }
    }

    fn texts(purpose: &str, notes: &str) -> Texts {
        Texts::new(purpose, notes)
    }

    fn try_save(fake: &Fake, base: &Texts, mine: &Texts, sent: &mut Sent) -> Result<Saved, Failure> {
        block_on(save(fake, &rooms::tests::room().key, base, mine, sent))
    }

    #[test]
    fn saves_without_touching_who_answers() {
        let (base, mine) = (texts("Trip", "Old"), texts("Trip", "New"));
        let fake = Fake::new(&base);
        let result = try_save(&fake, &base, &mine, &mut None);
        assert!(matches!(result, Ok(Saved::Done(Some(event))) if event["seq"] == 2));
        assert_eq!(fake.now(), mine);
        let mut names = fake.saves()[0].as_object().unwrap().keys().cloned().collect::<Vec<_>>();
        names.sort();
        assert_eq!(names, ["event_id", "notes", "profile", "purpose", "room_id"]);
        // Somebody else had the same thought.
        assert!(matches!(try_save(&fake, &base, &mine, &mut None), Ok(Saved::Done(None))));
        assert_eq!(fake.saves().len(), 1);
    }

    #[test]
    fn never_overwrites_silently() {
        let (base, mine, theirs) = (texts("Trip", "Old"), texts("Trip", "Mine"), texts("Trip", "Theirs"));
        let fake = Fake::new(&theirs);
        let result = try_save(&fake, &base, &mine, &mut None);
        assert!(matches!(result, Ok(Saved::Differs(it)) if it == theirs));
        assert!(fake.saves().is_empty());
        // What only they changed stays.
        let fake = Fake::new(&texts("Their trip", "Old"));
        assert!(matches!(try_save(&fake, &base, &mine, &mut None), Ok(Saved::Done(Some(_)))));
        assert_eq!(fake.now(), texts("Their trip", "Mine"));
        // They save between the look and the save.
        let fake = Fake::new(&base);
        fake.between.replace(Some(theirs.clone()));
        let result = try_save(&fake, &base, &mine, &mut None);
        assert!(matches!(result, Ok(Saved::Replaced(it)) if it == theirs));
        assert_eq!(fake.now(), mine);
    }

    #[test]
    fn looks_after_a_lost_answer() {
        let (base, mine) = (texts("", "Old"), texts("", "Mine"));
        let fake = Fake::new(&base);
        let mut sent = None;
        fake.is_lost.replace(true);
        assert!(matches!(try_save(&fake, &base, &mine, &mut sent), Err(Failure::Unclear)));
        assert!(sent.is_some());
        assert!(matches!(try_save(&fake, &base, &mine, &mut sent.clone()), Ok(Saved::Done(None))));
        assert_eq!(fake.saves().len(), 1, "it had arrived");
        // Somebody took it back since. The same event would do nothing, so the user has to choose.
        fake.put("back", &base);
        assert!(matches!(try_save(&fake, &base, &mine, &mut sent), Ok(Saved::Differs(_))));
        assert!(sent.is_none());
        assert!(matches!(try_save(&fake, &base, &mine, &mut sent), Ok(Saved::Done(Some(_)))));
        assert_eq!(fake.now(), mine);
    }

    #[test]
    fn a_refusal_changes_nothing() {
        let base = texts("", "Old");
        let fake = Fake { refuses: true, ..Fake::new(&base) };
        let mut sent = None;
        let result = try_save(&fake, &base, &texts("", "Mine"), &mut sent);
        assert!(matches!(result, Err(Failure::Refused(_))) && sent.is_none() && fake.now() == base);
        assert!(Texts::parse(&json!({"routing": "auto"})).is_none(), "they aren't empty, but missing");
        assert!(has_notes(&json!({"methods": ["groups.context"]})) && !has_notes(&json!({"methods": []})));
    }

    #[test]
    fn only_words_that_hermes_lacks_are_lost() {
        let (base, mine, other) = (texts("Trip", "Old"), texts("Trip", "Mine"), texts("Trip", "Theirs"));
        assert!(!differs(None, None, &texts("", "")), "nothing was read yet");
        assert!(!differs(Some(&base), None, &base) && differs(Some(&base), None, &mine));
        assert!(!differs(Some(&base), None, &texts(" Trip", "Old\n")), "Hermes keeps it like this");
        let theirs = |is_replaced| Theirs { texts: other.clone(), is_replaced };
        assert!(differs(Some(&base), Some(&theirs(false)), &mine));
        assert!(!differs(Some(&base), Some(&theirs(false)), &other), "the user wrote the same since");
        // The words of the user are saved, and only theirs were replaced.
        assert!(!differs(Some(&mine), Some(&theirs(true)), &mine));
        assert!(differs(Some(&mine), Some(&theirs(true)), &base));
    }

    #[test]
    fn notes_go_only_with_the_last_machine_of_a_group() {
        let [home, server, other] = ["home", "server", "other"].map(SharedString::from);
        assert!(is_last(&home, &home, [&home].into_iter()));
        assert!(!is_last(&home, &home, [&home, &server].into_iter()), "the other one leads to it too");
        assert!(!is_last(&other, &home, [&home].into_iter()));
        assert!(is_last(&home, &home, [].into_iter()) && !is_last(&other, &home, [].into_iter()));
    }

    #[test]
    fn counts_what_is_too_long() {
        assert_eq!(texts(&"é".repeat(500), &"é".repeat(2048)).excess(), (0, 0));
        assert_eq!(texts(&"é".repeat(501), &"é".repeat(2050)).excess(), (1, 2));
        assert_eq!(
            texts(" a \n  b ", "\r\n a\r\nb \n"),
            Texts { purpose: "a b".into(), notes: "a\nb".into() }
        );
        let words = [0, 1, 68_804].map(|excess| too_long(excess).unwrap_or_default());
        assert_eq!(words, ["", "Too long by 1 letter", "Too long by 68,804 letters"]);
    }

    proptest! {
        #[test]
        fn what_is_left_fits(text in random::text(&["é", "🙂"]), most in 0..20_usize) {
            let excess = excess(&text, most, char::len_utf8);
            let kept = text.chars().count() - excess;
            prop_assert!(text.chars().take(kept).map(char::len_utf8).sum::<usize>() <= most);
            prop_assert!(excess == 0 || text.chars().take(kept + 1).map(char::len_utf8).sum::<usize>() > most);
        }
    }
}
