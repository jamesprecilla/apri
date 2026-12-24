//! The view of csv and xlsx: rows and columns, with a current cell.
use crate::term::{Input, Theme, plain, width};
use crate::ui::{Screen, Ui, thousands};
use std::sync::Arc;

const WIDEST: usize = 40;
/// Rows looked at to choose the width and the side of the columns.
const SAMPLE: usize = 200;

pub trait Sheet: Send + Sync {
    /// Rows found so far, and if there may be more.
    fn rows(&self) -> (usize, bool);
    /// Fills `cells` with the texts of a row.
    fn row(&self, i: usize, cells: &mut Vec<String>);
    /// First row that has this text from `from` on, or last one before `from`.
    fn find(&self, text: &str, from: usize, forward: bool) -> Option<usize>;
}

pub struct Tab {
    pub name: String,
    pub sheet: Arc<dyn Sheet>,
}

#[derive(Default, Clone)]
struct Place {
    ready: bool,
    header: Vec<String>,
    widths: Vec<usize>,
    /// Columns of numbers, aligned to the right.
    numbers: Vec<bool>,
    top: usize,
    left: usize,
    row: usize,
    col: usize,
    /// Rows and columns in the window the last time.
    window: (usize, usize),
}

pub struct Table {
    tabs: Vec<Tab>,
    places: Vec<Place>,
    at: usize,
}

fn is_number(text: &str) -> bool {
    let text = text.trim_matches(|c: char| c.is_whitespace() || "€$£%+-()".contains(c));
    text.bytes().any(|b| b.is_ascii_digit()) && text.bytes().all(|b| b.is_ascii_digit() || matches!(b, b'.' | b',' | b'E' | b'+' | b'-' | b' '))
}

fn letters(mut col: usize) -> String {
    let mut out = vec![];
    loop {
        out.insert(0, b'A' + (col % 26) as u8);
        if col < 26 {
            return String::from_utf8(out).unwrap();
        }
        col = col / 26 - 1;
    }
}

impl Place {
    /// Looks at the first rows to learn how the table is made.
    fn learn(&mut self, sheet: &dyn Sheet) {
        let (count, more) = sheet.rows();
        if self.ready || (count < SAMPLE.min(50) && more) {
            return;
        }
        self.ready = true;
        let mut rows = vec![];
        for i in 0..count.min(SAMPLE) {
            let mut cells = vec![];
            sheet.row(i, &mut cells);
            rows.push(cells);
        }
        let cols = rows.iter().map(Vec::len).max().unwrap_or(0);
        // The first row has the names if it is full of texts, and there is something under it
        let named =
            rows.len() > 1 && rows[0].len() * 4 >= cols * 3 && rows[0].iter().filter(|c| c.trim().is_empty() || is_number(c)).count() * 4 <= rows[0].len();
        if named {
            self.header = rows.remove(0);
            (self.top, self.row) = (1, 1);
        }
        for col in 0..cols {
            let cells = || rows.iter().filter_map(|r| r.get(col)).filter(|c| !c.is_empty());
            let name = self.header.get(col).map_or(1, |h| width(h));
            self.widths.push(cells().map(|c| width(c)).chain([name, 3]).max().unwrap_or(1).min(WIDEST));
            let (all, numbers) = (cells().count(), cells().filter(|c| is_number(c)).count());
            self.numbers.push(numbers * 10 >= all * 9 && numbers > 0);
        }
    }

    fn first(&self) -> usize {
        !self.header.is_empty() as usize
    }

    fn clamp(&mut self, count: usize) {
        self.row = self.row.clamp(self.first(), count.saturating_sub(1).max(self.first()));
        self.col = self.col.min(self.widths.len().saturating_sub(1));
    }

    /// Moves the window so that the current cell is in it.
    fn follow(&mut self, rows: usize, room: usize) {
        self.top = self.top.clamp((self.row + 1).saturating_sub(rows), self.row).max(self.first());
        self.left = self.left.min(self.col);
        while self.left < self.col && self.widths[self.left..=self.col].iter().map(|w| w + 2).sum::<usize>() > room {
            self.left += 1;
        }
    }
}

impl Table {
    pub fn new(tabs: Vec<Tab>) -> Table {
        Table { places: vec![Place::default(); tabs.len()], tabs, at: 0 }
    }

    fn value(&self) -> String {
        let place = &self.places[self.at];
        let mut cells = vec![];
        if place.row < self.tabs[self.at].sheet.rows().0 {
            self.tabs[self.at].sheet.row(place.row, &mut cells);
        }
        cells.get_mut(place.col).map(std::mem::take).unwrap_or_default()
    }

    fn name(&self, col: usize) -> String {
        self.places[self.at].header.get(col).filter(|h| !h.is_empty()).cloned().unwrap_or_else(|| letters(col))
    }

    fn cell(text: &str, wide: usize, right: bool) -> String {
        let text = if text.contains(['\n', '\r']) { &text.replace("\r\n", "⏎").replace(['\n', '\r'], "⏎") } else { text };
        let mut out = plain(text, wide);
        let mut long = width(&out);
        if long < width(text) {
            out = plain(text, wide - 1) + "…";
            long = width(&out);
        }
        let gap = " ".repeat(wide.saturating_sub(long));
        if right { gap + &out } else { out + &gap }
    }

    fn draw_tabs(&self, t: &Theme) -> String {
        let mut out = String::new();
        // Start from a sheet that leaves room for the current one
        for (i, tab) in self.tabs.iter().enumerate().skip(self.at.saturating_sub(3)) {
            let paint = if i == self.at { t.blue.back() + &t.back.fore() } else { t.shade.back() + &t.soft.fore() };
            out += &format!("{paint} {} ", plain(&tab.name, 25));
        }
        out + &t.shade.back() + "  "
    }
}

impl Screen for Table {
    fn loading(&mut self) -> bool {
        let sheet = &self.tabs[self.at].sheet;
        self.places[self.at].learn(sheet.as_ref());
        !self.places[self.at].ready || sheet.rows().1
    }

    fn draw(&mut self, ui: &Ui) -> String {
        let t = &ui.theme;
        let sheet = &self.tabs[self.at].sheet;
        let (count, more) = sheet.rows();
        let place = &mut self.places[self.at];
        let (rows, cols) = (ui.rows().saturating_sub(1).max(1), ui.size.cols);
        let margin = thousands(count.max(100)).len().max(4) + 2;
        place.clamp(count);
        let room = cols.saturating_sub(margin);
        if !place.widths.is_empty() && place.window != (rows, room) {
            place.window = (rows, room);
            place.follow(rows, room);
        }
        let mut lines = Vec::with_capacity(rows);
        for i in place.top..(place.top + rows).min(count) {
            let mut cells = vec![];
            sheet.row(i, &mut cells);
            for (col, cell) in cells.iter().enumerate() {
                match place.widths.get_mut(col) {
                    // Wider if needed, never narrower: the columns don't dance while scrolling
                    Some(wide) if *wide < WIDEST => *wide = (*wide).max(width(cell).min(WIDEST)),
                    Some(_) => {}
                    None => {
                        place.widths.push(width(cell).clamp(3, WIDEST));
                        place.numbers.push(is_number(cell));
                    }
                }
            }
            lines.push((i, cells));
        }
        let place = &self.places[self.at];
        // Columns that start inside the window; the last may be cut
        let mut shown = vec![];
        let mut x = 0;
        for (col, wide) in place.widths.iter().enumerate().skip(place.left) {
            if x >= room {
                break;
            }
            shown.push((col, (*wide).min(room - x)));
            x += wide + 2;
        }
        let mut out = format!("\x1b[H\x1b[0m\x1b[1m{}{}", t.shade.back(), " ".repeat(margin));
        for &(col, wide) in &shown {
            let color = if col == place.col { t.blue } else { t.text };
            out += &(color.fore() + &Table::cell(&self.name(col), wide, place.numbers[col]) + "  ");
        }
        out += "\x1b[K\x1b[0m";
        for line in 0..rows {
            out += &format!("\x1b[{};1H\x1b[0m", line + 2);
            if let Some((i, cells)) = lines.get(line) {
                let current = *i == place.row;
                let back = if current { t.shade.back() } else { String::new() };
                out += &format!("{back}{}{:>w$}  ", t.soft.fore(), i + 1, w = margin - 2);
                for &(col, wide) in &shown {
                    let text = Table::cell(cells.get(col).map_or("", |c| c), wide, place.numbers[col]);
                    if current && col == place.col {
                        out += &format!("{}{}{text}\x1b[0m{back}  ", t.blue.back(), t.back.fore());
                    } else {
                        out += &format!("\x1b[39m{text}  ");
                    }
                }
            } else if line == 0 {
                out += &(t.soft.fore() + if more { "  reading…" } else { "  empty" });
            }
            out += "\x1b[K";
        }
        let tabs = if self.tabs.len() > 1 { self.draw_tabs(t) } else { " ".into() };
        let value = self.value().replace(['\n', '\r'], " ");
        let left = format!("{tabs}{} {}{}", plain(&self.name(place.col), 30), t.text.fore(), plain(&value, cols));
        let right = format!("{}{} / {}{}", letters(place.col), place.row + 1, thousands(count), if more { "…" } else { "" });
        out + &ui.bar(&left, &right)
    }

    fn input(&mut self, event: Input, ui: &mut Ui) {
        let rows = self.tabs[self.at].sheet.rows().0;
        let count = self.tabs.len();
        let place = &mut self.places[self.at];
        let page = place.window.0.max(1);
        match event {
            Input::Up => place.row = place.row.saturating_sub(1),
            Input::Down => place.row += 1,
            Input::Left => place.col = place.col.saturating_sub(1),
            Input::Right => place.col += 1,
            Input::PageUp => (place.row, place.top) = (place.row.saturating_sub(page), place.top.saturating_sub(page)),
            Input::PageDown => {
                place.top = (place.top + page).min(rows.saturating_sub(page));
                place.row += page;
            }
            Input::Tab | Input::BackTab => {
                self.at = (self.at + if event == Input::Tab { 1 } else { count - 1 }) % count;
                return;
            }
            Input::Mouse(0, x, y, true) => {
                let margin = thousands(rows.max(100)).len().max(4) + 2;
                let mut left = margin as f64;
                for col in place.left..place.widths.len() {
                    let end = left + place.widths[col] as f64 + 2.0;
                    if x >= left && x < end {
                        place.col = col;
                    }
                    left = end;
                }
                if y >= 1.0 && (y as usize) <= place.window.0 {
                    place.row = place.top + y as usize - 1;
                }
            }
            Input::Enter => {
                let value = self.value();
                ui.show(&self.name(self.places[self.at].col), &value);
                return;
            }
            Input::Key('y') => return ui.copy(&self.value()),
            Input::Key('Y') => {
                let mut cells = vec![];
                self.tabs[self.at].sheet.row(place.row, &mut cells);
                return ui.copy(&cells.join("\t"));
            }
            _ => return,
        }
        place.clamp(rows);
        if !place.widths.is_empty() {
            place.follow(place.window.0, place.window.1);
        }
    }

    fn go(&mut self, to: usize) {
        let count = self.tabs[self.at].sheet.rows().0;
        let place = &mut self.places[self.at];
        place.row = to.saturating_sub(1).min(count);
        place.clamp(count);
        if !place.widths.is_empty() {
            place.follow(place.window.0, place.window.1);
        }
    }

    fn search(&mut self, text: &str, forward: bool, fresh: bool) -> bool {
        let sheet = self.tabs[self.at].sheet.clone();
        let place = &mut self.places[self.at];
        let low = text.to_lowercase();
        let hits = |row: usize| {
            let mut cells = vec![];
            sheet.row(row, &mut cells);
            cells.iter().enumerate().filter(|(_, c)| c.to_lowercase().contains(&low)).map(|(i, _)| i).collect::<Vec<_>>()
        };
        let here = if place.row < sheet.rows().0 { hits(place.row) } else { vec![] };
        let near = |c: &usize| if forward { *c > place.col || fresh && *c == place.col } else { *c < place.col };
        let mut found = if forward { here.into_iter().find(near) } else { here.into_iter().rev().find(near) }.map(|col| (place.row, col));
        // From here on, then from the other side
        for start in [place.row + forward as usize, if forward { place.first() } else { sheet.rows().0 }] {
            let mut from = start;
            while found.is_none()
                && let Some(row) = sheet.find(text, from, forward).filter(|&row| row >= place.first())
            {
                // A text may be across two cells of the file, or have a quote: then no cell has it
                let cols = hits(row);
                found = if forward { cols.first() } else { cols.last() }.map(|&col| (row, col));
                from = row + forward as usize;
            }
        }
        let Some(cell) = found else { return false };
        (place.row, place.col) = cell;
        if !place.widths.is_empty() {
            place.follow(place.window.0, place.window.1);
        }
        true
    }

    fn scroll(&mut self, rows: isize) {
        let count = self.tabs[self.at].sheet.rows().0;
        let place = &mut self.places[self.at];
        let window = place.window.0.max(1);
        place.top = place.top.saturating_add_signed(rows).min(count.saturating_sub(window)).max(place.first());
        place.row = place.row.clamp(place.top, place.top + window - 1);
        place.clamp(count);
    }

    fn help(&self) -> &'static [(&'static str, &'static str)] {
        &[("j k l ; · arrows", "move to another cell"), ("enter", "read the whole cell"), ("y · Y", "copy the cell, copy the row"), ("tab", "next sheet")]
    }
}

/// Searches row by row, for tables that have no faster way.
pub fn find_in_rows(sheet: &dyn Sheet, text: &str, from: usize, forward: bool) -> Option<usize> {
    let low = text.to_lowercase();
    let mut cells = vec![];
    let mut has = |i: &usize| {
        cells.clear();
        sheet.row(*i, &mut cells);
        cells.iter().any(|c| c.to_lowercase().contains(&low))
    };
    if forward { (from..sheet.rows().0).find(&mut has) } else { (0..from).rev().find(&mut has) }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn names_of_columns() {
        assert_eq!([0, 25, 26, 701, 702].map(letters), ["A", "Z", "AA", "ZZ", "AAA"]);
        assert!(is_number("-1.234,50 €") && is_number("12%") && !is_number("12 mm") && !is_number(""));
    }
}
