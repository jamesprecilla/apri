//! Tables in text files, with any of the usual separators.
use crate::file::{Bytes, decode, text_start};
use crate::rows::Rows;
use crate::table::Sheet;
use memchr::{memchr, memchr2};
use std::sync::Arc;

pub struct Csv {
    rows: Arc<Rows>,
    sep: u8,
}

/// Where the row that starts here ends, new line included.
fn row_end(data: &[u8], start: usize, sep: u8) -> usize {
    let mut at = start;
    loop {
        let Some(i) = memchr2(b'\n', b'"', &data[at..]) else { return data.len() };
        at += i;
        if data[at] == b'\n' {
            return at + 1;
        }
        // A quote counts only where a cell starts: 5" is five inches
        let opens = at == start || data[at - 1] == sep;
        at += 1;
        if !opens {
            continue;
        }
        loop {
            let Some(i) = memchr(b'"', &data[at..]) else { return data.len() };
            at += i + 1;
            if data.get(at) != Some(&b'"') {
                break;
            }
            at += 1;
        }
    }
}

fn cells(row: &[u8], sep: u8, out: &mut Vec<String>) {
    let mut at = 0;
    loop {
        if row.get(at) == Some(&b'"') {
            let mut text = vec![];
            at += 1;
            while let Some(i) = memchr(b'"', &row[at..]) {
                text.extend(&row[at..at + i]);
                at += i + 1;
                if row.get(at) != Some(&b'"') {
                    break;
                }
                text.push(b'"');
                at += 1;
            }
            // Whatever comes after the closing quote
            let end = memchr(sep, &row[at..]).map_or(row.len(), |i| at + i);
            text.extend(&row[at..end]);
            out.push(decode(&text).into_owned());
            at = end;
        } else {
            let end = memchr(sep, &row[at..]).map_or(row.len(), |i| at + i);
            out.push(decode(&row[at..end]).into_owned());
            at = end;
        }
        if at >= row.len() {
            return;
        }
        at += 1;
    }
}

/// The separator that cuts the first rows in the same number of cells, and in the most.
fn separator(data: &[u8]) -> u8 {
    let score = |&sep: &u8| {
        let (mut at, mut counts) = (text_start(data), vec![]);
        while at < data.len() && counts.len() < 20 {
            let end = row_end(data, at, sep);
            let mut row = vec![];
            cells(data[at..end].trim_ascii_end(), sep, &mut row);
            counts.push(row.len());
            at = end;
        }
        let most = counts.first().copied().unwrap_or(1);
        let same = counts.iter().filter(|&&c| c == most).count();
        if most < 2 { 0 } else { same * 1000 / counts.len() * 100 + most.min(99) }
    };
    b",;\t|".iter().copied().rev().max_by_key(score).filter(|s| score(s) > 0).unwrap_or(b',')
}

impl Csv {
    pub fn open(data: Bytes, tabs: bool) -> Arc<Csv> {
        let start = &data[..data.len().min(1 << 16)];
        let sep = if tabs { b'\t' } else { separator(start) };
        Arc::new(Csv { rows: Rows::open(data, Box::new(move |data, at| row_end(data, at, sep))), sep })
    }
}

impl Sheet for Csv {
    fn rows(&self) -> (usize, bool) {
        self.rows.count()
    }

    fn row(&self, i: usize, out: &mut Vec<String>) {
        cells(self.rows.row(i), self.sep, out);
    }

    fn find(&self, text: &str, from: usize, forward: bool) -> Option<usize> {
        self.rows.find(text, from, forward)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn open(text: &str) -> Arc<Csv> {
        let csv = Csv::open(Bytes::Owned(text.as_bytes().to_vec()), false);
        while csv.rows().1 {
            std::thread::yield_now();
        }
        csv
    }

    fn row(csv: &Csv, i: usize) -> Vec<String> {
        let mut out = vec![];
        csv.row(i, &mut out);
        out
    }

    #[test]
    fn quotes_and_separators() {
        let csv = open("\u{feff}name;note\r\n\"Rossi; \"\"Bob\"\"\";\"two\nlines\"\r\n5\" pipe;x\n;\nlast;");
        assert_eq!(csv.rows().0, 5);
        assert_eq!(row(&csv, 0), ["name", "note"]);
        assert_eq!(row(&csv, 1), ["Rossi; \"Bob\"", "two\nlines"]);
        assert_eq!(row(&csv, 2), ["5\" pipe", "x"]);
        assert_eq!(row(&csv, 4), ["last", ""]);
        assert_eq!(separator(b"a\tb\n1,5\t2\n"), b'\t');
        assert_eq!(separator(b"one\ntwo\n"), b',');
        assert_eq!(open("").rows().0, 0);
    }

    #[test]
    fn rows_far_away() {
        let text: String = (0..1000).map(|i| format!("{i},\"r\no{i}w\"\n")).collect();
        let csv = open(&text);
        assert_eq!(csv.rows().0, 1000);
        assert_eq!(row(&csv, 777), ["777", "r\no777w"]);
        assert_eq!(csv.find("O99", 0, true), Some(99));
        assert_eq!(csv.find("o99", 100, true), Some(990));
        assert_eq!(csv.find("o99", 990, false), Some(99));
        assert_eq!(csv.find("o1w", 1, false), None);
        assert_eq!(csv.find("zzz", 0, true), None);
    }
}
