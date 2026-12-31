//! Draws a group. Who says something is told by a name and by letters, and never by a color alone.

use super::{
    NEAR_START, RoomView,
    log::{Item, Kind, Message},
    outbox::Stage,
    state::{Asked, Named, Route, mentioned, mentions},
};
use crate::{
    ago::now,
    attachment::{from_paths, readable_size},
    chat::{
        BELOW, ReplyPart, STATUS, Status, UnsentCard, card,
        cards::{Asking, card_area, card_button, card_buttons, card_parts, card_title},
        chip, code, column, elapsed, failure, remove, reply_text, user_message, visible,
    },
    effect,
    find::Searched,
    groups::rooms::Member,
    lazy::LazyColumn,
    preferences::Preferences,
    theme::{
        Theme, icon_slot, loader, mention_icon, message_box, paperclip_icon, selectable, stop_icon,
        title_tooltip,
    },
    voice::{Dictates, ReadsAloud},
};
use gpui::{
    AnyElement, ClipboardItem, Context, Div, ExternalPaths, FontWeight, HighlightStyle, Rems, SharedString,
    StyleRefinement, WeakEntity, Window, combine_highlights, div, img, prelude::*, rems,
};
use gpui_kit::component::{
    Disableable, Icon, IconName, Selectable, Sizable,
    button::{Button, ButtonVariants},
    message_scroller::MessageScroller,
};
use std::ops::Range;

/// The entries of a room. Like those of a chat, they are drawn again only when they change.
pub struct Messages(pub WeakEntity<RoomView>);

impl Render for Messages {
    fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let theme = Theme::of(cx);
        let Some(room) = self.0.upgrade() else { return div() };
        let scroller = room.read(cx).scroller.clone();
        let scroller = MessageScroller::new("messages", scroller, move |index, _, cx| {
            room.update(cx, |room, cx| room.entry(index, theme, cx))
        })
        .with_row_style(StyleRefinement::default().px_5().pb_0())
        .with_bottom_fade(theme.background);
        div().size_full().child(scroller)
    }
}

/// How large the picture of an agent is.
const PICTURE: Rems = rems(1.5);

/// The picture of an agent: its letters on its color.
fn avatar(member: Option<&Member>, theme: Theme) -> Div {
    let color = member.map_or(theme.muted, |member| theme.tag(member.hue));
    let initials = member.map_or("?".into(), |member| member.initials.clone());
    div()
        .flex()
        .flex_none()
        .items_center()
        .justify_center()
        .size(PICTURE)
        .rounded_md()
        .bg(color.opacity(0.15))
        .text_xs()
        .text_color(color)
        .font_weight(FontWeight::SEMIBOLD)
        .child(initials)
}

/// An agent in a list: its picture, its name, its handle and its machine.
pub(super) fn member_line(member: &Member, machine: Option<SharedString>, theme: Theme) -> Div {
    let handle = format!("@{}", member.handle);
    let name = div().min_w_0().truncate().text_color(theme.text).child(member.name.clone());
    let handle = div().min_w_0().max_w(rems(8.75)).truncate().text_xs().child(handle);
    // Two agents can have the same name, so a long one doesn't push the machine away.
    let machine = machine.map(|machine| {
        div().flex_none().max_w(rems(5.)).truncate().text_xs().text_color(theme.faint).child(machine)
    });
    div()
        .flex()
        .items_center()
        .gap_2()
        .max_w_full()
        .child(avatar(Some(member), theme))
        .child(name)
        .child(handle.text_color(theme.muted))
        .children(machine)
}

/// Only web pages are opened, since what an agent writes here may come from another machine.
fn open_link(url: &str, cx: &mut gpui::App) {
    let is_page = |start: &str| url.get(..start.len()).is_some_and(|it| it.eq_ignore_ascii_case(start));
    if is_page("https://") || is_page("http://") {
        cx.open_url(url);
    }
}

fn line(theme: Theme) -> Div {
    div().flex().items_center().gap_2().px_2().min_h(rems(1.75)).text_xs().text_color(theme.muted)
}

impl RoomView {
    fn name(&self, member: &str) -> SharedString {
        let member = self.author(member);
        member.map_or("An agent".into(), |member| member.called.clone())
    }

    /// The machine that an agent works on.
    fn machine(&self, member: &Member, cx: &gpui::App) -> Option<SharedString> {
        let groups = self.groups.read(cx);
        let name = match &member.peer {
            Some(peer) => {
                groups.name_of_installation(&peer.installation).unwrap_or_else(|| "another machine".into())
            }
            None => groups.name_of(&self.key.machine)?,
        };
        (!name.is_empty()).then_some(name)
    }

    /// The machine of an agent, if the group has several and the name doesn't say it.
    fn machine_of(&self, member: &Member, cx: &gpui::App) -> Option<SharedString> {
        if !self.room.as_ref().is_some_and(|room| room.has_peers()) {
            return None;
        }
        let is_said = |machine: &str| member.name.to_lowercase().contains(&machine.to_lowercase());
        self.machine(member, cx).filter(|machine| !is_said(machine))
    }

    /// Who asks for something, and where that would happen. A name alone doesn't say that for sure, since
    /// agents can choose theirs, and two can have the same.
    fn asker(&self, id: &str, title: String, theme: Theme, cx: &gpui::App) -> Div {
        let member = self.room.as_ref().and_then(|room| room.member(id));
        let machine = member.and_then(|member| self.machine(member, cx));
        let is_said = |handle: &String| member.is_some_and(|member| *member.called == **handle);
        let handle = member.map(|member| format!("@{}", member.handle)).filter(|it| !is_said(it));
        // The machine comes first, so that no long handle can push it away.
        let about = [machine.map(|machine| format!("On {machine}")), handle];
        let about = about.into_iter().flatten().collect::<Vec<_>>().join(" · ");
        let line = |id: &'static str, text: String| {
            div().id(id).max_w_full().truncate().tooltip(title_tooltip(text.clone().into())).child(text)
        };
        let title = line("asked", title).font_weight(FontWeight::SEMIBOLD);
        let about = line("asker", about).text_xs().text_color(theme.muted);
        let texts = div().flex_1().min_w_0().child(title).child(about);
        div().flex().items_start().gap_2().child(avatar(member, theme)).child(texts)
    }

    /// The machine of an agent, if another one in the group has the same name.
    pub(super) fn machine_of_namesake(&self, member: &Member, cx: &gpui::App) -> Option<SharedString> {
        self.machine_of(member, cx).filter(|_| member.called != member.name)
    }

    /// The agents that a message of the user names by their handles, each in its color.
    fn marks(&self, text: &str, theme: Theme) -> Vec<(Range<usize>, HighlightStyle)> {
        let members = self.room.as_ref().map(|room| &room.members[..]).unwrap_or_default();
        let mark = |(range, named)| match named {
            Named::Handle(member) => Some((range, HighlightStyle::color(theme.tag(member.hue)))),
            _ => None,
        };
        mentions(members, text).into_iter().filter_map(mark).collect()
    }

    /// Who says something, above the first of its messages.
    fn speaker(&self, id: &str, key: u64, theme: Theme, cx: &gpui::App) -> AnyElement {
        let member = self.author(id);
        let color = member.map_or(theme.muted, |member| theme.tag(member.hue));
        let name = member.map_or_else(|| self.name(id), |member| member.name.clone());
        let handle = member.map(|member| SharedString::from(format!("@{}", member.handle)));
        let machine = member.and_then(|member| self.machine_of(member, cx));
        let about = [Some(name.clone()), handle.clone(), machine.clone()].into_iter().flatten();
        let about = about.map(|it| it.to_string()).collect::<Vec<_>>().join(" · ");
        div()
            .id(("speaker", key))
            .flex()
            .items_center()
            .gap_2()
            .h(rems(1.5))
            .max_w_full()
            .tooltip(title_tooltip(about.into()))
            .child(div().min_w_0().truncate().font_weight(FontWeight::SEMIBOLD).text_color(color).child(name))
            .children(handle.map(|it| div().min_w_0().truncate().text_xs().text_color(theme.muted).child(it)))
            .children(
                machine.map(|it| div().min_w_0().truncate().text_xs().text_color(theme.faint).child(it)),
            )
            .into_any_element()
    }

    fn message(
        &mut self,
        key: u64,
        is_first: bool,
        message: &Message,
        theme: Theme,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let reply = self.reply(key, &message.text, cx);
        let (parts, heights) = (reply.parts.clone(), reply.heights.clone());
        let block = move |index: usize, window: &mut Window, cx: &mut gpui::App| {
            let ReplyPart::Text { state, colors, drawn, .. } = &parts[index] else {
                return div().into_any_element();
            };
            let text = reply_text(state, colors, drawn, theme, window, cx)
                .on_link_click(|url, _, _, cx| open_link(url, cx));
            // As much as between the paragraphs of one text.
            div().w_full().when(index > 0, |it| it.pt(rems(0.75))).child(text).into_any_element()
        };
        let files: Vec<_> = self.files.update(cx, |files, cx| {
            message.files.iter().map(|file| files.element(file, theme, cx)).collect()
        });
        let tools = message.tools.clone().filter(|_| Preferences::of(cx).shows_steps).map(|tools| {
            let tools = SharedString::from(format!("Used {tools}"));
            let line = div().id(("tools", key)).truncate().text_xs().text_color(theme.muted);
            line.tooltip(title_tooltip(tools.clone())).child(tools)
        });
        let member = self.author(&message.member);
        let picture = match is_first {
            true => avatar(member, theme),
            false => div().flex_none().w(PICTURE),
        };
        let has_text = !message.text.trim().is_empty();
        let content = div()
            .flex_1()
            .min_w_0()
            .flex()
            .flex_col()
            .gap_1()
            .children(is_first.then(|| self.speaker(&message.member, key, theme, cx)))
            .children(has_text.then(|| div().w_full().child(LazyColumn::new(heights, block))))
            .children(files)
            .children(tools);
        div().w_full().flex().items_start().gap_2().child(picture).child(content).into_any_element()
    }

    fn entry(&mut self, index: usize, theme: Theme, cx: &mut Context<Self>) -> AnyElement {
        if index < NEAR_START {
            self.load_older(cx);
        }
        let Some(Item { key, is_first, kind }) = self.items.get(index).cloned() else {
            return div().into_any_element();
        };
        let is_question = matches!(kind, Kind::User { .. });
        let is_answer = matches!(&kind, Kind::Member(message) if !message.text.trim().is_empty());
        let aloud = is_answer.then(|| self.aloud_row(key, cx)).flatten();
        let content = match kind {
            Kind::User { text, files, from } => {
                let is_sent = key != super::log::PENDING;
                let files = self.files.update(cx, |all, cx| {
                    let files = files.iter().map(|file| match is_sent {
                        true => all.element(file, theme, cx),
                        false => {
                            let icon = Icon::new(IconName::File).small().text_color(theme.muted);
                            let size = readable_size(file.size).into();
                            chip(icon, file.name.clone(), Some(size), theme).into_any_element()
                        }
                    });
                    files.collect()
                });
                let hits = self.hits_in(key, theme);
                let marks = combine_highlights(self.marks(&text, theme), hits.all).collect::<Vec<_>>();
                let text = (!text.is_empty()).then(|| {
                    let text = selectable(("message", key), text).highlights(marks);
                    match hits.revealed {
                        Some(range) => text.reveal_range(range),
                        None => text,
                    }
                });
                // What a routine or another app wrote isn't from this user.
                let from = from.map(|from| {
                    let from = div().max_w_full().truncate().pb_1().text_xs().child(from);
                    div().flex().justify_end().text_color(theme.muted).child(from)
                });
                div()
                    .children(from)
                    .child(user_message(files, None, text, None, None, theme))
                    .into_any_element()
            }
            Kind::Member(message) => self.message(key, is_first, &message, theme, cx),
            Kind::Notice(text) => {
                let line = div().id(("notice", key)).min_w_0().truncate().text_xs().text_color(theme.muted);
                let line = line.tooltip(title_tooltip(text.clone())).child(text);
                div().flex().justify_center().child(line).into_any_element()
            }
            Kind::Error(text) => card(theme.error)
                .text_color(theme.error)
                .child(selectable(("error", key), text))
                .into_any_element(),
        };
        let older = self.older_error.as_ref().filter(|_| index == 0).map(|error| {
            let retry = Button::new("retry-older").small().outline().label("Try again");
            let retry = retry.on_click(cx.listener(|this, _, _, cx| {
                this.set_older_error(None, cx);
                this.load_older(cx);
            }));
            failure(format!("The older messages are missing. {error}").into(), retry, theme).mb_3()
        });
        column()
            .group("answer")
            .when(aloud.is_none(), |it| it.pb_3())
            // Each question starts a new part of the talk, and so does each agent, but less so.
            .when(is_question, |it| it.pt_3())
            .children(older)
            .child(content)
            // Below the text, which starts after the picture.
            .children(aloud.map(|aloud| aloud.ml(PICTURE).pl_2()))
            .into_any_element()
    }

    fn retry(&self, cx: &mut Context<Self>) -> Button {
        let button = Button::new("retry").small().outline().label("Try again");
        button.on_click(cx.listener(|this, _, _, cx| this.open(cx)))
    }

    /// What an agent waits for. An answer is never easier to give than in a chat.
    fn question(&mut self, theme: Theme, window: &mut Window, cx: &mut Context<Self>) -> Option<AnyElement> {
        let decision = self.state.decisions.first().filter(|_| self.is_live()).cloned()?;
        let (id, name) = (decision.id(), self.name(&decision.member));
        let is_busy = self.answering.is_some() || self.is_stopping;
        let button = |key: &str, label: &'static str| {
            card_button(SharedString::from(format!("{key}-{id}")), label).disabled(is_busy)
        };
        let answer = |is_allowed: bool| {
            let id = id.clone();
            cx.listener(move |this, _, _, cx| this.answer(&id, is_allowed, cx))
        };
        let more = self.state.decisions.len() - 1;
        let more = (more > 0).then(|| format!("{more} more waiting"));
        let more = more.map(|more| div().max_w_full().text_xs().text_color(theme.muted).child(more));
        let buttons = card_buttons();
        let title = |text: String| self.asker(&decision.member, text, theme, cx);
        let is_known = self.room.as_ref().is_some_and(|room| room.member(&decision.member).is_some());
        let stop =
            || button("stop-work", "Stop").outline().on_click(cx.listener(|this, _, _, cx| this.stop(cx)));
        let (title, content, answers) = match decision.kind {
            Asked::Approval { command, description, facts, can_allow, .. } => {
                let note = match is_known {
                    true => "This can't be allowed in a group, so you can only refuse it here.",
                    false => "This app doesn't know who asks, so you can only refuse it here.",
                };
                let can_allow = can_allow && is_known;
                let allow = can_allow.then(|| button("allow", "Allow once").primary().on_click(answer(true)));
                let deny = button("deny", "Deny").outline().on_click(answer(false));
                let content = div()
                    .when(!description.is_empty(), |it| it.child(visible(&description)))
                    .children(effect::rows(&facts, theme))
                    .when(!command.is_empty(), |it| {
                        let id = SharedString::from(format!("command-{id}"));
                        it.child(code(id, visible(&command), theme, cx))
                    });
                let answers = card_parts()
                    .when(!can_allow, |it| it.child(div().text_xs().text_color(theme.muted).child(note)))
                    .child(buttons.children(allow).child(deny).children(more));
                (title(format!("{name} asks for permission")), content, answers)
            }
            // Hermes names no single agent if it couldn't start any.
            Asked::Retry if !is_known => {
                let text = "Hermes tried it several times, and no agent did anything. If you try again and it \
                    works, the agents answer, and that costs money.";
                let again = button("again", "Try again").primary().on_click(answer(true));
                let answers = buttons.child(again).child(stop()).children(more);
                (card_title("Hermes couldn't start the agents"), div().child(text), answers)
            }
            Asked::Retry => {
                let text = "It may have done a part of its work already. To try again can do that part twice, \
                    and costs money again.";
                let again = button("again", "Try again").primary().on_click(answer(true));
                let answers = buttons.child(again).child(stop()).children(more);
                (title(format!("{name} may not have finished")), div().child(text), answers)
            }
            Asked::Other => {
                let text = "This app doesn't know this kind of question. Answer it in the official app.";
                let answers = buttons.child(stop()).children(more);
                (title(format!("{name} needs a decision")), div().child(text), answers)
            }
        };
        let (color, content, answers) = (theme.highlight, Some(content), Some(answers));
        let id = SharedString::from(format!("asked-{id}"));
        Some(Asking { id, color, title, content, most: rems(20.), answers }.draw(window, cx))
    }

    /// Says that a message wasn't sent, or that nobody knows whether it arrived.
    fn uncertain(&self, theme: Theme, window: &mut Window, cx: &mut Context<Self>) -> Option<AnyElement> {
        let message = self.sending(cx).filter(|message| message.is_undecided())?;
        let is_unsent = message.stage == Stage::Unsent;
        let (text, why, is_whole) = (message.text().to_owned(), message.why.clone(), message.is_whole());
        let title = match is_unsent {
            true => "This message wasn't sent",
            false => "This message may not have arrived",
        };
        let can_give_up = self.can_give_up(cx);
        let about = match (is_unsent, is_whole) {
            _ if self.gone.is_some() => {
                "It can't go to this group any more. If you dismiss this, your words go back to the box below."
            }
            (false, _) if !can_give_up => {
                "To try again can't send it twice. You can dismiss this once it is sure that it didn't arrive, \
                 which takes about a minute."
            }
            (true, false) => "Its files are gone. If you dismiss this, your words go back to the box below.",
            (true, true) => "If you dismiss this, your words go back to the box below.",
            (false, _) => {
                "To try again can't send it twice. If you dismiss this, your words go back to the box below."
            }
        };
        let copy = self.gone.is_some().then(|| {
            let text = text.clone();
            card_button("copy-unsent", "Copy")
                .primary()
                .on_click(move |_, _, cx| cx.write_to_clipboard(ClipboardItem::new_string(text.clone())))
        });
        let again = (is_whole && copy.is_none()).then(|| {
            card_button("send-again", "Try again")
                .primary()
                .disabled(!self.is_live())
                .on_click(cx.listener(|this, _, _, cx| this.send_again(cx)))
        });
        let dismiss = card_button("give-up", "Dismiss")
            .outline()
            .disabled(!can_give_up)
            .on_click(cx.listener(|this, _, window, cx| this.give_up(window, cx)));
        let buttons = copy.into_iter().chain(again).chain([dismiss]).collect();
        let id = SharedString::from(format!("unsent-{}", message.unsent.event));
        let card = UnsentCard { id, title, why, about, files: message.file_names(), text, buttons };
        Some(card.draw(theme, window, cx))
    }

    /// What goes on now, a line for each agent that works.
    fn activity(&self, theme: Theme, cx: &mut Context<Self>) -> Vec<AnyElement> {
        let text = |text: String| div().min_w_0().truncate().child(text);
        let busy = |color| icon_slot().child(loader(12., color));
        if let Some(gone) = &self.gone {
            let icon = Icon::new(IconName::Minus).xsmall();
            let line = line(theme).child(icon_slot().child(icon)).child(text(gone.to_string()));
            return vec![line.into_any_element()];
        }
        if self.gateway.is_none() {
            let problem = match &self.problem {
                Some(problem) => format!("{problem} · Reconnecting…"),
                None => "Connecting…".into(),
            };
            return vec![line(theme).child(busy(theme.warning)).child(text(problem)).into_any_element()];
        }
        if let Some(blocker) = self.blocker(cx) {
            let line = line(theme).child(busy(theme.accent)).child(text(blocker.into()));
            return vec![line.into_any_element()];
        }
        if !self.is_read {
            return Vec::new();
        }
        let mut lines = Vec::new();
        if self.sending(cx).is_some_and(|message| message.is_on_its_way()) {
            lines.push(line(theme).child(busy(theme.accent)).child(text("Sending".into())));
        }
        if self.is_stopping {
            lines.push(line(theme).child(busy(theme.accent)).child(text("Stopping".into())));
            return lines.into_iter().map(IntoElement::into_any_element).collect();
        }
        let (waiting, working): (Vec<_>, Vec<_>) = self.state.activity.iter().partition(|it| it.is_waiting);
        let is_asking = |id: &str| self.state.decisions.iter().any(|decision| *decision.member == *id);
        for activity in working {
            let name = self.name(&activity.member);
            // An agent does nothing until the user answers, and the card says what it wants.
            if is_asking(&activity.member) {
                let bell = Icon::new(IconName::Bell).xsmall().text_color(theme.warning);
                let line = line(theme).child(icon_slot().child(bell));
                lines.push(line.child(text(format!("{name} waits for you"))));
                continue;
            }
            let what = match (&activity.tool, activity.is_stopping) {
                (_, true) => format!("{name} is stopping"),
                (Some(tool), _) if Preferences::of(cx).shows_steps => format!("{name} uses {tool}"),
                _ => format!("{name} is working"),
            };
            let time = activity.started_at.map(|start| div().flex_none().child(elapsed(now() - start)));
            lines.push(line(theme).child(busy(theme.accent)).child(text(what)).children(time));
        }
        if !waiting.is_empty() {
            let names: Vec<_> = waiting.iter().map(|it| self.name(&it.member).to_string()).collect();
            let what = format!("{} next", names.join(", "));
            lines.push(line(theme).child(icon_slot()).child(text(what)));
        }
        lines.into_iter().map(IntoElement::into_any_element).collect()
    }

    /// Says that the agents stopped at the limit of a discussion.
    fn paused(&self, theme: Theme, cx: &mut Context<Self>) -> Option<Div> {
        let discussion = self.pause(cx).filter(|_| self.is_live() && self.blocker(cx).is_none())?;
        let button = Button::new("continue")
            .xsmall()
            .outline()
            .label("Continue")
            .tooltip("Let the agents go on with this discussion")
            .disabled(self.is_continuing)
            .on_click(cx.listener(move |this, _, _, cx| this.go_on(&discussion, cx)));
        let text = div().flex_1().min_w_0().truncate().child("Paused at its limit");
        let icon = Icon::new(IconName::Minus).xsmall();
        Some(line(theme).child(icon_slot().child(icon)).child(text).child(button))
    }

    /// Which agents of other machines can't be asked, and what helps.
    fn missing(&self, theme: Theme, cx: &mut Context<Self>) -> Vec<Div> {
        let Some(room) = self.room.as_ref().filter(|_| self.is_live() && self.state.status.is_some()) else {
            return Vec::new();
        };
        let home = self.groups.read(cx).name_of(&room.key.machine).unwrap_or_else(|| "its machine".into());
        let mut lines = Vec::new();
        for member in &room.members {
            let (Some(peer), route) = (&member.peer, self.state.route(member)) else { continue };
            let seating = self.seating.get(&member.id);
            let has_lender = self.groups.read(cx).lender(&peer.installation).is_some();
            // Hermes itself keeps the permission of one that joined over a saved machine.
            let link = self.state.link(&member.id);
            let can_look = route == Route::Missing && self.groups.read(cx).asks_saved(&room.key);
            // The next message renews what ran out, unless that failed just now.
            let has_failed = matches!(self.groups.read(cx).renewal(&room.key.id, &member.id), Some(Some(_)));
            let is_renewed = link.is_none() && has_lender && !has_failed;
            let is_fine = route == Route::Ready || route == Route::Expired && is_renewed;
            if is_fine && !matches!(seating, Some(Some(_))) {
                continue;
            }
            let name = &member.called;
            let text = match (seating, route) {
                (Some(Some(error)), _) => format!("Couldn't connect {name}. {error}"),
                (Some(None), _) if link.is_some() || can_look => {
                    format!("Connecting {name}. This can take some minutes.")
                }
                (_, _) if let Some(link) = link => link.text(name, route, &home),
                (_, _) if !has_lender && !can_look => {
                    format!("{name} can't answer. Connect its machine in this app to let it take part again.")
                }
                (_, Route::Unreachable) => format!("{name} can't be reached."),
                _ => format!("{name} isn't connected to this group."),
            };
            let id = member.id.clone();
            // While its machine is away, Hermes looks for it by itself.
            let is_away = route == Route::Unreachable && seating.is_none();
            let can_seat = if link.is_some() { !is_away } else { has_lender || can_look };
            let button = can_seat.then(|| {
                Button::new(SharedString::from(format!("seat-{id}")))
                    .xsmall()
                    .outline()
                    .label("Connect again")
                    .disabled(matches!(seating, Some(None)))
                    .on_click(cx.listener(move |this, _, _, cx| this.seat(id.clone(), cx)))
            });
            let icon = Icon::new(IconName::TriangleAlert).xsmall().text_color(theme.warning);
            let text = div().flex_1().min_w_0().child(text);
            lines.push(line(theme).child(icon_slot().child(icon)).child(text).children(button));
        }
        lines
    }

    fn attachments(&self, theme: Theme, cx: &mut Context<Self>) -> Option<Div> {
        if self.attachments.is_empty() && self.attaching == 0 {
            return None;
        }
        let chips = self.attachments.iter().enumerate().map(|(index, attachment)| {
            let key = attachment.key.clone();
            let picture = match &attachment.picture {
                Some(picture) => img(picture.image.clone())
                    .size(rems(2.))
                    .flex_none()
                    .rounded_sm()
                    .object_fit(gpui::ObjectFit::Cover)
                    .into_any_element(),
                None => Icon::new(IconName::File).small().text_color(theme.muted).into_any_element(),
            };
            let size = readable_size(attachment.bytes.len());
            chip(picture, attachment.name.clone().into(), Some(size.into()), theme).child(
                remove(("detach", index)).on_click(cx.listener(move |this, _, _, cx| {
                    this.attachments.retain(|it| it.key != key);
                    cx.notify();
                })),
            )
        });
        let chips = chips.collect::<Vec<_>>();
        let busy = (self.attaching > 0).then(|| loader(12., theme.muted));
        Some(div().flex().flex_wrap().items_center().gap_2().children(chips).children(busy))
    }

    fn composer(&self, theme: Theme, cx: &mut Context<Self>) -> impl IntoElement + use<> {
        let this = cx.weak_entity();
        let paste = move |item: &ClipboardItem, _: &mut Window, cx: &mut gpui::App| {
            this.update(cx, |this, cx| this.paste(item, cx)).unwrap_or(false)
        };
        let placeholders = ("Message the group".into(), "Message".into());
        let text = message_box(&self.composer, placeholders, paste, false, theme);
        let composer = div()
            .flex()
            .flex_col()
            .gap_2()
            .p_2()
            .rounded_md()
            .border_1()
            .border_color(theme.border)
            .bg(theme.panel);
        self.with_picker(composer, theme, cx)
            .children(self.voice_lines(theme, cx))
            .children(self.attachments(theme, cx))
            .child(text)
            .child(self.toolbar(theme, cx))
    }

    fn toolbar(&self, theme: Theme, cx: &mut Context<Self>) -> impl IntoElement + use<> {
        let text = self.composer.read(cx).value();
        let is_empty = text.trim().is_empty() && self.attachments.is_empty();
        let is_busy = matches!(self.status(), Status::Working | Status::Waiting);
        // What the user wrote can still be sent while the agents work.
        let can_stop = is_empty && is_busy;
        let missing = self.speech.dictation.blocks_sending(false);
        let takes_files = self.takes_files();
        let attach = Button::new("attach").ghost().small().icon(paperclip_icon());
        let attach = attach
            .tooltip(match takes_files || self.room.is_none() {
                true => "Attach files",
                false => "Agents of other machines can't get files",
            })
            .disabled(!takes_files)
            .on_click(cx.listener(|this, _, _, cx| this.pick_files(cx)));
        let members = self.room.as_ref().map(|room| &room.members[..]).unwrap_or_default();
        // Each answer costs money, so it stands there before the message is sent.
        let audience = (self.is_live() && self.state.status.is_some())
            .then(|| SharedString::from(self.state.audience(members, &text, self.thread().is_none())));
        let audience = audience.map(|audience| {
            let names = mentioned(members, &text);
            let names = if names.is_empty() { members.iter().collect() } else { names };
            let names = names.iter().map(|it| it.called.to_string()).collect::<Vec<_>>().join(", ");
            let line = div().id("audience").min_w_0().truncate().text_xs().text_color(theme.muted);
            line.tooltip(title_tooltip(format!("{audience}: {names}").into())).child(audience)
        });
        div()
            .flex()
            .items_center()
            .gap_1()
            .child(attach)
            .child(self.mention_button(cx))
            .child(div().flex_1().min_w_0().flex().px_1().children(audience))
            .children(self.dictate_button(theme, cx))
            .child(match can_stop {
                true => Button::new("stop")
                    .primary()
                    .small()
                    .icon(stop_icon())
                    .tooltip("Stop all agents")
                    .disabled(self.is_stopping)
                    .on_click(cx.listener(|this, _, _, cx| this.stop(cx))),
                false => Button::new("send")
                    .primary()
                    .small()
                    .icon(IconName::ArrowUp)
                    .tooltip(missing.unwrap_or("Send (Enter)"))
                    .disabled(is_empty || missing.is_some() || !self.is_ready(cx))
                    .on_click(cx.listener(|this, _, window, cx| this.submit(window, cx))),
            })
    }

    /// Lets the user choose who answers, in the list that an `@` opens too.
    fn mention_button(&self, cx: &mut Context<Self>) -> impl IntoElement + use<> {
        let has_members = self.room.as_ref().is_some_and(|room| !room.members.is_empty());
        let button = Button::new("mention").ghost().small().icon(mention_icon()).tooltip("Mention an agent");
        button
            .selected(self.is_picking())
            .disabled(!has_members)
            .on_click(cx.listener(|this, _, window, cx| this.toggle_picker(window, cx)))
    }

    /// Who takes part, where the messages will be.
    fn members(&self, theme: Theme, cx: &gpui::App) -> Div {
        let members = self.room.as_ref().map(|room| &room.members[..]).unwrap_or_default();
        let rows = members.iter().map(|member| member_line(member, self.machine_of(member, cx), theme));
        div().max_w_full().px_5().flex().flex_col().gap_2().children(rows.collect::<Vec<_>>())
    }
}

impl Render for RoomView {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let theme = Theme::of(cx);
        self.insert_dictated(window, cx);
        let center = || div().flex_1().min_h_0().flex().flex_col().items_center().justify_center().gap_3();
        let error = self.error.clone();
        let body = match &error {
            Some(error) if self.items.is_empty() => center()
                .px_5()
                .text_center()
                .child(div().text_color(theme.error).child(error.clone()))
                .child(self.retry(cx))
                .into_any_element(),
            // The line above the message box says why.
            _ if self.items.is_empty() && self.gone.is_some() => center().into_any_element(),
            _ if self.items.is_empty() && !self.is_read => {
                center().child(loader(16., theme.muted)).into_any_element()
            }
            _ if !self.has_messages() && self.log.before() == 0 => {
                let hint = "Write the first message";
                center().text_color(theme.muted).child(self.members(theme, cx)).child(hint).into_any_element()
            }
            _ => {
                let messages = self.messages.clone().cached(StyleRefinement::default().size_full());
                div().flex_1().min_h_0().child(messages).into_any_element()
            }
        };
        let failure = error.filter(|_| !self.items.is_empty()).map(|it| failure(it, self.retry(cx), theme));
        let cannot_run = "This Hermes shows the group, but can't let its agents work now.";
        let cannot_run = (self.is_live() && self.state.status.is_none()).then(|| cannot_run.into());
        let driver_error = self.state.error.as_ref().filter(|_| self.is_live());
        let driver_error = driver_error.map(|it| format!("Hermes couldn't start the agents: {it}").into());
        let speech = [self.speech.dictation.error.clone(), self.speech.error.clone()];
        let problems = [cannot_run, driver_error, self.act_error.clone()].into_iter().chain(speech).flatten();
        let problems =
            problems.map(|it: SharedString| div().px_2().text_xs().text_color(theme.error).child(it));
        let activity = self.activity(theme, cx);
        let activity = (!activity.is_empty()).then(|| div().flex().flex_col().children(activity));
        let takes_files = self.takes_files();
        let failure = failure.map(IntoElement::into_any_element);
        let cards = [failure, self.question(theme, window, cx), self.uncertain(theme, window, cx)];
        // What is below the cards gives way with them, so that a line about the voice never pushes the box out.
        let missing = self.missing(theme, cx).into_iter().map(IntoElement::into_any_element);
        let below =
            [activity, self.paused(theme, cx)].into_iter().flatten().map(IntoElement::into_any_element);
        let cards = cards.into_iter().flatten().chain(missing).chain(below).collect();
        let cards = card_area(cards, None, window, cx);
        div()
            .size_full()
            .flex()
            .flex_col()
            .bg(theme.background)
            .drag_over::<ExternalPaths>(move |style, _, _, _| match takes_files {
                true => style.bg(theme.accent.opacity(0.12)),
                false => style,
            })
            .on_drop(cx.listener(|this, paths: &ExternalPaths, window, cx| {
                this.attach(from_paths(paths.paths().to_vec()), cx);
                this.focus(window, cx);
            }))
            .children(self.finder_bar(theme, cx))
            .child(body)
            .child(
                // The cards give way as in a chat, so that the message box stays in a low tile.
                div()
                    .min_h_0()
                    .flex()
                    .flex_col()
                    .px_5()
                    .pb(BELOW)
                    .pt_1()
                    .child(
                        column()
                            .min_h_0()
                            .flex()
                            .flex_col()
                            .gap_2()
                            .children(cards)
                            .children(problems)
                            .child(self.composer(theme, cx)),
                    )
                    // As much below the box as a chat has with its status line, so that both are at the same
                    // height. In a low tile this goes first.
                    .child(div().h(STATUS - BELOW).min_h_0().flex_shrink(1000.)),
            )
    }
}
