//! What the whole app looks like.
//!
//! Colors come from Catppuccin's Latte and Mocha. Latte's are darker here where they color text, which is too
//! pale to read otherwise.
//!
//! Corners: `rounded_sm` for what is inside of something else, such as badges, `rounded_md` for everything
//! else, and GPUI Kit's larger ones for what floats above the window. A round dot is a status, and a square
//! one is a profile.

use crate::preferences::Preferences;
use gpui::{
    AnyElement, AnyView, App, Div, FontWeight, Hsla, Pixels, Rems, SharedString, StyleRefinement, Svg,
    TextStyle, TimedTransformation, Transformation, Window, WindowAppearance, div, font, hsla, prelude::*,
    px, rems, rgb, svg,
};
use gpui_kit::{
    base::TextViewStyle,
    component::{self as kit, ActiveTheme, Icon, tooltip::Tooltip},
};
use std::{ops::RangeInclusive, time::Duration};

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

pub fn monitor_icon() -> Icon {
    Icon::default().data(include_bytes!("../assets/monitor.svg"))
}

pub fn pencil_icon() -> Icon {
    Icon::default().data(include_bytes!("../assets/pencil.svg"))
}

pub fn retry_icon() -> Icon {
    Icon::default().data(include_bytes!("../assets/rotate-ccw.svg"))
}

pub fn stop_icon() -> Icon {
    Icon::default().data(include_bytes!("../assets/stop.svg"))
}

/// For a command in the background. It stands still, since a server can run forever.
pub fn terminal_icon() -> Icon {
    Icon::default().data(include_bytes!("../assets/terminal.svg"))
}

pub fn subagent_icon() -> Icon {
    Icon::default().data(include_bytes!("../assets/bot.svg"))
}

/// How wide a text is in `text_xs`, and in a weight if it has its own.
pub fn small_text_width(text: SharedString, weight: Option<FontWeight>, window: &Window) -> Pixels {
    let size = rems(0.75).to_pixels(window.rem_size());
    let style = window.text_style();
    let run = TextStyle { font_weight: weight.unwrap_or(style.font_weight), ..style }.to_run(text.len());
    window.text_system().shape_line(text, size, &[run], None).width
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

/// Whether there is a font with this name. Others are drawn in the same font as a name that nothing has.
fn is_installed(name: &SharedString, cx: &App) -> bool {
    let text = cx.text_system();
    text.resolve_font(&font(name.clone())) != text.resolve_font(&font("No font has this name"))
}

/// Shows a chat's whole title, for where there isn't enough room for it.
pub fn title_tooltip(title: SharedString) -> impl Fn(&mut Window, &mut App) -> AnyView {
    move |window, cx| {
        let title = title.clone();
        Tooltip::element(move |_, _| div().max_w(rems(26.25)).child(title.clone())).build(window, cx)
    }
}

/// A round dot for a status.
pub fn status_dot(color: Hsla) -> Div {
    div().flex_none().size(rems(0.5)).rounded_full().bg(color)
}

/// A square dot for a profile.
pub fn profile_dot(color: Hsla) -> Div {
    div().flex_none().size(rems(0.5)).rounded(px(2.)).bg(color)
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
        let style = window.text_style();
        let size = style.font_size.to_pixels(window.rem_size());
        let text = window.text_system();
        let font = text.resolve_font(&style.font());
        let shift = letters_below_middle(
            text.ascent(font, size),
            text.descent(font, size),
            text.cap_height(font, size),
            text.x_height(font, size),
        );
        self.0.relative().top(shift)
    }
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

#[derive(Clone, Copy)]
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
    is_dark: bool,
}

impl Theme {
    /// The theme for the mode that the OS asks for.
    pub fn of(appearance: WindowAppearance) -> Self {
        let color = |hex| Hsla::from(rgb(hex));
        match appearance {
            WindowAppearance::Light | WindowAppearance::VibrantLight => Self {
                background: color(0xeff1f5),
                panel: color(0xe6e9ef),
                hover: color(0xccd0da),
                border: color(0xccd0da),
                accent: color(0x1a5ae0),
                text: color(0x4c4f69),
                muted: color(0x5c5f77),
                faint: color(0x686868),
                error: color(0xcb0e36),
                warning: color(0x8f5100),
                highlight: color(0xdf8e1d),
                success: color(0x2a751b),
                raised: color(0xdce0e8),
                code: color(0x8839ef),
                is_dark: false,
            },
            WindowAppearance::Dark | WindowAppearance::VibrantDark => Self {
                background: color(0x11111b),
                panel: color(0x181825),
                hover: color(0x313244),
                border: color(0x313244),
                accent: color(0x89b4fa),
                text: color(0xcdd6f4),
                muted: color(0x9399b2),
                faint: color(0x828282),
                error: color(0xf38ba8),
                warning: color(0xf9e2af),
                highlight: color(0xf9e2af),
                success: color(0xa6e3a1),
                raised: color(0x1e1e2e),
                code: color(0xcba6f7),
                is_dark: true,
            },
        }
    }

    /// The text color of a profile's tag.
    pub fn tag(&self, hue: f32) -> Hsla {
        match self.is_dark {
            true => hsla(hue, 0.7, 0.75, 1.),
            // Yellow, green, and cyan look brighter than other hues.
            false if (0.06..0.575).contains(&hue) => hsla(hue, 0.75, 0.21, 1.),
            false => hsla(hue, 0.75, 0.33, 1.),
        }
    }

    /// Text on `highlight`, which is a light color in both modes.
    pub fn on_highlight(self) -> Hsla {
        rgb(0x11111b).into()
    }

    /// The style of Markdown whose words have the color `text`.
    ///
    /// GPUI Kit's own style has one mistake: it reckons with cells whose padding is that of the usual text
    /// size, and so breaks their words at any other size. It is right if the style names the padding.
    pub fn markdown(self, text: Hsla) -> TextViewStyle {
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
            .with_table_cell(StyleRefinement::default().px_3())
            // GPUI Kit draws the background of code between words too low, so it has none.
            .with_inline_code_style(
                StyleRefinement::default().bg(gpui::transparent_black()).text_color(self.code),
            )
            .with_dark(self.is_dark)
    }

    /// Gives these colors to GPUI Kit's widgets.
    pub fn install(self, cx: &mut App) {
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
                *hover = self.accent.opacity(0.9);
            }
            for active in [&mut colors.primary_active, &mut colors.button_primary_active] {
                *active = self.accent.opacity(0.8);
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
            colors.button_danger_hover = self.error.opacity(0.9);
            colors.button_danger_active = self.error.opacity(0.8);
            colors.button_danger_foreground = self.background;
            colors.button_foreground = self.text;
            colors.selection = self.accent.opacity(0.3);
        });
        install_text(cx);
    }
}

/// The same hue for a profile each time, from an FNV-1a hash of its name.
pub fn profile_hue(name: &str) -> f32 {
    let hash =
        name.bytes().fold(0x811c9dc5_u32, |hash, byte| (hash ^ u32::from(byte)).wrapping_mul(0x0100_0193));
    (hash % 360) as f32 / 360.
}

#[cfg(test)]
mod tests {
    use super::*;
    use gpui::Rgba;

    /// How well one color can be read on another, from 1 to 21, as WCAG defines it.
    fn contrast(one: Hsla, other: Hsla) -> f32 {
        let light = |color: Hsla| {
            let Rgba { r, g, b, .. } = color.to_rgb();
            let linear = |part: f32| match part <= 0.03928 {
                true => part / 12.92,
                false => ((part + 0.055) / 1.055).powf(2.4),
            };
            0.2126 * linear(r) + 0.7152 * linear(g) + 0.0722 * linear(b)
        };
        let (one, other) = (light(one), light(other));
        (one.max(other) + 0.05) / (one.min(other) + 0.05)
    }

    #[test]
    fn text_can_be_read() {
        for (mode, appearance) in [("light", WindowAppearance::Light), ("dark", WindowAppearance::Dark)] {
            let theme = Theme::of(appearance);
            let texts = [
                ("text", theme.text),
                ("muted", theme.muted),
                ("faint", theme.faint),
                ("accent", theme.accent),
                ("error", theme.error),
                ("warning", theme.warning),
                ("success", theme.success),
            ];
            for (name, color) in texts {
                for behind in [theme.background, theme.panel] {
                    let contrast = contrast(color, behind);
                    assert!(contrast >= 4.5, "{name} in {mode} mode has only {contrast:.2}");
                }
            }
            assert!(contrast(theme.on_highlight(), theme.highlight) >= 4.5, "in {mode} mode");
            for hue in 0..360 {
                let color = theme.tag(hue as f32 / 360.);
                let contrast = contrast(color, theme.panel.blend(color.opacity(0.15)));
                assert!(contrast >= 4.5, "A tag of hue {hue} in {mode} mode has only {contrast:.2}");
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
        // Nothing moves if the font doesn't say how high its letters are.
        assert_eq!(middle(13., 3., 0., 7.), 0.);
        assert_eq!(middle(13., 3., 10., 0.), 0.);
    }
}
