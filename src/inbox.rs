//! The inbox: the results of routines, which Hermes calls cron jobs.

pub mod announce;
pub mod mail;

use self::{
    announce::Heard,
    mail::{Changed, Item, Pace, Reads},
};
use crate::{
    ago::{ago, now},
    chat::{ChatKey, ChatRef},
    gateway::{Gateway, Refusal},
    origin::{self, OriginWidths},
    sidebar::Sidebar,
    theme::{BAR_HEIGHT, Theme, title_tooltip},
    tiles::{DragLabel, Dragged},
};
use anyhow::Error;
use gpui::{
    Context, Div, ElementId, Entity, EventEmitter, FontWeight, Rems, SharedString, Task,
    UniformListScrollHandle, Window, div, prelude::*, rems, uniform_list,
};
use gpui_kit::component::{
    IconName, Sizable,
    button::{Button, ButtonVariants},
};
use serde_json::{Value, json};
use std::{
    collections::HashSet,
    ops::Range,
    sync::Arc,
    time::{Duration, Instant},
};

/// Hermes looks at no more than this many runs of a profile, and counts the unread ones among them.
const LIMIT: usize = 200;

/// A run changes a few times in a row when it ends.
const UPDATE_DELAY: Duration = Duration::from_secs(1);

/// Each row has two lines.
const ROW_HEIGHT: Rems = rems(3.);

/// How often the times are drawn again.
const TICK: Duration = Duration::from_secs(30);

pub enum InboxEvent {
    Open(ChatRef),
    /// The user wants everything to be tried again now.
    Refresh,
    /// Results that weren't there before.
    Arrived(Vec<Item>),
}

/// What a profile has.
struct Mailbox {
    profile: SharedString,
    items: Vec<Item>,
    /// Why the last question failed. The items are older then.
    error: Option<SharedString>,
    /// The user waits for the answer.
    is_loading: bool,
    /// Hermes is being asked, or was a short while ago.
    is_asking: bool,
    /// Something changed since then.
    is_outdated: bool,
    pace: Pace,
    heard: Heard,
    asking: Task<()>,
}

impl Mailbox {
    fn new(profile: SharedString) -> Self {
        Self {
            profile,
            items: Vec::new(),
            error: None,
            is_loading: false,
            is_asking: false,
            is_outdated: false,
            pace: Pace::default(),
            heard: Heard::default(),
            asking: Task::ready(()),
        }
    }
}

struct Machine {
    id: SharedString,
    name: SharedString,
    /// There is none while the machine isn't connected.
    gateway: Option<Arc<Gateway>>,
    /// Whether its Hermes has an inbox, once that is known.
    has_inbox: Option<bool>,
    /// Those of the profiles that are shown.
    boxes: Vec<Mailbox>,
}

pub struct Inbox {
    /// It knows how wide the list is.
    sidebar: Entity<Sidebar>,
    machines: Vec<Machine>,
    /// The items of all profiles, the newest first.
    rows: Vec<Item>,
    reads: Reads,
    selected: Option<ChatKey>,
    /// Items that the user opened or that ended in view, until the user sees them.
    unseen: HashSet<ChatKey>,
    /// What didn't work, which is said below the list.
    notice: Option<SharedString>,
    scroll: UniformListScrollHandle,
}

impl Inbox {
    pub fn new(sidebar: Entity<Sidebar>, cx: &mut Context<Self>) -> Self {
        cx.spawn(async move |this, cx| {
            loop {
                cx.background_executor().timer(TICK).await;
                if this.update(cx, |_, cx| cx.notify()).is_err() {
                    return;
                }
            }
        })
        .detach();
        Self {
            sidebar,
            machines: Vec::new(),
            rows: Vec::new(),
            reads: Reads::default(),
            selected: None,
            unseen: HashSet::new(),
            notice: None,
            scroll: UniformListScrollHandle::new(),
        }
    }

    /// Whether any Hermes that is connected has an inbox. If the inbox `is_open`, it stays while a connection
    /// is lost.
    pub fn is_available(&self, is_open: bool) -> bool {
        let has_inbox = |machine: &Machine| machine.has_inbox == Some(true);
        self.machines.iter().any(|it| has_inbox(it) && (is_open || it.gateway.is_some()))
    }

    /// How many items have the dot for that in the list.
    pub fn unread(&self) -> usize {
        self.rows.iter().filter(|item| Sidebar::has_dot(item.status(), item.is_unread)).count()
    }

    /// Whether the user waits for the items of any profile.
    pub fn is_loading(&self) -> bool {
        self.machines.iter().flat_map(|machine| &machine.boxes).any(|mailbox| mailbox.is_loading)
    }

    pub fn is_unread(&self, key: &ChatKey) -> bool {
        self.rows.iter().any(|item| item.key == *key && item.is_unread)
    }

    /// Whether the Hermes of a machine is known to have an inbox.
    pub fn is_on(&self, id: &SharedString) -> bool {
        self.machines.iter().any(|machine| machine.id == *id && machine.has_inbox == Some(true))
    }

    fn machine(&mut self, id: &SharedString) -> Option<&mut Machine> {
        self.machines.iter_mut().find(|machine| machine.id == *id)
    }

    fn mailbox(&mut self, id: &SharedString, profile: &SharedString) -> Option<&mut Mailbox> {
        self.machine(id)?.boxes.iter_mut().find(|mailbox| mailbox.profile == *profile)
    }

    fn known_machine(&mut self, id: &SharedString) -> &mut Machine {
        let index = self.machines.iter().position(|machine| machine.id == *id).unwrap_or_else(|| {
            let (id, name) = (id.clone(), SharedString::default());
            self.machines.push(Machine { id, name, gateway: None, has_inbox: None, boxes: Vec::new() });
            self.machines.len() - 1
        });
        &mut self.machines[index]
    }

    /// Takes over the machines and their profiles that are shown, and asks for those that are new.
    pub fn set_profiles(
        &mut self,
        shown: Vec<(SharedString, SharedString, Vec<SharedString>)>,
        cx: &mut Context<Self>,
    ) {
        let mut has_changed = false;
        for machine in &mut self.machines {
            if !shown.iter().any(|(id, ..)| *id == machine.id) && !machine.boxes.is_empty() {
                machine.boxes.clear();
                has_changed = true;
            }
        }
        for (id, name, profiles) in shown {
            let machine = self.known_machine(&id);
            has_changed |= machine.name != name;
            machine.name = name;
            let old = machine.boxes.len();
            machine.boxes.retain(|mailbox| profiles.contains(&mailbox.profile));
            has_changed |= machine.boxes.len() != old;
            let is_new = |profile: &SharedString| !machine.boxes.iter().any(|it| it.profile == *profile);
            let new: Vec<_> = profiles.into_iter().filter(is_new).collect();
            machine.boxes.extend(new.iter().cloned().map(Mailbox::new));
            for profile in new {
                self.load(&id, &profile, cx);
            }
        }
        if has_changed {
            self.arrange(cx);
        }
    }

    /// Takes over the connection to a machine, or that there is none.
    pub fn set_gateway(&mut self, id: &SharedString, gateway: Option<Arc<Gateway>>, cx: &mut Context<Self>) {
        let machine = self.known_machine(id);
        machine.gateway = gateway;
        for mailbox in &mut machine.boxes {
            mailbox.asking = Task::ready(());
            (mailbox.is_asking, mailbox.is_loading) = (false, false);
        }
        self.load_machine(id, cx);
        cx.notify();
    }

    pub fn remove_machine(&mut self, id: &SharedString, cx: &mut Context<Self>) {
        self.machines.retain(|machine| machine.id != *id);
        self.arrange(cx);
    }

    /// Marks the active chat.
    pub fn select(&mut self, key: Option<ChatKey>, cx: &mut Context<Self>) {
        if self.selected != key {
            self.selected = key;
            cx.notify();
        }
    }

    fn refresh(&mut self, cx: &mut Context<Self>) {
        self.notice = None;
        let ids: Vec<_> = self.machines.iter().map(|machine| machine.id.clone()).collect();
        ids.iter().for_each(|id| self.load_machine(id, cx));
        cx.emit(InboxEvent::Refresh);
        cx.notify();
    }

    fn load_machine(&mut self, id: &SharedString, cx: &mut Context<Self>) {
        let boxes = self.machine(id).map(|machine| &machine.boxes).into_iter().flatten();
        let profiles: Vec<_> = boxes.map(|mailbox| mailbox.profile.clone()).collect();
        profiles.iter().for_each(|profile| self.load(id, profile, cx));
    }

    /// Asks for the items of a profile now.
    fn load(&mut self, id: &SharedString, profile: &SharedString, cx: &mut Context<Self>) {
        if self.ask(id, profile, Duration::ZERO, cx)
            && let Some(mailbox) = self.mailbox(id, profile)
        {
            mailbox.is_loading = true;
            mailbox.pace = Pace::default();
            cx.notify();
        }
    }

    /// Hermes says that chats of a machine changed, and maybe which.
    pub fn update_soon(&mut self, id: &SharedString, payload: &Value, cx: &mut Context<Self>) {
        let Some(machine) = self.machines.iter().find(|machine| machine.id == *id) else { return };
        if machine.has_inbox == Some(false) {
            return;
        }
        let sidebar = self.sidebar.read(cx);
        // A run is never among the chats, unless the user went on with it.
        let changed = mail::changed(payload, |profile, session| {
            let key = ChatKey {
                machine: id.clone(),
                profile: profile.to_owned().into(),
                id: session.to_owned().into(),
            };
            self.rows.iter().any(|item| item.key == key) || sidebar.updated_at(&key).is_none()
        });
        let profiles = machine.boxes.iter().map(|mailbox| mailbox.profile.clone());
        let profiles: Vec<_> = match changed {
            Changed::All => profiles.collect(),
            Changed::Only(only) => profiles.filter(|profile| only.contains(profile)).collect(),
        };
        for profile in profiles {
            match self.mailbox(id, &profile) {
                Some(mailbox) if mailbox.is_asking => mailbox.is_outdated = true,
                _ => _ = self.ask(id, &profile, UPDATE_DELAY, cx),
            }
        }
    }

    /// Asks for the items of a profile after a while, and again for as long as they change or if that failed.
    /// Returns whether there is a connection.
    fn ask(
        &mut self,
        id: &SharedString,
        profile: &SharedString,
        delay: Duration,
        cx: &mut Context<Self>,
    ) -> bool {
        let Some(gateway) = self.machine(id).and_then(|machine| machine.gateway.clone()) else {
            return false;
        };
        let Some(mailbox) = self.mailbox(id, profile) else { return false };
        mailbox.is_asking = true;
        let (id, profile) = (id.clone(), profile.clone());
        mailbox.asking = cx.spawn(async move |this, cx| {
            if !delay.is_zero() {
                cx.background_executor().timer(delay).await;
            }
            loop {
                let start = this.update(cx, |this, _| {
                    if let Some(mailbox) = this.mailbox(&id, &profile) {
                        (mailbox.is_asking, mailbox.is_outdated) = (true, false);
                    }
                });
                if start.is_err() {
                    return;
                }
                let asked_at = Instant::now();
                let params = json!({"profile": profile, "limit": LIMIT});
                let answer = gateway.call("inbox.list", params).await;
                let answered = this.update(cx, |this, cx| this.answered(&id, &profile, answer, asked_at, cx));
                let Ok(Some(pause)) = answered else { return };
                cx.background_executor().timer(pause).await;
                let wait = this.update(cx, |this, _| {
                    let mailbox = this.mailbox(&id, &profile)?;
                    // While it waits for a retry, a change is a reason to ask at once, which ends this task.
                    mailbox.is_asking = mailbox.is_outdated;
                    if mailbox.is_outdated { Some(Duration::ZERO) } else { mailbox.pace.retry }
                });
                let Ok(Some(wait)) = wait else { return };
                if !wait.is_zero() {
                    cx.background_executor().timer(wait).await;
                }
            }
        });
        true
    }

    /// Takes over the items of a profile, or why there are none. Returns for how long not to ask again.
    fn answered(
        &mut self,
        id: &SharedString,
        profile: &SharedString,
        answer: Result<Value, Error>,
        asked_at: Instant,
        cx: &mut Context<Self>,
    ) -> Option<Duration> {
        let machine = self.machines.iter_mut().find(|machine| machine.id == *id)?;
        let mailbox = machine.boxes.iter_mut().find(|it| it.profile == *profile)?;
        mailbox.is_loading = false;
        mailbox.error = None;
        let mut watched = Vec::new();
        let mut new = Vec::new();
        match answer {
            Ok(answer) => {
                machine.has_inbox = Some(true);
                let mut items = mail::parse(id, profile, &answer);
                self.reads.correct(id, profile, &mut items, asked_at);
                mailbox.pace.answered(mailbox.items != items);
                watched = mail::just_finished(&mailbox.items, &items);
                new = mailbox.heard.take(&items);
                mailbox.items = items;
            }
            Err(error) => {
                let refusal = error.downcast_ref::<Refusal>();
                mailbox.pace.failed(can_pass(refusal));
                if refusal.is_some_and(Refusal::is_unknown_method) {
                    machine.has_inbox = Some(false);
                    mailbox.items.clear();
                } else if refusal.is_some_and(is_not_served) {
                    // The profile has no inbox here, which says nothing about the others.
                    mailbox.items.clear();
                } else {
                    // Who refuses it knows it. If all profiles fail, the user should learn why.
                    if refusal.is_some() {
                        machine.has_inbox.get_or_insert(true);
                    }
                    mailbox.error = Some(reason(&error).into());
                }
            }
        }
        let pause = mailbox.pace.pause;
        self.arrange(cx);
        self.unseen.extend(watched);
        self.read_seen(cx);
        if !new.is_empty() {
            cx.emit(InboxEvent::Arrived(new));
        }
        Some(pause)
    }

    /// Puts the items of all profiles into one list.
    fn arrange(&mut self, cx: &mut Context<Self>) {
        let boxes = self.machines.iter().flat_map(|machine| &machine.boxes);
        self.rows = mail::merge(boxes.map(|mailbox| &mailbox.items[..]));
        cx.notify();
    }

    fn set_unread(&mut self, key: &ChatKey, is_unread: bool, cx: &mut Context<Self>) {
        if let Some(mailbox) = self.mailbox(&key.machine, &key.profile) {
            mailbox.items.iter_mut().filter(|it| it.key == *key).for_each(|it| it.is_unread = is_unread);
            self.arrange(cx);
        }
    }

    /// The list of chats told Hermes that one of them is read, or unread. It can be a run that the user went on with.
    pub fn marked(&mut self, key: &ChatKey, is_unread: bool, cx: &mut Context<Self>) {
        if self.rows.iter().any(|item| item.key == *key) {
            match is_unread {
                true => self.reads.unread(key),
                false => self.reads.known(key, Instant::now()),
            }
            self.set_unread(key, is_unread, cx);
        }
    }

    /// Marks an item as read that the user opens, as soon as it is there.
    pub fn read_item(&mut self, key: &ChatKey) {
        self.unseen.insert(key.clone());
    }

    /// Marks the items as read that the user sees by now.
    pub fn read_seen(&mut self, cx: &mut Context<Self>) {
        let sidebar = self.sidebar.read(cx);
        self.unseen.retain(|key| sidebar.is_in_view(key));
        let seen: Vec<_> = self.unseen.extract_if(|key| sidebar.is_on_screen(key)).collect();
        // Hermes learns it from the list of chats if the item is there too.
        let (listed, others) = seen.into_iter().partition::<Vec<_>, _>(|key| sidebar.is_telling(key));
        listed.iter().for_each(|key| self.set_unread(key, false, cx));
        others.iter().for_each(|key| self.tell_read(key, cx));
    }

    /// Tells Hermes that an item is read.
    fn tell_read(&mut self, key: &ChatKey, cx: &mut Context<Self>) {
        let Some(item) = self.rows.iter().find(|item| item.key == *key && item.is_unread) else { return };
        let name = item.name.clone();
        let Some(gateway) = self.machine(&key.machine).and_then(|machine| machine.gateway.clone()) else {
            return;
        };
        if !self.reads.start(key) {
            return;
        }
        self.notice = None;
        self.set_unread(key, false, cx);
        let key = key.clone();
        cx.spawn(async move |this, cx| {
            let params = json!({"profile": key.profile, "session_id": key.id, "read": true});
            let answer = gateway.call("inbox.read", params).await;
            this.update(cx, |this, cx| {
                let Err(error) = answer else { return this.reads.known(&key, Instant::now()) };
                this.reads.unread(&key);
                this.set_unread(&key, true, cx);
                this.notice = Some(format!("Couldn't mark “{name}” as read. {}", reason(&error)).into());
                // It may have changed meanwhile, or be gone.
                this.ask(&key.machine, &key.profile, UPDATE_DELAY, cx);
            })
            .ok();
        })
        .detach();
    }

    /// Why some of the items are missing or old, a line for each reason.
    fn problems(&self, has_machines: bool) -> Vec<String> {
        let mut problems = Vec::new();
        for machine in self.machines.iter().filter(|machine| machine.has_inbox == Some(true)) {
            let of_machine = |text: String| match has_machines {
                true => format!("{}: {text}", machine.name),
                false => text,
            };
            if machine.gateway.is_none() {
                problems
                    .push(of_machine("Not connected. New results come when the connection is back.".into()));
                continue;
            }
            let mut reasons: Vec<(&SharedString, Vec<&str>)> = Vec::new();
            for mailbox in &machine.boxes {
                let Some(error) = &mailbox.error else { continue };
                match reasons.iter_mut().find(|(reason, _)| *reason == error) {
                    Some((_, profiles)) => profiles.push(&mailbox.profile),
                    None => reasons.push((error, vec![&mailbox.profile])),
                }
            }
            problems.extend(reasons.into_iter().map(|(reason, profiles)| {
                of_machine(format!("Couldn't read the results of {}. {reason}", profiles.join(", ")))
            }));
        }
        problems
    }

    fn header(&self, theme: Theme, cx: &mut Context<Self>) -> Div {
        let mut boxes = self.machines.iter().flat_map(|machine| &machine.boxes);
        let status = match (boxes.any(|mailbox| mailbox.is_loading), self.rows.len()) {
            (true, _) => "Loading…".to_owned(),
            (false, 0) => String::new(),
            (false, count) => count.to_string(),
        };
        let refresh = Button::new("refresh").ghost().small().icon(IconName::RefreshCw).tooltip("Refresh");
        div()
            .flex()
            .flex_none()
            .items_center()
            .gap_1()
            .pl_4()
            .pr_2()
            .h(BAR_HEIGHT)
            .child(div().font_weight(FontWeight::SEMIBOLD).child("Inbox"))
            .child(div().flex_1().min_w_0().truncate().pl_1().text_xs().text_color(theme.muted).child(status))
            .child(refresh.on_click(cx.listener(|this, _, _, cx| this.refresh(cx))))
    }

    fn row(
        &self,
        index: usize,
        item: &Item,
        widths: OriginWidths,
        is_narrow: bool,
        theme: Theme,
        cx: &mut Context<Self>,
    ) -> impl IntoElement + use<> {
        let machines = self.sidebar.read(cx).has_machines().then_some(&self.machines);
        let machine = machines.into_iter().flatten().find(|machine| machine.id == item.key.machine);
        let machine = machine.map(|machine| machine.name.clone());
        let title = origin::full_title(&item.name, machine.as_ref(), &item.key.profile, is_narrow);
        let preview = match (item.preview.is_empty(), item.is_running) {
            (false, _) => item.preview.clone(),
            (true, true) => "Still running".into(),
            (true, false) => "Finished without an answer".into(),
        };
        let tooltip = format!("{title}\n{preview}").into();
        let chat = item.chat();
        let label = item.name.clone();
        let time = div().flex().flex_none().justify_end().min_w(rems(1.875)).text_xs();
        let time = match item.is_running {
            true => time.text_color(theme.accent).child("Working"),
            false => time
                .text_color(theme.muted)
                .children((item.delivered_at > 0.).then(|| ago(item.delivered_at, now()))),
        };
        let texts = div()
            .flex_1()
            .min_w_0()
            .child(div().truncate().line_height(rems(1.25)).child(item.name.clone()))
            .child(div().truncate().text_xs().line_height(rems(1.)).text_color(theme.muted).child(preview));
        let content = div()
            // The tooltip belongs to the item, and must go when another one moves here.
            .id(ElementId::Name(item.key.id.clone()))
            .tooltip(title_tooltip(tooltip))
            .size_full()
            .flex()
            .items_center()
            .gap_2()
            .child(Sidebar::mark(item.status(), item.is_unread, theme))
            .child(widths.draw(machine, &item.key.profile, item.hue, is_narrow, theme))
            .child(texts)
            .child(time);
        let is_selected = self.selected.as_ref() == Some(&item.key);
        div()
            .id(index)
            .h(ROW_HEIGHT)
            .w_full()
            .px_2()
            .cursor_pointer()
            .on_drag(Dragged::Chat(chat.clone()), move |_, _, _, cx| {
                let label = label.clone();
                cx.new(|_| DragLabel(label))
            })
            .on_click(cx.listener(move |this, _, _, cx| {
                this.read_item(&chat.key);
                cx.emit(InboxEvent::Open(chat.clone()));
            }))
            .child(
                div()
                    // Without an id, GPUI doesn't draw again when the pointer enters or leaves.
                    .id("row")
                    .size_full()
                    .px_2()
                    .rounded_md()
                    .map(|row| match is_selected {
                        true => row.bg(theme.accent.opacity(0.14)),
                        false => row.hover(|style| style.bg(theme.hover)),
                    })
                    .child(content),
            )
    }

    /// The message below the list.
    fn notice(&self, theme: Theme, cx: &mut Context<Self>) -> Option<Div> {
        let text = self.notice.clone()?;
        let close = Button::new("close-notice").small().outline().label("OK");
        let close = close.on_click(cx.listener(|this, _, _, cx| {
            this.notice = None;
            cx.notify();
        }));
        let notice = div().flex().flex_none().flex_col().gap_2().px_4().py_3().border_t_1();
        let text = div().line_clamp(4).text_ellipsis().text_color(theme.error).child(text);
        let notice = notice.border_color(theme.border).text_xs().child(text);
        Some(notice.child(div().flex().justify_end().child(close)))
    }
}

impl EventEmitter<InboxEvent> for Inbox {}

impl Render for Inbox {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let theme = Theme::of(cx);
        let sidebar = self.sidebar.read(cx);
        let (width, has_machines) = (sidebar.chosen_width(), sidebar.has_machines());
        let is_narrow = origin::is_narrow(width, cx);
        let machines = self.machines.iter().filter(|it| it.boxes.iter().any(|it| !it.items.is_empty()));
        let machines = has_machines.then(|| machines.map(|machine| &machine.name));
        let boxes = self.machines.iter().flat_map(|machine| &machine.boxes);
        let profiles = boxes.clone().filter(|it| !it.items.is_empty()).map(|it| &it.profile);
        let widths = OriginWidths::new(machines, profiles, width, window);
        let problems = self.problems(has_machines);
        let is_loading = boxes.clone().any(|mailbox| mailbox.is_loading);
        let is_empty = self.rows.is_empty() && problems.is_empty() && !is_loading;
        let nothing = is_empty.then(|| {
            let text = match self.sidebar.read(cx).hides_profiles() {
                true => "No results in the profiles shown",
                false => "No results yet",
            };
            let about = "What your routines send to the inbox comes here.";
            let nothing = div().flex().flex_none().flex_col().gap_1().px_4().py_2().text_color(theme.muted);
            nothing.child(text).child(div().text_xs().child(about))
        });
        let problems = problems
            .into_iter()
            .map(|problem| div().flex_none().px_4().pb_2().text_xs().text_color(theme.error).child(problem));
        let rows = uniform_list(
            "inbox",
            self.rows.len(),
            cx.processor(move |this, range: Range<usize>, _, cx| {
                let rows = range.filter_map(|index| Some((index, this.rows.get(index)?)));
                rows.map(|(index, item)| this.row(index, item, widths, is_narrow, theme, cx))
                    .collect::<Vec<_>>()
            }),
        );
        div()
            .flex()
            .flex_col()
            .size_full()
            .bg(theme.panel)
            .child(self.header(theme, cx))
            .children(problems)
            .children(nothing)
            .child(rows.track_scroll(&self.scroll).flex_1().min_h_0().pb_2())
            .children(self.notice(theme, cx))
    }
}

/// Whether this Hermes doesn't run the profile at all.
fn is_not_served(refusal: &Refusal) -> bool {
    refusal.message == "profile_mismatch"
}

/// Whether the same question may have an answer later. There is no refusal if Hermes didn't answer.
fn can_pass(refusal: Option<&Refusal>) -> bool {
    refusal.is_none_or(|refusal| {
        let is_final = matches!(refusal.message.as_str(), "permission_denied" | "invalid_params");
        !is_final && !is_not_served(refusal) && !refusal.is_unknown_method()
    })
}

/// Why a call failed, in plain words.
fn reason(error: &Error) -> String {
    match error.downcast_ref::<Refusal>().map(|refusal| refusal.message.as_str()) {
        Some("not_found") => "Hermes doesn't have it any more.".into(),
        Some("permission_denied") => "This login may not do that.".into(),
        Some("runtime_draining") => "Hermes isn't ready. Try again later.".into(),
        Some("storage_unavailable") => "Hermes can't reach its database. Try again later.".into(),
        Some(other) => format!("Hermes says: {other}"),
        None => error.to_string(),
    }
}

#[cfg(test)]
mod tests {
    use super::{can_pass, reason};
    use crate::gateway::Refusal;
    use serde_json::Value;

    #[test]
    fn says_why_a_call_failed() {
        let refusal = |message: &str| Refusal { code: 4001, message: message.into(), data: Value::Null };
        assert_eq!(reason(&refusal("not_found").into()), "Hermes doesn't have it any more.");
        assert_eq!(reason(&refusal("runtime_draining").into()), "Hermes isn't ready. Try again later.");
        assert_eq!(reason(&refusal("odd").into()), "Hermes says: odd");
        assert_eq!(reason(&anyhow::anyhow!("Hermes doesn't answer.")), "Hermes doesn't answer.");
    }

    #[test]
    fn knows_what_is_worth_another_try() {
        let can_pass = |code, message: &str| {
            can_pass(Some(&Refusal { code, message: message.into(), data: Value::Null }))
        };
        assert!(can_pass(5001, "storage_unavailable") && can_pass(4001, "runtime_draining"));
        assert!(!can_pass(4001, "permission_denied") && !can_pass(4001, "profile_mismatch"));
        assert!(!can_pass(-32601, "unknown method: inbox.list"));
        assert!(super::can_pass(None), "a timeout");
    }
}
