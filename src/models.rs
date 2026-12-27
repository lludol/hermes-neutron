//! The models that a chat can use, and the list that the user picks one from.

use crate::{
    store,
    theme::{Theme, icon_slot, loader},
    transcript::Event,
};
use gpui::{
    App, Context, Entity, EventEmitter, FontWeight, Global, ScrollStrategy, SharedString,
    UniformListScrollHandle, Window, div, prelude::*, rems, uniform_list,
};
use gpui_kit::component::{
    Icon, IconName, Sizable,
    button::{Button, ButtonVariants},
    input::{Input, InputEvent, InputState},
};
use serde_json::Value;
use std::{ops::Range, sync::Arc};

/// A model and the provider that runs it. Two providers can have a model with the same name.
#[derive(Clone, Debug, PartialEq)]
pub struct Choice {
    pub provider: SharedString,
    pub model: SharedString,
}

impl Choice {
    /// Reads the fields `model` and `provider`.
    pub fn parse(value: &Value) -> Option<Self> {
        let text = |key: &str| value[key].as_str().map(|text| SharedString::from(text.to_owned()));
        let model = text("model").filter(|model| !model.is_empty())?;
        Some(Self { provider: text("provider").unwrap_or_default(), model })
    }

    /// How the official app writes a favorite.
    fn key(&self) -> String {
        format!("{}::{}", self.provider, self.model)
    }
}

#[derive(Debug, Default)]
pub struct Catalog {
    providers: Vec<Provider>,
    /// What a new chat uses.
    default: Option<Choice>,
}

#[derive(Debug)]
struct Provider {
    slug: SharedString,
    name: SharedString,
    models: Vec<SharedString>,
    /// Models that the user's account can't use.
    unavailable: Vec<String>,
}

impl Catalog {
    /// Reads the answer to `model.options`, without the providers that the user isn't signed in to.
    pub fn parse(value: &Value) -> Self {
        let strings = |value: &Value| -> Vec<String> {
            value.as_array().into_iter().flatten().filter_map(|it| Some(it.as_str()?.to_owned())).collect()
        };
        let providers = value["providers"].as_array().into_iter().flatten();
        let providers =
            providers.filter(|it| it["authenticated"].as_bool() != Some(false)).filter_map(|it| {
                let slug = it["slug"].as_str()?.to_owned();
                Some(Provider {
                    name: it["name"].as_str().unwrap_or(&slug).to_owned().into(),
                    slug: slug.into(),
                    models: strings(&it["models"]).into_iter().map(SharedString::from).collect(),
                    unavailable: strings(&it["unavailable_models"]),
                })
            });
        Self { providers: providers.collect(), default: Choice::parse(value) }
    }

    /// What a new chat uses.
    pub fn for_new_chats(&self) -> Option<&Choice> {
        self.default.as_ref()
    }

    /// The name of a provider for people.
    pub fn provider_name(&self, slug: &SharedString) -> SharedString {
        self.providers.iter().find(|it| it.slug == *slug).map_or_else(|| slug.clone(), |it| it.name.clone())
    }

    /// The same, if the user is signed in to it.
    pub fn name_of(&self, slug: &str) -> Option<SharedString> {
        self.providers.iter().find(|it| it.slug == slug).map(|it| it.name.clone())
    }

    /// Whether the user can choose this model now. Without a provider, any of them is fine.
    pub fn offers(&self, choice: &Choice) -> bool {
        let is_asked = |it: &&Provider| choice.provider.is_empty() || it.slug == choice.provider;
        self.providers.iter().filter(is_asked).any(|it| {
            it.models.contains(&choice.model) && !it.unavailable.iter().any(|model| *model == *choice.model)
        })
    }

    /// The favorites, and then all models by provider. Only what has all words of `search` is there.
    fn rows(&self, favorites: &[String], search: &str) -> Vec<Row> {
        let words: Vec<_> = search.split_whitespace().map(str::to_lowercase).collect();
        let row = |provider: &Provider, model: &SharedString| {
            let choice = Choice { provider: provider.slug.clone(), model: model.clone() };
            Row::Model {
                is_favorite: favorites.contains(&choice.key()),
                is_available: !provider.unavailable.iter().any(|it| it == model.as_str()),
                provider: None,
                choice,
            }
        };
        let is_match = |provider: &Provider, model: &SharedString| {
            let text = format!("{} {} {model}", provider.name, provider.slug).to_lowercase();
            words.iter().all(|word| text.contains(word))
        };
        let mut sections = vec![(SharedString::from("Favorites"), Vec::new())];
        for provider in &self.providers {
            let models = provider.models.iter().filter(|model| is_match(provider, model));
            let models: Vec<_> = models.map(|model| row(provider, model)).collect();
            for row in &models {
                if let Row::Model { choice, is_favorite: true, is_available, .. } = row {
                    sections[0].1.push(Row::Model {
                        choice: choice.clone(),
                        provider: Some(provider.name.clone()),
                        is_favorite: true,
                        is_available: *is_available,
                    });
                }
            }
            sections.push((provider.name.clone(), models));
        }
        let sections = sections.into_iter().filter(|(_, rows)| !rows.is_empty());
        sections.flat_map(|(name, rows)| std::iter::once(Row::Header(name)).chain(rows)).collect()
    }
}

#[derive(Clone, Debug, PartialEq)]
enum Row {
    Header(SharedString),
    /// `provider` is there if the header above doesn't name it.
    Model {
        choice: Choice,
        provider: Option<SharedString>,
        is_favorite: bool,
        is_available: bool,
    },
}

/// The model of one chat, and a change of it that isn't done yet.
#[derive(Default)]
pub struct Selection {
    pub current: Option<Choice>,
    /// What the user picked, until Hermes uses it.
    pub wanted: Option<Choice>,
    /// Hermes uses the wanted model from the next turn on.
    pub is_deferred: bool,
    pub question: Option<Question>,
    pub error: Option<SharedString>,
    /// A change names the state of the chat that it is for, so that it can't undo another one.
    pub revision: Option<u64>,
    pub generation: Option<u64>,
}

/// Hermes asks before it uses a model that costs a lot or that has other rules for the user's data.
#[derive(Clone, Debug, PartialEq)]
pub struct Question {
    pub choice: Choice,
    pub token: String,
    pub text: SharedString,
}

impl Question {
    fn parse(choice: Option<Choice>, value: &Value) -> Option<Self> {
        let text = value["confirm_message"].as_str().unwrap_or("This model needs your confirmation.");
        Some(Self {
            choice: choice?,
            token: value["confirm"].as_str()?.to_owned(),
            text: text.to_owned().into(),
        })
    }
}

impl Selection {
    /// Takes the state of a chat that was just opened or made.
    pub fn open(&mut self, snapshot: &Value) {
        let current = Choice::parse(&snapshot["info"]).or(self.current.take());
        *self = Self { current, ..Self::default() };
        self.fence(snapshot);
    }

    /// Follows a live event of the chat, and says whether anything changed that is shown.
    pub fn follow(&mut self, event: &Event) -> bool {
        let payload = &event.payload;
        match event.kind.as_str() {
            "session.info" => {
                self.fence(payload);
                let Some(choice) = Choice::parse(payload) else { return false };
                self.settle(choice);
                true
            }
            "session.updated" => {
                self.fence(payload);
                if payload["operation"] != "model" {
                    return false;
                }
                match payload["status"].as_str() {
                    Some("confirmation_required") => {
                        self.question = Question::parse(Choice::parse(&payload["payload"]), payload);
                        self.wanted = None;
                    }
                    Some("refused") => {
                        let model = payload["target_model"].as_str().unwrap_or("this model");
                        self.wanted = None;
                        self.error = Some(format!("Hermes can't use {model}.").into());
                    }
                    _ => {
                        if let Some(choice) = Choice::parse(payload) {
                            self.wanted = None;
                            self.settle(choice);
                        }
                    }
                }
                true
            }
            _ => false,
        }
    }

    /// Takes the gateway's answer to a change.
    pub fn answer(&mut self, choice: Choice, answer: &Value) {
        self.fence(answer);
        match answer["status"].as_str() {
            Some("confirmation_required") => {
                self.question = Question::parse(Some(choice), answer);
                self.wanted = None;
            }
            Some("deferred") => self.is_deferred = self.wanted.is_some(),
            _ => {
                self.wanted = None;
                let model = Choice::parse(answer).map_or(choice.model, |it| it.model);
                self.current = Some(Choice { model, ..choice });
            }
        }
    }

    /// Takes over what a refusal says about the state of the chat.
    pub fn fence(&mut self, value: &Value) {
        self.revision = value["revision"].as_u64().max(self.revision);
        self.generation = value["execution_generation"].as_u64().max(self.generation);
    }

    fn settle(&mut self, choice: Choice) {
        if self.wanted.as_ref() == Some(&choice) {
            self.wanted = None;
        }
        self.current = Some(choice);
    }

    /// What a chat that Hermes doesn't have yet will use.
    pub fn use_default(&mut self, catalog: &Catalog) {
        if self.current.is_none() {
            self.current = catalog.default.clone();
        }
    }
}

/// The user's favorite models, which all chats share.
struct Favorites(Vec<String>);

impl Global for Favorites {}

impl Favorites {
    fn get(cx: &mut App) -> &Vec<String> {
        if !cx.has_global::<Self>() {
            cx.set_global(Self(store::favorite_models()));
        }
        &cx.global::<Self>().0
    }

    fn toggle(choice: &Choice, cx: &mut App) {
        let mut favorites = Self::get(cx).clone();
        let key = choice.key();
        match favorites.iter().position(|it| *it == key) {
            Some(index) => _ = favorites.remove(index),
            None => favorites.push(key),
        }
        store::save_favorite_models(favorites.clone());
        cx.set_global(Self(favorites));
    }
}

/// The user picked a model.
pub struct Picked(pub Choice);

/// The user picked the row for no model of its own.
pub struct PickedDefault;

/// The list in the popup.
pub struct ModelPicker {
    /// What the row above all models says, if there can be no model of its own.
    default: Option<SharedString>,
    search: Entity<InputState>,
    catalog: Option<Arc<Catalog>>,
    error: Option<SharedString>,
    current: Option<Choice>,
    rows: Vec<Row>,
    scroll: UniformListScrollHandle,
}

impl ModelPicker {
    pub fn new(
        catalog: Option<Arc<Catalog>>,
        current: Option<Choice>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Self {
        let search = cx.new(|cx| InputState::new(window, cx).placeholder("Search models"));
        search.update(cx, |search, cx| search.focus(window, cx));
        cx.subscribe(&search, |this, _, event, cx| {
            if let InputEvent::Change = event {
                this.scroll.scroll_to_item(0, ScrollStrategy::Top);
                this.list(cx);
            }
        })
        .detach();
        let scroll = UniformListScrollHandle::new();
        let mut this =
            Self { default: None, search, catalog, error: None, current, rows: Vec::new(), scroll };
        this.list(cx);
        this
    }

    /// Offers to have no model of its own, which is what no `current` model means then.
    pub fn with_default(mut self, text: impl Into<SharedString>) -> Self {
        self.default = Some(text.into());
        self
    }

    pub fn set_catalog(&mut self, catalog: Result<Arc<Catalog>, SharedString>, cx: &mut Context<Self>) {
        match catalog {
            Ok(catalog) => (self.catalog, self.error) = (Some(catalog), None),
            Err(error) => self.error = Some(error),
        }
        self.list(cx);
    }

    fn list(&mut self, cx: &mut Context<Self>) {
        let search = self.search.read(cx).value();
        let favorites = Favorites::get(cx);
        self.rows = self.catalog.as_ref().map(|it| it.rows(favorites, &search)).unwrap_or_default();
        cx.notify();
    }

    fn row(&self, index: usize, theme: Theme, cx: &mut Context<Self>) -> impl IntoElement + use<> {
        let line = div().h(rems(1.875)).w_full().flex().items_center().gap_2().px_2();
        let (choice, provider, is_favorite, is_available) = match &self.rows[index] {
            Row::Header(name) => {
                let name = div().text_xs().font_weight(FontWeight::SEMIBOLD).child(name.clone());
                return line.id(index).text_color(theme.muted).child(name);
            }
            Row::Model { choice, provider, is_favorite, is_available } => {
                (choice.clone(), provider.clone(), *is_favorite, *is_available)
            }
        };
        let is_current = self.current.as_ref() == Some(&choice);
        let star = Icon::new(if is_favorite { IconName::StarFill } else { IconName::Star })
            .text_color(if is_favorite { theme.highlight } else { theme.muted.opacity(0.6) });
        let starred = choice.clone();
        let star = Button::new(("star", index))
            .ghost()
            .xsmall()
            .icon(star)
            .tooltip(if is_favorite { "Remove from favorites" } else { "Add to favorites" })
            .on_click(cx.listener(move |this, _, _, cx| {
                // The row must not be picked too.
                cx.stop_propagation();
                Favorites::toggle(&starred, cx);
                this.list(cx);
            }));
        line.id(index)
            .rounded_md()
            .map(|line| match is_available {
                true => line
                    .cursor_pointer()
                    .hover(|style| style.bg(theme.hover))
                    .on_click(cx.listener(move |_, _, _, cx| cx.emit(Picked(choice.clone())))),
                false => line.opacity(0.45),
            })
            .child(icon_slot().when(is_current, |it| {
                it.child(Icon::new(IconName::Check).xsmall().text_color(theme.accent))
            }))
            .child(div().flex_1().min_w_0().truncate().child(match &self.rows[index] {
                Row::Model { choice, .. } => choice.model.clone(),
                Row::Header(name) => name.clone(),
            }))
            .child(
                div()
                    .flex_none()
                    .max_w(rems(7.5))
                    .truncate()
                    .text_xs()
                    .text_color(theme.muted)
                    .children(if is_available { provider } else { Some("Not available".into()) }),
            )
            .child(star)
    }
}

impl EventEmitter<Picked> for ModelPicker {}
impl EventEmitter<PickedDefault> for ModelPicker {}

impl Render for ModelPicker {
    fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let theme = Theme::of(cx);
        let note = |text: SharedString| {
            div().flex_1().flex().items_center().justify_center().text_color(theme.muted).child(text)
        };
        let list = uniform_list(
            "models",
            self.rows.len(),
            cx.processor(move |this, range: Range<usize>, _, cx| {
                range.map(|index| this.row(index, theme, cx)).collect::<Vec<_>>()
            }),
        );
        div()
            .w(rems(26.25))
            .h(rems(25.))
            .flex()
            .flex_col()
            .gap_2()
            .text_sm()
            .child(
                Input::new(&self.search)
                    .small()
                    .cleanable(true)
                    .prefix(Icon::new(IconName::Search).small().text_color(theme.muted)),
            )
            .children(
                self.error
                    .clone()
                    .map(|error| div().flex_none().px_2().text_xs().text_color(theme.error).child(error)),
            )
            .children(self.default.clone().map(|text| {
                let mark = icon_slot().when(self.current.is_none(), |it| {
                    it.child(Icon::new(IconName::Check).xsmall().text_color(theme.accent))
                });
                div()
                    .id("default")
                    .flex_none()
                    .h(rems(1.875))
                    .flex()
                    .items_center()
                    .gap_2()
                    .px_2()
                    .rounded_md()
                    .cursor_pointer()
                    .hover(|style| style.bg(theme.hover))
                    .on_click(cx.listener(|_, _, _, cx| cx.emit(PickedDefault)))
                    .child(mark)
                    .child(div().min_w_0().truncate().child(text))
            }))
            .map(|view| match (&self.catalog, self.rows.is_empty()) {
                (None, _) if self.error.is_some() => view,
                (None, _) => view.child(note("".into()).child(loader(16., theme.muted))),
                (Some(_), true) => view.child(note("No model found".into())),
                (Some(_), false) => view.child(list.track_scroll(&self.scroll).flex_1().min_h_0()),
            })
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    fn choice(provider: &'static str, model: &'static str) -> Choice {
        Choice { provider: provider.into(), model: model.into() }
    }

    fn catalog() -> Catalog {
        Catalog::parse(&json!({
            "model": "opus", "provider": "a",
            "providers": [
                {"slug": "a", "name": "Alpha", "models": ["opus", "haiku"], "authenticated": true},
                {"slug": "b", "name": "Beta", "models": ["opus"], "unavailable_models": ["opus"]},
                {"slug": "c", "name": "Gamma", "models": ["x"], "authenticated": false},
            ],
        }))
    }

    fn names(rows: &[Row]) -> Vec<String> {
        let name = |row: &Row| match row {
            Row::Header(name) => format!("# {name}"),
            Row::Model { choice, is_favorite, is_available, .. } => {
                format!(
                    "{}{}{}",
                    choice.key(),
                    if *is_favorite { "*" } else { "" },
                    if *is_available { "" } else { "!" }
                )
            }
        };
        rows.iter().map(name).collect()
    }

    #[test]
    fn lists_favorites_of_the_right_provider_first() {
        // The last one is no longer there.
        let favorites = ["b::opus".to_owned(), "a::gone".to_owned()];
        let all = names(&catalog().rows(&favorites, ""));
        assert_eq!(
            all,
            ["# Favorites", "b::opus*!", "# Alpha", "a::opus", "a::haiku", "# Beta", "b::opus*!"]
        );
        assert_eq!(names(&catalog().rows(&[], "ALPHA op")), ["# Alpha", "a::opus"]);
        assert!(catalog().rows(&favorites, "nothing").is_empty());
        assert_eq!(catalog().provider_name(&"b".into()), "Beta");
        assert_eq!(catalog().provider_name(&"z".into()), "z");
    }

    #[test]
    fn knows_what_can_be_chosen() {
        let offers = |provider, model| catalog().offers(&choice(provider, model));
        assert!(offers("a", "opus") && offers("", "haiku"));
        // The account can't use it, the user isn't signed in, or it is gone.
        assert!(!offers("b", "opus") && !offers("c", "x") && !offers("a", "gone") && !offers("z", "opus"));
    }

    fn event(kind: &str, payload: Value) -> Event {
        Event { kind: kind.into(), payload, ..Event::default() }
    }

    #[test]
    fn follows_a_change() {
        let mut it = Selection::default();
        it.open(
            &json!({"revision": 3, "execution_generation": 1, "info": {"model": "opus", "provider": "a"}}),
        );
        assert_eq!(
            (it.current.clone(), it.revision, it.generation),
            (Some(choice("a", "opus")), Some(3), Some(1))
        );

        it.wanted = Some(choice("a", "haiku"));
        it.answer(choice("a", "haiku"), &json!({"status": "deferred", "model": "haiku", "revision": 4}));
        assert!(it.is_deferred && it.wanted.is_some());
        // The turn that still runs reports the old model.
        it.follow(&event("session.info", json!({"model": "opus", "provider": "a", "revision": 5})));
        assert_eq!((it.wanted.clone(), it.revision), (Some(choice("a", "haiku")), Some(5)));
        it.follow(&event("session.info", json!({"model": "haiku", "provider": "a"})));
        assert_eq!((it.wanted.clone(), it.current.clone()), (None, Some(choice("a", "haiku"))));
    }

    #[test]
    fn asks_before_it_uses_a_guarded_model() {
        let mut it = Selection { wanted: Some(choice("b", "opus")), ..Selection::default() };
        let answer = json!({"status": "confirmation_required", "confirm": "t", "confirm_message": "Costly"});
        it.answer(choice("b", "opus"), &answer);
        let question = Question { choice: choice("b", "opus"), token: "t".into(), text: "Costly".into() };
        assert_eq!((it.question.take(), it.wanted.clone(), it.current.clone()), (Some(question), None, None));

        let refused =
            json!({"operation": "model", "status": "refused", "target_model": "x", "model": "opus"});
        assert!(it.follow(&event("session.updated", refused)));
        assert_eq!(it.error.unwrap(), "Hermes can't use x.");
    }
}
