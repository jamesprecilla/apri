//! The view of what is read from top to bottom: plain text, and documents already cut in lines.
use crate::file::{Bytes, decode};
use crate::mac::{Album, Canvas, Rect};
use crate::pages::color;
use crate::rows::Rows;
use crate::shelf::{Picture, Shelf, save};
use crate::term::{self, Input, Rgb, plain, width};
use crate::ui::{Screen, Ui, breaks, thousands};
use std::collections::HashMap;
use std::sync::Arc;

#[derive(Clone, Default, PartialEq, Debug)]
pub struct Style {
    pub bold: bool,
    pub italic: bool,
    pub underline: bool,
    pub strike: bool,
    pub color: Option<Rgb>,
    pub back: Option<Rgb>,
    pub link: Option<Arc<str>>,
}

/// A row of a picture: which one, the column where it starts, which row of it.
#[derive(Clone, Copy, PartialEq, Debug)]
pub struct Strip {
    pub picture: usize,
    pub col: usize,
    pub row: usize,
}

#[derive(Clone, Default, Debug)]
pub struct Line {
    pub text: String,
    /// Where each style ends, in bytes.
    pub styles: Vec<(usize, Style)>,
    pub strips: Vec<Strip>,
}

impl Line {
    pub fn push(&mut self, text: &str, style: &Style) {
        if text.is_empty() {
            return;
        }
        self.text += text;
        match self.styles.last_mut() {
            Some((end, last)) if last == style => *end = self.text.len(),
            _ => self.styles.push((self.text.len(), style.clone())),
        }
    }

    pub fn append(&mut self, other: &Line) {
        let mut start = 0;
        for (end, style) in &other.styles {
            self.push(&other.text[start..*end], style);
            start = *end;
        }
    }

    /// Part of the line, with its styles.
    pub fn cut(&self, from: usize, to: usize) -> Line {
        let mut out = Line::default();
        let mut start = 0;
        for (end, style) in &self.styles {
            let (a, b) = (from.max(start), to.min(*end));
            if a < b {
                out.push(&self.text[a..b], style);
            }
            start = *end;
        }
        out
    }
}

/// A picture in a document: its file, and the cells it takes.
pub struct Figure {
    pub data: Vec<u8>,
    pub cols: usize,
    pub rows: usize,
}

pub trait Lines {
    /// How many so far, and if there may be more.
    fn count(&self) -> (usize, bool);
    fn line(&self, i: usize) -> Line;
    /// The window has this many columns, of these pixels.
    fn resize(&mut self, _cols: usize, _cell: (i32, i32)) {}
    /// Columns on the left of the text.
    fn margin(&self) -> usize {
        1
    }
    fn find(&self, text: &str, from: usize, forward: bool) -> Option<usize>;
    fn figure(&self, _: usize) -> Option<&Figure> {
        None
    }
}

/// A text file, with the titles of markdown in evidence.
pub struct Plain {
    rows: Arc<Rows>,
    markdown: Option<Rgb>,
}

impl Plain {
    pub fn open(data: Bytes, markdown: Option<Rgb>) -> Plain {
        let next = |data: &[u8], at: usize| memchr::memchr(b'\n', &data[at..]).map_or(data.len(), |i| at + i + 1);
        Plain { rows: Rows::open(data, Box::new(next)), markdown }
    }
}

impl Lines for Plain {
    fn count(&self) -> (usize, bool) {
        self.rows.count()
    }

    fn line(&self, i: usize) -> Line {
        // Nobody reads a line of a megabyte
        let row = self.rows.row(i);
        let text = decode(&row[..row.len().min(1 << 20)]);
        let mut clean = String::with_capacity(text.len());
        for c in text.chars() {
            match c {
                '\t' => clean += &" ".repeat(4 - clean.len() % 4),
                c if c.is_control() => {}
                c => clean.push(c),
            }
        }
        let title = self.markdown.filter(|_| clean.starts_with('#') && clean.trim_start_matches('#').starts_with(' '));
        let mut line = Line::default();
        line.push(&clean, &Style { bold: title.is_some(), color: title, ..Style::default() });
        line
    }

    fn find(&self, text: &str, from: usize, forward: bool) -> Option<usize> {
        self.rows.find(text, from, forward)
    }
}

pub struct Text<L: Lines> {
    lines: L,
    name: String,
    /// First row in the window: the line, and which part of it if it is long.
    top: (usize, usize),
    /// Line of the last thing found.
    found: Option<usize>,
    size: (usize, usize),
    cell: (i32, i32),
    shelf: Option<Shelf>,
    pictures: HashMap<usize, Option<Picture>>,
    shown: Vec<u32>,
    failed: bool,
}

impl<L: Lines> Text<L> {
    pub fn new(lines: L, name: String, line: usize) -> Text<L> {
        let (size, cell) = ((0, 1), (0, 0));
        Text { lines, name, top: (line, 0), found: None, size, cell, shelf: None, pictures: HashMap::new(), shown: vec![], failed: false }
    }

    fn room(&self) -> usize {
        self.size.0.saturating_sub(self.lines.margin() + 1).max(2)
    }

    fn parts(&self, i: usize) -> usize {
        breaks(&self.lines.line(i).text, self.room()).len()
    }

    fn down(&self, mut at: (usize, usize), rows: usize) -> (usize, usize) {
        let count = self.lines.count().0;
        for _ in 0..rows {
            at = if at.1 + 1 < self.parts(at.0) { (at.0, at.1 + 1) } else { (at.0 + 1, 0) };
            if at.0 >= count {
                return (count, 0);
            }
        }
        at
    }

    fn up(&self, mut at: (usize, usize), rows: usize) -> (usize, usize) {
        for _ in 0..rows {
            at = match at {
                (0, 0) => break,
                (line, 0) => (line - 1, self.parts(line - 1) - 1),
                (line, part) => (line, part - 1),
            };
        }
        at
    }

    /// The last screen stays full.
    fn fill(&mut self) {
        let last = self.up((self.lines.count().0, 0), self.size.1);
        self.top = self.top.min(last);
    }

    /// Gives a picture to the terminal the first time it is seen.
    fn picture(&mut self, i: usize, ui: &Ui, out: &mut String) -> Option<Picture> {
        if !ui.graphics || self.failed {
            return None;
        }
        if let Some(picture) = self.pictures.get(&i) {
            return *picture;
        }
        if self.shelf.is_none() {
            self.shelf = Shelf::new().ok();
            self.failed = self.shelf.is_none();
        }
        let (shelf, figure) = (self.shelf.as_mut()?, self.lines.figure(i)?);
        let (w, h) = (figure.cols * self.cell.0 as usize, figure.rows * self.cell.1 as usize);
        let made = Album::read(&figure.data).and_then(|album| album.image(0, w.max(h) as f64)).and_then(|image| {
            let canvas = Canvas::new(w, h, color(ui.theme.back));
            let (iw, ih) = image.size();
            let scale = (w as f64 / iw).min(h as f64 / ih);
            canvas.image(&image, Rect { x: 0.0, y: 0.0, w: iw * scale, h: ih * scale });
            let (picture, command) = shelf.load(save(&shelf.folder, &canvas.pixels, w, h)?);
            *out += &command;
            Some(picture)
        });
        self.pictures.insert(i, made);
        made
    }
}

/// Places of a text in a line, without looking at the case.
fn hits(line: &str, query: &str) -> Vec<(usize, usize)> {
    let mut out = vec![];
    let mut at = 0;
    while let Some(i) = crate::file::find(line.as_bytes(), query.as_bytes(), at) {
        at = i + query.len();
        out.push((i, at));
    }
    out
}

impl<L: Lines> Screen for Text<L> {
    fn loading(&mut self) -> bool {
        self.lines.count().1
    }

    fn draw(&mut self, ui: &Ui) -> String {
        let t = &ui.theme;
        let mut out = String::new();
        if self.size != (ui.size.cols, ui.rows()) || self.cell != ui.size.cell {
            let old = self.lines.count().0.max(1);
            (self.size, self.cell) = ((ui.size.cols, ui.rows()), ui.size.cell);
            self.lines.resize(ui.size.cols, ui.size.cell);
            // More or less the same place
            let count = self.lines.count().0;
            if count != old && self.top.0 > 0 {
                self.top = (self.top.0 * count / old, 0);
            }
            self.top.1 = 0;
            for picture in self.pictures.drain().filter_map(|p| p.1) {
                out += &term::forget(picture.id);
            }
            self.shown.clear();
            self.fill();
        }
        let (count, more) = self.lines.count();
        let (margin, room) = (self.lines.margin(), self.room());
        let mut at = self.top;
        let mut row = 0;
        // Pictures in the window: which, column, first row of the window, first row of it, how many
        let mut strips: Vec<(usize, usize, usize, usize, usize)> = vec![];
        while row < self.size.1 && at.0 < count {
            let line = self.lines.line(at.0);
            for strip in &line.strips {
                match strips.iter_mut().find(|s| s.0 == strip.picture) {
                    Some(seen) => seen.4 += 1,
                    None => strips.push((strip.picture, strip.col + margin, row, strip.row, 1)),
                }
            }
            for range in breaks(&line.text, room).into_iter().skip(at.1) {
                if row == self.size.1 {
                    break;
                }
                let part = line.cut(range.start, range.end);
                out += &format!("\x1b[{};1H\x1b[0m{}", row + 1, " ".repeat(margin));
                let marks = if ui.query.is_empty() { vec![] } else { hits(&part.text, &ui.query) };
                let mut start = 0;
                for (end, style) in &part.styles {
                    // Cut also where something found starts and ends
                    let mut edges = vec![start, *end];
                    edges.extend(marks.iter().flat_map(|m| [m.0, m.1]).filter(|e| *e > start && e < end));
                    edges.sort();
                    out += &paint(style);
                    for pair in edges.windows(2) {
                        let marked = marks.iter().any(|m| m.0 <= pair[0] && pair[1] <= m.1);
                        let text = plain(&part.text[pair[0]..pair[1]], usize::MAX);
                        out += &if marked { format!("\x1b[7m{text}\x1b[27m") } else { text };
                    }
                    if style.link.is_some() {
                        out += "\x1b]8;;\x1b\\";
                    }
                    out += "\x1b[0m";
                    start = *end;
                }
                out += "\x1b[K";
                row += 1;
            }
            at = (at.0 + 1, 0);
        }
        for row in row..self.size.1 {
            out += &format!("\x1b[{};1H\x1b[0m\x1b[K", row + 1);
        }
        if ui.covered() {
            strips.clear();
        }
        let mut shown = vec![];
        for (i, col, row, first, rows) in strips {
            if let Some(picture) = self.picture(i, ui, &mut out) {
                let ch = self.cell.1 as u32;
                let cols = (picture.w as usize / self.cell.0 as usize).min(self.size.0.saturating_sub(col));
                let crop = [0, first as u32 * ch, cols as u32 * self.cell.0 as u32, rows as u32 * ch];
                if cols > 0 {
                    out += &term::place(picture.id, (col, row), crop, (cols, rows), 1);
                    shown.push(picture.id);
                }
            }
        }
        for id in self.shown.iter().filter(|id| !shown.contains(id)) {
            out += &term::hide(*id);
        }
        self.shown = shown;
        if count == 0 && !more {
            out += &format!("\x1b[1;1H {}empty\x1b[0m", t.soft.fore());
        }
        let line = if at.0 >= count { count } else { self.top.0 + 1 };
        let percent = (line * 100).checked_div(count).unwrap_or(100);
        let left = format!(" {}{}", t.text.fore(), plain(&self.name, 200));
        out + &ui.bar(&left, &format!("{} / {}{}  {percent}%", thousands(line), thousands(count), if more { "…" } else { "" }))
    }

    fn input(&mut self, event: Input, _: &mut Ui) {
        let page = self.size.1.saturating_sub(2).max(1) as isize;
        match event {
            Input::Up => self.scroll(-1),
            Input::Down | Input::Enter => self.scroll(1),
            Input::PageUp => self.scroll(-page),
            Input::PageDown => self.scroll(page),
            _ => {}
        }
    }

    fn go(&mut self, to: usize) {
        self.top = (to.saturating_sub(1), 0);
        self.found = None;
        self.fill();
    }

    fn search(&mut self, text: &str, forward: bool, fresh: bool) -> bool {
        let count = self.lines.count().0;
        let from = match self.found.filter(|f| *f >= self.top.0) {
            Some(line) if forward && !fresh => line + 1,
            Some(line) => line,
            None => self.top.0,
        };
        let found = self.lines.find(text, from, forward).or_else(|| self.lines.find(text, if forward { 0 } else { count }, forward));
        let Some(line) = found else { return false };
        self.found = Some(line);
        let window = self.down(self.top, self.size.1.saturating_sub(1));
        if line < self.top.0 || line >= window.0 {
            // In a long line, the part that has it
            let part = hits(&self.lines.line(line).text, text)
                .first()
                .map_or(0, |hit| breaks(&self.lines.line(line).text, self.room()).iter().rposition(|r| r.start <= hit.0).unwrap_or(0));
            self.top = self.up((line, part), self.size.1 / 3);
            self.fill();
        }
        true
    }

    fn scroll(&mut self, rows: isize) {
        self.top = if rows > 0 { self.down(self.top, rows as usize) } else { self.up(self.top, rows.unsigned_abs()) };
        self.fill();
    }

    fn answered(&mut self) {
        if let Some(shelf) = &mut self.shelf {
            shelf.answered();
        }
    }

    fn help(&self) -> &'static [(&'static str, &'static str)] {
        &[("k l · arrows · wheel", "move"), ("mouse", "selects text, as always")]
    }
}

fn paint(style: &Style) -> String {
    let mut out = String::new();
    for (on, code) in [(style.bold, "1"), (style.italic, "3"), (style.underline, "4"), (style.strike, "9")] {
        if on {
            out += &format!("\x1b[{code}m");
        }
    }
    out.extend(style.color.map(Rgb::fore));
    out.extend(style.back.map(Rgb::back));
    if let Some(link) = &style.link {
        out += &format!("\x1b]8;;{}\x1b\\", plain(link, 2000));
    }
    out
}

/// Cuts a paragraph in lines, each one starting with `first` or with as many spaces.
pub fn flow(line: &Line, first: &Line, wide: usize) -> Vec<Line> {
    let indent = width(&first.text).min(wide / 2);
    let mut out = vec![];
    for (i, range) in breaks(&line.text, wide.saturating_sub(indent)).into_iter().enumerate() {
        let mut made = if i == 0 { first.clone() } else { Line::default() };
        if i > 0 {
            made.push(&" ".repeat(indent), &Style::default());
        }
        made.append(&line.cut(range.start, range.end));
        out.push(made);
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn styles_survive_the_cuts() {
        let bold = Style { bold: true, ..Style::default() };
        let mut line = Line::default();
        line.push("one ", &Style::default());
        line.push("two three", &bold);
        let mut dot = Line::default();
        dot.push("• ", &Style::default());
        let cut = flow(&line, &dot, 9);
        assert_eq!(cut.iter().map(|l| l.text.as_str()).collect::<Vec<_>>(), ["• one two", "  three"]);
        assert_eq!(cut[1].styles.last().unwrap().1, bold);
        assert_eq!(hits("Abc abC", "ABC"), [(0, 3), (4, 7)]);
    }

    #[test]
    fn plain_text() {
        let text = Plain::open(Bytes::Owned(b"a\tb\x1b[1m\r\n\n# T".to_vec()), Some(Rgb(0, 0, 0)));
        assert_eq!(text.count(), (3, false));
        assert_eq!(text.line(0).text, "a   b[1m");
        assert!(text.line(2).styles[0].1.bold);
    }
}
