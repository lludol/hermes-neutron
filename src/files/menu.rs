//! What a right click on a picture or on the box of a file offers. Chats and groups have the same menu, from here.

use super::clip::Takes;
use gpui::{App, Window};
use gpui_kit::component::menu::{PopupMenu, PopupMenuItem};

/// The entries of the menu, in their order.
#[derive(Clone, Copy, Debug, PartialEq)]
pub enum Action {
    Open,
    Copy,
    Save,
    /// Shows it in its folder, and saves it first if it isn't.
    Show,
}

impl Action {
    fn label(self) -> &'static str {
        match self {
            Self::Open => "Open",
            Self::Copy => "Copy",
            Self::Save => "Save",
            Self::Show => "Show in folder",
        }
    }
}

/// Whose file it is, and where.
#[derive(Clone, Copy, Debug, PartialEq)]
pub enum Place {
    /// It comes from Hermes, or from the web if the user has loaded it.
    Theirs { is_here: bool, is_saved: bool },
    /// The user attached it. A picture that he pasted has no folder, and that of the cache is never shown.
    Own { has_folder: bool },
    /// An image on the web that wasn't loaded.
    Web,
}

/// What decides about the menu when it opens.
#[derive(Clone, Copy, Debug)]
pub struct Facts {
    pub place: Place,
    /// See `refs::can_open`. What is in no file can't be opened.
    pub can_open: bool,
    pub is_picture: bool,
    /// It is being fetched, so nothing else is done with it.
    pub is_busy: bool,
    /// A file that isn't on this computer can be fetched.
    pub can_fetch: bool,
    /// What the clipboard of this computer takes.
    pub takes: Takes,
}

/// What the menu has, and whether it can be chosen now. What can never work isn't there.
pub fn entries(facts: Facts) -> Vec<(Action, bool)> {
    let Facts { place, can_open, is_picture, is_busy, can_fetch, takes } = facts;
    let is_ready = !is_busy
        && match place {
            Place::Theirs { is_here, .. } => is_here || can_fetch,
            Place::Own { .. } | Place::Web => true,
        };
    let can_copy = match takes {
        Takes::Files => true,
        Takes::Pictures => is_picture,
        Takes::Nothing => false,
    };
    let is_offered = |action: &Action| match (action, place) {
        (Action::Open, _) => can_open,
        (_, Place::Web) => false,
        (Action::Copy, _) => can_copy,
        (Action::Save, Place::Theirs { is_saved, .. }) => !is_saved,
        (Action::Save, Place::Own { .. }) => false,
        (Action::Show, Place::Theirs { .. }) => true,
        (Action::Show, Place::Own { has_folder }) => has_folder,
    };
    let all = [Action::Open, Action::Copy, Action::Save, Action::Show].into_iter();
    all.filter(is_offered).map(|action| (action, is_ready)).collect()
}

/// Fills the menu of a file. `act` does what the user chooses, and looks again whether it can be done.
pub fn fill(
    menu: PopupMenu,
    facts: Facts,
    act: impl Fn(Action, &mut Window, &mut App) + Clone + 'static,
) -> PopupMenu {
    entries(facts).into_iter().fold(menu, |menu, (action, is_ready)| {
        let act = act.clone();
        let item = PopupMenuItem::new(action.label()).disabled(!is_ready);
        menu.item(item.on_click(move |_, window, cx| act(action, window, cx)))
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    const NEW: Place = Place::Theirs { is_here: false, is_saved: false };
    const OPENED: Place = Place::Theirs { is_here: true, is_saved: false };
    const SAVED: Place = Place::Theirs { is_here: true, is_saved: true };

    fn facts(place: Place) -> Facts {
        Facts {
            place,
            can_open: true,
            is_picture: true,
            is_busy: false,
            can_fetch: true,
            takes: Takes::Files,
        }
    }

    /// The labels, with a sign before those that can't be chosen.
    fn shown(facts: Facts) -> String {
        let label = |(action, is_ready): (Action, bool)| {
            format!("{}{}", if is_ready { "" } else { "-" }, action.label())
        };
        entries(facts).into_iter().map(label).collect::<Vec<_>>().join(", ")
    }

    #[test]
    fn a_file_of_hermes_is_saved_only_once() {
        for place in [NEW, OPENED] {
            assert_eq!(shown(facts(place)), "Open, Copy, Save, Show in folder");
        }
        assert_eq!(shown(facts(SAVED)), "Open, Copy, Show in folder");
        // What might run isn't opened.
        assert_eq!(shown(Facts { can_open: false, ..facts(SAVED) }), "Copy, Show in folder");
    }

    #[test]
    fn nothing_is_fetched_twice() {
        let busy = |place| shown(Facts { is_busy: true, ..facts(place) });
        assert_eq!(busy(NEW), "-Open, -Copy, -Save, -Show in folder");
        assert_eq!(busy(Place::Own { has_folder: true }), "-Open, -Copy, -Show in folder");
    }

    #[test]
    fn without_a_connection_only_what_is_here_works() {
        let alone = |place| shown(Facts { can_fetch: false, ..facts(place) });
        assert_eq!(alone(NEW), "-Open, -Copy, -Save, -Show in folder");
        assert_eq!(alone(OPENED), "Open, Copy, Save, Show in folder");
        assert_eq!(alone(SAVED), "Open, Copy, Show in folder");
        assert_eq!(alone(Place::Own { has_folder: true }), "Open, Copy, Show in folder");
    }

    #[test]
    fn a_file_of_the_user_is_never_saved() {
        assert_eq!(shown(facts(Place::Own { has_folder: true })), "Open, Copy, Show in folder");
        let without_folder = facts(Place::Own { has_folder: false });
        assert_eq!(shown(without_folder), "Open, Copy");
        assert_eq!(shown(Facts { can_open: false, ..without_folder }), "Copy");
    }

    #[test]
    fn an_image_that_was_not_loaded_is_only_opened() {
        assert_eq!(shown(facts(Place::Web)), "Open");
    }

    #[test]
    fn copy_is_only_there_where_it_works() {
        let copies = |takes, is_picture| {
            let facts = Facts { takes, is_picture, ..facts(SAVED) };
            entries(facts).iter().any(|(action, _)| *action == Action::Copy)
        };
        let all = [Takes::Files, Takes::Pictures, Takes::Nothing];
        assert_eq!(all.map(|takes| copies(takes, true)), [true, true, false]);
        assert_eq!(all.map(|takes| copies(takes, false)), [true, false, false]);
        // Then a picture that was pasted has no menu at all.
        let pasted =
            Facts { can_open: false, takes: Takes::Nothing, ..facts(Place::Own { has_folder: false }) };
        assert!(entries(pasted).is_empty());
    }
}
