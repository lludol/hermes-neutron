//! Draws the entries of the chat, and formats the replies before they are drawn, so that the messages don't jump.

use super::{Buttons, ChatEvent, ChatKey, ChatRef, ChatView, boxed, card, code, column, user_message};
use crate::{
    ago::{moment, time_of_day, user_zone},
    drawings::{self, Drawn},
    find::Searched,
    highlight::{self, Colors},
    ids::ChatId,
    lazy::{Heights, LazyColumn},
    preferences::Preferences,
    refs::{self, Part},
    theme::{
        Theme, beside_text, code_block_button, code_block_with_button, icon_slot, link_tooltip, loader,
        selectable, title_tooltip,
    },
    transcript::{Item, Tool, ToolState},
    voice::ReadsAloud,
};
use gpui::{
    AnyElement, Context, Div, ElementId, Entity, FontWeight, Hsla, Rems, SharedString, Stateful, Window, div,
    prelude::*, rems,
};
use gpui_kit::{
    base::{TextView, TextViewState},
    component::{Icon, IconName, Sizable, button::Button, clipboard::Clipboard},
};
use jiff::Timestamp;
use std::{
    cell::RefCell,
    rc::Rc,
    time::{Duration, Instant},
};

/// Older rows are read while fewer entries than this have something to show above a drawn one. That is several
/// screens of text, so that they are there before a user who scrolls up is.
const ENOUGH_ABOVE: usize = 50;

/// How many entries above the drawn ones have their replies formatted already, for a user who scrolls up.
const FORMATTED_ABOVE: usize = 30;

/// How much text of the newest replies is formatted before a chat is drawn. It fills a tall window.
const FORMATTED_FIRST: usize = 12_000;

/// A tile that is narrower has no space for the buttons of the last message beside its words.
const NARROW: Rems = rems(18.);

/// How long a chat waits for that at most.
pub(super) const MAX_FORMATTING: Duration = Duration::from_millis(200);

/// A reply as it is drawn.
#[derive(Clone, Default)]
pub struct Reply {
    /// Long text is split, so that only what is in view has to be laid out.
    pub parts: Rc<[ReplyPart]>,
    pub heights: Rc<RefCell<Heights>>,
}

pub enum ReplyPart {
    Text { text: String, state: Entity<TextViewState>, colors: Rc<Colors>, drawn: Rc<Drawn> },
    File(String),
    Remote(String),
}

/// A message of the user as it is drawn.
#[derive(Clone)]
pub(super) struct Question {
    files: Rc<[String]>,
    text: SharedString,
}

impl ChatView {
    /// The next entry below this one that is drawn. Its space depends on what is above it.
    pub(super) fn below(&self, index: usize, cx: &gpui::App) -> Option<usize> {
        (index + 1..self.transcript.entries().len()).find(|index| self.is_shown(*index, cx))
    }

    /// Starts to format the replies that are seen first. Long ones are formatted in the background, and
    /// would make the messages jump if they were drawn before.
    pub(super) fn format_first(&mut self, cx: &mut Context<Self>) {
        let mut length = 0;
        let replies = self.transcript.entries().iter().rev();
        let replies = replies.filter_map(|entry| Some((entry.key, entry.item.formatted()?.to_owned())));
        let replies = replies.take_while(|(_, text)| {
            let is_needed = length < FORMATTED_FIRST;
            length += text.len();
            is_needed
        });
        let replies: Vec<_> = replies.collect();
        if !self.is_connected() {
            // Nobody waits for a chat that was read ahead, so it doesn't hold up the window.
            self.reading = cx.spawn(async move |this, cx| {
                for (key, text) in replies {
                    cx.background_executor().timer(Duration::from_millis(5)).await;
                    this.update(cx, |this, cx| this.format(key, &text, cx)).ok();
                }
            });
            return;
        }
        for (key, text) in replies {
            self.format(key, &text, cx);
        }
        self.formatting = Some(Instant::now());
        cx.spawn(async move |this, cx| {
            cx.background_executor().timer(MAX_FORMATTING).await;
            this.update(cx, |_, cx| cx.notify()).ok();
        })
        .detach();
    }

    /// Formats the replies above an entry that is drawn, one after another.
    fn format_above(&mut self, index: usize, cx: &mut Context<Self>) {
        self.drawn = index;
        if self.formatting_above.is_some() || self.unformatted_above().is_none() {
            return;
        }
        self.formatting_above = Some(cx.spawn(async move |this, cx| {
            loop {
                cx.background_executor().timer(Duration::from_millis(5)).await;
                let has_more = this.update(cx, |this, cx| match this.unformatted_above() {
                    Some((key, text)) => {
                        this.format(key, &text, cx);
                        true
                    }
                    None => {
                        this.formatting_above = None;
                        false
                    }
                });
                if !matches!(has_more, Ok(true)) {
                    return;
                }
            }
        }));
    }

    /// The closest one, since the user gets there first.
    fn unformatted_above(&self) -> Option<(u64, String)> {
        let entries = self.transcript.entries();
        // The steps may be hidden, and then don't fill any space.
        let above = entries[..self.drawn.min(entries.len())].iter().rev().filter(|it| !is_step(&it.item));
        let mut above = above.take(FORMATTED_ABOVE).filter(|entry| !self.replies.contains_key(&entry.key));
        above.find_map(|entry| Some((entry.key, entry.item.formatted()?.to_owned())))
    }

    pub(super) fn format(&mut self, key: u64, text: &str, cx: &mut Context<Self>) {
        highlight::prepare(text, cx);
        self.replies.entry(key).or_default().update(text, false, cx);
    }

    pub(super) fn is_formatting(&mut self, cx: &gpui::App) -> bool {
        let Some(since) = self.formatting else { return false };
        if since.elapsed() < MAX_FORMATTING && self.replies.values().any(|reply| reply.is_parsing(cx)) {
            return true;
        }
        self.formatting = None;
        false
    }

    pub(super) fn toggle(&mut self, index: usize, key: u64, cx: &mut Context<Self>) {
        if !self.expanded.remove(&key) {
            self.expanded.insert(key);
        }
        self.scroller.update(cx, |scroller, cx| scroller.remeasure_items(index..index + 1, cx));
        cx.notify();
    }

    pub(super) fn entry(
        &mut self,
        index: usize,
        theme: Theme,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        // Not while a page is on its way, which spares the count.
        if !self.is_reading {
            let above = (0..index.min(self.transcript.entries().len())).rev().map(|index| {
                self.is_shown(index, cx)
                    && !self
                        .boxed(index, cx)
                        .is_some_and(|(place, is_folded)| is_folded && index > place.head)
            });
            if needs_older(self.older.is_some(), self.older_error.is_some(), above) {
                self.load_older(cx);
            }
        }
        self.format_above(index, cx);
        self.ask_about_call(index, window.is_window_active(), cx);
        let Some(entry) = self.transcript.entries().get(index) else { return div().into_any_element() };
        let key = entry.key;
        let shows_steps = Preferences::of(cx).shows_steps;
        let saved = entry.item.saved();
        let place = self.boxed(index, cx);
        let is_hidden = place.is_some_and(|(place, is_folded)| is_folded && index > place.head);
        let is_narrow = self.sizes.width.is_some_and(|it| it < NARROW.to_pixels(window.rem_size()));
        if is_hidden || !self.is_shown(index, cx) {
            let older = if index == 0 { self.older_failure(theme, cx) } else { None };
            return column().children(older).into_any_element();
        }
        let content = match &entry.item {
            Item::User(text) | Item::Said(text) => {
                let question = self.questions.entry(key).or_insert_with(|| {
                    let (files, text) = refs::split_message(text);
                    Question { files: files.into(), text: text.into() }
                });
                let Question { files: paths, text } = question.clone();
                let files = self.files.update(cx, |files, cx| {
                    let paths = paths.iter().enumerate();
                    paths.map(|(index, path)| files.element((key, index), path, false, theme, cx)).collect()
                });
                let marks = self.hits_in(key, theme);
                let text = (!text.is_empty()).then(|| {
                    let text = selectable(("message", key), text).highlights(marks.all);
                    match marks.revealed {
                        Some(range) => text.reveal_range(range),
                        None => text,
                    }
                });
                let quote = self.quoted_line(index, theme, cx).map(IntoElement::into_any_element);
                let reply = self.reply_button(index, cx).filter(|_| text.is_some());
                let rewrites = self.rewrite_buttons(index, cx).into_iter().flatten();
                let copy = self.menu_copy(index).map(|text| (key, text));
                let buttons = div().flex().flex_none().items_center().children(self.time_label(key, theme));
                let buttons = buttons.children(reply).children(rewrites);
                let is_last = self.transcript.last_question().is_some_and(|it| it.0 == index);
                let buttons = match (is_last, is_narrow) {
                    (_, true) => Buttons::Below(buttons),
                    (true, false) => Buttons::Last(buttons),
                    (false, false) => Buttons::Beside(buttons),
                };
                user_message(files, quote, text, Some(buttons), copy, theme).into_any_element()
            }
            Item::Assistant(text) => {
                let is_open = self.open_reply == Some(key);
                if !self.replies.contains_key(&key) {
                    let text = text.clone();
                    self.replies.entry(key).or_default().update(&text, is_open, cx);
                }
                let reply = &self.replies[&key];
                let parts = reply.parts.clone();
                let files = self.files.clone();
                let block = move |index: usize, window: &mut Window, cx: &mut gpui::App| {
                    let mut file = |path: &str, is_remote| {
                        files.update(cx, |files, cx| files.element((key, index), path, is_remote, theme, cx))
                    };
                    let is_text = |index: usize| matches!(parts[index], ReplyPart::Text { .. });
                    let block = match &parts[index] {
                        ReplyPart::Text { state, colors, drawn, .. } => {
                            reply_text(state, colors, drawn, theme, window, cx).into_any_element()
                        }
                        ReplyPart::File(path) => file(path, false),
                        ReplyPart::Remote(url) => file(url, true),
                    };
                    div()
                        .w_full()
                        .when(index > 0, |it| match is_text(index) && is_text(index - 1) {
                            // As much as between the paragraphs of one text.
                            true => it.pt(rems(0.75)),
                            false => it.pt_2(),
                        })
                        .child(block)
                        .into_any_element()
                };
                LazyColumn::new(reply.heights.clone(), block).into_any_element()
            }
            Item::Thinking(text) => self.thought(index, key, text, theme, window, cx),
            Item::Tool(tool) => {
                let row = shows_steps.then(|| self.tool(index, key, tool, theme, cx));
                let saved = saved.map(|saved| self.saved_routine(key, saved, theme, cx));
                let handed = entry.item.handed().map(|task| self.handed(key, task, theme, cx));
                let asked = entry.item.asked();
                let asked = asked.map(|asked| self.asked(key, tool.id(), asked, theme, window, cx));
                let content = div().flex().flex_col();
                // The row of a task is one more line of the list, unless something larger is above it.
                let has_box = saved.is_some() || self.expanded.contains(&key);
                let content = content.when(has_box, |it| it.gap_2());
                content.children(row).children(saved).children(handed).children(asked).into_any_element()
            }
            Item::Ended(_) if let Some((_, is_folded)) = place => {
                self.came_back(index, !is_folded, boxed::padding(is_narrow), theme, window, cx)
            }
            Item::Notice(_) | Item::News { .. } | Item::Ended(_) => {
                let (line, whole) = match &entry.item {
                    Item::News { line, whole } => (line, whole),
                    Item::Ended(ended) => (&ended.line, &ended.whole),
                    Item::Notice(line) => (line, line),
                    _ => return div().into_any_element(),
                };
                let row = div().id(("notice", key)).min_w_0().truncate().text_xs().text_color(theme.muted);
                let line = row.tooltip(title_tooltip(whole.clone().into())).child(line.clone());
                div().flex().justify_center().child(line).into_any_element()
            }
            Item::Continued(id) => self.continued(key, id, theme, cx),
            Item::Letter(letter) => {
                let letter = letter.clone();
                let head = self.head(index, boxed::padding(is_narrow), cx);
                let is_open = place.is_some_and(|(_, is_folded)| !is_folded);
                self.letter(key, &letter, is_open, head, theme, cx)
            }
            Item::Task(notice) => {
                let head = self.head(index, boxed::padding(is_narrow), cx);
                self.task(key, notice.row(), Some(head), theme, cx)
            }
            Item::Failure(failure) => self.failed(index, key, failure, theme, cx),
            Item::Error(text) | Item::Refused { text, .. } => card(theme.error)
                .flex()
                .flex_col()
                .gap_3()
                .text_color(theme.error)
                .child(selectable(("error", key), text.clone()))
                .children(self.renew_button(key).map(|button| div().flex().justify_end().child(button)))
                .into_any_element(),
        };
        let older = if index == 0 { self.older_failure(theme, cx) } else { None };
        // Tools, thoughts and tasks that follow each other are lines of one list. The space depends on what is
        // above and not below, so that a new entry doesn't move the one before it.
        let entries = self.transcript.entries();
        let is_line = |item: &Item| is_step(item) && item.saved().is_none();
        let is_line_here = is_line(&entries[index].item);
        let above = (0..index).rfind(|index| self.is_shown(*index, cx));
        let is_in_box = place.is_some_and(|(place, _)| index != place.head);
        let box_above = above.and_then(|above| self.boxed(above, cx)).filter(|_| !is_in_box);
        let is_after_box = box_above.is_some();
        let is_after_frame = box_above.is_some_and(|it| self.is_framed(it));
        let is_after_line = above.is_some_and(|above| is_line(&entries[above].item)) && !is_after_box;
        let frame = place.filter(|place| self.is_framed(*place));
        let is_question = entries[index].item.is_message() && place.is_none();
        let is_asked_open = match &entries[index].item {
            Item::Tool(tool) => self.open_asked.contains(tool.id()),
            _ => false,
        };
        let is_unfolded = self.expanded.contains(&key) || self.tasks.is_unfolded(key) || is_asked_open;
        let has_row = match &entries[index].item {
            Item::Assistant(_) => self.transcript.is_last_text(index),
            Item::Letter(_) => frame.is_some() && self.shows_letter(index),
            _ => false,
        };
        let actions = has_row.then(|| self.answer_row(index, key, theme, cx));
        let content = match self.is_marked(key) {
            // Around the text, so that nothing moves.
            true => {
                let mark = div().absolute().inset(rems(-0.5)).rounded_md().bg(theme.hit());
                div().relative().child(mark).child(content).into_any_element()
            }
            false => content,
        };
        if let Some((place, is_folded)) = frame {
            let is_head = index == place.head;
            let is_last = index == if is_folded { place.head } else { place.last };
            let space = boxed::padding(is_narrow);
            let content = match is_head {
                true => {
                    let actions = actions.map(|it| it.px(space));
                    let head = div().group("answer").py_1().child(content).children(actions);
                    // The space above the answer is here, so that the answer stays in its place if an older page brings
                    // the head of its box.
                    let answer = place.answer.filter(|_| !is_folded);
                    let space = answer.map(|answer| {
                        let height = if is_line(&entries[answer].item) { rems(0.5) } else { rems(0.75) };
                        div().h(height).border_t_1().border_color(theme.border)
                    });
                    div().child(head).children(space)
                }
                false => div()
                    .group("answer")
                    .px(space)
                    .when(!is_line_here && actions.is_none(), |it| it.pb_3())
                    .when(is_line_here && (is_unfolded || is_last), |it| it.pb_2())
                    .when(actions.is_some(), |it| it.pb_1())
                    .when(!is_line_here && is_after_line && place.answer != Some(index), |it| it.pt_3())
                    .child(content)
                    .children(actions),
            };
            return column()
                // A bit more than between messages.
                .when(index == place.head && above.is_some(), |it| {
                    if is_after_line { it.pt_5() } else { it.pt_2() }
                })
                .when(is_last, |it| it.pb_3())
                .children(older)
                .child(boxed::framed(content, index, (place, is_folded), theme))
                .into_any_element();
        }
        column()
            .group("answer")
            .when(!is_line_here && actions.is_none(), |it| it.pb_3())
            .when(actions.is_some(), |it| it.pb_1())
            // Each question starts a new part of the chat.
            .when(is_question && !is_after_line, |it| it.pt_3())
            .when(!is_question && is_after_frame, |it| it.pt_2())
            // A row with a box below it is still one of the list, but not a box without its row.
            .when((!is_step(&entries[index].item) || !shows_steps && !is_line_here) && is_after_line, |it| {
                it.pt_3()
            })
            .when(is_line_here && is_unfolded, |it| it.pb_2())
            .children(older)
            .child(content)
            .children(actions)
            .into_any_element()
    }

    /// The line about the chat that Hermes goes on in. It opens only with a click.
    fn continued(&self, key: u64, id: &ChatId, theme: Theme, cx: &mut Context<Self>) -> AnyElement {
        const LINE: &str = "Hermes goes on in a new chat";
        // The list has its own title, once the chat is there.
        let chat = ChatRef { key: ChatKey { id: id.clone(), ..self.key.clone() }, title: self.title.clone() };
        let button = Button::new(("continued", key)).xsmall().outline().label("Open");
        let button = button.on_click(cx.listener(move |_, _, _, cx| {
            cx.emit(ChatEvent::OpenChat(chat.clone()));
        }));
        let line = div().id(("notice", key)).min_w_0().truncate().text_xs().text_color(theme.muted);
        let line = line.tooltip(title_tooltip(LINE.into())).child(LINE);
        let row = div().flex().items_center().justify_center().gap_2().child(line);
        row.child(beside_text().child(button)).into_any_element()
    }

    /// When a message was written, with more about that in its tooltip.
    fn time_label(&self, key: u64, theme: Theme) -> Option<Stateful<Div>> {
        let time = Timestamp::from_second(self.transcript.time_of(key)? as i64).ok()?;
        let label = div().id(("time", key)).px_1().text_xs().text_color(theme.muted);
        // How long ago it was is asked when the tooltip opens.
        let label = label.tooltip(move |window, cx| {
            title_tooltip(moment(time, Timestamp::now(), &user_zone()).into())(window, cx)
        });
        Some(label.child(time_of_day(time, &user_zone())))
    }

    /// The row below an answer: Reply, its time, Copy, and reading it aloud. It shows under the pointer, and its place
    /// is always there, so that nothing moves. A reply that is still written has only the place.
    fn answer_row(&self, index: usize, key: u64, theme: Theme, cx: &mut Context<Self>) -> Div {
        let row = div().flex().items_center().h(rems(1.25));
        let is_written = self.open_reply != Some(key);
        let time = self.time_label(key, theme).filter(|_| is_written);
        let (reply, copy) = (self.reply_button(index, cx), self.copy_button(index));
        // The icon of the first button is where the text above it begins.
        let buttons =
            div().flex().items_center().ml(rems(-0.25)).children(reply).children(time).children(copy);
        let buttons = buttons.invisible().group_hover("answer", |style| style.visible());
        let is_answer =
            matches!(self.transcript.entries().get(index), Some(it) if matches!(it.item, Item::Assistant(_)));
        let aloud = is_answer.then(|| self.aloud_row(key, cx)).flatten();
        row.child(buttons).children(aloud)
    }

    /// A row that shows more when it is clicked.
    fn fold(
        &self,
        (index, key): (usize, u64),
        icon: AnyElement,
        name: SharedString,
        summary: SharedString,
        theme: Theme,
        cx: &mut Context<Self>,
    ) -> Stateful<Div> {
        let is_open = self.expanded.contains(&key);
        step_line(("fold", key), icon, name, summary, is_open, theme)
            .on_click(cx.listener(move |this, _, _, cx| this.toggle(index, key, cx)))
    }

    fn thought(
        &self,
        index: usize,
        key: u64,
        text: &str,
        theme: Theme,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        // The newest line, which moves while Hermes thinks.
        let last_line = text.lines().rev().find(|line| !line.trim().is_empty()).unwrap_or_default();
        let last_line = last_line.trim().trim_matches('*').to_owned();
        let icon = Icon::new(IconName::Asterisk).xsmall().text_color(theme.muted).into_any_element();
        div()
            .child(self.fold((index, key), icon, "Thought".into(), last_line.into(), theme, cx))
            .when(self.expanded.contains(&key), |thought| {
                thought.child(
                    div()
                        .ml(rems(0.9375))
                        .mt_1()
                        .pl_4()
                        .border_l_1()
                        .border_color(theme.border)
                        .text_color(theme.muted)
                        .child(
                            drawings::markdown(format!("thought-{key}").into(), text.trim(), window, cx)
                                .style(theme.markdown(theme.muted, window)),
                        ),
                )
            })
            .into_any_element()
    }

    fn tool(&self, index: usize, key: u64, tool: &Tool, theme: Theme, cx: &mut Context<Self>) -> AnyElement {
        let icon = |name, color: Hsla| Icon::new(name).xsmall().text_color(color).into_any_element();
        let icon = match tool.state {
            ToolState::Running => loader(12., theme.accent).into_any_element(),
            ToolState::Done => icon(IconName::Check, theme.success),
            ToolState::Failed => icon(IconName::CircleX, theme.error),
            ToolState::Stopped => icon(IconName::Minus, theme.muted),
        };
        let (name, summary) = (tool.name.clone().into(), tool.summary.clone().into());
        div()
            .child(self.fold((index, key), icon, name, summary, theme, cx))
            .when(self.expanded.contains(&key), |row| {
                let detail = if tool.detail.is_empty() { "No details" } else { &tool.detail };
                row.child(
                    code(("detail", key), detail.to_owned(), theme, cx)
                        .ml(rems(0.9375))
                        .mt_1()
                        .max_h(rems(20.)),
                )
            })
            .into_any_element()
    }
}

/// The line of a step, such as a tool or a thought. A click has to show more of it.
pub(super) fn step_line(
    id: impl Into<ElementId>,
    icon: AnyElement,
    name: SharedString,
    summary: SharedString,
    is_open: bool,
    theme: Theme,
) -> Stateful<Div> {
    let name = div().flex_none().max_w(rems(16.25)).truncate().font_weight(FontWeight::MEDIUM).child(name);
    let summary = div().flex_1().min_w_0().truncate().text_color(theme.muted).child(summary);
    step_row(id, icon, [name, summary], Some(is_open), theme)
}

/// The same with other texts in it. Without `is_open`, there is nothing to unfold.
pub(super) fn step_row(
    id: impl Into<ElementId>,
    icon: AnyElement,
    texts: impl IntoIterator<Item = Div>,
    is_open: Option<bool>,
    theme: Theme,
) -> Stateful<Div> {
    let chevron = if is_open == Some(true) { IconName::ChevronDown } else { IconName::ChevronRight };
    let chevron = beside_text().child(Icon::new(chevron).xsmall().text_color(theme.muted));
    div()
        .id(id)
        .flex()
        .items_center()
        .gap_2()
        .px_2()
        .py_0p5()
        .rounded_md()
        .text_xs()
        .when(is_open.is_some(), |row| row.cursor_pointer().hover(|style| style.bg(theme.hover)))
        .child(icon_slot().child(icon))
        .children(texts)
        // Its place stays, so that nothing moves once there is something.
        .child(if is_open.is_some() { chevron } else { chevron.invisible() })
}

/// The texts of a row that is about something else: what it is, whose, and how it is with that. In a narrow tile, the last
/// ones go below the others, one after another, where nothing is seen of them.
pub(super) fn texts_with_state(
    title: Stateful<Div>,
    name: Option<Div>,
    states: impl IntoIterator<Item = impl IntoElement>,
) -> Div {
    let height = rems(1.375);
    div()
        .flex()
        .flex_wrap()
        .flex_1()
        .min_w_0()
        .h(height)
        .line_height(height)
        .overflow_hidden()
        .gap_x_2()
        .child(div().flex().flex_1().flex_basis(rems(14.)).min_w_0().gap_2().child(title).children(name))
        .children(states)
}

/// Draws a text without files as a reply is drawn.
pub(super) fn text_column(reply: &Reply, theme: Theme) -> LazyColumn {
    let parts = Rc::clone(&reply.parts);
    LazyColumn::new(reply.heights.clone(), move |index, window, cx| {
        let ReplyPart::Text { state, colors, drawn, .. } = &parts[index] else {
            return div().into_any_element();
        };
        let text = reply_text(state, colors, drawn, theme, window, cx);
        // As much as between the paragraphs of one text.
        div().w_full().when(index > 0, |it| it.pt(rems(0.75))).child(text).into_any_element()
    })
}

/// Draws a part of a reply.
pub fn reply_text(
    state: &Entity<TextViewState>,
    colors: &Colors,
    drawn: &Drawn,
    theme: Theme,
    window: &Window,
    cx: &gpui::App,
) -> TextView {
    TextView::new(state)
        .style(theme.markdown(theme.text, window).with_code_block(code_block_with_button()))
        .shared_code_block_highlighter(colors.painter(cx))
        .code_block_actions(|block, _, cx| {
            let copy = Clipboard::new("copy").value(block.code());
            let buttons = div().flex().items_center().children(drawings::code_button(block, cx));
            code_block_button(buttons.child(copy))
        })
        .markdown_extensions(drawn.extensions(cx))
        .link_tooltip(link_tooltip)
}

impl Reply {
    /// Whether some of it is still formatted in the background.
    pub(super) fn is_parsing(&self, cx: &gpui::App) -> bool {
        let is_parsing = |part: &ReplyPart| match part {
            ReplyPart::Text { state, drawn, .. } => state.read(cx).is_parsing() || drawn.is_waiting(),
            _ => false,
        };
        self.parts.iter().any(is_parsing)
    }

    /// Shows another text, with the files that it names.
    pub(super) fn update(&mut self, text: &str, is_open: bool, cx: &mut Context<ChatView>) {
        self.set(refs::split_reply(text, is_open), cx);
    }

    /// Shows other parts. What is drawn already keeps its state, so that nothing flickers.
    pub fn set<V: 'static>(&mut self, new: Vec<Part>, cx: &mut Context<V>) {
        let mut parts = Vec::new();
        for part in new {
            match part {
                Part::Text(text) => {
                    parts.extend(refs::split_blocks(&text).into_iter().map(|it| Part::Text(it.to_owned())))
                }
                file => parts.push(file),
            }
        }
        let old = std::mem::take(&mut self.parts);
        let mut heights = self.heights.borrow_mut();
        heights.resize(parts.len());
        let parts = parts.into_iter().enumerate().map(|(index, part)| match (part, old.get(index)) {
            (Part::Text(text), Some(ReplyPart::Text { text: old, state, colors, drawn })) => {
                if text != *old {
                    let text = drawn.prepare(&text, cx);
                    state.update(cx, |state, cx| state.set_text(&text, cx));
                    heights.forget(index);
                }
                ReplyPart::Text { text, state: state.clone(), colors: colors.clone(), drawn: drawn.clone() }
            }
            (part, _) => {
                heights.forget(index);
                match part {
                    Part::Text(text) => {
                        let drawn = Rc::new(Drawn::default());
                        let shown = drawn.prepare(&text, cx);
                        let state = cx.new(|cx| TextViewState::markdown(&shown, cx));
                        // Long code is formatted in the background, and then has another height.
                        cx.observe(&state, |_, _, cx| cx.notify()).detach();
                        let colors = Rc::new(Colors::new(&state));
                        ReplyPart::Text { text, state, colors, drawn }
                    }
                    Part::File(path) => ReplyPart::File(path),
                    Part::Remote(url) => ReplyPart::Remote(url),
                }
            }
        });
        self.parts = parts.collect::<Vec<_>>().into();
    }
}

/// Whether older rows are read. `above` says for each entry above a drawn one, from that one up, whether there is
/// something to see of it. A page can have hidden entries only, and then the next one is read.
fn needs_older(has_older: bool, has_failed: bool, above: impl Iterator<Item = bool>) -> bool {
    has_older && !has_failed && above.filter(|shown| *shown).nth(ENOUGH_ABOVE - 1).is_none()
}

/// Whether an entry is a thought or a tool call. They are drawn as lines that can be unfolded, or not at all.
fn is_step(item: &Item) -> bool {
    matches!(item, Item::Tool(_) | Item::Thinking(_))
}

/// Whether there is something of an entry. A step that changed a routine, handed out a task or wrote to another agent
/// always shows that. What stands with that message already isn't shown twice.
pub(super) fn is_shown(item: &Item, shows_steps: bool) -> bool {
    if let Item::Ended(ended) = item {
        return !ended.is_matched;
    }
    shows_steps
        || !is_step(item)
        || item.saved().is_some()
        || item.handed().is_some()
        || item.asked().is_some()
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{
        kanban::tests::{call, created},
        transcript::Transcript,
    };
    use serde_json::{Value, json};

    #[test]
    fn older_rows_are_read_until_enough_is_shown_above() {
        let tool = |id: usize| json!({"role": "tool", "name": "terminal", "args": {}, "tool_call_id": id.to_string(), "content": "{}"});
        let reply = |id: usize| json!({"role": "assistant", "text": format!("Reply {id}")});
        let needs = |chat: &Transcript, has_older, has_failed| {
            let above = chat.entries().iter().rev().map(|entry| is_shown(&entry.item, false));
            needs_older(has_older, has_failed, above)
        };
        let mut chat = Transcript::default();
        chat.replace(&(0..ENOUGH_ABOVE - 1).map(reply).collect::<Vec<_>>());
        // Many steps don't count while they are hidden.
        chat.prepend(&(0..3 * ENOUGH_ABOVE).map(tool).collect::<Vec<_>>());
        assert!(needs(&chat, true, false));
        // A page that only has hidden rows doesn't end it.
        chat.prepend(&(0..ENOUGH_ABOVE).map(tool).collect::<Vec<_>>());
        assert!(needs(&chat, true, false));
        // The start of the chat does, and an error until the user tries again.
        assert!(!needs(&chat, false, false));
        assert!(!needs(&chat, true, true));
        chat.prepend(&[reply(0)]);
        assert!(!needs(&chat, true, false));
    }

    #[test]
    fn a_task_is_shown_also_without_the_steps() {
        let tool = |name: &str, args: Value, answer: Value| {
            let row =
                json!({"role": "tool", "name": name, "args": args, "tool_call_id": "a", "content": answer});
            let mut chat = Transcript::default();
            chat.replace(&[row]);
            chat.entries()[0].item.clone()
        };
        let shown = |item: Item| [false, true].map(|shows_steps| is_shown(&item, shows_steps));
        let args = || call("Paint the fence");
        assert_eq!(shown(tool("kanban_create", args(), created("t_1"))), [true, true]);
        // Its answer isn't known yet.
        assert_eq!(shown(tool("kanban_create", args(), Value::Null)), [true, true]);
        assert_eq!(shown(tool("kanban_create", args(), json!({"error": "No"}))), [false, true]);
        assert_eq!(shown(tool("kanban_show", json!({"task_id": "t_1"}), json!({"ok": true}))), [false, true]);
        assert_eq!(shown(Item::Thinking("Hm".into())), [false, true]);
        assert_eq!(shown(Item::Assistant("Yes".into())), [true, true]);
    }
}
