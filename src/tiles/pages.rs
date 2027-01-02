//! The kanban board and the usage as tabs: where they open, and how one covers all else for a while. There is one of each
//! at most. Today opens by the same rules, and there is one for each chat at most.

use super::{Menu, Tab, Tiles, TilesEvent};
use crate::{
    layout::{Layout, Place, Side, TileId},
    page, store,
    today::chat::OfChat,
};
use gpui::{Context, Window};
use gpui_kit::component::menu::PopupMenuItem;
use serde::{Deserialize, Serialize};
use std::collections::BTreeMap;

/// The least width that a new tile has, and that it leaves to the one beside it, in rems.
const LEAST: f32 = 40.;

#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum PageKind {
    Kanban,
    Usage,
    /// It is never saved as one of them: `TodayTab`.
    #[serde(skip)]
    Today,
}

impl PageKind {
    pub fn title(self) -> &'static str {
        match self {
            Self::Kanban => "Kanban",
            Self::Usage => "Usage",
            Self::Today => "Today",
        }
    }
}

/// One of them in the saved arrangement.
#[derive(Clone, Copy, Debug, PartialEq, Serialize, Deserialize)]
pub struct PageTab {
    pub page: PageKind,
}

/// A tab Today in the saved arrangement.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct TodayTab {
    pub today: OfChat,
}

/// How wide each was when it was closed, in rems.
pub type PageWidths = BTreeMap<PageKind, f32>;

/// What a click on the icon of one of them does.
#[derive(Clone, Copy, Debug, PartialEq)]
pub enum Click {
    Open,
    /// It is open, but not in view.
    Show,
    Close,
}

/// A tab that can be one of them.
pub(super) trait MayBePage: Clone + PartialEq {
    fn page(&self) -> Option<PageKind>;
}

/// Where one opens if the other one isn't open.
#[derive(Clone, Copy, Debug, PartialEq)]
enum Opening {
    /// In a tab of the active tile.
    Tab,
    /// In a new tile with half of the active one.
    Half,
    /// In a new tile with this share of the row.
    Share(f32),
}

/// Goes by the widths of the active tile and of its row, and by the one that was there `before`.
fn opening(active: f32, row: f32, before: Option<f32>) -> Opening {
    let Some(before) = before.filter(|it| it.is_finite() && *it > 0.) else {
        return if active / 2. >= LEAST { Opening::Half } else { Opening::Tab };
    };
    // The others make space, but the active one keeps enough. The user may have made this one smaller than `LEAST`.
    let width = before.min(row * (1. - LEAST / active));
    if width >= before.min(LEAST) { Opening::Share(width / row) } else { Opening::Tab }
}

/// What is known of them besides their places. It knows nothing of the UI. All widths are in rems, and `whole` is the one
/// of all tiles together.
pub(super) struct Pages {
    /// The tile that covers the list and all others, as long as it is active and shows one of them.
    full: Option<TileId>,
    /// The tile used last that showed something else.
    beside: TileId,
    pub widths: PageWidths,
}

impl Pages {
    pub fn new<T: MayBePage>(layout: &Layout<T>, widths: PageWidths) -> Self {
        let mut this = Self { full: None, beside: layout.active(), widths };
        this.arranged(layout);
        this
    }

    /// Takes over what a change of the arrangement means for them.
    pub fn arranged<T: MayBePage>(&mut self, layout: &Layout<T>) {
        if !self.is_full(layout) {
            self.full = None;
        }
        if !is_page_active(layout) {
            self.beside = layout.active();
        } else if self.beside(layout).is_none() {
            let others = layout.tiles().into_iter().rev();
            let mut others = others.filter(|tile| tile.shown().is_some_and(|tab| tab.page().is_none()));
            self.beside = others.next().map_or(layout.active(), |tile| tile.id);
        }
    }

    pub fn is_full<T: MayBePage>(&self, layout: &Layout<T>) -> bool {
        self.full == Some(layout.active()) && is_page_active(layout)
    }

    /// What the user has beside one of them: the tab that is shown in the tile used last that shows something else.
    pub fn beside<'a, T: MayBePage>(&self, layout: &'a Layout<T>) -> Option<&'a T> {
        layout.tile(self.beside)?.shown().filter(|tab| tab.page().is_none())
    }

    /// What is in view, one for each tile.
    pub fn in_view<T: MayBePage>(&self, layout: &Layout<T>) -> Vec<T> {
        let is_full = self.is_full(layout);
        let tiles = layout.tiles().into_iter().filter(|tile| !is_full || tile.id == layout.active());
        tiles.filter_map(|tile| tile.shown().cloned()).collect()
    }

    /// What a click on the icon of `tab` does. The settings can cover all tiles.
    pub fn click<T: MayBePage>(&self, layout: &Layout<T>, tab: &T, is_covered: bool) -> Click {
        match layout.tile_of(tab) {
            None => Click::Open,
            Some(_) if !is_covered && self.in_view(layout).contains(tab) => Click::Close,
            Some(_) => Click::Show,
        }
    }

    /// Opens one of them, or shows it where it is.
    pub fn open<T: MayBePage>(&self, layout: &mut Layout<T>, tab: T, whole: f32) {
        if layout.tile_of(&tab).is_some() {
            return layout.show(&tab);
        }
        let other = layout
            .tiles()
            .into_iter()
            .find_map(|tile| Some((tile.id, tile.tabs.iter().position(|it| it.page().is_some())?)));
        if let Some((tile, index)) = other {
            return layout.place(tab, tile, Place::Tab(index + 1));
        }
        let (active, before) = (layout.active(), tab.page().and_then(|page| self.widths.get(&page)).copied());
        let (tile, row) = layout.widths(active);
        match opening(whole * tile, whole * row, before) {
            // Nothing is open, so it gets all of the space.
            _ if layout.shown().is_none() => layout.add(tab),
            Opening::Tab => layout.add(tab),
            Opening::Half => layout.place(tab, active, Place::Side(Side::Right)),
            Opening::Share(share) => layout.add_beside(tab, share),
        }
    }

    /// If one of them would be behind `tab`, goes on in another tile. Without one, `tab` gets a new one if there is space,
    /// and then this returns true. An open tab moves there.
    pub fn keep_in_view<T: MayBePage>(&self, layout: &mut Layout<T>, tab: &T, whole: f32) -> bool {
        if !is_page_active(layout) {
            return false;
        }
        if self.beside(layout).is_some() {
            layout.activate(self.beside);
            return false;
        }
        let active = layout.active();
        let has_space = whole * layout.widths(active).0 / 2. >= LEAST;
        if has_space {
            layout.place(tab.clone(), active, Place::Side(Side::Left));
        }
        has_space
    }

    /// Brings an open tab to another tile if it is behind the one of them that is shown in the active tile.
    pub fn take_from_behind<T: MayBePage>(&self, layout: &mut Layout<T>, tab: &T, whole: f32) {
        let old = layout.active();
        if layout.tile_of(tab) != Some(old) || self.keep_in_view(layout, tab, whole) {
            return;
        }
        let active = layout.active();
        if active != old {
            layout.place(tab.clone(), active, Place::Tab(usize::MAX));
        }
    }

    /// Closes one of them. If nothing else is shown in its tile, the user goes on in the tile from before.
    pub fn close<T: MayBePage>(&mut self, layout: &mut Layout<T>, tab: &T, page: PageKind, whole: f32) {
        let Some(id) = layout.tile_of(tab) else { return };
        let was_active = layout.active() == id;
        let is_its_own = layout.tile(id).is_some_and(|tile| tile.tabs.iter().all(|it| it.page().is_some()));
        let (tile, row) = layout.widths(id);
        // Alone in its row, it has the width of the others, which says nothing.
        if is_its_own && tile < row {
            self.widths.insert(page, whole * tile);
        }
        layout.close(tab);
        if was_active && (layout.tile(id).is_none() || is_page_active(layout)) {
            layout.activate(self.beside);
        }
    }

    /// Puts one of them over the list and the other tiles, or back beside them.
    pub fn toggle_full<T: MayBePage>(&mut self, layout: &mut Layout<T>, tab: &T) {
        let was_full = self.is_full(layout);
        layout.show(tab);
        self.full = (!was_full).then_some(layout.active());
    }

    /// Returns whether one covered the others.
    pub fn leave_full(&mut self) -> bool {
        self.full.take().is_some()
    }
}

fn is_page_active<T: MayBePage>(layout: &Layout<T>) -> bool {
    layout.shown().is_some_and(|tab| tab.page().is_some())
}

impl Tiles {
    /// Whether the active tile covers the list and all others.
    pub fn is_full(&self) -> bool {
        self.pages.is_full(&self.layout)
    }

    /// What the user has beside the kanban board or the usage.
    pub fn beside_page(&self) -> Option<&Tab> {
        self.pages.beside(&self.layout)
    }

    pub fn click_on_page(&self, tab: &Tab, is_covered: bool) -> Click {
        self.pages.click(&self.layout, tab, is_covered)
    }

    /// How wide all tiles are together if none covers the list.
    pub(super) fn whole(&self, window: &Window, cx: &Context<Self>) -> f32 {
        let list = self.sidebar.read_with(cx, |sidebar, _| sidebar.width(window)).unwrap_or_default();
        page::beside_rail(window) - list / window.rem_size()
    }

    /// Opens one of them, or shows it where it is.
    pub fn open_page(&mut self, tab: Tab, window: &mut Window, cx: &mut Context<Self>) {
        let whole = self.whole(window, cx);
        self.pages.open(&mut self.layout, tab, whole);
        self.changed(window, cx);
    }

    /// Brings an open tab to another tile if it is behind the kanban board or the usage.
    pub fn take_from_behind(&mut self, tab: &Tab, window: &Window, cx: &Context<Self>) {
        let whole = self.whole(window, cx);
        self.pages.take_from_behind(&mut self.layout, tab, whole);
    }

    pub(super) fn close_page(&mut self, tab: &Tab, page: PageKind, window: &Window, cx: &Context<Self>) {
        let whole = self.whole(window, cx);
        self.pages.close(&mut self.layout, tab, page, whole);
        store::save_page_widths(self.pages.widths.clone());
    }

    pub fn toggle_full(&mut self, tab: &Tab, window: &mut Window, cx: &mut Context<Self>) {
        self.pages.toggle_full(&mut self.layout, tab);
        self.changed(window, cx);
    }

    /// The list and the other tiles are there again.
    pub fn leave_full(&mut self, cx: &mut Context<Self>) {
        if self.pages.leave_full() {
            cx.emit(TilesEvent::Changed);
            cx.notify();
        }
    }

    /// What can be done with their tabs.
    pub(super) fn page_menu(&self, tab: &Tab, cx: &Context<Self>) -> Menu {
        let (this, tab) = (cx.weak_entity(), tab.clone());
        let label = if self.is_full() { page::BACK } else { page::FULL };
        // In one column, more width wouldn't help.
        let has_full = tab.page() != Some(PageKind::Today);
        Box::new(move |menu, _, _| {
            let item = |label, act: fn(&mut Self, &Tab, &mut Window, &mut Context<Self>)| {
                let (this, tab) = (this.clone(), tab.clone());
                PopupMenuItem::new(label).on_click(move |_, window, cx| {
                    _ = this.update(cx, |this, cx| act(this, &tab, window, cx))
                })
            };
            let menu = if has_full { menu.item(item(label, Self::toggle_full)) } else { menu };
            menu.item(item("Close", Self::close))
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// `K` and `U` are the kanban board and the usage, `1` and `2` are Today of two chats, `t` is a terminal, and all others
    /// are chats.
    impl MayBePage for char {
        fn page(&self) -> Option<PageKind> {
            match self {
                'K' => Some(PageKind::Kanban),
                'U' => Some(PageKind::Usage),
                '1' | '2' => Some(PageKind::Today),
                _ => None,
            }
        }
    }

    /// A window for the tests, which does what `Tiles` does.
    struct Desk {
        layout: Layout<char>,
        pages: Pages,
        whole: f32,
    }

    impl Desk {
        /// Tiles beside each other, with their tabs. The last one is active.
        fn new(whole: f32, tiles: &[&str]) -> Self {
            let mut layout = Layout::default();
            for tabs in tiles {
                let mut tabs = tabs.chars();
                let (first, active) = (tabs.next().unwrap(), layout.active());
                layout.place(first, active, Place::Side(Side::Right));
                tabs.for_each(|tab| layout.add(tab));
            }
            let pages = Pages::new(&layout, PageWidths::new());
            Self { layout, pages, whole }
        }

        fn page(&mut self, tab: char) {
            self.pages.open(&mut self.layout, tab, self.whole);
            self.pages.arranged(&self.layout);
        }

        /// As a chat from a list, a notification or “Open chat”.
        fn chat(&mut self, tab: char) {
            if self.layout.tile_of(&tab).is_some() {
                self.layout.show(&tab);
            } else if !self.pages.keep_in_view(&mut self.layout, &tab, self.whole) {
                self.layout.add(tab);
            }
            self.pages.arranged(&self.layout);
        }

        fn close(&mut self, tab: char) {
            match tab.page() {
                Some(page) => self.pages.close(&mut self.layout, &tab, page, self.whole),
                None => self.layout.close(&tab),
            }
            self.pages.arranged(&self.layout);
        }

        fn full(&mut self, tab: char) {
            self.pages.toggle_full(&mut self.layout, &tab);
            self.pages.arranged(&self.layout);
        }

        fn click(&self, tab: char, is_covered: bool) -> Click {
            self.pages.click(&self.layout, &tab, is_covered)
        }

        fn in_view(&self) -> String {
            self.pages.in_view(&self.layout).iter().collect()
        }

        /// The tabs of each tile, and its width.
        fn tiles(&self) -> Vec<(String, f32)> {
            let width = |id| (self.whole * self.layout.widths(id).0).round();
            self.layout.tiles().iter().map(|it| (it.tabs.iter().collect(), width(it.id))).collect()
        }

        fn shown(&self) -> char {
            *self.layout.shown().unwrap()
        }
    }

    fn tiles<const N: usize>(tiles: [(&str, f32); N]) -> Vec<(String, f32)> {
        tiles.map(|(tabs, width)| (tabs.to_owned(), width)).to_vec()
    }

    #[test]
    fn opens_beside_the_chat_if_both_have_space() {
        // Nothing is open.
        let mut desk = Desk::new(100., &[]);
        desk.page('K');
        assert_eq!(desk.tiles(), tiles([("K", 100.)]));
        let mut desk = Desk::new(100., &["ab"]);
        desk.page('K');
        assert_eq!((desk.tiles(), desk.shown()), (tiles([("ab", 50.), ("K", 50.)]), 'K'));
        let mut desk = Desk::new(79., &["ab"]);
        desk.page('K');
        assert_eq!((desk.tiles(), desk.shown()), (tiles([("abK", 79.)]), 'K'));
        // What counts is the active tile, and not the window.
        let mut desk = Desk::new(150., &["a", "b"]);
        desk.page('K');
        assert_eq!(desk.tiles(), tiles([("a", 75.), ("bK", 75.)]));
    }

    #[test]
    fn the_second_one_is_a_tab_beside_the_first() {
        let mut desk = Desk::new(100., &["a"]);
        desk.page('K');
        desk.chat('a');
        desk.page('U');
        assert_eq!((desk.tiles(), desk.shown()), (tiles([("a", 50.), ("KU", 50.)]), 'U'));
        // Also if the first one is among chats.
        let mut desk = Desk::new(300., &["aKb", "c"]);
        desk.page('U');
        assert_eq!(desk.tiles(), tiles([("aKUb", 150.), ("c", 150.)]));
    }

    #[test]
    fn there_is_one_of_each() {
        let mut desk = Desk::new(300., &["a"]);
        for page in ['K', 'U', 'K', 'U', 'K'] {
            desk.page(page);
        }
        assert_eq!((desk.tiles(), desk.shown()), (tiles([("a", 150.), ("KU", 150.)]), 'K'));
    }

    #[test]
    fn today_opens_as_the_others_do_and_once_for_each_chat() {
        let mut desk = Desk::new(200., &["ab"]);
        desk.pages.widths.insert(PageKind::Today, 60.);
        desk.page('1');
        assert_eq!((desk.tiles(), desk.shown()), (tiles([("ab", 140.), ("1", 60.)]), '1'));
        desk.chat('b');
        desk.page('2');
        desk.page('1');
        assert_eq!((desk.tiles(), desk.shown()), (tiles([("ab", 140.), ("12", 60.)]), '1'));
        // A chat doesn't open in front of it.
        desk.chat('c');
        assert_eq!((desk.tiles(), desk.in_view()), (tiles([("abc", 140.), ("12", 60.)]), "c1".into()));
        desk.close('1');
        desk.close('2');
        assert_eq!(desk.tiles(), tiles([("abc", 200.)]));
        desk.page('2');
        assert_eq!(desk.tiles(), tiles([("abc", 140.), ("2", 60.)]));
    }

    #[test]
    fn has_the_width_from_before() {
        assert_eq!(opening(100., 100., Some(60.)), Opening::Share(0.6));
        // The chat keeps enough, and there must be enough for both.
        assert_eq!(opening(100., 100., Some(90.)), Opening::Share(0.6));
        assert_eq!(opening(79., 79., Some(60.)), Opening::Tab);
        assert_eq!(opening(30., 200., Some(60.)), Opening::Tab);
        // The user made it that small.
        assert_eq!(opening(75., 75., Some(25.)), Opening::Share(25. / 75.));
        // A file can have anything.
        for wrong in [f32::NAN, f32::INFINITY, 0., -3.] {
            assert_eq!(opening(100., 100., Some(wrong)), Opening::Half);
        }
        let mut desk = Desk::new(200., &["a", "b"]);
        desk.pages.widths.insert(PageKind::Kanban, 60.);
        desk.page('U');
        assert_eq!(desk.tiles(), tiles([("a", 100.), ("b", 50.), ("U", 50.)]), "that was the other one");
        desk.close('U');
        desk.page('K');
        assert_eq!(desk.tiles()[2], ("K".to_owned(), 60.));
        let before = desk.tiles();
        for _ in 0..3 {
            desk.close('K');
            desk.page('K');
        }
        assert_eq!(desk.tiles(), before, "nothing moves away with each click");
        // In a tile with chats, it had their width.
        let mut desk = Desk::new(200., &["a", "bK"]);
        desk.close('K');
        assert!(desk.pages.widths.is_empty());
    }

    #[test]
    fn the_icon_opens_shows_and_closes() {
        let mut desk = Desk::new(100., &["ab"]);
        assert_eq!(desk.click('K', false), Click::Open);
        desk.page('K');
        // A click into the chat beside it changes nothing.
        desk.chat('a');
        assert_eq!((desk.click('K', false), desk.click('U', false)), (Click::Close, Click::Open));
        // The settings are in front of it.
        assert_eq!(desk.click('K', true), Click::Show);
        desk.page('U');
        assert_eq!((desk.click('K', false), desk.click('U', false)), (Click::Show, Click::Close));
        desk.full('U');
        assert_eq!((desk.click('K', false), desk.click('U', false)), (Click::Show, Click::Close));
    }

    #[test]
    fn is_in_view_only_if_nothing_is_in_front_of_it() {
        let mut desk = Desk::new(100., &["a"]);
        desk.page('K');
        assert_eq!(desk.in_view(), "aK");
        desk.page('U');
        assert_eq!(desk.in_view(), "aU");
        desk.full('U');
        assert_eq!(desk.in_view(), "U");
        desk.full('U');
        assert_eq!(desk.in_view(), "aU");
    }

    #[test]
    fn full_width_loses_nothing_and_ends_with_a_chat() {
        let mut desk = Desk::new(200., &["ab", "t"]);
        desk.page('K');
        let before = desk.layout.clone();
        desk.full('K');
        assert!(desk.pages.is_full(&desk.layout) && desk.layout == before);
        // Draft and terminal stay in their tabs, which are only not drawn.
        desk.full('K');
        assert!(!desk.pages.is_full(&desk.layout) && desk.layout == before);
        // A chat that is open, a new one, and another tab.
        desk.full('K');
        desk.chat('a');
        assert_eq!((desk.in_view(), desk.shown()), ("atK".into(), 'a'));
        desk.full('K');
        desk.chat('c');
        assert_eq!((desk.in_view(), desk.shown()), ("ctK".into(), 'c'));
        desk.full('K');
        desk.close('K');
        assert_eq!((desk.in_view(), desk.shown()), ("ct".into(), 'c'));
        // It doesn't come back by itself.
        desk.page('K');
        assert_eq!(desk.in_view(), "cKt", "at the right of the active one");
        // The one behind it covers the same tile.
        desk.full('K');
        desk.page('U');
        assert!(desk.pages.is_full(&desk.layout));
        assert!(desk.pages.leave_full() && !desk.pages.leave_full());
    }

    #[test]
    fn a_chat_opens_beside_the_board_and_not_in_front_of_it() {
        // In the tile that was used last.
        let mut desk = Desk::new(400., &["a", "b", "c"]);
        desk.page('K');
        desk.chat('b');
        desk.page('K');
        desk.chat('d');
        assert_eq!(desk.in_view(), "adcK");
        // Only the board is there.
        let mut desk = Desk::new(100., &["K"]);
        desk.chat('a');
        assert_eq!((desk.tiles(), desk.shown()), (tiles([("a", 50.), ("K", 50.)]), 'a'));
        // That can't be avoided.
        let mut desk = Desk::new(70., &["K"]);
        desk.chat('a');
        assert_eq!((desk.tiles(), desk.shown()), (tiles([("Ka", 70.)]), 'a'));
    }

    #[test]
    fn open_chat_brings_a_chat_from_behind_the_board() {
        let take = |whole: f32, tiles: &[&str]| {
            let mut desk = Desk::new(whole, tiles);
            desk.pages.take_from_behind(&mut desk.layout, &'a', whole);
            desk.pages.arranged(&desk.layout);
            desk.chat('a');
            desk.in_view()
        };
        assert_eq!(take(200., &["b", "aK"]), "aK");
        assert_eq!(take(200., &["aK"]), "aK");
        // There is no space, or it is somewhere else.
        assert_eq!(take(70., &["aK"]), "a");
        assert_eq!(take(200., &["ab", "K"]), "aK");
    }

    #[test]
    fn the_user_goes_on_where_he_was() {
        let mut desk = Desk::new(300., &["a", "b", "U"]);
        desk.chat('a');
        desk.page('K');
        desk.close('K');
        assert_eq!(desk.shown(), 'a', "and not in the usage, which is beside it");
        // Closing one that isn't active changes nothing.
        desk.close('U');
        assert_eq!((desk.shown(), desk.tiles().len()), ('a', 2));
        // Between chats, the next tab is shown, as for each other tab.
        let mut desk = Desk::new(300., &["a", "bK"]);
        desk.close('K');
        assert_eq!(desk.shown(), 'b');
    }

    #[test]
    fn the_last_tab_leaves_an_empty_tile() {
        let mut desk = Desk::new(100., &["K"]);
        desk.full('K');
        desk.close('K');
        assert_eq!(
            (desk.in_view(), desk.layout.shown(), desk.layout.tiles().len()),
            (String::new(), None, 1)
        );
        desk.chat('a');
        assert_eq!(desk.tiles(), tiles([("a", 100.)]));
    }
}
