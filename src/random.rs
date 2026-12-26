//! Random texts for the tests of the code that cuts text. They have the signs which that code looks for, and letters of
//! several bytes next to them.
//!
//! If a test fails, `proptest` finds a short text that does, and writes what it began with to `proptest-regressions`.
//! That folder is ignored: such a text becomes a plain test.

use proptest::{collection::vec, prelude::*, sample::select};

/// Text of all kinds, with `marks` in many places.
pub fn text(marks: &'static [&'static str]) -> impl Strategy<Value = String> {
    #[rustfmt::skip]
    const SIGNS: &[&str] = &[
        " ", " ", "\n", "\n", "\n\n", "\r\n", "\t", "\u{a0}", "\u{2028}", "@", "`", "```", "\"", "'", "(", ")", "[",
        "]", "](", "![", "<", ">", "/", "\\", ":", ".", ",", "…", "é", "e\u{301}", "ß", "İ", "ǅ", "Σ", "日本", "👩‍👩‍👧", "🇫🇷",
        "👍🏽", "\u{200d}", "\u{fe0f}", "\u{0}", "a", "word", "two words", "file.txt", "/srv/a.png",
    ];
    let piece = prop_oneof![
        4 => select(marks).prop_map(String::from),
        4 => select(SIGNS).prop_map(String::from),
        1 => any::<char>().prop_map(String::from),
    ];
    vec(piece, 0..24).prop_map(|pieces| pieces.concat())
}

/// A text and a place in it where a cursor can be.
pub fn with_cursor(text: impl Strategy<Value = String>) -> impl Strategy<Value = (String, usize)> {
    (text, any::<proptest::sample::Index>()).prop_map(|(text, place)| {
        let cursor = text.floor_char_boundary(place.index(text.len() + 1));
        (text, cursor)
    })
}

/// The letters without the spaces between them, to see whether some are missing.
pub fn letters(text: &str) -> String {
    text.chars().filter(|it| !it.is_whitespace()).collect()
}
