//! Who gets how much of a tile. The message box and what Hermes asks come first, and all else gives way.

use super::{ChatView, cards::LEAST_BAR};
use gpui::{App, Bounds, Context, Pixels, Rems, Window, px, rems};

/// Where the children of an element are.
pub(super) type Parts = Vec<Bounds<Pixels>>;

/// A tile has no space for the line of the to-do list if it is lower than this: the message box with the line about
/// access to the computer, what Hermes does now, and the line itself.
const LEAST: Rems = rems(13.);

/// The least height of a card with a question and its choices, with the space below it.
const CARD: Rems = rems(12.);

/// No more is kept free for a card. A higher one scrolls with what is below it.
const MOST_CARD: Rems = rems(20.);

/// What is above the message box besides the cards and the queue: what Hermes does now, the line of the to-do list, and
/// the space around them.
const ABOVE: Rems = rems(5.5);

/// The space around the message box and the cards, and between them.
const AROUND: Rems = rems(1.75);

/// What the message box has besides its text: its padding, and the buttons with the space above them.
const BOX: Rems = rems(3.);

/// The space below what else is in the message box.
const GAP: Rems = rems(0.5);

/// The line about access to the computer, or one about the microphone or the voice, with the space below it.
const ACCESS: Rems = rems(1.75);

/// The space below the message box, which is a part of `AROUND`.
pub const BELOW: Rems = rems(1.);

/// The status line, which takes the place of that space, and needs more than it.
pub const STATUS: Rems = rems(2.125);

/// What is in the place of the messages needs this for its title.
const TITLE: Rems = rems(4.);

/// A line of the draft.
const LINE: Rems = rems(1.25);

/// How high an item of the to-do list is at least.
const ITEM: Rems = rems(1.25);

/// How many lines of a draft are always there, and how many at most.
const LEAST_ROWS: usize = 3;
pub(super) const MOST_ROWS: usize = 10;

/// How high the parts of the tile were when it was drawn the last time. What is decided here never changes what is
/// decided from it, or parts would come and go.
#[derive(Clone, Copy, Default, PartialEq)]
pub(super) struct Drawn {
    /// All of it, without the bar for searching.
    pub tile: Option<Pixels>,
    /// How wide it is.
    pub width: Option<Pixels>,
    /// The errors above the message box, with the space below them.
    problems: Pixels,
    /// The text that the user writes, as much of it as is in view.
    pub text: Pixels,
    /// What else is in the message box, such as files and what runs in the background.
    pub extras: Pixels,
    /// The part of that which the files have, and all that they need.
    pub files: Pixels,
    pub all_files: Pixels,
    /// The part which the list of what runs in the background has.
    pub work: Pixels,
    /// All items of the to-do list, also those that aren't in view.
    pub items: Pixels,
    /// How wide the place for the name of the model is.
    pub model: Option<Pixels>,
    /// How wide the place for the limits of the plan is.
    pub limits: Option<Pixels>,
    /// There is no space for the status line without making something else smaller.
    is_squeezed: bool,
    /// The messages have so little space that nothing in their place can be read.
    pub is_flat: bool,
}

/// What else the tile has now.
#[derive(Clone, Copy, Default)]
pub(super) struct Wants {
    pub has_cards: bool,
    /// The least height of the question of Hermes, or nothing.
    pub question: Pixels,
    pub has_access: bool,
    /// How many lines there are about the microphone and the voice. Each is as high as the one about access.
    pub voice_lines: usize,
    /// How high the list of what runs in the background is, if it is open.
    pub work: Pixels,
}

/// What the parts of the message box get.
#[derive(Clone, Copy, Debug, PartialEq)]
pub(super) struct Share {
    /// The message box has only the lines about access and the voice, the text and the button that sends. All else
    /// scrolls with the cards.
    pub is_tight: bool,
    pub rows: usize,
    /// How high these can get.
    pub files: Pixels,
    pub work: Pixels,
}

/// How much more height the status line needs than the space that is below the message box anyway.
fn status_needs(rem: Pixels) -> Pixels {
    STATUS.to_pixels(rem) - BELOW.to_pixels(rem)
}

impl Drawn {
    /// Shares the tile out: first the least of everything, then more lines of the draft, more files, and more of what
    /// runs in the background.
    pub fn share(&self, wants: Wants, rem: Pixels) -> Share {
        let line = LINE.to_pixels(rem);
        let whole = Share { is_tight: false, rows: MOST_ROWS, files: Pixels::MAX, work: Pixels::MAX };
        let Some(tile) = self.tile else { return whole };
        let text = self.text.min(line * LEAST_ROWS as f32 + px(16.));
        let (files, work) = (self.all_files.min(LEAST_BAR), wants.work.min(LEAST_BAR));
        let question = wants.question + GAP.to_pixels(rem);
        let card = match wants.has_cards {
            true => question.min(MOST_CARD.to_pixels(rem)).max(CARD.to_pixels(rem)),
            false => Pixels::ZERO,
        };
        let least = self.around_text(wants, rem) + text + files + work;
        let space = tile - AROUND.to_pixels(rem) - card - least;
        if space < Pixels::ZERO {
            return Share { is_tight: true, rows: LEAST_ROWS, ..whole };
        }
        let rows = (LEAST_ROWS + (space / line) as usize).min(MOST_ROWS);
        let space = (space - (self.text - text)).max(Pixels::ZERO);
        let more_files = (self.all_files - files).min(space);
        Share { is_tight: false, rows, files: files + space, work: work + space - more_files }
    }

    /// The message box with the errors above it, but without its text, the files and the list of what runs.
    fn around_text(&self, wants: Wants, rem: Pixels) -> Pixels {
        let lines = wants.voice_lines + usize::from(wants.has_access);
        let lines = ACCESS.to_pixels(rem) * lines as f32;
        let gap = if self.extras > Pixels::ZERO { GAP.to_pixels(rem) } else { Pixels::ZERO };
        let extras = self.extras + gap - self.files - self.work;
        BOX.to_pixels(rem) + px(2.) + lines + self.problems + extras
    }

    /// What is left for the to-do list once everything else has its space. If it is less than nothing, there is no space
    /// for its line either. `queue` is how high the queue wants to be, so that the line goes before a message of it does.
    pub fn space(&self, wants: Wants, queue: Pixels, rem: Pixels) -> Pixels {
        let Some(tile) = self.tile else { return Pixels::ZERO };
        let card = if wants.has_cards { CARD.to_pixels(rem) } else { Pixels::ZERO };
        let below = self.around_text(wants, rem) + self.text + self.files + self.work;
        tile - LEAST.to_pixels(rem).max(ABOVE.to_pixels(rem) + queue + below + card)
    }

    /// Whether the status line with the limits of the plan is shown. In a low tile there is enough to look at. So it
    /// goes first, before the line of the to-do list does, and before anything gets smaller for it.
    pub fn has_limits(&self, wants: Wants, queue: Pixels, rem: Pixels) -> bool {
        let needed = LINE.to_pixels(rem) + status_needs(rem);
        !self.is_squeezed && self.space(wants, queue, rem) >= needed
    }

    /// Takes over how high the messages are, which have all that nothing else needs. So a card or a list that is higher
    /// than was counted shows here. What is decided from it is the same with the line and without, or it would come and
    /// go: with it, something has to be left of the messages, and without it, more than the line would take.
    fn follow_messages(&mut self, height: Pixels, has_line: bool, rem: Pixels) {
        let least = if has_line { Pixels::ZERO } else { status_needs(rem) };
        self.is_squeezed = height <= least + px(0.5);
        self.is_flat = height < TITLE.to_pixels(rem);
    }

    /// Below this, the to-do list is cut off without a bar that says so. How high its items are is only known once they
    /// were there.
    pub fn least_list(&self, count: usize, rem: Pixels) -> Pixels {
        self.items.max(ITEM.to_pixels(rem) * count as f32).min(LEAST_BAR)
    }
}

impl ChatView {
    /// Remembers how high the tile is, from where its parts are.
    pub(super) fn follow_tile(
        &self,
        has_line: bool,
        rem: Pixels,
        cx: &mut Context<Self>,
    ) -> impl Fn(Parts, &mut Window, &mut App) + 'static {
        self.follow_heights(cx, move |drawn, parts| {
            // The last two are the messages and all that is below them.
            if let [.., messages, last] = parts {
                drawn.tile = Some(last.bottom() - messages.top());
                drawn.width = Some(messages.size.width);
                drawn.follow_messages(messages.size.height, has_line, rem);
            }
        })
    }

    /// Remembers how high the errors are. It comes after all else was drawn, and forgets what isn't there any more.
    pub(super) fn follow_below(
        &self,
        has_extras: bool,
        cx: &mut Context<Self>,
    ) -> impl Fn(Parts, &mut Window, &mut App) + 'static {
        let (has_files, has_work) = (self.shows_files(), self.background.list_height().0 > 0.);
        self.follow_heights(cx, move |drawn, parts| {
            if let (Some(first), Some(last)) = (parts.first(), parts.last()) {
                drawn.problems = last.top() - first.top();
            }
            if !has_files {
                (drawn.files, drawn.all_files) = Default::default();
            }
            if !has_work {
                drawn.work = Pixels::ZERO;
            }
            if !has_extras {
                drawn.extras = Pixels::ZERO;
            }
        })
    }

    /// Remembers something about the only child of an element.
    pub(super) fn follow_height(
        &self,
        cx: &mut Context<Self>,
        set: fn(&mut Drawn, Pixels),
    ) -> impl Fn(Parts, &mut Window, &mut App) + 'static {
        self.follow_heights(cx, move |drawn, parts| {
            set(drawn, parts.first().map_or(Pixels::ZERO, |it| it.size.height));
        })
    }

    /// Remembers how wide the place for the name of the model is.
    pub(super) fn follow_model(
        &self,
        cx: &mut Context<Self>,
    ) -> impl Fn(Parts, &mut Window, &mut App) + 'static {
        self.follow_heights(cx, |drawn, parts| drawn.model = parts.first().map(|it| it.size.width))
    }

    /// Remembers how wide the place for the limits of the plan is.
    pub(super) fn follow_limits(
        &self,
        cx: &mut Context<Self>,
    ) -> impl Fn(Parts, &mut Window, &mut App) + 'static {
        self.follow_heights(cx, |drawn, parts| drawn.limits = parts.first().map(|it| it.size.width))
    }

    fn follow_heights(
        &self,
        cx: &mut Context<Self>,
        read: impl Fn(&mut Drawn, &[Bounds<Pixels>]) + 'static,
    ) -> impl Fn(Parts, &mut Window, &mut App) + 'static {
        let this = cx.weak_entity();
        move |parts, window, cx| {
            let has_changed = this.update(cx, |this, _| {
                let before = this.sizes;
                read(&mut this.sizes, &parts);
                this.sizes != before
            });
            if has_changed.unwrap_or(false) {
                window.on_next_frame(|window, _| window.refresh());
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const REM: Pixels = px(16.);

    fn height(rem: f32) -> Pixels {
        rems(rem).to_pixels(REM)
    }

    /// An empty message box has one line. The tile is in rems.
    fn drawn(tile: f32, rows: usize) -> Drawn {
        let text = height(1.25) * rows as f32 + px(16.);
        Drawn { tile: Some(height(tile)), text, ..Drawn::default() }
    }

    fn wants(has_cards: bool) -> Wants {
        Wants { has_cards, ..Wants::default() }
    }

    fn has_line(tile: f32, rows: usize, has_cards: bool) -> bool {
        drawn(tile, rows).space(wants(has_cards), Pixels::ZERO, REM) >= Pixels::ZERO
    }

    #[test]
    fn the_line_gives_way_to_what_is_below_it() {
        // An empty message box. Its tile keeps the space for the line about access to the computer.
        assert!(has_line(13., 1, false));
        assert!(!has_line(12.9, 1, false));
        // A long draft, or as much of files or of what runs in the background.
        assert!(!has_line(13., 10, false));
        assert!(!has_line(22., 10, false));
        assert!(has_line(22.5, 10, false));
    }

    #[test]
    fn a_card_needs_its_space_too() {
        assert!(has_line(23., 1, true));
        assert!(!has_line(22.8, 1, true));
        assert!(!has_line(23., 10, true), "with a long draft");
        assert!(has_line(23., 10, false), "without the card");
    }

    #[test]
    fn the_line_goes_before_the_queue_scrolls() {
        let has_line =
            |tile, has_cards| drawn(tile, 1).space(wants(has_cards), height(6.), REM) >= Pixels::ZERO;
        assert!(has_line(17., false) && !has_line(16.8, false));
        assert!(has_line(29., true) && !has_line(28.8, true), "a card needs its space besides");
    }

    #[test]
    fn the_limits_go_first() {
        let has_limits = |tile, rows, cards| drawn(tile, rows).has_limits(wants(cards), Pixels::ZERO, REM);
        // Its own line and what it needs more than the space below the box.
        assert!(has_limits(15.375, 1, false) && !has_limits(15.3, 1, false));
        assert!(has_limits(25.25, 1, true) && !has_limits(25.2, 1, true), "a card needs its space");
        for tile in (80..700).map(|it| it as f32 / 16.) {
            for (rows, cards) in [(1, false), (10, false), (1, true), (10, true)] {
                if !has_limits(tile, rows, cards) {
                    continue;
                }
                let share = drawn(tile, rows).share(wants(cards), REM);
                assert!(has_line(tile, rows, cards) && !share.is_tight, "{tile} {rows} {cards}");
                // The line takes no line of the draft, and its height is left beside all that is counted.
                let less = drawn(tile - 1.125, rows);
                let most = less.share(wants(cards), REM).rows;
                assert!(most >= rows.min(share.rows), "{tile} {rows} {cards}");
                assert!(less.space(wants(cards), Pixels::ZERO, REM) >= height(1.25), "{tile} {rows} {cards}");
            }
        }
        assert!(!Drawn::default().has_limits(wants(false), Pixels::ZERO, REM), "before it was drawn");
    }

    #[test]
    fn the_line_goes_before_anything_gets_smaller() {
        // The messages have all that is left. The line needs 18 pixels more than the space below the box.
        let after = |messages: f32, has_line| {
            let mut drawn = drawn(30., 1);
            drawn.follow_messages(px(messages), has_line, REM);
            drawn.has_limits(wants(false), Pixels::ZERO, REM)
        };
        assert!(after(1., true) && !after(0., true), "something else would get smaller");
        assert!(after(19., false) && !after(18., false));
        // At each height, what is decided stays, however the card and the list are counted.
        for spare in (0..400).map(|it| it as f32 / 8.) {
            let mut now = drawn(30., 1);
            let mut seen = Vec::new();
            for _ in 0..4 {
                let has_line = now.has_limits(wants(false), Pixels::ZERO, REM);
                let messages = if has_line { spare - 18. } else { spare };
                now.follow_messages(px(messages.max(0.)), has_line, REM);
                seen.push(now.has_limits(wants(false), Pixels::ZERO, REM));
            }
            assert_eq!(seen[1..], seen[..3], "{spare}");
        }
    }

    #[test]
    fn a_subagent_is_shown_only_with_space_for_its_title() {
        let is_flat = |messages: f32| {
            let mut drawn = Drawn::default();
            drawn.follow_messages(px(messages), false, REM);
            drawn.is_flat
        };
        assert!(is_flat(0.) && is_flat(63.) && !is_flat(64.));
        assert!(!Drawn::default().is_flat, "before it was drawn");
    }

    #[test]
    fn the_list_is_there_whole_or_with_its_bar() {
        let least = |items, count| Drawn { items: px(items), ..Drawn::default() }.least_list(count, REM);
        assert_eq!((least(23., 1), least(2000., 1)), (px(23.), LEAST_BAR));
        assert_eq!((least(0., 2), least(0., 8)), (px(40.), LEAST_BAR), "before it was drawn");
    }

    #[test]
    fn all_of_it_grows_with_the_text() {
        let tile = drawn(23., 10);
        assert!(tile.space(wants(false), Pixels::ZERO, REM) >= Pixels::ZERO);
        assert!(tile.space(wants(false), Pixels::ZERO, px(20.)) < Pixels::ZERO);
        assert!(!drawn(20., 1).share(wants(true), REM).is_tight);
        assert!(drawn(20., 1).share(wants(true), px(20.)).is_tight);
    }

    #[test]
    fn a_draft_gets_lower_for_a_card_but_not_below_three_lines() {
        let rows = |tile, has_cards| drawn(tile, 10).share(wants(has_cards), REM).rows;
        assert_eq!((rows(40., true), rows(20., false)), (10, 10));
        assert_eq!((rows(26., true), rows(20.5, true)), (6, 3));
        assert_eq!((rows(16., true), rows(5., false)), (3, 3));
    }

    #[test]
    fn a_high_question_gets_its_space_up_to_a_limit() {
        let share = |question| drawn(26., 10).share(Wants { question: height(question), ..wants(true) }, REM);
        assert_eq!((share(9.).rows, share(13.5).rows), (6, 4), "a low one gets no less than others");
        assert!(share(18.).is_tight);
        let normal = Wants { question: height(60.), ..wants(true) };
        assert!(!drawn(40., 10).share(normal, REM).is_tight);
    }

    #[test]
    fn a_tight_message_box_has_only_the_text() {
        let is_tight = |tile, has_cards| drawn(tile, 1).share(wants(has_cards), REM).is_tight;
        assert!(!is_tight(20., true) && is_tight(18., true));
        assert!(!is_tight(8., false) && is_tight(6., false));
        let has_access = Wants { has_access: true, ..wants(true) };
        assert!(drawn(20., 1).share(has_access, REM).is_tight);
    }

    #[test]
    fn files_get_their_space_before_the_list_of_what_runs() {
        let wants = Wants { work: height(15.75), ..Wants::default() };
        let all_files = height(8.);
        let share = |tile| Drawn { extras: height(3.), all_files, ..drawn(tile, 1) }.share(wants, REM);
        assert!(share(17.).is_tight);
        for tile in [20., 23., 30., 40.] {
            let Share { is_tight, files, work, .. } = share(tile);
            let used = files.min(all_files) + work.min(wants.work);
            let rest = height(tile) - height(1.75 + 3. + 3. + 0.5 + 2.25) - px(2.);
            assert!(!is_tight && used <= rest, "all of it fits at {tile}");
            assert!(files >= LEAST_BAR && work >= LEAST_BAR);
            assert!(work == LEAST_BAR || files >= all_files);
        }
        assert!(share(40.).work >= wants.work);
    }

    /// The heights of a frame depend on what the one before got. That has to come to rest.
    #[test]
    fn nothing_comes_and_goes() {
        for tile in (80..700).map(|it| px(it as f32)) {
            for (rows, has_cards, has_work) in
                [(1, true, true), (10, true, true), (10, false, true), (10, true, false), (6, false, false)]
            {
                let wants = Wants {
                    has_cards,
                    work: if has_work { height(15.75) } else { Pixels::ZERO },
                    ..Wants::default()
                };
                let all_files = px(130.);
                let mut now = Drawn { tile: Some(tile), all_files, ..Drawn::default() };
                let mut last = None;
                for _ in 0..4 {
                    let share = now.share(wants, REM);
                    now.text = height(1.25) * rows.min(share.rows) as f32 + px(16.);
                    now.files = all_files.min(share.files);
                    now.work = wants.work.min(height(13.75)).min(share.work);
                    now.extras = height(3.) + now.files + now.work;
                    last = Some(share);
                }
                assert_eq!(last, Some(now.share(wants, REM)), "{tile} {rows} {has_cards} {has_work}");
            }
        }
    }
}
