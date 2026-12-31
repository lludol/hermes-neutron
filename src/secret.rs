//! The fields for passwords and codes that Hermes asks for. What the user types goes to Hermes, and nowhere
//! else: no log, no file, and no error.

use crate::{
    chat::cards::{card_button, card_buttons},
    ids::RequestId,
    theme::Theme,
    transcript::{Field, Secret},
};
use gpui::{App, Context, Entity, EventEmitter, SharedString, Window, div, prelude::*};
use gpui_kit::component::{
    Disableable, Sizable,
    button::ButtonVariants,
    input::{Input, InputEvent, InputState},
};
use serde_json::json;
use std::collections::BTreeMap;

/// The user's answer. It is empty if the user doesn't want to give one.
pub struct SecretEvent(pub String);

pub struct Fields {
    /// The prompt that they are for.
    pub id: RequestId,
    secret: Secret,
    inputs: Vec<Entity<InputState>>,
    /// Without a connection, nothing can be sent.
    is_live: bool,
}

impl EventEmitter<SecretEvent> for Fields {}

impl Fields {
    pub fn new(id: RequestId, secret: Secret, window: &mut Window, cx: &mut Context<Self>) -> Self {
        let names: &[_] = match &secret {
            Secret::Sudo { .. } => &[("Password", true)],
            Secret::Variable { .. } => &[("Value", true)],
            Secret::Unlock { .. } => &[("Master password", true)],
            Secret::Code { .. } => &[("Code", false)],
            Secret::Login { .. } => &[("Email or username", false), ("Password", true)],
        };
        let inputs = names.iter().map(|(name, is_masked)| {
            let input = cx.new(|cx| InputState::new(window, cx).placeholder(*name).masked(*is_masked));
            cx.subscribe_in(&input, window, |this, input, event, window, cx| match event {
                InputEvent::PressEnter { .. } => this.enter(input, window, cx),
                InputEvent::Change => cx.notify(),
                _ => {}
            })
            .detach();
            input
        });
        let inputs = inputs.collect();
        Self { id, secret, inputs, is_live: true }
    }

    pub fn set_live(&mut self, is_live: bool, cx: &mut Context<Self>) {
        if self.is_live != is_live {
            self.is_live = is_live;
            cx.notify();
        }
    }

    pub fn focus(&self, window: &mut Window, cx: &mut Context<Self>) {
        self.inputs[0].update(cx, |input, cx| input.focus(window, cx));
    }

    /// Goes to the next field, or sends them after the last one.
    fn enter(&self, input: &Entity<InputState>, window: &mut Window, cx: &mut Context<Self>) {
        let next = self.inputs.iter().position(|it| it == input).and_then(|it| self.inputs.get(it + 1));
        match next {
            Some(next) => next.update(cx, |next, cx| next.focus(window, cx)),
            None => self.send(cx),
        }
    }

    fn can_send(&self, cx: &Context<Self>) -> bool {
        self.is_live && self.inputs.iter().all(|input| !input.read(cx).value().is_empty())
    }

    fn send(&self, cx: &mut Context<Self>) {
        if self.can_send(cx) {
            let values: Vec<_> = self.inputs.iter().map(|input| input.read(cx).value()).collect();
            cx.emit(SecretEvent(answer(&self.secret, &values)));
        }
    }
}

/// The fields for what an app or a server needs, such as its key. They stand among what a card says about it, whose buttons
/// send the values.
pub struct Values {
    fields: Vec<(Field, Entity<InputState>)>,
}

impl Values {
    pub fn new(fields: &[Field], window: &mut Window, cx: &mut Context<Self>) -> Self {
        let fields = fields.iter().map(|field| {
            let default = field.default.clone();
            let input = cx.new(|cx| {
                let input =
                    InputState::new(window, cx).placeholder(field.name.clone()).masked(field.is_secret);
                input.default_value(default)
            });
            cx.subscribe(&input, |_, _, event, cx| {
                if matches!(event, InputEvent::Change) {
                    cx.notify();
                }
            })
            .detach();
            (field.clone(), input)
        });
        let fields = fields.collect();
        Self { fields }
    }

    pub fn is_for(&self, fields: &[Field]) -> bool {
        self.fields.iter().map(|(field, _)| field).eq(fields)
    }

    /// Whether nothing is missing that Hermes needs.
    pub fn is_complete(&self, cx: &App) -> bool {
        let is_there = |input: &Entity<InputState>| !input.read(cx).value().trim().is_empty();
        self.fields.iter().all(|(field, input)| !field.is_required || is_there(input))
    }

    /// What the user typed, by the names of the fields. What is empty isn't sent.
    pub fn read(&self, cx: &App) -> BTreeMap<String, String> {
        let values = self.fields.iter().map(|(field, input)| (field.name.clone(), input.read(cx).value()));
        let values = values.filter(|(_, value)| !value.trim().is_empty());
        values.map(|(name, value)| (name, value.to_string())).collect()
    }
}

impl Render for Values {
    fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let theme = Theme::of(cx);
        let fields = self.fields.iter().map(|(field, input)| {
            let label = if field.text.is_empty() { field.name.clone() } else { field.text.clone() };
            let label = if field.is_required { label } else { format!("{label} (optional)") };
            div()
                .flex()
                .flex_col()
                .gap_1()
                .child(div().text_xs().text_color(theme.muted).child(label))
                .child(Input::new(input).small().when(field.is_secret, Input::mask_toggle))
        });
        let fields = fields.collect::<Vec<_>>();
        let hint = "Hermes saves this on its machine. Its model doesn't see it.";
        div()
            .flex()
            .flex_col()
            .gap_2()
            .children(fields)
            .child(div().text_xs().text_color(theme.muted).child(hint))
    }
}

/// What the gateway wants to have for the values of the fields.
fn answer(secret: &Secret, values: &[SharedString]) -> String {
    match (secret, values) {
        (Secret::Login { .. }, [name, password]) => {
            json!({"identifier": name.trim(), "password": password.as_str()}).to_string()
        }
        (Secret::Code { .. }, [code]) => code.trim().to_owned(),
        _ => values.concat(),
    }
}

pub fn title(secret: &Secret) -> String {
    let or = |name: &str, other: &str| if name.is_empty() { other.to_owned() } else { name.to_owned() };
    match secret {
        Secret::Sudo { .. } => "Hermes needs the administrator password".into(),
        Secret::Variable { name, .. } => format!("Hermes needs {}", or(name, "a value")),
        Secret::Unlock { vault } => format!("Unlock {}?", or(vault, "your passwords")),
        Secret::Code { site, .. } => format!("Hermes needs the code from {}", or(site, "the site")),
        Secret::Login { site, .. } => format!("Hermes needs your login for {}", or(site, "a site")),
    }
}

/// What the user has to know before answering.
pub fn text(secret: &Secret) -> Option<String> {
    let text = match secret {
        Secret::Sudo { command } if command.is_empty() => {
            "It doesn't say for which command. Skip it if you don't expect this.".into()
        }
        Secret::Sudo { .. } => "It wants to run this command with sudo on its machine.".into(),
        Secret::Variable { text, .. } => text.clone(),
        Secret::Unlock { .. } => "It wants to sign in to a site with a login that is saved there.".into(),
        Secret::Code { hint, .. } => hint.clone(),
        Secret::Login { origin, .. } if origin.is_empty() => String::new(),
        Secret::Login { origin, .. } => format!("It is at the sign-in page of {origin}."),
    };
    (!text.is_empty()).then_some(text)
}

/// Where the answer goes.
fn hint(secret: &Secret) -> &'static str {
    match secret {
        Secret::Sudo { .. } => {
            "Hermes keeps it in memory, for this and later sudo commands in this chat. Its model doesn't see it."
        }
        Secret::Variable { .. } => "Hermes saves it on its machine. Its model doesn't see it.",
        Secret::Unlock { .. } => "Hermes doesn't save it, and its model doesn't see it.",
        Secret::Code { .. } => "Hermes types it into the page. Its model doesn't see it.",
        Secret::Login { .. } => {
            "Hermes saves it encrypted on its machine. Its model doesn't see the password."
        }
    }
}

impl Render for Fields {
    fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let theme = Theme::of(cx);
        let label = match &self.secret {
            Secret::Unlock { .. } => "Unlock",
            Secret::Login { .. } => "Save and sign in",
            Secret::Variable { .. } => "Save",
            _ => "Send",
        };
        let inputs = self.inputs.iter().map(|input| {
            let is_masked = !matches!(self.secret, Secret::Code { .. }) && Some(input) == self.inputs.last();
            Input::new(input).small().when(is_masked, Input::mask_toggle)
        });
        let inputs = inputs.collect::<Vec<_>>();
        div()
            .flex()
            .flex_col()
            .gap_3()
            .children(inputs)
            .child(div().text_xs().text_color(theme.muted).child(hint(&self.secret)))
            .child(
                card_buttons()
                    .child(
                        card_button("send-secret", label)
                            .primary()
                            // Its label is cut off in a narrow tile.
                            .when(matches!(self.secret, Secret::Login { .. }), |button| {
                                button.tooltip("Saves this login, and signs in with it")
                            })
                            .disabled(!self.can_send(cx))
                            .on_click(cx.listener(|this, _, _, cx| this.send(cx))),
                    )
                    .child(
                        card_button("skip-secret", "Skip")
                            .outline()
                            .disabled(!self.is_live)
                            .on_click(cx.listener(|_, _, _, cx| cx.emit(SecretEvent(String::new())))),
                    ),
            )
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn answers_as_the_gateway_wants_it() {
        let login = Secret::Login { site: "a".into(), origin: String::new() };
        assert_eq!(
            answer(&login, &[" me ".into(), " p\"w ".into()]),
            r#"{"identifier":"me","password":" p\"w "}"#
        );
        assert_eq!(
            answer(&Secret::Code { site: String::new(), hint: String::new() }, &[" 12 ".into()]),
            "12"
        );
        // A password can start or end with a space.
        assert_eq!(answer(&Secret::Sudo { command: String::new() }, &[" pw ".into()]), " pw ");
    }
}
