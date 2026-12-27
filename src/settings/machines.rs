//! The machines that run Hermes, and the form for one.

use super::{SettingsEvent, SettingsView, card};
use crate::{
    api::{Client, Session, SignInError},
    config::{self, Machine},
    theme::{Theme, beside_text, loader, status_dot},
};
use gpui::{AnyElement, Context, Div, Entity, FontWeight, SharedString, Window, div, prelude::*};
use gpui_kit::component::{
    Disableable, Icon, IconName, Sizable,
    button::{Button, ButtonVariants},
    input::{Input, InputEvent, InputState},
};

const ABOUT: &str = "The computers that run your own Hermes. Chats from all of them are in one list.";

pub enum MachineState {
    Connecting,
    Connected,
    Failed(SharedString),
}

pub(super) struct Form {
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

impl SettingsView {
    pub(super) fn machines_page(&self, theme: Theme, cx: &mut Context<Self>) -> Vec<AnyElement> {
        let problem = self.problem.clone().map(|problem| {
            div()
                .flex()
                .items_center()
                .gap_2()
                .text_color(theme.error)
                .child(Icon::new(IconName::CircleAlert).small())
                .child(div().min_w_0().child(problem))
        });
        let machines = self.machines.iter().map(|(machine, state)| self.machine(machine, state, theme, cx));
        let machines: Vec<_> = machines.collect();
        let last = match &self.form {
            Some(form) => self.form(form, theme, cx),
            None => {
                let add = Button::new("add").outline().small().icon(IconName::Plus).label("Add a machine");
                let add = add.disabled(self.is_locked);
                div()
                    .flex()
                    .child(add.on_click(cx.listener(|this, _, window, cx| this.edit(None, window, cx))))
            }
        };
        let about = div().text_color(theme.muted).child(ABOUT);
        let parts = [about].into_iter().chain(problem).chain(machines).chain([last]);
        parts.map(IntoElement::into_any_element).collect()
    }

    /// Shows the form for a machine, or for a new one.
    pub(super) fn edit(&mut self, old: Option<Machine>, window: &mut Window, cx: &mut Context<Self>) {
        let mut field = |value: &str, placeholder: &'static str, is_secret: bool| {
            let value = value.to_owned();
            let state = cx.new(|cx| {
                let mut state = InputState::new(window, cx).placeholder(placeholder).masked(is_secret);
                state.set_value(value, window, cx);
                state
            });
            cx.subscribe_in(&state, window, |this, _, event, _, cx| {
                if let InputEvent::PressEnter { .. } = event {
                    this.save(false, false, cx);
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

    /// Checks the form's login, and then saves the machine. A new address or login of a machine is saved only once
    /// the user `is_asked`.
    pub fn save(&mut self, skip_check: bool, is_asked: bool, cx: &mut Context<Self>) {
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
        if !is_asked && old.as_ref().is_some_and(|old| !old.is_same_login(&machine)) {
            return cx.emit(SettingsEvent::Move { machine, skip_check });
        }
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
                            .on_click(cx.listener(|this, _, _, cx| this.save(false, false, cx))),
                    )
                    .when(form.can_skip_check, |row| {
                        let button = Button::new("skip").outline().small().label("Save anyway");
                        row.child(button.on_click(cx.listener(|this, _, _, cx| this.save(true, false, cx))))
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
