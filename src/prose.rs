//! A document as text to read: titles, lists, tables, pictures, notes. Not the page as it is printed.
//! `docx.rs`, `odt.rs` and `html.rs` find its blocks, here they are cut in lines.
use crate::term::{Rgb, Theme, width};
use crate::text::{Figure, Line, Lines, Strip, Style, flow};

/// Longest line that is comfortable to read.
const WIDEST: usize = 100;

#[derive(Clone, Default, Debug)]
pub struct Paragraph {
    pub line: Line,
    /// Bullet or number.
    pub first: Line,
    pub indent: usize,
    /// 1 center, 2 right.
    pub align: u8,
    /// 1 the title of the document or of a chapter, 2 a smaller one... 0 is text.
    pub title: u8,
    /// Space around, in twentieths of a point.
    pub before: i32,
    pub after: i32,
    pub style: String,
}

pub enum Block {
    Text(Paragraph),
    Table(Vec<Vec<Cell>>, Vec<usize>),
    Picture(usize),
    Rule,
}

pub struct Cell {
    pub blocks: Vec<Block>,
    pub span: usize,
}

pub struct Prose {
    blocks: Vec<Block>,
    figures: Vec<Figure>,
    /// Height of the pictures for a width of 1, and part of the width they take.
    shapes: Vec<(f64, f64)>,
    lines: Vec<Line>,
    margin: usize,
    soft: Rgb,
    accent: Rgb,
}

/// How letters look, as far as it is written: None means like the style it is based on.
#[derive(Clone, Default)]
pub struct Look {
    pub bold: Option<bool>,
    pub italic: Option<bool>,
    pub underline: Option<bool>,
    pub strike: Option<bool>,
    pub caps: Option<bool>,
    pub hidden: Option<bool>,
    pub color: Option<Option<Rgb>>,
    pub back: Option<Option<Rgb>>,
}

/// What a style says of a paragraph.
#[derive(Clone, Default)]
pub struct Shape {
    pub look: Look,
    pub title: Option<u8>,
    pub list: Option<String>,
    pub level: Option<usize>,
    pub align: Option<u8>,
    pub left: Option<i32>,
    pub hanging: Option<i32>,
    pub before: Option<i32>,
    pub after: Option<i32>,
    pub close: Option<bool>,
}

impl Look {
    pub fn over(self, base: &Look) -> Look {
        Look {
            bold: self.bold.or(base.bold),
            italic: self.italic.or(base.italic),
            underline: self.underline.or(base.underline),
            strike: self.strike.or(base.strike),
            caps: self.caps.or(base.caps),
            hidden: self.hidden.or(base.hidden),
            color: self.color.or(base.color),
            back: self.back.or(base.back),
        }
    }

    pub fn style(&self, theme: &Theme) -> Style {
        let back = self.back.flatten();
        // The highlighter has light colors: the text on it is dark
        let color = if back.is_some_and(|b| b != theme.shade) { Some(Rgb::hex(0x1e1e2e)) } else { self.color.flatten() };
        let on = |setting: Option<bool>| setting.unwrap_or(false);
        Style { bold: on(self.bold), italic: on(self.italic), underline: on(self.underline), strike: on(self.strike), color, back, link: None }
    }
}

/// A real color, that can be read on the background of the terminal. Black, white and grays are left to it.
pub fn visible(c: Rgb, theme: &Theme) -> bool {
    let light = |c: Rgb| c.0 as i32 * 3 + c.1 as i32 * 6 + c.2 as i32;
    let (high, low) = (c.0.max(c.1).max(c.2), c.0.min(c.1).min(c.2));
    high - low > 50 && (light(c) - light(theme.back)).abs() > 700
}

impl Shape {
    pub fn over(self, base: &Shape) -> Shape {
        Shape {
            look: self.look.over(&base.look),
            title: self.title.or(base.title),
            list: self.list.or(base.list.clone()),
            level: self.level.or(base.level),
            align: self.align.or(base.align),
            left: self.left.or(base.left),
            hanging: self.hanging.or(base.hanging),
            before: self.before.or(base.before),
            after: self.after.or(base.after),
            close: self.close.or(base.close),
        }
    }
}

/// Text in which many spaces and new lines count as one space, and none at the start of a line.
pub fn collapse(text: &str, line: &mut Line, style: &Style) {
    let mut out = String::new();
    for c in text.chars() {
        let last = out.chars().last().or(line.text.chars().last()).unwrap_or(' ');
        match c {
            ' ' | '\n' | '\r' | '\t' if last == ' ' || last == '\n' => {}
            ' ' | '\n' | '\r' | '\t' => out.push(' '),
            c => out.push(c),
        }
    }
    line.push(&out, style);
}

/// A number as lists write it.
pub fn number(n: usize, kind: &str) -> String {
    let letters = |a: u8| ((a + ((n.max(1) - 1) % 26) as u8) as char).to_string().repeat((n.max(1) - 1) / 26 + 1);
    let roman = || {
        let (mut n, mut out) = (n.min(3999), String::new());
        for (value, text) in [
            (1000, "m"),
            (900, "cm"),
            (500, "d"),
            (400, "cd"),
            (100, "c"),
            (90, "xc"),
            (50, "l"),
            (40, "xl"),
            (10, "x"),
            (9, "ix"),
            (5, "v"),
            (4, "iv"),
            (1, "i"),
        ] {
            while n >= value {
                out += text;
                n -= value;
            }
        }
        out
    };
    match kind {
        "lowerLetter" => letters(b'a'),
        "upperLetter" => letters(b'A'),
        "lowerRoman" => roman(),
        "upperRoman" => roman().to_uppercase(),
        "decimalZero" => format!("{n:02}"),
        "none" => String::new(),
        _ => n.to_string(),
    }
}

/// Cuts a line where the text has a new line.
fn split(line: &Line) -> Vec<Line> {
    let mut out = vec![];
    let mut start = 0;
    for part in line.text.split('\n') {
        out.push(line.cut(start, start + part.len()));
        start += part.len() + 1;
    }
    out
}

impl Prose {
    /// Each picture comes with its height for a width of 1, and the part of the width it takes.
    pub fn new(blocks: Vec<Block>, pictures: Vec<(Vec<u8>, f64, f64)>, theme: &Theme) -> Prose {
        let shapes = pictures.iter().map(|p| (p.1, p.2)).collect();
        let figures = pictures.into_iter().map(|(data, ..)| Figure { data, cols: 0, rows: 0 }).collect();
        Prose { blocks, figures, shapes, lines: vec![], margin: 1, soft: theme.soft, accent: theme.blue }
    }

    fn lay(&self, blocks: &[Block], wide: usize) -> Vec<Line> {
        let mut out: Vec<Line> = vec![];
        let soft = Style { color: Some(self.soft), ..Style::default() };
        let blank = |out: &mut Vec<Line>| {
            if out.last().is_some_and(|l| !l.text.is_empty() || !l.strips.is_empty()) {
                out.push(Line::default());
            }
        };
        // Space asked by the paragraph before, and its style if those alike stay close
        let (mut space, mut style) = (0, "");
        for block in blocks {
            match block {
                Block::Text(p) => {
                    let close = !p.style.is_empty() && p.style == style;
                    if (space.max(p.before) >= 100 && !close) || p.title > 0 {
                        blank(&mut out);
                    }
                    (space, style) = (if p.title > 0 { 200 } else { p.after }, &p.style);
                    let indent = p.indent.min(wide / 3);
                    for (i, line) in split(&p.line).iter().enumerate() {
                        let mut first = Line::default();
                        first.push(&" ".repeat(indent), &Style::default());
                        if i == 0 {
                            first.append(&p.first);
                        } else {
                            first.push(&" ".repeat(width(&p.first.text)), &Style::default());
                        }
                        for made in flow(line, &first, wide) {
                            let gap = wide.saturating_sub(width(&made.text));
                            let gap = [0, gap / 2, gap][p.align as usize];
                            if gap == 0 {
                                out.push(made);
                            } else {
                                let mut moved = Line::default();
                                moved.push(&" ".repeat(gap), &Style::default());
                                moved.append(&made);
                                out.push(moved);
                            }
                        }
                    }
                    if p.title == 1 {
                        let mut rule = Line::default();
                        rule.push(&"─".repeat(wide), &Style { color: Some(self.accent), ..Style::default() });
                        out.push(rule);
                    }
                }
                Block::Rule => {
                    blank(&mut out);
                    let mut rule = Line::default();
                    rule.push(&"╌".repeat(wide), &soft);
                    out.push(rule);
                    (space, style) = (200, "");
                }
                Block::Picture(i) => {
                    blank(&mut out);
                    let f = &self.figures[*i];
                    if f.cols > wide {
                        // In a cell too narrow for it
                        let mut line = Line::default();
                        line.push("[picture]", &soft);
                        out.push(line);
                    } else {
                        out.extend((0..f.rows).map(|row| Line { strips: vec![Strip { picture: *i, col: 0, row }], ..Line::default() }));
                    }
                    (space, style) = (200, "");
                }
                Block::Table(rows, grid) => {
                    blank(&mut out);
                    out.extend(self.table(rows, grid, wide, &soft));
                    (space, style) = (200, "");
                }
            }
        }
        while out.last().is_some_and(|l| l.text.is_empty() && l.strips.is_empty()) {
            out.pop();
        }
        out
    }

    /// Width of the longest line, and of the longest word.
    fn needs(&self, blocks: &[Block]) -> (usize, usize) {
        let need = |block: &Block| match block {
            Block::Text(p) => {
                let extra = p.indent + width(&p.first.text);
                let line = p.line.text.split('\n').map(width).max().unwrap_or(0);
                (line + extra, p.line.text.split_whitespace().map(width).max().unwrap_or(0) + extra)
            }
            Block::Picture(i) => (self.figures[*i].cols, self.figures[*i].cols.min(12)),
            Block::Table(rows, _) => {
                let row = |r: &Vec<Cell>| r.iter().map(|c| self.needs(&c.blocks).0 + 3).sum::<usize>() + 1;
                (rows.iter().map(row).max().unwrap_or(0), 12)
            }
            Block::Rule => (0, 0),
        };
        blocks.iter().map(need).fold((0, 0), |a, b| (a.0.max(b.0), a.1.max(b.1)))
    }

    fn table(&self, rows: &[Vec<Cell>], grid: &[usize], wide: usize, soft: &Style) -> Vec<Line> {
        let count = rows.iter().map(|r| r.iter().map(|c| c.span).sum::<usize>()).max().unwrap_or(0);
        if count == 0 {
            return vec![];
        }
        let room = wide.saturating_sub(count * 3 + 1).max(count);
        let (mut wants, mut least) = (vec![1; count], vec![1; count]);
        for row in rows {
            let mut col = 0;
            for cell in row {
                if cell.span == 1 {
                    let (line, word) = self.needs(&cell.blocks);
                    (wants[col], least[col]) = (wants[col].max(line), least[col].max(word.min(20)));
                }
                col += cell.span;
            }
        }
        // Every column has the room for its words, if there is; then those that want more share the rest
        let mut widths = if least.iter().sum::<usize>() <= room { least } else { vec![(room / count).max(1); count] };
        let mut left = room.saturating_sub(widths.iter().sum());
        while left > 0 {
            let hungry: Vec<usize> = (0..count).filter(|&c| widths[c] < wants[c]).collect();
            if hungry.is_empty() {
                break;
            }
            // As much as in Word, when it says it
            let weight = |c: usize| grid.get(c).copied().filter(|_| grid.len() == count).unwrap_or(1).max(1);
            let total: usize = hungry.iter().map(|&c| weight(c)).sum();
            let before = left;
            for &c in &hungry {
                let more = (before * weight(c) / total).max(1).min(wants[c] - widths[c]).min(left);
                widths[c] += more;
                left -= more;
            }
        }
        // Where the vertical lines of a row are, counting columns of the terminal
        let edges = |row: &[Cell]| {
            let (mut x, mut col, mut out) = (0, 0, vec![0]);
            for cell in row {
                let end = (col + cell.span).min(count);
                x += widths[col.min(count)..end].iter().map(|w| w + 3).sum::<usize>();
                col = end;
                out.push(x);
            }
            out
        };
        let border = |above: Option<&[usize]>, below: Option<&[usize]>| {
            let end = above.iter().chain(&below).filter_map(|e| e.last()).max().copied().unwrap_or(0);
            let has = |edges: Option<&[usize]>, x: usize| edges.is_some_and(|e| e.contains(&x));
            let sign = |x: usize| match (has(above, x), has(below, x), x == 0, x == end) {
                (true, true, true, _) => '├',
                (true, true, _, true) => '┤',
                (true, true, ..) => '┼',
                (false, true, true, _) => '┌',
                (false, true, _, true) => '┐',
                (false, true, ..) => '┬',
                (true, false, true, _) => '└',
                (true, false, _, true) => '┘',
                (true, false, ..) => '┴',
                _ => '─',
            };
            let mut line = Line::default();
            line.push(&(0..=end).map(sign).collect::<String>(), soft);
            line
        };
        let mut out = vec![];
        let mut above: Option<Vec<usize>> = None;
        for row in rows.iter().filter(|r| !r.is_empty()) {
            let here = edges(row);
            out.push(border(above.as_deref(), Some(&here)));
            let cells: Vec<Vec<Line>> = row.iter().zip(here.windows(2)).map(|(c, x)| self.lay(&c.blocks, (x[1] - x[0]).saturating_sub(3).max(1))).collect();
            let tall = cells.iter().map(Vec::len).max().unwrap_or(0).max(1);
            for i in 0..tall {
                let mut line = Line::default();
                for (cell, x) in cells.iter().zip(here.windows(2)) {
                    line.push("│ ", soft);
                    let start = width(&line.text);
                    if let Some(part) = cell.get(i) {
                        line.append(part);
                        line.strips.extend(part.strips.iter().map(|s| Strip { col: s.col + start, ..*s }));
                    }
                    line.push(&" ".repeat(x[1].saturating_sub(width(&line.text))), &Style::default());
                }
                line.push("│", soft);
                out.push(line);
            }
            above = Some(here);
        }
        out.push(border(above.as_deref(), None));
        out
    }
}

impl Lines for Prose {
    fn count(&self) -> (usize, bool) {
        (self.lines.len(), false)
    }

    fn line(&self, i: usize) -> Line {
        self.lines[i].clone()
    }

    fn resize(&mut self, cols: usize, cell: (i32, i32)) {
        let wide = cols.saturating_sub(2).clamp(10, WIDEST);
        self.margin = (cols.saturating_sub(wide) / 2).max(1);
        for (figure, (tall, part)) in self.figures.iter_mut().zip(&self.shapes) {
            let cols = (wide as f64 * part).round().max(1.0);
            let rows = (cols * cell.0 as f64 * tall / cell.1 as f64).round().max(1.0);
            // Not taller than a window
            let shrink = (40.0 / rows).min(1.0);
            (figure.cols, figure.rows) = ((cols * shrink).round().max(1.0) as usize, (rows * shrink).round().max(1.0) as usize);
        }
        self.lines = self.lay(&self.blocks, wide);
    }

    fn margin(&self) -> usize {
        self.margin
    }

    fn figure(&self, i: usize) -> Option<&Figure> {
        self.figures.get(i)
    }

    fn find(&self, text: &str, from: usize, forward: bool) -> Option<usize> {
        let has = |i: &usize| crate::file::find(self.lines[*i].text.as_bytes(), text.as_bytes(), 0).is_some();
        if forward { (from..self.lines.len()).find(has) } else { (0..from.min(self.lines.len())).rev().find(has) }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn numbers_of_lists() {
        assert_eq!(number(28, "lowerLetter"), "bb");
        assert_eq!(number(1994, "upperRoman"), "MCMXCIV");
        assert_eq!(number(3, "decimal"), "3");
        assert_eq!(number(0, "lowerLetter"), "a");
    }
}
