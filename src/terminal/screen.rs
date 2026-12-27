//! The screen of a terminal: the letters and colors that a program wrote, and the lines above that were scrolled away.
//!
//! What comes from the machine is only drawn. `Filter` hands to the screen what changes the picture, and nothing else:
//! no titles, no clipboard, no links behind a text, no colors of the app, no ways to change what the keys send. What a
//! program gets as an answer has a fixed form.

use super::{clean::Limiter, links};
use crate::theme::Ink;
use alacritty_terminal::{
    Term,
    event::{Event, EventListener},
    grid::{Dimensions, Scroll},
    index::{Column, Line, Point, Side},
    selection::{Selection, SelectionType},
    term::{
        Config, Osc52, TermMode,
        cell::{Cell, Flags},
        viewport_to_point,
    },
    vte::ansi::{
        Attr, CharsetIndex, ClearMode, Color, CursorShape, CursorStyle, Handler, LineClearMode, Mode,
        NamedColor, NamedPrivateMode, PrivateMode, Processor, StandardCharset, TabulationClearMode, Timeout,
    },
};
use std::{
    panic::{self, AssertUnwindSafe},
    sync::{
        Arc, Mutex, MutexGuard, PoisonError,
        atomic::{AtomicUsize, Ordering},
    },
    thread,
    time::{Duration, Instant},
};

/// How many lines are kept above the screen. With 200 columns, this is about 24 MB.
const MAX_LINES: usize = 5000;

/// How many signs without a width a letter can have, such as accents. There are texts with thousands.
const MAX_MARKS: usize = 8;

/// How many letters a few bytes can become, since a program can have the last one repeated.
const MAX_REPEATED: usize = 1 << 18;

/// The most that waits as an answer to the program.
const MAX_REPLIES: usize = 4096;

/// How long the parser keeps the screen for itself, and how much it reads at once. Three bytes can fill the whole screen,
/// so this is little.
const TURN: Duration = Duration::from_millis(4);
const PIECE: usize = 128;

/// How long a program can keep back what it draws, so that it is seen at once.
const MAX_HOLD: Duration = Duration::from_millis(150);

/// How many rows a link can have, above and below the one with the pointer.
const MAX_LINK_ROWS: i32 = 200;

/// Columns and rows, within what Hermes takes.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Size {
    pub columns: usize,
    pub rows: usize,
}

impl Size {
    pub fn new(columns: usize, rows: usize) -> Self {
        Self { columns: columns.clamp(2, 1000), rows: rows.clamp(2, 500) }
    }
}

impl Dimensions for Size {
    fn total_lines(&self) -> usize {
        self.rows
    }

    fn screen_lines(&self) -> usize {
        self.rows
    }

    fn columns(&self) -> usize {
        self.columns
    }
}

/// The colors that a program can ask for, to find out whether the app is dark.
#[derive(Clone, Copy, Default)]
pub struct Own {
    pub text: [u8; 3],
    pub background: [u8; 3],
}

/// Collects what the screen answers to the program.
#[derive(Clone, Default)]
struct Replies(Arc<Mutex<String>>);

impl Replies {
    fn add(&self, reply: &str) {
        let mut replies = self.0.lock().unwrap_or_else(PoisonError::into_inner);
        if replies.len() + reply.len() <= MAX_REPLIES {
            replies.push_str(reply);
        }
    }

    fn take(&self) -> String {
        std::mem::take(&mut *self.0.lock().unwrap_or_else(PoisonError::into_inner))
    }
}

impl EventListener for Replies {
    fn send_event(&self, event: Event) {
        // The others are about the clipboard, titles and the like.
        if let Event::PtyWrite(reply) = event
            && is_fixed(&reply)
        {
            self.add(&reply);
        }
    }
}

/// Whether an answer has only numbers in it, in one of the forms for what the terminal is, where its cursor is, how
/// large it is, and whether it has a mode.
fn is_fixed(reply: &str) -> bool {
    let Some(rest) = reply.strip_prefix("\x1b[").filter(|_| reply.len() <= 32) else { return false };
    let rest = rest.strip_prefix(['?', '>']).unwrap_or(rest);
    let rest = rest.strip_suffix("$y").or_else(|| rest.strip_suffix(['c', 'n', 'R', 't']));
    rest.is_some_and(|it| it.chars().all(|it| it.is_ascii_digit() || it == ';'))
}

/// Has the parser keep nothing back itself. It would read up to 2 MB at once in the end, which can take many seconds, and
/// the thread that draws would wait all that time. Instead, all is read as it comes, and the last picture stays: `Held`.
#[derive(Default)]
struct ReadsAll;

impl Timeout for ReadsAll {
    fn set_timeout(&mut self, _: Duration) {}

    fn clear_timeout(&mut self) {}

    fn pending_timeout(&self) -> bool {
        false
    }
}

/// A program draws something that is to be seen at once.
#[derive(Clone, Copy)]
struct Held {
    /// When it is shown in any case. One that begins before there was a new picture doesn't change this, or a program
    /// that draws all the time would never be seen.
    until: Instant,
    is_done: bool,
}

pub struct Screen {
    term: Term<Replies>,
    parser: Processor<ReadsAll>,
    held: Option<Held>,
    limiter: Limiter,
    replies: Replies,
    own: Own,
    size: Size,
    /// Counts the changes, so that nothing is drawn again without one.
    version: u64,
}

/// What the parser gets to change the screen with.
struct Filter<'a> {
    term: &'a mut Term<Replies>,
    held: &'a mut Option<Held>,
    replies: &'a Replies,
    own: Own,
    /// How many letters can still come from what is being read.
    left: usize,
}

impl Handler for Filter<'_> {
    fn input(&mut self, letter: char) {
        if self.left == 0 {
            return;
        }
        self.left -= 1;
        self.term.input(letter);
        if !letter.is_ascii() {
            self.limit_marks();
        }
    }

    fn dynamic_color_sequence(&mut self, _: String, index: usize, _: &str) {
        let (number, color) = match index {
            _ if index == NamedColor::Foreground as usize => (10, self.own.text),
            _ if index == NamedColor::Background as usize => (11, self.own.background),
            _ if index == NamedColor::Cursor as usize => (12, self.own.text),
            _ => return,
        };
        let [red, green, blue] = color.map(|part| format!("{part:02x}{part:02x}"));
        self.replies.add(&format!("\x1b]{number};rgb:{red}/{green}/{blue}\x1b\\"));
    }

    fn report_mode(&mut self, mode: Mode) {
        // Any other number would be sent back.
        if matches!(mode, Mode::Named(_)) {
            self.term.report_mode(mode);
        }
    }

    fn report_private_mode(&mut self, mode: PrivateMode) {
        if matches!(mode, PrivateMode::Named(_)) {
            self.term.report_private_mode(mode);
        }
    }

    fn set_cursor_style(&mut self, style: Option<CursorStyle>) {
        self.term.set_cursor_style(style);
    }

    fn set_cursor_shape(&mut self, shape: CursorShape) {
        self.term.set_cursor_shape(shape);
    }

    fn goto(&mut self, line: i32, column: usize) {
        self.term.goto(line, column);
    }

    fn goto_line(&mut self, line: i32) {
        self.term.goto_line(line);
    }

    fn goto_col(&mut self, column: usize) {
        self.term.goto_col(column);
    }

    fn insert_blank(&mut self, count: usize) {
        self.term.insert_blank(count);
    }

    fn move_up(&mut self, rows: usize) {
        self.term.move_up(rows);
    }

    fn move_down(&mut self, rows: usize) {
        self.term.move_down(rows);
    }

    fn identify_terminal(&mut self, kind: Option<char>) {
        self.term.identify_terminal(kind);
    }

    fn device_status(&mut self, kind: usize) {
        self.term.device_status(kind);
    }

    fn move_forward(&mut self, columns: usize) {
        self.term.move_forward(columns);
    }

    fn move_backward(&mut self, columns: usize) {
        self.term.move_backward(columns);
    }

    fn move_down_and_cr(&mut self, rows: usize) {
        self.term.move_down_and_cr(rows);
    }

    fn move_up_and_cr(&mut self, rows: usize) {
        self.term.move_up_and_cr(rows);
    }

    fn put_tab(&mut self, count: u16) {
        self.term.put_tab(count);
    }

    fn backspace(&mut self) {
        self.term.backspace();
    }

    fn carriage_return(&mut self) {
        self.term.carriage_return();
    }

    fn linefeed(&mut self) {
        self.term.linefeed();
    }

    fn substitute(&mut self) {
        self.term.substitute();
    }

    fn newline(&mut self) {
        self.term.newline();
    }

    fn set_horizontal_tabstop(&mut self) {
        self.term.set_horizontal_tabstop();
    }

    fn scroll_up(&mut self, rows: usize) {
        self.term.scroll_up(rows);
    }

    fn scroll_down(&mut self, rows: usize) {
        self.term.scroll_down(rows);
    }

    fn insert_blank_lines(&mut self, count: usize) {
        self.term.insert_blank_lines(count);
    }

    fn delete_lines(&mut self, count: usize) {
        self.term.delete_lines(count);
    }

    fn erase_chars(&mut self, count: usize) {
        self.term.erase_chars(count);
    }

    fn delete_chars(&mut self, count: usize) {
        self.term.delete_chars(count);
    }

    fn move_backward_tabs(&mut self, count: u16) {
        self.term.move_backward_tabs(count);
    }

    fn move_forward_tabs(&mut self, count: u16) {
        self.term.move_forward_tabs(count);
    }

    fn save_cursor_position(&mut self) {
        self.term.save_cursor_position();
    }

    fn restore_cursor_position(&mut self) {
        self.term.restore_cursor_position();
    }

    fn clear_line(&mut self, mode: LineClearMode) {
        self.term.clear_line(mode);
    }

    fn clear_screen(&mut self, mode: ClearMode) {
        self.term.clear_screen(mode);
    }

    fn clear_tabs(&mut self, mode: TabulationClearMode) {
        self.term.clear_tabs(mode);
    }

    fn set_tabs(&mut self, interval: u16) {
        self.term.set_tabs(interval);
    }

    fn reset_state(&mut self) {
        self.term.reset_state();
    }

    fn reverse_index(&mut self) {
        self.term.reverse_index();
    }

    fn terminal_attribute(&mut self, attribute: Attr) {
        self.term.terminal_attribute(attribute);
    }

    fn set_mode(&mut self, mode: Mode) {
        self.term.set_mode(mode);
    }

    fn unset_mode(&mut self, mode: Mode) {
        self.term.unset_mode(mode);
    }

    fn set_private_mode(&mut self, mode: PrivateMode) {
        if mode == PrivateMode::Named(NamedPrivateMode::SyncUpdate) {
            let until = self.held.map_or_else(|| Instant::now() + MAX_HOLD, |held| held.until);
            *self.held = Some(Held { until, is_done: false });
        }
        self.term.set_private_mode(mode);
    }

    fn unset_private_mode(&mut self, mode: PrivateMode) {
        if let (PrivateMode::Named(NamedPrivateMode::SyncUpdate), Some(held)) = (mode, &mut *self.held) {
            held.is_done = true;
        }
        self.term.unset_private_mode(mode);
    }

    fn set_scrolling_region(&mut self, top: usize, bottom: Option<usize>) {
        self.term.set_scrolling_region(top, bottom);
    }

    fn set_keypad_application_mode(&mut self) {
        self.term.set_keypad_application_mode();
    }

    fn unset_keypad_application_mode(&mut self) {
        self.term.unset_keypad_application_mode();
    }

    fn set_active_charset(&mut self, index: CharsetIndex) {
        self.term.set_active_charset(index);
    }

    fn configure_charset(&mut self, index: CharsetIndex, charset: StandardCharset) {
        self.term.configure_charset(index, charset);
    }

    fn decaln(&mut self) {
        self.term.decaln();
    }

    fn text_area_size_chars(&mut self) {
        Handler::text_area_size_chars(self.term);
    }
}

impl Filter<'_> {
    /// Takes away the signs without a width that the letter before the cursor has too many of.
    fn limit_marks(&mut self) {
        let grid = self.term.grid_mut();
        let Point { line, mut column } = grid.cursor.point;
        if !grid.cursor.input_needs_wrap {
            column.0 = column.0.saturating_sub(1);
        }
        if grid[line][column].flags.contains(Flags::WIDE_CHAR_SPACER) {
            column.0 = column.0.saturating_sub(1);
        }
        let cell = &mut grid[line][column];
        let marks = cell.zerowidth().unwrap_or_default();
        if marks.len() > MAX_MARKS {
            let (marks, color) = (marks[..MAX_MARKS].to_vec(), cell.underline_color());
            cell.extra = None;
            marks.into_iter().for_each(|mark| cell.push_zerowidth(mark));
            cell.set_underline_color(color);
        }
    }
}

/// How a run of letters looks.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Style {
    pub ink: Ink,
    pub back: Ink,
    pub is_bold: bool,
    pub is_italic: bool,
    pub is_dim: bool,
    pub is_underlined: bool,
    pub is_struck: bool,
    pub is_selected: bool,
}

/// Letters in a row that look the same.
#[derive(Clone, Debug, PartialEq)]
pub struct Run {
    pub column: usize,
    /// How many columns it has.
    pub width: usize,
    /// How many columns each of its letters has.
    pub letter: usize,
    /// It is empty if there is nothing but the background.
    pub text: String,
    pub style: Style,
}

#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Cursor {
    pub row: usize,
    pub column: usize,
    pub width: usize,
    pub shape: CursorShape,
}

/// What is seen of the screen.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct Frame {
    pub rows: Vec<Vec<Run>>,
    /// It is missing if the program hides it, or if the user scrolled it out of view.
    pub cursor: Option<Cursor>,
}

/// A place in the text, which stays with it when it scrolls. The side says on which half of the letter it is.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Spot {
    pub row: usize,
    pub column: usize,
    pub is_right: bool,
}

/// How much a click selects.
#[derive(Clone, Copy, Debug, PartialEq)]
pub enum Extent {
    Letters,
    Word,
    Line,
}

/// An address, and the columns in each row of the view that it has.
#[derive(Clone, Debug, PartialEq)]
pub struct Link {
    pub url: String,
    pub parts: Vec<(usize, std::ops::Range<usize>)>,
}

impl Screen {
    pub fn new(size: Size, own: Own) -> Self {
        let config = Config {
            scrolling_history: MAX_LINES,
            kitty_keyboard: false,
            osc52: Osc52::Disabled,
            ..Config::default()
        };
        let replies = Replies::default();
        Self {
            term: Term::new(config, &size, replies.clone()),
            parser: Processor::new(),
            held: None,
            limiter: Limiter::default(),
            replies,
            own,
            size,
            version: 0,
        }
    }

    /// Empties it for another shell, or for all that Hermes kept of this one.
    pub fn reset(&mut self) {
        let version = self.version;
        *self = Self::new(self.size, self.own);
        self.version = version + 1;
    }

    pub fn size(&self) -> Size {
        self.size
    }

    pub fn mode(&self) -> TermMode {
        *self.term.mode()
    }

    /// Sets the colors that a program gets to know if it asks.
    pub fn set_own(&mut self, own: Own) {
        self.own = own;
    }

    pub fn resize(&mut self, size: Size) {
        if self.size != size {
            self.size = size;
            self.term.selection = None;
            self.term.resize(size);
            // The last picture has another size.
            self.held = None;
            self.version += 1;
        }
    }

    /// Odd output has made the parser or the grid fail before. That costs what is on the screen, and never the app.
    fn read_safely(&mut self, bytes: &[u8]) {
        if panic::catch_unwind(AssertUnwindSafe(|| self.read(bytes))).is_err() {
            self.reset();
        }
    }

    fn read(&mut self, bytes: &[u8]) {
        let bytes = self.limiter.take(bytes);
        let left = bytes.len() + MAX_REPEATED;
        let (term, held) = (&mut self.term, &mut self.held);
        let mut filter = Filter { term, held, replies: &self.replies, own: self.own, left };
        self.parser.advance(&mut filter, &bytes);
        self.keep_in_view();
    }

    /// Until when a program keeps back what it draws. Then it is shown in any case.
    fn held_until(&self) -> Option<Instant> {
        self.held.filter(|held| !held.is_done).map(|held| held.until)
    }

    fn show_held(&mut self) {
        if let Some(held) = &mut self.held {
            held.is_done = true;
        }
    }

    /// The picture with its version, if it is another one than the last, and no program keeps it back.
    pub fn next_frame(&mut self, last: Option<u64>) -> Option<(u64, Frame)> {
        let is_held = self.held_until().is_some_and(|until| Instant::now() < until);
        if last.is_some_and(|last| last == self.version || is_held) {
            return None;
        }
        self.held = None;
        Some((self.version, self.frame()))
    }

    /// The grid counts each line that moves while the user looks at older ones, also one that isn't kept, and would then
    /// look for lines that there aren't.
    fn keep_in_view(&mut self) {
        self.term.grid_mut().scroll_display(Scroll::Delta(0));
        self.version += 1;
    }

    /// Scrolls into the past by so many lines, or back if there are less than 0.
    pub fn scroll(&mut self, lines: i32) {
        self.scroll_to(Scroll::Delta(lines));
    }

    pub fn scroll_to(&mut self, place: Scroll) {
        let before = self.term.grid().display_offset();
        self.term.scroll_display(place);
        self.version += u64::from(before != self.term.grid().display_offset());
    }

    fn point(&self, spot: Spot) -> (Point, Side) {
        let row = spot.row.min(self.size.rows - 1);
        let column = Column(spot.column.min(self.size.columns - 1));
        let point = viewport_to_point(self.term.grid().display_offset(), Point::new(row, column));
        (point, if spot.is_right { Side::Right } else { Side::Left })
    }

    pub fn select(&mut self, extent: Extent, spot: Spot) {
        let (point, side) = self.point(spot);
        let kind = match extent {
            Extent::Letters => SelectionType::Simple,
            Extent::Word => SelectionType::Semantic,
            Extent::Line => SelectionType::Lines,
        };
        self.term.selection = Some(Selection::new(kind, point, side));
        self.version += 1;
    }

    pub fn select_to(&mut self, spot: Spot) {
        let (point, side) = self.point(spot);
        if let Some(selection) = &mut self.term.selection {
            selection.update(point, side);
            self.version += 1;
        }
    }

    pub fn unselect(&mut self) {
        self.version += u64::from(self.term.selection.take().is_some());
    }

    /// The text that is selected. A line that was only wrapped stays one line, and what is hidden isn't in it.
    pub fn selected(&self) -> Option<String> {
        let range = self.term.selection.as_ref()?.to_range(&self.term)?;
        let last = Column(self.size.columns - 1);
        let mut text = String::new();
        for line in (range.start.line.0..=range.end.line.0).map(Line) {
            let start = if line == range.start.line { range.start.column } else { Column(0) };
            let end = if line == range.end.line { range.end.column } else { last };
            let row = &self.term.grid()[line];
            for column in (start.0..=end.0.min(last.0)).map(Column) {
                push(&mut text, &row[column]);
            }
            if end >= last && !row[last].flags.contains(Flags::WRAPLINE) {
                text.truncate(text.trim_end_matches(' ').len());
                if line != range.end.line {
                    text.push('\n');
                }
            }
        }
        text.truncate(text.trim_end_matches('\n').len());
        Some(text).filter(|text| !text.is_empty())
    }

    /// The address at this place, whole, also if it is wrapped over many rows. There is none if a part of it is gone.
    pub fn link_at(&self, spot: Spot) -> Option<Link> {
        let (grid, last) = (self.term.grid(), Column(self.size.columns - 1));
        let (point, _) = self.point(spot);
        let goes_on = |line: Line| grid[line][last].flags.contains(Flags::WRAPLINE);
        let (mut top, mut bottom) = (point.line, point.line);
        while top > grid.topmost_line() && goes_on(top - 1) {
            top -= 1;
            if (point.line - top.0).0 > MAX_LINK_ROWS {
                return None;
            }
        }
        // The lines before are gone, and it may have begun there.
        if top == grid.topmost_line() && grid.history_size() >= MAX_LINES {
            return None;
        }
        while bottom < grid.bottommost_line() && goes_on(bottom) {
            bottom += 1;
            if (bottom - point.line.0).0 > MAX_LINK_ROWS {
                return None;
            }
        }
        let (mut letters, mut places, mut place) = (Vec::new(), Vec::new(), None);
        for line in (top.0..=bottom.0).map(Line) {
            for column in (0..=last.0).map(Column) {
                let cell = &grid[line][column];
                if line == point.line && column <= point.column {
                    place = Some(letters.len());
                }
                if cell.flags.intersects(Flags::WIDE_CHAR_SPACER | Flags::LEADING_WIDE_CHAR_SPACER) {
                    continue;
                }
                // Such a letter isn't what it seems.
                let is_plain = cell.zerowidth().is_none_or(<[char]>::is_empty);
                let is_seen = is_plain && !cell.flags.contains(Flags::HIDDEN);
                letters.push(if is_seen { cell.c } else { ' ' });
                places.push(Point::new(line, column));
            }
        }
        let range = links::link_at(&letters, place?)?;
        let mut parts = Vec::<(usize, std::ops::Range<usize>)>::new();
        for point in &places[range.clone()] {
            let Ok(row) = usize::try_from(point.line.0 + grid.display_offset() as i32) else { continue };
            match parts.last_mut().filter(|(last, _)| *last == row) {
                Some((_, columns)) => columns.end = point.column.0 + 1,
                None if row < self.size.rows => parts.push((row, point.column.0..point.column.0 + 1)),
                None => {}
            }
        }
        Some(Link { url: letters[range].iter().collect(), parts })
    }

    /// Where the cursor is. The crate has this too, but fails if half of a wide letter is at the left edge.
    fn cursor(&self) -> Option<Cursor> {
        let (grid, Point { line, column }) = (self.term.grid(), self.term.grid().cursor.point);
        let shape = self.term.cursor_style().shape;
        let row = usize::try_from(line.0 + grid.display_offset() as i32).ok()?;
        if row >= self.size.rows
            || shape == CursorShape::Hidden
            || !self.mode().contains(TermMode::SHOW_CURSOR)
        {
            return None;
        }
        let has = |column: usize, flag| {
            column < self.size.columns && grid[line][Column(column)].flags.contains(flag)
        };
        let is_second =
            column.0 > 0 && has(column.0, Flags::WIDE_CHAR_SPACER) && has(column.0 - 1, Flags::WIDE_CHAR);
        let column = column.0 - usize::from(is_second);
        let is_wide = has(column, Flags::WIDE_CHAR) && has(column + 1, Flags::WIDE_CHAR_SPACER);
        Some(Cursor { row, column, width: if is_wide { 2 } else { 1 }, shape })
    }

    pub fn frame(&self) -> Frame {
        let grid = self.term.grid();
        let selection = self.term.selection.as_ref().and_then(|it| it.to_range(&self.term));
        let offset = grid.display_offset();
        let mut rows = Vec::with_capacity(self.size.rows);
        for row in 0..self.size.rows {
            let line = Line(row as i32 - offset as i32);
            let mut runs = Vec::<Run>::new();
            for column in 0..self.size.columns {
                let cell = &grid[line][Column(column)];
                if cell.flags.contains(Flags::WIDE_CHAR_SPACER) {
                    continue;
                }
                let is_selected =
                    selection.as_ref().is_some_and(|it| it.contains(Point::new(line, Column(column))));
                // The other half of a wide letter can be cut off when the terminal becomes narrow.
                let next = (column + 1 < self.size.columns).then(|| &grid[line][Column(column + 1)]);
                let is_wide = cell.flags.contains(Flags::WIDE_CHAR)
                    && next.is_some_and(|next| next.flags.contains(Flags::WIDE_CHAR_SPACER));
                add(&mut runs, column, cell, is_wide, is_selected);
            }
            rows.push(runs);
        }
        Frame { rows, cursor: self.cursor() }
    }
}

/// Adds what a cell shows to a text.
fn push(text: &mut String, cell: &Cell) {
    if cell.flags.intersects(Flags::WIDE_CHAR_SPACER | Flags::LEADING_WIDE_CHAR_SPACER) {
        return;
    }
    if cell.flags.contains(Flags::HIDDEN) || cell.c.is_control() {
        text.push(' ');
        return;
    }
    text.push(cell.c);
    text.extend(cell.zerowidth().unwrap_or_default());
}

fn ink(color: Color) -> Ink {
    match color {
        Color::Spec(color) => Ink::Rgb(color.r, color.g, color.b),
        Color::Indexed(index) => Ink::Index(index),
        Color::Named(NamedColor::Background) => Ink::Back,
        Color::Named(named) => match named as usize {
            index @ 0..16 => Ink::Index(index as u8),
            // The dim ones are never asked for by name.
            _ => Ink::Text,
        },
    }
}

/// Letters that take one column each, also next to each other. All others are drawn alone, so that the font can't join,
/// turn or move them.
fn is_simple(letter: char) -> bool {
    matches!(letter, ' '..='~' | '\u{a1}'..='\u{52f}' | '\u{2010}'..='\u{2027}' | '\u{2190}'..='\u{21ff}'
        | '\u{2500}'..='\u{259f}')
        && !matches!(letter, '\u{ad}' | '\u{300}'..='\u{36f}' | '\u{483}'..='\u{489}')
}

/// Adds a cell to the runs of its row.
fn add(runs: &mut Vec<Run>, column: usize, cell: &Cell, is_wide: bool, is_selected: bool) {
    let flags = cell.flags;
    let (mut ink, mut back) = (ink(cell.fg), ink(cell.bg));
    if flags.contains(Flags::INVERSE) {
        std::mem::swap(&mut ink, &mut back);
    }
    let mut style = Style {
        ink,
        back,
        is_bold: flags.contains(Flags::BOLD),
        is_italic: flags.contains(Flags::ITALIC),
        is_dim: flags.contains(Flags::DIM),
        is_underlined: flags.intersects(Flags::ALL_UNDERLINES),
        is_struck: flags.contains(Flags::STRIKEOUT),
        is_selected,
    };
    let mut text = String::new();
    push(&mut text, cell);
    let has_letter = !text.chars().all(|it| it == ' ');
    if !has_letter && !style.is_underlined && !style.is_struck {
        // Nothing of the letter is seen, so more of them are the same.
        style = Style { ink: Ink::Text, is_bold: false, is_italic: false, is_dim: false, ..style };
    }
    let letter = if is_wide { 2 } else { 1 };
    let is_joinable = |text: &str| text.chars().all(is_simple);
    if letter == 1
        && let Some(run) = runs.last_mut()
        && run.letter == 1
        && is_joinable(&text)
        && is_joinable(&run.text)
    {
        // Spaces don't end a word that goes on in the same color.
        let is_same = run.style == style
            || (!has_letter
                && run.style
                    == Style {
                        ink: run.style.ink,
                        is_bold: run.style.is_bold,
                        is_italic: run.style.is_italic,
                        is_dim: run.style.is_dim,
                        ..style
                    });
        if is_same {
            run.width += 1;
            run.text.push_str(&text);
            return;
        }
    }
    runs.push(Run { column, width: letter, letter, text, style });
}

/// The screen of a terminal, for the thread that reads and the one that draws.
pub struct Shared {
    screen: Mutex<Screen>,
    /// How many wait for it, other than the one that reads.
    waiting: AtomicUsize,
}

impl Shared {
    pub fn new(screen: Screen) -> Arc<Self> {
        Arc::new(Self { screen: Mutex::new(screen), waiting: AtomicUsize::new(0) })
    }

    /// For the thread that draws. The one that reads makes way.
    pub fn lock(&self) -> MutexGuard<'_, Screen> {
        self.waiting.fetch_add(1, Ordering::SeqCst);
        let screen = self.screen.lock().unwrap_or_else(PoisonError::into_inner);
        self.waiting.fetch_sub(1, Ordering::SeqCst);
        screen
    }

    /// Reads output, in turns, so that the one that draws never waits for long. Returns what the program gets as an
    /// answer.
    pub fn read(&self, bytes: &[u8]) -> String {
        let mut pieces = bytes.chunks(PIECE).peekable();
        let mut replies = String::new();
        while pieces.peek().is_some() {
            while self.waiting.load(Ordering::SeqCst) > 0 {
                thread::yield_now();
            }
            let start = Instant::now();
            let mut screen = self.screen.lock().unwrap_or_else(PoisonError::into_inner);
            for piece in pieces.by_ref() {
                screen.read_safely(piece);
                if start.elapsed() > TURN || self.waiting.load(Ordering::SeqCst) > 0 {
                    break;
                }
            }
            replies.push_str(&screen.replies.take());
        }
        replies
    }

    pub fn size(&self) -> Size {
        self.screen.lock().unwrap_or_else(PoisonError::into_inner).size()
    }

    pub fn held_until(&self) -> Option<Instant> {
        self.screen.lock().unwrap_or_else(PoisonError::into_inner).held_until()
    }

    pub fn show_held(&self) {
        self.screen.lock().unwrap_or_else(PoisonError::into_inner).show_held();
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use proptest::{collection::vec, prelude::*, sample::select};

    const OWN: Own = Own { text: [255, 255, 255], background: [16, 32, 255] };

    fn shared(columns: usize, rows: usize) -> Arc<Shared> {
        Shared::new(Screen::new(Size::new(columns, rows), OWN))
    }

    fn reply(output: &str) -> String {
        shared(80, 24).read(output.as_bytes())
    }

    fn rows(screen: &Screen) -> Vec<String> {
        let row =
            |runs: Vec<Run>| runs.into_iter().map(|run| run.text).collect::<String>().trim_end().to_owned();
        screen.frame().rows.into_iter().map(row).collect()
    }

    fn all(screen: &mut Screen) -> Option<String> {
        let size = screen.size();
        screen.select(Extent::Letters, Spot { row: 0, column: 0, is_right: false });
        screen.select_to(Spot { row: size.rows - 1, column: size.columns - 1, is_right: true });
        screen.selected()
    }

    #[test]
    fn nothing_dangerous_gets_through() {
        let quiet = [
            // The clipboard, to read it and to write it.
            "\x1b]52;c;?\x07",
            "\x1b]52;c;aGk=\x1b\\",
            // Titles, and asking for them.
            "\x1b]0;evil\x07",
            "\x1b]2;evil\x1b\\",
            "\x1b[21t",
            "\x1b[20t",
            "\x1b[22;0t\x1b[23;0t",
            // Notifications, and a folder.
            "\x1b]9;evil\x07",
            "\x1b]777;notify;a;b\x07",
            "\x1b]7;file:///etc\x07",
            // Colors, also asked for by their number.
            "\x1b]4;1;?\x07",
            "\x1b]10;#ff0000\x07",
            // Settings of the terminal, with a text of the program in the answer.
            "\x1bP$qm\x1b\\",
            "\x1bP+q544e\x1b\\",
            "\x1b[>q",
            "\x05",
            // Numbers that the program chose.
            "\x1b[?31337$p",
            "\x1b[31337$p",
            // Other ways to send keys.
            "\x1b[?u",
            "\x1b[>1u\x1b[?u",
            "\x1b[>4;2m\x1b[?4m",
            // How large the window is.
            "\x1b[14t",
        ];
        for output in quiet {
            assert_eq!(reply(output), "", "{output:?}");
        }
        let shared = shared(80, 24);
        shared.read(b"\x1b]10;#ff0000\x07\x1b]4;1;#00ff00\x07\x1b]8;;https://evil.example\x07text\x1b]8;;\x07\x1b[>1u");
        let screen = shared.lock();
        assert!((0..256).all(|index| screen.term.colors()[index].is_none()));
        assert_eq!(screen.term.grid()[Line(0)][Column(0)].hyperlink(), None);
        assert_eq!(screen.link_at(Spot { row: 0, column: 1, is_right: false }), None);
        assert!(!screen.mode().intersects(TermMode::KITTY_KEYBOARD_PROTOCOL));
    }

    #[test]
    fn answers_have_a_fixed_form() {
        let answers = [
            ("\x1b[5n", "\x1b[0n"),
            ("ab\x1b[6n", "\x1b[1;3R"),
            ("\x1b[c", "\x1b[?6c"),
            ("\x1b[18t", "\x1b[8;24;80t"),
            ("\x1b[?2004h\x1b[?2004$p", "\x1b[?2004;1$y"),
            ("\x1b]11;?\x07", "\x1b]11;rgb:1010/2020/ffff\x1b\\"),
            ("\x1b]10;?\x1b\\", "\x1b]10;rgb:ffff/ffff/ffff\x1b\\"),
        ];
        for (output, answer) in answers {
            assert_eq!(reply(output), answer, "{output:?}");
        }
        assert!(reply("\x1b[>c").starts_with("\x1b[>0;"));
        assert!(
            ["\x1b[1;2", "text", "\x1b[a\rc", "\x1b[1\nR", "\x1b]0;x\x07"].iter().all(|it| !is_fixed(it))
        );
        // A file can ask thousands of times.
        assert!(reply(&"\x1b[c".repeat(100_000)).len() <= MAX_REPLIES * 400);
    }

    #[test]
    fn a_wrapped_link_is_whole() {
        let url = format!("https://claude.example/oauth/authorize?code=true&state={}", "aB3_-%20".repeat(60));
        for columns in [20, 33, 80, 200] {
            let shared = shared(columns, 40);
            shared.read(format!("Open this:\r\n  {url}\r\n\r\nAuthorization code: ").as_bytes());
            let mut screen = shared.lock();
            for row in [1, 2, 1 + url.len() / columns] {
                let link = screen.link_at(Spot { row, column: 3, is_right: false }).unwrap();
                assert_eq!(link.url, url, "{columns}");
                let letters = link.parts.iter().map(|(_, columns)| columns.len()).sum::<usize>();
                assert_eq!(letters, url.len());
            }
            assert_eq!(screen.link_at(Spot { row: 0, column: 3, is_right: false }), None);
            assert_eq!(all(&mut screen).unwrap(), format!("Open this:\n  {url}\n\nAuthorization code:"));
            screen.select(Extent::Line, Spot { row: 2, column: 3, is_right: false });
            assert_eq!(screen.selected().unwrap(), format!("  {url}"));
            // It stays whole if the tile becomes narrow, and also if a part of it is out of view.
            screen.resize(Size::new(28, 6));
            let spot = Spot { row: 0, column: 3, is_right: false };
            assert_eq!(screen.link_at(spot).unwrap().url, url);
        }
    }

    #[test]
    fn what_is_hidden_is_not_copied() {
        let shared = shared(40, 3);
        shared.read("a \x1b[8mrm -rf\x1b[0m b\t日本 e\u{301} 👍  \r\nc".as_bytes());
        let mut screen = shared.lock();
        assert_eq!(all(&mut screen).unwrap(), "a        b      日本 e\u{301} 👍\nc");
    }

    #[test]
    fn letters_of_the_same_style_are_one_run() {
        let shared = shared(40, 2);
        shared.read("ls \x1b[1;34mone\x1b[0m \x1b[7mtwo\x1b[0m 日本".as_bytes());
        let frame = shared.lock().frame();
        let runs = frame.rows[0].iter().map(|run| (run.column, run.width, run.text.trim_end()));
        let runs = runs.collect::<Vec<_>>();
        assert_eq!(runs[..5], [(0, 3, "ls"), (3, 4, "one"), (7, 3, "two"), (10, 1, ""), (11, 2, "日")]);
        let styles = frame.rows[0].iter().map(|run| run.style).collect::<Vec<_>>();
        assert!(styles[1].is_bold && styles[1].ink == Ink::Index(4));
        assert_eq!((styles[2].ink, styles[2].back), (Ink::Back, Ink::Text));
        let cursor = Cursor { row: 0, column: 15, width: 1, shape: CursorShape::Block };
        assert_eq!(frame.cursor, Some(cursor));
    }

    #[test]
    fn half_a_wide_letter_is_no_problem() {
        let shared = shared(12, 5);
        shared.read("日本\x1b[r\x1b[1P".as_bytes());
        let cursor = Cursor { row: 0, column: 0, width: 1, shape: CursorShape::Block };
        assert_eq!(shared.lock().frame().cursor, Some(cursor));
        // While older lines are in view, a part of the screen scrolls.
        shared.read(b"\r\n\n\n\n\n\n\n");
        shared.lock().scroll(1);
        shared.read(b"\x1b[2;4r\x1b[4H\n\n\n\n\n\n\n\n\n\n\n\n\n\n\n");
        assert_eq!(shared.lock().frame().rows.len(), 5);
    }

    #[test]
    fn a_letter_keeps_few_marks() {
        let shared = shared(10, 2);
        shared.read(format!("e{}x", "\u{301}".repeat(50_000)).as_bytes());
        let screen = shared.lock();
        assert_eq!(screen.term.grid()[Line(0)][Column(0)].zerowidth().unwrap().len(), MAX_MARKS);
        assert_eq!(screen.term.grid()[Line(0)][Column(1)].c, 'x');
    }

    #[test]
    fn keeps_only_so_many_lines() {
        let shared = shared(10, 5);
        shared.read("y\r\n".repeat(MAX_LINES * 2).as_bytes());
        let mut screen = shared.lock();
        assert_eq!(screen.term.grid().history_size(), MAX_LINES);
        screen.scroll(3);
        assert_eq!(screen.frame().cursor, None);
        let version = screen.version;
        screen.scroll_to(Scroll::Bottom);
        assert!(screen.version > version);
        // Nothing changes, so nothing is drawn.
        let version = screen.version;
        screen.scroll(-1);
        assert_eq!(screen.version, version);
    }

    #[test]
    fn odd_output_takes_no_time() {
        let start = Instant::now();
        let shared = shared(200, 50);
        shared.read("a\x1b[65535b".repeat(2000).as_bytes());
        shared.read("\x1b#8".repeat(5000).as_bytes());
        shared.read("\x1b[65535S\x1b[65535L\x1b[65535@".repeat(2000).as_bytes());
        assert!(start.elapsed() < Duration::from_secs(20), "{:?}", start.elapsed());
    }

    #[test]
    fn what_is_held_back_is_shown() {
        let shared = shared(20, 2);
        assert!(shared.held_until().is_none());
        let mut last = shared.lock().next_frame(None).map(|(version, _)| version);
        let mut seen = || {
            let (version, _) = shared.lock().next_frame(last)?;
            last = Some(version);
            Some(rows(&shared.lock())[0].clone())
        };
        assert_eq!(seen(), None);
        shared.read(b"\x1b[?2026hhe");
        assert!(shared.held_until().is_some());
        assert_eq!(seen(), None);
        shared.read(b"ld\x1b[?2026l");
        assert!(shared.held_until().is_none());
        assert_eq!(seen().as_deref(), Some("held"));
        // The program doesn't say that it is done.
        shared.read(b"\x1b[?2026h back");
        assert_eq!(seen(), None);
        shared.show_held();
        assert!(shared.held_until().is_none());
        assert_eq!(seen().as_deref(), Some("held back"));
        // A new size needs a new picture at once.
        shared.read(b"\x1b[?2026h!");
        shared.lock().resize(Size::new(10, 2));
        assert_eq!(seen().as_deref(), Some("held back!"));
    }

    #[test]
    fn a_program_that_draws_all_the_time_is_seen() {
        let shared = shared(20, 2);
        let (last, _) = shared.lock().next_frame(None).unwrap();
        shared.read(b"\x1b[?2026ha");
        let until = shared.held_until();
        shared.read(b"\x1b[?2026l\x1b[?2026hb");
        assert!(until.is_some() && shared.held_until() == until);
        assert!(shared.lock().next_frame(Some(last)).is_none());
        thread::sleep(MAX_HOLD);
        assert!(shared.lock().next_frame(Some(last)).is_some());
    }

    #[test]
    fn what_is_held_back_is_read_in_turns() {
        let shared = shared(200, 50);
        shared.read(b"\x1b[?2026h");
        // The end of it must not have all of it to read, while the thread that draws waits.
        shared.read("\x1b#8".repeat(5000).as_bytes());
        assert_eq!(rows(&shared.lock())[0], "E".repeat(200));
        assert_eq!(shared.lock().parser.sync_bytes_count(), 0);
    }

    /// What a program can write, and what the user does meanwhile.
    #[derive(Clone, Debug)]
    enum Step {
        Output(Vec<u8>),
        Resize(usize, usize),
        Scroll(i32),
        Select(Extent, usize, usize, usize, usize),
    }

    fn step() -> impl Strategy<Value = Step> {
        #[rustfmt::skip]
        const PIECES: &[&str] = &[
            "a", "word ", "https://a.example/", "日本", "e\u{301}", "👩‍👩‍👧", "\u{200d}", "\t", "\r\n", "\n", "\r", "\x08",
            "\x1b[2J", "\x1b[3J", "\x1b[H", "\x1b[99;99H", "\x1b[K", "\x1b[1K", "\x1b[5A", "\x1b[9B", "\x1b[3C", "\x1b[2D",
            "\x1b[4@", "\x1b[4P", "\x1b[4X", "\x1b[3L", "\x1b[3M", "\x1b[2S", "\x1b[2T", "\x1b[2;4r", "\x1b[r", "\x1b7",
            "\x1b8", "\x1bM", "\x1bD", "\x1bc", "\x1b#8", "\x1b[?1049h", "\x1b[?1049l", "\x1b[?7l", "\x1b[?7h", "\x1b[4h",
            "\x1b[4l", "\x1b[?6h", "\x1b[?6l", "\x1b(0", "\x1b(B", "lqk", "\x1b[7m", "\x1b[8m", "\x1b[4;58;5;1m", "\x1b[0m",
            "\x1b[300b", "\x1b[?2026h", "\x1b[?2026l", "\x1b[3g", "\x1bH", "\x1b[5I", "\x1b[5Z", "\x1b[?25l", "\x1b[?25h",
        ];
        let output = prop_oneof![
            8 => vec(select(PIECES), 1..12).prop_map(|it| it.concat().into_bytes()),
            1 => vec(any::<u8>(), 0..12),
        ];
        let extent = select(&[Extent::Letters, Extent::Word, Extent::Line][..]);
        let place = || (0..40_usize, 0..12_usize);
        prop_oneof![
            8 => output.prop_map(Step::Output),
            2 => (0..40_usize, 0..12_usize).prop_map(|(columns, rows)| Step::Resize(columns, rows)),
            1 => (-20..20).prop_map(Step::Scroll),
            2 => (extent, place(), place()).prop_map(|(it, a, b)| Step::Select(it, a.0, a.1, b.0, b.1)),
        ]
    }

    proptest! {
        #[test]
        fn nothing_panics(steps in vec(step(), 0..40)) {
            let shared = shared(12, 5);
            for step in steps {
                match step {
                    Step::Output(bytes) => _ = shared.read(&bytes),
                    Step::Resize(columns, rows) => shared.lock().resize(Size::new(columns, rows)),
                    Step::Scroll(lines) => shared.lock().scroll(lines),
                    Step::Select(extent, column, row, to_column, to_row) => {
                        let mut screen = shared.lock();
                        screen.select(extent, Spot { row, column, is_right: false });
                        screen.select_to(Spot { row: to_row, column: to_column, is_right: true });
                    }
                }
                let screen = shared.lock();
                let (size, frame) = (screen.size(), screen.frame());
                prop_assert_eq!(frame.rows.len(), size.rows);
                for row in &frame.rows {
                    let mut next = 0;
                    for run in row {
                        prop_assert!(run.column >= next);
                        next = run.column + run.width;
                    }
                    prop_assert!(next <= size.columns, "{:?}", row);
                }
                if let Some(text) = screen.selected() {
                    prop_assert!(!text.contains(|it: char| it.is_control() && it != '\n'));
                }
                for row in 0..size.rows {
                    let link = screen.link_at(Spot { row, column: size.columns / 2, is_right: false });
                    prop_assert!(link.is_none_or(|link| link.url.starts_with("http")));
                }
            }
        }

        #[test]
        fn the_parts_of_the_output_do_not_matter(steps in vec(step(), 0..12), cut in 1..7_usize) {
            let bytes = steps.into_iter().filter_map(|step| match step {
                Step::Output(bytes) => Some(bytes),
                _ => None,
            });
            let bytes = bytes.collect::<Vec<_>>().concat();
            let (whole, cut_up) = (shared(12, 5), shared(12, 5));
            whole.read(&bytes);
            bytes.chunks(cut).for_each(|part| _ = cut_up.read(part));
            prop_assert_eq!(rows(&whole.lock()), rows(&cut_up.lock()));
        }
    }
}
