//! Draws the screen of a terminal: each run of letters that look the same at once, in columns of the same width.

use super::{
    TerminalView,
    screen::{Cursor, Frame, Run, Size, Spot},
};
use crate::theme::{Ink, Letters, Theme};
use alacritty_terminal::vte::ansi::CursorShape;
use gpui::{
    App, Bounds, ContentMask, CursorStyle, DispatchPhase, Element, ElementId, ElementInputHandler, Entity,
    GlobalElementId, Hitbox, HitboxBehavior, Hsla, InspectorElementId, LayoutId, MouseDownEvent,
    MouseMoveEvent, MouseUpEvent, Pixels, Point, ScrollEvent, SharedString, Style, TextAlign, Window, fill,
    outline, point, px, relative, size,
};
use std::{ops::Range, panic, rc::Rc};

/// How large a letter is, and where the terminal begins in the window.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Place {
    pub origin: Point<Pixels>,
    pub cell: gpui::Size<Pixels>,
}

impl Place {
    pub fn spot(&self, position: Point<Pixels>) -> Spot {
        let (x, y) = (position.x - self.origin.x, position.y - self.origin.y);
        let column = (x / self.cell.width).max(0.);
        Spot {
            row: (y / self.cell.height).max(0.) as usize,
            column: column as usize,
            is_right: column.fract() > 0.5,
        }
    }
}

pub struct Grid(pub Entity<TerminalView>);

pub struct Prepared {
    hitbox: Hitbox,
    place: Place,
    frame: Rc<Frame>,
    letters: Letters,
    links: Vec<(usize, Range<usize>)>,
}

impl Element for Grid {
    type RequestLayoutState = ();
    type PrepaintState = Prepared;

    fn id(&self) -> Option<ElementId> {
        None
    }

    fn source_location(&self) -> Option<&'static panic::Location<'static>> {
        None
    }

    fn request_layout(
        &mut self,
        _: Option<&GlobalElementId>,
        _: Option<&InspectorElementId>,
        window: &mut Window,
        cx: &mut App,
    ) -> (LayoutId, ()) {
        let mut style = Style::default();
        style.size.width = relative(1.).into();
        style.size.height = relative(1.).into();
        (window.request_layout(style, [], cx), ())
    }

    fn prepaint(
        &mut self,
        _: Option<&GlobalElementId>,
        _: Option<&InspectorElementId>,
        bounds: Bounds<Pixels>,
        (): &mut (),
        window: &mut Window,
        cx: &mut App,
    ) -> Prepared {
        let letters = Letters::new(window, cx);
        let cell = letters.cell;
        let place = Place { origin: bounds.origin, cell };
        let columns = (bounds.size.width / cell.width) as usize;
        let rows = (bounds.size.height / cell.height) as usize;
        let hitbox = window.insert_hitbox(bounds, HitboxBehavior::Normal);
        let (frame, links) = self.0.update(cx, |view, cx| view.prepare(Size::new(columns, rows), place, cx));
        Prepared { hitbox, place, frame, letters, links }
    }

    fn paint(
        &mut self,
        _: Option<&GlobalElementId>,
        _: Option<&InspectorElementId>,
        bounds: Bounds<Pixels>,
        (): &mut (),
        prepared: &mut Prepared,
        window: &mut Window,
        cx: &mut App,
    ) {
        let theme = Theme::of(cx);
        let focus = self.0.read(cx).focus.clone();
        let is_focused = focus.is_focused(window) && window.is_window_active();
        window.handle_input(&focus, ElementInputHandler::new(bounds, self.0.clone()), cx);
        let style = match () {
            _ if !prepared.links.is_empty() => CursorStyle::PointingHand,
            _ if self.0.read(cx).has_mouse(window) => CursorStyle::Arrow,
            _ => CursorStyle::IBeam,
        };
        window.set_cursor_style(style, &prepared.hitbox);
        for (row, runs) in prepared.frame.rows.iter().enumerate() {
            for run in runs {
                prepared.background(row, run, theme, window);
            }
        }
        for (row, runs) in prepared.frame.rows.iter().enumerate() {
            for run in runs {
                let color = theme.letter(run.style.ink, back(run, theme));
                prepared.write(row, run, color, window, cx);
            }
        }
        for (row, columns) in &prepared.links {
            let line = prepared.cells(*row, columns.start, columns.len());
            let line = Bounds::new(point(line.left(), line.bottom() - px(1.)), size(line.size.width, px(1.)));
            window.paint_quad(fill(line, theme.accent));
        }
        let marked = self.0.read(cx).marked.clone();
        if let Some(cursor) = prepared.frame.cursor {
            match marked {
                Some(marked) => prepared.marked(cursor, marked, theme, window, cx),
                None if self.0.read(cx).is_open() => prepared.cursor(cursor, is_focused, theme, window, cx),
                None => {}
            }
        }
        self.listen(prepared.hitbox.clone(), window);
    }
}

fn back(run: &Run, theme: Theme) -> Hsla {
    let back = theme.ink(run.style.back);
    if run.style.is_selected { back.blend(theme.accent.opacity(0.3)) } else { back }
}

impl Prepared {
    fn cells(&self, row: usize, column: usize, width: usize) -> Bounds<Pixels> {
        let Place { origin, cell } = self.place;
        // Whole pixels, or there would be lines between two areas.
        let x = |column: usize| (origin.x + cell.width * column as f32).round();
        let top = origin.y + cell.height * row as f32;
        Bounds::new(point(x(column), top), size(x(column + width) - x(column), cell.height))
    }

    fn background(&self, row: usize, run: &Run, theme: Theme, window: &mut Window) {
        if run.style.back != Ink::Back || run.style.is_selected {
            window.paint_quad(fill(self.cells(row, run.column, run.width), back(run, theme)));
        }
    }

    fn write(&self, row: usize, run: &Run, color: Hsla, window: &mut Window, cx: &mut App) {
        let color = if run.style.is_dim { color.opacity(0.7) } else { color };
        let (cells, cell) = (self.cells(row, run.column, run.width), self.place.cell);
        let text = run.text.trim_end();
        if !text.is_empty() {
            let x = self.place.origin.x + cell.width * run.column as f32;
            let style = (run.style.is_bold, run.style.is_italic);
            let line = self.letters.line(text.to_owned().into(), style, color, Some(run.letter), window);
            // Only its right side, since some reach a bit to the left to meet what is there.
            let cut = hides_next(&self.frame.rows[row], run).then(|| {
                let start = point(cells.left() - cell.width, cells.top() - cell.height);
                let end = point(cells.right(), cells.bottom() + cell.height);
                ContentMask { bounds: Bounds::from_corners(start, end) }
            });
            window.with_content_mask(cut, |window| {
                line.paint(point(x, cells.top()), cell.height, TextAlign::Left, None, window, cx).ok();
            });
        }
        let mut line = |y: Pixels| {
            window
                .paint_quad(fill(Bounds::new(point(cells.left(), y), size(cells.size.width, px(1.))), color));
        };
        if run.style.is_underlined {
            line(cells.bottom() - px(2.));
        }
        if run.style.is_struck {
            line(cells.center().y);
        }
    }

    fn cursor(&self, cursor: Cursor, is_focused: bool, theme: Theme, window: &mut Window, cx: &mut App) {
        let cells = self.cells(cursor.row, cursor.column, cursor.width);
        if !is_focused {
            return window.paint_quad(outline(cells, theme.muted, Default::default()));
        }
        match cursor.shape {
            CursorShape::Underline => {
                let line = point(cells.left(), cells.bottom() - px(2.));
                window.paint_quad(fill(Bounds::new(line, size(cells.size.width, px(2.))), theme.text));
            }
            CursorShape::Beam => {
                window
                    .paint_quad(fill(Bounds::new(cells.origin, size(px(2.), cells.size.height)), theme.text));
            }
            _ => {
                window.paint_quad(fill(cells, theme.text));
                // The letter below it, in the other color.
                let runs = &self.frame.rows[cursor.row];
                let run =
                    runs.iter().find(|run| (run.column..run.column + run.width).contains(&cursor.column));
                let Some(run) = run else { return };
                let letter = match run.letter {
                    1 if run.width > 1 => run.text.chars().nth(cursor.column - run.column).map(String::from),
                    _ => Some(run.text.clone()),
                };
                let Some(text) = letter else { return };
                let run = Run { column: cursor.column, width: cursor.width, text, ..run.clone() };
                self.write(cursor.row, &run, theme.background, window, cx);
            }
        }
    }

    /// What the input method has so far, which the shell doesn't get yet.
    fn marked(&self, cursor: Cursor, text: SharedString, theme: Theme, window: &mut Window, cx: &mut App) {
        let line = self.letters.line(text, (false, false), theme.text, None, window);
        let start = self.cells(cursor.row, cursor.column, 1).origin;
        let area = Bounds::new(start, size(line.width, self.place.cell.height));
        window.paint_quad(fill(area, theme.raised));
        let below = Bounds::new(point(area.left(), area.bottom() - px(1.)), size(line.width, px(1.)));
        window.paint_quad(fill(below, theme.accent));
        line.paint(start, self.place.cell.height, TextAlign::Left, None, window, cx).ok();
    }
}

/// Whether a letter would be drawn over the next one. Many fonts draw the icons of Nerd Fonts, which are letters for
/// private use, wider than their cell. That is fine over a space, and there they stay whole.
fn hides_next(runs: &[Run], run: &Run) -> bool {
    let is_icon =
        run.text.starts_with(|it| matches!(it, '\u{e000}'..='\u{f8ff}' | '\u{f0000}'..='\u{10fffd}'));
    let end = run.column + run.width;
    is_icon && runs.iter().any(|next| next.column == end && !next.text.starts_with(' '))
}

impl Grid {
    /// The mouse is heard in the whole window, since a selection goes on outside.
    fn listen(&self, hitbox: Hitbox, window: &mut Window) {
        let (view, over) = (self.0.clone(), hitbox.clone());
        window.on_mouse_event(move |event: &MouseDownEvent, phase, window, cx| {
            if phase == DispatchPhase::Bubble && over.is_hovered(window) {
                view.update(cx, |view, cx| view.mouse_down(event, window, cx));
            }
        });
        let (view, over) = (self.0.clone(), hitbox.clone());
        window.on_mouse_event(move |event: &MouseMoveEvent, phase, window, cx| {
            if phase == DispatchPhase::Bubble {
                let is_over = over.is_hovered(window);
                view.update(cx, |view, cx| view.mouse_moved(event, is_over, cx));
            }
        });
        let view = self.0.clone();
        window.on_mouse_event(move |event: &MouseUpEvent, phase, _, cx| {
            if phase == DispatchPhase::Bubble {
                view.update(cx, |view, cx| view.mouse_up(event, cx));
            }
        });
        let view = self.0.clone();
        window.on_mouse_event(move |event: &ScrollEvent, phase, window, cx| {
            if phase == DispatchPhase::Bubble && hitbox.should_handle_scroll(window) {
                view.update(cx, |view, cx| view.wheel(event, cx));
                cx.stop_propagation();
            }
        });
    }
}

#[cfg(test)]
mod tests {
    use super::{super::screen::Style as Looks, *};

    #[test]
    fn an_icon_is_cut_only_before_a_letter() {
        let style = Looks {
            ink: Ink::Text,
            back: Ink::Back,
            is_bold: false,
            is_italic: false,
            is_dim: false,
            is_underlined: false,
            is_struck: false,
            is_selected: false,
        };
        let run = |column, text: &str| Run { column, width: 1, letter: 1, text: text.into(), style };
        let hides = |first: &str, next: &str| {
            let runs = [run(0, first), run(1, next)];
            hides_next(&runs, &runs[0])
        };
        assert!(hides("\u{f07b}", "A") && hides("\u{f0001}", "\u{e0b0}"));
        assert!(!hides("\u{f07b}", " two") && !hides("W", "A"));
        let last = [run(0, "\u{f07b}")];
        assert!(!hides_next(&last, &last[0]));
    }

    #[test]
    fn finds_the_letter_under_the_pointer() {
        let place = Place { origin: point(px(100.), px(50.)), cell: size(px(8.), px(20.)) };
        let spot = |x: f32, y: f32| {
            let Spot { row, column, is_right } = place.spot(point(px(x), px(y)));
            (row, column, is_right)
        };
        assert_eq!(spot(100., 50.), (0, 0, false));
        assert_eq!(spot(107., 69.), (0, 0, true));
        assert_eq!(spot(108., 70.), (1, 1, false));
        assert_eq!(spot(0., 0.), (0, 0, false));
    }
}
