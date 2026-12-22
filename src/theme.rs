//! Colors for the light and dark modes, from Catppuccin's Latte and Mocha.

use gpui::{
    AnyView, App, Hsla, SharedString, Svg, TimedTransformation, Transformation, Window, WindowAppearance,
    div, hsla, prelude::*, px, rgb, svg,
};
use gpui_kit::component::{self as kit, Icon, tooltip::Tooltip};
use std::time::Duration;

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

/// Shows a chat's whole title, for where there isn't enough room for it.
pub fn title_tooltip(title: SharedString) -> impl Fn(&mut Window, &mut App) -> AnyView {
    move |window, cx| {
        let title = title.clone();
        Tooltip::element(move |_, _| div().max_w(px(420.)).child(title.clone())).build(window, cx)
    }
}

/// A turning circle that shows that something is going on.
///
/// GPUI turns it in the picture that it already has. The spinner of GPUI Kit draws its whole view again for
/// every frame of the screen, which costs a lot while Hermes works.
pub fn loader(size: f32, color: Hsla) -> Svg {
    let turning = TimedTransformation::rotation(LOADER_TURN, Transformation::default());
    svg()
        .data(include_bytes!("../assets/loader-circle.svg"))
        .flex_none()
        .size(px(size))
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
    pub error: Hsla,
    pub warning: Hsla,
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
                accent: color(0x1e66f5),
                text: color(0x4c4f69),
                muted: color(0x6c6f85),
                error: color(0xd20f39),
                warning: color(0xdf8e1d),
                success: color(0x40a02b),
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
                muted: color(0x7f849c),
                error: color(0xf38ba8),
                warning: color(0xf9e2af),
                success: color(0xa6e3a1),
                raised: color(0x1e1e2e),
                code: color(0xcba6f7),
                is_dark: true,
            },
        }
    }

    /// The text color of a profile's tag.
    pub fn tag(&self, hue: f32) -> Hsla {
        if self.is_dark { hsla(hue, 0.7, 0.75, 1.) } else { hsla(hue, 0.75, 0.33, 1.) }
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
            colors.button_danger = self.error;
            colors.button_danger_hover = self.error.opacity(0.9);
            colors.button_danger_active = self.error.opacity(0.8);
            colors.button_danger_foreground = self.background;
            colors.button_foreground = self.text;
            colors.selection = self.accent.opacity(0.3);
        });
    }
}

/// The same hue for a profile each time, from an FNV-1a hash of its name.
pub fn profile_hue(name: &str) -> f32 {
    let hash =
        name.bytes().fold(0x811c9dc5_u32, |hash, byte| (hash ^ u32::from(byte)).wrapping_mul(0x0100_0193));
    (hash % 360) as f32 / 360.
}
