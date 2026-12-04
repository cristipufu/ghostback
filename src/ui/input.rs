//! Terminal input: keys, clicks, the wheel, and pasted text.
//!
//! Bytes arrive in arbitrary chunks, so the parser keeps whatever is incomplete
//! (a split escape sequence, half a UTF-8 character, an unfinished paste) and
//! continues when more arrives. Events come out in the order they were typed.

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Key {
    Char(char),
    Enter,
    Backspace,
    Tab,
    Up,
    Down,
    Left,
    Right,
    PageUp,
    PageDown,
    Home,
    End,
    Escape,
    /// A control chord, by its letter: `Ctrl('c')`.
    Ctrl(char),
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Event {
    Key(Key),
    /// A left click, zero-based.
    Click {
        col: u16,
        row: u16,
    },
    /// Wheel movement: negative is up.
    Scroll(i8),
    /// Text pasted with bracketed paste. It is never interpreted as key presses.
    Paste(String),
}

const PASTE_START: &[u8] = b"\x1b[200~";
const PASTE_END: &[u8] = b"\x1b[201~";
const MAX_PASTE: usize = 65_536;
const MAX_SEQUENCE: usize = 64;

#[derive(Default)]
pub struct Parser {
    pending: Vec<u8>,
    paste: Option<Vec<u8>>,
}

enum Step {
    Event(Option<Event>, usize),
    /// The bytes so far could still become a longer sequence.
    Incomplete,
}

impl Parser {
    /// Parses what can be parsed and keeps the rest for the next call.
    pub fn feed(&mut self, bytes: &[u8]) -> Vec<Event> {
        self.pending.extend_from_slice(bytes);
        let mut events = Vec::new();
        let mut at = 0;
        loop {
            if let Some(paste) = &mut self.paste {
                let rest = &self.pending[at..];
                match find(rest, PASTE_END) {
                    Some(end) => {
                        push_capped(paste, &rest[..end]);
                        at += end + PASTE_END.len();
                        let text = String::from_utf8_lossy(paste).into_owned();
                        self.paste = None;
                        events.push(Event::Paste(text));
                    }
                    None => {
                        // Keep a tail that might be the start of the end marker.
                        let keep = PASTE_END.len().saturating_sub(1).min(rest.len());
                        push_capped(paste, &rest[..rest.len() - keep]);
                        at = self.pending.len() - keep;
                        break;
                    }
                }
                continue;
            }
            let rest = &self.pending[at..];
            if rest.is_empty() {
                break;
            }
            if rest.starts_with(PASTE_START) {
                self.paste = Some(Vec::new());
                at += PASTE_START.len();
                continue;
            }
            match step(rest) {
                Step::Event(event, used) => {
                    events.extend(event);
                    at += used;
                }
                Step::Incomplete => break,
            }
        }
        self.pending.drain(..at);
        events
    }

    /// True while bytes are held back waiting for the rest of a sequence.
    pub fn waiting(&self) -> bool {
        !self.pending.is_empty() && self.paste.is_none()
    }

    /// Resolves what is held back when no more input came: a lone escape byte is
    /// the Escape key, and an unfinished sequence is dropped.
    pub fn flush(&mut self) -> Vec<Event> {
        if self.paste.is_some() {
            return Vec::new();
        }
        let held = std::mem::take(&mut self.pending);
        if held == [0x1b] {
            vec![Event::Key(Key::Escape)]
        } else {
            Vec::new()
        }
    }
}

fn find(haystack: &[u8], needle: &[u8]) -> Option<usize> {
    haystack
        .windows(needle.len())
        .position(|window| window == needle)
}

fn push_capped(buffer: &mut Vec<u8>, bytes: &[u8]) {
    let room = MAX_PASTE.saturating_sub(buffer.len());
    buffer.extend_from_slice(&bytes[..bytes.len().min(room)]);
}

fn step(bytes: &[u8]) -> Step {
    let key = |key: Key, used: usize| Step::Event(Some(Event::Key(key)), used);
    match bytes[0] {
        0x1b => escape(bytes),
        b'\r' | b'\n' => key(Key::Enter, 1),
        b'\t' => key(Key::Tab, 1),
        0x7f | 0x08 => key(Key::Backspace, 1),
        byte @ 0x01..=0x1a => key(Key::Ctrl(char::from(b'a' + byte - 1)), 1),
        0x00 | 0x1c..=0x1f => Step::Event(None, 1),
        lead => {
            let length = match lead {
                0x00..=0x7f => 1,
                0xc0..=0xdf => 2,
                0xe0..=0xef => 3,
                0xf0..=0xf7 => 4,
                // A stray continuation byte: skip it.
                _ => return Step::Event(None, 1),
            };
            if bytes.len() < length {
                return Step::Incomplete;
            }
            match std::str::from_utf8(&bytes[..length]) {
                Ok(text) => match text.chars().next() {
                    Some(ch) => key(Key::Char(ch), length),
                    None => Step::Event(None, length),
                },
                Err(_) => Step::Event(None, 1),
            }
        }
    }
}

fn escape(bytes: &[u8]) -> Step {
    let key = |key: Key, used: usize| Step::Event(Some(Event::Key(key)), used);
    let Some(&second) = bytes.get(1) else {
        return Step::Incomplete;
    };
    match second {
        b'[' => {
            // CSI: parameters, then one final byte in 0x40..=0x7e.
            let Some(end) = bytes[2..]
                .iter()
                .position(|byte| (0x40..=0x7e).contains(byte))
            else {
                return if bytes.len() > MAX_SEQUENCE {
                    Step::Event(None, bytes.len())
                } else {
                    Step::Incomplete
                };
            };
            let params = &bytes[2..2 + end];
            let last = bytes[2 + end];
            Step::Event(csi(params, last), 3 + end)
        }
        b'O' => match bytes.get(2) {
            None => Step::Incomplete,
            Some(b'A') => key(Key::Up, 3),
            Some(b'B') => key(Key::Down, 3),
            Some(b'C') => key(Key::Right, 3),
            Some(b'D') => key(Key::Left, 3),
            Some(b'H') => key(Key::Home, 3),
            Some(b'F') => key(Key::End, 3),
            Some(_) => Step::Event(None, 3),
        },
        // Escape followed by something else: the Escape key, then that byte on its own.
        _ => key(Key::Escape, 1),
    }
}

fn csi(params: &[u8], last: u8) -> Option<Event> {
    if let Some(mouse) = params.strip_prefix(b"<") {
        return sgr_mouse(std::str::from_utf8(mouse).ok()?, last);
    }
    let key = match last {
        b'A' => Key::Up,
        b'B' => Key::Down,
        b'C' => Key::Right,
        b'D' => Key::Left,
        b'H' => Key::Home,
        b'F' => Key::End,
        b'~' => match std::str::from_utf8(params).ok()?.split(';').next()? {
            "1" | "7" => Key::Home,
            "4" | "8" => Key::End,
            "5" => Key::PageUp,
            "6" => Key::PageDown,
            _ => return None,
        },
        _ => return None,
    };
    Some(Event::Key(key))
}

fn sgr_mouse(params: &str, last: u8) -> Option<Event> {
    let mut parts = params.split(';');
    let button = parts.next()?.parse::<u16>().ok()?;
    let col = parts.next()?.parse::<u16>().ok()?.saturating_sub(1);
    let row = parts.next()?.parse::<u16>().ok()?.saturating_sub(1);
    if last != b'M' {
        return None;
    }
    // SGR adds Shift, Alt and Ctrl to the button number. Only vertical
    // wheel presses should move the list during a two-axis trackpad gesture.
    const MODIFIERS: u16 = 4 | 8 | 16;
    match button & !MODIFIERS {
        0 => Some(Event::Click { col, row }),
        64 => Some(Event::Scroll(-1)),
        65 => Some(Event::Scroll(1)),
        _ => None,
    }
}

#[cfg(test)]
#[allow(clippy::unwrap_used)]
mod tests {
    use super::*;

    fn keys(events: Vec<Event>) -> Vec<Key> {
        events
            .into_iter()
            .filter_map(|event| match event {
                Event::Key(key) => Some(key),
                _ => None,
            })
            .collect()
    }

    #[test]
    fn keys_and_mouse_keep_their_order() {
        let mut parser = Parser::default();
        let events = parser.feed(b"j\x1b[<0;5;3Mk\x1b[A\x1b[<65;1;1M\r");
        assert_eq!(
            events,
            vec![
                Event::Key(Key::Char('j')),
                Event::Click { col: 4, row: 2 },
                Event::Key(Key::Char('k')),
                Event::Key(Key::Up),
                Event::Scroll(1),
                Event::Key(Key::Enter),
            ]
        );
    }

    #[test]
    fn only_vertical_wheel_presses_scroll_with_any_modifier() {
        let mut parser = Parser::default();
        for modifiers in (0..=28).step_by(4) {
            for (button, expected) in [(64, Some(-1)), (65, Some(1)), (66, None), (67, None)] {
                let report = format!("\x1b[<{};8;12M", button | modifiers);
                assert_eq!(
                    parser.feed(report.as_bytes()),
                    expected.map(Event::Scroll).into_iter().collect::<Vec<_>>(),
                );
            }
        }
        assert!(parser.feed(b"\x1b[<65;8;12m").is_empty());
    }

    #[test]
    fn a_sequence_split_across_reads_is_not_typed_as_keys() {
        let mut parser = Parser::default();
        assert!(parser.feed(b"\x1b[<0;1").is_empty());
        assert!(parser.waiting());
        assert_eq!(parser.feed(b"2;5M"), vec![Event::Click { col: 11, row: 4 }]);
        assert!(!parser.waiting());
    }

    #[test]
    fn a_lone_escape_is_resolved_by_flush() {
        let mut parser = Parser::default();
        assert!(parser.feed(b"\x1b").is_empty());
        assert_eq!(parser.flush(), vec![Event::Key(Key::Escape)]);
        assert!(parser.feed(b"\x1b[1").is_empty());
        assert!(parser.flush().is_empty());
        assert_eq!(keys(parser.feed(b"q")), vec![Key::Char('q')]);
    }

    #[test]
    fn pasted_text_is_one_event_even_when_split() {
        let mut parser = Parser::default();
        assert!(parser.feed(b"\x1b[200~exit\nx q").is_empty());
        assert!(parser.feed(b" more\x1b[20").is_empty());
        assert_eq!(
            parser.feed(b"1~n"),
            vec![
                Event::Paste("exit\nx q more".into()),
                Event::Key(Key::Char('n')),
            ]
        );
    }

    #[test]
    fn utf8_split_across_reads_is_reassembled() {
        let mut parser = Parser::default();
        let bytes = "é語".as_bytes();
        assert!(parser.feed(&bytes[..1]).is_empty());
        assert_eq!(
            keys(parser.feed(&bytes[1..])),
            vec![Key::Char('é'), Key::Char('語')]
        );
    }

    #[test]
    fn control_chords_and_navigation_keys() {
        let mut parser = Parser::default();
        assert_eq!(
            keys(parser.feed(b"\x03\x15\x7f\t\x1b[5~\x1bOH")),
            vec![
                Key::Ctrl('c'),
                Key::Ctrl('u'),
                Key::Backspace,
                Key::Tab,
                Key::PageUp,
                Key::Home
            ]
        );
    }
}
