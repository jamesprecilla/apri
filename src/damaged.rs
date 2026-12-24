//! Opens the examples again and again, each time with different mistakes in them: a damaged file may
//! show nonsense or an error, but it can't stop apri.
use crate::file::{Bytes, Zip};
use crate::pages::Source;
use crate::term::{Rgb, Theme};
use crate::text::Lines;
use crate::ui::Screen;
use std::path::{Path, PathBuf};
use std::time::{Duration, Instant};

/// Random enough, and the same every time.
struct Dice(u64);

impl Dice {
    fn roll(&mut self, sides: usize) -> usize {
        self.0 ^= self.0 << 13;
        self.0 ^= self.0 >> 7;
        self.0 ^= self.0 << 17;
        (self.0 >> 8) as usize % sides.max(1)
    }

    fn damage(&mut self, data: &mut Vec<u8>) {
        for _ in 0..=self.roll(8) {
            let at = self.roll(data.len());
            let end = (at + self.roll(40)).min(data.len());
            match self.roll(6) {
                0 => drop(data.drain(at..end)),
                1 => data.truncate(at.max(20)),
                2 => {
                    let copy = data[at..end].to_vec();
                    let to = self.roll(data.len());
                    data.splice(to..to, copy);
                }
                3 if at < data.len() => data[at] = self.roll(256) as u8,
                // Numbers too large, negative or that aren't numbers
                _ => {
                    let Some(start) = data[at..].iter().position(u8::is_ascii_digit).map(|i| i + at) else { continue };
                    let long = data[start..].iter().take_while(|b| b.is_ascii_digit()).count();
                    let wrong: &[u8] = [&b"0"[..], b"-1", b"99999999999999999999", b"4294967295", b"65536", b"1e308", b"NaN", b""][self.roll(8)];
                    data.splice(start..start + long, wrong.iter().copied());
                }
            }
        }
    }
}

/// Tries for a while with a file; `open` does all that apri does with it.
fn torture(name: &str, open: impl Fn(Bytes, &Path)) {
    let path = PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("examples").join(name);
    let whole = std::fs::read(&path).unwrap();
    let parts: Vec<(String, Vec<u8>)> = match Zip::open(Bytes::Owned(whole.clone())) {
        Ok(zip) => zip.names().into_iter().filter_map(|n| Some((n.clone(), zip.read(&n)?))).collect(),
        Err(_) => vec![],
    };
    // Longer: APRI_TORTURE=20 APRI_SEED=7 cargo test damaged -- --nocapture
    // With APRI_TURN it starts from there, and says each turn: the last one is where macOS crashed
    let setting = |name: &str| std::env::var(name).ok().and_then(|s| s.parse::<u64>().ok());
    let (seconds, seed, first) = (setting("APRI_TORTURE").unwrap_or(1), setting("APRI_SEED").unwrap_or(0x5eed), setting("APRI_TURN"));
    let (start, mut turn) = (Instant::now(), first.unwrap_or(1) - 1);
    open(Bytes::Owned(whole.clone()), &path);
    while start.elapsed() < Duration::from_secs(seconds) {
        turn += 1;
        if first.is_some() {
            println!("{turn}");
        }
        let mut dice = Dice(seed + turn * 7919);
        let data = if parts.is_empty() || turn % 5 == 0 {
            let mut data = whole.clone();
            dice.damage(&mut data);
            data
        } else {
            // The files inside, or nothing would be left to read after a mistake in the compressed data
            let mut parts = parts.clone();
            for _ in 0..=dice.roll(3) {
                let i = dice.roll(parts.len());
                dice.damage(&mut parts[i].1);
            }
            zip(&parts)
        };
        let one = Instant::now();
        open(Bytes::Owned(data), &path);
        assert!(one.elapsed() < Duration::from_secs(5), "{name}: turn {turn} took {:?}", one.elapsed());
    }
    println!("{name}: arrived at {turn}");
}

/// A zip without compression and without checksums, that apri doesn't look at.
fn zip(files: &[(String, Vec<u8>)]) -> Vec<u8> {
    let (mut out, mut list) = (vec![], vec![]);
    for (name, data) in files {
        let start = out.len() as u32;
        let mut head = vec![20, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0];
        head.extend([data.len() as u32, data.len() as u32].iter().flat_map(|n| n.to_le_bytes()));
        head.extend((name.len() as u32).to_le_bytes());
        out.extend([b"PK\x03\x04", &head[..], name.as_bytes(), data].concat());
        list.extend([b"PK\x01\x02\x14\0", &head[..], &[0; 10], &start.to_le_bytes(), name.as_bytes()].concat());
    }
    let (start, count) = (out.len() as u32, (files.len() as u16).to_le_bytes());
    let end = [b"PK\x05\x06\0\0\0\0", &count[..], &count, &(list.len() as u32).to_le_bytes(), &start.to_le_bytes(), &[0, 0]].concat();
    [out, list, end].concat()
}

fn read(prose: &mut impl Lines) {
    for cols in [80, 12] {
        prose.resize(cols, (10, 20));
        (0..prose.count().0.min(300)).for_each(|i| drop(prose.line(i)));
    }
}

fn theme() -> Theme {
    Theme::new(Rgb::hex(0x1e1e2e))
}

#[test]
fn word() {
    torture("report.docx", |data, _| {
        if let Some(mut prose) = Zip::open(data).ok().and_then(|zip| crate::docx::open(&zip, theme()).ok()) {
            read(&mut prose);
        }
    });
}

#[test]
fn open_text() {
    torture("report.odt", |data, _| {
        if let Some(mut prose) = Zip::open(data).ok().and_then(|zip| crate::odt::open(&zip, theme()).ok()) {
            read(&mut prose);
        }
    });
}

#[test]
fn slides() {
    torture("slides.pptx", |data, path| {
        if let Ok(slides) = crate::pptx::Slides::open(data, path) {
            for page in 0..slides.count().min(4) {
                let (w, h) = slides.size(page);
                assert!(w > 0.0 && h > 0.0);
                slides.draw(page, 200.0 / w.max(h), (0.0, 0.0), (200, 150), crate::pages::color(theme().back));
            }
        }
    });
}

#[test]
fn sheets() {
    torture("sales.xlsx", |data, _| {
        let mut cells = vec![];
        for tab in crate::xlsx::open(data).unwrap_or_default().iter().take(5) {
            while tab.sheet.rows().1 {
                std::thread::sleep(Duration::from_micros(200));
            }
            let rows = tab.sheet.rows().0;
            (0..rows.min(200)).chain(rows.saturating_sub(5)..rows).for_each(|i| tab.sheet.row(i, &mut cells));
            tab.sheet.find("winter", 0, true);
        }
    });
}

#[test]
fn tables() {
    torture("people.csv", |data, _| {
        use crate::table::Sheet;
        let (sheet, mut cells) = (crate::csv::Csv::open(data, false), vec![]);
        while sheet.rows().1 {
            std::thread::sleep(Duration::from_micros(100));
        }
        (0..sheet.rows().0).for_each(|i| sheet.row(i, &mut cells));
        sheet.find("monday", 5, false);
    });
}

#[test]
fn data() {
    torture("shop.json", |data, _| {
        if let Ok(mut tree) = crate::json::Json::open(data) {
            let ui = crate::ui::Ui::sized(theme(), 60, 20);
            tree.draw(&ui);
            for text in ["winter", "zzz"] {
                tree.search(text, true, false);
                tree.draw(&ui);
            }
            tree.go(usize::MAX);
            tree.draw(&ui);
        }
    });
}
