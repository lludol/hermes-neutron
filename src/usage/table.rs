//! The rows of the models and of the profiles: a name, a thin bar for its share, and the numbers beside it.

use super::{
    page::small,
    sums::{Price, Use},
    words::{dollars, share, short},
};
use crate::{
    routine::heading,
    settings::card,
    theme::{Theme, placeholder, title_tooltip},
};
use gpui::{AnyElement, Div, ElementId, Hsla, Rems, Stateful, div, prelude::*, relative, rems};

/// The columns of the price, the tokens and the share, in rems.
const COLUMNS: [(&str, f32); 3] = [("API price", 4.5), ("Tokens", 3.5), ("Share", 3.)];

/// All of them with the spaces between them and around them.
const NUMBERS: f32 = 13.5;

/// The least that a bar needs beside the numbers. Where it has less, it is below the name and the numbers.
const BAR: f32 = 7.;

/// The least that a name needs beside the numbers. Where it has less, they are below it.
const NAME: f32 = 9.;

/// The space between the columns.
const GAP: f32 = 0.5;

/// The height of a name and its numbers, also while they are on their way.
const LINE: Rems = rems(1.25);

/// The space of a card at its sides.
const SIDES: f32 = 2.;

#[derive(Clone, Copy, Debug, PartialEq)]
enum Shape {
    /// The name with its width, the numbers near it, and the bar in what is left.
    Line(f32),
    /// The bar is below the name and the numbers.
    Under,
    /// One below the other, with as many of the columns as there is space for.
    Stack(usize),
}

impl Shape {
    /// The width is that of the card, and the names need some of it.
    fn of(name: f32, width: f32) -> Self {
        let width = width - SIDES;
        if width >= name + NUMBERS + BAR {
            return Self::Line((width * 0.4).max(name));
        }
        if width >= NAME + NUMBERS { Self::Under } else { Self::Stack(columns_in(width)) }
    }

    fn columns(self) -> usize {
        match self {
            Self::Stack(count) => count,
            Self::Line(_) | Self::Under => COLUMNS.len(),
        }
    }
}

/// The price is always there. The tooltip of a row has all of its numbers.
fn columns_in(width: f32) -> usize {
    let ends = COLUMNS.iter().scan(0., |end, (_, column)| {
        *end += column + GAP;
        Some(*end - GAP)
    });
    ends.take_while(|end| *end <= width).count().max(1)
}

pub struct Row {
    pub id: ElementId,
    pub name: Div,
    /// The numbers, or why they are missing.
    pub used: Result<Use, &'static str>,
    pub color: Hsla,
    pub about: String,
}

/// What part of the whole something is: of the price, or of the tokens if nothing has a price.
fn part(used: &Use, total: &Use) -> Option<(f64, f64)> {
    let (part, whole) = match total.cost > 0. {
        true => (used.cost, total.cost),
        false => (used.tokens() as f64, total.tokens() as f64),
    };
    (part > 0.).then_some((part, whole))
}

fn bar(part: f32, color: Hsla, theme: Theme) -> Div {
    // A little is not nothing.
    let fill = div().h_full().rounded_sm().w(relative(part)).bg(color);
    let fill = fill.when(part > 0., |it| it.min_w(rems(0.125)));
    div().h(rems(0.25)).w_full().rounded_sm().bg(theme.raised).child(fill)
}

/// The numbers in their columns, or below the name, where they start with it.
fn columns(cells: [AnyElement; 3], shape: Shape) -> Div {
    let cells = cells.into_iter().zip(COLUMNS).take(shape.columns()).enumerate().map(
        |(index, (cell, (_, width)))| {
            let is_left = matches!(shape, Shape::Stack(_)) && index == 0;
            div().w(rems(width)).flex().when(!is_left, |it| it.justify_end()).child(cell)
        },
    );
    div().h(LINE).line_height(LINE).flex().flex_none().items_center().gap(rems(GAP)).children(cells)
}

/// The parts of a row in the places that the shape has for them.
fn place(name: Div, numbers: Div, bar: Option<Div>, shape: Shape) -> Div {
    let name = name.min_w_0().h(LINE).line_height(LINE).flex().items_center();
    let line = div().flex().items_center().gap_3();
    match shape {
        Shape::Line(width) => {
            let bar = div().flex_1().min_w_0().children(bar);
            line.child(name.flex_none().w(rems(width))).child(numbers).child(bar)
        }
        Shape::Under => {
            let line = line.child(name.flex_1()).child(numbers);
            div().flex().flex_col().gap_1().child(line).children(bar)
        }
        Shape::Stack(_) => div().flex().flex_col().gap_1().child(name).child(numbers).children(bar),
    }
}

fn draw(row: Row, total: &Use, shape: Shape, theme: Theme) -> Stateful<Div> {
    let muted = |text: &'static str| div().text_color(theme.muted).child(text).into_any_element();
    let text = |text: String| div().child(text).into_any_element();
    let part = row.used.as_ref().ok().and_then(|used| part(used, total));
    let cells = match &row.used {
        Err(why) => [muted(why), muted("–"), muted("–")],
        Ok(used) => {
            let price = match used.price() {
                Price::Nothing => muted("–"),
                Price::Unknown => muted("Unknown"),
                Price::Known(amount) => text(dollars(amount)),
            };
            let share = part.map_or_else(|| muted("–"), |(part, whole)| text(share(part, whole)));
            [price, text(short(used.tokens())), share]
        }
    };
    let bar = bar(part.map_or(0., |(part, whole)| (part / whole) as f32), row.color, theme);
    place(row.name, columns(cells, shape), Some(bar), shape)
        .px_2()
        .py_1p5()
        .rounded_md()
        .id(row.id)
        .hover(|style| style.bg(theme.hover.opacity(0.6)))
        .tooltip(title_tooltip(row.about.into()))
}

/// A card with a title, the names of the columns and the rows. The names of the rows need `name` of its width, both in
/// rems.
fn frame(title: &'static str, name: f32, width: f32, theme: Theme) -> (Div, Shape) {
    let shape = Shape::of(name, width);
    let names = COLUMNS.map(|(name, _)| div().child(name).into_any_element());
    let names = small(theme).child(columns(names, shape));
    let title = heading(title);
    let head = match shape {
        Shape::Stack(_) => div().flex().flex_col().gap_1().child(title).child(names),
        _ => place(title, names, None, shape),
    };
    // The rows have a space around them for the pointer, and still begin where the title does.
    let card = card(theme).flex().flex_col().child(div().px_2().pb_1().child(head)).px_2().pb_2p5();
    (card, shape)
}

pub fn table(title: &'static str, rows: Vec<Row>, total: &Use, name: f32, width: f32, theme: Theme) -> Div {
    let (card, shape) = frame(title, name, width, theme);
    card.children(rows.into_iter().map(|row| draw(row, total, shape, theme)))
}

/// The same with as many rows as will probably come.
pub fn empty_table(title: &'static str, rows: usize, name: f32, width: f32, theme: Theme) -> Div {
    let (card, shape) = frame(title, name, width, theme);
    let row = |index: usize| {
        let name = div().child(placeholder([9., 7., 10., 6.][index % 4], theme));
        let cells = [3., 2.5, 2.].map(|width| placeholder(width, theme).into_any_element());
        let cells = columns(cells, shape);
        place(name, cells, Some(bar(0., theme.raised, theme)), shape).px_2().py_1p5()
    };
    card.children((0..rows).map(row))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_share_is_of_the_price_if_there_is_one() {
        let used = |tokens, cost| Use::new([tokens, 0, 0, 1], cost);
        let total = Use { unpriced: 30, ..used(100, 4.) };
        assert_eq!(part(&used(70, 1.), &total), Some((1., 4.)));
        assert_eq!(part(&used(30, 0.), &total), None, "its part of the price isn't known");
        assert_eq!(part(&used(30, 0.), &used(120, 0.)), Some((30., 120.)));
        assert_eq!(part(&Use::default(), &total), None);
    }

    #[test]
    fn numbers_are_near_their_names() {
        let shapes = |name: f32| [65., 40., 30., 24.].map(|width| Shape::of(name, width));
        let (Shape::Line(wide), Shape::Line(least)) = (shapes(12.)[0], shapes(12.)[1]) else { panic!() };
        assert!((25.0..26.).contains(&wide) && (15.0..16.).contains(&least));
        assert_eq!(shapes(12.)[2..], [Shape::Under, Shape::Stack(3)]);
        assert_eq!(shapes(20.)[1], Shape::Under, "a long name needs the space of the bar");
        // A tile of 240 pixels with the largest text, and some that are wider.
        assert_eq!([8., 11., 14.].map(|width| Shape::of(20., width)), [1, 2, 3].map(Shape::Stack));
    }
}
