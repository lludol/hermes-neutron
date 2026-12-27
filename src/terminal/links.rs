//! Addresses in the output of a program. Only those of the web, and only what can be seen: what a program says behind a
//! text, with `ESC ] 8`, isn't read at all.

use std::ops::Range;

/// The address at this place, without what belongs to the sentence around it.
pub fn link_at(text: &[char], place: usize) -> Option<Range<usize>> {
    let mut start = 0;
    while start <= place && start < text.len() {
        let Some(scheme) = scheme(text, start) else {
            start += 1;
            continue;
        };
        let end = end(text, start, start + scheme);
        if (start..end).contains(&place) {
            return Some(start..end);
        }
        start = end.max(start + 1);
    }
    None
}

/// The length of `https://`, if an address begins here.
fn scheme(text: &[char], start: usize) -> Option<usize> {
    if start > 0 && text[start - 1].is_alphanumeric() {
        return None;
    }
    let schemes = ["https://", "http://"].into_iter();
    let length = schemes.map(|scheme| (scheme, scheme.len())).find_map(|(scheme, length)| {
        let begins = text.get(start..start + length)?.iter().copied().eq(scheme.chars());
        begins.then_some(length)
    })?;
    text.get(start + length).filter(|it| it.is_alphanumeric() || **it == '[')?;
    Some(length)
}

fn end(text: &[char], start: usize, host: usize) -> usize {
    let belongs = |it: &char| it.is_alphanumeric() || "-._~:/?#[]@!$&'()*+,;=%".contains(*it);
    let mut end = host + text[host..].iter().take_while(|it| belongs(it)).count();
    // Counted once, since there can be thousands.
    let count = |sign| text[start..end].iter().filter(|it| **it == sign).count();
    let (round, square) = (count('('), count('['));
    let (mut round_ends, mut square_ends) = (count(')'), count(']'));
    while end > host {
        let is_outside = match text[end - 1] {
            '.' | ',' | ';' | ':' | '!' | '?' | '\'' => true,
            ')' => round_ends > round,
            ']' => square_ends > square,
            _ => false,
        };
        if !is_outside {
            break;
        }
        end -= 1;
        match text[end] {
            ')' => round_ends -= 1,
            ']' => square_ends -= 1,
            _ => {}
        }
    }
    end
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::random;
    use proptest::prelude::*;
    use std::time::{Duration, Instant};

    fn at(text: &str, place: usize) -> Option<String> {
        let text = text.chars().collect::<Vec<_>>();
        link_at(&text, place).map(|range| text[range].iter().collect())
    }

    #[test]
    fn finds_an_address() {
        let text = "See https://a.example/b?c=d&e=%20#f, or (http://b.example/x_(y)).";
        assert_eq!(at(text, 3), None);
        assert_eq!(at(text, 4).as_deref(), Some("https://a.example/b?c=d&e=%20#f"));
        assert_eq!(at(text, 34).as_deref(), Some("https://a.example/b?c=d&e=%20#f"));
        assert_eq!(at(text, 35), None);
        assert_eq!(at(text, 50).as_deref(), Some("http://b.example/x_(y)"));
        assert_eq!(at("[a](https://a.example)", 10).as_deref(), Some("https://a.example"));
        assert_eq!(at("https://de.example/Übung", 3).as_deref(), Some("https://de.example/Übung"));
        assert_eq!(at("│https://a.example│", 4).as_deref(), Some("https://a.example"));
    }

    #[test]
    fn many_brackets_take_no_time() {
        let start = Instant::now();
        assert_eq!(at(&format!("https://a{}", ")".repeat(400_000)), 3).as_deref(), Some("https://a"));
        assert_eq!(
            at(&format!("https://a/([{}", ")].".repeat(100_000)), 3).as_deref(),
            Some("https://a/([)]")
        );
        assert!(start.elapsed() < Duration::from_secs(5), "{:?}", start.elapsed());
    }

    #[test]
    fn opens_nothing_else() {
        for text in
            ["file:///etc/passwd", "javascript:alert(1)", "ssh://a.example", "https://", "xhttps://a.b"]
        {
            assert!((0..text.len()).all(|place| at(text, place).is_none()), "{text}");
        }
    }

    proptest! {
        #[test]
        fn an_address_is_whole(
            text in random::text(&["https://", "http://", "a.example", ")", "(", "?", ".", "&"]),
            place in 0..80_usize,
        ) {
            let Some(link) = at(&text, place) else { return Ok(()) };
            prop_assert!(text.contains(&link));
            prop_assert!(link.starts_with("https://") || link.starts_with("http://"));
            prop_assert!(!link.contains(|it: char| it.is_whitespace() || it.is_control()));
        }
    }
}
