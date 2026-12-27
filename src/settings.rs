//! The settings, a page of its own with a menu and a page for each thing that it is about.

mod appearance;
mod chats;
mod computer;
pub mod defaults;
mod machines;
mod opened;

pub use self::machines::MachineState;
use self::{appearance::Appearance, defaults::Defaults, machines::Form, opened::Opened};
use crate::{
    api::Session,
    cleanup::Cleanup,
    config::Machine,
    page,
    preferences::Preferences,
    sidebar::ROW_HEIGHT,
    theme::{Theme, chats_icon, icon_slot, machines_icon, monitor_icon},
};
use gpui::{
    Context, Div, Entity, EventEmitter, FontWeight, ScrollHandle, SharedString, Window, div, prelude::*, rems,
};
use gpui_kit::component::{
    Icon, IconName, IndexPath, Selectable, Sizable,
    button::{Button, ButtonVariants},
    searchable_list::{SearchableListItem, SearchableVec},
    select::{SelectEvent, SelectState},
};

/// The menu, the space beside it, and the most that a page takes, in rems.
const MENU: f32 = 11.;
const GAP: f32 = 1.5;
const PAGE: f32 = 40.;

/// Below this width of all, the menu is above the page.
const NARROW: f32 = 45. - page::SIDE * 2.;

/// Longer lists can be searched.
const MAX_WITHOUT_SEARCH: usize = 15;

/// A page of the settings, in the order of the menu.
#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub enum Page {
    #[default]
    Machines,
    Chats,
    Appearance,
    Computer,
}

impl Page {
    const ALL: [Self; 4] = [Self::Machines, Self::Chats, Self::Appearance, Self::Computer];

    fn name(self) -> &'static str {
        match self {
            Self::Machines => "Machines",
            Self::Chats => "Chats",
            Self::Appearance => "Appearance",
            Self::Computer => "This computer",
        }
    }

    fn icon(self) -> Icon {
        match self {
            Self::Machines => machines_icon(),
            Self::Chats => chats_icon(),
            Self::Appearance => Icon::new(IconName::Palette),
            Self::Computer => monitor_icon(),
        }
    }
}

pub enum SettingsEvent {
    /// The password is in the keyring already.
    Saved {
        machine: Machine,
        session: Session,
    },
    /// The user wants to remove a machine, and has to be asked first.
    Remove(Machine),
    /// The machine with this id.
    Removed(SharedString),
    /// The user chose whether Hermes gets to know this computer.
    ComputerSwitched,
    /// The user went to another page.
    Turned(Page),
    Closed,
}

/// It keeps what was begun on all pages while another one is shown.
pub struct SettingsView {
    page: Page,
    /// How far each page is scrolled.
    scrolls: [ScrollHandle; Page::ALL.len()],
    machines: Vec<(Machine, MachineState)>,
    problem: Option<SharedString>,
    /// Changes can't be saved.
    is_locked: bool,
    /// A Hermes that is connected has an inbox.
    has_inbox: bool,
    form: Option<Form>,
    defaults: Entity<Defaults>,
    cleanup: Entity<Cleanup>,
    /// The page of the chats was shown, so the models are needed from here on.
    needs_models: bool,
    /// These read fonts and files, so they are missing until their page is shown.
    appearance: Option<Entity<Appearance>>,
    opened: Option<Entity<Opened>>,
}

/// A list that can be searched.
type Choices<T> = SelectState<SearchableVec<T>>;

impl EventEmitter<SettingsEvent> for SettingsView {}

impl SettingsView {
    pub fn new(
        page: Page,
        is_first_machine: bool,
        defaults: Entity<Defaults>,
        cleanup: Entity<Cleanup>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Self {
        let mut this = Self {
            page,
            scrolls: Default::default(),
            machines: Vec::new(),
            problem: None,
            is_locked: false,
            has_inbox: false,
            form: None,
            defaults,
            cleanup,
            needs_models: false,
            appearance: None,
            opened: None,
        };
        this.prepare(window, cx);
        if is_first_machine {
            this.edit(None, window, cx);
        }
        this
    }

    pub fn set_has_inbox(&mut self, has_inbox: bool, cx: &mut Context<Self>) {
        self.has_inbox = has_inbox;
        cx.notify();
    }

    pub fn set_machines(
        &mut self,
        machines: Vec<(Machine, MachineState)>,
        problem: Option<SharedString>,
        is_locked: bool,
        cx: &mut Context<Self>,
    ) {
        self.machines = machines;
        self.problem = problem;
        self.is_locked = is_locked;
        cx.notify();
    }

    /// Whether Hermes has to be asked for its models.
    pub fn needs_models(&self) -> bool {
        self.needs_models
    }

    /// Without a machine, nothing else can be set.
    fn page(&self) -> Page {
        if self.machines.is_empty() { Page::Machines } else { self.page }
    }

    fn turn(&mut self, page: Page, window: &mut Window, cx: &mut Context<Self>) {
        if self.page == page {
            return;
        }
        self.page = page;
        self.prepare(window, cx);
        cx.emit(SettingsEvent::Turned(page));
        cx.notify();
    }

    /// Begins the work that the page needs, once for as long as the settings are open.
    fn prepare(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        match self.page {
            Page::Machines => {}
            Page::Chats => {
                self.needs_models = true;
                self.cleanup.update(cx, |cleanup, cx| cleanup.show(window, cx));
            }
            Page::Appearance => {
                self.appearance.get_or_insert_with(|| cx.new(|cx| Appearance::new(window, cx)));
            }
            Page::Computer => {
                self.opened.get_or_insert_with(|| cx.new(|cx| Opened::new(window, cx)));
            }
        }
    }

    fn menu(&self, is_wide: bool, theme: Theme, cx: &mut Context<Self>) -> Div {
        let item = |(index, page): (usize, Page)| {
            let is_open = self.page == page;
            let icon = page.icon().small().text_color(if is_open { theme.text } else { theme.muted });
            let name = div().min_w_0().truncate().text_sm().text_color(theme.text).child(page.name());
            let content = div().w_full().min_w_0().flex().items_center().gap_2();
            Button::new(("settings-page", index))
                .ghost()
                .h(ROW_HEIGHT)
                .max_w_full()
                .when(is_wide, |it| it.w_full())
                .px_2()
                .selected(is_open)
                .aria_selected(is_open)
                .accessibility_label(page.name())
                .when(is_open, |it| it.bg(theme.accent.opacity(0.14)))
                .on_click(cx.listener(move |this, _, window, cx| this.turn(page, window, cx)))
                .child(content.child(icon_slot().child(icon)).child(name))
        };
        let items = Page::ALL.into_iter().enumerate().map(item);
        let menu = div().flex().gap_1();
        match is_wide {
            true => menu.flex_none().flex_col().w(rems(MENU)).children(items),
            false => menu.flex_wrap().children(items),
        }
    }

    fn content(&self, theme: Theme, cx: &mut Context<Self>) -> Div {
        let page = div().flex_1().min_w_0().flex().flex_col();
        match self.page() {
            Page::Machines => page.gap_4().children(self.machines_page(theme, cx)),
            Page::Chats => page
                .gap_8()
                .child(chats::steps(theme, cx))
                .child(self.defaults.clone())
                .child(self.cleanup.clone()),
            Page::Appearance => page.children(self.appearance.clone()),
            Page::Computer => page
                .gap_8()
                .children(computer::access(theme, cx))
                .children(self.has_inbox.then(|| computer::notifications(theme, cx)))
                .children(self.opened.clone()),
        }
    }
}

impl Render for SettingsView {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let theme = Theme::of(cx);
        let has_menu = !self.machines.is_empty();
        let most = if has_menu { MENU + GAP + PAGE } else { PAGE };
        let is_wide = page::width(most, window) >= NARROW;
        let is_beside = has_menu && is_wide;
        let close = has_menu.then(|| {
            Button::new("close-settings")
                .ghost()
                .small()
                .icon(IconName::Close)
                .tooltip("Close the settings")
                .on_click(cx.listener(|_, _, _, cx| cx.emit(SettingsEvent::Closed)))
        });
        let name = div().flex_1().font_weight(FontWeight::SEMIBOLD).child("Settings");
        // Everything is in a line like this, so that it has the same edges.
        let line = || div().w_full().max_w(rems(most)).mx_auto().flex().gap(rems(GAP));
        let beside_menu = || line().children(is_beside.then(|| div().flex_none().w(rems(MENU))));
        let menu = has_menu.then(|| {
            let menu = line().child(self.menu(is_wide, theme, cx));
            let place = div().px(rems(page::SIDE)).pt_4();
            match is_wide {
                true => place.absolute().top_0().left_0().right_0().child(menu),
                false => place.flex_none().child(menu),
            }
        });
        let page = self.page();
        let title = div().flex_1().min_w_0().h(ROW_HEIGHT).flex().items_center();
        let title = title.text_xl().font_weight(FontWeight::SEMIBOLD).child(page.name());
        // It takes the whole width, so that the wheel works everywhere.
        let content = div()
            .id(("settings", page as usize))
            .flex_1()
            .min_h_0()
            .overflow_y_scroll()
            .track_scroll(&self.scrolls[page as usize])
            .child(div().px(rems(page::SIDE)).pb_5().child(beside_menu().child(self.content(theme, cx))));
        div()
            .size_full()
            .flex()
            .flex_col()
            .bg(theme.background)
            .child(page::bar(div().child(name).children(close), most, theme))
            .child(
                div()
                    .relative()
                    .flex_1()
                    .min_h_0()
                    .flex()
                    .flex_col()
                    // It comes first, also for Tab.
                    .children(menu)
                    .child(
                        div()
                            .flex_none()
                            .px(rems(page::SIDE))
                            .pt_4()
                            .pb_3()
                            .child(beside_menu().child(title)),
                    )
                    .child(content),
            )
    }
}

/// The start of a part of the page.
pub fn section(title: &'static str, about: Option<&str>, theme: Theme) -> Div {
    let title = div().font_weight(FontWeight::SEMIBOLD).child(title);
    let about = about.map(|about| div().text_color(theme.muted).child(about.to_owned()));
    div().flex().flex_col().gap_1().child(title).children(about)
}

/// Something that the user can choose, with what it means below its name.
pub fn choice(name: &'static str, about: impl IntoElement, control: impl IntoElement, theme: Theme) -> Div {
    let about = div().text_xs().text_color(theme.muted).child(about);
    // In a narrow window, the control goes below the text.
    let text = div().flex_1().min_w(rems(10.)).flex().flex_col().gap_1().child(name).child(about);
    div().flex().flex_wrap().items_center().gap_x_4().gap_y_2().child(text).child(control)
}

/// A list to choose from. What the user picks counts at once.
fn choices<T: SearchableListItem + 'static, V: 'static>(
    all: Vec<T>,
    current: &T::Value,
    window: &mut Window,
    cx: &mut Context<V>,
    choose: fn(&mut Preferences, T::Value),
) -> Entity<Choices<T>> {
    // The user may have removed a font since, and then has the default, which comes first.
    let is_known = all.iter().any(|it| it.value() == current);
    let has_search = all.len() > MAX_WITHOUT_SEARCH;
    let list = cx.new(|cx| {
        let mut list = SelectState::new(SearchableVec::new(all), None, window, cx).searchable(has_search);
        list.set_selected_index(Some(IndexPath::default()), window, cx);
        if is_known {
            list.set_selected_value(current, window, cx);
        }
        list
    });
    cx.subscribe(&list, move |_, _, SelectEvent::Confirm(picked), cx| {
        if let Some(picked) = picked.clone() {
            Preferences::change(cx, |it| choose(it, picked));
            cx.notify();
        }
    })
    .detach();
    list
}

/// A box with a part of a page.
pub fn card(theme: Theme) -> Div {
    div().p_4().rounded_md().border_1().border_color(theme.border).bg(theme.panel)
}
