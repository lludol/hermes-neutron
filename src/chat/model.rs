//! The model of the chat: the button with its list, the change, and what Hermes asks before it uses one.

use super::{
    ChatView,
    cards::{Asking, card_button, card_buttons, card_title},
};
use crate::{
    gateway::{Gateway, Refusal},
    limits::Why,
    models::{Catalog, Choice, ModelPicker, Picked},
    theme::{Theme, loader, model_icon},
};
use anyhow::{Result, anyhow};
use gpui::{Anchor, AnyElement, Context, Rems, StyleRefinement, WeakEntity, Window, div, prelude::*, rems};
use gpui_kit::component::{
    Disableable, Icon, IconName, Sizable,
    button::{Button, ButtonVariants},
    popover::Popover,
};
use serde_json::{Value, json};
use std::sync::Arc;

/// In less space than this, nothing could be read of the name of a model.
const LEAST_MODEL: Rems = rems(4.5);

impl ChatView {
    /// Reads which models there are.
    pub(super) fn load_catalog(&mut self, cx: &mut Context<Self>) {
        let Some(gateway) = self.gateway.clone() else { return };
        let params = match self.key.is_new() {
            true => json!({"profile": self.key.profile.as_str()}),
            false => self.params(json!({})),
        };
        cx.spawn(async move |this, cx| {
            let answer = gateway.call("model.options", params).await;
            this.update(cx, |this, cx| {
                if let Ok(answer) = &answer
                    && this.key.is_new()
                {
                    this.limits_arrived(answer, cx);
                }
                let catalog = match answer {
                    Ok(answer) => Ok(Arc::new(Catalog::parse(&answer))),
                    Err(error) => Err(format!("Can't read the models: {error}").into()),
                };
                if let Ok(catalog) = &catalog {
                    this.catalog = Some(catalog.clone());
                    if this.key.is_new() {
                        this.model.use_default(catalog);
                    }
                }
                if let Some(picker) = &this.picker {
                    picker.update(cx, |picker, cx| picker.set_catalog(catalog, cx));
                }
                cx.notify();
            })
            .ok();
        })
        .detach();
    }

    /// What new chats use may have changed in the settings. One that isn't begun shows it, unless the user picked
    /// a model there.
    pub fn default_changed(&mut self, catalog: &Arc<Catalog>, cx: &mut Context<Self>) {
        if !self.key.is_new() || self.is_preparing {
            return;
        }
        self.catalog = Some(catalog.clone());
        self.model.current = catalog.for_new_chats().cloned();
        cx.notify();
    }

    pub(super) fn open_picker(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let current = self.model.wanted.clone().or(self.model.current.clone());
        let catalog = self.catalog.clone();
        let picker = cx.new(|cx| ModelPicker::new(catalog, current, window, cx));
        cx.subscribe_in(&picker, window, |this, _, Picked(choice), window, cx| {
            this.picker = None;
            this.focus(window, cx);
            this.set_model(choice.clone(), None, cx);
        })
        .detach();
        self.picker = Some(picker);
        // The models may have changed since they were read.
        self.load_catalog(cx);
    }

    /// Changes the model of this chat only. `token` is there if the user confirmed the change.
    pub(super) fn set_model(&mut self, choice: Choice, token: Option<String>, cx: &mut Context<Self>) {
        cx.notify();
        self.model.error = None;
        self.model.question = None;
        self.model.is_deferred = false;
        // In a new chat, a pick of the default holds too if the default changes.
        let is_current = self.model.current.as_ref() == Some(&choice);
        if !self.key.is_new() && self.model.wanted.is_none() && is_current {
            return;
        }
        self.model.wanted = Some(choice.clone());
        self.ask_limits(Why::Chosen, cx);
        if self.key.is_new() {
            return;
        }
        let Some(gateway) = self.gateway.clone() else { return };
        cx.spawn(async move |this, cx| {
            let mut payload = json!({"model": choice.model.as_str(), "provider": choice.provider.as_str()});
            if let Some(token) = token {
                payload["confirm"] = token.into();
            }
            let mut result = Err(anyhow!("The chat changes all the time."));
            for _ in 0..3 {
                match try_mutate(&this, &gateway, "model", payload.clone(), cx).await {
                    Ok(None) => {}
                    Ok(Some(answer)) => {
                        result = Ok(answer);
                        break;
                    }
                    Err(error) => {
                        result = Err(error);
                        break;
                    }
                }
            }
            this.update(cx, |this, cx| {
                // The user may have picked another one since.
                let is_latest = this.model.wanted.as_ref() == Some(&choice);
                match result {
                    Ok(answer) if is_latest => this.model.answer(choice, &answer),
                    Ok(answer) => this.model.fence(&answer),
                    Err(error) if is_latest => {
                        this.model.wanted = None;
                        let reason = match error.to_string().as_str() {
                            "model_resolution_failed" => "Hermes can't use it.".to_owned(),
                            other => other.to_owned(),
                        };
                        this.model.error = Some(
                            format!("The model is still the old one. {}: {reason}", choice.model).into(),
                        );
                    }
                    Err(_) => {}
                }
                cx.notify();
            })
            .ok();
        })
        .detach();
    }

    /// Hermes wants to be sure before it uses a model.
    pub(super) fn model_question(
        &self,
        theme: Theme,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Option<AnyElement> {
        let question = self.model.question.clone()?;
        let title = card_title(format!("Use {}?", question.choice.model));
        let id = format!("model-{}-{}", question.choice.provider, question.choice.model).into();
        let (choice, token) = (question.choice, question.token);
        let answers = card_buttons()
            .child(card_button("use-model", "Use it").primary().on_click(cx.listener(
                move |this, _, _, cx| {
                    this.set_model(choice.clone(), Some(token.clone()), cx);
                },
            )))
            .child(card_button("keep-model", "Keep the old one").outline().on_click(cx.listener(
                |this, _, _, cx| {
                    this.model.question = None;
                    cx.notify();
                },
            )));
        let (content, answers) = (Some(div().child(question.text)), Some(answers));
        let (color, most) = (theme.highlight, rems(20.));
        Some(Asking { id, color, title, content, most, answers }.draw(window, cx))
    }

    pub(super) fn model_button(
        &self,
        theme: Theme,
        window: &Window,
        cx: &mut Context<Self>,
    ) -> impl IntoElement + use<> {
        let is_changing = self.model.wanted.is_some() && !self.key.is_new() && !self.model.is_deferred;
        let mut name = String::new();
        let label = match self.model.wanted.as_ref().or(self.model.current.as_ref()) {
            Some(choice) => {
                let provider = match &self.catalog {
                    Some(catalog) => catalog.provider_name(&choice.provider),
                    None => choice.provider.clone(),
                };
                name = [choice.model.clone(), provider.clone()].join(" ").trim().to_owned();
                // Where there is little space, the model is what matters.
                let provider = (!provider.is_empty()).then(|| {
                    let provider = div().min_w_0().max_w(rems(8.75)).truncate().child(provider);
                    provider.flex_shrink(8.).text_color(theme.muted)
                });
                let model = div().min_w_0().max_w(rems(16.25)).truncate().child(choice.model.clone());
                div().flex().min_w_0().items_center().gap_2().child(model).children(provider)
            }
            None => div().text_color(theme.muted).child("Model"),
        };
        let is_later = self.model.is_deferred && self.model.wanted.is_some();
        let least = LEAST_MODEL.to_pixels(window.rem_size());
        // Then a sign stands for it, and the tooltip says the rest.
        let is_short = self.sizes.model.is_some_and(|width| width < least);
        let label = if is_short {
            if is_later {
                name.push_str(" from the next turn");
            }
            div().children((!is_changing).then(|| model_icon().small()))
        } else {
            label
        };
        let can_change = self.is_ready() && !is_changing;
        let button = Button::new("model").ghost().small().min_w_0().flex_shrink(1.).disabled(!can_change);
        let button = button.when(!name.is_empty(), |button| button.tooltip(name)).child(
            div()
                .flex()
                .min_w_0()
                .items_center()
                .gap_1()
                .text_xs()
                .child(label)
                .when(is_later && !is_short, |it| {
                    it.child(div().min_w_0().truncate().text_color(theme.warning).child("from the next turn"))
                })
                .when(is_changing, |it| it.child(loader(12., theme.accent)))
                .when(!is_short, |it| {
                    it.child(Icon::new(IconName::ChevronDown).xsmall().flex_none().text_color(theme.muted))
                }),
        );
        let this = cx.weak_entity();
        let picker = self.picker.clone();
        Popover::new("models")
            .anchor(Anchor::BottomLeft)
            .trigger(button)
            .trigger_style(StyleRefinement::default().flex().min_w_0())
            .open(picker.is_some())
            .on_open_change(move |is_open, window, cx| {
                this.update(cx, |this, cx| {
                    if *is_open && this.picker.is_none() {
                        this.open_picker(window, cx);
                    } else if !*is_open {
                        this.picker = None;
                    }
                    cx.notify();
                })
                .ok();
            })
            .content(move |_, _, _| div().children(picker.clone()))
    }
}

/// Changes the chat itself. There is no answer if it has changed in a way that this app didn't know of. It
/// does now, and can try again.
async fn try_mutate(
    this: &WeakEntity<ChatView>,
    gateway: &Gateway,
    operation: &str,
    payload: Value,
    cx: &mut gpui::AsyncApp,
) -> Result<Option<Value>> {
    let params = this.read_with(cx, |this, _| {
        this.params(json!({
            "request_id": uuid::Uuid::new_v4().to_string(),
            "expected_revision": this.model.revision,
            "expected_generation": this.model.generation,
            "operation": operation,
            "payload": payload,
        }))
    })?;
    match mutate(gateway, params).await? {
        Ok(answer) => Ok(Some(answer)),
        Err(fences) => {
            this.update(cx, |this, _| this.model.fence(&fences))?;
            Ok(None)
        }
    }
}

/// The same, but what the chat has to be is in `params`. If it is something else, Hermes says what it is.
pub(super) async fn mutate(gateway: &Gateway, params: Value) -> Result<Result<Value, Value>> {
    let error = match gateway.call("session.mutate", params).await {
        Ok(answer) => return Ok(Ok(answer)),
        Err(error) => error,
    };
    match error.downcast_ref::<Refusal>() {
        Some(it) if matches!(it.message.as_str(), "revision_conflict" | "stale_generation") => {
            Ok(Err(it.data.clone()))
        }
        _ => Err(error),
    }
}
