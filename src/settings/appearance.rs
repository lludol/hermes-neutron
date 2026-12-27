//! How the whole app looks.

use super::{Choices, card, choice, choices};
use crate::{
    fonts::{self, Font, Kind},
    preferences::Preferences,
    theme::{Mode, Palette, TEXT_SIZE, TEXT_SIZES, Theme, loader, terminal_font},
};
use gpui::{Context, Div, Entity, SharedString, Window, div, prelude::*, rems};
use gpui_kit::component::{
    ActiveTheme, Sizable,
    button::{Button, ButtonVariants},
    searchable_list::SearchableListItem,
    select::Select,
};

/// Letters that some fonts draw nearly the same.
const CODE_SAMPLE: &str = "let total = 0O + 1lI; // => != {}";
/// And such that are much seen in a terminal.
const TERMINAL_SAMPLE: &str = "0O 1lI ~/ $ | └─";

pub struct Appearance {
    /// The lists of fonts for text, code and the terminal, once they are read.
    fonts: Option<[Entity<Choices<Font>>; 3]>,
    size: Entity<Choices<TextSize>>,
    mode: Entity<Choices<Mode>>,
}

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

impl Appearance {
    pub fn new(window: &mut Window, cx: &mut Context<Self>) -> Self {
        let size = Preferences::of(cx).font_size;
        let sizes = TEXT_SIZES.map(TextSize).collect();
        let size = choices(sizes, &size, window, cx, |it, size| it.font_size = size);
        let mode = Preferences::of(cx).mode;
        let mode = choices(Mode::ALL.into(), &mode, window, cx, |it, mode| it.mode = mode);
        let this = Self { fonts: None, size, mode };
        this.read_fonts(window, cx);
        this
    }

    fn read_fonts(&self, window: &mut Window, cx: &mut Context<Self>) {
        let reading = cx.background_spawn(async { fonts::installed() });
        cx.spawn_in(window, async move |this, cx| {
            let all = reading.await;
            this.update_in(cx, |this, window, cx| {
                let preferences = Preferences::of(cx);
                // The one in use stays in its list, whatever it is.
                let list = |kind, used: &Option<SharedString>| {
                    let fonts = all.iter().filter(|font| font.is(kind) || font.value() == used);
                    fonts.cloned().collect::<Vec<_>>()
                };
                let (text, code) = (&preferences.main_font, &preferences.code_font);
                let (sans, mono) = (list(Kind::Sans, text), list(Kind::Mono, code));
                let terminal = &preferences.terminal_font;
                let own =
                    list(Kind::Mono, terminal).into_iter().map(|it| it.unnamed_as("Same as code")).collect();
                let text = choices(sans, text, window, cx, |it, font| it.main_font = font);
                let code = choices(mono, code, window, cx, |it, font| it.code_font = font);
                let terminal = choices(own, terminal, window, cx, |it, font| it.terminal_font = font);
                this.fonts = Some([text, code, terminal]);
                cx.notify();
            })
            .ok();
        })
        .detach();
    }
}

impl Render for Appearance {
    fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let theme = Theme::of(cx);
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
        let terminal_sample = div().font_family(terminal_font(cx)).child(TERMINAL_SAMPLE);
        let line = || div().border_b_1().border_color(theme.border);
        let card = card(theme).flex().flex_col().gap_3();
        card.child(choice("Colors", "Each has a light and a dark mode.", place().child(palettes(cx)), theme))
            .child(line())
            .child(choice("Mode", "Auto follows your system.", place().child(mode), theme))
            .child(line())
            .child(choice("Font", "For everything but code.", list(0), theme))
            .child(line())
            .child(choice("Code font", sample, list(1), theme))
            .child(line())
            .child(choice("Terminal font", terminal_sample, list(2), theme))
            .child(line())
            .child(choice("Text size", "Everything else grows with it.", place().child(size), theme))
    }
}

/// A sample of each set of colors, in the mode that the app has now.
fn palettes(cx: &mut Context<Appearance>) -> Div {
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
