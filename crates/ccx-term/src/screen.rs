//! What the panel draws: a snapshot of the visible grid as coloured spans, with colours already resolved.

use alacritty_terminal::grid::Dimensions;
use alacritty_terminal::index::{Column, Line, Point};
use alacritty_terminal::term::cell::{Cell, Flags};
use alacritty_terminal::vte::ansi::{Color, NamedColor};
use alacritty_terminal::Term;

/// 24-bit colour.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Rgb(pub u8, pub u8, pub u8);

/// Default colours and the 16 ANSI colours, supplied by the theme.
#[derive(Debug, Clone)]
pub struct Palette {
    pub fg: Rgb,
    pub bg: Rgb,
    pub ansi: [Rgb; 16],
    /// Background of selected cells, and the text colour on it.
    pub selection_bg: Rgb,
    pub selection_fg: Rgb,
}

impl Palette {
    fn indexed(&self, i: u8) -> Rgb {
        match i {
            0..=15 => self.ansi[i as usize],
            16..=231 => {
                let n = i - 16;
                let lvl = |v: u8| if v == 0 { 0 } else { 55 + 40 * v };
                Rgb(lvl(n / 36), lvl(n / 6 % 6), lvl(n % 6))
            }
            _ => {
                let g = 8 + 10 * (i - 232);
                Rgb(g, g, g)
            }
        }
    }

    fn resolve(&self, c: Color, dim: bool) -> Rgb {
        match c {
            Color::Spec(r) => Rgb(r.r, r.g, r.b),
            Color::Indexed(i) => self.indexed(i),
            Color::Named(n) => match n {
                NamedColor::Foreground | NamedColor::BrightForeground | NamedColor::Cursor => self.fg,
                NamedColor::Background => self.bg,
                NamedColor::DimForeground => mix(self.fg, self.bg),
                other => {
                    let i = other as usize;
                    match i {
                        0..=15 => self.ansi[i],
                        // Dim black..white follow the cursor entry (259..=266).
                        _ if i >= NamedColor::DimBlack as usize && i <= NamedColor::DimWhite as usize => {
                            mix(self.ansi[i - NamedColor::DimBlack as usize], self.bg)
                        }
                        _ => {
                            let _ = dim;
                            self.fg
                        }
                    }
                }
            },
        }
    }
}

fn mix(a: Rgb, b: Rgb) -> Rgb {
    let m = |x: u8, y: u8| ((x as u16 * 2 + y as u16) / 3) as u8;
    Rgb(m(a.0, b.0), m(a.1, b.1), m(a.2, b.2))
}

/// A run of cells with the same look.
#[derive(Debug, Clone, PartialEq)]
pub struct Span {
    pub text: String,
    pub fg: Rgb,
    /// `None` when the cell uses the panel background, so the panel draws nothing for it.
    pub bg: Option<Rgb>,
    pub bold: bool,
    pub italic: bool,
    pub underline: bool,
    pub strike: bool,
    /// First column of the span and its width in cells (wide characters count twice).
    pub col: usize,
    pub cells: usize,
}

#[derive(Debug, Clone, Default)]
pub struct Screen {
    pub cols: usize,
    pub rows: Vec<Vec<Span>>,
    /// Visible cursor as (row, col), unless hidden or scrolled away.
    pub cursor: Option<(usize, usize)>,
    /// Lines scrolled back from the prompt (0 at the bottom).
    pub scrolled: usize,
    /// Lines of scrollback above the screen.
    pub history: usize,
    pub alt_screen: bool,
}

pub(crate) fn snapshot<T>(term: &Term<T>, pal: &Palette) -> Screen {
    let grid = term.grid();
    let (cols, lines) = (grid.columns(), grid.screen_lines());
    let offset = grid.display_offset();
    let sel = term.selection.as_ref().and_then(|s| s.to_range(term));
    let mut rows = Vec::with_capacity(lines);
    for r in 0..lines {
        let line = Line(r as i32 - offset as i32);
        let mut spans: Vec<Span> = Vec::new();
        let mut c = 0;
        while c < cols {
            let cell = &grid[Point::new(line, Column(c))];
            if cell.flags.intersects(Flags::WIDE_CHAR_SPACER | Flags::LEADING_WIDE_CHAR_SPACER) {
                c += 1;
                continue;
            }
            let width = if cell.flags.contains(Flags::WIDE_CHAR) { 2 } else { 1 };
            let dim = cell.flags.contains(Flags::DIM);
            let (mut fg, mut bg) = (pal.resolve(cell.fg, dim), pal.resolve(cell.bg, dim));
            if cell.flags.contains(Flags::INVERSE) {
                std::mem::swap(&mut fg, &mut bg);
            }
            if cell.flags.contains(Flags::HIDDEN) {
                fg = bg;
            }
            if sel.is_some_and(|s| s.contains(Point::new(line, Column(c)))) {
                (fg, bg) = (pal.selection_fg, pal.selection_bg);
            }
            let bold = cell.flags.contains(Flags::BOLD);
            let italic = cell.flags.contains(Flags::ITALIC);
            let underline = cell.flags.intersects(Flags::ALL_UNDERLINES);
            let strike = cell.flags.contains(Flags::STRIKEOUT);
            let bg = (bg != pal.bg).then_some(bg);
            match spans.last_mut() {
                Some(s)
                    if s.fg == fg && s.bg == bg && s.bold == bold && s.italic == italic && s.underline == underline && s.strike == strike =>
                {
                    push_cell(&mut s.text, cell);
                    s.cells += width;
                }
                _ => {
                    let mut text = String::new();
                    push_cell(&mut text, cell);
                    spans.push(Span { text, fg, bg, bold, italic, underline, strike, col: c, cells: width });
                }
            }
            c += width;
        }
        // Trailing blank, unstyled cells carry nothing.
        while let Some(s) = spans.last() {
            if s.bg.is_none() && !s.underline && s.text.chars().all(|ch| ch == ' ') {
                spans.pop();
            } else {
                break;
            }
        }
        if let Some(s) = spans.last_mut() {
            if s.bg.is_none() && !s.underline {
                let t = s.text.trim_end_matches(' ').len();
                let removed = s.text.len() - t;
                s.text.truncate(t);
                s.cells -= removed;
            }
        }
        rows.push(spans);
    }
    let cur = grid.cursor.point;
    let shown = term.mode().contains(alacritty_terminal::term::TermMode::SHOW_CURSOR) && offset == 0;
    let cursor = shown.then(|| (cur.line.0.max(0) as usize, cur.column.0));
    Screen { cols, rows, cursor, scrolled: offset, history: grid.history_size(), alt_screen: term.mode().contains(alacritty_terminal::term::TermMode::ALT_SCREEN) }
}

/// A cell's character and the zero-width ones stacked on it. A tab is kept by the grid in the first cell it skipped,
/// followed by the blanks it drew, so it reads as one of them.
fn push_cell(out: &mut String, cell: &Cell) {
    out.push(if matches!(cell.c, '\0' | '\t') { ' ' } else { cell.c });
    out.extend(cell.zerowidth().into_iter().flatten());
}

/// Text of lines `from..to` (absolute: 0 is the oldest scrollback line), wrapped lines joined, trailing blanks cut.
pub(crate) fn text_lines<T>(term: &Term<T>, from: i32, to: i32) -> Vec<String> {
    let grid = term.grid();
    let hist = grid.history_size() as i32;
    let cols = grid.columns();
    let mut out: Vec<String> = Vec::new();
    let mut carry = false;
    for abs in from.max(0)..to.min(hist + grid.screen_lines() as i32) {
        let line = Line(abs - hist);
        let mut s = String::new();
        for c in 0..cols {
            let cell = &grid[Point::new(line, Column(c))];
            if cell.flags.intersects(Flags::WIDE_CHAR_SPACER | Flags::LEADING_WIDE_CHAR_SPACER) {
                continue;
            }
            push_cell(&mut s, cell);
        }
        let wrapped = grid[Point::new(line, Column(cols - 1))].flags.contains(Flags::WRAPLINE);
        if wrapped {
            // The line continues on the next row: keep every cell.
        } else {
            s.truncate(s.trim_end().len());
        }
        if carry {
            if let Some(last) = out.last_mut() {
                last.push_str(&s);
            }
        } else {
            out.push(s);
        }
        carry = wrapped;
    }
    out
}
