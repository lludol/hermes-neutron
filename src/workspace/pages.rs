//! The kanban board and the usage among the tabs, and what their icons in the rail do.

use super::Workspace;
use crate::tiles::{Click, PageKind, Tab};
use gpui::{App, Context, Window};

impl Workspace {
    /// There is one of each, whether it is open or not.
    pub(super) fn page_tab(&self, page: PageKind) -> Tab {
        match page {
            PageKind::Kanban => self.kanban.clone().into(),
            PageKind::Usage => self.usage.clone().into(),
        }
    }

    pub(super) fn is_page_open(&self, page: PageKind, cx: &App) -> bool {
        self.tiles.read(cx).layout().tile_of(&self.page_tab(page)).is_some()
    }

    /// Whether the user sees it: its tab is shown in its tile, and nothing covers it.
    pub(super) fn sees_page(&self, page: PageKind, cx: &App) -> bool {
        self.settings.is_none() && self.tiles.read(cx).in_view().contains(&self.page_tab(page))
    }

    /// Does what a click on its icon in the rail is for.
    pub(super) fn click_page(&mut self, page: PageKind, window: &mut Window, cx: &mut Context<Self>) {
        let tab = self.page_tab(page);
        match self.tiles.read(cx).click_on_page(&tab, self.settings.is_some()) {
            Click::Open | Click::Show => self.show_page(page, window, cx),
            Click::Close => self.tiles.update(cx, |tiles, cx| tiles.close(&tab, window, cx)),
        }
    }

    /// Shows one of them, in a new tab if it isn't open.
    pub(super) fn show_page(&mut self, page: PageKind, window: &mut Window, cx: &mut Context<Self>) {
        // The first machine has to be added before anything else.
        if self.hosts.is_empty() {
            return;
        }
        self.close_settings(cx);
        let tab = self.page_tab(page);
        self.tiles.update(cx, |tiles, cx| tiles.open_page(tab, window, cx));
        self.count(cx);
    }

    pub(super) fn toggle_full(&self, page: PageKind, window: &mut Window, cx: &mut Context<Self>) {
        let tab = self.page_tab(page);
        self.tiles.update(cx, |tiles, cx| tiles.toggle_full(&tab, window, cx));
    }

    /// Tells both whether the user sees them, since they only ask for what is in view.
    pub(super) fn update_pages(&self, cx: &mut Context<Self>) {
        let [kanban, usage] = [PageKind::Kanban, PageKind::Usage].map(|page| self.sees_page(page, cx));
        self.kanban.update(cx, |it, cx| it.set_in_view(kanban, cx));
        self.usage.update(cx, |it, cx| it.set_in_view(usage, cx));
    }
}
