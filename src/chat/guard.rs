//! Agreeing to a card takes a click or a key press that was meant for it. So one only counts if the card could be read
//! for a moment before it. A card can come behind a menu or a dialog, and the second click of a double click there
//! would answer it, or it can move under the pointer. All cards get this here, and need nothing in their buttons.

use gpui::{
    Bounds, Div, ElementId, Entity, Hitbox, HitboxBehavior, KeyDownEvent, MouseButton, MouseDownEvent,
    Pixels, Point, SharedString, Subscription, Window, canvas, point, prelude::*, px,
};
use std::time::{Duration, Instant};

/// How long the user could read a card before it takes an answer.
pub const LOOK: Duration = Duration::from_millis(600);

/// Nothing that covers a card is less wide or high.
const STEP: Pixels = px(24.);

/// Since when a card is as the user sees it now.
#[derive(Default)]
struct Seen {
    /// Nothing is in front of it, and its window is in use.
    readable: Option<Instant>,
    /// It is where it was.
    still: Option<Instant>,
    /// Where the card and its buttons are.
    places: [Bounds<Pixels>; 2],
}

impl Seen {
    fn place(&mut self, part: Part, bounds: Bounds<Pixels>, now: Instant) {
        let place = &mut self.places[part as usize];
        if *place != bounds || self.still.is_none() {
            *place = bounds;
            self.still = Some(now);
        }
    }

    fn look(&mut self, is_readable: bool, now: Instant) {
        self.readable = is_readable.then(|| self.readable.unwrap_or(now));
    }

    /// Whether the user could read what it asks.
    fn is_read(&self, now: Instant) -> bool {
        is_over(self.readable, now)
    }

    /// Whether the user could also see what is under the pointer.
    fn takes_press(&self, now: Instant) -> bool {
        self.is_read(now) && is_over(self.still, now)
    }
}

fn is_over(since: Option<Instant>, now: Instant) -> bool {
    since.is_some_and(|since| now.saturating_duration_since(since) >= LOOK)
}

#[derive(Clone, Copy)]
pub enum Part {
    Card,
    Buttons,
}

/// What is known of a card on the screen. It is forgotten as soon as a frame doesn't have the card, so one that comes
/// back is a new one.
pub struct Look {
    seen: Seen,
    hitbox: Option<Hitbox>,
    /// The key that is down was pressed before the card took one.
    is_key_refused: bool,
    _activation: Subscription,
}

impl Look {
    /// The look at the card with this id, which names what the card asks.
    pub fn of(id: SharedString, window: &mut Window, cx: &mut gpui::App) -> Entity<Self> {
        window.use_keyed_state((ElementId::from(id), "look"), cx, |window, cx| Self {
            seen: Seen::default(),
            hitbox: None,
            is_key_refused: false,
            // No frame has to follow when another window comes to the front.
            _activation: cx.observe_window_activation(window, |this: &mut Self, window, _| this.look(window)),
        })
    }

    /// Looks at the card after each frame. So this has to be called whenever the window is drawn, and not in a view that
    /// is cached.
    pub fn follow(id: SharedString, window: &mut Window, cx: &mut gpui::App) -> Entity<Self> {
        let look = Self::of(id, window, cx);
        let this = look.downgrade();
        window.defer(cx, move |window, cx| _ = this.update(cx, |this, _| this.look(window)));
        look
    }

    pub fn place(&mut self, part: Part, bounds: Bounds<Pixels>) {
        self.seen.place(part, bounds, Instant::now());
    }

    fn look(&mut self, window: &Window) {
        let is_clear = self.hitbox.as_ref().is_some_and(|hitbox| is_clear(hitbox, window));
        self.seen.look(is_clear && window.is_window_active(), Instant::now());
    }

    /// Whether the user could read the card. That is enough for an answer that was typed elsewhere, which can move the
    /// card.
    pub fn is_read(&mut self, window: &Window) -> bool {
        self.look(window);
        self.seen.is_read(Instant::now())
    }

    fn takes_press(&mut self, window: &Window) -> bool {
        self.look(window);
        self.seen.takes_press(Instant::now())
    }

    fn takes_click(&mut self, position: Point<Pixels>, window: &Window) -> bool {
        // What is in front of the card gets its clicks.
        let is_for_card = self.hitbox.as_ref().is_some_and(|hitbox| hitbox.is_hovered_at(position, window));
        !is_for_card || self.takes_press(window)
    }

    /// A key that is held goes on where the focus is, and was meant for what was there before.
    fn takes_key(&mut self, is_held: bool, window: &Window) -> bool {
        self.is_key_refused |= is_held || !self.takes_press(window);
        !self.is_key_refused
    }
}

/// Whether nothing covers the part of the card that isn't scrolled away.
fn is_clear(hitbox: &Hitbox, window: &Window) -> bool {
    spots(hitbox.bounds.intersect(&hitbox.content_mask.bounds)).all(|it| hitbox.is_hovered_at(it, window))
}

/// Points all over the area, also at its edges, that no more than `STEP` lies between.
fn spots(area: Bounds<Pixels>) -> impl Iterator<Item = Point<Pixels>> {
    let along = |start: Pixels, length: Pixels| {
        let length = length - px(2.);
        let count = if length < px(0.) { 0 } else { (length / STEP).ceil() as usize + 1 };
        let step = length / (count.max(2) - 1) as f32;
        (0..count).map(move |index| start + px(1.) + step * index as f32)
    };
    let (origin, size) = (area.origin, area.size);
    along(origin.x, size.width).flat_map(move |x| along(origin.y, size.height).map(move |y| point(x, y)))
}

/// Keeps clicks and keys from the buttons of a card until the user could read it.
pub fn guard(card: Div, look: &Entity<Look>) -> Div {
    let (placed, clicked, pressed, released) = (look.clone(), look.clone(), look.clone(), look.clone());
    // It comes last, so that it gets a click before the buttons do.
    let cover = canvas(
        move |bounds, window, cx| {
            let hitbox = window.insert_hitbox(bounds, HitboxBehavior::Normal);
            placed.update(cx, |look, _| {
                look.place(Part::Card, bounds);
                look.hitbox = Some(hitbox);
            });
        },
        move |_, (), window, _| {
            window.on_mouse_event(move |event: &MouseDownEvent, phase, window, cx| {
                let is_click = phase.bubble() && event.button == MouseButton::Left;
                if is_click && !clicked.update(cx, |look, _| look.takes_click(event.position, window)) {
                    window.prevent_default();
                    cx.stop_propagation();
                }
            });
        },
    );
    card.relative()
        .child(cover.absolute().inset_0())
        .capture_key_down(move |event: &KeyDownEvent, window, cx| {
            // A space in a password is no answer.
            let is_typing = || window.context_stack().iter().any(|context| context.contains("Input"));
            let is_press = matches!(&*event.keystroke.key, "enter" | "space") && !is_typing();
            if is_press && !pressed.update(cx, |look, _| look.takes_key(event.is_held, window)) {
                window.prevent_default();
                cx.stop_propagation();
            }
        })
        .capture_key_up(move |_, _, cx| released.update(cx, |look, _| look.is_key_refused = false))
}

#[cfg(test)]
mod tests {
    use super::*;
    use gpui::{bounds, size};

    const SHORT: Duration = Duration::from_millis(100);

    fn card(y: f32) -> Bounds<Pixels> {
        bounds(point(px(20.), px(y)), size(px(700.), px(280.)))
    }

    /// A card that is on the screen since `now`.
    fn shown(now: Instant) -> Seen {
        let mut seen = Seen::default();
        seen.place(Part::Card, card(300.), now);
        seen.place(Part::Buttons, card(540.), now);
        seen.look(true, now);
        seen
    }

    #[test]
    fn a_card_takes_an_answer_once_it_could_be_read() {
        let start = Instant::now();
        let mut seen = Seen::default();
        assert!(!seen.is_read(start + LOOK) && !seen.takes_press(start + LOOK), "it was never there");
        seen = shown(start);
        assert!(!seen.takes_press(start) && !seen.takes_press(start + LOOK - SHORT));
        assert!(seen.takes_press(start + LOOK) && seen.takes_press(start + LOOK * 100));
        // More frames don't make it wait longer.
        for frame in 1..6 {
            let now = start + SHORT * frame;
            seen.place(Part::Card, card(300.), now);
            seen.place(Part::Buttons, card(540.), now);
            seen.look(true, now);
        }
        assert!(seen.takes_press(start + LOOK));
    }

    #[test]
    fn what_covers_a_card_starts_the_time_again() {
        let start = Instant::now();
        let mut seen = shown(start);
        seen.look(false, start + LOOK * 2);
        assert!(!seen.is_read(start + LOOK * 9), "a menu is open");
        let closed = start + LOOK * 9;
        seen.look(true, closed);
        assert!(!seen.takes_press(closed + SHORT), "the second click on the menu");
        assert!(seen.takes_press(closed + LOOK));
        // One that came behind a dialog was never read.
        let mut seen = Seen::default();
        seen.place(Part::Card, card(300.), start);
        seen.look(false, start);
        seen.look(true, closed);
        assert!(!seen.takes_press(closed + SHORT) && seen.takes_press(closed + LOOK));
    }

    #[test]
    fn a_card_that_moves_takes_no_click_but_what_was_typed() {
        let start = Instant::now();
        for (part, y) in [(Part::Card, 280.), (Part::Buttons, 520.)] {
            let mut seen = shown(start);
            let moved = start + LOOK * 2;
            seen.place(part, card(y), moved);
            seen.look(true, moved);
            assert!(!seen.takes_press(moved + SHORT) && seen.is_read(moved + SHORT));
            assert!(seen.takes_press(moved + LOOK));
        }
    }

    #[test]
    fn looks_everywhere_on_a_card() {
        let area = card(300.);
        let all = spots(area).collect::<Vec<_>>();
        assert!(all.iter().all(|it| area.contains(it)) && all.len() < 500);
        let is_noticed = |cover: Bounds<Pixels>| all.iter().any(|it| cover.contains(it));
        for x in 0..85 {
            for y in 0..32 {
                let corner = point(px(20. + 8. * x as f32), px(300. + 8. * y as f32));
                assert!(is_noticed(bounds(corner, size(STEP + px(1.), STEP + px(1.)))), "at {corner:?}");
            }
        }
        // A menu that only reaches over its edge.
        assert!(is_noticed(bounds(point(px(0.), px(0.)), size(px(22.), px(900.)))));
        assert!(!is_noticed(bounds(point(px(0.), px(0.)), size(px(900.), px(300.)))));
        // All of it is scrolled away.
        assert_eq!(spots(bounds(point(px(20.), px(300.)), size(px(700.), px(0.)))).count(), 0);
        assert_eq!(spots(bounds(point(px(20.), px(300.)), size(px(700.), px(2.)))).count(), 31);
    }
}
