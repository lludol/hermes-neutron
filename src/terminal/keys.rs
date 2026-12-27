//! What the keyboard and the mouse send to a shell, in the way of xterm.

use alacritty_terminal::term::TermMode;
use gpui::{KeyDownEvent, Modifiers, MouseButton};

/// What a key sends. There is nothing for a letter that comes as text, also from an input method, and nothing for keys
/// that only the app has.
pub fn bytes(event: &KeyDownEvent, mode: TermMode, is_mac: bool) -> Option<Vec<u8>> {
    let key = &event.keystroke;
    let Modifiers { control, alt, shift, platform, .. } = key.modifiers;
    // On Windows, AltGr is Ctrl with Alt, and what it writes comes as text.
    if platform || event.prefer_character_input {
        return None;
    }
    if let Some(bytes) = special(&key.key, key.modifiers, mode) {
        return Some(bytes);
    }
    let typed = key.key_char.as_deref().filter(|it| !it.is_empty());
    let byte = match () {
        // The app has such keys, and one that it doesn't know must not become another one of the shell.
        _ if control && shift && key.key.chars().all(char::is_alphabetic) => return None,
        _ if control => controlled(&key.key)?,
        // On a Mac, Option writes signs of its own.
        _ if alt && is_mac && typed.is_some_and(|it| *it != *key.key) => return None,
        _ if alt => {
            let own = || (key.key.chars().count() == 1).then_some(&*key.key);
            let text = typed.or_else(own).or((key.key == "space").then_some(" "))?;
            return Some(format!("\x1b{text}").into_bytes());
        }
        _ => return None,
    };
    Some(if alt { vec![0x1b, byte] } else { vec![byte] })
}

/// What a key sends together with Ctrl.
fn controlled(key: &str) -> Option<u8> {
    if key == "space" {
        return Some(0);
    }
    let &[key] = key.as_bytes() else { return None };
    Some(match key {
        b'a'..=b'z' | b'A'..=b'Z' | b'[' | b'\\' | b']' | b'^' | b'_' => key & 0x1f,
        b'@' | b'2' => 0,
        b'3' => 0x1b,
        b'4' => 0x1c,
        b'5' => 0x1d,
        b'6' => 0x1e,
        b'7' | b'/' | b'-' => 0x1f,
        b'8' | b'?' => 0x7f,
        b'0' | b'1' | b'9' => key,
        _ => return None,
    })
}

fn special(key: &str, modifiers: Modifiers, mode: TermMode) -> Option<Vec<u8>> {
    let Modifiers { control, alt, shift, .. } = modifiers;
    let code = 1 + u8::from(shift) + 2 * u8::from(alt) + 4 * u8::from(control);
    let escaped = |text: &str| Some(format!("{}{text}", if alt { "\x1b" } else { "" }).into_bytes());
    // Cursor keys, and the first function keys.
    let letter = |letter: char, is_app: bool| {
        let text = match (code, is_app) {
            (1, true) => format!("\x1bO{letter}"),
            (1, false) => format!("\x1b[{letter}"),
            _ => format!("\x1b[1;{code}{letter}"),
        };
        Some(text.into_bytes())
    };
    let number = |number: u8| {
        let text = if code == 1 { format!("\x1b[{number}~") } else { format!("\x1b[{number};{code}~") };
        Some(text.into_bytes())
    };
    let is_app = mode.contains(TermMode::APP_CURSOR);
    match key {
        "enter" => escaped("\r"),
        "tab" if shift => Some(b"\x1b[Z".to_vec()),
        "tab" => escaped("\t"),
        "escape" => escaped("\x1b"),
        "backspace" => escaped(if control { "\x08" } else { "\x7f" }),
        "up" => letter('A', is_app),
        "down" => letter('B', is_app),
        "right" => letter('C', is_app),
        "left" => letter('D', is_app),
        "home" => letter('H', is_app),
        "end" => letter('F', is_app),
        "insert" => number(2),
        "delete" => number(3),
        "pageup" => number(5),
        "pagedown" => number(6),
        "f1" => letter('P', true),
        "f2" => letter('Q', true),
        "f3" => letter('R', true),
        "f4" => letter('S', true),
        "f5" => number(15),
        "f6" => number(17),
        "f7" => number(18),
        "f8" => number(19),
        "f9" => number(20),
        "f10" => number(21),
        "f11" => number(23),
        "f12" => number(24),
        _ => None,
    }
}

/// What the mouse did.
#[derive(Clone, Copy, Debug, PartialEq)]
pub enum Mouse {
    Down(MouseButton),
    Up(MouseButton),
    /// The pointer moved, maybe with a button.
    Moved(Option<MouseButton>),
    WheelUp,
    WheelDown,
}

/// What the mouse sends to a program that asked for it. The column and the row begin with 0.
pub fn mouse(
    event: Mouse,
    (column, row): (usize, usize),
    modifiers: Modifiers,
    mode: TermMode,
) -> Option<Vec<u8>> {
    let is_wanted = match event {
        Mouse::Moved(None) => mode.contains(TermMode::MOUSE_MOTION),
        Mouse::Moved(Some(_)) => mode.intersects(TermMode::MOUSE_MOTION | TermMode::MOUSE_DRAG),
        _ => mode.intersects(TermMode::MOUSE_MODE),
    };
    if !is_wanted {
        return None;
    }
    let button = |button| match button {
        MouseButton::Left => Some(0),
        MouseButton::Middle => Some(1),
        MouseButton::Right => Some(2),
        MouseButton::Navigate(_) => None,
    };
    let is_exact = mode.contains(TermMode::SGR_MOUSE);
    let code = match event {
        Mouse::Down(it) => button(it)?,
        Mouse::Up(it) if is_exact => button(it)?,
        // The old way doesn't say which one.
        Mouse::Up(it) => button(it).map(|_| 3)?,
        Mouse::Moved(it) => 32 + it.map_or(Some(3), button)?,
        Mouse::WheelUp => 64,
        Mouse::WheelDown => 65,
    };
    let Modifiers { control, alt, shift, .. } = modifiers;
    let code = code + 4 * u32::from(shift) + 8 * u32::from(alt) + 16 * u32::from(control);
    if is_exact {
        let end = if matches!(event, Mouse::Up(_)) { 'm' } else { 'M' };
        return Some(format!("\x1b[<{code};{};{}{end}", column + 1, row + 1).into_bytes());
    }
    let is_utf8 = mode.contains(TermMode::UTF8_MOUSE);
    let mut bytes = b"\x1b[M".to_vec();
    for number in [code as usize, column + 1, row + 1] {
        let number = u32::try_from(number + 32).ok()?;
        match u8::try_from(number) {
            Ok(byte) if byte < 0x80 || !is_utf8 => bytes.push(byte),
            _ if is_utf8 && number < 0x800 => {
                bytes.extend(char::from_u32(number)?.encode_utf8(&mut [0; 4]).bytes());
            }
            // There is no way to say it.
            _ => return None,
        }
    }
    Some(bytes)
}

/// What the wheel sends to a program that has the whole screen, and doesn't ask for the mouse.
pub fn arrows(lines: i32, mode: TermMode) -> Vec<u8> {
    let key = if lines > 0 { "up" } else { "down" };
    let one = special(key, Modifiers::default(), mode).unwrap_or_default();
    one.repeat(lines.unsigned_abs() as usize)
}

#[cfg(test)]
mod tests {
    use super::*;
    use gpui::Keystroke;

    fn down(keystroke: Keystroke) -> KeyDownEvent {
        KeyDownEvent { keystroke, is_held: false, prefer_character_input: false }
    }

    fn sent_in(mode: TermMode, key: &'static str) -> Option<String> {
        let mut key = Keystroke::parse(key).unwrap();
        let is_letter = key.key.chars().count() == 1;
        key.key_char = is_letter.then(|| match key.modifiers.shift {
            true => key.key.to_uppercase(),
            false => key.key.clone(),
        });
        bytes(&down(key), mode, false).map(|bytes| String::from_utf8(bytes).unwrap())
    }

    fn sent(key: &'static str) -> Option<String> {
        sent_in(TermMode::default(), key)
    }

    #[test]
    fn letters_come_as_text() {
        for key in ["a", "shift-a", "é", "ß", "1", "space", "/"] {
            assert_eq!(sent(key), None, "{key}");
        }
    }

    #[test]
    fn control_keys() {
        let keys = [
            ("ctrl-c", "\x03"),
            ("ctrl-d", "\x04"),
            ("ctrl-w", "\x17"),
            ("ctrl-b", "\x02"),
            ("ctrl-f", "\x06"),
            ("ctrl-n", "\x0e"),
            ("ctrl-z", "\x1a"),
            ("ctrl-space", "\0"),
            ("ctrl-[", "\x1b"),
            ("ctrl-\\", "\x1c"),
            ("ctrl-]", "\x1d"),
            ("ctrl-/", "\x1f"),
            ("ctrl-alt-a", "\x1b\x01"),
            ("ctrl-backspace", "\x08"),
        ];
        for (key, bytes) in keys {
            assert_eq!(sent(key).as_deref(), Some(bytes), "{key}");
        }
    }

    #[test]
    fn keys_of_the_app_never_reach_the_shell() {
        // Ctrl+D would end it.
        for key in
            ["ctrl-shift-d", "ctrl-shift-c", "ctrl-shift-w", "ctrl-shift-a", "ctrl-é", "cmd-c", "cmd-left"]
        {
            assert_eq!(sent(key), None, "{key}");
        }
    }

    #[test]
    fn keys_with_alt() {
        assert_eq!(sent("alt-b").as_deref(), Some("\x1bb"));
        assert_eq!(sent("alt-shift-b").as_deref(), Some("\x1bB"));
        assert_eq!(sent("alt-.").as_deref(), Some("\x1b."));
        assert_eq!(sent("alt-enter").as_deref(), Some("\x1b\r"));
        assert_eq!(sent("alt-backspace").as_deref(), Some("\x1b\x7f"));
        assert_eq!(sent("alt-space").as_deref(), Some("\x1b "));
        // Option and L write @ on a German Mac.
        let mut key = Keystroke::parse("alt-l").unwrap();
        key.key_char = Some("@".into());
        let event = down(key);
        assert_eq!(bytes(&event, TermMode::default(), true), None);
        assert_eq!(bytes(&event, TermMode::default(), false), Some(b"\x1b@".to_vec()));
    }

    #[test]
    fn altgr_on_windows_writes_text() {
        // On a German keyboard: @, {, [ and a dead key.
        for (key, text) in
            [("ctrl-alt-q", "@"), ("ctrl-alt-7", "{"), ("ctrl-alt-8", "["), ("ctrl-alt-]", "~")]
        {
            let keystroke = Keystroke { key_char: Some(text.into()), ..Keystroke::parse(key).unwrap() };
            let event = KeyDownEvent { prefer_character_input: true, ..down(keystroke) };
            assert_eq!(bytes(&event, TermMode::default(), false), None, "{key}");
        }
    }

    #[test]
    fn keys_with_a_name() {
        let keys = [
            ("enter", "\r"),
            ("shift-enter", "\r"),
            ("tab", "\t"),
            ("shift-tab", "\x1b[Z"),
            ("escape", "\x1b"),
            ("backspace", "\x7f"),
            ("up", "\x1b[A"),
            ("shift-up", "\x1b[1;2A"),
            ("ctrl-left", "\x1b[1;5D"),
            ("alt-right", "\x1b[1;3C"),
            ("home", "\x1b[H"),
            ("end", "\x1b[F"),
            ("insert", "\x1b[2~"),
            ("delete", "\x1b[3~"),
            ("ctrl-delete", "\x1b[3;5~"),
            ("pageup", "\x1b[5~"),
            ("pagedown", "\x1b[6~"),
            ("f1", "\x1bOP"),
            ("shift-f1", "\x1b[1;2P"),
            ("f5", "\x1b[15~"),
            ("f10", "\x1b[21~"),
            ("shift-f10", "\x1b[21;2~"),
            ("f12", "\x1b[24~"),
        ];
        for (key, bytes) in keys {
            assert_eq!(sent(key).as_deref(), Some(bytes), "{key}");
        }
        let app = TermMode::default() | TermMode::APP_CURSOR;
        assert_eq!(sent_in(app, "up").as_deref(), Some("\x1bOA"));
        assert_eq!(sent_in(app, "ctrl-up").as_deref(), Some("\x1b[1;5A"));
        assert_eq!(arrows(2, app), b"\x1bOA\x1bOA");
        assert_eq!(arrows(-1, TermMode::default()), b"\x1b[B");
    }

    #[test]
    fn the_mouse_is_only_for_programs_that_ask() {
        let none = Modifiers::default();
        let send = |event, place, mode| mouse(event, place, none, mode);
        let (left, right) = (MouseButton::Left, MouseButton::Right);
        assert_eq!(send(Mouse::Down(left), (0, 0), TermMode::default()), None);
        let exact = TermMode::MOUSE_REPORT_CLICK | TermMode::SGR_MOUSE;
        assert_eq!(send(Mouse::Down(left), (4, 2), exact), Some(b"\x1b[<0;5;3M".to_vec()));
        assert_eq!(send(Mouse::Up(right), (4, 2), exact), Some(b"\x1b[<2;5;3m".to_vec()));
        assert_eq!(send(Mouse::WheelDown, (4, 2), exact), Some(b"\x1b[<65;5;3M".to_vec()));
        assert_eq!(send(Mouse::Moved(Some(left)), (4, 2), exact), None);
        let drag = TermMode::MOUSE_DRAG | TermMode::SGR_MOUSE;
        assert_eq!(send(Mouse::Moved(Some(left)), (4, 2), drag), Some(b"\x1b[<32;5;3M".to_vec()));
        assert_eq!(send(Mouse::Moved(None), (4, 2), drag), None);
        let motion = TermMode::MOUSE_MOTION | TermMode::SGR_MOUSE;
        assert_eq!(send(Mouse::Moved(None), (4, 2), motion), Some(b"\x1b[<35;5;3M".to_vec()));
        let old = TermMode::MOUSE_REPORT_CLICK;
        assert_eq!(send(Mouse::Down(left), (4, 2), old), Some(b"\x1b[M %#".to_vec()));
        assert_eq!(send(Mouse::Up(left), (4, 2), old), Some(b"\x1b[M#%#".to_vec()));
        assert_eq!(send(Mouse::Down(left), (300, 2), old), None);
        let wide = send(Mouse::Down(left), (300, 2), old | TermMode::UTF8_MOUSE);
        assert_eq!(wide, Some("\x1b[M \u{14d}#".as_bytes().to_vec()));
        let shifted = Modifiers { control: true, ..none };
        assert_eq!(mouse(Mouse::WheelUp, (0, 0), shifted, exact), Some(b"\x1b[<80;1;1M".to_vec()));
    }
}
