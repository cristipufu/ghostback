//! A cell buffer that draws with the terminal's own colours and repaints only
//! the rows that changed.

/// A colour from the terminal's theme. There are no fixed RGB values: the
/// sidebar looks like the rest of the person's terminal.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum Color {
    #[default]
    Default,
    /// One of the 16 theme colours, 0 to 15.
    Ansi(u8),
}

impl Color {
    pub const RED: Self = Self::Ansi(1);
    pub const GREEN: Self = Self::Ansi(2);
    pub const YELLOW: Self = Self::Ansi(3);
    pub const BLUE: Self = Self::Ansi(4);
    pub const CYAN: Self = Self::Ansi(6);
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct Style {
    pub fg: Color,
    pub bold: bool,
    pub dim: bool,
    pub reverse: bool,
}

impl Style {
    pub const PLAIN: Self = Self {
        fg: Color::Default,
        bold: false,
        dim: false,
        reverse: false,
    };
    pub const DIM: Self = Self {
        dim: true,
        ..Self::PLAIN
    };
    pub const BOLD: Self = Self {
        bold: true,
        ..Self::PLAIN
    };

    pub const fn fg(color: Color) -> Self {
        Self {
            fg: color,
            ..Self::PLAIN
        }
    }

    pub const fn bold(mut self) -> Self {
        self.bold = true;
        self
    }

    pub const fn dim(mut self) -> Self {
        self.dim = true;
        self
    }

    pub const fn reverse(mut self) -> Self {
        self.reverse = true;
        self
    }

    fn write_sgr(self, out: &mut String) {
        out.push_str("\x1b[0");
        if self.bold {
            out.push_str(";1");
        }
        if self.dim {
            out.push_str(";2");
        }
        if self.reverse {
            out.push_str(";7");
        }
        match self.fg {
            Color::Default => {}
            Color::Ansi(index @ 0..=7) => {
                out.push_str(";3");
                out.push(char::from(b'0' + index));
            }
            Color::Ansi(index) => {
                out.push_str(";9");
                out.push(char::from(b'0' + (index & 7)));
            }
        }
        out.push('m');
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Cell {
    /// `None` is the right half of a double-width character in the cell before it.
    pub ch: Option<char>,
    pub style: Style,
}

impl Default for Cell {
    fn default() -> Self {
        Self {
            ch: Some(' '),
            style: Style::PLAIN,
        }
    }
}

/// How many terminal columns a character takes: 0, 1 or 2.
pub fn char_width(ch: char) -> usize {
    let cp = ch as u32;
    if cp < 0x20 || (0x7f..0xa0).contains(&cp) {
        return 0;
    }
    // Combining marks, zero-width joiners, and variation selectors.
    if matches!(cp,
        0x0300..=0x036f | 0x1ab0..=0x1aff | 0x1dc0..=0x1dff | 0x200b..=0x200f
        | 0x2028..=0x202e | 0x2060..=0x2064 | 0x20d0..=0x20ff | 0xfe00..=0xfe0f
        | 0xfe20..=0xfe2f | 0xfeff | 0xe0100..=0xe01ef)
    {
        return 0;
    }
    // East Asian wide and fullwidth forms, and emoji drawn double width.
    if matches!(cp,
        0x1100..=0x115f | 0x231a..=0x231b | 0x2329..=0x232a | 0x23e9..=0x23ec
        | 0x23f0 | 0x23f3 | 0x25fd..=0x25fe | 0x2614..=0x2615 | 0x2648..=0x2653
        | 0x267f | 0x2693 | 0x26a1 | 0x26aa..=0x26ab | 0x26bd..=0x26be
        | 0x26c4..=0x26c5 | 0x26ce | 0x26d4 | 0x26ea | 0x26f2..=0x26f3 | 0x26f5
        | 0x26fa | 0x26fd | 0x2705 | 0x270a..=0x270b | 0x2728 | 0x274c | 0x274e
        | 0x2753..=0x2755 | 0x2757 | 0x2795..=0x2797 | 0x27b0 | 0x27bf
        | 0x2b1b..=0x2b1c | 0x2b50 | 0x2b55 | 0x2e80..=0x303e | 0x3041..=0x33ff
        | 0x3400..=0x4dbf | 0x4e00..=0x9fff | 0xa000..=0xa4cf | 0xa960..=0xa97f
        | 0xac00..=0xd7a3 | 0xf900..=0xfaff | 0xfe30..=0xfe4f | 0xff00..=0xff60
        | 0xffe0..=0xffe6 | 0x1f004 | 0x1f0cf | 0x1f18e | 0x1f191..=0x1f19a
        | 0x1f200..=0x1f64f | 0x1f680..=0x1f6ff | 0x1f900..=0x1f9ff
        | 0x1fa70..=0x1faff | 0x20000..=0x3fffd)
    {
        return 2;
    }
    1
}

pub fn text_width(text: &str) -> usize {
    text.chars().map(char_width).sum()
}

/// `text` cut to at most `max` columns, ending in `…` when something was dropped.
pub fn truncate(text: &str, max: usize) -> String {
    if text_width(text) <= max {
        return text.to_owned();
    }
    if max == 0 {
        return String::new();
    }
    let mut out = String::new();
    let mut used = 0;
    for ch in text.chars() {
        let width = char_width(ch);
        if used + width > max - 1 {
            break;
        }
        out.push(ch);
        used += width;
    }
    out.push('…');
    out
}

/// The last `max` columns of `text`, starting with `…` when something was dropped.
pub fn truncate_start(text: &str, max: usize) -> String {
    if text_width(text) <= max {
        return text.to_owned();
    }
    if max == 0 {
        return String::new();
    }
    let mut kept: Vec<char> = Vec::new();
    let mut used = 0;
    for ch in text.chars().rev() {
        let width = char_width(ch);
        if used + width > max - 1 {
            break;
        }
        kept.push(ch);
        used += width;
    }
    std::iter::once('…').chain(kept.into_iter().rev()).collect()
}

/// Something on screen that a click selects.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Hit {
    Coordinator(String),
}

pub struct Canvas {
    pub width: u16,
    pub height: u16,
    cells: Vec<Cell>,
    hits: Vec<(u16, Hit)>,
}

impl Canvas {
    pub fn new(width: u16, height: u16) -> Self {
        Self {
            width,
            height,
            cells: vec![Cell::default(); usize::from(width) * usize::from(height)],
            hits: Vec::new(),
        }
    }

    fn index(&self, x: u16, y: u16) -> Option<usize> {
        (x < self.width && y < self.height)
            .then(|| usize::from(y) * usize::from(self.width) + usize::from(x))
    }

    /// Marks a whole row as selecting `hit` when clicked.
    pub fn hit_row(&mut self, y: u16, hit: Hit) {
        if y < self.height {
            self.hits.push((y, hit));
        }
    }

    pub fn hit_at(&self, row: u16) -> Option<&Hit> {
        self.hits
            .iter()
            .rev()
            .find(|(y, _)| *y == row)
            .map(|(_, hit)| hit)
    }

    /// Draws `text` at `(x, y)` in at most `max` columns and returns the columns used.
    /// Text that does not fit ends in `…`. Control characters are dropped.
    pub fn put(&mut self, x: u16, y: u16, max: u16, text: &str, style: Style) -> u16 {
        let room = usize::from(max.min(self.width.saturating_sub(x)));
        if room == 0 || y >= self.height {
            return 0;
        }
        let text = truncate(text, room);
        let mut column = x;
        for ch in text.chars() {
            let width = char_width(ch);
            if width == 0 {
                continue;
            }
            let Some(index) = self.index(column, y) else {
                break;
            };
            self.cells[index] = Cell {
                ch: Some(ch),
                style,
            };
            if width == 2
                && let Some(next) = self.index(column + 1, y)
            {
                self.cells[next] = Cell { ch: None, style };
            }
            column += width as u16;
        }
        column - x
    }

    /// Draws `text` so it ends at column `right` (exclusive). Returns its start column.
    pub fn put_right(&mut self, right: u16, y: u16, max: u16, text: &str, style: Style) -> u16 {
        let text = truncate(text, usize::from(max));
        let start = right.saturating_sub(text_width(&text) as u16);
        self.put(start, y, max, &text, style);
        start
    }

    fn row(&self, y: u16) -> &[Cell] {
        let start = usize::from(y) * usize::from(self.width);
        &self.cells[start..start + usize::from(self.width)]
    }

    fn write_row(&self, out: &mut String, y: u16) {
        let mut current: Option<Style> = None;
        for cell in self.row(y) {
            let Some(ch) = cell.ch else {
                continue;
            };
            if current != Some(cell.style) {
                cell.style.write_sgr(out);
                current = Some(cell.style);
            }
            out.push(ch);
        }
        out.push_str("\x1b[0m");
    }

    /// The escape sequences that turn `previous` into this frame. Only rows that
    /// differ are sent; with no previous frame, or after a resize, every row is.
    pub fn render_diff(&self, previous: Option<&Canvas>) -> String {
        use std::fmt::Write as _;
        let previous = previous.filter(|p| p.width == self.width && p.height == self.height);
        let mut out = String::new();
        for y in 0..self.height {
            if previous.is_some_and(|p| p.row(y) == self.row(y)) {
                continue;
            }
            if out.is_empty() {
                // Synchronized output: the terminal shows the rows as one update.
                out.push_str("\x1b[?2026h");
            }
            // The row is cleared first and then written. A row holding a
            // double-width character has fewer cells than columns, and clearing
            // after a row that reaches the last column would erase that column.
            let _ = write!(out, "\x1b[{};1H\x1b[K", y + 1);
            self.write_row(&mut out, y);
        }
        if !out.is_empty() {
            out.push_str("\x1b[?2026l");
        }
        out
    }

    /// The frame as text, one line per row, for a pipe or a test.
    pub fn render_plain(&self) -> String {
        let mut out = String::new();
        for y in 0..self.height {
            let line: String = self.row(y).iter().filter_map(|cell| cell.ch).collect();
            out.push_str(line.trim_end());
            out.push('\n');
        }
        out
    }
}

#[cfg(test)]
#[allow(clippy::unwrap_used)]
mod tests {
    use super::*;

    #[test]
    fn double_width_characters_take_two_columns() {
        assert_eq!(char_width('a'), 1);
        assert_eq!(char_width('⚡'), 2);
        assert_eq!(char_width('💬'), 2);
        assert_eq!(char_width('語'), 2);
        assert_eq!(char_width('\u{0301}'), 0);
        assert_eq!(text_width("a⚡b"), 4);
    }

    #[test]
    fn text_is_cut_by_columns_not_characters() {
        assert_eq!(truncate("日本語のテキスト", 7), "日本語…");
        assert_eq!(truncate("short", 10), "short");
        assert_eq!(truncate_start("/Users/me/code/api", 8), "…ode/api");
        let mut canvas = Canvas::new(6, 1);
        assert_eq!(canvas.put(0, 0, 6, "⚡⚡⚡⚡", Style::PLAIN), 5);
        assert_eq!(canvas.render_plain(), "⚡⚡…\n");
    }

    #[test]
    fn only_changed_rows_are_repainted() {
        let mut first = Canvas::new(8, 3);
        first.put(0, 0, 8, "one", Style::PLAIN);
        first.put(0, 1, 8, "two", Style::PLAIN);
        assert!(first.render_diff(None).contains("\x1b[3;1H"));
        let mut second = Canvas::new(8, 3);
        second.put(0, 0, 8, "one", Style::PLAIN);
        second.put(0, 1, 8, "TWO", Style::PLAIN);
        let diff = second.render_diff(Some(&first));
        assert!(diff.contains("\x1b[2;1H") && diff.contains("TWO"));
        assert!(!diff.contains("\x1b[1;1H") && !diff.contains("\x1b[3;1H"));
        assert!(second.render_diff(Some(&second)).is_empty());
    }
}
