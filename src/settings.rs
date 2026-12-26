//! The settings page, for the machines that run Hermes and for how chats look.

pub mod defaults;
mod opened;

use self::{defaults::Defaults, opened::Opened};
use crate::{
    api::{Client, Session, SignInError},
    config::{self, Machine},
    device,
    fonts::{self, Font, Kind},
    preferences::Preferences,
    theme::{Mode, Palette, TEXT_SIZE, TEXT_SIZES, Theme, beside_text, loader, status_dot},
};
use gpui::{Context, Div, Entity, EventEmitter, FontWeight, SharedString, Window, div, prelude::*, rems};
use gpui_kit::component::{
    ActiveTheme, Disableable, Icon, IconName, IndexPath, Sizable,
    button::{Button, ButtonVariants},
    input::{Input, InputEvent, InputState},
    searchable_list::{SearchableListItem, SearchableVec},
    select::{Select, SelectEvent, SelectState},
    switch::Switch,
};

/// Longer lists can be searched.
const MAX_WITHOUT_SEARCH: usize = 15;

/// Letters that some fonts draw nearly the same.
const CODE_SAMPLE: &str = "let total = 0O + 1lI; // => != {}";

pub enum MachineState {
    Connecting,
    Connected,
    Failed(SharedString),
}

pub enum SettingsEvent {
    /// The password is in the keyring already.
    Saved {
        machine: Machine,
        session: Session,
    },
    /// The user wants to remove a machine, and has to be asked first.
    Remove(Machine),
    /// The machine with this id.
    Removed(SharedString),
    /// The user chose whether Hermes gets to know this computer.
    ComputerSwitched,
    Closed,
}

pub struct SettingsView {
    machines: Vec<(Machine, MachineState)>,
    problem: Option<SharedString>,
    /// Changes can't be saved.
    is_locked: bool,
    /// A Hermes that is connected has an inbox.
    has_inbox: bool,
    form: Option<Form>,
    /// The lists of fonts for text and for code, once they are read.
    fonts: Option<[Entity<Choices<Font>>; 2]>,
    size: Entity<Choices<TextSize>>,
    mode: Entity<Choices<Mode>>,
    defaults: Entity<Defaults>,
    opened: Entity<Opened>,
}

/// A list that can be searched.
type Choices<T> = SelectState<SearchableVec<T>>;

/// A size of the text in a list.
#[derive(Clone)]
struct TextSize(u8);

impl SearchableListItem for Mode {
    type Value = Self;

    fn title(&self) -> SharedString {
        self.name().into()
    }

    fn value(&self) -> &Self {
        self
    }
}

impl SearchableListItem for TextSize {
    type Value = u8;

    fn title(&self) -> SharedString {
        match self.0 {
            TEXT_SIZE => format!("{TEXT_SIZE} (default)").into(),
            size => size.to_string().into(),
        }
    }

    fn value(&self) -> &u8 {
        &self.0
    }
}

struct Form {
    /// The machine that is edited, or none for a new one.
    old: Option<Machine>,
    name: Entity<InputState>,
    url: Entity<InputState>,
    username: Entity<InputState>,
    password: Entity<InputState>,
    error: Option<SharedString>,
    /// The machine didn't answer, so the user can save it unchecked.
    can_skip_check: bool,
    is_saving: bool,
}

impl EventEmitter<SettingsEvent> for SettingsView {}

impl SettingsView {
    pub fn new(
        is_first_machine: bool,
        defaults: Entity<Defaults>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Self {
        let size = Preferences::of(cx).font_size;
        let sizes = TEXT_SIZES.map(TextSize).collect();
        let size = choices(sizes, &size, window, cx, |it, size| it.font_size = size);
        let mode = Preferences::of(cx).mode;
        let mode = choices(Mode::ALL.into(), &mode, window, cx, |it, mode| it.mode = mode);
        let mut this = Self {
            machines: Vec::new(),
            problem: None,
            is_locked: false,
            has_inbox: false,
            form: None,
            fonts: None,
            size,
            mode,
            defaults,
            opened: cx.new(|cx| Opened::new(window, cx)),
        };
        this.read_fonts(window, cx);
        if is_first_machine {
            this.edit(None, window, cx);
        }
        this
    }

    pub fn set_has_inbox(&mut self, has_inbox: bool, cx: &mut Context<Self>) {
        self.has_inbox = has_inbox;
        cx.notify();
    }

    pub fn set_machines(
        &mut self,
        machines: Vec<(Machine, MachineState)>,
        problem: Option<SharedString>,
        is_locked: bool,
        cx: &mut Context<Self>,
    ) {
        self.machines = machines;
        self.problem = problem;
        self.is_locked = is_locked;
        cx.notify();
    }

    fn read_fonts(&self, window: &mut Window, cx: &mut Context<Self>) {
        let reading = cx.background_spawn(async { fonts::installed() });
        cx.spawn_in(window, async move |this, cx| {
            let all = reading.await;
            this.update_in(cx, |this, window, cx| {
                let preferences = Preferences::of(cx);
                // The one in use stays in its list, whatever it is.
                let list = |kind, used: &Option<SharedString>| {
                    all.iter().filter(|font| font.is(kind) || font.value() == used).cloned().collect()
                };
                let (text, code) = (&preferences.main_font, &preferences.code_font);
                let (sans, mono) = (list(Kind::Sans, text), list(Kind::Mono, code));
                let text = choices(sans, text, window, cx, |it, font| it.main_font = font);
                let code = choices(mono, code, window, cx, |it, font| it.code_font = font);
                this.fonts = Some([text, code]);
                cx.notify();
            })
            .ok();
        })
        .detach();
    }

    /// How the whole app looks.
    fn appearance(&self, theme: Theme, cx: &mut Context<Self>) -> Div {
        let place = || div().w(rems(16.)).max_w_full();
        let list = |index: usize| match &self.fonts {
            Some(lists) => {
                let list = Select::new(&lists[index]).small().search_placeholder("Search fonts");
                place().child(list).into_any_element()
            }
            None => loader(12., theme.muted).into_any_element(),
        };
        let size = Select::new(&self.size).small();
        let mode = Select::new(&self.mode).small();
        let sample = div().font_family(cx.theme().mono_font_family.clone()).child(CODE_SAMPLE);
        let line = || div().border_b_1().border_color(theme.border);
        let card = card(theme).flex().flex_col().gap_3();
        div().flex().flex_col().gap_4().child(section("Appearance", None, theme)).child(
            card.child(choice(
                "Colors",
                "Each has a light and a dark mode.",
                place().child(palettes(cx)),
                theme,
            ))
            .child(line())
            .child(choice("Mode", "Auto follows your system.", place().child(mode), theme))
            .child(line())
            .child(choice("Font", "For everything but code.", list(0), theme))
            .child(line())
            .child(choice("Code font", sample, list(1), theme))
            .child(line())
            .child(choice(
                "Text size",
                "Everything else grows with it.",
                place().child(size),
                theme,
            )),
        )
    }

    /// Shows the form for a machine, or for a new one.
    fn edit(&mut self, old: Option<Machine>, window: &mut Window, cx: &mut Context<Self>) {
        let mut field = |value: &str, placeholder: &'static str, is_secret: bool| {
            let value = value.to_owned();
            let state = cx.new(|cx| {
                let mut state = InputState::new(window, cx).placeholder(placeholder).masked(is_secret);
                state.set_value(value, window, cx);
                state
            });
            cx.subscribe_in(&state, window, |this, _, event, _, cx| {
                if let InputEvent::PressEnter { .. } = event {
                    this.save(false, cx);
                }
            })
            .detach();
            state
        };
        let password_hint = if old.is_some() { "Leave empty to keep the current one" } else { "" };
        let form = Form {
            name: field(old.as_ref().map_or("", |it| &it.name), "My server", false),
            url: field(old.as_ref().map_or("", |it| &it.url), "https://hermes.example.com", false),
            username: field(old.as_ref().map_or("", |it| &it.username), "admin", false),
            password: field("", password_hint, true),
            old,
            error: None,
            can_skip_check: false,
            is_saving: false,
        };
        form.name.update(cx, |name, cx| name.focus(window, cx));
        self.form = Some(form);
        cx.notify();
    }

    /// Checks the form's login, and then saves the machine.
    fn save(&mut self, skip_check: bool, cx: &mut Context<Self>) {
        let is_locked = self.is_locked;
        let Some(form) = self.form.as_mut().filter(|form| !form.is_saving && !is_locked) else { return };
        form.error = None;
        form.can_skip_check = false;
        cx.notify();
        let text = |field: &Entity<InputState>| field.read(cx).value().trim().to_owned();
        let (name, username) = (text(&form.name), text(&form.username));
        let password = form.password.read(cx).value().to_string();
        let url = match config::address(&text(&form.url)) {
            Ok(url) => url,
            Err(error) => return form.error = Some(error.to_string().into()),
        };
        if username.is_empty() {
            return form.error = Some("Enter the username.".into());
        }
        let old = form.old.clone();
        if password.is_empty() && old.is_none() {
            return form.error = Some("Enter the password.".into());
        }
        if password.is_empty() && old.as_ref().is_some_and(|old| old.url != url) {
            // It must not go to another address unless the user means it.
            return form.error = Some("Enter the password again, because the address changed.".into());
        }
        let machine = Machine {
            id: old.as_ref().map_or_else(config::new_id, |old| old.id.clone()),
            name: if name.is_empty() { config::host(&url).into() } else { name.into() },
            url,
            username,
        };
        form.is_saving = true;
        // The view lives until this is done, even if the user closes the page.
        let this = cx.entity();
        cx.spawn(async move |_, cx| {
            let saved = async {
                let is_new_password = !password.is_empty();
                let password = match is_new_password {
                    true => password,
                    false => cx
                        .update(|cx| machine.read_password(cx))
                        .await
                        .map_err(|error| (format!("{error:#}"), false))?,
                };
                let config = machine.config(password.clone());
                let client = if skip_check {
                    None
                } else {
                    let config = config.clone();
                    let signing_in = cx.background_spawn(async move { Client::sign_in(&config) });
                    Some(signing_in.await.map_err(|error| match error {
                        SignInError::Refused(error) => (error.to_string(), false),
                        SignInError::Failed(error) => (error.to_string(), true),
                    })?)
                };
                if is_new_password {
                    let saving = cx.update(|cx| machine.save_password(&password, cx));
                    saving.await.map_err(|error| (format!("{error:#}"), false))?;
                }
                Ok(Session::new(config, client))
            };
            let saved = saved.await;
            this.update(cx, |this, cx| {
                match saved {
                    Ok(session) => {
                        this.form = None;
                        cx.emit(SettingsEvent::Saved { machine, session });
                    }
                    Err((error, can_skip_check)) => {
                        if let Some(form) = &mut this.form {
                            form.is_saving = false;
                            form.error = Some(error.into());
                            form.can_skip_check = can_skip_check;
                        }
                    }
                }
                cx.notify();
            });
        })
        .detach();
    }

    fn machine(&self, machine: &Machine, state: &MachineState, theme: Theme, cx: &mut Context<Self>) -> Div {
        let (color, status) = match state {
            MachineState::Connecting => (theme.warning, "Connecting…".into()),
            MachineState::Connected => (theme.success, "Connected".into()),
            MachineState::Failed(problem) => (theme.error, problem.clone()),
        };
        let is_busy = self.is_locked || self.form.as_ref().is_some_and(|form| form.is_saving);
        let (edited, removed) = (machine.clone(), machine.clone());
        let button = |name: &'static str| {
            Button::new(SharedString::from(format!("{name}-{}", machine.id))).small().disabled(is_busy)
        };
        let edit = button("edit")
            .on_click(cx.listener(move |this, _, window, cx| this.edit(Some(edited.clone()), window, cx)));
        let remove = button("remove").on_click(cx.listener(move |_, _, _, cx| {
            cx.emit(SettingsEvent::Remove(removed.clone()));
        }));
        let buttons = div().flex().flex_none().gap_2();
        let buttons = buttons.child(edit.outline().label("Edit")).child(remove.outline().label("Remove"));
        let about = format!("{} · {}", config::host(&machine.url), machine.username);
        card(theme)
            .flex()
            .items_center()
            .gap_4()
            .child(
                div()
                    .flex_1()
                    .min_w_0()
                    .flex()
                    .flex_col()
                    .gap_1()
                    .child(div().truncate().font_weight(FontWeight::SEMIBOLD).child(machine.name.clone()))
                    .child(div().text_xs().text_color(theme.muted).child(about))
                    .child(
                        div()
                            .flex()
                            .items_center()
                            .gap_2()
                            .text_xs()
                            .child(beside_text().child(status_dot(color)))
                            .child(div().min_w_0().child(status)),
                    ),
            )
            .child(buttons)
    }

    pub fn remove(&mut self, id: &SharedString, cx: &mut Context<Self>) {
        // Its form has nothing left to edit.
        self.form.take_if(|form| form.old.as_ref().is_some_and(|old| old.id == *id));
        cx.emit(SettingsEvent::Removed(id.clone()));
        cx.notify();
    }

    fn form(&self, form: &Form, theme: Theme, cx: &mut Context<Self>) -> Div {
        let field = |label: &'static str, input: Input| {
            let label = div().text_xs().text_color(theme.muted).child(label);
            div().flex().flex_col().gap_1().child(label).child(input.disabled(form.is_saving))
        };
        let title = if form.old.is_some() { "Edit machine" } else { "Add a machine" };
        let can_cancel = !self.machines.is_empty() && !form.is_saving;
        card(theme)
            .flex()
            .flex_col()
            .gap_3()
            .child(div().font_weight(FontWeight::SEMIBOLD).child(title))
            .child(field("Name", Input::new(&form.name)))
            .child(field("Address", Input::new(&form.url)))
            .child(field("Username", Input::new(&form.username)))
            .child(field("Password", Input::new(&form.password).mask_toggle()))
            .child(
                div()
                    .flex()
                    .gap_2()
                    .text_xs()
                    .text_color(theme.muted)
                    .child("The password is kept in the keyring of your system, and in no file of this app."),
            )
            .children(form.error.clone().map(|error| div().text_color(theme.error).child(error)))
            .child(
                div()
                    .flex()
                    .items_center()
                    .gap_2()
                    .child(
                        Button::new("save")
                            .primary()
                            .small()
                            .label(if form.is_saving { "Signing in…" } else { "Sign in and save" })
                            .disabled(form.is_saving || self.is_locked)
                            .on_click(cx.listener(|this, _, _, cx| this.save(false, cx))),
                    )
                    .when(form.can_skip_check, |row| {
                        let button = Button::new("skip").outline().small().label("Save anyway");
                        row.child(button.on_click(cx.listener(|this, _, _, cx| this.save(true, cx))))
                    })
                    .when(can_cancel, |row| {
                        let button = Button::new("cancel").ghost().small().label("Cancel");
                        row.child(button.on_click(cx.listener(|this, _, _, cx| {
                            this.form = None;
                            cx.notify();
                        })))
                    })
                    .when(form.is_saving, |row| row.child(loader(12., theme.accent))),
            )
    }
}

impl Render for SettingsView {
    fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let theme = Theme::of(cx);
        let machines: Vec<_> =
            self.machines.iter().map(|(machine, state)| self.machine(machine, state, theme, cx)).collect();
        let form = self.form.as_ref().map(|form| self.form(form, theme, cx));
        let has_form = form.is_some();
        div().id("settings").size_full().overflow_y_scroll().bg(theme.background).child(
            div()
                .w_full()
                .max_w(rems(40.))
                .mx_auto()
                .p_5()
                .flex()
                .flex_col()
                .gap_4()
                .child(
                    div()
                        .flex()
                        .items_center()
                        .child(div().flex_1().text_xl().font_weight(FontWeight::SEMIBOLD).child("Settings"))
                        .when(!self.machines.is_empty(), |row| {
                            row.child(
                                Button::new("close-settings")
                                    .ghost()
                                    .small()
                                    .icon(IconName::Close)
                                    .tooltip("Close the settings")
                                    .on_click(cx.listener(|_, _, _, cx| cx.emit(SettingsEvent::Closed))),
                            )
                        }),
                )
                .child(section(
                    "Machines",
                    Some("The computers that run your own Hermes. The list shows the chats of all of them."),
                    theme,
                ))
                .children(self.problem.clone().map(|problem| {
                    div()
                        .flex()
                        .items_center()
                        .gap_2()
                        .text_color(theme.error)
                        .child(Icon::new(IconName::CircleAlert).small())
                        .child(div().min_w_0().child(problem))
                }))
                .children(machines)
                .children(form)
                .when(!has_form, |page| {
                    let add =
                        Button::new("add").outline().small().icon(IconName::Plus).label("Add a machine");
                    page.child(
                        div().flex().child(
                            add.disabled(self.is_locked)
                                .on_click(cx.listener(|this, _, window, cx| this.edit(None, window, cx))),
                        ),
                    )
                })
                .when(!self.machines.is_empty(), |page| {
                    let page = page.child(self.defaults.clone());
                    let page = page.child(self.appearance(theme, cx).pt_4()).child(chats(theme, cx).pt_4());
                    let page = page.child(self.opened.clone());
                    page.children(self.has_inbox.then(|| notifications(theme, cx).pt_4()))
                }),
        )
    }
}

/// The start of a part of the page.
fn section(title: &'static str, about: Option<&str>, theme: Theme) -> Div {
    let title = div().font_weight(FontWeight::SEMIBOLD).child(title);
    let about = about.map(|about| div().text_color(theme.muted).child(about.to_owned()));
    div().flex().flex_col().gap_1().child(title).children(about)
}

/// What the user can choose for all chats.
fn chats(theme: Theme, cx: &mut Context<SettingsView>) -> Div {
    let preferences = Preferences::of(cx);
    let switch = Switch::new("steps").checked(preferences.shows_steps).on_change(cx.listener(
        move |_, shows_steps: &bool, _, cx| {
            Preferences::change(cx, |it| it.shows_steps = *shows_steps);
            cx.notify();
        },
    ));
    let about = "What Hermes does between its messages. Without it, a chat only says that Hermes works.";
    let steps = choice("Show thoughts and tool calls", about, switch, theme);
    let computer = device::is_supported().then(|| {
        let switch = Switch::new("computer").checked(preferences.offers_computer).on_change(cx.listener(
            move |_, offers_computer: &bool, _, cx| {
                Preferences::change(cx, |it| it.offers_computer = *offers_computer);
                cx.emit(SettingsEvent::ComputerSwitched);
                cx.notify();
            },
        ));
        let about = "Hermes then knows this computer's name and system, and your user name and home folder, in \
            all chats. A chat can run commands or use the screen only after you allow it there. If you turn this off, chats that \
            knew it may keep that.";
        choice("Let Hermes ask for this computer", about, switch, theme)
    });
    let line = computer.is_some().then(|| div().border_b_1().border_color(theme.border));
    let card = card(theme).flex().flex_col().gap_3().child(steps).children(line).children(computer);
    div().flex().flex_col().gap_4().child(section("Chats", None, theme)).child(card)
}

/// What the desktop is told.
fn notifications(theme: Theme, cx: &mut Context<SettingsView>) -> Div {
    let preferences = Preferences::of(cx);
    let switch = Switch::new("notifications").checked(preferences.notifies).on_change(cx.listener(
        move |_, notifies: &bool, _, cx| {
            Preferences::change(cx, |it| it.notifies = *notifies);
            cx.notify();
        },
    ));
    let about = "Tell the desktop when a routine has a new result";
    let results = choice("Results of routines", about, switch, theme);
    let text = preferences.notifies.then(|| {
        let switch = Switch::new("notification-text").checked(preferences.notifies_text).on_change(
            cx.listener(move |_, notifies_text: &bool, _, cx| {
                Preferences::change(cx, |it| it.notifies_text = *notifies_text);
                cx.notify();
            }),
        );
        let about = "It can be seen on the lock screen. Without it, a notification only says “New result”.";
        choice("Show the start of the result", about, switch, theme)
    });
    let line = text.is_some().then(|| div().border_b_1().border_color(theme.border));
    let card = card(theme).flex().flex_col().gap_3().child(results).children(line).children(text);
    div().flex().flex_col().gap_4().child(section("Notifications", None, theme)).child(card)
}

/// Something that the user can choose, with what it means below its name.
fn choice(name: &'static str, about: impl IntoElement, control: impl IntoElement, theme: Theme) -> Div {
    let about = div().text_xs().text_color(theme.muted).child(about);
    // In a narrow window, the control goes below the text.
    let text = div().flex_1().min_w(rems(10.)).flex().flex_col().gap_1().child(name).child(about);
    div().flex().flex_wrap().items_center().gap_x_4().gap_y_2().child(text).child(control)
}

/// A sample of each set of colors, in the mode that the app has now.
fn palettes(cx: &mut Context<SettingsView>) -> Div {
    let theme = Theme::of(cx);
    let chosen = Preferences::of(cx).palette;
    let button = |palette: Palette| {
        let is_chosen = palette == chosen;
        let name = div().text_xs().text_color(if is_chosen { theme.text } else { theme.muted });
        let content = div().w_full().flex().flex_col().items_center().gap_1();
        Button::new(palette.name())
            .ghost()
            .flex_1()
            .h_auto()
            .p_1()
            .when(is_chosen, |it| it.bg(theme.accent.opacity(0.14)))
            .on_click(cx.listener(move |_, _, _, cx| {
                Preferences::change(cx, |it| it.palette = palette);
                cx.notify();
            }))
            .child(content.child(sample(palette.theme(theme.is_dark))).child(name.child(palette.name())))
    };
    div().flex().gap_1().children(Palette::ALL.map(button))
}

/// The list, a chat and the line of its tab, as small as they can be.
fn sample(theme: Theme) -> Div {
    let list = div().w_3().h_full().bg(theme.panel).border_r_1().border_color(theme.border);
    let chat = div().flex_1().h_full().flex().flex_col();
    let text = div().flex_1().flex().items_center().justify_center().text_color(theme.text).child("Aa");
    div()
        .w_full()
        .h_8()
        .flex()
        .overflow_hidden()
        .rounded_sm()
        .border_1()
        .border_color(theme.border)
        .bg(theme.background)
        .child(list)
        .child(chat.child(div().h_0p5().bg(theme.accent)).child(text))
}

/// A list to choose from. What the user picks counts at once.
fn choices<T: SearchableListItem + 'static, V: 'static>(
    all: Vec<T>,
    current: &T::Value,
    window: &mut Window,
    cx: &mut Context<V>,
    choose: fn(&mut Preferences, T::Value),
) -> Entity<Choices<T>> {
    // The user may have removed a font since, and then has the default, which comes first.
    let is_known = all.iter().any(|it| it.value() == current);
    let has_search = all.len() > MAX_WITHOUT_SEARCH;
    let list = cx.new(|cx| {
        let mut list = SelectState::new(SearchableVec::new(all), None, window, cx).searchable(has_search);
        list.set_selected_index(Some(IndexPath::default()), window, cx);
        if is_known {
            list.set_selected_value(current, window, cx);
        }
        list
    });
    cx.subscribe(&list, move |_, _, SelectEvent::Confirm(picked), cx| {
        if let Some(picked) = picked.clone() {
            Preferences::change(cx, |it| choose(it, picked));
            cx.notify();
        }
    })
    .detach();
    list
}

/// A box with a part of a page.
pub fn card(theme: Theme) -> Div {
    div().p_4().rounded_md().border_1().border_color(theme.border).bg(theme.panel)
}
