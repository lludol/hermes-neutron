//! Shows a drawing in an answer, and a diagram large in a dialog.

use super::{
    COLUMN, Drawings,
    draw::{Kind, Look, Size},
    worker::{Drawing, Verdict},
};
use crate::{ask, theme::Theme};
use gpui::{
    App, AvailableSpace, Bounds, Context, Corners, Div, Element, ElementId, GlobalElementId,
    InspectorElementId, IntoElement, LayoutId, MouseButton, Pixels, ScrollHandle, SharedString, Style,
    Window, div, point, prelude::*, px, rems, size,
};
use gpui_kit::{
    base::text::CodeBlock,
    component::{
        ActiveTheme, Sizable, WindowExt,
        button::{Button, ButtonVariants},
        clipboard::Clipboard,
        scroll::Scrollbar,
    },
};
use std::{panic::Location, sync::Arc};

/// How much of the height of the window a diagram in an answer has at most.
const MOST: f32 = 0.7;

/// How much larger than usual the large view makes a small diagram at most.
const MAX_ZOOM: f32 = 2.;

/// The normal size of the text, as `text_sm` has it.
fn text_size(window: &Window) -> Pixels {
    rems(0.875).to_pixels(window.rem_size())
}

/// A drawing as wide as it is for this size of the text, or as there is space.
pub struct Picture {
    drawing: Arc<Drawing>,
    look: Look,
    font_size: Pixels,
    most_height: Option<Pixels>,
    is_in_line: bool,
}

impl Picture {
    pub fn new(drawing: Arc<Drawing>, look: Look, font_size: Pixels) -> Self {
        Self { drawing, look, font_size, most_height: None, is_in_line: false }
    }

    /// Between words, there is always as much space as it needs.
    pub fn in_line(self) -> Self {
        Self { is_in_line: true, ..self }
    }

    fn most_height(self, height: Pixels) -> Self {
        Self { most_height: Some(height), ..self }
    }
}

/// How large a drawing is shown, if there is this much space.
fn shown_size(
    size: Size,
    text_size: Pixels,
    most_width: Option<Pixels>,
    most_height: Option<Pixels>,
) -> gpui::Size<Pixels> {
    let (width, height) = (text_size * size.width, text_size * size.height);
    let share = |most: Option<Pixels>, side: Pixels| most.map_or(1., |most| most.max(px(1.)) / side);
    let scale = share(most_width, width).min(share(most_height, height)).min(1.);
    gpui::size(width * scale, height * scale)
}

impl Element for Picture {
    type RequestLayoutState = ();
    type PrepaintState = ();

    fn id(&self) -> Option<ElementId> {
        None
    }

    fn source_location(&self) -> Option<&'static Location<'static>> {
        None
    }

    fn request_layout(
        &mut self,
        _: Option<&GlobalElementId>,
        _: Option<&InspectorElementId>,
        window: &mut Window,
        cx: &mut App,
    ) -> (LayoutId, ()) {
        let Verdict::Drawn(size) = self.drawing.verdict() else {
            return (window.request_layout(Style::default(), None, cx), ());
        };
        let (text_size, most_height, is_in_line) = (self.font_size, self.most_height, self.is_in_line);
        let style = Style { flex_shrink: if is_in_line { 0. } else { 1. }, ..Style::default() };
        let measure = move |known: gpui::Size<Option<Pixels>>,
                            space: gpui::Size<AvailableSpace>,
                            _: &mut Window,
                            _: &mut App| {
            let most = match space.width {
                _ if is_in_line => None,
                AvailableSpace::Definite(width) => Some(known.width.unwrap_or(width)),
                AvailableSpace::MinContent => Some(px(1.)),
                AvailableSpace::MaxContent => known.width,
            };
            shown_size(size, text_size, most, most_height)
        };
        (window.request_measured_layout(style, measure), ())
    }

    fn prepaint(
        &mut self,
        _: Option<&GlobalElementId>,
        _: Option<&InspectorElementId>,
        _: Bounds<Pixels>,
        (): &mut (),
        _: &mut Window,
        _: &mut App,
    ) {
    }

    fn paint(
        &mut self,
        _: Option<&GlobalElementId>,
        _: Option<&InspectorElementId>,
        bounds: Bounds<Pixels>,
        (): &mut (),
        (): &mut (),
        window: &mut Window,
        cx: &mut App,
    ) {
        let density = window.scale_factor();
        let width = (bounds.size.width * density).as_f32().round().max(1.);
        let shared = cx.global::<Drawings>().0.clone();
        if self.most_height.is_some() {
            shared.learn(self.font_size.as_f32() * density, COLUMN.get().map(|it| it.as_f32() * density));
        }
        let picture = self.drawing.picture(&self.look, width as u32, shared.now());
        if !picture.as_ref().is_some_and(|(_, is_right)| *is_right) {
            shared.ask(&self.drawing, self.look.clone(), Some(width as u32));
        }
        let Some((image, _)) = picture else { return };
        // On whole pixels, or thin lines get blurred.
        let whole = |length: Pixels| px((length.as_f32() * density).round() / density);
        let origin = point(whole(bounds.origin.x), whole(bounds.origin.y));
        let bounds = Bounds::new(origin, size(whole(bounds.size.width), whole(bounds.size.height)));
        window.paint_image(bounds, bounds, Corners::default(), image, 0, false).ok();
    }
}

/// A diagram in an answer. A click shows it large.
pub fn diagram(drawing: &Arc<Drawing>, place: usize, window: &Window, cx: &App) -> Div {
    let theme = Theme::of(cx);
    let look = super::look(Kind::Diagram, theme, cx.theme().font_family.clone());
    let picture = Picture::new(drawing.clone(), look, text_size(window))
        .most_height(window.viewport_size().height * MOST);
    let (large, code) = (drawing.clone(), drawing.clone());
    let show_code = Button::new("code").label("Show code").ghost().xsmall().on_click(move |_, window, _| {
        code.show_code(true);
        window.refresh();
    });
    let frame = div()
        .id(("diagram", place))
        .group("diagram")
        .relative()
        .max_w_full()
        .min_w_0()
        .p_3()
        .rounded_md()
        .border_1()
        .border_color(theme.border)
        .bg(theme.background)
        .cursor_pointer()
        .on_click(move |_, window, cx| show_large(large.clone(), window, cx))
        .child(picture)
        .child(buttons(drawing, "diagram", theme).child(show_code));
    div().w_full().flex().child(frame)
}

/// A formula on a line of its own.
pub fn formula(drawing: &Arc<Drawing>, place: usize, window: &Window, cx: &App) -> Div {
    let theme = Theme::of(cx);
    let look = super::look(Kind::Formula, theme, SharedString::default());
    let picture = Picture::new(drawing.clone(), look, text_size(window));
    let row = div().id(("formula", place)).group("formula").relative().w_full().flex().justify_center();
    div().w_full().child(row.py_1().child(picture).child(buttons(drawing, "formula", theme)))
}

/// The buttons at the top right, under the pointer. They are above the drawing, and take no space.
fn buttons(drawing: &Drawing, group: &'static str, theme: Theme) -> Div {
    div()
        .absolute()
        .top_1()
        .right_1()
        .flex()
        .flex_row_reverse()
        .items_center()
        .rounded_md()
        .bg(theme.background)
        .invisible()
        .group_hover(group, |style| style.visible())
        // A click beside a button isn't one on the drawing.
        .on_mouse_down(MouseButton::Left, |_, _, cx| cx.stop_propagation())
        .child(Clipboard::new("copy").value(drawing.source.clone()))
}

/// The button that shows the diagram of a block of code again.
pub fn code_button(block: &CodeBlock, cx: &App) -> Option<Button> {
    let kind = super::kind_of(block.lang()?.as_ref()).filter(|kind| *kind == Kind::Diagram)?;
    let drawing = cx.global::<Drawings>().0.drawing(kind, &block.code());
    drawing.shows_code().then(|| {
        Button::new("diagram").label("Show diagram").ghost().xsmall().on_click(move |_, window, _| {
            drawing.show_code(false);
            window.refresh();
        })
    })
}

/// A diagram in a dialog, where it can be scrolled.
struct Large {
    drawing: Arc<Drawing>,
    scroll: ScrollHandle,
}

fn show_large(drawing: Arc<Drawing>, window: &mut Window, cx: &mut App) {
    let large = cx.new(|_| Large { drawing, scroll: ScrollHandle::default() });
    ask::show_large("Diagram", large, window, cx);
}

/// How much larger than usual it is shown, for a size that it has and the space that there is. One that doesn't fit
/// keeps its size, so that it can be read, and is scrolled.
fn zoom(size: gpui::Size<Pixels>, space: gpui::Size<Pixels>) -> f32 {
    let share = (space.width / size.width).min(space.height / size.height);
    if share.is_finite() { share.clamp(1., MAX_ZOOM) } else { 1. }
}

impl Render for Large {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let theme = Theme::of(cx);
        let look = super::look(Kind::Diagram, theme, cx.theme().font_family.clone());
        let text_size = text_size(window);
        let viewport = window.viewport_size();
        let rem = window.rem_size();
        // What the dialog has around it: its title, its buttons and its edges.
        let space = size(
            ask::large_width(window) - rems(3.5).to_pixels(rem),
            (viewport.height - rems(13.).to_pixels(rem)).max(rems(6.).to_pixels(rem)),
        );
        let zoom = match self.drawing.verdict() {
            Verdict::Drawn(size) => zoom(shown_size(size, text_size, None, None), space),
            _ => 1.,
        };
        let picture = Picture::new(self.drawing.clone(), look, text_size * zoom).in_line();
        let area = div()
            .id("diagram")
            .max_h(space.height)
            .overflow_scroll()
            .track_scroll(&self.scroll)
            .child(div().flex().min_w_full().child(div().flex_none().mx_auto().child(picture)));
        let bars =
            [Scrollbar::vertical(&self.scroll).id("down"), Scrollbar::horizontal(&self.scroll).id("right")];
        let close = Button::new("close").label("Close").outline().small();
        let close = close.on_click(|_, window, cx| window.close_dialog(cx));
        let copy = Clipboard::new("copy").value(self.drawing.source.clone());
        div()
            .flex()
            .flex_col()
            .gap_3()
            .child(
                div()
                    .relative()
                    .rounded_md()
                    .border_1()
                    .border_color(theme.border)
                    .bg(theme.background)
                    .child(area)
                    .children(bars),
            )
            .child(div().flex().items_center().justify_end().gap_2().child(copy).child(close))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_drawing_only_gets_smaller() {
        let drawing = Size { width: 20., height: 10., baseline: 0. };
        let shown = |width: Option<f32>, height: Option<f32>| {
            let size = shown_size(drawing, px(10.), width.map(px), height.map(px));
            (size.width.as_f32(), size.height.as_f32())
        };
        assert_eq!(shown(None, None), (200., 100.));
        assert_eq!(shown(Some(1000.), Some(500.)), (200., 100.));
        assert_eq!(shown(Some(100.), Some(500.)), (100., 50.));
        assert_eq!(shown(Some(1000.), Some(20.)), (40., 20.));
        // No space isn't less than none.
        assert_eq!(shown(Some(-5.), None), (1., 0.5));
    }

    #[test]
    fn the_large_view_uses_its_space() {
        let zoom = |width: f32, height: f32| zoom(size(px(width), px(height)), size(px(1000.), px(600.)));
        assert_eq!(zoom(800., 400.), 1.25);
        assert_eq!(zoom(100., 100.), MAX_ZOOM);
        assert_eq!(zoom(5000., 400.), 1.);
        assert_eq!(zoom(0., 0.), 1.);
    }
}
