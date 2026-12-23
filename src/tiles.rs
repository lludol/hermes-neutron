//! The open chats, as tabs in tiles that can be dragged, split and resized.

use crate::{
    ask,
    chat::{ChatRef, ChatView, Status},
    layout::{Layout, Node, Place, Side, Split, Tile, TileId},
    sidebar::{Sidebar, add_chat_menu},
    theme::{
        BAR_HEIGHT, Theme, beside_text, icon_slot, loader, monitor_icon, profile_dot, profile_hue,
        terminal_icon, title_tooltip,
    },
};
use gpui::{
    Along, Anchor, AnyElement, App, Axis, Context, CursorStyle, Div, DragMoveEvent, Empty, Entity, EntityId,
    EventEmitter, MouseButton, Pixels, ScrollHandle, SharedString, WeakEntity, Window, div, prelude::*, px,
    relative, rems,
};
use gpui_kit::component::{
    Disableable, Icon, IconName, Sizable,
    button::{Button, ButtonVariants},
    menu::{ContextMenuExt, DropdownMenu, PopupMenu},
};
use std::collections::HashMap;

/// The smallest tile that dragging a border leaves.
const MIN_TILE: Pixels = px(220.);

/// The part of a tile, at each side, where a drop splits it.
const EDGE: f32 = 0.25;

/// What the user drags: an open chat, or one from the list.
pub enum Dragged {
    Tab(Entity<ChatView>, SharedString),
    Chat(ChatRef),
}

/// The border after a child of a split.
struct DraggedBorder {
    split: u64,
    index: usize,
}

/// The title that follows the pointer.
pub struct DragLabel(pub SharedString);

impl Render for DragLabel {
    fn render(&mut self, window: &mut Window, _: &mut Context<Self>) -> impl IntoElement {
        let theme = Theme::of(window.appearance());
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
    /// The chat isn't open any more.
    Closed(Entity<ChatView>),
    /// A chat of the list was dropped on a tile.
    Dropped(ChatRef, TileId, Place),
}

pub struct Tiles {
    layout: Layout<Entity<ChatView>>,
    /// The list of chats, which changes them.
    sidebar: WeakEntity<Sidebar>,
    /// The chat whose menu was opened last. The tooltip of its tab would cover the menu.
    menu: Option<EntityId>,
    /// Where the dragged tab would go.
    target: Option<(TileId, Place)>,
    /// How far the tabs of each tile are scrolled.
    scrolls: HashMap<TileId, ScrollHandle>,
}

impl EventEmitter<TilesEvent> for Tiles {}

impl Tiles {
    pub fn new(layout: Layout<Entity<ChatView>>, sidebar: WeakEntity<Sidebar>) -> Self {
        let mut this = Self { layout, sidebar, menu: None, target: None, scrolls: HashMap::new() };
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

    pub fn layout(&self) -> &Layout<Entity<ChatView>> {
        &self.layout
    }

    pub fn chats(&self) -> Vec<Entity<ChatView>> {
        self.layout.tabs().cloned().collect()
    }

    /// The chat that is shown in the active tile.
    pub fn active(&self) -> Option<&Entity<ChatView>> {
        self.layout.shown()
    }

    /// The chats that are in view, one for each tile.
    pub fn in_view(&self) -> Vec<Entity<ChatView>> {
        self.layout.tiles().into_iter().filter_map(|tile| tile.shown().cloned()).collect()
    }

    /// Shows an open chat, and puts the cursor in it.
    pub fn show(&mut self, chat: &Entity<ChatView>, window: &mut Window, cx: &mut Context<Self>) {
        self.layout.show(chat);
        self.changed(window, cx);
    }

    /// Shows the next tab, or the one before.
    pub fn go(&mut self, is_before: bool, window: &mut Window, cx: &mut Context<Self>) {
        if let Some(chat) = self.layout.neighbor(is_before).cloned() {
            self.show(&chat, window, cx);
        }
    }

    /// Opens a chat in a new tab of the active tile. It takes the place of a new chat that is still empty.
    pub fn open(&mut self, chat: Entity<ChatView>, window: &mut Window, cx: &mut Context<Self>) {
        if !self.active().is_some_and(|active| active.read(cx).is_blank(cx)) {
            self.layout.add(chat);
        } else if let Some(old) = self.layout.replace(chat) {
            cx.emit(TilesEvent::Closed(old));
        }
        self.changed(window, cx);
    }

    pub fn place(
        &mut self,
        chat: Entity<ChatView>,
        tile: TileId,
        place: Place,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.layout.place(chat, tile, place);
        self.changed(window, cx);
    }

    /// Closes a tab, after a question if this ends something that its chat does on the computer.
    pub fn close(&mut self, chat: &Entity<ChatView>, window: &mut Window, cx: &mut Context<Self>) {
        let view = chat.read(cx);
        if !view.is_using_computer() {
            return self.close_now(chat, window, cx);
        }
        let text = ask::what_ends(std::slice::from_ref(view.title()));
        let (this, chat, handle) = (cx.weak_entity(), chat.clone(), window.window_handle());
        ask::confirm("Close this tab?", text, "Close", window, cx, move |cx| {
            let (this, chat) = (this.clone(), chat.clone());
            // The window is still busy with the click.
            cx.defer(move |cx| {
                let close = |_, window: &mut Window, cx: &mut App| {
                    this.update(cx, |this, cx| this.close_now(&chat, window, cx)).ok();
                };
                handle.update(cx, close).ok();
            });
        });
    }

    fn close_now(&mut self, chat: &Entity<ChatView>, window: &mut Window, cx: &mut Context<Self>) {
        // It may be gone since the question.
        if self.chats().contains(chat) {
            self.remove(chat, window, cx);
            cx.emit(TilesEvent::Closed(chat.clone()));
        }
    }

    /// Closes a chat that is gone for good.
    pub fn remove(&mut self, chat: &Entity<ChatView>, window: &mut Window, cx: &mut Context<Self>) {
        self.layout.close(chat);
        self.changed(window, cx);
    }

    fn changed(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.target = None;
        self.reveal_tabs();
        if let Some(chat) = self.layout.shown() {
            chat.update(cx, |chat, cx| chat.focus(window, cx));
        }
        cx.emit(TilesEvent::Changed);
        cx.notify();
    }

    /// A click anywhere in a tile makes it the active one.
    fn activate(&mut self, tile: TileId, cx: &mut Context<Self>) {
        if self.layout.active() != tile {
            self.layout.activate(tile);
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
            Dragged::Tab(chat, _) => self.place(chat.clone(), tile, place, window, cx),
            Dragged::Chat(chat) => cx.emit(TilesEvent::Dropped(chat.clone(), tile, place)),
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

    fn node(&self, node: &Node<Entity<ChatView>>, theme: Theme, cx: &mut Context<Self>) -> AnyElement {
        match node {
            Node::Tile(tile) => self.tile(tile, theme, cx),
            Node::Split(split) => self.split(split, theme, cx),
        }
    }

    fn split(&self, split: &Split<Entity<ChatView>>, theme: Theme, cx: &mut Context<Self>) -> AnyElement {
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
            let child = self.node(child, theme, cx);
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

    fn tile(&self, tile: &Tile<Entity<ChatView>>, theme: Theme, cx: &mut Context<Self>) -> AnyElement {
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
            .children(tile.shown().map(|chat| self.menu_button(chat, theme, cx)));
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
                Some(chat) => body.child(chat.clone()),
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

    /// Opens the menu of the chat that is shown. The tabs scroll, and this stays.
    fn menu_button(
        &self,
        chat: &Entity<ChatView>,
        theme: Theme,
        cx: &Context<Self>,
    ) -> impl IntoElement + use<> {
        let is_new = chat.read(cx).key.is_new();
        // An open menu stays with its id, and must go when another chat is shown.
        let button = Button::new(("chat-menu", chat.entity_id())).ghost().small().icon(IconName::Ellipsis);
        let button = button.tooltip("Archive, rename and more").disabled(is_new);
        let menu = button.dropdown_menu_with_anchor(Anchor::TopRight, chat_menu(chat, &self.sidebar));
        div()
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
            .child(menu)
    }

    fn tab(
        &self,
        tile: &Tile<Entity<ChatView>>,
        index: usize,
        is_active: bool,
        theme: Theme,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let (id, chat) = (tile.id, &tile.tabs[index]);
        let is_shown = tile.active == index;
        let view = chat.read(cx);
        let (title, status, is_new) = (view.title().clone(), view.status(), view.key.is_new());
        let color = theme.tag(profile_hue(&view.key.profile));
        let icon = match status {
            Status::Working => loader(12., theme.accent).into_any_element(),
            Status::Waiting => {
                Icon::new(IconName::Bell).xsmall().text_color(theme.warning).into_any_element()
            }
            Status::Running => terminal_icon().xsmall().text_color(theme.accent).into_any_element(),
            Status::Idle => profile_dot(color).into_any_element(),
        };
        let (shown, middle, closed, menu) = (chat.clone(), chat.clone(), chat.clone(), chat.entity_id());
        div()
            .id(("tab", chat.entity_id()))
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
            .on_drag(Dragged::Tab(chat.clone(), title.clone()), |dragged, _, _, cx| {
                let title = match dragged {
                    Dragged::Tab(_, title) => title.clone(),
                    Dragged::Chat(chat) => chat.title.clone(),
                };
                cx.new(|_| DragLabel(title))
            })
            .when(self.menu != Some(chat.entity_id()), |tab| tab.tooltip(title_tooltip(title.clone())))
            .on_mouse_down(
                MouseButton::Right,
                cx.listener(move |this, _, _, cx| {
                    this.menu = Some(menu);
                    cx.notify();
                }),
            )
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
            .when(view.has_computer(), |tab| {
                tab.child(beside_text().child(monitor_icon().xsmall().text_color(theme.warning)))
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
            .map(|tab| match is_new {
                // Hermes doesn't have it yet.
                true => tab.into_any_element(),
                false => tab.context_menu(chat_menu(chat, &self.sidebar)).into_any_element(),
            })
    }
}

/// The line between the bar and the chat. A border would take space, and push up what is in the bar.
fn line_below(theme: Theme) -> Div {
    div().absolute().bottom_0().left_0().w_full().h(px(1.)).bg(theme.border)
}

/// The menu that a chat has in the list too.
fn chat_menu(
    chat: &Entity<ChatView>,
    sidebar: &WeakEntity<Sidebar>,
) -> impl Fn(PopupMenu, &mut Window, &mut Context<PopupMenu>) -> PopupMenu + 'static + use<> {
    let (chat, sidebar) = (chat.clone(), sidebar.clone());
    move |menu, window, cx| {
        let view = chat.read(cx);
        let (named, status) = (ChatRef { key: view.key.clone(), title: view.title().clone() }, view.status());
        add_chat_menu(menu, &sidebar, &named, status, window, cx)
    }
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
        let theme = Theme::of(window.appearance());
        let content = self.node(&self.layout.root, theme, cx);
        div().size_full().child(content)
    }
}
