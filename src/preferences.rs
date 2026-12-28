//! What the user chose on the settings page for the whole app.

use crate::{
    store,
    theme::{self, Mode, Palette, TEXT_SIZE},
};
use gpui::{App, Global, SharedString};
use serde::{Deserialize, Deserializer, Serialize, de::DeserializeOwned};
use serde_json::Value;

/// How long something is kept. Other times aren't possible, since a wrong one in the file would delete too much.
#[derive(Clone, Copy, Debug, Default, Deserialize, PartialEq, Serialize)]
pub enum Keep {
    #[serde(rename = "7 days")]
    Week,
    #[default]
    #[serde(rename = "30 days")]
    Month,
    #[serde(rename = "90 days")]
    Quarter,
}

impl Keep {
    pub const ALL: [Self; 3] = [Self::Week, Self::Month, Self::Quarter];

    pub fn days(self) -> u64 {
        match self {
            Self::Week => 7,
            Self::Month => 30,
            Self::Quarter => 90,
        }
    }
}

#[derive(Clone, Debug, Deserialize, PartialEq, Serialize)]
#[serde(default)]
pub struct Preferences {
    /// Chats show what Hermes thinks and which tools it uses.
    pub shows_steps: bool,
    /// Answers have a button below them that reads them aloud.
    pub offers_reading_aloud: bool,
    /// Hermes gets to know this computer, so that chats can ask to use it.
    pub offers_computer: bool,
    /// The desktop is told about new results of routines.
    pub notifies: bool,
    /// Such a notification has the start of the result.
    pub notifies_text: bool,
    /// How long the copies of files stay that the user opened.
    #[serde(deserialize_with = "known")]
    pub keeps_opened: Keep,
    #[serde(deserialize_with = "known")]
    pub palette: Palette,
    #[serde(deserialize_with = "known")]
    pub mode: Mode,
    /// Without one, it is that of the system.
    pub main_font: Option<SharedString>,
    pub code_font: Option<SharedString>,
    /// Without one, a terminal has the font for code.
    pub terminal_font: Option<SharedString>,
    /// The size of most text, in pixels. Everything else grows with it.
    pub font_size: u8,
}

impl Default for Preferences {
    fn default() -> Self {
        Self {
            shows_steps: true,
            offers_reading_aloud: false,
            offers_computer: true,
            notifies: true,
            notifies_text: true,
            keeps_opened: Keep::default(),
            palette: Palette::default(),
            mode: Mode::default(),
            main_font: None,
            code_font: None,
            terminal_font: None,
            font_size: TEXT_SIZE,
        }
    }
}

/// The default instead of what this version doesn't know, or everything else in the file would be lost with it.
fn known<'de, D: Deserializer<'de>, T: DeserializeOwned + Default>(from: D) -> Result<T, D::Error> {
    Ok(serde_json::from_value(Value::deserialize(from)?).unwrap_or_default())
}

impl Global for Preferences {}

impl Preferences {
    /// Has to come before anything asks for them.
    pub fn init(cx: &mut App) {
        cx.set_global(store::preferences());
    }

    pub fn of(cx: &App) -> Self {
        cx.global::<Self>().clone()
    }

    /// The font of a terminal. The one that the user chose may have been removed since.
    pub fn terminal_font_or(
        &self,
        code: &SharedString,
        is_installed: impl Fn(&SharedString) -> bool,
    ) -> SharedString {
        self.terminal_font.as_ref().filter(|name| is_installed(name)).unwrap_or(code).clone()
    }

    /// Changes some of them everywhere, and keeps them for the next launch.
    pub fn change(cx: &mut App, change: impl FnOnce(&mut Self)) {
        let old = Self::of(cx);
        let mut new = old.clone();
        change(&mut new);
        let has_new_mode = new.mode != old.mode;
        cx.set_global(new.clone());
        store::save_preferences(new);
        theme::install_text(cx);
        theme::install_colors(cx);
        if has_new_mode {
            theme::install_mode(cx);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::{Keep, Mode, Palette, Preferences};
    use gpui::SharedString;

    #[test]
    fn missing_ones_have_their_defaults() {
        assert_eq!(serde_json::from_str::<Preferences>("{}").unwrap(), Preferences::default());
        let some: Preferences =
            serde_json::from_str(r#"{"shows_steps": false, "code_font": "Mono"}"#).unwrap();
        assert!(
            some.offers_computer && some.notifies && some.notifies_text,
            "files of earlier versions don't have them"
        );
        assert_eq!(some.keeps_opened, Keep::Month);
        assert!(!some.shows_steps && some.code_font.is_some() && some.main_font.is_none());
    }

    #[test]
    fn the_button_to_read_aloud_is_off_until_the_user_wants_it() {
        let read = |text: &str| serde_json::from_str::<Preferences>(text).unwrap();
        assert!(!Preferences::default().offers_reading_aloud);
        let old = read(r#"{"shows_steps": false, "font_size": 16}"#);
        assert!(!old.offers_reading_aloud, "files of earlier versions don't have it");
        assert_eq!((old.shows_steps, old.font_size), (false, 16));
        let on = Preferences { offers_reading_aloud: true, ..old };
        assert_eq!(read(&serde_json::to_string(&on).unwrap()), on);
        // An earlier version reads a file of this one, as it skips what it doesn't know.
        assert_eq!(read(r#"{"of_a_later_version": true}"#), Preferences::default());
    }

    #[test]
    fn a_terminal_has_its_own_font_or_that_for_code() {
        let read = |text: &str| serde_json::from_str::<Preferences>(text).unwrap();
        let is_installed = |name: &SharedString| name != "Removed";
        let used = |preferences: &Preferences, code: &'static str| {
            preferences.terminal_font_or(&code.into(), is_installed)
        };
        let missing = read(r#"{"code_font": "Code"}"#);
        assert_eq!(missing.terminal_font, None, "files of earlier versions don't have it");
        assert_eq!(used(&missing, "Code"), "Code");
        let chosen = read(r#"{"terminal_font": "Terminal"}"#);
        assert_eq!(used(&chosen, "Code"), "Terminal");
        assert_eq!(used(&chosen, "Another"), "Terminal");
        assert_eq!(read(&serde_json::to_string(&chosen).unwrap()), chosen);
        assert_eq!(used(&read(r#"{"terminal_font": "Removed"}"#), "Code"), "Code");
        // “Same as code” is kept as nothing, so it follows also a later change.
        let same = read(r#"{"terminal_font": null}"#);
        assert_eq!((used(&same, "Code"), used(&same, "Another")), ("Code".into(), "Another".into()));
    }

    #[test]
    fn unknown_colors_lose_nothing_else() {
        let read = |text: &str| serde_json::from_str::<Preferences>(text).unwrap();
        let some = read(r#"{"palette": "paper", "mode": "dark", "font_size": 16}"#);
        assert_eq!((some.palette, some.mode, some.font_size), (Palette::Paper, Mode::Dark, 16));
        assert_eq!(read(&serde_json::to_string(&some).unwrap()), some);
        for unknown in [r#""neon""#, "null", "7", "{}"] {
            let text = format!(
                r#"{{"palette": {unknown}, "mode": {unknown}, "main_font": "Sans", "font_size": 16}}"#
            );
            let some = read(&text);
            assert_eq!((some.palette, some.mode), (Palette::Ink, Mode::Auto), "{unknown}");
            assert_eq!((some.main_font.as_deref(), some.font_size), (Some("Sans"), 16), "{unknown}");
        }
        assert_eq!(read(r#"{"keeps_opened": "7 days"}"#).keeps_opened.days(), 7);
        for unknown in ["0", r#""0 days""#, "null"] {
            assert_eq!(read(&format!(r#"{{"keeps_opened": {unknown}}}"#)).keeps_opened.days(), 30);
        }
    }
}
