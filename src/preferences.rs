//! What the user chose on the settings page for the whole app.

use crate::store;
use gpui::{App, Global};
use serde::{Deserialize, Serialize};

#[derive(Clone, Copy, Debug, Deserialize, PartialEq, Serialize)]
#[serde(default)]
pub struct Preferences {
    /// Chats show what Hermes thinks and which tools it uses.
    pub shows_steps: bool,
}

impl Default for Preferences {
    fn default() -> Self {
        Self { shows_steps: true }
    }
}

impl Global for Preferences {}

impl Preferences {
    /// Has to come before anything asks for them.
    pub fn init(cx: &mut App) {
        cx.set_global(store::preferences());
    }

    pub fn of(cx: &App) -> Self {
        *cx.global()
    }

    /// Takes them over everywhere, and keeps them for the next launch.
    pub fn change(self, cx: &mut App) {
        cx.set_global(self);
        store::save_preferences(self);
    }
}

#[cfg(test)]
mod tests {
    use super::Preferences;

    #[test]
    fn missing_ones_have_their_defaults() {
        assert_eq!(serde_json::from_str::<Preferences>("{}").unwrap(), Preferences::default());
        assert!(!serde_json::from_str::<Preferences>(r#"{"shows_steps": false}"#).unwrap().shows_steps);
    }
}
