//! What the whole app looks like.
//!
//! The user chooses the colors: a `Palette`, which has values for light and for dark mode, and the `Mode`. What
//! was chosen is the global `Theme`, which everything that is drawn asks for with `Theme::of`.
//!
//! Corners: `rounded_sm` for what is inside of something else, such as badges, `rounded_md` for everything
//! else, and GPUI Kit's larger ones for what floats above the window. A round dot is a status, and a square
//! one is a profile. The photo of an agent is round too.

use crate::{chat::visible, preferences::Preferences};
use gpui::{
    AnyElement, AnyView, App, ClipboardItem, Context, Div, ElementId, Entity, Font, FontFeatures, FontStyle,
    FontWeight, Global, Hsla, ObjectFit, Pixels, Rems, RenderImage, Rgba, ShapedLine, SharedString, Stateful,
    StyleRefinement, Svg, TextAlign, TextRun, TextStyle, TimedTransformation, Transformation, WeakEntity,
    Window, WindowAppearance, canvas, div, font, hsla, img, point, prelude::*, px, relative, rems, rgb, svg,
};
use gpui_kit::{
    base::{SelectableText, TextViewStyle},
    component::{
        self as kit, ActiveTheme, Icon, Size,
        highlighter::{SyntaxColors, ThemeStyle},
        input::{Textarea, TextareaState},
        tooltip::Tooltip,
    },
};
use serde::{Deserialize, Serialize};
use serde_json::json;
use std::{
    collections::{BTreeMap, BTreeSet},
    ops::RangeInclusive,
    sync::Arc,
    time::Duration,
};
use url::Url;

/// The bars at the top of the list and of the chats, which form one line.
pub const BAR_HEIGHT: Rems = rems(2.5);

/// The icons at the left of the window.
pub const RAIL_WIDTH: Rems = rems(3.);

/// The size of `text_sm`, which most text has, in pixels.
pub const TEXT_SIZE: u8 = 14;

pub const TEXT_SIZES: RangeInclusive<u8> = 12..=20;

/// The space above and below the code of a block, and the height of its lines.
const CODE_PADDING: Rems = rems(0.875);
const CODE_LINE: Rems = rems(1.3);

/// How far GPUI Kit keeps the button of a code block from its top and its right side.
const CODE_BUTTON_INSET: Rems = rems(0.5);

/// An `xsmall` button.
const CODE_BUTTON: Rems = rems(1.25);

/// The line of `main_number`, and of the numbers beside it.
pub const NUMBER_HEIGHT: Rems = rems(2.25);

const LOADER_TURN: Duration = Duration::from_millis(900);

/// Enough to look smooth. Each step still sends the picture to the screen again.
const LOADER_FPS: f32 = 60.;

/// Icons that GPUI Kit doesn't put into the app.
pub fn paperclip_icon() -> Icon {
    Icon::default().data(include_bytes!("../assets/paperclip.svg"))
}

pub fn image_icon() -> Icon {
    Icon::default().data(include_bytes!("../assets/image.svg"))
}

pub fn archive_icon() -> Icon {
    Icon::default().data(include_bytes!("../assets/archive.svg"))
}

pub fn filter_icon() -> Icon {
    Icon::default().data(include_bytes!("../assets/list-filter.svg"))
}

pub fn chats_icon() -> Icon {
    Icon::default().data(include_bytes!("../assets/message-square.svg"))
}

pub fn machines_icon() -> Icon {
    Icon::default().data(include_bytes!("../assets/server.svg"))
}

pub fn monitor_icon() -> Icon {
    Icon::default().data(include_bytes!("../assets/monitor.svg"))
}

pub fn pencil_icon() -> Icon {
    Icon::default().data(include_bytes!("../assets/pencil.svg"))
}

pub fn retry_icon() -> Icon {
    Icon::default().data(include_bytes!("../assets/rotate-ccw.svg"))
}

/// Goes back to an earlier message.
pub fn restore_icon() -> Icon {
    Icon::default().data(include_bytes!("../assets/undo.svg"))
}

pub fn stop_icon() -> Icon {
    Icon::default().data(include_bytes!("../assets/stop.svg"))
}

/// For what is read aloud.
pub fn voice_icon() -> Icon {
    Icon::default().data(include_bytes!("../assets/volume-2.svg"))
}

pub fn video_icon() -> Icon {
    Icon::default().data(include_bytes!("../assets/video.svg"))
}

/// For a command in the background. It stands still, since a server can run forever.
pub fn terminal_icon() -> Icon {
    Icon::default().data(include_bytes!("../assets/terminal.svg"))
}

/// Answers one message.
pub fn reply_icon() -> Icon {
    Icon::default().data(include_bytes!("../assets/reply.svg"))
}

/// Hands a message that waits to the work that goes on.
pub fn push_icon() -> Icon {
    Icon::default().data(include_bytes!("../assets/corner-down-right.svg"))
}

pub fn todo_icon() -> Icon {
    Icon::default().data(include_bytes!("../assets/list-todo.svg"))
}

/// For a goal that Hermes works on by itself.
pub fn target_icon() -> Icon {
    Icon::default().data(include_bytes!("../assets/target.svg"))
}

/// For what Hermes does again and again.
pub fn repeat_icon() -> Icon {
    Icon::default().data(include_bytes!("../assets/repeat.svg"))
}

/// Something that nobody has begun.
pub fn circle_icon() -> Icon {
    Icon::default().data(include_bytes!("../assets/circle.svg"))
}

/// What is being done now.
pub fn arrow_icon() -> Icon {
    Icon::default().data(include_bytes!("../assets/arrow-right.svg"))
}

pub fn clock_icon() -> Icon {
    Icon::default().data(include_bytes!("../assets/clock.svg"))
}

/// For the model, where its name has no space.
pub fn model_icon() -> Icon {
    Icon::default().data(include_bytes!("../assets/cpu.svg"))
}

pub fn subagent_icon() -> Icon {
    Icon::default().data(include_bytes!("../assets/bot.svg"))
}

pub fn groups_icon() -> Icon {
    Icon::default().data(include_bytes!("../assets/users.svg"))
}

pub fn routines_icon() -> Icon {
    Icon::default().data(include_bytes!("../assets/calendar-clock.svg"))
}

pub fn kanban_icon() -> Icon {
    Icon::default().data(include_bytes!("../assets/kanban.svg"))
}

pub fn usage_icon() -> Icon {
    Icon::default().data(include_bytes!("../assets/chart-column.svg"))
}

/// A question that isn't a message of the chat.
pub fn side_icon() -> Icon {
    Icon::default().data(include_bytes!("../assets/message-circle-question.svg"))
}

pub fn mention_icon() -> Icon {
    Icon::default().data(include_bytes!("../assets/at-sign.svg"))
}

/// How wide a text is in `text_xs`, and in a weight if it has its own.
pub fn small_text_width(text: SharedString, weight: Option<FontWeight>, window: &Window) -> Pixels {
    let style = window.text_style();
    small_line(text, TextStyle { font_weight: weight.unwrap_or(style.font_weight), ..style }, window).width
}

/// A line of details in `text_xs`, for what a canvas draws by itself.
pub fn detail_line(text: SharedString, theme: Theme, window: &Window) -> ShapedLine {
    small_line(text, TextStyle { color: theme.muted, ..window.text_style() }, window)
}

fn small_line(text: SharedString, style: TextStyle, window: &Window) -> ShapedLine {
    let size = rems(0.75).to_pixels(window.rem_size());
    let run = style.to_run(text.len());
    window.text_system().shape_line(text, size, &[run], None)
}

/// Where the user writes a message. While it is empty, it says the first of the two texts, or the second where the
/// first would be cut off. Only while it is painted is it known how wide it is, so the text is chosen there, and never
/// changes a frame later.
pub fn message_box(
    state: &Entity<TextareaState>,
    (long, short): (SharedString, SharedString),
    on_paste: impl Fn(&ClipboardItem, &mut Window, &mut App) -> bool + 'static,
    is_readonly: bool,
    theme: Theme,
) -> Div {
    let text = Textarea::new(state).appearance(false).bordered(false).aria_label(long.clone());
    let text = text.readonly(is_readonly);
    let state = state.clone();
    let placeholder = canvas(
        |_, _, _| {},
        move |bounds, (), window, cx| {
            if !state.read(cx).value().is_empty() {
                return;
            }
            // As the widget places its text.
            let space = point(Size::default().input_px(), Size::default().input_py());
            let (size, line) =
                (rems(0.875).to_pixels(window.rem_size()), rems(1.25).to_pixels(window.rem_size()));
            let style = TextStyle { color: theme.muted, ..window.text_style() };
            let shape = |text: SharedString| {
                let run = style.to_run(text.len());
                window.text_system().shape_line(text, size, &[run], None)
            };
            let whole = shape(long);
            let is_cut = whole.width > bounds.size.width - space.x;
            let text = if is_cut { shape(short) } else { whole };
            text.paint(bounds.origin + space, line, TextAlign::Left, None, window, cx).ok();
        },
    );
    let placeholder = placeholder.absolute().inset_0();
    div().relative().ml(px(-4.)).child(text.on_paste(on_paste)).child(placeholder)
}

/// A size that grows with the text, for what can't be given in rems.
pub fn scaled(size: Pixels, cx: &App) -> Pixels {
    size * (f32::from(cx.theme().font_size) / 16.)
}

/// Gives the user's fonts and text size to the whole app. Everything that is sized in rems follows.
pub fn install_text(cx: &mut App) {
    let preferences = Preferences::of(cx);
    let text_size = preferences.font_size.clamp(*TEXT_SIZES.start(), *TEXT_SIZES.end());
    // The user may have removed them since.
    let main_font = preferences.main_font.filter(|name| is_installed(name, cx));
    let code_font = preferences.code_font.filter(|name| is_installed(name, cx));
    let scale = f32::from(text_size) / f32::from(TEXT_SIZE);
    let default = kit::Theme::default();
    kit::Theme::update(cx, |theme| {
        theme.font_size = default.font_size * scale;
        theme.mono_font_size = default.mono_font_size * scale;
        theme.font_family = main_font.unwrap_or(default.font_family);
        theme.mono_font_family = code_font.unwrap_or(default.mono_font_family);
    });
}

/// The font of a terminal. Only a terminal and its sample in the settings have it.
pub fn terminal_font(cx: &App) -> SharedString {
    Preferences::of(cx).terminal_font_or(&cx.theme().mono_font_family, |name| is_installed(name, cx))
}

/// Whether there is a font with this name. Others are drawn in the same font as a name that nothing has.
fn is_installed(name: &SharedString, cx: &App) -> bool {
    let text = cx.text_system();
    text.resolve_font(&font(name.clone())) != text.resolve_font(&font("No font has this name"))
}

/// Shows a chat's whole title, for where there isn't enough room for it. What is longer than the window is cut off
/// at its end, or it would go over the edge.
pub fn title_tooltip(title: SharedString) -> impl Fn(&mut Window, &mut App) -> AnyView {
    move |window, cx| {
        let title = title.clone();
        Tooltip::element(move |window, _| {
            let lines = (window.viewport_size().height / (window.rem_size() * 1.5)) as usize;
            let text = div().max_w(rems(26.25)).line_clamp(lines.saturating_sub(2).max(1)).text_ellipsis();
            text.child(title.clone())
        })
        .build(window, cx)
    }
}

/// The address that a click on a link opens, as `link_tooltip` shows it.
struct LinkTooltip {
    shown: AnyView,
    is_due: bool,
}

impl Render for LinkTooltip {
    fn render(&mut self, _: &mut Window, _: &mut Context<Self>) -> impl IntoElement {
        div().when(self.is_due, |it| it.child(self.shown.clone()))
    }
}

/// Shows where a link in Markdown really leads. GPUI Kit asks for it as soon as the pointer is on the link, so it
/// waits as long as GPUI does for all other tooltips, and nothing flashes while the user moves over a text.
pub fn link_tooltip(url: &SharedString, window: &mut Window, cx: &mut App) -> AnyView {
    let shown = address_tooltip(url.clone())(window, cx);
    let tooltip = cx.new(|cx| {
        cx.spawn(async move |this: WeakEntity<LinkTooltip>, cx| {
            cx.background_executor().timer(Duration::from_millis(500)).await;
            this.update(cx, |this, cx| {
                this.is_due = true;
                cx.notify();
            })
            .ok();
        })
        .detach();
        LinkTooltip { shown, is_due: false }
    });
    tooltip.into()
}

/// The same for what isn't Markdown, where GPUI waits by itself.
pub fn address_tooltip(url: SharedString) -> impl Fn(&mut Window, &mut App) -> AnyView {
    move |window, cx| {
        let (address, host) = (whole_address(&url), hidden_host(&url));
        Tooltip::element(move |window, cx| {
            let lines = (window.viewport_size().height / (window.rem_size() * 1.5)) as usize;
            // The host has space below also if the address is longer than the window.
            let lines = lines.saturating_sub(if host.is_some() { 8 } else { 2 }).max(1);
            let host = host.as_ref().map(|host| format!("Leads to {host}"));
            div()
                .max_w(rems(26.25))
                .child(div().line_clamp(lines).text_ellipsis().child(address.clone()))
                .children(host.map(|host| div().text_color(Theme::of(cx).warning).child(host)))
        })
        .build(window, cx)
    }
}

/// An address with everything that could hide a part of it.
fn whole_address(url: &str) -> String {
    visible(url).replace('\n', "\\u{a}").replace('\t', "\\u{9}")
}

/// The host that a browser opens, if the address doesn't plainly begin with it: there is a user before it, or it is
/// written with other letters, which can look like those of another site.
fn hidden_host(url: &str) -> Option<String> {
    let parsed = Url::parse(url).ok()?;
    let host = parsed.host_str()?;
    let written = url.split_once("//").map_or(url, |(_, rest)| rest).to_ascii_lowercase();
    let is_plain = written
        .strip_prefix(host)
        .is_some_and(|rest| rest.is_empty() || rest.starts_with(['/', '?', '#', ':']));
    let has_user = !parsed.username().is_empty() || parsed.password().is_some();
    (has_user || !is_plain).then(|| host.to_owned())
}

/// The name of a file on one line. Its ending says what it is, so it is cut in its middle, and shown whole in a tooltip.
pub fn file_name(name: SharedString) -> Stateful<Div> {
    div().id("file-name").truncate().text_ellipsis_middle().child(name.clone()).tooltip(title_tooltip(name))
}

/// A round dot for a status.
pub fn status_dot(color: Hsla) -> Div {
    div().flex_none().size(rems(0.5)).rounded_full().bg(color)
}

/// Keeps a dot apart from the picture that it is on.
pub fn around_dot(dot: Div, background: Hsla) -> Div {
    div().p(rems(0.125)).rounded_full().bg(background).child(dot)
}

/// A square dot for a profile.
pub fn profile_dot(color: Hsla) -> Div {
    div().flex_none().size(rems(0.5)).rounded(px(2.)).bg(color)
}

/// The photo of an agent, or without one the first letter of its name on the color of its profile. It is the only thing
/// besides dots that is round.
pub fn face(photo: Option<Arc<RenderImage>>, name: &str, side: Rems, color: Hsla, theme: Theme) -> Div {
    let face = div().flex().flex_none().items_center().justify_center().size(side).rounded_full();
    let first = name.chars().next().map(|first| first.to_uppercase().to_string());
    match photo {
        Some(photo) => face.child(img(photo).size_full().rounded_full().object_fit(ObjectFit::Cover)),
        None => face
            .bg(color)
            .text_color(theme.background)
            .text_size(rems(side.0 * 0.45))
            .line_height(side)
            .font_weight(FontWeight::SEMIBOLD)
            .child(first.unwrap_or_default()),
    }
}

/// The one number that a page is about. No other text is as large.
pub fn main_number(number: impl Into<SharedString>) -> Div {
    div().text_3xl().line_height(NUMBER_HEIGHT).font_weight(FontWeight::SEMIBOLD).child(number.into())
}

/// Stands where a text comes later, as wide as that is about, in rems. It is as high as the letters and not as their line.
pub fn placeholder(width: f32, theme: Theme) -> Div {
    div().flex_none().w(rems(width)).max_w_full().h(rems(0.75)).rounded_sm().bg(theme.raised)
}

/// The place of a small icon before a line of text, so that such lines start at the same place.
pub fn icon_slot() -> BesideText {
    beside_text().justify_center().w(rems(1.))
}

/// Puts a sign at the height of the letters of the text beside it.
///
/// In a row that centers what is in it, a sign alone is too high: what is centered of a text is its line, and
/// the letters stand below the middle of their line. How far depends on the font.
pub fn beside_text() -> BesideText {
    BesideText(div().flex().flex_none().items_center())
}

/// Plain text that the user can select, together with the replies around it.
///
/// It says that it stands where it is drawn, as replies do. Otherwise GPUI Kit takes it for the first text of
/// all, and a selection from one reply to another skips it, or copies it before them.
pub fn selectable(id: impl Into<ElementId>, text: impl Into<SharedString>) -> SelectableText {
    SelectableText::new(id, text).in_paint_order()
}

/// The button at the top right of a code block. It is on the same line as the first line of the code, so the
/// block needs the style [`code_block_with_button`].
pub fn code_block_button(button: impl IntoElement) -> Div {
    // The middle of this is the middle of the line.
    let height = (CODE_PADDING.0 - CODE_BUTTON_INSET.0) * 2. + CODE_LINE.0;
    div().flex().items_center().h(rems(height)).child(beside_text().child(button))
}

/// A code block that keeps the place of its button free, also next to long lines.
pub fn code_block_with_button() -> StyleRefinement {
    StyleRefinement::default()
        .rounded_md()
        .py(CODE_PADDING)
        .pr(rems(CODE_BUTTON_INSET.0 * 2. + CODE_BUTTON.0))
        .line_height(CODE_LINE)
}

#[derive(IntoElement)]
pub struct BesideText(Div);

impl ParentElement for BesideText {
    fn extend(&mut self, elements: impl IntoIterator<Item = AnyElement>) {
        self.0.extend(elements);
    }
}

impl Styled for BesideText {
    fn style(&mut self) -> &mut StyleRefinement {
        self.0.style()
    }
}

impl RenderOnce for BesideText {
    fn render(self, window: &mut Window, _: &mut App) -> impl IntoElement {
        self.0.relative().top(shift_of_letters(window, |_, small| small))
    }
}

/// The words on a button that has a frame and other signs, such as the arrow of a list. The middle of the frame is fixed,
/// so it is the letters that have to move: their capitals are in the middle. Too long ones are cut off.
pub fn button_text(text: impl Into<SharedString>) -> impl IntoElement {
    ButtonText(text.into())
}

#[derive(IntoElement)]
struct ButtonText(SharedString);

impl RenderOnce for ButtonText {
    fn render(self, window: &mut Window, _: &mut App) -> impl IntoElement {
        div()
            .min_w_0()
            .truncate()
            .relative()
            .top(-shift_of_letters(window, |capital, _| capital))
            .child(self.0)
    }
}

/// The same as `letters_below_middle`, for the text that is drawn now. `second` chooses which letters count besides the
/// capitals, from the height of the capitals and of the small ones.
fn shift_of_letters(window: &Window, second: fn(Pixels, Pixels) -> Pixels) -> Pixels {
    let style = window.text_style();
    let size = style.font_size.to_pixels(window.rem_size());
    let text = window.text_system();
    let font = text.resolve_font(&style.font());
    let (capital, small) = (text.cap_height(font, size), text.x_height(font, size));
    letters_below_middle(text.ascent(font, size), text.descent(font, size), capital, second(capital, small))
}

/// How far the middle of the letters is below the middle of their line. The middle of the letters is between
/// that of the capitals and that of the small ones.
fn letters_below_middle(ascent: Pixels, descent: Pixels, capital: Pixels, small: Pixels) -> Pixels {
    // Some fonts don't say how high their letters are.
    if capital <= px(0.) || small <= px(0.) {
        return px(0.);
    }
    let baseline = (ascent - descent.abs()) / 2.;
    baseline - (capital + small) / 4.
}

/// A turning circle that shows that something is going on. Its size is in pixels if the text has its usual one.
///
/// GPUI turns it in the picture that it already has. The spinner of GPUI Kit draws its whole view again for
/// every frame of the screen, which costs a lot while Hermes works.
pub fn loader(size: f32, color: Hsla) -> Svg {
    let turning = TimedTransformation::rotation(LOADER_TURN, Transformation::default());
    svg()
        .data(include_bytes!("../assets/loader-circle.svg"))
        .flex_none()
        .size(rems(size / 16.))
        .text_color(color)
        .with_timed_transformation(turning.with_max_fps(LOADER_FPS))
}

/// A ring that is filled up to `share`, from the top. Its size is in pixels if the text has its usual one.
pub fn ring(share: f64, size: f32, color: Hsla, track: Hsla) -> Div {
    // Whole percents, since GPUI keeps each picture. A little is seen, and so is what is left.
    let percent = match share {
        ..=0. => 0.,
        1.0.. => 100.,
        _ => (share * 100.).round().clamp(4., 97.),
    };
    let circle = |percent: f64, color: Hsla| {
        let (radius, whole) = (9., 18. * std::f64::consts::PI);
        let part = whole * percent / 100.;
        let picture = format!(
            r#"<svg xmlns="http://www.w3.org/2000/svg" width="24" height="24" viewBox="0 0 24 24" fill="none" stroke="currentColor" stroke-width="4"><circle cx="12" cy="12" r="{radius}" stroke-dasharray="{part:.2} {whole:.2}" transform="rotate(-90 12 12)"/></svg>"#
        );
        svg().data(picture.as_bytes()).absolute().inset_0().size_full().text_color(color)
    };
    let ring = div().relative().flex_none().size(rems(size / 16.)).child(circle(100., track));
    ring.children((percent > 0.).then(|| circle(percent, color)))
}

/// A small bar that is filled up to `share`, with round ends. Its width is in rems.
pub fn bar(share: f64, width: f32, color: Hsla, track: Hsla) -> Div {
    let height = rems(0.25);
    // A little is not nothing.
    let fill = div().h_full().rounded_full().bg(color).w(relative(share.clamp(0., 1.) as f32)).min_w(height);
    let bar = div().flex_none().w(rems(width)).h(height).rounded_full().bg(track);
    bar.children((share > 0.).then_some(fill))
}

/// How much of its color a filled button keeps under the pointer, and while it is pressed.
const HOVERED: f32 = 0.9;
const PRESSED: f32 = 0.83;

/// A set of colors. Each has one idea for its backgrounds, and all colors mean the same in all of them.
#[derive(Clone, Copy, Debug, Default, Deserialize, PartialEq, Serialize)]
#[serde(rename_all = "lowercase")]
pub enum Palette {
    /// Bluish gray, with text like ink.
    #[default]
    Ink,
    /// Warm like paper. Blue is the only cold color, so that what is active stands out.
    Paper,
    /// The chat is a sheet on a green blue desk, and the lightest area in both modes.
    Sheet,
}

/// Whether the app is light or dark.
#[derive(Clone, Copy, Debug, Default, Deserialize, PartialEq, Serialize)]
#[serde(rename_all = "lowercase")]
pub enum Mode {
    /// Like the system, also when that changes.
    #[default]
    Auto,
    Light,
    Dark,
}

impl Mode {
    pub const ALL: [Self; 3] = [Self::Auto, Self::Light, Self::Dark];

    pub fn name(self) -> &'static str {
        match self {
            Self::Auto => "Auto",
            Self::Light => "Light",
            Self::Dark => "Dark",
        }
    }

    /// What the app has instead of the mode of the system.
    fn forced(self) -> Option<WindowAppearance> {
        match self {
            Self::Auto => None,
            Self::Light => Some(WindowAppearance::Light),
            Self::Dark => Some(WindowAppearance::Dark),
        }
    }

    fn is_dark(self, system: WindowAppearance) -> bool {
        let appearance = self.forced().unwrap_or(system);
        matches!(appearance, WindowAppearance::Dark | WindowAppearance::VibrantDark)
    }
}

/// The appearance of the system, as a window last told it. GPUI can't be asked for it while it tells that it
/// changed.
struct System(WindowAppearance);

impl Global for System {}

/// Gives the user's colors to the whole app, now and whenever the system changes between light and dark.
pub fn follow_system(window: &Window, cx: &mut App) {
    cx.set_global(System(window.appearance()));
    install_colors(cx);
    window
        .observe_window_appearance(|window, cx| {
            cx.set_global(System(window.appearance()));
            install_colors(cx);
        })
        .detach();
}

/// Gives the user's colors to the whole app, unless it has them already.
pub fn install_colors(cx: &mut App) {
    let Preferences { palette, mode, .. } = Preferences::of(cx);
    let Some(System(system)) = cx.try_global() else { return };
    let is_dark = mode.is_dark(*system);
    let theme = palette.theme(is_dark);
    if cx.try_global::<Theme>() != Some(&theme) {
        cx.set_global(theme);
        theme.install(cx);
    }
}

/// Gives the user's mode to what the system draws, such as the title bar. Only macOS can do it.
pub fn install_mode(cx: &mut App) {
    cx.set_window_appearance(Preferences::of(cx).mode.forced());
}

#[derive(Clone, Copy, PartialEq)]
pub struct Theme {
    pub background: Hsla,
    pub panel: Hsla,
    pub hover: Hsla,
    pub border: Hsla,
    pub accent: Hsla,
    pub text: Hsla,
    pub muted: Hsla,
    /// Gray, for what matters less than `muted`. It is as light as text can be.
    pub faint: Hsla,
    pub error: Hsla,
    pub warning: Hsla,
    /// Like `warning`, for areas and stars. Text in it is hard to read.
    pub highlight: Hsla,
    pub success: Hsla,
    /// Code between words.
    pub code: Hsla,
    /// Behind the user's messages and the composer.
    pub raised: Hsla,
    pub is_dark: bool,
}

impl Global for Theme {}

/// A color of a terminal, as a program asks for it.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Ink {
    /// The one of letters without a color.
    Text,
    /// The one behind them.
    Back,
    /// One of the 256. The first 16 are from the theme.
    Index(u8),
    Rgb(u8, u8, u8),
}

impl Palette {
    pub const ALL: [Self; 3] = [Self::Ink, Self::Paper, Self::Sheet];

    pub fn name(self) -> &'static str {
        match self {
            Self::Ink => "Ink",
            Self::Paper => "Paper",
            Self::Sheet => "Sheet",
        }
    }

    pub fn theme(self, is_dark: bool) -> Theme {
        let color = |hex| Hsla::from(rgb(hex));
        match (self, is_dark) {
            (Self::Ink, false) => Theme {
                background: color(0xeff1f5),
                panel: color(0xe6e9ef),
                hover: color(0xcbd1de),
                border: color(0xbac1d1),
                accent: color(0x1a4cc4),
                text: color(0x25273c),
                muted: color(0x43465d),
                faint: color(0x535562),
                error: color(0x9c0a30),
                warning: color(0x7a4300),
                highlight: color(0xdf8e1d),
                success: color(0x006e46),
                raised: color(0xd6dbe6),
                code: color(0x6a28cc),
                is_dark,
            },
            (Self::Ink, true) => Theme {
                background: color(0x11111b),
                panel: color(0x181825),
                hover: color(0x333549),
                border: color(0x404259),
                accent: color(0x9cc1ff),
                text: color(0xdfe5f9),
                muted: color(0xadb3cb),
                faint: color(0xa0a2ae),
                error: color(0xf78fac),
                warning: color(0xf9e2af),
                highlight: color(0xf9e2af),
                success: color(0xa6e3a1),
                raised: color(0x27283b),
                code: color(0xd3b4fa),
                is_dark,
            },
            (Self::Paper, false) => Theme {
                background: color(0xfcfaf6),
                panel: color(0xf4f0e9),
                hover: color(0xe0d8ca),
                border: color(0xd2c8b7),
                accent: color(0x1b4fbd),
                text: color(0x2b2621),
                muted: color(0x554d43),
                faint: color(0x5f584f),
                error: color(0x9c0a30),
                warning: color(0x804400),
                highlight: color(0xdd911c),
                success: color(0x007048),
                raised: color(0xebe4d9),
                code: color(0x7a2fae),
                is_dark,
            },
            (Self::Paper, true) => Theme {
                background: color(0x171513),
                panel: color(0x1f1c19),
                hover: color(0x39352f),
                border: color(0x4a443c),
                accent: color(0x9dc0f7),
                text: color(0xece6db),
                muted: color(0xbab1a4),
                faint: color(0xa79f94),
                error: color(0xf58ba0),
                warning: color(0xf0cc85),
                highlight: color(0xf0cc85),
                success: color(0xa4dc98),
                raised: color(0x2e2a25),
                code: color(0xd9b3ee),
                is_dark,
            },
            (Self::Sheet, false) => Theme {
                background: color(0xfcfdfd),
                panel: color(0xdfeaea),
                hover: color(0xc2d7d9),
                border: color(0xa9c4c7),
                accent: color(0x3a3cc8),
                text: color(0x15282c),
                muted: color(0x38525a),
                faint: color(0x46595f),
                error: color(0x9c0a30),
                warning: color(0x7a4300),
                highlight: color(0xe0951c),
                success: color(0x007048),
                raised: color(0xcfe0e2),
                code: color(0x7d22ae),
                is_dark,
            },
            (Self::Sheet, true) => Theme {
                background: color(0x1b2427),
                panel: color(0x0f1719),
                hover: color(0x28373b),
                border: color(0x3d5156),
                accent: color(0xb0b8ff),
                text: color(0xe2eeee),
                muted: color(0xadbfc2),
                faint: color(0x9aabae),
                error: color(0xff90ab),
                warning: color(0xf3cf7c),
                highlight: color(0xf3cf7c),
                success: color(0x92e3a4),
                raised: color(0x2b3a3e),
                code: color(0xdeb0f5),
                is_dark,
            },
        }
    }
}

impl Theme {
    /// The colors that the app has now.
    pub fn of(cx: &App) -> Self {
        *cx.global::<Self>()
    }

    /// The text color of a profile's tag. All hues are equally bright, so none is harder to read than another.
    pub fn tag(&self, hue: f32) -> Hsla {
        match self.is_dark {
            true => with_luminance(hsla(hue, 0.75, 0.76, 1.), 0.52),
            false => with_luminance(hsla(hue, 0.85, 0.5, 1.), 0.065),
        }
    }

    /// An area in the color of a profile, such as a bar, a little lighter in light mode, where the color is made
    /// for text and too heavy. `same` counts the machines before this one that have a profile of this name.
    pub fn area(&self, hue: f32, same: usize) -> Hsla {
        let shade = if self.is_dark { 1. } else { 0.75 };
        self.tag(hue).opacity(shade * [1., 0.6, 0.35][same.min(2)])
    }

    /// The color of a part of one whole, such as of the context. The largest part has rank 0, and is the darkest.
    pub fn shade(&self, rank: usize) -> Hsla {
        const SHADES: [f32; 6] = [1., 0.75, 0.56, 0.42, 0.31, 0.22];
        self.accent.opacity(SHADES[rank.min(SHADES.len() - 1)])
    }

    /// Behind what a search found, for letters with the color `text`.
    pub fn hit(self) -> Hsla {
        self.highlight.opacity(0.25)
    }

    /// Text on `highlight`, which is a light color in both modes.
    pub fn on_highlight(self) -> Hsla {
        rgb(0x11111b).into()
    }

    /// A color of a terminal, for an area. The first 8 are black, red, green, yellow, blue, magenta, cyan and white, and
    /// the next 8 the same but brighter.
    pub fn ink(self, ink: Ink) -> Hsla {
        let white = Hsla::from(rgb(0xffffff));
        let index = match ink {
            Ink::Text => return self.text,
            Ink::Back => return self.background,
            Ink::Rgb(r, g, b) => {
                return Rgba {
                    r: f32::from(r) / 255.,
                    g: f32::from(g) / 255.,
                    b: f32::from(b) / 255.,
                    a: 1.,
                }
                .into();
            }
            Ink::Index(index) => index,
        };
        let cyan = if self.is_dark { rgb(0x8bdcdb) } else { rgb(0x0b6470) };
        let bright = |color: Hsla| if index > 8 { color.blend(white.opacity(0.2)) } else { color };
        match index {
            0 => {
                if self.is_dark {
                    self.hover
                } else {
                    self.text
                }
            }
            7 => {
                if self.is_dark {
                    self.muted
                } else {
                    self.border
                }
            }
            8 => self.faint,
            15 => white,
            1 | 9 => bright(self.error),
            2 | 10 => bright(self.success),
            3 | 11 => bright(self.warning),
            4 | 12 => bright(self.accent),
            5 | 13 => bright(self.code),
            6 | 14 => bright(cyan.into()),
            // A cube of 6 steps for each part, and then 24 grays, which are the same everywhere.
            16..=231 => {
                let index = index - 16;
                let part = |it: u8| if it == 0 { 0 } else { 55 + 40 * it };
                self.ink(Ink::Rgb(part(index / 36), part(index / 6 % 6), part(index % 6)))
            }
            232.. => {
                let gray = 8 + 10 * (index - 232);
                self.ink(Ink::Rgb(gray, gray, gray))
            }
        }
    }

    /// A letter of a terminal on this background. Those in one of the colors of the theme can always be read, and a
    /// program that names its color itself gets that one.
    pub fn letter(self, ink: Ink, back: Hsla) -> Hsla {
        let color = self.ink(ink);
        if matches!(ink, Ink::Rgb(..) | Ink::Index(16..)) {
            return color;
        }
        // A little more than text needs, for what rounding takes.
        const CONTRAST: f32 = 4.6;
        let (own, behind) = (luminance(color), luminance(back));
        if (own.max(behind) + 0.05) / (own.min(behind) + 0.05) >= CONTRAST {
            return color;
        }
        let (lighter, darker) = (CONTRAST * (behind + 0.05) - 0.05, (behind + 0.05) / CONTRAST - 0.05);
        let is_lighter = if own > behind { lighter <= 1. } else { darker < 0. };
        with_luminance(color, if is_lighter { lighter.min(1.) } else { darker.max(0.) })
    }

    /// The style of Markdown whose words have the color `text`, in this window.
    ///
    /// GPUI Kit sizes the columns of a table for cells with the padding of the usual text size, unless the
    /// style names one. GPUI then makes each padding a whole number of device pixels, and what it gains by
    /// that is missing for the words, which break before their last letter. So the style names one that is a
    /// whole number of them already: `cell_padding`.
    pub fn markdown(self, text: Hsla, window: &Window) -> TextViewStyle {
        let corners = StyleRefinement::default().rounded_md();
        TextViewStyle::default()
            .with_foreground(text)
            .with_muted_foreground(self.muted)
            .with_link(self.accent)
            .with_link_hover(self.accent)
            .with_selection(self.accent.opacity(0.3))
            .with_code_background(self.raised)
            .with_border(self.border)
            .with_code_block(corners.clone())
            .with_table(corners)
            .with_table_head(StyleRefinement::default().bg(self.raised).text_color(self.text))
            .with_table_cell(
                StyleRefinement::default().px(cell_padding(window.rem_size(), window.scale_factor())),
            )
            // GPUI Kit draws the background of code between words too low, so it has none.
            .with_inline_code_style(
                StyleRefinement::default().bg(gpui::transparent_black()).text_color(self.code),
            )
            .with_dark(self.is_dark)
    }

    /// Colors the parts of code that stand out. GPUI Kit's own colors are for white and black, and its comments
    /// can hardly be read on `raised`.
    fn color_code(self, code: &mut SyntaxColors) {
        // The library has no other way to make a style.
        let style = |color: Hsla| serde_json::from_value::<ThemeStyle>(json!({ "color": color })).ok();
        let hue = |degrees: f32| match self.is_dark {
            true => style(self.tag(degrees / 360.)),
            false => style(with_luminance(hsla(degrees / 360., 1., 0.5, 1.), 0.095)),
        };
        for part in [&mut code.comment, &mut code.comment_doc] {
            *part = style(self.muted);
        }
        for part in [&mut code.keyword, &mut code.tag, &mut code.title] {
            *part = style(self.accent);
        }
        for part in [&mut code.type_, &mut code.constructor, &mut code.text_literal, &mut code.text_code_span]
        {
            *part = style(self.code);
        }
        for part in [&mut code.function, &mut code.attribute, &mut code.link_text, &mut code.link_uri] {
            *part = hue(195.);
        }
        for part in [
            &mut code.string,
            &mut code.string_escape,
            &mut code.string_regex,
            &mut code.string_special,
            &mut code.string_special_symbol,
        ] {
            *part = hue(135.);
        }
        for part in [&mut code.constant, &mut code.boolean, &mut code.number, &mut code.variable_special] {
            *part = hue(22.);
        }
        for part in [&mut code.embedded, &mut code.property, &mut code.variable] {
            *part = style(self.text);
        }
    }

    /// Gives these colors to GPUI Kit's widgets.
    fn install(self, cx: &mut App) {
        let mode = if self.is_dark { kit::ThemeMode::Dark } else { kit::ThemeMode::Light };
        kit::Theme::change(mode, None, cx);
        kit::Theme::update(cx, |theme| {
            let colors = &mut theme.colors;
            colors.background = self.background;
            colors.foreground = self.text;
            colors.muted = self.raised;
            colors.muted_foreground = self.muted;
            colors.border = self.border;
            colors.input = self.border;
            colors.caret = self.text;
            colors.ring = self.accent;
            colors.link = self.accent;
            colors.link_hover = self.accent;
            colors.link_active = self.accent;
            // Tooltips, and the rows of tables.
            colors.popover = self.panel;
            colors.table_head = self.raised;
            colors.table_head_foreground = self.text;
            colors.popover_foreground = self.text;
            colors.accent = self.hover;
            colors.accent_foreground = self.text;
            for primary in [&mut colors.primary, &mut colors.button_primary] {
                *primary = self.accent;
            }
            for hover in [&mut colors.primary_hover, &mut colors.button_primary_hover] {
                *hover = self.accent.opacity(HOVERED);
            }
            for active in [&mut colors.primary_active, &mut colors.button_primary_active] {
                *active = self.accent.opacity(PRESSED);
            }
            for text in [&mut colors.primary_foreground, &mut colors.button_primary_foreground] {
                *text = self.background;
            }
            // Otherwise, icons and flat buttons are black or white, and gray under the pointer.
            colors.secondary = self.raised;
            colors.secondary_foreground = self.text;
            colors.secondary_hover = self.hover;
            colors.secondary_active = self.hover;
            colors.danger = self.error;
            colors.button_danger = self.error;
            colors.button_danger_hover = self.error.opacity(HOVERED);
            colors.button_danger_active = self.error.opacity(PRESSED);
            colors.button_danger_foreground = self.background;
            // Such as “Cancel” in a dialog, which is white otherwise.
            colors.button = self.background;
            colors.button_hover = self.hover;
            colors.button_active = self.hover;
            colors.button_foreground = self.text;
            colors.selection = self.accent.opacity(0.3);
            self.color_code(&mut Arc::make_mut(&mut theme.highlight_theme).style.syntax);
        });
        install_text(cx);
    }
}

/// The parts of a color, for a program that asks for it.
pub fn parts(color: Hsla) -> [u8; 3] {
    let Rgba { r, g, b, .. } = color.to_rgb();
    [r, g, b].map(|part| (part * 255.).round() as u8)
}

/// The letters of a terminal. Each has a cell of the same size, so none may be joined with the next one.
pub struct Letters {
    /// Plain, bold, italic, and both.
    fonts: [Font; 4],
    size: Pixels,
    pub cell: gpui::Size<Pixels>,
}

impl Letters {
    pub fn new(window: &Window, cx: &App) -> Self {
        let plain = Font {
            features: FontFeatures(Arc::new(["calt", "liga", "clig"].map(|it| (it.to_owned(), 0)).to_vec())),
            ..font(terminal_font(cx))
        };
        let bold = Font { weight: FontWeight::BOLD, ..plain.clone() };
        let slanted = |font: &Font| Font { style: FontStyle::Italic, ..font.clone() };
        let fonts = [plain.clone(), bold.clone(), slanted(&plain), slanted(&bold)];
        let (text, size) = (window.text_system(), cx.theme().mono_font_size);
        let font = text.resolve_font(&plain);
        let width = text.advance(font, size, 'm').map_or(size * 0.6, |it| it.width);
        // The lines of boxes meet if there is nothing between two rows.
        let height = text.ascent(font, size) + text.descent(font, size).abs();
        let cell = gpui::size(width.max(px(1.)), height.ceil().max(px(1.)));
        Self { fonts, size, cell }
    }

    /// A line of letters, each `columns` wide. Without that, they are as wide as the font has them.
    pub fn line(
        &self,
        text: SharedString,
        (is_bold, is_italic): (bool, bool),
        color: Hsla,
        columns: Option<usize>,
        window: &Window,
    ) -> ShapedLine {
        let font = self.fonts[usize::from(is_bold) + 2 * usize::from(is_italic)].clone();
        let run = TextRun {
            len: text.len(),
            font,
            color,
            background_color: None,
            underline: None,
            strikethrough: None,
        };
        let width = columns.map(|columns| self.cell.width * columns as f32);
        window.text_system().shape_line(text, self.size, &[run], width)
    }
}

/// How bright a color is, from 0 to 1, as WCAG defines it.
fn luminance(color: Hsla) -> f32 {
    let Rgba { r, g, b, .. } = color.to_rgb();
    0.2126 * linear(r) + 0.7152 * linear(g) + 0.0722 * linear(b)
}

/// A part of a color as an amount of light.
fn linear(part: f32) -> f32 {
    if part <= 0.04045 { part / 12.92 } else { ((part + 0.055) / 1.055).powf(2.4) }
}

/// Makes a color darker, or mixes it with white, until it is as bright as asked.
fn with_luminance(color: Hsla, target: f32) -> Hsla {
    let (own, Rgba { r, g, b, a }) = (luminance(color), color.to_rgb());
    let part = |part: f32| {
        let light = match own > target {
            true => linear(part) * target / own,
            false => linear(part) + (1. - linear(part)) * (target - own) / (1. - own),
        };
        if light <= 0.0031308 { light * 12.92 } else { 1.055 * light.powf(1. / 2.4) - 0.055 }
    };
    Rgba { r: part(r), g: part(g), b: part(b), a }.into()
}

/// The padding at each side of a table cell: that of `px_3`, to the nearest device pixel. See `Theme::markdown`.
fn cell_padding(rem_size: Pixels, scale_factor: f32) -> Pixels {
    let exact = rems(0.75).to_pixels(rem_size);
    px((f32::from(exact) * scale_factor).round() / scale_factor)
}

/// The same hue for a profile each time, from an FNV-1a hash of its name.
pub fn profile_hue(name: &str) -> f32 {
    let hash =
        name.bytes().fold(0x811c9dc5_u32, |hash, byte| (hash ^ u32::from(byte)).wrapping_mul(0x0100_0193));
    (hash % 360) as f32 / 360.
}

/// Profiles whose hues are closer look nearly the same, also if there are many.
const PROFILES_APART: f32 = 0.1;

/// How far apart two hues are, on the circle that they are on.
fn distance(one: f32, other: f32) -> f32 {
    let distance = (one - other).abs();
    distance.min(1. - distance)
}

/// The least that is between the hues of so many.
fn least_distance(count: usize) -> f32 {
    match count {
        0..=3 => 0.25,
        // As far as the middle of the largest gap always is.
        count => 1. / (2. * (count - 1) as f32),
    }
}

/// Moves hues apart that are too close. Each keeps its own if it can, so that an agent mostly has the same
/// color everywhere.
pub fn spread(hues: &[f32]) -> Vec<f32> {
    spread_by(hues, least_distance(hues.len()))
}

fn spread_by(hues: &[f32], least: f32) -> Vec<f32> {
    let mut taken: Vec<f32> = Vec::new();
    for hue in hues {
        let is_free = taken.iter().all(|it| distance(*it, *hue) >= least);
        taken.push(if is_free { *hue } else { middle_of_gap(&taken) });
    }
    taken
}

/// The hues of profiles that are seen together, far apart. Those that can keep their own do, also if one
/// before them has to move, so that it can't move onto them.
pub fn hues_apart<'a>(names: impl IntoIterator<Item = &'a str>) -> BTreeMap<&'a str, f32> {
    let names: BTreeSet<_> = names.into_iter().collect();
    let least = least_distance(names.len()).max(PROFILES_APART);
    let mut kept: Vec<f32> = Vec::new();
    let (mut order, moved): (Vec<_>, Vec<_>) = names.into_iter().partition(|name| {
        let hue = profile_hue(name);
        let is_free = kept.iter().all(|it| distance(*it, hue) >= least);
        kept.extend(is_free.then_some(hue));
        is_free
    });
    order.extend(moved);
    let hues = spread_by(&order.iter().map(|name| profile_hue(name)).collect::<Vec<_>>(), least);
    order.into_iter().zip(hues).collect()
}

/// The hue that is as far as possible from all others.
fn middle_of_gap(taken: &[f32]) -> f32 {
    let mut sorted = taken.to_vec();
    sorted.sort_by(f32::total_cmp);
    let next = sorted.iter().skip(1).copied().chain(sorted.first().map(|first| first + 1.));
    let gaps = sorted.iter().copied().zip(next);
    let largest = gaps.max_by(|one, other| (one.1 - one.0).total_cmp(&(other.1 - other.0)));
    largest.map_or(0., |(start, end)| (start + end) / 2. % 1.)
}

#[cfg(test)]
mod tests {
    use super::*;

    /// How well one color can be read on another, from 1 to 21, as WCAG defines it.
    fn contrast(one: Hsla, other: Hsla) -> f32 {
        let (one, other) = (luminance(one), luminance(other));
        (one.max(other) + 0.05) / (one.min(other) + 0.05)
    }

    /// All sets of colors with a name for each.
    fn themes() -> impl Iterator<Item = (String, Theme)> {
        let both = |palette: Palette| {
            [("light", false), ("dark", true)]
                .map(|(mode, is_dark)| (format!("{} in {mode} mode", palette.name()), palette.theme(is_dark)))
        };
        Palette::ALL.into_iter().flat_map(both)
    }

    /// Rows that are under the pointer or chosen.
    fn rows(theme: Theme) -> [Hsla; 2] {
        [theme.hover, theme.panel.blend(theme.accent.opacity(0.14))]
    }

    #[test]
    fn a_link_shows_where_it_leads() {
        let shown = |url: &str| (whole_address(url), hidden_host(url));
        let long =
            format!("https://shop.example/{}?next=https://other.example/@a", "part-of-a-path/".repeat(40));
        for url in [
            "https://docs.example/guide",
            "HTTPS://Docs.Example:8443?a@b#c",
            "https://docs.example/caf\u{e9}",
            "http://[::1]:9119/",
            "mailto:anna@mail.example",
            "notes/today.md",
            &long,
        ] {
            assert_eq!(shown(url), (url.to_owned(), None));
        }
        for (url, host) in [
            ("https://bank.example@evil.example", "evil.example"),
            ("https://bank.example:443@evil.example/a", "evil.example"),
            ("https://evil.example:a@evil.example", "evil.example"),
            ("https://@evil.example", "evil.example"),
            ("https:\\\\evil.example\\@bank.example", "evil.example"),
            ("https://b\u{fc}cher.example/a", "xn--bcher-kva.example"),
            ("https://%65vil.example", "evil.example"),
        ] {
            assert_eq!(shown(url), (url.to_owned(), Some(host.to_owned())));
        }
        let hidden = "https://bank.example\u{200b}.evil.example/\u{202e}a\n\tb";
        let whole = r"https://bank.example\u{200b}.evil.example/\u{202e}a\u{a}\u{9}b";
        assert_eq!(shown(hidden), (whole.to_owned(), Some("bank.example.evil.example".to_owned())));
    }

    #[test]
    fn rounding_leaves_the_padding_of_a_table_cell() {
        for size in TEXT_SIZES {
            // As `install_text` sets it.
            let rem_size = kit::Theme::default().font_size * (f32::from(size) / f32::from(TEXT_SIZE));
            for scale in [1., 1.25, 1.5, 1.75, 2.] {
                let padding = cell_padding(rem_size, scale);
                let device = f32::from(padding) * scale;
                assert!((device - device.round()).abs() < 0.001, "text {size} at {scale} has {device}");
                let change = padding - rems(0.75).to_pixels(rem_size);
                assert!(f32::from(change).abs() < 1., "text {size} at {scale} moves by {change:?}");
            }
        }
    }

    #[test]
    fn the_colors_of_a_terminal_can_be_read() {
        for (name, theme) in themes() {
            let inks = (0..16).map(Ink::Index).chain([Ink::Text, Ink::Back]).collect::<Vec<_>>();
            for back in inks.iter().copied().chain((16..=255).map(Ink::Index)) {
                let selected = theme.ink(back).blend(theme.accent.opacity(0.3));
                for ink in &inks {
                    for back in [theme.ink(back), selected] {
                        let contrast = contrast(theme.letter(*ink, back), back);
                        assert!(contrast >= 4.5, "{ink:?} on {back:?} of {name} has {contrast}");
                    }
                }
            }
            // The colors stay apart from each other, and from letters without one.
            let own = [1, 2, 3, 4, 5, 6].map(|index| theme.letter(Ink::Index(index), theme.background));
            for (index, color) in own.iter().enumerate() {
                assert!(own[..index].iter().chain([&theme.text]).all(|other| other != color), "{name}");
            }
            // What a program names itself stays.
            let gray = Ink::Rgb(128, 128, 128);
            assert_eq!(parts(theme.letter(gray, theme.ink(gray))), [128; 3]);
            assert_eq!(parts(theme.ink(Ink::Index(196))), [255, 0, 0]);
            assert_eq!(parts(theme.ink(Ink::Index(244))), [128; 3]);
        }
    }

    #[test]
    fn hues_are_far_apart() {
        for count in 2..=6_usize {
            let least = if count <= 3 { 0.25 } else { 0.5 / (count - 1) as f32 };
            for start in 0..40 {
                let close: Vec<_> = (0..count).map(|it| (start * 9 + it) as f32 / 360.).collect();
                let hues = spread(&close);
                assert_eq!(hues[0], close[0]);
                for (index, hue) in hues.iter().enumerate() {
                    let nearest = hues[..index].iter().map(|it| distance(*it, *hue)).fold(1., f32::min);
                    assert!(nearest >= least - 0.001, "{hues:?}");
                }
            }
        }
        assert_eq!(spread(&[0.1, 0.5]), [0.1, 0.5], "what is far apart stays");
    }

    #[test]
    fn profiles_keep_their_hue_if_they_can() {
        let of = |names: &[&'static str]| hues_apart(names.iter().copied());
        let names = ["work", "default", "research", "blog", "writer", "work"];
        let hues = of(&names);
        for name in ["default", "blog", "writer", "work"] {
            assert_eq!(hues[name], profile_hue(name), "{name}");
        }
        assert!(distance(hues["work"], hues["research"]) >= 1. / 8., "{hues:?}");
        let more = of(&["default", "personal", "work", "research", "server", "backup", "writer", "ops"]);
        assert!(distance(more["work"], more["research"]) >= PROFILES_APART, "{more:?}");
        let mut turned = names;
        turned.reverse();
        assert_eq!(of(&turned), hues, "the order says nothing");
        // Also with many, all are far apart, and who is far from all others stays.
        let many: Vec<String> = (0..12).map(|it| format!("agent{it}")).collect();
        for count in 1..=many.len() {
            let names = &many[..count];
            let hues = hues_apart(names.iter().map(String::as_str));
            let least = least_distance(count);
            for name in names {
                let others = names.iter().filter(|it| *it != name);
                assert!(others.clone().all(|it| distance(hues[&**it], hues[&**name]) >= least - 0.001));
                let close = least.max(PROFILES_APART);
                if others.clone().all(|it| distance(profile_hue(it), profile_hue(name)) >= close) {
                    assert_eq!(hues[&**name], profile_hue(name), "{name} of {count}");
                }
            }
        }
    }

    #[test]
    fn shades_of_a_profile_can_be_told_apart() {
        let mut least = [f32::MAX; 3];
        for (_, theme) in themes() {
            for hue in (0..360).map(|it| it as f32 / 360.) {
                let shades = [0, 1, 2].map(|same| theme.panel.blend(theme.area(hue, same)));
                least[0] = least[0].min(contrast(shades[0], shades[1]));
                least[1] = least[1].min(contrast(shades[1], shades[2]));
                least[2] = least[2].min(contrast(shades[2], theme.panel));
            }
        }
        // Areas count as told apart from 1.2 on.
        assert!(least.iter().all(|it| *it >= 1.4), "{least:?}");
    }

    #[test]
    fn only_auto_follows_the_system() {
        for (system, is_dark) in [
            (WindowAppearance::Light, false),
            (WindowAppearance::VibrantLight, false),
            (WindowAppearance::Dark, true),
            (WindowAppearance::VibrantDark, true),
        ] {
            assert_eq!(Mode::Auto.is_dark(system), is_dark);
            assert!(!Mode::Light.is_dark(system) && Mode::Dark.is_dark(system));
        }
    }

    #[test]
    fn text_can_be_read() {
        for (set, theme) in themes() {
            let (areas, rows) = ([theme.background, theme.panel], rows(theme));
            // Each with the least contrast that it needs on an area, and on a row.
            let texts = [
                ("text", theme.text, 10., 8.),
                ("muted", theme.muted, 6., 4.5),
                ("faint", theme.faint, 4.5, 4.5),
                ("accent", theme.accent, 4.5, 4.5),
                ("error", theme.error, 4.5, 4.5),
                ("warning", theme.warning, 4.5, 4.5),
                // On a row, it is only a dot.
                ("success", theme.success, 4.5, 3.),
            ];
            for (name, color, on_area, on_row) in texts {
                let behind =
                    areas.map(|area| (area, on_area)).into_iter().chain(rows.map(|row| (row, on_row)));
                for (behind, least) in behind {
                    let contrast = contrast(color, behind);
                    assert!(contrast >= least, "{name} of {set} has only {contrast:.2}");
                }
            }
            let on_card = contrast(theme.error, theme.background.blend(theme.error.opacity(0.08)));
            assert!(on_card >= 4.5, "An error of {set} has only {on_card:.2}");
            // Where an agent asks for something, or a message wasn't sent.
            let card = theme.background.blend(theme.highlight.opacity(0.08));
            for (name, color, least) in [
                ("text", theme.text, 8.),
                ("muted", theme.muted, 4.5),
                ("error", theme.error, 4.5),
                // The line about the computer, while the message box takes an answer.
                ("warning", theme.warning, 4.5),
            ] {
                let contrast = contrast(color, card);
                assert!(contrast >= least, "{name} on a card of {set} has only {contrast:.2}");
            }
            assert!(contrast(theme.on_highlight(), theme.highlight) >= 4.5, "{set}");
            for hue in 0..360 {
                let color = theme.tag(hue as f32 / 360.);
                // The letters of an agent are drawn like a tag, also in the chat and on a card.
                for behind in [theme.panel, rows[0], rows[1], theme.background, card] {
                    let contrast = contrast(color, behind.blend(color.opacity(0.15)));
                    assert!(contrast >= 4.5, "A tag of hue {hue} of {set} has only {contrast:.2}");
                }
                // Its name above what it says, and its handle in a message of the user.
                for behind in [theme.background, theme.raised] {
                    let contrast = contrast(color, behind);
                    assert!(
                        contrast >= 4.5,
                        "The name of an agent with hue {hue} of {set} has only {contrast:.2}"
                    );
                }
            }
        }
    }

    #[test]
    fn hits_can_be_read() {
        for (set, theme) in themes() {
            let areas = [theme.background, theme.panel, theme.raised];
            for behind in areas.into_iter().chain(rows(theme)) {
                let contrast = contrast(theme.text, behind.blend(theme.hit()));
                assert!(contrast >= 4.5, "A hit of {set} has only {contrast:.2}");
            }
        }
    }

    #[test]
    fn filled_buttons_can_be_read() {
        for (set, theme) in themes() {
            for (name, color) in [("primary", theme.accent), ("danger", theme.error)] {
                for (state, part) in [("usual", 1.), ("hovered", HOVERED), ("pressed", PRESSED)] {
                    for behind in [theme.background, theme.panel, theme.raised] {
                        let contrast = contrast(theme.background, behind.blend(color.opacity(part)));
                        assert!(contrast >= 4.5, "A {state} {name} button of {set} has only {contrast:.2}");
                    }
                }
            }
        }
    }

    #[test]
    fn code_can_be_read() {
        for (set, theme) in themes() {
            let mut code = SyntaxColors::default();
            theme.color_code(&mut code);
            assert!(contrast(theme.text, theme.raised) >= 9., "{set}");
            // The lines of a change that Hermes asks about.
            for (name, color) in [("success", theme.success), ("error", theme.error), ("muted", theme.muted)]
            {
                let contrast = contrast(color, theme.raised);
                assert!(contrast >= 4.5, "{name} on code of {set} has only {contrast:.2}");
            }
            for name in ["comment", "keyword", "type", "function", "string", "number", "constant", "variable"]
            {
                let color = code.style(name).and_then(|style| style.color).expect(name);
                let contrast = contrast(color, theme.raised);
                assert!(contrast >= 4.5, "{name} of {set} has only {contrast:.2}");
            }
        }
    }

    #[test]
    fn areas_can_be_told_apart() {
        for (set, theme) in themes() {
            let pairs = [
                ("panel", theme.background, theme.panel, 1.06),
                ("raised", theme.background, theme.raised, 1.2),
                ("hover", theme.panel, theme.hover, 1.2),
                ("border", theme.background, theme.border, 1.4),
            ];
            for (name, one, other, least) in pairs {
                let contrast = contrast(one, other);
                assert!(contrast >= least, "{name} of {set} has only {contrast:.2}");
            }
        }
    }

    #[test]
    fn a_sign_is_as_high_as_the_letters() {
        let middle = |ascent, descent, capital, small| {
            f32::from(letters_below_middle(px(ascent), px(descent), px(capital), px(small)))
        };
        // Capitals from 3 to 13 and small letters from 6 to 13 in a line of 16, whose middle is 8.
        assert_eq!(middle(13., 3., 10., 7.), 0.75);
        // Some systems count what is below the letters as negative.
        assert_eq!(middle(13., -3., 10., 7.), 0.75);
        // The capitals alone.
        assert_eq!(middle(13., 3., 10., 10.), 0.);
        assert_eq!(middle(14., 2., 10., 10.), 1.);
        // Nothing moves if the font doesn't say how high its letters are.
        assert_eq!(middle(13., 3., 0., 7.), 0.);
        assert_eq!(middle(13., 3., 10., 0.), 0.);
    }
}
