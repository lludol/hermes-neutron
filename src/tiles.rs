//! The open chats, groups and routines, the kanban board and the usage, as tabs in tiles that can be dragged, split and
//! resized.

mod pages;

pub use pages::{Click, PageKind, PageTab, PageWidths, TodayTab};

use pages::{MayBePage, Pages};

use crate::{
    agents::Faces,
    ask,
    board::Kanban,
    chat::{ChatRef, ChatView, Parts, Status},
    groups::{add_group_menu, rooms::RoomRef},
    layout::{Layout, Node, Place, Side, Split, Tile, TileId},
    page::{self, Space},
    room::RoomView,
    routine::RoutineView,
    routines::RoutineRef,
    sidebar::{Sidebar, add_chat_menu, add_copies, add_read_item, add_start_over_item, add_today_item},
    store,
    terminal::TerminalView,
    theme::{
        BAR_HEIGHT, Theme, beside_text, groups_icon, icon_slot, kanban_icon, loader, monitor_icon,
        profile_dot, profile_hue, routines_icon, terminal_icon, title_tooltip, todo_icon, usage_icon,
        voice_icon,
    },
    today::{Today, chat::OfChat},
    usage::Usage,
    voice::{Dictates, ReadsAloud},
};
use gpui::{
    Along, Anchor, AnyElement, App, Axis, Context, CursorStyle, Div, DragMoveEvent, Empty, Entity, EntityId,
    EventEmitter, KeyDownEvent, MouseButton, Pixels, ScrollHandle, SharedString, WeakEntity, Window, div,
    prelude::*, px, relative, rems,
};
use gpui_kit::{
    base::ElementExt,
    component::{
        Disableable, GlobalState, Icon, IconName, Sizable, WindowExt,
        button::{Button, ButtonVariants},
        input::AnyInputState,
        menu::{ContextMenuExt, DropdownMenu, PopupMenu, PopupMenuItem},
    },
};
use serde::{Deserialize, Serialize};
use std::collections::HashMap;

/// The smallest tile that dragging a border leaves.
const MIN_TILE: Pixels = px(220.);

/// The part of a tile, at each side, where a drop splits it.
const EDGE: f32 = 0.25;

/// What a tab shows.
#[derive(Clone, PartialEq)]
pub enum Tab {
    Chat(Entity<ChatView>),
    Room(Entity<RoomView>),
    Routine(Entity<RoutineView>),
    Terminal(Entity<TerminalView>),
    Kanban(Entity<Kanban>),
    Usage(Entity<Usage>),
    Today(Entity<Today>),
}

impl From<Entity<ChatView>> for Tab {
    fn from(chat: Entity<ChatView>) -> Self {
        Self::Chat(chat)
    }
}

impl From<Entity<RoomView>> for Tab {
    fn from(room: Entity<RoomView>) -> Self {
        Self::Room(room)
    }
}

impl From<Entity<RoutineView>> for Tab {
    fn from(routine: Entity<RoutineView>) -> Self {
        Self::Routine(routine)
    }
}

impl From<Entity<TerminalView>> for Tab {
    fn from(terminal: Entity<TerminalView>) -> Self {
        Self::Terminal(terminal)
    }
}

impl From<Entity<Kanban>> for Tab {
    fn from(kanban: Entity<Kanban>) -> Self {
        Self::Kanban(kanban)
    }
}

impl From<Entity<Usage>> for Tab {
    fn from(usage: Entity<Usage>) -> Self {
        Self::Usage(usage)
    }
}

impl From<Entity<Today>> for Tab {
    fn from(today: Entity<Today>) -> Self {
        Self::Today(today)
    }
}

impl Tab {
    pub fn chat(&self) -> Option<&Entity<ChatView>> {
        match self {
            Self::Chat(chat) => Some(chat),
            _ => None,
        }
    }

    pub fn room(&self) -> Option<&Entity<RoomView>> {
        match self {
            Self::Room(room) => Some(room),
            _ => None,
        }
    }

    pub fn routine(&self) -> Option<&Entity<RoutineView>> {
        match self {
            Self::Routine(routine) => Some(routine),
            _ => None,
        }
    }

    pub fn terminal(&self) -> Option<&Entity<TerminalView>> {
        match self {
            Self::Terminal(terminal) => Some(terminal),
            _ => None,
        }
    }

    pub fn today(&self) -> Option<&Entity<Today>> {
        match self {
            Self::Today(today) => Some(today),
            _ => None,
        }
    }

    /// The kanban board and the usage are of all machines, so they have none. Today is about its chat, but isn't it.
    pub fn key<'a>(&self, cx: &'a App) -> Option<Parts<'a>> {
        match self {
            Self::Chat(chat) => Some(chat.read(cx).key.parts()),
            Self::Room(room) => Some(room.read(cx).key.parts()),
            Self::Routine(routine) => Some(routine.read(cx).key.parts()),
            Self::Terminal(terminal) => Some(terminal.read(cx).key.parts()),
            Self::Kanban(_) | Self::Usage(_) | Self::Today(_) => None,
        }
    }

    pub fn title(&self, cx: &App) -> SharedString {
        match self {
            Self::Chat(chat) => chat.read(cx).title().clone(),
            Self::Room(room) => room.read(cx).title().clone(),
            Self::Routine(routine) => routine.read(cx).title().clone(),
            Self::Terminal(terminal) => terminal.read(cx).title().clone(),
            Self::Kanban(_) => PageKind::Kanban.title().into(),
            Self::Usage(_) => PageKind::Usage.title().into(),
            Self::Today(today) => today.read(cx).title(),
        }
    }

    fn status(&self, cx: &App) -> Status {
        match self {
            Self::Chat(chat) => chat.read(cx).status(),
            Self::Room(room) => room.read(cx).sign(cx),
            Self::Routine(routine) => routine.read(cx).status(),
            Self::Terminal(terminal) => terminal.read(cx).status(),
            Self::Kanban(_) | Self::Usage(_) | Self::Today(_) => Status::Idle,
        }
    }

    fn id(&self) -> EntityId {
        match self {
            Self::Chat(chat) => chat.entity_id(),
            Self::Room(room) => room.entity_id(),
            Self::Routine(routine) => routine.entity_id(),
            Self::Terminal(terminal) => terminal.entity_id(),
            Self::Kanban(kanban) => kanban.entity_id(),
            Self::Usage(usage) => usage.entity_id(),
            Self::Today(today) => today.entity_id(),
        }
    }

    /// A selection of text that begins in it stays in it, and doesn't go on in the next tile.
    fn view(&self) -> AnyElement {
        let view = match self {
            Self::Chat(chat) => chat.clone().into_any_element(),
            Self::Room(room) => room.clone().into_any_element(),
            Self::Routine(routine) => routine.clone().into_any_element(),
            Self::Terminal(terminal) => terminal.clone().into_any_element(),
            Self::Kanban(kanban) => kanban.clone().into_any_element(),
            Self::Usage(usage) => usage.clone().into_any_element(),
            Self::Today(today) => today.clone().into_any_element(),
        };
        let view = div().size_full().child(view).on_mouse_down(MouseButton::Left, |_, window, cx| {
            // Buttons, links and inputs keep a press for themselves. Any other begins a selection of text.
            if !GlobalState::is_text_selection_suppressed(cx) {
                unselect_input(window, cx);
            }
        });
        view.contain_text_selection(("text", self.id())).into_any_element()
    }

    fn focus(&self, window: &mut Window, cx: &mut App) {
        match self {
            Self::Chat(chat) => chat.update(cx, |chat, cx| chat.focus(window, cx)),
            Self::Room(room) => room.update(cx, |room, cx| room.focus(window, cx)),
            Self::Routine(routine) => routine.update(cx, |routine, cx| routine.focus(window, cx)),
            Self::Terminal(terminal) => terminal.update(cx, |terminal, cx| terminal.focus(window, cx)),
            Self::Kanban(kanban) => kanban.update(cx, |kanban, cx| kanban.focus(window, cx)),
            Self::Usage(usage) => usage.update(cx, |usage, cx| usage.focus(window, cx)),
            Self::Today(today) => today.update(cx, |today, cx| today.focus(window, cx)),
        }
    }

    /// Tells a page how much space it has, before it is drawn.
    fn set_space(&self, space: Space, cx: &mut App) {
        match self {
            Self::Kanban(kanban) => kanban.update(cx, |kanban, _| kanban.set_space(space)),
            Self::Usage(usage) => usage.update(cx, |usage, _| usage.set_space(space)),
            Self::Today(today) => today.update(cx, |today, _| today.set_space(space)),
            Self::Chat(_) | Self::Room(_) | Self::Routine(_) | Self::Terminal(_) => {}
        }
    }

    /// Whether only the user gives it the cursor. The user may be typing elsewhere when a tab goes by itself, and the
    /// shell of a terminal would get the rest, and run it with Enter. The kanban board and the usage would swallow it.
    fn waits_for_user(&self) -> bool {
        self.terminal().is_some() || self.page().is_some()
    }
}

impl MayBePage for Tab {
    fn page(&self) -> Option<PageKind> {
        match self {
            Self::Kanban(_) => Some(PageKind::Kanban),
            Self::Usage(_) => Some(PageKind::Usage),
            Self::Today(_) => Some(PageKind::Today),
            Self::Chat(_) | Self::Room(_) | Self::Routine(_) | Self::Terminal(_) => None,
        }
    }
}

/// Whether a tab gets the cursor when it is shown.
fn may_focus(waits_for_user: bool, is_user: bool) -> bool {
    is_user || !waits_for_user
}

/// Marks nothing in the input with the cursor any more, or it would be what gets copied, and not the text that
/// is selected in a chat. The cursor stays, so that the user can go on typing.
fn unselect_input(window: &mut Window, cx: &mut App) {
    match window.focused_input(cx) {
        Some(AnyInputState::Input(input)) => input.update(cx, |input, cx| input.unselect(window, cx)),
        Some(AnyInputState::Textarea(input)) => input.update(cx, |input, cx| input.unselect(window, cx)),
        _ => {}
    }
}

/// What a tab showed, for the next launch. They are told apart by their fields.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(untagged)]
pub enum TabRef {
    Today(TodayTab),
    Room(RoomRef),
    Routine(RoutineRef),
    Page(PageTab),
    Agent(AgentTab),
    Chat(ChatRef),
}

/// The one chat of an agent. To a version that doesn't know agents, it is a chat like any other.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct AgentTab {
    /// It is always set, and tells it apart from another chat.
    is_permanent: bool,
    #[serde(flatten)]
    pub chat: ChatRef,
}

impl AgentTab {
    pub fn new(chat: ChatRef) -> Self {
        Self { is_permanent: true, chat }
    }
}

impl TabRef {
    pub fn key(&self) -> Option<Parts<'_>> {
        match self {
            Self::Agent(AgentTab { chat, .. }) | Self::Chat(chat) => Some(chat.key.parts()),
            Self::Room(room) => Some(room.room.parts()),
            Self::Routine(routine) => Some(routine.routine.parts()),
            Self::Page(_) | Self::Today(_) => None,
        }
    }

    pub fn is_chat(&self) -> bool {
        matches!(self, Self::Agent(_) | Self::Chat(_))
    }

    pub fn is_routine(&self) -> bool {
        matches!(self, Self::Routine(_))
    }

    pub fn is_page(&self) -> bool {
        matches!(self, Self::Page(_))
    }

    pub fn is_today(&self) -> bool {
        matches!(self, Self::Today(_))
    }

    pub fn into_chat(self) -> Option<ChatRef> {
        match self {
            Self::Agent(AgentTab { chat, .. }) | Self::Chat(chat) => Some(chat),
            Self::Room(_) | Self::Routine(_) | Self::Page(_) | Self::Today(_) => None,
        }
    }
}

/// Puts back what a version that wrote `saved` didn't know, from the `whole` arrangement, which is in a file of its
/// own. That is old if such a version ran since then. Then what it didn't know comes after its tabs.
pub fn restore(
    saved: Layout<TabRef>,
    whole: Option<Layout<TabRef>>,
    is_known: fn(&TabRef) -> bool,
) -> Layout<TabRef> {
    let Some(whole) = whole else { return saved };
    if whole.tabs().filter(|tab| is_known(tab)).map(TabRef::key).eq(saved.tabs().map(TabRef::key)) {
        return whole;
    }
    let mut layout = saved;
    let shown = layout.shown().cloned();
    whole.tabs().filter(|tab| !is_known(tab)).for_each(|tab| layout.add(tab.clone()));
    if let Some(shown) = shown {
        layout.show(&shown);
    }
    layout
}

/// The same without a second kanban board or usage, or a second Today for a chat, which only a wrong file can have.
pub fn with_one_of_each(layout: Layout<TabRef>) -> Layout<TabRef> {
    let (mut pages, mut chats) = (Vec::new(), Vec::<OfChat>::new());
    layout.filter_map(|tab| {
        if let TabRef::Page(PageTab { page }) = &tab {
            if pages.contains(page) {
                return None;
            }
            pages.push(*page);
        }
        if let TabRef::Today(TodayTab { today }) = &tab {
            if chats.iter().any(|it| it.is_same(today)) {
                return None;
            }
            chats.push(today.clone());
        }
        Some(tab)
    })
}

/// What the user drags: a tab, or something from a list.
pub enum Dragged {
    Tab(Tab, SharedString),
    Chat(ChatRef),
    Room(RoomRef),
    Routine(RoutineRef),
}

/// The border after a child of a split.
struct DraggedBorder {
    split: u64,
    index: usize,
}

/// The title that follows the pointer.
pub struct DragLabel(pub SharedString);

impl Render for DragLabel {
    fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let theme = Theme::of(cx);
        div()
            .max_w(rems(16.25))
            .px_3()
            .py_1()
            .rounded_md()
            .border_1()
            .border_color(theme.accent)
            .bg(theme.panel)
            .text_sm()
            .text_color(theme.text)
            .truncate()
            .child(self.0.clone())
    }
}

pub enum TilesEvent {
    /// The arrangement or the active chat changed.
    Changed,
    /// The tab isn't open any more.
    Closed(Tab),
    /// Something from a list was dropped on a tile.
    Dropped(TabRef, TileId, Place),
}

pub struct Tiles {
    layout: Layout<Tab>,
    /// The list of chats, which changes them.
    sidebar: WeakEntity<Sidebar>,
    /// The tab whose menu was opened last. Its tooltip would cover the menu.
    menu: Option<EntityId>,
    /// Where the dragged tab would go.
    target: Option<(TileId, Place)>,
    /// How far the tabs of each tile are scrolled.
    scrolls: HashMap<TileId, ScrollHandle>,
    pages: Pages,
}

impl EventEmitter<TilesEvent> for Tiles {}

impl Tiles {
    pub fn new(layout: Layout<Tab>, sidebar: WeakEntity<Sidebar>) -> Self {
        let pages = Pages::new(&layout, store::page_widths());
        let mut this = Self { layout, sidebar, menu: None, target: None, scrolls: HashMap::new(), pages };
        this.reveal_tabs();
        this
    }

    /// Scrolls to the tabs that are shown, since there may be more than fit.
    fn reveal_tabs(&mut self) {
        let tiles = self.layout.tiles();
        self.scrolls.retain(|id, _| tiles.iter().any(|tile| tile.id == *id));
        for tile in tiles {
            self.scrolls.entry(tile.id).or_default().scroll_to_item(tile.active);
        }
    }

    pub fn layout(&self) -> &Layout<Tab> {
        &self.layout
    }

    pub fn chats(&self) -> Vec<Entity<ChatView>> {
        self.layout.tabs().filter_map(Tab::chat).cloned().collect()
    }

    pub fn rooms(&self) -> Vec<Entity<RoomView>> {
        self.layout.tabs().filter_map(Tab::room).cloned().collect()
    }

    pub fn routines(&self) -> Vec<Entity<RoutineView>> {
        self.layout.tabs().filter_map(Tab::routine).cloned().collect()
    }

    pub fn terminals(&self) -> Vec<Entity<TerminalView>> {
        self.layout.tabs().filter_map(Tab::terminal).cloned().collect()
    }

    pub fn todays(&self) -> Vec<Entity<Today>> {
        self.layout.tabs().filter_map(Tab::today).cloned().collect()
    }

    /// What is shown in the active tile.
    pub fn active(&self) -> Option<&Tab> {
        self.layout.shown()
    }

    /// What is in view, one for each tile.
    pub fn in_view(&self) -> Vec<Tab> {
        self.pages.in_view(&self.layout)
    }

    /// Shows an open tab, and puts the cursor in it.
    pub fn show(&mut self, tab: &Tab, window: &mut Window, cx: &mut Context<Self>) {
        self.layout.show(tab);
        self.changed(window, cx);
        // It may be in view already, but the user wants to read it now.
        if let Some(chat) = tab.chat() {
            let key = chat.read(cx).key.clone();
            self.sidebar.update(cx, |sidebar, cx| sidebar.opened(&key, cx)).ok();
        }
    }

    /// Puts the cursor into the shown tab, after the user left a page that was in its place.
    pub fn focus_shown(&self, window: &mut Window, cx: &mut Context<Self>) {
        if let Some(tab) = self.layout.shown() {
            tab.focus(window, cx);
        }
    }

    /// Shows the next tab, or the one before.
    pub fn go(&mut self, is_before: bool, window: &mut Window, cx: &mut Context<Self>) {
        if let Some(tab) = self.layout.neighbor(is_before).cloned() {
            self.show(&tab, window, cx);
        }
    }

    /// Opens something in a new tab of the active tile. It takes the place of a new chat that is still empty, and never
    /// that of the kanban board or the usage if there is another one.
    pub fn open(&mut self, tab: Tab, window: &mut Window, cx: &mut Context<Self>) {
        let whole = self.whole(window, cx);
        if self.pages.keep_in_view(&mut self.layout, &tab, whole) {
            return self.changed(window, cx);
        }
        if !self.active().and_then(Tab::chat).is_some_and(|active| active.read(cx).is_blank(cx)) {
            self.layout.add(tab);
        } else if let Some(old) = self.layout.replace(tab) {
            cx.emit(TilesEvent::Closed(old));
        }
        self.changed(window, cx);
    }

    /// The same, but it takes the place of nothing.
    pub fn add(&mut self, tab: Tab, window: &mut Window, cx: &mut Context<Self>) {
        let whole = self.whole(window, cx);
        if !self.pages.keep_in_view(&mut self.layout, &tab, whole) {
            self.layout.add(tab);
        }
        self.changed(window, cx);
    }

    /// Opens a tab beside the one that is shown, which the user goes on with.
    pub fn open_behind(&mut self, tab: Tab, cx: &mut Context<Self>) {
        self.layout.add_behind(tab);
        self.reveal_tabs();
        cx.emit(TilesEvent::Changed);
        cx.notify();
    }

    pub fn place(
        &mut self,
        tab: Tab,
        tile: TileId,
        place: Place,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.layout.place(tab, tile, place);
        self.changed(window, cx);
    }

    /// Closes a tab, after a question if this ends something that its chat does on the computer, or a program in a
    /// terminal. A message that is being
    /// sent goes on without the tab, and the one of a chat comes back if that fails. A group has no access to the
    /// computer.
    pub fn close(&mut self, tab: &Tab, window: &mut Window, cx: &mut Context<Self>) {
        let text = match tab {
            Tab::Chat(chat) if chat.read(cx).is_using_computer() => ask::what_ends(&[tab.title(cx)]),
            Tab::Terminal(terminal) if terminal.read(cx).may_lose() => {
                ask::what_shells_end(&[tab.title(cx)], "close it")
            }
            _ => return self.close_now(tab, window, cx),
        };
        let (this, tab, handle) = (cx.weak_entity(), tab.clone(), window.window_handle());
        ask::confirm("Close this tab?", text, "Close", window, cx, move |cx| {
            let (this, tab) = (this.clone(), tab.clone());
            // The window is still busy with the click.
            cx.defer(move |cx| {
                let close = |_, window: &mut Window, cx: &mut App| {
                    this.update(cx, |this, cx| this.close_now(&tab, window, cx)).ok();
                };
                handle.update(cx, close).ok();
            });
        });
    }

    fn close_now(&mut self, tab: &Tab, window: &mut Window, cx: &mut Context<Self>) {
        // It may be gone since the question.
        if self.layout.tabs().any(|it| it == tab) {
            match tab.page() {
                Some(page) => self.close_page(tab, page, window, cx),
                None => self.layout.close(tab),
            }
            self.changed(window, cx);
            cx.emit(TilesEvent::Closed(tab.clone()));
        }
    }

    /// Puts a tab in the place of another one. It gets the cursor if the user looks at it and `may_focus`.
    pub fn swap(
        &mut self,
        old: &Tab,
        new: Tab,
        may_focus: bool,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.layout.swap(old, new.clone());
        if may_focus && self.layout.shown() == Some(&new) {
            new.focus(window, cx);
        }
        cx.emit(TilesEvent::Changed);
        cx.notify();
    }

    /// Closes what is gone for good, which can happen at any time.
    pub fn remove(&mut self, tab: &Tab, window: &mut Window, cx: &mut Context<Self>) {
        self.layout.close(tab);
        self.changed_by(false, window, cx);
    }

    fn changed(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.changed_by(true, window, cx);
    }

    fn changed_by(&mut self, is_user: bool, window: &mut Window, cx: &mut Context<Self>) {
        self.target = None;
        self.pages.arranged(&self.layout);
        self.reveal_tabs();
        if let Some(tab) = self.layout.shown().filter(|tab| may_focus(tab.waits_for_user(), is_user)) {
            tab.focus(window, cx);
        }
        cx.emit(TilesEvent::Changed);
        cx.notify();
    }

    /// A click anywhere in a tile makes it the active one.
    fn activate(&mut self, tile: TileId, cx: &mut Context<Self>) {
        if self.layout.active() != tile {
            self.layout.activate(tile);
            self.pages.arranged(&self.layout);
            cx.emit(TilesEvent::Changed);
            cx.notify();
        }
    }

    fn drag_over(&mut self, tile: TileId, event: &DragMoveEvent<Dragged>, cx: &mut Context<Self>) {
        let position = event.event.position;
        let target = if event.bounds.contains(&position) {
            let x = (position.x - event.bounds.left()) / event.bounds.size.width;
            let y = (position.y - event.bounds.top()) / event.bounds.size.height;
            let sides = [(x, Side::Left), (1. - x, Side::Right), (y, Side::Top), (1. - y, Side::Bottom)];
            let nearest = sides.into_iter().min_by(|a, b| a.0.total_cmp(&b.0));
            let place = match nearest {
                Some((distance, side)) if distance < EDGE => Place::Side(side),
                _ => Place::Tab(usize::MAX),
            };
            Some((tile, place))
        } else if self.target.is_some_and(|(id, _)| id == tile) {
            None
        } else {
            return;
        };
        if self.target != target {
            self.target = target;
            cx.notify();
        }
    }

    fn drop(
        &mut self,
        dragged: &Dragged,
        tile: TileId,
        place: Place,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.target = None;
        match dragged {
            Dragged::Tab(tab, _) => self.place(tab.clone(), tile, place, window, cx),
            Dragged::Chat(chat) => cx.emit(TilesEvent::Dropped(TabRef::Chat(chat.clone()), tile, place)),
            Dragged::Room(room) => cx.emit(TilesEvent::Dropped(TabRef::Room(room.clone()), tile, place)),
            Dragged::Routine(routine) => {
                cx.emit(TilesEvent::Dropped(TabRef::Routine(routine.clone()), tile, place));
            }
        }
        cx.notify();
    }

    fn resize(
        &mut self,
        split: u64,
        event: &DragMoveEvent<DraggedBorder>,
        axis: Axis,
        cx: &mut Context<Self>,
    ) {
        let border = event.drag(cx);
        if border.split != split {
            return;
        }
        let index = border.index;
        let offset = event.event.position - event.bounds.origin;
        let size = event.bounds.size.along(axis);
        self.layout.resize(split, index, offset.along(axis) / size, MIN_TILE / size);
        cx.emit(TilesEvent::Changed);
        cx.notify();
    }

    /// The `width` is in rems, here and below.
    fn node(&self, node: &Node<Tab>, width: f32, theme: Theme, cx: &mut Context<Self>) -> AnyElement {
        match node {
            Node::Tile(tile) => self.tile(tile, width, theme, cx),
            Node::Split(split) => self.split(split, width, theme, cx),
        }
    }

    fn split(&self, split: &Split<Tab>, width: f32, theme: Theme, cx: &mut Context<Self>) -> AnyElement {
        let (id, axis) = (split.id, split.axis);
        let is_row = axis == Axis::Horizontal;
        let mut content = div()
            .id(("split", id))
            .relative()
            .size_full()
            .flex()
            .when(!is_row, |split| split.flex_col())
            .on_drag_move(cx.listener(move |this, event, _, cx| this.resize(id, event, axis, cx)));
        let mut position = 0.;
        let mut borders = Vec::new();
        for (index, (share, child)) in split.children.iter().enumerate() {
            let child = self.node(child, if is_row { width * share } else { width }, theme, cx);
            let part = div().flex_none().overflow_hidden().border_color(theme.border).child(child);
            content = content.child(if is_row {
                part.h_full().w(relative(*share)).when(index > 0, |part| part.border_l_1())
            } else {
                part.w_full().h(relative(*share)).when(index > 0, |part| part.border_t_1())
            });
            if index > 0 {
                borders.push(self.border(id, index - 1, axis, position, theme));
            }
            position += share;
        }
        // Borders come last, so that they are above the tiles.
        content.children(borders).into_any_element()
    }

    /// The place to grab the border between two tiles, which is wider than it looks.
    fn border(&self, split: u64, index: usize, axis: Axis, position: f32, theme: Theme) -> AnyElement {
        let is_row = axis == Axis::Horizontal;
        let cursor = if is_row { CursorStyle::ResizeColumn } else { CursorStyle::ResizeRow };
        let border = div()
            .id(("border", split * 1000 + index as u64))
            .absolute()
            .cursor(cursor)
            // A press must not reach the scrollbar of the tile below.
            .occlude()
            .hover(|style| style.bg(theme.accent.opacity(0.4)))
            .on_drag(DraggedBorder { split, index }, move |_, _, window, cx| {
                cx.set_active_drag_cursor_style(cursor, window);
                cx.new(|_| Empty)
            });
        if is_row {
            border.top_0().h_full().w(px(6.)).ml(px(-3.)).left(relative(position)).into_any_element()
        } else {
            border.left_0().w_full().h(px(6.)).mt(px(-3.)).top(relative(position)).into_any_element()
        }
    }

    fn tile(&self, tile: &Tile<Tab>, width: f32, theme: Theme, cx: &mut Context<Self>) -> AnyElement {
        if let Some(tab) = tile.shown() {
            tab.set_space(Space { width, is_full: self.is_full() }, cx);
        }
        let id = tile.id;
        let is_active = self.layout.active() == id;
        let count = tile.tabs.len();
        let tabs: Vec<_> = (0..count).map(|index| self.tab(tile, index, is_active, theme, cx)).collect();
        let tabs = div()
            .id("tabs")
            .flex()
            .flex_1()
            .min_w_0()
            .h_full()
            .overflow_x_scroll()
            .when_some(self.scrolls.get(&id), |bar, scroll| bar.track_scroll(scroll))
            .children(tabs)
            .child(
                div()
                    .id("end")
                    .flex_1()
                    .min_w(rems(1.5))
                    .h_full()
                    .border_b_1()
                    .border_color(theme.border)
                    .drag_over::<Dragged>(move |style, _, _, _| style.bg(theme.accent.opacity(0.15)))
                    .on_drop(cx.listener(move |this, dragged, window, cx| {
                        this.drop(dragged, id, Place::Tab(count), window, cx);
                    })),
            );
        let bar = div()
            .flex()
            .flex_none()
            .h(BAR_HEIGHT)
            .w_full()
            .bg(theme.panel)
            .child(tabs)
            .children(tile.shown().and_then(|tab| self.menu_button(tab, theme, cx)));
        let target = self.target.filter(|(tile, _)| *tile == id && cx.has_active_drag());
        let body = div()
            .id("body")
            .relative()
            .flex_1()
            .min_h_0()
            .w_full()
            .on_drag_move(cx.listener(move |this, event, _, cx| this.drag_over(id, event, cx)))
            .on_drop(cx.listener(move |this, dragged, window, cx| {
                let target = this.target.filter(|(tile, _)| *tile == id);
                let place = target.map_or(Place::Tab(usize::MAX), |(_, place)| place);
                this.drop(dragged, id, place, window, cx);
            }))
            .map(|body| match tile.shown() {
                Some(tab) => body.child(tab.view()),
                None => {
                    body.flex().items_center().justify_center().text_color(theme.muted).child("Choose a chat")
                }
            })
            .children(target.map(|(_, place)| drop_area(place, theme)));
        div()
            .id(("tile", id))
            .size_full()
            .flex()
            .flex_col()
            .bg(theme.background)
            .capture_any_mouse_down(cx.listener(move |this, _, _, cx| this.activate(id, cx)))
            .child(bar)
            .child(body)
            .into_any_element()
    }

    /// Opens the menu of the chat or group that is shown. The tabs scroll, and this stays.
    fn menu_button(&self, tab: &Tab, theme: Theme, cx: &Context<Self>) -> Option<impl IntoElement + use<>> {
        let menu = tab_menu(tab, &self.sidebar, false)?;
        let is_new = tab.key(cx).is_some_and(|key| key.2.is_empty());
        let tooltip = match tab {
            Tab::Room(_) => "Rename and delete",
            Tab::Chat(chat) if chat.read(cx).is_permanent() => "Save and more",
            _ => "Archive, rename and more",
        };
        // An open menu stays with its id, and must go when something else is shown.
        let button = Button::new(("chat-menu", tab.id())).ghost().small().icon(IconName::Ellipsis);
        let button = button.tooltip(tooltip).disabled(is_new);
        let menu = button.dropdown_menu_with_anchor(Anchor::TopRight, menu);
        let button = div()
            .flex()
            .flex_none()
            .items_center()
            .h_full()
            .px_1()
            // Tabs that are scrolled end here.
            .border_l_1()
            .border_color(theme.border)
            .relative()
            .child(line_below(theme))
            .child(menu);
        Some(button)
    }

    fn tab(
        &self,
        tile: &Tile<Tab>,
        index: usize,
        is_active: bool,
        theme: Theme,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let (id, tab) = (tile.id, &tile.tabs[index]);
        let is_shown = tile.active == index;
        let (title, status) = (tab.title(cx), tab.status(cx));
        let color = tab.key(cx).map(|key| theme.tag(profile_hue(key.1)));
        let icon = match status {
            Status::Working => loader(12., theme.accent).into_any_element(),
            Status::Waiting => {
                Icon::new(IconName::Bell).xsmall().text_color(theme.warning).into_any_element()
            }
            Status::Running => terminal_icon().xsmall().text_color(theme.accent).into_any_element(),
            // The agents of a group can have several profiles.
            Status::Idle if tab.room().is_some() => {
                groups_icon().xsmall().text_color(theme.muted).into_any_element()
            }
            Status::Idle if tab.routine().is_some() => {
                routines_icon().xsmall().text_color(theme.muted).into_any_element()
            }
            Status::Idle if tab.terminal().is_some() => {
                terminal_icon().xsmall().text_color(theme.muted).into_any_element()
            }
            Status::Idle => match (tab.chat().and_then(|chat| chat.read(cx).agent()), color, tab.page()) {
                (Some(agent), ..) => Faces::draw(&agent, &title, rems(1.125), theme, cx).into_any_element(),
                (None, Some(color), _) => profile_dot(color).into_any_element(),
                (None, None, Some(PageKind::Kanban)) => {
                    kanban_icon().xsmall().text_color(theme.muted).into_any_element()
                }
                (None, None, Some(PageKind::Today)) => {
                    todo_icon().xsmall().text_color(theme.muted).into_any_element()
                }
                (None, None, _) => usage_icon().xsmall().text_color(theme.muted).into_any_element(),
            },
        };
        let (is_listening, is_speaking) = match tab {
            Tab::Chat(chat) => (chat.read(cx).is_listening(), chat.read(cx).is_reading_aloud()),
            Tab::Room(room) => (room.read(cx).is_listening(), room.read(cx).is_reading_aloud()),
            Tab::Routine(_) | Tab::Terminal(_) | Tab::Kanban(_) | Tab::Usage(_) | Tab::Today(_) => {
                (false, false)
            }
        };
        let has_computer = tab.chat().is_some_and(|chat| chat.read(cx).has_computer());
        // Hermes doesn't have a new chat yet.
        let menu = tab_menu(tab, &self.sidebar, true)
            .filter(|_| tab.key(cx).is_some_and(|key| !key.2.is_empty()))
            .or_else(|| tab.page().map(|_| self.page_menu(tab, cx)));
        let (shown, middle, closed, id_of_menu) = (tab.clone(), tab.clone(), tab.clone(), tab.id());
        div()
            .id(("tab", tab.id()))
            .group("tab")
            .relative()
            .flex()
            .flex_shrink(1.)
            .items_center()
            .gap_2()
            .h_full()
            .w(rems(13.75))
            // The title has to stay readable. If there are too many tabs, they scroll.
            .min_w(rems(8.75))
            .pl_3()
            .pr_2()
            .border_r_1()
            .border_color(theme.border)
            .cursor_pointer()
            .map(|tab| match is_shown {
                // Without a line below, it is one with its chat.
                true => tab.bg(theme.background),
                false => {
                    tab.text_color(theme.muted).hover(|style| style.bg(theme.hover)).child(line_below(theme))
                }
            })
            .when(is_shown && is_active, |tab| {
                tab.child(div().absolute().top_0().left_0().w_full().h(px(2.)).bg(theme.accent))
            })
            .on_click(cx.listener(move |this, _, window, cx| this.show(&shown, window, cx)))
            .on_aux_click(cx.listener(move |this, event: &gpui::ClickEvent, window, cx| {
                if event.is_middle_click() {
                    this.close(&middle, window, cx);
                }
            }))
            .on_drag(Dragged::Tab(tab.clone(), title.clone()), |dragged, _, _, cx| {
                let title = match dragged {
                    Dragged::Tab(_, title) => title.clone(),
                    Dragged::Chat(chat) => chat.title.clone(),
                    Dragged::Room(room) => room.title.clone(),
                    Dragged::Routine(routine) => routine.title.clone(),
                };
                cx.new(|_| DragLabel(title))
            })
            .when(self.menu != Some(id_of_menu), |tab| tab.tooltip(title_tooltip(title.clone())))
            .when(menu.is_some(), |tab| {
                let on_open = cx.listener(move |this, _, _, cx| {
                    this.menu = Some(id_of_menu);
                    cx.notify();
                });
                tab.on_mouse_down(MouseButton::Right, on_open)
            })
            .on_hover(cx.listener(|this, is_hovered: &bool, _, cx| {
                if *is_hovered && this.menu.take().is_some() {
                    cx.notify();
                }
            }))
            .drag_over::<Dragged>(move |style, _, _, _| style.bg(theme.accent.opacity(0.25)))
            .on_drop(cx.listener(move |this, dragged, window, cx| {
                this.drop(dragged, id, Place::Tab(index), window, cx);
            }))
            .child(icon_slot().child(icon))
            .child(div().flex_1().min_w_0().truncate().child(title))
            .when(has_computer, |tab| {
                tab.child(beside_text().child(monitor_icon().xsmall().text_color(theme.warning)))
            })
            .when(is_listening, |tab| {
                tab.child(beside_text().child(Icon::new(IconName::Mic).xsmall().text_color(theme.warning)))
            })
            .when(is_speaking, |tab| {
                tab.child(beside_text().child(voice_icon().xsmall().text_color(theme.accent)))
            })
            .child(
                beside_text().child(
                    div()
                        .id("close")
                        .flex()
                        .flex_none()
                        .items_center()
                        .justify_center()
                        .size(rems(1.25))
                        .rounded_sm()
                        .text_color(theme.muted)
                        .when(!is_shown, |close| {
                            close.invisible().group_hover("tab", |style| style.visible())
                        })
                        .hover(|style| style.bg(theme.hover).text_color(theme.text))
                        // The tab below must not see this click, or its start of a drag.
                        .on_mouse_down(MouseButton::Left, |_, _, cx| cx.stop_propagation())
                        .on_click(cx.listener(move |this, _, window, cx| {
                            cx.stop_propagation();
                            this.close(&closed, window, cx);
                        }))
                        .child(Icon::new(IconName::Close).xsmall()),
                ),
            )
            .map(|tab| match menu {
                Some(menu) => tab.context_menu(menu).into_any_element(),
                None => tab.into_any_element(),
            })
    }
}

/// The line between the bar and the chat. A border would take space, and push up what is in the bar.
fn line_below(theme: Theme) -> Div {
    div().absolute().bottom_0().left_0().w_full().h(px(1.)).bg(theme.border)
}

type Menu = Box<dyn Fn(PopupMenu, &mut Window, &mut Context<PopupMenu>) -> PopupMenu>;

/// The menu that a chat or a group has in its list too. Only that of a right-click can mark a chat as unread.
fn tab_menu(tab: &Tab, sidebar: &WeakEntity<Sidebar>, is_right_click: bool) -> Option<Menu> {
    let (chat, sidebar) = match tab {
        Tab::Chat(chat) => (chat.clone(), sidebar.clone()),
        Tab::Room(room) => {
            let room = room.clone();
            return Some(Box::new(move |menu, _, cx| {
                let (groups, named) = (room.read(cx).groups().clone(), room.read(cx).to_ref());
                add_group_menu(menu, &groups, &named, cx)
            }));
        }
        Tab::Routine(_) | Tab::Terminal(_) | Tab::Kanban(_) | Tab::Usage(_) | Tab::Today(_) => return None,
    };
    Some(Box::new(move |menu, window, cx| {
        let view = chat.read(cx);
        let (named, status) = (ChatRef { key: view.key.clone(), title: view.title().clone() }, view.status());
        let (can_offer_goal, agent) = (view.can_offer_goal(), view.agent());
        let menu = if is_right_click { add_read_item(menu, &sidebar, &named, cx) } else { menu };
        let menu = match agent {
            Some(agent) => {
                let menu = add_today_item(menu, &sidebar, &named.key, cx);
                let menu = add_copies(menu, &sidebar, &named, cx);
                add_start_over_item(menu, &sidebar, &agent, cx)
            }
            None => add_chat_menu(menu, &sidebar, &named, status, window, cx),
        };
        if !can_offer_goal {
            return menu;
        }
        // It costs money, so it stands apart, and only opens a form.
        let chat = chat.clone();
        menu.separator().item(PopupMenuItem::new("Set a goal or loop…").on_click(move |_, window, cx| {
            chat.update(cx, |chat, cx| chat.open_goal_form(window, cx));
        }))
    }))
}

/// Shows where the dragged tab would go.
fn drop_area(place: Place, theme: Theme) -> impl IntoElement {
    let area = div().absolute().bg(theme.accent.opacity(0.2)).border_2().border_color(theme.accent);
    match place {
        Place::Tab(_) => area.top_0().left_0().size_full(),
        Place::Side(Side::Left) => area.top_0().left_0().h_full().w(relative(0.5)),
        Place::Side(Side::Right) => area.top_0().right_0().h_full().w(relative(0.5)),
        Place::Side(Side::Top) => area.top_0().left_0().w_full().h(relative(0.5)),
        Place::Side(Side::Bottom) => area.bottom_0().left_0().w_full().h(relative(0.5)),
    }
}

impl Render for Tiles {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let theme = Theme::of(cx);
        let full = self.layout.tile(self.layout.active()).filter(|_| self.is_full());
        let content = match full {
            Some(tile) => self.tile(tile, page::beside_rail(window), theme, cx),
            None => self.node(&self.layout.root, self.whole(window, cx), theme, cx),
        };
        div().size_full().child(content).when(full.is_some(), |tiles| {
            tiles.on_key_down(cx.listener(|this, event: &KeyDownEvent, _, cx| {
                if event.keystroke.key == "escape" && !event.keystroke.modifiers.modified() {
                    this.leave_full(cx);
                }
            }))
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn a_terminal_takes_the_cursor_only_from_the_user() {
        // So does the kanban board, and so does the usage.
        assert!(may_focus(true, true));
        assert!(!may_focus(true, false), "what is typed elsewhere would go to its shell");
        assert!(may_focus(false, true) && may_focus(false, false));
    }

    fn chat(id: &str) -> TabRef {
        let key = json!({"machine": "m", "profile": "default", "id": id});
        serde_json::from_value(json!({"key": key, "title": "A chat"})).unwrap()
    }

    fn room(id: &str) -> TabRef {
        let key = json!({"machine": "m", "profile": "default", "id": id});
        serde_json::from_value(json!({"room": key, "title": "A group"})).unwrap()
    }

    fn routine(id: &str) -> TabRef {
        let key = json!({"machine": "m", "profile": "default", "id": id});
        serde_json::from_value(json!({"routine": key, "title": "A routine"})).unwrap()
    }

    fn agent(id: &str) -> TabRef {
        TabRef::Agent(AgentTab::new(chat(id).into_chat().unwrap()))
    }

    fn layout(tabs: &[TabRef]) -> Layout<TabRef> {
        let mut layout = Layout::default();
        tabs.iter().for_each(|tab| layout.add(tab.clone()));
        layout
    }

    #[test]
    fn tells_the_tabs_apart() {
        assert!(matches!(chat("1"), TabRef::Chat(_)) && matches!(room("1"), TabRef::Room(_)));
        assert!(matches!(routine("1"), TabRef::Routine(_)));
        for tab in [chat("1"), room("1"), routine("1"), agent("1")] {
            let saved = serde_json::to_value(&tab).unwrap();
            assert_eq!(serde_json::from_value::<TabRef>(saved).unwrap(), tab);
        }
    }

    /// The tabs of the version that knew groups and no routines.
    #[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
    #[serde(untagged)]
    enum EarlierTab {
        Room(RoomRef),
        Chat(ChatRef),
    }

    fn with_groups(chats: Layout<ChatRef>, whole: Option<Layout<TabRef>>) -> Layout<TabRef> {
        restore(chats.filter_map(|chat| Some(TabRef::Chat(chat))), whole, TabRef::is_chat)
    }

    fn without_routines(whole: Layout<TabRef>) -> Layout<TabRef> {
        whole.filter_map(|tab| (!tab.is_routine()).then_some(tab))
    }

    #[test]
    fn to_an_earlier_version_an_agent_is_a_chat() {
        let whole = layout(&[chat("1"), agent("2"), room("a")]);
        let saved = serde_json::to_value(whole.clone()).unwrap();
        let read: Layout<EarlierTab> = serde_json::from_value(saved.clone()).unwrap();
        let is_chat = |tab: &&EarlierTab| matches!(tab, EarlierTab::Chat(_));
        assert_eq!(read.tabs().filter(is_chat).count(), 2);
        // The oldest one reads a file with chats alone, and nothing changed since then.
        let chats = whole.clone().filter_map(TabRef::into_chat);
        let chats: Layout<ChatRef> = serde_json::from_value(serde_json::to_value(chats).unwrap()).unwrap();
        assert!(with_groups(chats, Some(whole.clone())) == whole);
        assert!(serde_json::from_value::<Layout<TabRef>>(saved).unwrap() == whole);
        // A file of an earlier version has only chats, and one of them can be that of an agent.
        let earlier = serde_json::to_value(layout(&[chat("1"), chat("2")])).unwrap();
        let read: Layout<TabRef> = serde_json::from_value(earlier).unwrap();
        assert!(read.tabs().all(|tab| matches!(tab, TabRef::Chat(_))));
    }

    #[test]
    fn a_version_without_routines_keeps_its_groups() {
        let whole = layout(&[chat("1"), room("a"), routine("r"), chat("2")]);
        let saved = serde_json::to_value(without_routines(whole.clone())).unwrap();
        let read: Layout<EarlierTab> = serde_json::from_value(saved).unwrap();
        assert_eq!(read.tabs().count(), 3);
        let with_routines = |saved, whole| restore(saved, whole, |tab| !tab.is_routine());
        // Nothing happened since then.
        assert!(with_routines(without_routines(whole.clone()), Some(whole.clone())) == whole);
        // The first launch after an update has no such file.
        let saved = layout(&[chat("1"), room("a")]);
        assert!(with_routines(saved.clone(), None) == saved);
        // The earlier version ran again, and closed a chat and opened a group.
        let saved = layout(&[chat("1"), room("a"), room("b")]);
        let merged = with_routines(saved, Some(whole));
        let tabs: Vec<_> = merged.tabs().cloned().collect();
        assert_eq!(tabs, [chat("1"), room("a"), room("b"), routine("r")]);
        assert_eq!(merged.shown(), Some(&room("b")));
    }

    /// A tab with a terminal is left out where the arrangement is saved, so an earlier version never meets one.
    #[test]
    fn an_earlier_version_reads_what_was_beside_a_terminal() {
        let mut open = Layout::default();
        [Some(chat("1")), None, Some(room("a"))].into_iter().for_each(|tab| open.add(tab));
        open.add_behind(None);
        let first = open.active();
        open.place(None, first, Place::Side(Side::Right));
        let saved = serde_json::to_value(open.filter_map(|tab| tab)).unwrap();
        assert!(!saved.to_string().contains("null"), "{saved}");
        let read: Layout<EarlierTab> = serde_json::from_value(saved.clone()).unwrap();
        assert_eq!(read.tabs().count(), 2);
        assert_eq!(serde_json::from_value::<Layout<TabRef>>(saved).unwrap().tabs().count(), 2);
        // Only a terminal was open.
        let mut open = Layout::default();
        open.add(None::<TabRef>);
        let saved = serde_json::to_value(open.filter_map(|tab| tab)).unwrap();
        assert_eq!(serde_json::from_value::<Layout<EarlierTab>>(saved).unwrap().tabs().count(), 0);
    }

    #[test]
    fn an_earlier_version_keeps_its_tabs() {
        let whole = layout(&[chat("1"), room("a"), chat("2")]);
        let chats = whole.clone().filter_map(TabRef::into_chat);
        // An earlier version reads its file as chats alone.
        let saved = serde_json::to_value(&chats).unwrap();
        let read: Layout<ChatRef> = serde_json::from_value(saved).unwrap();
        assert_eq!(read.tabs().count(), 2);
        assert!(with_groups(read, Some(whole.clone())) == whole);
        // It opened another chat, and closed one.
        let chats = layout(&[chat("2"), chat("3")]).filter_map(TabRef::into_chat);
        let merged = with_groups(chats.clone(), Some(whole));
        let mut tabs: Vec<_> = merged.tabs().cloned().collect();
        assert_eq!(merged.shown(), Some(&chat("3")));
        assert!(tabs.contains(&room("a")) && tabs.contains(&chat("2")));
        assert_eq!(tabs.len(), 3);
        // The first launch after an update has no such file.
        tabs = with_groups(chats, None).tabs().cloned().collect();
        assert_eq!(tabs, [chat("2"), chat("3")]);
        // Only groups were open.
        let whole = layout(&[room("a")]);
        assert!(with_groups(whole.clone().filter_map(TabRef::into_chat), Some(whole.clone())) == whole);
    }
}
