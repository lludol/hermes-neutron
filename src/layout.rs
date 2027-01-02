//! How tiles and their tabs are arranged. It knows nothing of the UI, so a tab can be of any type.

use gpui::Axis;
use serde::{Deserialize, Serialize};

pub type TileId = u64;

/// Tiles side by side or on top of each other, in splits that can hold more splits. There is always at
/// least one tile, and only a tile that is alone can be empty.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct Layout<T> {
    pub root: Node<T>,
    active: TileId,
    next_id: u64,
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub enum Node<T> {
    Tile(Tile<T>),
    Split(Split<T>),
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct Tile<T> {
    pub id: TileId,
    pub tabs: Vec<T>,
    /// The index of the tab that is shown.
    pub active: usize,
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct Split<T> {
    pub id: u64,
    pub axis: Axis,
    /// The shares of the room are above zero, and add up to one.
    pub children: Vec<(f32, Node<T>)>,
}

#[derive(Clone, Copy, Debug, PartialEq)]
pub enum Side {
    Left,
    Right,
    Top,
    Bottom,
}

/// Where a tab goes in a tile.
#[derive(Clone, Copy, Debug, PartialEq)]
pub enum Place {
    /// Before the tab at this index, or else at the end.
    Tab(usize),
    /// In a new tile on this side.
    Side(Side),
}

impl<T> Tile<T> {
    pub fn shown(&self) -> Option<&T> {
        self.tabs.get(self.active)
    }

    fn insert(&mut self, index: usize, tab: T) {
        let index = index.min(self.tabs.len());
        self.tabs.insert(index, tab);
        self.active = index;
    }

    fn remove(&mut self, index: usize) -> T {
        let tab = self.tabs.remove(index);
        if index < self.active || self.active == self.tabs.len() {
            self.active = self.active.saturating_sub(1);
        }
        tab
    }
}

impl<T> Node<T> {
    fn collect<'a>(&'a self, tiles: &mut Vec<&'a Tile<T>>) {
        match self {
            Node::Tile(tile) => tiles.push(tile),
            Node::Split(split) => split.children.iter().for_each(|(_, child)| child.collect(tiles)),
        }
    }

    fn tile_mut(&mut self, id: TileId) -> Option<&mut Tile<T>> {
        match self {
            Node::Tile(tile) => (tile.id == id).then_some(tile),
            Node::Split(split) => split.children.iter_mut().find_map(|(_, child)| child.tile_mut(id)),
        }
    }

    /// The parts of the whole width that a tile and its row have. A tile without others beside it is its own row.
    fn widths(&self, id: TileId) -> Option<(f32, f32)> {
        let split = match self {
            Node::Tile(tile) => return (tile.id == id).then_some((1., 1.)),
            Node::Split(split) => split,
        };
        split.children.iter().find_map(|(share, child)| {
            let (tile, row) = child.widths(id)?;
            Some(match (split.axis, child) {
                (Axis::Vertical, _) => (tile, row),
                (Axis::Horizontal, Node::Tile(_)) => (*share, 1.),
                (Axis::Horizontal, Node::Split(_)) => (share * tile, share * row),
            })
        })
    }

    /// The split that a tile is a part of.
    fn row_mut(&mut self, id: TileId) -> Option<&mut Split<T>> {
        let Node::Split(split) = self else { return None };
        if split.children.iter().any(|(_, child)| matches!(child, Node::Tile(tile) if tile.id == id)) {
            return Some(split);
        }
        split.children.iter_mut().find_map(|(_, child)| child.row_mut(id))
    }

    fn split_mut(&mut self, id: u64) -> Option<&mut Split<T>> {
        let Node::Split(split) = self else { return None };
        if split.id == id {
            return Some(split);
        }
        split.children.iter_mut().find_map(|(_, child)| child.split_mut(id))
    }

    /// Puts `new` next to a tile, whose room they share.
    fn split_tile(&mut self, id: TileId, side: Side, split_id: u64, new: &mut Option<Tile<T>>) {
        match self {
            Node::Tile(tile) if tile.id == id => {
                let Some(new) = new.take() else { return };
                let axis = match side {
                    Side::Left | Side::Right => Axis::Horizontal,
                    Side::Top | Side::Bottom => Axis::Vertical,
                };
                let empty = Node::Split(Split { id: split_id, axis, children: Vec::new() });
                let old = std::mem::replace(self, empty);
                let mut children = vec![(0.5, old), (0.5, Node::Tile(new))];
                if matches!(side, Side::Left | Side::Top) {
                    children.reverse();
                }
                *self = Node::Split(Split { id: split_id, axis, children });
            }
            Node::Tile(_) => {}
            Node::Split(split) => {
                split.children.iter_mut().for_each(|(_, child)| child.split_tile(id, side, split_id, new));
            }
        }
    }

    /// Removes empty tiles, splits with a single child, and splits in a split along the same axis.
    fn tidy(self) -> Option<Self> {
        let Node::Split(split) = self else {
            return match self {
                Node::Tile(tile) if tile.tabs.is_empty() => None,
                tile => Some(tile),
            };
        };
        let mut children = Vec::new();
        for (share, child) in split.children {
            let share = if share.is_finite() && share > 0. { share } else { 1. };
            match child.tidy() {
                None => {}
                Some(Node::Split(inner)) if inner.axis == split.axis => {
                    children.extend(inner.children.into_iter().map(|(part, node)| (share * part, node)));
                }
                Some(child) => children.push((share, child)),
            }
        }
        if children.len() < 2 {
            return children.pop().map(|(_, child)| child);
        }
        let total: f32 = children.iter().map(|(share, _)| share).sum();
        children.iter_mut().for_each(|(share, _)| *share /= total);
        Some(Node::Split(Split { children, ..split }))
    }

    fn filter_map<U>(self, next_id: &mut u64, map: &mut impl FnMut(T) -> Option<U>) -> Node<U> {
        *next_id += 1;
        let id = *next_id;
        match self {
            Node::Tile(tile) => {
                let mut active = 0;
                let mut tabs = Vec::new();
                for (index, tab) in tile.tabs.into_iter().enumerate() {
                    if let Some(tab) = map(tab) {
                        if index <= tile.active {
                            active = tabs.len();
                        }
                        tabs.push(tab);
                    }
                }
                Node::Tile(Tile { id, tabs, active })
            }
            Node::Split(split) => {
                let children = split.children.into_iter();
                let children =
                    children.map(|(share, child)| (share, child.filter_map(next_id, map))).collect();
                Node::Split(Split { id, axis: split.axis, children })
            }
        }
    }
}

impl<T> Default for Layout<T> {
    fn default() -> Self {
        let tile = Tile { id: 1, tabs: Vec::new(), active: 0 };
        Self { root: Node::Tile(tile), active: 1, next_id: 1 }
    }
}

impl<T: PartialEq> Layout<T> {
    /// From the left to the right, and from the top to the bottom.
    pub fn tiles(&self) -> Vec<&Tile<T>> {
        let mut tiles = Vec::new();
        self.root.collect(&mut tiles);
        tiles
    }

    pub fn tabs(&self) -> impl Iterator<Item = &T> {
        self.tiles().into_iter().flat_map(|tile| &tile.tabs)
    }

    pub fn active(&self) -> TileId {
        self.active
    }

    pub fn tile(&self, id: TileId) -> Option<&Tile<T>> {
        self.tiles().into_iter().find(|tile| tile.id == id)
    }

    /// The tab that is shown in the active tile.
    pub fn shown(&self) -> Option<&T> {
        self.tile(self.active)?.shown()
    }

    pub fn tile_of(&self, tab: &T) -> Option<TileId> {
        self.position(tab).map(|(tile, _)| tile)
    }

    /// The parts of the whole width that a tile and its row have.
    pub fn widths(&self, tile: TileId) -> (f32, f32) {
        self.root.widths(tile).unwrap_or((1., 1.))
    }

    fn position(&self, tab: &T) -> Option<(TileId, usize)> {
        self.tiles().into_iter().find_map(|tile| Some((tile.id, tile.tabs.iter().position(|it| it == tab)?)))
    }

    /// The tab after the one that is shown in the active tile, or before it. It goes through all tiles, and
    /// from the last tab to the first.
    pub fn neighbor(&self, is_before: bool) -> Option<&T> {
        let tabs: Vec<_> = self.tabs().collect();
        let (tile, index) = self.position(self.shown()?)?;
        let before = self.tiles().into_iter().take_while(|it| it.id != tile).map(|it| it.tabs.len());
        let index = before.sum::<usize>() + index;
        let step = if is_before { tabs.len() - 1 } else { 1 };
        tabs.get((index + step) % tabs.len()).copied()
    }

    pub fn activate(&mut self, tile: TileId) {
        if self.tile(tile).is_some() {
            self.active = tile;
        }
    }

    /// Shows a tab, and makes its tile the active one.
    pub fn show(&mut self, tab: &T) {
        if let Some((id, index)) = self.position(tab)
            && let Some(tile) = self.root.tile_mut(id)
        {
            tile.active = index;
            self.active = id;
        }
    }

    /// Opens a tab after the one that is shown in the active tile.
    pub fn add(&mut self, tab: T) {
        if let Some(tile) = self.root.tile_mut(self.active) {
            tile.insert(tile.active + 1, tab);
        }
    }

    /// The same, but what is shown stays so.
    pub fn add_behind(&mut self, tab: T) {
        if let Some(tile) = self.root.tile_mut(self.active) {
            let shown = tile.active;
            let is_empty = tile.tabs.is_empty();
            tile.insert(shown + 1, tab);
            tile.active = if is_empty { 0 } else { shown };
        }
    }

    /// Opens a tab in the place of the one that is shown in the active tile, and returns that one.
    pub fn replace(&mut self, tab: T) -> Option<T> {
        let tile = self.root.tile_mut(self.active)?;
        match tile.tabs.get_mut(tile.active) {
            Some(shown) => Some(std::mem::replace(shown, tab)),
            None => {
                tile.insert(0, tab);
                None
            }
        }
    }

    /// Puts a tab in the place of another one, wherever that is, and leaves alone what is shown.
    pub fn swap(&mut self, old: &T, new: T) {
        if let Some((id, index)) = self.position(old)
            && let Some(tab) = self.root.tile_mut(id).and_then(|tile| tile.tabs.get_mut(index))
        {
            *tab = new;
        }
    }

    /// Puts a tab in a place, from where it is now if it is open, and shows it.
    pub fn place(&mut self, tab: T, target: TileId, place: Place) {
        let source = self.position(&tab);
        let Some(tile) = self.root.tile_mut(target) else { return };
        match place {
            Place::Tab(index) => match source {
                Some((source, from)) if source == target => {
                    let tab = tile.remove(from);
                    tile.insert(if from < index { index - 1 } else { index }, tab);
                }
                _ => tile.insert(index, tab),
            },
            Place::Side(side) => {
                let is_alone = tile.tabs.len() < 2 && source.is_none_or(|(source, _)| source == target);
                if tile.tabs.is_empty() {
                    tile.insert(0, tab);
                } else if !(is_alone && source.is_some()) {
                    let (id, split_id) = (self.next_id + 1, self.next_id + 2);
                    self.next_id += 2;
                    let mut new = Some(Tile { id, tabs: vec![tab], active: 0 });
                    self.root.split_tile(target, side, split_id, &mut new);
                    // The new split can be inside one along the same axis.
                    self.tidy();
                    self.active = id;
                    if let Some((source, from)) = source {
                        self.remove(source, from);
                    }
                    return;
                }
            }
        }
        self.active = target;
        if let Some((source, from)) = source.filter(|(source, _)| *source != target) {
            self.remove(source, from);
        }
    }

    /// Opens a tab in a new tile at the right of the active one, which gets this share of the row. All others in the row
    /// make space for it by the same part, so closing it leaves them as they were.
    pub fn add_beside(&mut self, tab: T, share: f32) {
        let old = self.active;
        self.place(tab, old, Place::Side(Side::Right));
        let new = self.active;
        let Some(row) = self.root.row_mut(new).filter(|_| new != old) else { return };
        let is_new = |node: &Node<T>| matches!(node, Node::Tile(tile) if tile.id == new);
        let Some(index) = row.children.iter().position(|(_, child)| is_new(child)).filter(|it| *it > 0)
        else {
            return;
        };
        // It took its space from the old one alone.
        row.children[index - 1].0 += row.children[index].0;
        row.children.iter_mut().for_each(|(it, _)| *it *= 1. - share);
        row.children[index].0 = share;
    }

    pub fn close(&mut self, tab: &T) {
        if let Some((tile, index)) = self.position(tab) {
            self.remove(tile, index);
        }
    }

    fn remove(&mut self, id: TileId, index: usize) {
        let Some(tile) = self.root.tile_mut(id) else { return };
        tile.remove(index);
        if !tile.tabs.is_empty() {
            return;
        }
        let ids: Vec<_> = self.tiles().iter().map(|tile| tile.id).collect();
        if ids.len() < 2 {
            return;
        }
        if self.active == id {
            let index = ids.iter().position(|it| *it == id).unwrap_or(0);
            self.active = if index > 0 { ids[index - 1] } else { ids[1] };
        }
        self.tidy();
    }

    /// Moves the border after the child at `index` to a position between zero and one along the split.
    /// Both sides keep the share `min`.
    pub fn resize(&mut self, split: u64, index: usize, position: f32, min: f32) {
        let Some(split) = self.root.split_mut(split) else { return };
        let Some([first, second]) = split.children.get(index..index + 2) else { return };
        let both = first.0 + second.0;
        if both < 2. * min {
            return;
        }
        let start: f32 = split.children[..index].iter().map(|(share, _)| share).sum();
        let share = (position - start).clamp(min, both - min);
        split.children[index].0 = share;
        split.children[index + 1].0 = both - share;
    }

    /// The same layout with other tabs, without those that `map` drops. This also repairs what a file
    /// can get wrong.
    pub fn filter_map<U: PartialEq>(self, mut map: impl FnMut(T) -> Option<U>) -> Layout<U> {
        // Tiles get new ids, so the active one is found again by its order.
        let active = self.tiles().iter().position(|tile| tile.id == self.active).unwrap_or(0);
        let mut next_id = 0;
        let root = self.root.filter_map(&mut next_id, &mut map);
        let mut layout = Layout { root, active: 0, next_id };
        let id = layout.tiles().get(active).map(|tile| tile.id);
        layout.tidy();
        let first = layout.tiles().first().map_or(0, |tile| tile.id);
        layout.active = id.filter(|id| layout.tile(*id).is_some()).unwrap_or(first);
        layout
    }

    fn tidy(&mut self) {
        let empty = Node::Split(Split { id: 0, axis: Axis::Horizontal, children: Vec::new() });
        self.root = std::mem::replace(&mut self.root, empty).tidy().unwrap_or_else(|| {
            self.next_id += 1;
            Node::Tile(Tile { id: self.next_id, tabs: Vec::new(), active: 0 })
        });
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// `a*b` for tabs with `a` shown, `[…|…]` for a row, `[…/…]` for a column, and `!` after the active
    /// tile.
    fn draw(layout: &Layout<char>) -> String {
        fn text(node: &Node<char>, active: TileId) -> String {
            match node {
                Node::Tile(tile) => {
                    let mut tabs: String = tile.tabs.iter().collect();
                    if tile.tabs.len() > 1 {
                        tabs.insert(tile.active + 1, '*');
                    }
                    tabs + if tile.id == active { "!" } else { "" }
                }
                Node::Split(split) => {
                    let parts: Vec<_> = split.children.iter().map(|(_, child)| text(child, active)).collect();
                    format!("[{}]", parts.join(if split.axis == Axis::Horizontal { "|" } else { "/" }))
                }
            }
        }
        text(&layout.root, layout.active)
    }

    fn tile_of(layout: &Layout<char>, tab: char) -> TileId {
        layout.position(&tab).unwrap().0
    }

    /// Puts a tab next to, or before, another one.
    fn put(layout: &mut Layout<char>, tab: char, place: Place, at: char) {
        let tile = tile_of(layout, at);
        layout.place(tab, tile, place);
    }

    fn row(tabs: &str) -> Layout<char> {
        let mut layout = Layout::default();
        let mut last = None;
        for tab in tabs.chars() {
            match last {
                None => layout.add(tab),
                Some(last) => put(&mut layout, tab, Place::Side(Side::Right), last),
            }
            last = Some(tab);
        }
        layout
    }

    #[test]
    fn a_tab_behind_does_not_take_the_place_of_another() {
        let mut layout = Layout::default();
        layout.add_behind('a');
        assert_eq!(layout.shown(), Some(&'a'));
        layout.add('c');
        layout.show(&'a');
        layout.add_behind('b');
        assert_eq!((layout.shown(), layout.tabs().collect::<String>()), (Some(&'a'), "abc".to_owned()));
    }

    #[test]
    fn a_tab_takes_the_place_of_another_one() {
        let mut layout = row("ab");
        layout.add('c');
        layout.show(&'a');
        layout.swap(&'b', 'x');
        assert_eq!(draw(&layout), "[a!|xc*]");
        layout.swap(&'a', 'y');
        layout.swap(&'z', 'w');
        assert_eq!(draw(&layout), "[y!|xc*]");
    }

    #[test]
    fn opens_and_closes_tabs() {
        let mut layout = Layout::default();
        assert_eq!(layout.replace('a'), None);
        assert_eq!(layout.replace('b'), Some('a'));
        layout.add('c');
        layout.show(&'b');
        layout.add('d');
        assert_eq!(draw(&layout), "bd*c!");
        layout.close(&'d');
        assert_eq!(draw(&layout), "bc*!");
        layout.close(&'c');
        layout.close(&'b');
        assert_eq!((draw(&layout), layout.shown()), ("!".into(), None));
        layout.add('e');
        assert_eq!(draw(&layout), "e!");
    }

    #[test]
    fn splits_and_joins() {
        let mut layout = row("ab");
        assert_eq!(draw(&layout), "[a|b!]");
        put(&mut layout, 'c', Place::Side(Side::Top), 'a');
        put(&mut layout, 'd', Place::Side(Side::Left), 'b');
        assert_eq!(draw(&layout), "[[c/a]|d!|b]");
        layout.close(&'d');
        assert_eq!(draw(&layout), "[[c/a!]|b]");
        layout.close(&'b');
        assert_eq!(draw(&layout), "[c/a!]");
        layout.close(&'c');
        assert_eq!(draw(&layout), "a!");
    }

    #[test]
    fn shares_add_up() {
        let mut layout = row("abc");
        layout.close(&'a');
        put(&mut layout, 'd', Place::Side(Side::Bottom), 'b');
        put(&mut layout, 'e', Place::Side(Side::Right), 'c');
        let Node::Split(split) = &layout.root else { panic!() };
        assert_eq!(split.children.len(), 3);
        assert!((split.children.iter().map(|it| it.0).sum::<f32>() - 1.).abs() < 1e-5);
    }

    #[test]
    fn moves_tabs() {
        let mut layout = Layout::default();
        "abc".chars().for_each(|tab| layout.add(tab));
        put(&mut layout, 'a', Place::Tab(2), 'a');
        assert_eq!(draw(&layout), "ba*c!");
        put(&mut layout, 'c', Place::Tab(0), 'a');
        assert_eq!(draw(&layout), "c*ba!");
        put(&mut layout, 'b', Place::Side(Side::Right), 'c');
        assert_eq!(draw(&layout), "[c*a|b!]");
        put(&mut layout, 'b', Place::Tab(9), 'a');
        assert_eq!(draw(&layout), "cab*!");
        // A tab that is alone in its tile can't be split from it.
        let mut alone = row("ab");
        put(&mut alone, 'a', Place::Side(Side::Top), 'a');
        assert_eq!(draw(&alone), "[a!|b]");
        put(&mut alone, 'a', Place::Side(Side::Bottom), 'b');
        assert_eq!(draw(&alone), "[b/a!]");
    }

    #[test]
    fn goes_through_all_tabs() {
        let mut layout = row("abc");
        layout.show(&'b');
        layout.add('d');
        assert_eq!(draw(&layout), "[a|bd*!|c]");
        let mut visited = String::new();
        for is_before in [false, false, false, true, true] {
            let next = *layout.neighbor(is_before).unwrap();
            layout.show(&next);
            visited.push(next);
        }
        assert_eq!(visited, "cabac");
        assert_eq!(Layout::<char>::default().neighbor(false), None);
    }

    #[test]
    fn borders_move_within_limits() {
        let mut layout = row("ab");
        let Node::Split(Split { id, .. }) = layout.root else { panic!() };
        let share = |layout: &Layout<char>| match &layout.root {
            Node::Split(split) => split.children[0].0,
            _ => panic!(),
        };
        layout.resize(id, 0, 0.7, 0.1);
        assert!((share(&layout) - 0.7).abs() < 1e-5);
        layout.resize(id, 0, 2., 0.1);
        assert!((share(&layout) - 0.9).abs() < 1e-5);
        layout.resize(id, 0, 0.5, 0.6);
        layout.resize(id, 1, 0.5, 0.1);
        assert!((share(&layout) - 0.9).abs() < 1e-5);
    }

    fn shares(layout: &Layout<char>) -> Vec<f32> {
        let Node::Split(split) = &layout.root else { return vec![1.] };
        split.children.iter().map(|it| (it.0 * 100.).round() / 100.).collect()
    }

    #[test]
    fn what_opens_again_has_its_width_and_moves_no_other_border() {
        let mut layout = row("abc");
        let Node::Split(Split { id, .. }) = layout.root else { panic!() };
        layout.resize(id, 0, 0.2, 0.1);
        layout.close(&'c');
        let before = shares(&layout);
        layout.show(&'a');
        for _ in 0..3 {
            layout.add_beside('p', 0.4);
            assert_eq!(draw(&layout), "[a|p!|b]");
            assert_eq!(shares(&layout)[1], 0.4);
            layout.close(&'p');
            assert_eq!((draw(&layout), shares(&layout)), ("[a!|b]".into(), before.clone()));
        }
        // An only tab gets a row of its own.
        let mut layout = row("a");
        layout.add_beside('p', 0.7);
        assert_eq!((draw(&layout), shares(&layout)), ("[a|p!]".into(), vec![0.3, 0.7]));
    }

    #[test]
    fn knows_how_wide_a_tile_is() {
        let mut layout = row("ab");
        let widths = |layout: &Layout<char>, tab| layout.widths(tile_of(layout, tab));
        assert_eq!((widths(&row("a"), 'a'), widths(&layout, 'a')), ((1., 1.), (0.5, 1.)));
        // One below the other has all of the width, and a row in a column has the one of the column.
        put(&mut layout, 'c', Place::Side(Side::Bottom), 'b');
        assert_eq!(widths(&layout, 'c'), (0.5, 0.5));
        put(&mut layout, 'd', Place::Side(Side::Right), 'c');
        assert_eq!(draw(&layout), "[a|[b/[c|d!]]]");
        assert_eq!((widths(&layout, 'd'), widths(&layout, 'b')), ((0.25, 0.5), (0.5, 0.5)));
    }

    #[test]
    fn keeps_what_can_be_restored() {
        let mut layout = row("abc");
        layout.show(&'b');
        layout.add('d');
        let text = serde_json::to_string(&layout).unwrap();
        let read = || serde_json::from_str::<Layout<char>>(&text).unwrap();
        assert_eq!(draw(&read().filter_map(Some)), "[a|bd*!|c]");
        assert_eq!(draw(&read().filter_map(|tab| (tab != 'd').then_some(tab))), "[a|b!|c]");
        assert_eq!(draw(&read().filter_map(|tab| (tab == 'c').then_some(tab))), "c!");
        assert_eq!(draw(&read().filter_map(|_| None::<char>)), "!");
        // A file that was edited by hand.
        let wrong = text.replace("\"active\":1", "\"active\":70").replace("0.5", "-3.0");
        let layout = serde_json::from_str::<Layout<char>>(&wrong).unwrap().filter_map(Some);
        assert!(layout.tiles().iter().all(|tile| tile.shown().is_some()));
        assert!(layout.shown().is_some());
    }
}
