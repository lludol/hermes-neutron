//! What the user chose on the settings page for the whole app.

use crate::{
    store,
    theme::{self, TEXT_SIZE},
};
use gpui::{App, Global, SharedString};
use serde::{Deserialize, Serialize};

#[derive(Clone, Debug, Deserialize, PartialEq, Serialize)]
#[serde(default)]
pub struct Preferences {
    /// Chats show what Hermes thinks and which tools it uses.
    pub shows_steps: bool,
    /// Hermes gets to know this computer, so that chats can ask to use it.
    pub offers_computer: bool,
    /// Without one, it is that of the system.
    pub main_font: Option<SharedString>,
    pub code_font: Option<SharedString>,
    /// The size of most text, in pixels. Everything else grows with it.
    pub font_size: u8,
}

impl Default for Preferences {
    fn default() -> Self {
        Self {
            shows_steps: true,
            offers_computer: true,
            main_font: None,
            code_font: None,
            font_size: TEXT_SIZE,
        }
    }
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

    /// Changes some of them everywhere, and keeps them for the next launch.
    pub fn change(cx: &mut App, change: impl FnOnce(&mut Self)) {
        let mut new = Self::of(cx);
        change(&mut new);
        cx.set_global(new.clone());
        store::save_preferences(new);
        theme::install_text(cx);
    }
}

#[cfg(test)]
mod tests {
    use super::Preferences;

    #[test]
    fn missing_ones_have_their_defaults() {
        assert_eq!(serde_json::from_str::<Preferences>("{}").unwrap(), Preferences::default());
        let some: Preferences =
            serde_json::from_str(r#"{"shows_steps": false, "code_font": "Mono"}"#).unwrap();
        assert!(some.offers_computer, "files of earlier versions don't have it");
        assert!(!some.shows_steps && some.code_font.is_some() && some.main_font.is_none());
    }
}
