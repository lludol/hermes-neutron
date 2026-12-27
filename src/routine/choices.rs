//! What the form of a routine offers from Hermes: templates, the models and the skills of the profile. What this Hermes
//! doesn't have isn't offered, and stays as it is in the routine.

use super::{
    RoutineView,
    form::{Choice, Choices, Form, choices, field, hint},
    picker::{Item, Of, Picked, Picker},
    template::{self, Slot, Template},
};
use crate::{
    api::Request,
    ask,
    chat::remove,
    models::{self, Catalog, ModelPicker, PickedDefault},
    routines::{
        calls::{self, Answer, Offered, offered},
        schedule::Simple,
    },
    settings::defaults,
    theme::{Theme, title_tooltip},
    words,
};
use gpui::{
    Anchor, AnyView, Context, Div, Entity, SharedString, StyleRefinement, Task, Window, div, prelude::*, rems,
};
use gpui_kit::component::{
    Disableable, Icon, IconName, Sizable,
    button::Button,
    input::{Input, InputEvent, InputState},
    popover::Popover,
    select::Select,
};
use serde_json::Value;
use std::{rc::Rc, sync::Arc};

const DEFAULT: &str = "Default of the profile";

#[derive(Clone, Copy, Debug, PartialEq)]
pub(super) enum What {
    Templates,
    Models,
    Skills,
}

/// What Hermes has of something.
#[derive(Default)]
enum Offer<T> {
    #[default]
    Asking,
    Here(T),
    /// This Hermes has no such thing.
    NotServed,
    Failed,
}

impl<T: Clone> Offer<T> {
    fn here(&self) -> Option<&T> {
        if let Self::Here(it) = self { Some(it) } else { None }
    }

    /// Takes over an answer, and gives what an open list shows then. A list that is known stays if it can't be read
    /// again.
    fn take(&mut self, answer: Offered<T>, name: &str) -> Option<Result<T, SharedString>> {
        match answer {
            Offered::Here(it) => {
                *self = Self::Here(it.clone());
                Some(Ok(it))
            }
            Offered::NotServed => {
                *self = Self::NotServed;
                None
            }
            Offered::Failed(why) => {
                let why = SharedString::from(format!("Couldn't read the {name}. {why}"));
                if self.here().is_none() {
                    *self = Self::Failed;
                }
                Some(Err(why))
            }
        }
    }
}

enum Popup {
    Models(Entity<ModelPicker>),
    List(What, Entity<Picker>),
}

impl Popup {
    fn of(&self) -> What {
        match self {
            Self::Models(_) => What::Models,
            Self::List(what, _) => *what,
        }
    }

    fn view(&self) -> AnyView {
        match self {
            Self::Models(picker) => picker.clone().into(),
            Self::List(_, picker) => picker.clone().into(),
        }
    }
}

#[derive(Default)]
pub(super) struct Offers {
    templates: Offer<Rc<Vec<Template>>>,
    models: Offer<Arc<Catalog>>,
    skills: Offer<Rc<Vec<Item>>>,
    /// The questions that are on their way. What isn't in here any more doesn't matter.
    asking: Vec<(What, Task<()>)>,
    popup: Option<Popup>,
    is_connected: bool,
}

/// Where the user answers a question of a template.
enum Reply {
    Written(Entity<InputState>),
    Chosen(Entity<Choices<SharedString>>),
}

/// A template in the form.
pub(super) struct Filled {
    template: Template,
    answers: Vec<String>,
    replies: Vec<Reply>,
    /// What the answers made of the instruction and the schedule. If the user wrote something else there, an answer
    /// has no place any more.
    prompt: SharedString,
    schedule: Simple,
}

impl Form {
    pub(super) fn shows_model(&self) -> bool {
        let is_offered = !matches!(self.offers.models, Offer::NotServed);
        !self.is_script && !self.has_address && (is_offered || self.old.is_none() && self.model.is_some())
    }

    pub(super) fn shows_skills(&self) -> bool {
        let is_offered = !matches!(self.offers.skills, Offer::NotServed);
        // Those of a template are shown in any case, since they go to Hermes.
        !self.is_script && (is_offered || self.old.is_none() && !self.skills.is_empty())
    }

    /// Whether the answers of this kind still have their place.
    fn takes_answers(&self, filled: &Filled, is_schedule: bool, cx: &gpui::App) -> bool {
        match is_schedule {
            true => self.schedule(cx).as_ref() == Ok(&filled.schedule),
            false => self.instruction(cx) == filled.prompt,
        }
    }

    /// Whether a question of the template isn't answered, so that the instruction has a gap.
    pub(super) fn lacks_answer(&self, cx: &gpui::App) -> bool {
        self.filled.as_ref().is_some_and(|filled| {
            let missing = filled.template.missing(&filled.answers);
            missing.is_some_and(|slot| self.takes_answers(filled, slot.is_schedule, cx))
        })
    }
}

/// The skills in the answer of Hermes. It names one twice if it is in two folders.
fn skills(answer: &Value) -> Option<Vec<Item>> {
    let mut items: Vec<Item> = Vec::new();
    for skill in answer.as_array()? {
        let Some(name) = skill["name"].as_str().filter(|name| !name.trim().is_empty()) else { continue };
        if items.iter().any(|item| *item.id == *name) {
            continue;
        }
        let name = SharedString::from(name.to_owned());
        items.push(Item {
            id: name.clone(),
            title: name,
            about: skill["description"].as_str().unwrap_or_default().trim().to_owned().into(),
            is_off: skill["enabled"] == false,
        });
    }
    items.sort_by_key(|item| item.title.to_lowercase());
    Some(items)
}

/// Which skills of a routine Hermes doesn't list, or has turned off. A path can't be compared.
fn missing<'a>(chosen: &'a [String], known: &[Item]) -> Vec<&'a str> {
    let is_path = |name: &str| name.starts_with('/') && name[1..].contains('/');
    let is_here = |name: &str| {
        let name = name.trim_start_matches('/');
        known.iter().any(|item| *item.id == *name && !item.is_off)
    };
    chosen.iter().map(String::as_str).filter(|name| !is_path(name) && !is_here(name)).collect()
}

/// A question can be about a choice such as `30`, or `dinner only`.
fn option_title(option: &str) -> SharedString {
    let mut letters = option.chars();
    let title = letters.next().map(|first| first.to_uppercase().chain(letters).collect::<String>());
    title.unwrap_or_default().into()
}

impl RoutineView {
    /// Asks what the profile of the form offers. What it has chosen already stays.
    pub(super) fn ask_choices(&mut self, cx: &mut Context<Self>) {
        let Some(form) = &mut self.form else { return };
        form.offers = Offers::default();
        let is_new = form.old.is_none();
        let machine = form.home.as_ref().map(|(machine, _)| machine.clone());
        let is_connected = machine.is_some_and(|machine| self.routines.read(cx).is_connected(&machine));
        form.offers.is_connected = is_connected;
        let is_script = form.is_script;
        if is_new {
            self.ask_choice(What::Templates, cx);
        }
        if !is_script {
            self.ask_choice(What::Skills, cx);
            self.ask_choice(What::Models, cx);
        }
    }

    /// Asks again for what couldn't be read, once the connection is back.
    pub(super) fn reconnect_choices(&mut self, cx: &mut Context<Self>) {
        let Some(form) = &mut self.form else { return };
        let Some((machine, _)) = &form.home else { return };
        let is_connected = self.routines.read(cx).is_connected(machine);
        let offers = &mut form.offers;
        if std::mem::replace(&mut offers.is_connected, is_connected) || !is_connected {
            return;
        }
        let failed = [
            (What::Templates, matches!(offers.templates, Offer::Failed)),
            (What::Skills, matches!(offers.skills, Offer::Failed)),
            (What::Models, matches!(offers.models, Offer::Failed)),
        ];
        failed
            .into_iter()
            .filter(|(_, is_failed)| *is_failed)
            .for_each(|(what, _)| self.ask_choice(what, cx));
    }

    fn ask_choice(&mut self, what: What, cx: &mut Context<Self>) {
        let Some(form) = &mut self.form else { return };
        let Some((machine, profile)) = form.home.clone() else { return };
        if form.offers.asking.iter().any(|(it, _)| *it == what) {
            return;
        }
        let request: Request = match what {
            What::Templates => calls::templates(&profile),
            What::Models => defaults::options(&profile),
            What::Skills => calls::skills(&profile),
        };
        let answer = self.routines.update(cx, |routines, cx| routines.choices(&machine, request, cx));
        let task = cx.spawn(async move |this, cx| {
            let answer = answer.await;
            this.update(cx, |this, cx| this.take_choice(what, answer, cx)).ok();
        });
        form.offers.asking.push((what, task));
    }

    fn take_choice(&mut self, what: What, answer: Answer, cx: &mut Context<Self>) {
        let Some(form) = &mut self.form else { return };
        let offers = &mut form.offers;
        // This runs in the task, so it is only let go.
        if let Some(index) = offers.asking.iter().position(|(it, _)| *it == what) {
            offers.asking.swap_remove(index).1.detach();
        }
        let list = match what {
            What::Models => {
                let read = |it: &Value| it["providers"].is_array().then(|| Arc::new(Catalog::parse(it)));
                let models = offers.models.take(offered(answer, read), "models");
                if let (Some(Popup::Models(picker)), Some(models)) = (&offers.popup, models) {
                    picker.update(cx, |picker, cx| picker.set_catalog(models, cx));
                }
                None
            }
            What::Skills => offers.skills.take(offered(answer, |it| skills(it).map(Rc::new)), "skills"),
            What::Templates => {
                let read = |it: &Value| template::templates(it).map(Rc::new);
                let templates = offers.templates.take(offered(answer, read), "templates");
                templates.map(|templates| templates.map(|templates| items(&templates)))
            }
        };
        match (&offers.popup, list) {
            (Some(Popup::List(of, picker)), Some(list)) if *of == what => {
                picker.update(cx, |picker, cx| picker.set_items(list, cx));
            }
            _ => {}
        }
        // Nothing is offered any more.
        let is_gone = match what {
            What::Templates => matches!(offers.templates, Offer::NotServed),
            What::Models => matches!(offers.models, Offer::NotServed),
            What::Skills => matches!(offers.skills, Offer::NotServed),
        };
        offers.popup.take_if(|popup| is_gone && popup.of() == what);
        cx.notify();
    }

    fn open_popup(&mut self, what: What, window: &mut Window, cx: &mut Context<Self>) {
        let Some(form) = &mut self.form else { return };
        if form.is_saving {
            return;
        }
        let popup = match what {
            What::Models => {
                let (catalog, current) = (form.offers.models.here().cloned(), form.model.clone());
                let picker =
                    cx.new(|cx| ModelPicker::new(catalog, current, window, cx).with_default(DEFAULT));
                cx.subscribe(&picker, |this, _, models::Picked(choice), cx| {
                    this.pick_model(Some(choice.clone()), cx);
                })
                .detach();
                cx.subscribe(&picker, |this, _, PickedDefault, cx| this.pick_model(None, cx)).detach();
                Popup::Models(picker)
            }
            What::Skills | What::Templates => {
                let (of, chosen, known) = match what {
                    What::Skills => {
                        let chosen = form.skills.iter().map(|name| name.clone().into()).collect();
                        (Of::Skills, chosen, form.offers.skills.here().cloned())
                    }
                    _ => (Of::Templates, Vec::new(), form.offers.templates.here().map(|it| items(it))),
                };
                let picker = cx.new(|cx| Picker::new(of, chosen, window, cx));
                if let Some(known) = known {
                    picker.update(cx, |picker, cx| picker.set_items(Ok(known), cx));
                }
                cx.subscribe_in(&picker, window, move |this, _, Picked(id), window, cx| match what {
                    What::Skills => this.toggle_skill(id, cx),
                    _ => this.pick_template(id, window, cx),
                })
                .detach();
                Popup::List(what, picker)
            }
        };
        form.offers.popup = Some(popup);
        // It may have changed since it was read.
        self.ask_choice(what, cx);
        cx.notify();
    }

    fn close_popup(&mut self, cx: &mut Context<Self>) {
        if let Some(form) = &mut self.form {
            form.offers.popup = None;
        }
        cx.notify();
    }

    fn pick_model(&mut self, model: Option<models::Choice>, cx: &mut Context<Self>) {
        self.change_form(|form| form.model = model);
        self.close_popup(cx);
    }

    fn toggle_skill(&mut self, name: &SharedString, cx: &mut Context<Self>) {
        self.change_form(|form| match form.skills.iter().position(|it| *it == **name) {
            Some(index) => _ = form.skills.remove(index),
            None => form.skills.push(name.to_string()),
        });
        let Some(form) = &self.form else { return };
        if let Some(Popup::List(What::Skills, picker)) = &form.offers.popup {
            let chosen = form.skills.iter().map(|name| name.clone().into()).collect();
            picker.update(cx, |picker, cx| picker.set_chosen(chosen, cx));
        }
        cx.notify();
    }

    /// Fills the form in with a template. If that replaces something of the user, they are asked before.
    fn pick_template(&mut self, key: &SharedString, window: &mut Window, cx: &mut Context<Self>) {
        self.close_popup(cx);
        let Some(form) = &self.form else { return };
        let template = form.offers.templates.here().and_then(|all| all.iter().find(|it| it.key == *key));
        let Some(template) = template.cloned() else { return };
        if !form.has_own_draft(cx) {
            return self.use_template(template, window, cx);
        }
        let title = format!("Use “{}”?", template.title);
        let text =
            "It replaces the name, the instruction, the schedule and the skills that are in the form now.";
        let (view, handle) = (cx.weak_entity(), window.window_handle());
        ask::confirm(title, text, "Use it", window, cx, move |cx| {
            let (view, template) = (view.clone(), template.clone());
            // The window is busy with the question until this is over.
            cx.defer(move |cx| {
                handle
                    .update(cx, |_, window, cx| {
                        view.update(cx, |this, cx| this.use_template(template, window, cx)).ok();
                    })
                    .ok();
            });
        });
    }

    fn use_template(&mut self, template: Template, window: &mut Window, cx: &mut Context<Self>) {
        let user = self.routines.read(cx).zone.clone();
        let Some(form) = self.form.as_mut().filter(|form| form.old.is_none() && !form.is_saving) else {
            return;
        };
        let answers = template.defaults();
        let slots = template.slots.iter().enumerate();
        let replies = slots.map(|(index, slot)| reply(index, slot, window, cx)).collect();
        let schedule = Simple::from(&template.schedule(&answers), &user);
        form.set_name(template.name.clone(), window, cx);
        form.set_instruction(template.prompt(&answers), window, cx);
        form.set_schedule(&schedule, window, cx);
        form.skills = template.skills.clone();
        form.want_place(template.deliver.clone());
        form.error = None;
        let prompt = form.instruction(cx);
        form.filled = Some(Filled { template, answers, replies, prompt, schedule });
        form.remember_draft(cx);
        self.offer_places(window, cx);
        cx.notify();
    }

    /// Puts an answer into its place, in the instruction or the schedule.
    fn answer(&mut self, index: usize, answer: String, window: &mut Window, cx: &mut Context<Self>) {
        let user = self.routines.read(cx).zone.clone();
        let Some(form) = &mut self.form else { return };
        let slot = form.filled.as_ref().and_then(|filled| filled.template.slots.get(index));
        let Some(is_schedule) = slot.map(|slot| slot.is_schedule) else { return };
        let Some(mut filled) = form.filled.take() else { return };
        if form.takes_answers(&filled, is_schedule, cx) {
            filled.answers[index] = answer;
            if is_schedule {
                filled.schedule = Simple::from(&filled.template.schedule(&filled.answers), &user);
                form.set_schedule(&filled.schedule, window, cx);
            } else {
                form.set_instruction(filled.template.prompt(&filled.answers), window, cx);
                filled.prompt = form.instruction(cx);
            }
        }
        form.filled = Some(filled);
        form.error = None;
        cx.notify();
    }

    /// The questions of the template, about the schedule or about the instruction.
    pub(super) fn questions(
        &self,
        form: &Form,
        is_schedule: bool,
        theme: Theme,
        cx: &mut Context<Self>,
    ) -> Vec<Div> {
        let Some(filled) = &form.filled else { return Vec::new() };
        let has_place = form.takes_answers(filled, is_schedule, cx);
        let is_disabled = form.is_saving || !has_place;
        let all = filled.template.slots.iter().zip(&filled.replies);
        let all = all.filter(|(slot, _)| slot.is_schedule == is_schedule).map(|(slot, reply)| {
            let help = (!slot.help.is_empty()).then(|| hint(option_title(&slot.help), theme));
            field(slot.label.clone(), theme)
                .child(match reply {
                    Reply::Written(input) => div().child(Input::new(input).small().disabled(is_disabled)),
                    Reply::Chosen(list) => {
                        div().max_w(rems(20.)).child(Select::new(list).small().disabled(is_disabled))
                    }
                })
                .children(help)
        });
        let mut all: Vec<_> = all.collect();
        if !has_place && !all.is_empty() {
            all.push(hint(
                match is_schedule {
                    true => {
                        "You changed the schedule yourself, so this can only be changed there now.".into()
                    }
                    false => {
                        "You changed the instruction yourself, so this can only be changed there now.".into()
                    }
                },
                theme,
            ));
        }
        all
    }

    /// Opens the list for something, below its button.
    fn popup(
        &self,
        form: &Form,
        what: What,
        anchor: Anchor,
        button: Button,
        cx: &mut Context<Self>,
    ) -> impl IntoElement + use<> {
        let view = form.offers.popup.as_ref().filter(|popup| popup.of() == what).map(Popup::view);
        let this = cx.weak_entity();
        let home = form.home.as_ref().map(|(machine, profile)| format!("{machine}-{profile}"));
        Popover::new(SharedString::from(format!("{what:?}-{}", home.unwrap_or_default())))
            .anchor(anchor)
            .trigger(button)
            .trigger_style(StyleRefinement::default().flex().min_w_0())
            .open(view.is_some())
            .on_open_change(move |is_open, window, cx| {
                this.update(cx, |this, cx| {
                    if *is_open { this.open_popup(what, window, cx) } else { this.close_popup(cx) }
                })
                .ok();
            })
            .content(move |_, _, _| div().children(view.clone()))
    }

    /// There is no button if this Hermes has no templates.
    pub(super) fn templates_button(
        &self,
        form: &Form,
        cx: &mut Context<Self>,
    ) -> Option<impl IntoElement + use<>> {
        let is_offered = match &form.offers.templates {
            Offer::Here(all) => !all.is_empty(),
            Offer::Failed => true,
            Offer::Asking | Offer::NotServed => false,
        };
        let button = Button::new("templates").small().outline().label("Templates").disabled(form.is_saving);
        is_offered.then(|| self.popup(form, What::Templates, Anchor::TopRight, button, cx))
    }

    pub(super) fn model_field(&self, form: &Form, theme: Theme, cx: &mut Context<Self>) -> Div {
        let catalog = form.offers.models.here();
        let mut tooltip = None;
        let label = match &form.model {
            None => div().truncate().child(DEFAULT),
            Some(choice) => {
                let provider = match catalog {
                    Some(catalog) => catalog.provider_name(&choice.provider),
                    None => choice.provider.clone(),
                };
                let model = if choice.model.is_empty() { DEFAULT.into() } else { choice.model.clone() };
                tooltip = Some(format!("{model} {provider}").trim().to_owned());
                // Where there is little space, the model is what matters.
                let provider = (!provider.is_empty()).then(|| {
                    let provider = div().min_w_0().max_w(rems(8.75)).truncate().child(provider);
                    provider.flex_shrink(8.).text_color(theme.muted)
                });
                let model = div().min_w_0().max_w(rems(16.25)).truncate().child(model);
                div().flex().min_w_0().items_center().gap_2().child(model).children(provider)
            }
        };
        let arrow = Icon::new(IconName::ChevronDown).xsmall().flex_none().text_color(theme.muted);
        let button = Button::new("routine-model")
            .small()
            .outline()
            .min_w_0()
            .max_w_full()
            .disabled(form.is_saving)
            .when_some(tooltip, |button, tooltip| button.tooltip(tooltip))
            .child(div().flex().min_w_0().items_center().gap_1().child(label).child(arrow));
        let chosen = form.model.as_ref().filter(|choice| !choice.model.is_empty());
        let is_gone = catalog.zip(chosen).is_some_and(|(catalog, choice)| !catalog.offers(choice));
        let warning = is_gone.then(|| {
            hint("Hermes doesn't offer this model here now, so its runs may fail.".into(), theme)
                .text_color(theme.warning)
        });
        field("Model", theme)
            .child(div().flex().child(self.popup(form, What::Models, Anchor::TopLeft, button, cx)))
            .children(warning)
    }

    pub(super) fn skills_field(&self, form: &Form, theme: Theme, cx: &mut Context<Self>) -> Div {
        let known = form.offers.skills.here();
        let missing = known.map(|known| missing(&form.skills, known)).unwrap_or_default();
        let chips = form.skills.iter().map(|name| {
            let is_missing = missing.contains(&name.as_str());
            let title = SharedString::from(name.clone());
            let taken = title.clone();
            div()
                .id(SharedString::from(format!("skill-{name}")))
                .flex()
                .items_center()
                .gap_1()
                .min_w_0()
                .max_w_full()
                .pl_2()
                .rounded_md()
                .border_1()
                .border_color(theme.border)
                .text_xs()
                .tooltip(title_tooltip(title.clone()))
                .child(
                    div()
                        .min_w_0()
                        .truncate()
                        .when(is_missing, |name| name.text_color(theme.warning))
                        .child(title),
                )
                .child(
                    remove(SharedString::from(format!("drop-{name}")))
                        .disabled(form.is_saving)
                        .on_click(cx.listener(move |this, _, _, cx| this.toggle_skill(&taken, cx))),
                )
        });
        let chips: Vec<_> = chips.collect();
        let is_offered = !matches!(form.offers.skills, Offer::NotServed);
        let button = Button::new("routine-skills").small().outline().label("Choose skills");
        let button = button.disabled(form.is_saving);
        let button = is_offered.then(|| self.popup(form, What::Skills, Anchor::TopLeft, button, cx));
        let warning = (!missing.is_empty()).then(|| {
            let names: Vec<_> = missing.iter().map(|name| format!("“{name}”")).collect();
            let text = format!(
                "Hermes doesn't have {} among the skills that are turned on here. A run goes on without what it \
                 can't find, and says so.",
                words::names(&names)
            );
            hint(text.into(), theme).text_color(theme.warning)
        });
        field("Skills", theme)
            // The button comes first, so that its list stays in its place while skills are chosen.
            .child(div().flex().flex_wrap().items_center().gap_2().children(button).children(chips))
            .children(warning)
    }
}

fn items(templates: &[Template]) -> Rc<Vec<Item>> {
    let item = |it: &Template| Item {
        id: it.key.clone(),
        title: it.title.clone(),
        about: it.about.clone(),
        is_off: false,
    };
    Rc::new(templates.iter().map(item).collect())
}

/// The field for the answer to a question of a template.
fn reply(index: usize, slot: &Slot, window: &mut Window, cx: &mut Context<RoutineView>) -> Reply {
    if !slot.options.is_empty() {
        let option = |it: &String| Choice { title: option_title(it), value: SharedString::from(it.clone()) };
        let all = slot.options.iter().map(option).collect();
        let default = SharedString::from(slot.default.clone());
        let list = choices(all, Some(&default), window, cx, move |this, answer: SharedString, window, cx| {
            this.answer(index, answer.to_string(), window, cx);
        });
        return Reply::Chosen(list);
    }
    let input = cx.new(|cx| InputState::new(window, cx).default_value(slot.default.clone()));
    cx.subscribe_in(&input, window, move |this, input, event, window, cx| match event {
        InputEvent::PressEnter { .. } => this.save(window, cx),
        InputEvent::Change => this.answer(index, input.read(cx).value().to_string(), window, cx),
        _ => {}
    })
    .detach();
    Reply::Written(input)
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn knows_the_skills_that_are_missing() {
        let answer = json!([
            {"name": "web", "description": " Reads pages ", "enabled": true},
            {"name": "Art/draw", "description": null},
            {"name": "web", "description": "In another folder"},
            {"name": "old", "enabled": false},
            {"description": "No name"},
        ]);
        let known = skills(&answer).unwrap();
        let names: Vec<_> = known.iter().map(|item| (&*item.id, &*item.about, item.is_off)).collect();
        assert_eq!(names, [("Art/draw", "", false), ("old", "", true), ("web", "Reads pages", false)]);
        let chosen = ["web", "/web", "Art/draw", "old", "gone", "/srv/skills/x"].map(str::to_owned);
        assert_eq!(missing(&chosen, &known), ["old", "gone"]);
        assert_eq!(skills(&json!({"detail": "x"})), None);
    }

    #[test]
    fn keeps_a_list_that_cannot_be_read_again() {
        let mut offer = Offer::default();
        assert_eq!(
            offer.take(Offered::Failed("Oh.".into()), "skills"),
            Some(Err("Couldn't read the skills. Oh.".into()))
        );
        assert!(matches!(offer, Offer::Failed));
        assert_eq!(offer.take(Offered::Here(1), "skills"), Some(Ok(1)));
        assert!(offer.take(Offered::Failed("Oh.".into()), "skills").is_some_and(|it| it.is_err()));
        assert_eq!(offer.here(), Some(&1));
        assert_eq!(offer.take(Offered::NotServed, "skills"), None);
        assert!(matches!(offer, Offer::NotServed));
    }

    #[test]
    fn writes_options_like_the_rest_of_the_app() {
        assert_eq!(option_title("dinner only"), "Dinner only");
        assert_eq!(option_title("30"), "30");
        assert_eq!(option_title(""), "");
    }
}
