//! A terminal in a tile: a shell on the machine of Hermes, with all rights of the user that Hermes runs as.
//!
//! It opens only with a click of the user, and nothing of Hermes gets to it. Nothing that is typed or shown there is
//! written anywhere. The rules are in `docs/agents/terminal.md`.

mod clean;
mod connection;
mod keys;
mod links;
mod paint;
mod screen;

pub use connection::end_all;

use self::{
    connection::{Closed, End, Goal, Next, Out, Shell, after, after_failure, dial, follow},
    keys::Mouse,
    paint::{Grid, Place},
    screen::{Extent, Frame, Link, Own, Screen, Shared, Size, Spot},
};
use crate::{
    api::Session,
    ask,
    chat::{Key, Status},
    ids::{ProfileId, TerminalId},
    sign_ins::{self, SignIns},
    theme::{Ink, Theme, icon_slot, loader, parts},
};
use alacritty_terminal::{grid::Scroll, term::TermMode};
use async_channel::{Receiver, Sender};
use futures::{FutureExt, channel::oneshot, select_biased};
use gpui::{
    App, AsyncApp, Bounds, ClipboardItem, Context, Div, EntityInputHandler, EventEmitter, FocusHandle,
    KeyDownEvent, Modifiers, ModifiersChangedEvent, MouseButton, MouseDownEvent, MouseMoveEvent,
    MouseUpEvent, Pixels, ScrollDelta, ScrollEvent, SharedString, Task, UTF16Selection, WeakEntity, Window,
    div, prelude::*, rems,
};
use gpui_kit::component::{
    Icon, IconName, Sizable,
    button::{Button, ButtonVariants},
    menu::{ContextMenuExt, PopupMenu, PopupMenuItem},
};
use std::{ops::Range, rc::Rc, sync::Arc, time::Duration};

gpui::actions!(terminal, [Copy, Paste, PageUp, PageDown, Top, Bottom]);

/// Where the keys of a shell come before those of the app.
pub const CONTEXT: &str = "Terminal";

/// The pauses before each new try to get back to a shell. The last one repeats.
const PAUSES: [u64; 5] = [1, 2, 5, 10, 30];

/// The least time between two new sizes, since the shell draws its line again for each.
const RESIZE_PAUSE: Duration = Duration::from_millis(60);

/// How many lines the wheel moves with one step. A program counts the steps.
const WHEEL_LINES: f32 = 3.;

/// It is only for this run of the app, and never saved.
pub type TerminalKey = Key<TerminalId>;

pub enum TerminalEvent {
    /// Its tab looks different now.
    Changed,
}

/// What a terminal does now.
#[derive(Clone, Debug, PartialEq)]
enum State {
    /// Hermes starts a shell.
    Opening,
    Open,
    /// The connection was lost, and the app tries to get back to the same shell.
    Lost,
    Ended(End),
}

/// What the user does with the mouse.
#[derive(Clone, Debug, PartialEq)]
enum Press {
    Selecting,
    /// The program gets it.
    Sent(MouseButton),
    /// An address, which opens if the button goes up there too.
    Opening(String),
}

pub struct TerminalView {
    pub key: TerminalKey,
    /// The machine, if there are several.
    machine: Option<SharedString>,
    /// Tells it from others on the same machine with the same profile.
    number: usize,
    title: SharedString,
    session: Option<Session>,
    state: State,
    /// There was a shell, whose output is still there.
    has_output: bool,
    shell: Option<Shell>,
    screen: Arc<Shared>,
    out: Option<Sender<Out>>,
    changed: Sender<()>,
    /// The user typed something since the shell began.
    has_typed: bool,
    /// The provider whose sign-in the user wants to renew here.
    renewing: Option<SharedString>,
    focus: FocusHandle,
    /// What the input method has so far.
    marked: Option<SharedString>,
    place: Option<Place>,
    /// The last picture, and the state of the screen that it is of.
    frame: Option<(u64, Rc<Frame>)>,
    press: Option<Press>,
    /// The letter under the pointer.
    pointer: Option<Spot>,
    /// The address under the pointer, while the key for opening it is down.
    link: Option<Link>,
    /// What the wheel moved, but not a whole line yet.
    wheel_rest: f32,
    /// Keeps the next size back for a moment.
    resting: Option<Task<()>>,
    /// Ends a pause before the next try to connect.
    wake: Sender<()>,
    running: Task<()>,
    /// Counts what ran, so that nothing of an earlier shell gets into a later one.
    run: usize,
    _drawing: Task<()>,
}

impl EventEmitter<TerminalEvent> for TerminalView {}

impl TerminalView {
    /// Starts a shell at once, since the user has just asked for it.
    pub fn new(
        key: TerminalKey,
        machine: Option<SharedString>,
        number: usize,
        session: Option<Session>,
        renewing: Option<SharedString>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Self {
        let (changed, changes) = async_channel::bounded(1);
        // However much there is to read, the next picture comes with the next frame.
        let drawing = cx.spawn(async move |this, cx| {
            while changes.recv().await.is_ok() {
                if this.update(cx, |_, cx| cx.notify()).is_err() {
                    return;
                }
            }
        });
        let focus = cx.focus_handle();
        cx.on_focus(&focus, window, |this, _, cx| this.focused(true, cx)).detach();
        cx.on_blur(&focus, window, |this, _, cx| this.focused(false, cx)).detach();
        cx.observe_global::<Theme>(|this, cx| {
            this.screen.lock().set_own(own(cx));
            cx.notify();
        })
        .detach();
        if renewing.is_some() {
            let sign_ins = SignIns::of(cx);
            cx.observe(&sign_ins, |_, _, cx| cx.notify()).detach();
        }
        let mut this = Self {
            key,
            machine,
            number,
            title: SharedString::default(),
            session,
            state: State::Opening,
            has_output: false,
            shell: None,
            screen: Shared::new(Screen::new(Size::new(80, 24), own(cx))),
            out: None,
            changed,
            has_typed: false,
            renewing,
            focus,
            marked: None,
            place: None,
            frame: None,
            press: None,
            pointer: None,
            link: None,
            wheel_rest: 0.,
            resting: None,
            wake: async_channel::bounded(1).0,
            running: Task::ready(()),
            run: 0,
            _drawing: drawing,
        };
        this.title = title(this.machine.as_ref(), &this.key.profile, number);
        this.start(cx);
        this
    }

    pub fn title(&self) -> &SharedString {
        &self.title
    }

    pub fn number(&self) -> usize {
        self.number
    }

    /// The machine was renamed, or there are several now.
    pub fn set_machine(&mut self, machine: Option<SharedString>, cx: &mut Context<Self>) {
        if self.machine != machine {
            self.title = title(machine.as_ref(), &self.key.profile, self.number);
            self.machine = machine;
            cx.emit(TerminalEvent::Changed);
        }
    }

    /// Whether the user opened it for a new sign-in with this provider, and it still has its shell.
    pub fn is_to_renew(&self, provider: &str) -> bool {
        self.renewing.as_deref() == Some(provider) && !matches!(self.state, State::Ended(_))
    }

    pub fn status(&self) -> Status {
        match self.state {
            State::Opening | State::Lost => Status::Working,
            State::Open | State::Ended(_) => Status::Idle,
        }
    }

    pub fn focus(&self, window: &mut Window, cx: &mut App) {
        window.focus(&self.focus, cx);
    }

    fn is_open(&self) -> bool {
        self.state == State::Open
    }

    /// Whether something may be lost if the shell ends now.
    pub fn may_lose(&self) -> bool {
        let has_shell = matches!(self.state, State::Open | State::Lost);
        has_shell && self.has_typed && !waits_for_command(self.screen.lock().mode())
    }

    fn set_state(&mut self, state: State, cx: &mut Context<Self>) {
        if self.state != state {
            self.state = state;
            cx.emit(TerminalEvent::Changed);
            cx.notify();
        }
    }

    /// Begins a new shell, in place of the one that was here.
    fn start(&mut self, cx: &mut Context<Self>) {
        self.let_go(cx);
        self.screen.lock().reset();
        (self.has_output, self.has_typed, self.press, self.link) = (false, false, None, None);
        let Some(session) = self.session.clone() else {
            return self.set_state(State::Ended(End::Offline), cx);
        };
        self.set_state(State::Opening, cx);
        let (wake, woken) = async_channel::bounded(1);
        self.wake = wake;
        let line = Line {
            run: self.run,
            session,
            profile: self.key.profile.clone(),
            screen: self.screen.clone(),
            changed: self.changed.clone(),
            woken,
        };
        self.running = cx.spawn(async move |this, cx| line.keep(this, cx).await);
    }

    /// Has Hermes end the shell, if there is one. What was typed and didn't go out never does.
    fn let_go(&mut self, cx: &mut Context<Self>) {
        self.out = None;
        self.run += 1;
        let running = std::mem::replace(&mut self.running, Task::ready(()));
        match self.shell.take() {
            Some(shell) => cx.background_spawn(async move { shell.end().await }).detach(),
            // Hermes may just be starting it. Once it says which one it is, it is ended.
            None if self.state == State::Opening => running.detach(),
            None => {}
        }
    }

    /// The tab is closed.
    pub fn leave(&mut self, cx: &mut Context<Self>) {
        self.let_go(cx);
        self.state = State::Ended(End::Exited);
    }

    /// The machine is connected, maybe with a new login.
    pub fn connected(&mut self, session: Session, cx: &mut Context<Self>) {
        self.session = Some(session);
        self.wake.try_send(()).ok();
        cx.notify();
    }

    /// The machine has another address or login now. The shell belongs to the old one.
    pub fn moved(&mut self, cx: &mut Context<Self>) {
        self.session = None;
        if !matches!(self.state, State::Ended(_)) {
            self.let_go(cx);
            self.set_state(State::Ended(End::Moved), cx);
        }
    }

    fn opened(&mut self, shell: Shell, out: Sender<Out>, cx: &mut Context<Self>) {
        (self.shell, self.out, self.has_output) = (Some(shell), Some(out), true);
        self.set_state(State::Open, cx);
    }

    /// The connection ended. Keys that didn't go out are gone, and never sent to what comes next.
    fn closed(&mut self, state: State, cx: &mut Context<Self>) {
        self.out = None;
        self.marked = None;
        if let State::Ended(end) = &state {
            self.shell = None;
            // Hermes wrote there why.
            self.has_output |= *end == End::Broken;
        }
        self.set_state(state, cx);
    }

    fn tell(&self, bytes: Vec<u8>) {
        if let Some(out) = self.out.as_ref().filter(|_| self.is_open() && !bytes.is_empty()) {
            out.try_send(Out::Keys(bytes)).ok();
        }
    }

    /// Sends what the user typed. Without a connection, it goes nowhere, and the tab says so.
    fn send(&mut self, bytes: Vec<u8>, cx: &mut Context<Self>) {
        if !self.is_open() || bytes.is_empty() {
            return;
        }
        self.tell(bytes);
        self.has_typed = true;
        let mut screen = self.screen.lock();
        screen.unselect();
        screen.scroll_to(Scroll::Bottom);
        drop(screen);
        cx.notify();
    }

    fn focused(&mut self, is_focused: bool, cx: &mut Context<Self>) {
        if self.screen.lock().mode().contains(TermMode::FOCUS_IN_OUT) {
            self.tell(if is_focused { b"\x1b[I".to_vec() } else { b"\x1b[O".to_vec() });
        }
        cx.notify();
    }

    /// What is drawn in this place, and the letters of the address under the pointer.
    fn prepare(
        &mut self,
        size: Size,
        place: Place,
        cx: &mut Context<Self>,
    ) -> (Rc<Frame>, Vec<(usize, Range<usize>)>) {
        self.place = Some(place);
        let mut screen = self.screen.lock();
        if screen.size() != size && self.resting.is_none() {
            screen.resize(size);
            if let Some(out) = &self.out {
                out.try_send(Out::Size).ok();
            }
            self.resting = Some(cx.spawn(async move |this, cx| {
                cx.background_executor().timer(RESIZE_PAUSE).await;
                this.update(cx, |this, cx| {
                    this.resting = None;
                    cx.notify();
                })
                .ok();
            }));
        }
        let next = screen.next_frame(self.frame.as_ref().map(|(version, _)| *version));
        // What was there may have moved.
        if next.is_some() && self.link.is_some() {
            self.link = self.pointer.and_then(|spot| screen.link_at(spot));
        }
        drop(screen);
        if let Some((version, frame)) = next {
            self.frame = Some((version, Rc::new(frame)));
        }
        let frame = self.frame.as_ref().map(|(_, frame)| frame.clone()).unwrap_or_default();
        (frame, self.link.as_ref().map(|link| link.parts.clone()).unwrap_or_default())
    }

    fn key_down(&mut self, event: &KeyDownEvent, _: &mut Window, cx: &mut Context<Self>) {
        let mode = self.screen.lock().mode();
        if let Some(bytes) = keys::bytes(event, mode, cfg!(target_os = "macos")) {
            self.send(bytes, cx);
            cx.stop_propagation();
        }
    }

    /// Whether the program gets the mouse. With Shift, the app does.
    fn has_mouse(&self, window: &Window) -> bool {
        self.gives_mouse(window.modifiers())
    }

    fn gives_mouse(&self, modifiers: Modifiers) -> bool {
        self.is_open() && !modifiers.shift && self.screen.lock().mode().intersects(TermMode::MOUSE_MODE)
    }

    fn tell_mouse(&self, event: Mouse, spot: Spot, modifiers: Modifiers) {
        let (mode, size) = {
            let screen = self.screen.lock();
            (screen.mode(), screen.size())
        };
        let place = (spot.column.min(size.columns - 1), spot.row.min(size.rows - 1));
        self.tell(keys::mouse(event, place, modifiers, mode).unwrap_or_default());
    }

    fn mouse_down(&mut self, event: &MouseDownEvent, window: &mut Window, cx: &mut Context<Self>) {
        let Some(spot) = self.place.map(|place| place.spot(event.position)) else { return };
        self.focus(window, cx);
        cx.notify();
        let link = event.modifiers.secondary(cx) && event.button == MouseButton::Left;
        if let Some(link) = link.then(|| self.screen.lock().link_at(spot)).flatten() {
            self.press = Some(Press::Opening(link.url));
        } else if self.gives_mouse(event.modifiers) {
            self.press = Some(Press::Sent(event.button));
            self.tell_mouse(Mouse::Down(event.button), spot, event.modifiers);
        } else if event.button == MouseButton::Left {
            let mut screen = self.screen.lock();
            if event.modifiers.shift && screen.selected().is_some() {
                screen.select_to(spot);
            } else {
                screen.select(
                    [Extent::Letters, Extent::Word, Extent::Line][(event.click_count.max(1) - 1) % 3],
                    spot,
                );
            }
            drop(screen);
            self.press = Some(Press::Selecting);
        } else if event.button == MouseButton::Middle {
            #[cfg(any(target_os = "linux", target_os = "freebsd"))]
            if let Some(text) = cx.read_from_primary().and_then(|item| item.text()) {
                self.paste_text(&text, window, cx);
            }
        }
    }

    fn mouse_moved(&mut self, event: &MouseMoveEvent, is_over: bool, cx: &mut Context<Self>) {
        let Some(place) = self.place else { return };
        let spot = place.spot(event.position);
        let last = self.pointer.replace(spot);
        let has_moved = last.is_none_or(|last| (last.row, last.column) != (spot.row, spot.column));
        match self.press {
            Some(Press::Selecting) => {
                let mut screen = self.screen.lock();
                if event.position.y < place.origin.y {
                    screen.scroll(1);
                } else if spot.row >= screen.size().rows {
                    screen.scroll(-1);
                }
                screen.select_to(spot);
                drop(screen);
                cx.notify();
            }
            Some(Press::Sent(button)) if has_moved => {
                self.tell_mouse(Mouse::Moved(Some(button)), spot, event.modifiers);
            }
            None if has_moved && is_over && self.gives_mouse(event.modifiers) => {
                self.tell_mouse(Mouse::Moved(None), spot, event.modifiers);
            }
            _ => {}
        }
        if has_moved || !is_over {
            self.look_for_link(is_over && event.modifiers.secondary(cx), cx);
        }
    }

    fn look_for_link(&mut self, is_wanted: bool, cx: &mut Context<Self>) {
        let spot = self.pointer.filter(|_| is_wanted);
        let link = spot.and_then(|spot| self.screen.lock().link_at(spot));
        if self.link != link {
            self.link = link;
            cx.notify();
        }
    }

    fn mouse_up(&mut self, event: &MouseUpEvent, cx: &mut Context<Self>) {
        let Some(spot) = self.place.map(|place| place.spot(event.position)) else { return };
        match self.press.take() {
            Some(Press::Sent(button)) if button == event.button => {
                self.tell_mouse(Mouse::Up(button), spot, event.modifiers);
            }
            Some(Press::Selecting) if event.button == MouseButton::Left => {
                let selected = self.screen.lock().selected();
                #[cfg(any(target_os = "linux", target_os = "freebsd"))]
                if let Some(text) = &selected {
                    cx.write_to_primary(ClipboardItem::new_string(text.clone()));
                }
                if selected.is_none() {
                    self.screen.lock().unselect();
                    cx.notify();
                }
            }
            Some(Press::Opening(url)) if event.button == MouseButton::Left => {
                if self.screen.lock().link_at(spot).is_some_and(|link| link.url == url) {
                    cx.open_url(&url);
                }
            }
            other => self.press = other,
        }
    }

    fn wheel(&mut self, event: &ScrollEvent, cx: &mut Context<Self>) {
        let Some(place) = self.place else { return };
        self.wheel_rest += match event.delta {
            ScrollDelta::Lines(lines) => lines.y,
            ScrollDelta::Pixels(pixels) => pixels.y / place.cell.height,
        };
        let is_sent = self.gives_mouse(event.modifiers);
        let step = if is_sent { WHEEL_LINES } else { 1. };
        let steps = (self.wheel_rest / step).trunc();
        self.wheel_rest -= steps * step;
        let count = steps as i32;
        if count == 0 {
            return;
        }
        let mode = self.screen.lock().mode();
        if is_sent {
            let kind = if count > 0 { Mouse::WheelUp } else { Mouse::WheelDown };
            let spot = place.spot(event.position);
            (0..count.abs().min(100)).for_each(|_| self.tell_mouse(kind, spot, event.modifiers));
        } else if mode.contains(TermMode::ALT_SCREEN) {
            if mode.contains(TermMode::ALTERNATE_SCROLL) {
                self.tell(keys::arrows(count.clamp(-100, 100), mode));
            }
        } else {
            self.scroll(|screen| screen.scroll(count), cx);
        }
    }

    fn scroll(&mut self, scroll: impl FnOnce(&mut Screen), cx: &mut Context<Self>) {
        scroll(&mut self.screen.lock());
        cx.notify();
    }

    fn copy(&mut self, cx: &mut Context<Self>) {
        if let Some(text) = self.screen.lock().selected() {
            cx.write_to_clipboard(ClipboardItem::new_string(text));
        }
    }

    fn paste(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if let Some(text) = cx.read_from_clipboard().and_then(|item| item.text()) {
            self.paste_text(&text, window, cx);
        }
    }

    /// Pastes a text. A program that doesn't tell a paste from the keyboard would run each line at once, so the user is
    /// asked first.
    fn paste_text(&mut self, text: &str, window: &mut Window, cx: &mut Context<Self>) {
        let text = clean::pasted(text);
        if !self.is_open() || text.is_empty() {
            return;
        }
        let is_marked = self.screen.lock().mode().contains(TermMode::BRACKETED_PASTE);
        let lines = text.split('\r').filter(|line| !line.is_empty()).count();
        if is_marked {
            return self.send(format!("\x1b[200~{text}\x1b[201~").into_bytes(), cx);
        }
        if !text.contains('\r') {
            return self.send(text.into_bytes(), cx);
        }
        let (this, shell) = (cx.weak_entity(), self.shell.clone());
        let act = move |cx: &mut App| {
            this.update(cx, |this, cx| {
                // It was meant for this shell, and not for the next one.
                if this.shell == shell {
                    this.send(text.clone().into_bytes(), cx);
                }
            })
            .ok();
        };
        ask::confirm(what_is_pasted(lines).0, what_is_pasted(lines).1, "Paste", window, cx, act);
    }

    fn menu(&self, menu: PopupMenu, this: WeakEntity<Self>, window: &Window) -> PopupMenu {
        let spot = self.place.map(|place| place.spot(window.mouse_position()));
        let link = spot.and_then(|spot| self.screen.lock().link_at(spot));
        let has_text = self.screen.lock().selected().is_some();
        let (copied, pasted) = (this.clone(), this);
        let copy = PopupMenuItem::new("Copy").disabled(!has_text).on_click(move |_, _, cx| {
            copied.update(cx, |this, cx| this.copy(cx)).ok();
        });
        let paste = PopupMenuItem::new("Paste").disabled(!self.is_open()).on_click(move |_, window, cx| {
            pasted.update(cx, |this, cx| this.paste(window, cx)).ok();
        });
        let menu = menu.item(copy).item(paste);
        let Some(Link { url, .. }) = link else { return menu };
        let copied = url.clone();
        let open = PopupMenuItem::new("Open link").on_click(move |_, _, cx| cx.open_url(&url));
        let copy = PopupMenuItem::new("Copy link").on_click(move |_, _, cx| {
            cx.write_to_clipboard(ClipboardItem::new_string(copied.clone()));
        });
        menu.separator().item(open).item(copy)
    }

    /// Says above the terminal why the user opened it, as long as that is so.
    fn renewal(&self, theme: Theme, cx: &mut Context<Self>) -> Option<Div> {
        let provider = self.renewing.clone()?;
        let (machine, profile) = (self.key.machine.clone(), self.key.profile.clone());
        if !SignIns::of(cx).read(cx).is_stale(&machine, &profile, &provider) {
            return None;
        }
        let sign = Icon::new(IconName::TriangleAlert).xsmall().text_color(theme.warning);
        let button = Button::new("renew-here").xsmall();
        let button = sign_ins::renew_button(button, machine, provider.clone(), vec![profile]);
        let text = div().flex_1().min_w_0().truncate().child(sign_ins::title(&provider, cx));
        let line = div().flex().flex_none().items_center().gap_2().px_3().py_2().text_xs();
        let line = line.border_b_1().border_color(theme.border).bg(theme.panel);
        Some(line.child(icon_slot().h(rems(1.)).child(sign)).child(text).child(button))
    }

    /// Says why the terminal doesn't go on: below it, or in its place if there was no shell.
    fn notice(&self, theme: Theme, cx: &mut Context<Self>) -> Option<Div> {
        let machine = self.machine.as_ref().map_or("The machine".into(), |name| format!("“{name}”"));
        let (sign, text, button) = match &self.state {
            State::Opening | State::Open => return None,
            State::Lost => {
                let text = "The connection was lost, and the app tries to get back to this shell. Hermes keeps it for \
                            15 minutes. What you typed last may not have arrived, and what you type now isn't sent.";
                (loader(12., theme.accent).into_any_element(), text.to_owned(), None)
            }
            State::Ended(end) => {
                let is_plain = *end == End::Exited;
                let color = if is_plain { theme.muted } else { theme.warning };
                let icon = if is_plain { IconName::Info } else { IconName::TriangleAlert };
                let label = if self.has_output { "New shell" } else { "Try again" };
                let button = Button::new("new-shell").small().primary().label(label);
                let button = button.on_click(cx.listener(|this, _, window, cx| {
                    this.start(cx);
                    this.focus(window, cx);
                }));
                (
                    Icon::new(icon).xsmall().text_color(color).into_any_element(),
                    says(end, &machine),
                    Some(button),
                )
            }
        };
        if !self.has_output {
            // There is nothing else to see.
            let text = div().max_w(rems(26.)).text_center().child(text);
            let all = div().size_full().flex().flex_col().items_center().justify_center().gap_3().p_3();
            return Some(all.child(sign).child(text).children(button));
        }
        let text = div().flex_1().min_w(rems(9.)).child(text);
        let words = div().flex().flex_1().min_w(rems(10.)).gap_2().child(icon_slot().child(sign)).child(text);
        let bar = div().flex().flex_none().flex_wrap().items_center().gap_2().p_3();
        let bar = bar.border_t_1().border_color(theme.border).bg(theme.panel);
        Some(bar.child(words).children(button))
    }
}

/// Whether a shell waits for a command, as far as the app can know. It says so by asking for marks around a paste. One
/// that is too old for that, or in which a program runs, doesn't.
fn waits_for_command(mode: TermMode) -> bool {
    mode.contains(TermMode::BRACKETED_PASTE) && !mode.contains(TermMode::ALT_SCREEN)
}

/// The colors that a program gets to know.
fn own(cx: &App) -> Own {
    let theme = Theme::of(cx);
    Own { text: parts(theme.ink(Ink::Text)), background: parts(theme.ink(Ink::Back)) }
}

/// The machine comes first, since a long title is cut at its end.
fn title(machine: Option<&SharedString>, profile: &ProfileId, number: usize) -> SharedString {
    let machine = machine.map(|name| format!("{name}: ")).unwrap_or_default();
    let number = if number > 1 { format!(" {number}") } else { String::new() };
    let profile = if &**profile == sign_ins::DEFAULT { String::new() } else { format!(" ({profile})") };
    format!("{machine}Terminal{number}{profile}").into()
}

fn what_is_pasted(lines: usize) -> (&'static str, String) {
    let end = "The program in this terminal can't tell a paste from the keyboard, so it gets";
    match lines {
        0 | 1 => {
            ("Paste a line break?", format!("{end} the line at once, as if you pressed Enter after it."))
        }
        _ => (
            "Paste several lines?",
            format!("{end} {lines} lines at once, as if you pressed Enter after each."),
        ),
    }
}

/// Why there is no shell, and what to do.
fn says(end: &End, machine: &str) -> String {
    match end {
        End::Exited => "The shell ended.".into(),
        End::Expired => {
            "Hermes doesn't have this shell any more. Without a connection, it keeps one for 15 minutes."
                .into()
        }
        End::Taken => "This shell is connected elsewhere now.".into(),
        End::Refused => format!("{machine} refused the connection to its terminal."),
        End::Full => format!("{machine} has as many terminals open as it takes. Close one, and try again."),
        End::Broken => "Hermes couldn't start a shell.".into(),
        End::Missing => {
            format!("{machine} has no terminal. Its Hermes may be too old for it, or have it turned off.")
        }
        End::SignedOut(why) | End::Failed(why) => why.clone(),
        End::Offline => format!("{machine} isn't connected."),
        End::Moved => {
            format!("The address or the login of {machine} was changed, so the app ended this shell.")
        }
    }
}

/// What the task needs that keeps a terminal connected to one shell.
struct Line {
    run: usize,
    session: Session,
    profile: ProfileId,
    screen: Arc<Shared>,
    changed: Sender<()>,
    woken: Receiver<()>,
}

impl Line {
    /// Tells the tab something, if it still waits for this shell. Returns whether it does.
    fn tell(
        &self,
        this: &WeakEntity<TerminalView>,
        cx: &mut AsyncApp,
        tell: impl FnOnce(&mut TerminalView, &mut Context<TerminalView>),
    ) -> bool {
        let is_told = this.update(cx, |this, cx| {
            let is_it = this.run == self.run;
            if is_it {
                tell(this, cx);
            }
            is_it
        });
        is_told.unwrap_or(false)
    }

    async fn keep(mut self, this: WeakEntity<TerminalView>, cx: &mut AsyncApp) {
        let mut shell = None::<Shell>;
        let (mut tries, mut refused) = (0, 0);
        loop {
            if let Ok(Some(session)) = this.read_with(cx, |this, _| this.session.clone()) {
                self.session = session;
            }
            let (session, profile) = (self.session.clone(), self.profile.clone());
            let (screen, known) = (self.screen.clone(), shell.clone());
            let dialing = cx.background_spawn(async move {
                let goal = known.as_ref().map_or(Goal::New, Goal::Known);
                dial(&session, &profile, goal, || screen.size()).await
            });
            let next = match dialing.await {
                Err(failure) => {
                    refused += usize::from(failure == connection::Failure::Refused);
                    after_failure(failure, shell.is_some(), refused)
                }
                Ok(socket) => {
                    let (out, to_send) = async_channel::unbounded();
                    let (opened, is_opened) = oneshot::channel();
                    let of = (self.session.clone(), self.profile.clone());
                    let (screen, changed) = (self.screen.clone(), self.changed.clone());
                    let following = cx.background_spawn(async move {
                        follow(socket, of, &screen, to_send, opened, changed).await
                    });
                    if let Ok(new) = is_opened.await {
                        (tries, refused) = (0, 0);
                        if shell.replace(new.clone()).is_some_and(|old| old != new) {
                            // Nobody asked for another shell.
                            cx.background_spawn(async move { new.end().await }).await;
                            self.tell(&this, cx, |this, cx| this.closed(State::Ended(End::Expired), cx));
                            return;
                        }
                        let opened = |this: &mut TerminalView, cx: &mut Context<TerminalView>| {
                            this.opened(new.clone(), out, cx);
                        };
                        if !self.tell(&this, cx, opened) {
                            // The tab was closed or began anew meanwhile.
                            return cx.background_spawn(async move { new.end().await }).await;
                        }
                    }
                    let closed: Closed = following.await;
                    after(&closed, shell.is_some())
                }
            };
            let state = match &next {
                Next::Again => State::Lost,
                Next::Stop(end) => State::Ended(end.clone()),
            };
            let is_here = self.tell(&this, cx, |this, cx| this.closed(state, cx));
            if next != Next::Again || !is_here {
                match (shell, &next) {
                    // Hermes may still have it, though the app can't get back to it.
                    (
                        Some(shell),
                        Next::Stop(End::Refused | End::SignedOut(_) | End::Missing | End::Failed(_)),
                    )
                    | (Some(shell), Next::Again) => {
                        cx.background_spawn(async move { shell.end().await }).await;
                    }
                    (Some(shell), _) => shell.forget(),
                    (None, _) => {}
                }
                return;
            }
            let pause = Duration::from_secs(PAUSES[tries.min(PAUSES.len() - 1)]);
            tries += 1;
            while self.woken.try_recv().is_ok() {}
            let mut timer = cx.background_executor().timer(pause).fuse();
            select_biased! {
                _ = timer => {}
                result = self.woken.recv().fuse() => if result.is_err() { return },
            }
        }
    }
}

/// Text comes from here: letters, dead keys and input methods.
impl EntityInputHandler for TerminalView {
    fn text_for_range(
        &mut self,
        _: Range<usize>,
        _: &mut Option<Range<usize>>,
        _: &mut Window,
        _: &mut Context<Self>,
    ) -> Option<String> {
        None
    }

    fn selected_text_range(
        &mut self,
        _: bool,
        _: &mut Window,
        _: &mut Context<Self>,
    ) -> Option<UTF16Selection> {
        Some(UTF16Selection { range: 0..0, reversed: false })
    }

    fn marked_text_range(&self, _: &mut Window, _: &mut Context<Self>) -> Option<Range<usize>> {
        self.marked.as_ref().map(|text| 0..text.encode_utf16().count())
    }

    fn unmark_text(&mut self, _: &mut Window, cx: &mut Context<Self>) {
        self.marked = None;
        cx.notify();
    }

    fn replace_text_in_range(
        &mut self,
        _: Option<Range<usize>>,
        text: &str,
        _: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.marked = None;
        self.send(text.replace(char::is_control, "").into_bytes(), cx);
        cx.notify();
    }

    fn replace_and_mark_text_in_range(
        &mut self,
        _: Option<Range<usize>>,
        text: &str,
        _: Option<Range<usize>>,
        _: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let text = text.replace(char::is_control, "");
        self.marked = (!text.is_empty()).then(|| text.into());
        cx.notify();
    }

    fn bounds_for_range(
        &mut self,
        _: Range<usize>,
        _: Bounds<Pixels>,
        _: &mut Window,
        _: &mut Context<Self>,
    ) -> Option<Bounds<Pixels>> {
        let (place, (_, frame)) = (self.place?, self.frame.as_ref()?);
        let cursor = frame.cursor?;
        let (width, height) =
            (place.cell.width * cursor.column as f32, place.cell.height * cursor.row as f32);
        Some(Bounds::new(place.origin + gpui::point(width, height), place.cell))
    }

    fn character_index_for_point(
        &mut self,
        _: gpui::Point<Pixels>,
        _: &mut Window,
        _: &mut Context<Self>,
    ) -> Option<usize> {
        None
    }
}

impl Render for TerminalView {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let theme = Theme::of(cx);
        let view = cx.entity();
        let is_opening = self.state == State::Opening;
        let grid = div()
            .id("grid")
            .relative()
            .flex_1()
            .min_h_0()
            .p_2()
            .key_context(CONTEXT)
            .track_focus(&self.focus)
            .on_key_down(cx.listener(Self::key_down))
            .on_modifiers_changed(cx.listener(|this, event: &ModifiersChangedEvent, _, cx| {
                this.look_for_link(event.modifiers.secondary(cx), cx);
            }))
            .on_action(cx.listener(|this, _: &Copy, _, cx| this.copy(cx)))
            .on_action(cx.listener(|this, _: &Paste, window, cx| this.paste(window, cx)))
            .on_action(
                cx.listener(|this, _: &PageUp, _, cx| this.scroll(|it| it.scroll_to(Scroll::PageUp), cx)),
            )
            .on_action(
                cx.listener(|this, _: &PageDown, _, cx| this.scroll(|it| it.scroll_to(Scroll::PageDown), cx)),
            )
            .on_action(cx.listener(|this, _: &Top, _, cx| this.scroll(|it| it.scroll_to(Scroll::Top), cx)))
            .on_action(
                cx.listener(|this, _: &Bottom, _, cx| this.scroll(|it| it.scroll_to(Scroll::Bottom), cx)),
            )
            .child(Grid(view.clone()))
            .when(is_opening, |grid| {
                let sign = div().absolute().inset_0().flex().items_center().justify_center();
                grid.child(sign.child(loader(16., theme.accent)))
            });
        let grid = match self.has_mouse(window) {
            true => grid.into_any_element(),
            false => {
                let menu = move |menu: PopupMenu, window: &mut Window, cx: &mut Context<PopupMenu>| {
                    view.read(cx).menu(menu, view.downgrade(), window)
                };
                grid.context_menu(menu).into_any_element()
            }
        };
        div()
            .size_full()
            .flex()
            .flex_col()
            .bg(theme.background)
            .children(self.renewal(theme, cx))
            .when(self.has_output || is_opening, |view| view.child(grid))
            .children(self.notice(theme, cx))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_title_says_where_it_is() {
        let of = |machine: Option<&str>, profile: &str, number| {
            title(machine.map(|it| it.to_owned().into()).as_ref(), &profile.into(), number)
        };
        assert_eq!(of(None, "default", 1), "Terminal");
        assert_eq!(of(None, "default", 2), "Terminal 2");
        assert_eq!(of(None, "work", 1), "Terminal (work)");
        assert_eq!(of(Some("Home"), "default", 1), "Home: Terminal");
        assert_eq!(of(Some("Home"), "work", 3), "Home: Terminal 3 (work)");
    }

    #[test]
    fn knows_when_a_shell_waits() {
        let after = |output: &str| {
            let own = Own { text: [0; 3], background: [0; 3] };
            let shared = Shared::new(Screen::new(Size::new(80, 24), own));
            shared.read(output.as_bytes());
            let mode = shared.lock().mode();
            waits_for_command(mode)
        };
        assert!(after("\x1b[?2004hdemo$ "));
        assert!(!after("demo$ "), "an old shell doesn't say it");
        assert!(!after("\x1b[?2004hdemo$ sleep 9\r\n\x1b[?2004l"), "a command runs");
        assert!(!after("\x1b[?2004h\x1b[?1049h"), "a program has the whole screen");
    }

    #[test]
    fn says_why_there_is_no_shell() {
        assert_eq!(says(&End::Offline, "“Home”"), "“Home” isn't connected.");
        assert_eq!(says(&End::Failed("Hermes doesn't answer.".into()), "“Home”"), "Hermes doesn't answer.");
        assert!(says(&End::Missing, "“Home”").contains("too old"));
        assert_eq!(what_is_pasted(1).0, "Paste a line break?");
        assert!(what_is_pasted(3).1.contains("3 lines"));
    }
}
