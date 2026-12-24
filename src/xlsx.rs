//! Excel workbooks. Each sheet is read by a thread the first time it is looked at: first its beginning,
//! so that there is something to see at once, then all of it.
use crate::file::{Bytes, Zip};
use crate::table::{Sheet, Tab, find_in_rows};
use crate::xml::{Node, Reader, Token, attr, attrs, relations, unescape};
use std::sync::atomic::{AtomicU8, Ordering};
use std::sync::{Arc, OnceLock, RwLock};

/// Bytes of a sheet unpacked for the first look.
const GLANCE: usize = 1 << 19;

#[derive(Clone, Copy, PartialEq)]
enum Kind {
    Number,
    Shared,
    /// Text in the sheet itself: start and length in `Data::texts`.
    Own,
    Bool,
}

#[derive(Clone, Copy)]
struct Cell {
    value: u64,
    col: u16,
    style: u16,
    kind: Kind,
}

#[derive(Default)]
struct Data {
    cells: Vec<Cell>,
    /// Where each row starts in `cells`, and at the end where the last one ends.
    rows: Vec<u32>,
    texts: String,
}

/// Texts one after the other, and where each ends.
#[derive(Default)]
struct Texts {
    all: String,
    ends: Vec<usize>,
}

struct Book {
    zip: Zip,
    texts: OnceLock<Texts>,
    formats: Vec<Format>,
    from_1904: bool,
}

pub struct Page {
    book: Arc<Book>,
    part: String,
    data: RwLock<Arc<Data>>,
    /// 0 never looked at, 1 being read, 2 read.
    state: AtomicU8,
    me: std::sync::Weak<Page>,
}

pub fn open(data: Bytes) -> Result<Vec<Tab>, String> {
    let zip = Zip::open(data)?;
    let main = relations(&zip, "").into_iter().find(|r| r.2 == "officeDocument").map_or("xl/workbook.xml".into(), |r| r.1);
    let workbook = Node::parse(&zip.read(&main).ok_or("there is no workbook in this file")?);
    let links = relations(&zip, &main);
    let target = |kind: &str| links.iter().find(|r| r.2 == kind).map(|r| r.1.clone());
    let formats = target("styles").and_then(|part| zip.read(&part)).map(|data| formats(&Node::parse(&data))).unwrap_or_default();
    let from_1904 = workbook.child("workbookPr").and_then(|p| p.attr("date1904")).is_some_and(|v| v == "1" || v == "true");
    let list = workbook.child("sheets").map_or(&[][..], |s| &s.nodes);
    let sheets: Vec<(String, String)> = list
        .iter()
        .filter(|s| s.attr("state").is_none_or(|s| s == "visible"))
        .filter_map(|s| {
            let link = links.iter().find(|r| Some(r.0.as_str()) == s.attr("r:id").or(s.attr("id")) && r.2 == "worksheet")?;
            Some((s.attr("name").unwrap_or("").to_string(), link.1.clone()))
        })
        .collect();
    if sheets.is_empty() {
        return Err("there are no sheets in this file".into());
    }
    let book = Arc::new(Book { zip, texts: OnceLock::new(), formats, from_1904 });
    // The texts are the same for all the sheets
    let (reader, part) = (book.clone(), target("sharedStrings"));
    std::thread::spawn(move || {
        reader.texts.get_or_init(|| part.and_then(|part| reader.zip.read(&part)).map(|data| shared(&data)).unwrap_or_default());
    });
    let page = |(name, part)| {
        let book = book.clone();
        let sheet = Arc::new_cyclic(|me| Page { book, part, data: RwLock::default(), state: AtomicU8::new(0), me: me.clone() });
        Tab { name, sheet }
    };
    Ok(sheets.into_iter().map(page).collect())
}

fn shared(data: &[u8]) -> Texts {
    let mut texts = Texts::default();
    let (mut inside, mut hint) = (false, false);
    for token in (Reader { data, at: 0 }) {
        match token {
            Token::Open(b"t", _, closed) => inside = !closed && !hint,
            Token::Close(b"t") => inside = false,
            // How to pronounce the text, in Japanese
            Token::Open(b"rPh", _, closed) => hint = !closed,
            Token::Close(b"rPh") => hint = false,
            Token::Text(text) if inside => texts.all += &unescape(text),
            Token::Close(b"si") | Token::Open(b"si", _, true) => texts.ends.push(texts.all.len()),
            _ => {}
        }
    }
    texts
}

/// "BC12" is column 54, row 11, counting from 0.
fn place(name: &[u8]) -> (usize, usize) {
    let (mut col, mut row) = (0usize, 0usize);
    for &b in name {
        match b {
            b'A'..=b'Z' => col = (col * 26 + (b - b'A') as usize + 1).min(1 << 16),
            b'0'..=b'9' => row = (row * 10 + (b - b'0') as usize).min(1 << 21),
            _ => {}
        }
    }
    (col.saturating_sub(1), row.saturating_sub(1))
}

fn read(data: &[u8]) -> Data {
    let mut out = Data::default();
    let (mut row, mut col) = (0usize, 0usize);
    let (mut style, mut kind): (u16, &[u8]) = (0, b"");
    let (mut value, mut text, mut formula) = (None::<&[u8]>, String::new(), None::<&[u8]>);
    let mut inside: u8 = 0; // v, t or f
    let number = |v: &[u8]| std::str::from_utf8(v).ok().and_then(|v| v.trim().parse::<usize>().ok());
    for token in (Reader { data, at: 0 }) {
        match token {
            Token::Open(b"row", list, _) => {
                let to = attr(list, "r").and_then(number).map_or(out.rows.len(), |r| r.saturating_sub(1)).min(1 << 21);
                while out.rows.len() <= to {
                    out.rows.push(out.cells.len() as u32);
                }
                (row, col) = (out.rows.len() - 1, 0);
            }
            Token::Open(b"c", list, _) => {
                (style, kind, value, formula) = (0, b"", None, None);
                text.clear();
                for (name, v) in attrs(list) {
                    match name {
                        b"r" => col = place(v).0,
                        b"s" => style = number(v).unwrap_or(0) as u16,
                        b"t" => kind = v,
                        _ => {}
                    }
                }
            }
            Token::Open(b"v", _, false) => inside = b'v',
            Token::Open(b"t", _, false) => inside = b't',
            Token::Open(b"f", _, false) => inside = b'f',
            Token::Close(b"v" | b"t" | b"f") => inside = 0,
            Token::Text(t) => match inside {
                b'v' => value = Some(t),
                b't' => text += &unescape(t),
                b'f' => formula = Some(t),
                _ => {}
            },
            Token::Close(b"c") => {
                let mut own = |text: &str| {
                    let start = out.texts.len();
                    out.texts += text;
                    (Kind::Own, (start as u64) << 32 | text.len() as u64)
                };
                let parsed = value.and_then(|v| std::str::from_utf8(v).ok()).and_then(|v| v.trim().parse::<f64>().ok());
                let made = match (kind, value, parsed) {
                    (b"s", _, Some(i)) => Some((Kind::Shared, i as u64)),
                    (b"b", _, Some(v)) => Some((Kind::Bool, v as u64)),
                    (b"" | b"n", _, Some(v)) => Some((Kind::Number, v.to_bits())),
                    (_, Some(v), _) => Some(own(&unescape(v))),
                    _ if !text.is_empty() => Some(own(&text)),
                    // Written by a program that doesn't calculate
                    _ => formula.map(|f| own(&format!("={}", unescape(f)))),
                };
                if let Some((kind, value)) = made
                    && row < out.rows.len()
                {
                    out.cells.push(Cell { value, col: col as u16, style, kind });
                }
                col += 1;
            }
            _ => {}
        }
    }
    // Rows with nothing in them, which only have colors
    while out.rows.last() == Some(&(out.cells.len() as u32)) {
        out.rows.pop();
    }
    out.rows.push(out.cells.len() as u32);
    out
}

impl Page {
    fn start(&self) {
        if self.state.compare_exchange(0, 1, Ordering::AcqRel, Ordering::Acquire).is_err() {
            return;
        }
        let Some(me) = self.me.upgrade() else { return };
        std::thread::spawn(move || {
            let set = |data: Data| *me.data.write().unwrap() = Arc::new(data);
            let start = me.book.zip.start(&me.part, GLANCE).unwrap_or_default();
            let whole = start.len() < GLANCE;
            let mut glance = read(&start);
            if !whole {
                // The last row may be cut
                glance.rows.pop();
            }
            // The cells are nothing without their texts
            me.book.texts.wait();
            set(glance);
            if !whole {
                let data = me.book.zip.read(&me.part).unwrap_or_default();
                set(read(&data));
            }
            me.state.store(2, Ordering::Release);
        });
    }

    fn text(&self, data: &Data, cell: &Cell) -> String {
        let format = self.book.formats.get(cell.style as usize);
        match cell.kind {
            Kind::Number => {
                let value = f64::from_bits(cell.value);
                format.map_or_else(|| general(value), |f| f.show(value, self.book.from_1904))
            }
            Kind::Bool => if cell.value == 1 { "TRUE" } else { "FALSE" }.into(),
            Kind::Own => {
                let (start, len) = ((cell.value >> 32) as usize, cell.value as u32 as usize);
                data.texts[start..start + len].into()
            }
            Kind::Shared => {
                let (Some(texts), i) = (self.book.texts.get(), cell.value as usize) else { return String::new() };
                let start = if i == 0 { 0 } else { texts.ends.get(i - 1).copied().unwrap_or(0) };
                texts.ends.get(i).map_or(String::new(), |&end| texts.all[start..end].into())
            }
        }
    }
}

impl Sheet for Page {
    fn rows(&self) -> (usize, bool) {
        self.start();
        let more = self.state.load(Ordering::Acquire) != 2;
        (self.data.read().unwrap().rows.len().saturating_sub(1), more)
    }

    fn row(&self, i: usize, out: &mut Vec<String>) {
        let data = self.data.read().unwrap().clone();
        let (Some(&start), Some(&end)) = (data.rows.get(i), data.rows.get(i + 1)) else { return };
        for cell in &data.cells[start as usize..end as usize] {
            while out.len() < cell.col as usize {
                out.push(String::new());
            }
            out.push(self.text(&data, cell));
        }
    }

    fn find(&self, text: &str, from: usize, forward: bool) -> Option<usize> {
        find_in_rows(self, text, from, forward)
    }
}

// ---- how numbers are written

/// A number format of Excel, as far as it changes how to read the number.
#[derive(Debug, PartialEq)]
enum Format {
    General,
    /// Decimals, thousands apart, percent, text before and after.
    Number(usize, bool, bool, String, String),
    Date(String),
}

fn formats(styles: &Node) -> Vec<Format> {
    let own = styles.child("numFmts").map_or(&[][..], |n| &n.nodes);
    let code = |id: &str| own.iter().find(|n| n.attr("numFmtId") == Some(id)).and_then(|n| n.attr("formatCode"));
    let standard = |id: u32| match id {
        1 => "0",
        2 => "0.00",
        3 | 37 | 38 => "#,##0",
        4 | 39 | 40 => "#,##0.00",
        9 => "0%",
        10 => "0.00%",
        14..=17 => "dd/mm/yyyy",
        18..=21 => "hh:mm:ss",
        22 => "dd/mm/yyyy hh:mm",
        45..=47 => "mm:ss",
        _ => "General",
    };
    let format = |xf: &Node| {
        let id = xf.attr("numFmtId").unwrap_or("0");
        Format::new(code(id).unwrap_or_else(|| standard(id.parse().unwrap_or(0))))
    };
    styles.child("cellXfs").map(|list| list.nodes.iter().map(format).collect()).unwrap_or_default()
}

impl Format {
    fn new(code: &str) -> Format {
        // Only the part for positive numbers; what is in quotes or after \ is text
        let mut plain = String::new(); // with the texts replaced by \0
        let (mut before, mut after) = (String::new(), String::new());
        let mut chars = code.chars();
        while let Some(c) = chars.next() {
            let mut text = String::new();
            match c {
                ';' => break,
                '"' => text = chars.by_ref().take_while(|&c| c != '"').collect(),
                '\\' => text.extend(chars.next()),
                '_' => drop(chars.next()),
                '*' => drop(chars.next()),
                '[' => {
                    let inside: String = chars.by_ref().take_while(|&c| c != ']').collect();
                    match inside.strip_prefix('$') {
                        Some(money) => text = money.split('-').next().unwrap_or("").into(),
                        None if inside.chars().all(|c| "hmsHMS".contains(c)) => plain += &inside,
                        None => {}
                    }
                }
                '€' | '$' | '£' | ' ' if !plain.contains(['y', 'd', 'h', 'm']) => text.push(c),
                c => plain.push(c),
            }
            if !text.is_empty() {
                if plain.contains(['0', '#', '?']) {
                    after += &text
                } else {
                    before += &text
                }
                if plain.contains(['y', 'd', 'h', 'm', 's']) {
                    plain += &text.replace(|c: char| c.is_ascii_alphabetic(), "");
                }
            }
        }
        let low = plain.to_lowercase();
        if low.contains("general") || low.contains('@') || low.is_empty() {
            return Format::General;
        }
        if low.contains(['y', 'd', 'h', 's', 'm']) {
            return Format::Date(low.replace("am/pm", "").replace("a/p", "").trim().into());
        }
        if !low.contains(['0', '#', '?']) || low.contains(['e', '/']) {
            return Format::General;
        }
        let decimals = low.split_once('.').map_or(0, |(_, d)| d.chars().take_while(|c| "0#?".contains(*c)).count());
        Format::Number(decimals, low.contains(','), low.contains('%'), before, after)
    }

    fn show(&self, value: f64, from_1904: bool) -> String {
        match self {
            Format::General => general(value),
            Format::Date(code) => date(value + if from_1904 { 1462.0 } else { 0.0 }, code).unwrap_or_else(|| general(value)),
            Format::Number(decimals, apart, percent, before, after) => {
                let value = if *percent { value * 100.0 } else { value };
                let mut text = format!("{:.*}", *decimals, value.abs());
                if *apart {
                    let whole = text.find('.').unwrap_or(text.len());
                    (1..whole).rev().filter(|i| (whole - i) % 3 == 0).for_each(|i| text.insert(i, ','));
                }
                let minus = if value < 0.0 && text.contains(|c: char| ('1'..='9').contains(&c)) { "-" } else { "" };
                format!("{minus}{before}{text}{}{after}", if *percent { "%" } else { "" })
            }
        }
    }
}

/// Without the noise of the last digits: 0.1 + 0.2 is 0.3.
fn general(value: f64) -> String {
    if value == value.trunc() && value.abs() < 1e15 {
        return format!("{value:.0}");
    }
    let rounded: f64 = format!("{value:.14e}").parse().unwrap_or(value);
    if (1e-6..1e15).contains(&rounded.abs()) { rounded.to_string() } else { format!("{rounded:e}").replace('e', "E") }
}

/// Days from the end of 1899, as Excel counts them.
fn date(value: f64, code: &str) -> Option<String> {
    if !(0.0..2_958_466.0).contains(&value) {
        return None;
    }
    let seconds = (value * 86400.0).round() as i64;
    let (days, time) = (seconds / 86400, seconds % 86400);
    // Excel believes that 1900 was a leap year
    let days = days + (days < 60) as i64 - 25569 + 719_468;
    let era = days.div_euclid(146_097);
    let doe = days.rem_euclid(146_097);
    let yoe = (doe - doe / 1460 + doe / 36524 - doe / 146_096) / 365;
    let doy = doe - (365 * yoe + yoe / 4 - yoe / 100);
    let mp = (5 * doy + 2) / 153;
    let (day, month) = (doy - (153 * mp + 2) / 5 + 1, if mp < 10 { mp + 3 } else { mp - 9 });
    let year = yoe + era * 400 + (month <= 2) as i64;
    const MONTHS: [&str; 12] = ["Jan", "Feb", "Mar", "Apr", "May", "Jun", "Jul", "Aug", "Sep", "Oct", "Nov", "Dec"];
    const DAYS: [&str; 7] = ["Wed", "Thu", "Fri", "Sat", "Sun", "Mon", "Tue"];

    let (mut out, mut last) = (String::new(), ' ');
    let mut rest = code;
    while let Some(c) = rest.chars().next() {
        let long = rest.chars().take_while(|&d| d == c).count();
        rest = &rest[long * c.len_utf8()..];
        let two = |n: i64| if long > 1 { format!("{n:02}") } else { n.to_string() };
        out += &match c {
            'y' => {
                if long > 2 {
                    year.to_string()
                } else {
                    format!("{:02}", year % 100)
                }
            }
            'd' if long > 2 => DAYS[days.rem_euclid(7) as usize].into(),
            'd' => two(day),
            // Minutes after the hours or before the seconds, otherwise months
            'm' if last == 'h' || rest.trim_start_matches([':', '.']).starts_with('s') => two(time / 60 % 60),
            'm' if long > 2 => MONTHS[month as usize - 1].into(),
            'm' => two(month),
            'h' => two(time / 3600),
            's' => two(time % 60),
            c => c.to_string().repeat(long),
        };
        if c.is_ascii_alphabetic() {
            last = c;
        }
    }
    Some(out)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn numbers_and_dates() {
        let show = |code: &str, value: f64| Format::new(code).show(value, false);
        assert_eq!(show("General", 0.1 + 0.2), "0.3");
        assert_eq!(show("General", 1234567.0), "1234567");
        assert_eq!(show("#,##0.00", -1234567.891), "-1,234,567.89");
        assert_eq!(show("\"€\" #,##0.00;[Red]-\"€\" #,##0.00", 5.5), "€ 5.50");
        assert_eq!(show("#,##0.00\\ [$€-410]", 1000.0), "1,000.00 €");
        assert_eq!(show("0.0%", 0.256), "25.6%");
        assert_eq!(show("0", -0.2), "0");
        assert_eq!(show("dd/mm/yyyy", 45000.0), "15/03/2023");
        assert_eq!(show("[$-410]d mmm yy;@", 45000.0), "15 Mar 23");
        assert_eq!(show("yyyy\\-mm\\-dd\\ hh:mm:ss", 45000.75), "2023-03-15 18:00:00");
        assert_eq!(show("dd/mm/yyyy", 1.0), "01/01/1900");
        assert_eq!(show("dddd", 45000.0), "Wed");
        assert_eq!(show("mm:ss", 0.5 + 61.0 / 86400.0), "01:01");
        assert_eq!(show("dd/mm/yyyy", -5.0), "-5");
    }

    #[test]
    fn a_sheet() {
        let data = read(br#"<sheetData><row r="2"><c r="B2" t="s"><v>1</v></c><c r="D2"><v>2.5</v></c><c t="inlineStr"><is><t>a&amp;</t><t>b</t></is></c></row><row r="3" s="1"/><row><c r="A4"><f>SUM(1)</f></c></row><row r="9"><c r="A9" s="4"/></row></sheetData>"#);
        assert_eq!(data.rows, [0, 0, 3, 3, 4]);
        assert_eq!(data.cells.iter().map(|c| c.col).collect::<Vec<_>>(), [1, 3, 4, 0]);
        assert_eq!(data.texts, "a&b=SUM(1)");
        assert_eq!(place(b"BC12"), (54, 11));
        assert_eq!(size_of::<Cell>(), 16);
    }
}
