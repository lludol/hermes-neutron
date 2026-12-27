//! What is taken out of the output of a machine before the parser gets it, and out of a text before a shell gets it.

/// How much is kept of a command that begins with `ESC ]`. The only ones that the app answers ask for a color, and are
/// shorter. The parser would keep all of it in memory, however long it is.
const MAX_COMMAND: usize = 64;

/// Follows the output as far as it has to, to cut off long commands, also if they come in many parts.
#[derive(Default)]
pub struct Limiter {
    place: Place,
    /// The first bytes of a letter whose others didn't come yet. The parser loses the letter after such a one.
    begun: Vec<u8>,
}

#[derive(Default)]
enum Place {
    #[default]
    Text,
    /// After an ESC.
    Escape,
    /// In a command that begins with `ESC ]`, of which there was so much.
    Command(usize),
}

impl Limiter {
    /// Returns the output without what is too long, in whole letters.
    pub fn take(&mut self, bytes: &[u8]) -> Vec<u8> {
        let mut kept = std::mem::take(&mut self.begun);
        kept.reserve(bytes.len());
        for byte in bytes {
            let is_kept = match self.place {
                Place::Command(length) => length < MAX_COMMAND || matches!(byte, 0x07 | 0x18 | 0x1a | 0x1b),
                Place::Text | Place::Escape => true,
            };
            if is_kept {
                kept.push(*byte);
            }
            // These are the rules of the parser.
            self.place = match (&self.place, byte) {
                (_, 0x1b) => Place::Escape,
                (Place::Escape, b']') => Place::Command(0),
                (Place::Escape, 0x00..=0x17 | 0x19 | 0x1c..=0x1f | 0x7f..=0xff) => Place::Escape,
                (Place::Command(length), byte) if !matches!(byte, 0x07 | 0x18 | 0x1a) => {
                    Place::Command((length + 1).min(MAX_COMMAND))
                }
                _ => Place::Text,
            };
        }
        self.begun = kept.split_off(kept.len() - begun(&kept));
        kept
    }
}

/// How many bytes at the end are the beginning of a letter.
fn begun(bytes: &[u8]) -> usize {
    let Some(after) = bytes.iter().rev().take(3).position(|it| !(0x80..0xc0).contains(it)) else { return 0 };
    let length = match bytes[bytes.len() - 1 - after] {
        0xc2..=0xdf => 2,
        0xe0..=0xef => 3,
        0xf0..=0xf4 => 4,
        _ => 1,
    };
    if after + 1 < length { after + 1 } else { 0 }
}

/// A text that the user pastes, as the keyboard would send it. Without control characters, it can't end the paste, press
/// Ctrl+C or change the size of the terminal.
pub fn pasted(text: &str) -> String {
    let text = text.replace("\r\n", "\r").replace('\n', "\r");
    text.chars().filter(|it| matches!(it, '\r' | '\t') || !it.is_control()).collect()
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::random;
    use alacritty_terminal::vte::{Parser, Perform};
    use proptest::{collection::vec, prelude::*, sample::select};

    #[derive(Default)]
    struct Seen {
        printed: String,
        longest: usize,
    }

    impl Perform for Seen {
        fn print(&mut self, letter: char) {
            self.printed.push(letter);
        }

        fn osc_dispatch(&mut self, parts: &[&[u8]], _: bool) {
            self.longest = self.longest.max(parts.iter().map(|part| part.len()).sum());
        }
    }

    fn seen(bytes: &[u8]) -> Seen {
        let mut seen = Seen::default();
        Parser::new().advance(&mut seen, bytes);
        seen
    }

    fn limited(parts: &[Vec<u8>]) -> Vec<u8> {
        let mut limiter = Limiter::default();
        let mut limited = parts.iter().flat_map(|part| limiter.take(part)).collect::<Vec<_>>();
        limited.append(&mut limiter.begun);
        limited
    }

    #[test]
    fn cuts_long_commands_off() {
        let long = [b"a\x1b]0;".to_vec(), vec![b'x'; 10_000], vec![b'x'; 10_000], b"\x07b".to_vec()];
        let limited = limited(&long);
        assert!(limited.len() < 100);
        assert_eq!(seen(&limited).printed, "ab");
        let mut limiter = Limiter::default();
        let short = b"\x1b]11;?\x1b\\text \x1b[31mred\x1b[0m \xf0\x9f\x91\x8d";
        assert_eq!(limiter.take(short), short);
    }

    #[test]
    fn a_paste_has_no_control_characters() {
        assert_eq!(pasted("one\r\ntwo\nthree\t4"), "one\rtwo\rthree\t4");
        // The end of a paste, Ctrl+C, a new size for Hermes, and the same with characters of one byte.
        assert_eq!(pasted("a\u{1b}[201~b\u{3}c"), "a[201~bc");
        assert_eq!(pasted("\u{1b}[RESIZE:2;2]"), "[RESIZE:2;2]");
        assert_eq!(pasted("a\u{9b}201~\u{7f}é日本👍"), "a201~é日本👍");
    }

    fn output() -> impl Strategy<Value = Vec<Vec<u8>>> {
        #[rustfmt::skip]
        const PIECES: &[&[u8]] = &[
            b"\x1b", b"\x1b]", b"]", b"\x1b]0;", b"\x07", b"\x1b\\", b"\x18", b"\x1a", b"\x9c", b"\x9d", b"\x90", b"\x1bP",
            b"\x1b[", b"\x1b[31m", b"\x00", b"\x7f", b"\xe2", b"\x80\x9c", b"\xc2\x9d", b"\n", b"a", b"word",
            b"\x1b ", b"\x1b_", b"0123456789012345678901234567890123456789", b"52;c;?",
        ];
        let piece = prop_oneof![
            4 => select(PIECES).prop_map(<[u8]>::to_vec),
            1 => vec(any::<u8>(), 0..6),
        ];
        vec(piece, 0..40)
    }

    proptest! {
        #[test]
        fn no_command_gets_long_and_no_text_is_lost(parts in output()) {
            let (whole, limited) = (seen(&parts.concat()), seen(&limited(&parts)));
            prop_assert!(limited.longest <= MAX_COMMAND);
            prop_assert_eq!(whole.printed, limited.printed);
        }

        #[test]
        fn a_paste_keeps_its_letters(text in random::text(&["\u{1b}[201~", "\r", "\u{9b}", "\u{3}"])) {
            let clean = pasted(&text);
            prop_assert!(clean.chars().all(|it| matches!(it, '\r' | '\t') || !it.is_control()));
            let letters = |text: &str| random::letters(text).replace(char::is_control, "");
            prop_assert_eq!(letters(&clean), letters(&text));
        }
    }
}
