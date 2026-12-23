//! The words around what a search found in a message.

use crate::joined;
use std::ops::Range;

/// How many characters are shown before the first hit, which has to be in view in a narrow list.
const BEFORE: usize = 16;

#[derive(Debug, PartialEq)]
pub struct Snippet {
    pub text: String,
    /// Where the hits are in the text.
    pub hits: Vec<Range<usize>>,
}

impl Snippet {
    /// Reads a line in which the gateway has put `>>>` and `<<<` around each hit.
    pub fn parse(marked: &str) -> Self {
        let line = joined::snippet(marked).split_whitespace().collect::<Vec<_>>().join(" ");
        let mut parts = line.split(">>>");
        let mut text = shortened(parts.next().unwrap_or_default());
        let mut hits = Vec::new();
        for part in parts {
            let start = text.len();
            match part.split_once("<<<") {
                Some((hit, rest)) => {
                    text.push_str(hit);
                    hits.push(start..text.len());
                    text.push_str(rest);
                }
                None => text.push_str(part),
            }
        }
        Self { text, hits }
    }
}

/// The end of a text, from the start of a word on.
fn shortened(text: &str) -> String {
    let count = text.chars().count();
    if count <= BEFORE {
        return text.to_owned();
    }
    let end: String = text.chars().skip(count - BEFORE).collect();
    format!("…{}", end.split_once(' ').map_or(end.as_str(), |(_, rest)| rest))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn finds_the_hits() {
        let snippet = Snippet::parse("The >>>login<<< page\n and é >>>logins<<<");
        assert_eq!(snippet.text, "The login page and é logins");
        let hits: Vec<_> = snippet.hits.iter().map(|hit| &snippet.text[hit.clone()]).collect();
        assert_eq!(hits, ["login", "logins"]);
        let long = Snippet::parse("...a very long sentence that comes before the >>>hit<<< and more");
        assert_eq!(
            (long.text.as_str(), &long.text[long.hits[0].clone()]),
            ("…before the hit and more", "hit")
        );
        // Code can have such signs too.
        assert_eq!(Snippet::parse("a >>> b"), Snippet { text: "a  b".into(), hits: vec![] });
    }
}
