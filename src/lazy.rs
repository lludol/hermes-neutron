//! A column that only lays out the blocks in view, for replies that are much taller than the window.

use crate::drawings;
use gpui::{
    AnyElement, App, AvailableSpace, Bounds, Display, Element, ElementId, FlexDirection, GlobalElementId,
    InspectorElementId, LayoutId, Pixels, Style, Window, point, px, relative, size,
};
use std::{cell::RefCell, ops::Range, rc::Rc};

/// What a column knows about its blocks from the frames before.
#[derive(Default)]
pub struct Heights {
    /// The width that the heights are for. It is missing until two frames in a row had the same one, so
    /// that all blocks are laid out while the user changes the width.
    width: Option<Pixels>,
    last_width: Option<Pixels>,
    heights: Vec<Option<Pixels>>,
}

impl Heights {
    /// Sets the number of blocks.
    pub fn resize(&mut self, count: usize) {
        self.heights.resize(count, None);
    }

    /// The block changed, so it is measured again.
    pub fn forget(&mut self, index: usize) {
        if let Some(height) = self.heights.get_mut(index) {
            *height = None;
        }
    }

    /// The height of everything above a block, as far as it is known.
    pub fn above(&self, index: usize) -> Pixels {
        self.heights.iter().take(index).flatten().fold(px(0.), |sum, height| sum + *height)
    }

    /// All blocks may have other heights now.
    pub fn forget_all(&mut self) {
        self.heights.fill(None);
    }
}

/// The indices of the blocks that touch `view`, where the first one starts at `top`.
fn blocks_in_view(heights: &[Pixels], top: Pixels, view: &Range<Pixels>) -> Range<usize> {
    let mut bottom = top;
    let mut range = 0..0;
    for (index, height) in heights.iter().enumerate() {
        let start = bottom;
        bottom += *height;
        if bottom <= view.start {
            range = index + 1..index + 1;
        } else if start < view.end {
            range.end = index + 1;
        }
    }
    range
}

type RenderBlock = Box<dyn Fn(usize, &mut Window, &mut App) -> AnyElement>;

/// Its blocks include the space between them.
pub struct LazyColumn {
    heights: Rc<RefCell<Heights>>,
    render: RenderBlock,
}

impl LazyColumn {
    pub fn new(
        heights: Rc<RefCell<Heights>>,
        render: impl Fn(usize, &mut Window, &mut App) -> AnyElement + 'static,
    ) -> Self {
        Self { heights, render: Box::new(render) }
    }

    fn measured(
        &self,
        index: usize,
        width: Pixels,
        window: &mut Window,
        cx: &mut App,
    ) -> (AnyElement, Pixels) {
        let mut block = (self.render)(index, window, cx);
        drawings::set_column(width);
        let space = size(AvailableSpace::Definite(width), AvailableSpace::MinContent);
        let height = block.layout_as_root(space, window, cx).height;
        (block, height)
    }
}

pub enum Blocks {
    All(Vec<(LayoutId, AnyElement)>),
    InView,
}

impl Element for LazyColumn {
    type RequestLayoutState = Blocks;
    type PrepaintState = Vec<AnyElement>;

    fn id(&self) -> Option<ElementId> {
        None
    }

    fn source_location(&self) -> Option<&'static std::panic::Location<'static>> {
        None
    }

    fn request_layout(
        &mut self,
        _: Option<&GlobalElementId>,
        _: Option<&InspectorElementId>,
        window: &mut Window,
        cx: &mut App,
    ) -> (LayoutId, Blocks) {
        let mut style = Style::default();
        style.size.width = relative(1.).into();
        let (width, count) = {
            let heights = self.heights.borrow();
            (heights.width, heights.heights.len())
        };
        let Some(width) = width else {
            style.display = Display::Flex;
            style.flex_direction = FlexDirection::Column;
            let blocks: Vec<_> = (0..count)
                .map(|index| {
                    let mut block = (self.render)(index, window, cx);
                    (block.request_layout(window, cx), block)
                })
                .collect();
            let ids: Vec<_> = blocks.iter().map(|(id, _)| *id).collect();
            return (window.request_layout(style, ids, cx), Blocks::All(blocks));
        };
        let mut total = px(0.);
        for index in 0..count {
            let known = self.heights.borrow().heights[index];
            let height = known.unwrap_or_else(|| self.measured(index, width, window, cx).1);
            self.heights.borrow_mut().heights[index] = Some(height);
            total += height;
        }
        style.size.height = total.into();
        style.flex_shrink = 0.;
        (window.request_layout(style, None, cx), Blocks::InView)
    }

    fn prepaint(
        &mut self,
        _: Option<&GlobalElementId>,
        _: Option<&InspectorElementId>,
        bounds: Bounds<Pixels>,
        blocks: &mut Blocks,
        window: &mut Window,
        cx: &mut App,
    ) -> Vec<AnyElement> {
        let width = bounds.size.width;
        let blocks = match blocks {
            Blocks::All(blocks) => std::mem::take(blocks),
            Blocks::InView => {
                let known: Vec<_> = self.heights.borrow().heights.iter().flatten().copied().collect();
                let mask = window.content_mask().bounds;
                let range = blocks_in_view(&known, bounds.top(), &(mask.top()..mask.bottom()));
                let mut top = bounds.top() + known[..range.start].iter().fold(px(0.), |sum, it| sum + *it);
                let mut is_right = self.heights.borrow().width == Some(width);
                let mut shown = Vec::with_capacity(range.len());
                for index in range {
                    let (mut block, height) = self.measured(index, width, window, cx);
                    block.prepaint_at(point(bounds.left(), top), window, cx);
                    top += height;
                    shown.push(block);
                    // An image may have arrived, or long code was formatted.
                    is_right &= height == known[index];
                    self.heights.borrow_mut().heights[index] = Some(height);
                }
                if !is_right {
                    let mut heights = self.heights.borrow_mut();
                    if heights.width != Some(width) {
                        heights.width = None;
                        heights.last_width = Some(width);
                    }
                    window.request_animation_frame();
                }
                return shown;
            }
        };
        let mut heights = self.heights.borrow_mut();
        for (index, (id, _)) in blocks.iter().enumerate() {
            heights.heights[index] = Some(window.layout_bounds(*id).size.height);
        }
        heights.width = heights.last_width.filter(|last| *last == width);
        heights.last_width = Some(width);
        drop(heights);
        let blocks = blocks.into_iter().map(|(_, mut block)| {
            block.prepaint(window, cx);
            block
        });
        blocks.collect()
    }

    fn paint(
        &mut self,
        _: Option<&GlobalElementId>,
        _: Option<&InspectorElementId>,
        _: Bounds<Pixels>,
        _: &mut Blocks,
        shown: &mut Vec<AnyElement>,
        window: &mut Window,
        cx: &mut App,
    ) {
        for block in shown {
            block.paint(window, cx);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn finds_the_blocks_in_view() {
        let heights = [px(100.), px(50.), px(200.), px(10.)];
        let in_view =
            |top: f32, view: Range<f32>| blocks_in_view(&heights, px(top), &(px(view.start)..px(view.end)));
        assert_eq!(in_view(0., 0.0..1000.), 0..4);
        assert_eq!(in_view(0., 0.0..100.), 0..1);
        assert_eq!(in_view(0., 100.0..151.), 1..3);
        assert_eq!(in_view(-200., 0.0..100.), 2..3);
        assert!(in_view(500., 0.0..100.).is_empty());
        assert!(in_view(-1000., 0.0..100.).is_empty());
    }
}
