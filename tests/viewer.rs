//! Runs apri in a pretend terminal, which answers its questions and keeps what is on the screen.
use std::fs::File;
use std::io::{Read, Write};
use std::os::fd::{AsRawFd, FromRawFd};
use std::path::{Path, PathBuf};
use std::process::{Child, Command};
use std::time::{Duration, Instant};

const ROWS: usize = 12;
const COLS: usize = 60;

struct Terminal {
    outside: File,
    inside: File,
    apri: Child,
    graphics: bool,
    /// Rows of the screen, without colors. Wide characters aren't used in these tests.
    screen: Vec<Vec<char>>,
    at: (usize, usize),
    pending: String,
    /// Pictures received.
    pictures: usize,
    said: String,
}

fn size(rows: usize) -> libc::winsize {
    libc::winsize { ws_row: rows as u16, ws_col: COLS as u16, ws_xpixel: COLS as u16 * 10, ws_ypixel: rows as u16 * 20 }
}

impl Terminal {
    fn open(folder: &Path, args: &[&str], graphics: bool) -> Terminal {
        let (mut outside, mut inside) = (0, 0);
        assert_eq!(unsafe { libc::openpty(&mut outside, &mut inside, std::ptr::null_mut(), std::ptr::null_mut(), &mut size(ROWS)) }, 0);
        let (outside, inside) = unsafe { (File::from_raw_fd(outside), File::from_raw_fd(inside)) };
        unsafe { libc::fcntl(outside.as_raw_fd(), libc::F_SETFL, libc::O_NONBLOCK) };
        let mut command = Command::new(env!("CARGO_BIN_EXE_apri"));
        command.args(args).current_dir(folder).env("TMPDIR", folder).env_remove("WEZTERM_PANE");
        command.env("WEZTERM_UNIX_SOCKET", "nobody-0"); // so that a real trackpad doesn't interfere
        let copy = || inside.try_clone().unwrap();
        let apri = command.stdin(copy()).stdout(copy()).stderr(copy()).spawn().unwrap();
        let screen = vec![vec![' '; COLS]; ROWS];
        Terminal { outside, inside, apri, graphics, screen, at: (0, 0), pending: String::new(), pictures: 0, said: String::new() }
    }

    fn send(&mut self, keys: &str) {
        self.outside.write_all(keys.as_bytes()).unwrap();
    }

    fn resize(&mut self, rows: usize) {
        self.screen = vec![vec![' '; COLS]; rows];
        unsafe {
            libc::ioctl(self.outside.as_raw_fd(), libc::TIOCSWINSZ, &size(rows));
            // This terminal isn't the one that controls the program
            libc::kill(self.apri.id() as i32, libc::SIGWINCH);
        }
    }

    fn read(&mut self) {
        let mut data = [0; 65536];
        let n = self.outside.read(&mut data).unwrap_or(0);
        // A character may be cut in two only between reads this large, which don't happen here
        self.pending += &String::from_utf8_lossy(&data[..n]);
        while let Some((used, reply)) = self.step() {
            self.pending.drain(..used);
            if !reply.is_empty() {
                self.send(&reply);
            }
        }
    }

    /// Does what the first command or character says: its length, and what to answer.
    fn step(&mut self) -> Option<(usize, String)> {
        let first = self.pending.chars().next()?;
        let rest = &self.pending[first.len_utf8()..];
        if first != '\x1b' {
            match first {
                '\r' => self.at.1 = 0,
                '\n' => self.at.0 += 1,
                c => {
                    self.said.push(c);
                    if let Some(cell) = self.screen.get_mut(self.at.0).and_then(|row| row.get_mut(self.at.1)) {
                        *cell = c;
                    }
                    self.at.1 += 1;
                }
            }
            return Some((first.len_utf8(), String::new()));
        }
        match rest.chars().next()? {
            '[' => {
                let end = rest[1..].find(|c: char| ('@'..='~').contains(&c))? + 1;
                let (fields, last) = (&rest[1..end], rest[end..].chars().next()?);
                let mut numbers = fields.split(';').map(|n| n.parse::<usize>().unwrap_or(0));
                let mut reply = String::new();
                match (last, fields) {
                    ('H', _) => self.at = (numbers.next().unwrap_or(1).max(1) - 1, numbers.next().unwrap_or(1).max(1) - 1),
                    ('J', "2") => self.screen.iter_mut().for_each(|row| row.fill(' ')),
                    ('K', _) => {
                        if let Some(row) = self.screen.get_mut(self.at.0) {
                            row.iter_mut().skip(self.at.1).for_each(|c| *c = ' ');
                        }
                    }
                    ('C', _) => self.at.1 += numbers.next().unwrap_or(1).max(1),
                    ('n', "5") => reply = "\x1b[0n".into(),
                    ('c', _) if self.graphics => reply = "\x1b_Gi=31;OK\x1b\\\x1b]11;rgb:1e1e/1e1e/2e2e\x1b\\\x1b[?65c".into(),
                    ('c', _) => reply = "\x1b[?65c".into(),
                    _ => {}
                }
                Some((end + 2, reply))
            }
            '_' | ']' => {
                let end = rest.find(['\x07', '\x1b'])?;
                let used = if rest[end..].starts_with('\x07') { end + 1 } else { rest.get(end + 1..).filter(|r| !r.is_empty()).map(|_| end + 2)? };
                if rest.starts_with("_Ga=t,") {
                    self.pictures += 1;
                }
                Some((used + 1, String::new()))
            }
            c => Some((1 + c.len_utf8(), String::new())),
        }
    }

    fn text(&self) -> String {
        self.screen.iter().map(|row| row.iter().collect::<String>().trim_end().to_string()).collect::<Vec<_>>().join("\n")
    }

    /// Goes on until the screen is as wanted.
    fn wait(&mut self, what: &str, wanted: impl Fn(&Terminal, &str) -> bool) {
        let start = Instant::now();
        while !wanted(self, &self.text()) {
            assert!(start.elapsed() < Duration::from_secs(20), "waiting for {what}; on the screen:\n{}", self.text());
            std::thread::sleep(Duration::from_millis(3));
            self.read();
        }
    }

    fn see(&mut self, text: &str) {
        self.wait(&format!("{text:?}"), |_, screen| screen.contains(text));
    }

    fn end(&mut self) -> Option<i32> {
        let start = Instant::now();
        while start.elapsed() < Duration::from_secs(10) {
            self.read();
            if let Some(status) = self.apri.try_wait().unwrap() {
                self.read();
                let mut settings: libc::termios = unsafe { std::mem::zeroed() };
                unsafe { libc::tcgetattr(self.inside.as_raw_fd(), &mut settings) };
                assert!(settings.c_lflag & libc::ECHO != 0, "the terminal isn't left as it was");
                return status.code();
            }
            std::thread::sleep(Duration::from_millis(3));
        }
        panic!("apri doesn't end");
    }
}

impl Drop for Terminal {
    fn drop(&mut self) {
        let _ = self.apri.kill();
        let _ = self.apri.wait();
    }
}

struct Folder(PathBuf);

impl Folder {
    fn new(name: &str, files: &[(&str, &[u8])]) -> Folder {
        let folder = std::env::temp_dir().join(format!("test-apri-{name}-{}", std::process::id()));
        std::fs::create_dir_all(&folder).unwrap();
        for (file, data) in files {
            std::fs::write(folder.join(file), data).unwrap();
        }
        Folder(folder.canonicalize().unwrap())
    }
}

impl Drop for Folder {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.0);
    }
}

/// A zip without compression.
fn zip(files: &[(&str, &str)]) -> Vec<u8> {
    let (mut out, mut list) = (vec![], vec![]);
    for (name, text) in files {
        let start = out.len() as u32;
        let head = |v: &mut Vec<u8>| {
            // The checksum is left at 0: apri doesn't look at it
            v.extend([20, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0]);
            v.extend((text.len() as u32).to_le_bytes());
            v.extend((text.len() as u32).to_le_bytes());
            v.extend((name.len() as u16).to_le_bytes());
            v.extend([0, 0]);
        };
        out.extend(b"PK\x03\x04");
        head(&mut out);
        out.extend(name.as_bytes());
        out.extend(text.as_bytes());
        list.extend(b"PK\x01\x02\x14\0");
        head(&mut list);
        list.extend([0; 10]);
        list.extend(start.to_le_bytes());
        list.extend(name.as_bytes());
    }
    let start = out.len() as u32;
    let count = (files.len() as u16).to_le_bytes();
    out.extend(&list);
    out.extend(b"PK\x05\x06\0\0\0\0");
    out.extend([count, count].concat());
    out.extend((list.len() as u32).to_le_bytes());
    out.extend(start.to_le_bytes());
    out.extend([0, 0]);
    out
}

fn wav() -> Vec<u8> {
    let samples: Vec<u8> = (0..16000).flat_map(|i| (((i as f32 * 0.2).sin() * 9000.0) as i16).to_le_bytes()).collect();
    let mut out = b"RIFF".to_vec();
    out.extend((36 + samples.len() as u32).to_le_bytes());
    out.extend(b"WAVEfmt \x10\0\0\0\x01\0\x01\0");
    out.extend(8000u32.to_le_bytes());
    out.extend(16000u32.to_le_bytes());
    out.extend([2, 0, 16, 0]);
    out.extend(b"data");
    out.extend((samples.len() as u32).to_le_bytes());
    out.extend(samples);
    out
}

#[test]
fn a_table() {
    let rows: String = (1..=5000).map(|i| format!("{i},\"Row, {i}\",{}\n", i * 2)).collect();
    let folder = Folder::new("table", &[("a.csv", format!("Number,Name,Double\n{rows}").as_bytes())]);
    let mut t = Terminal::open(&folder.0, &["a.csv"], false);
    t.see("Row, 1 ");
    t.see("5,001");
    t.send("G");
    t.see("Row, 5000");
    t.send("/row, 77\r");
    t.wait("the first that is found", |_, s| s.contains("Row, 77 ") && s.contains("Number"));
    t.resize(20);
    t.wait("more rows", |t, s| t.screen.len() == 20 && s.contains("Number") && t.screen[19].iter().any(|c| *c != ' '));
    t.send("q");
    assert_eq!(t.end(), Some(0));
}

#[test]
fn data_and_text() {
    let long: String = (1..=300).map(|i| format!("line {i}\n")).collect();
    let files: [(&str, &[u8]); 3] =
        [("a.json", br#"{"shop": {"open": true, "items": [1, 2]}}"#), ("bad.json", b"{\n\"a\": 1,\n\"b\" 2}"), ("notes", long.as_bytes())];
    let folder = Folder::new("text", &files);
    let mut t = Terminal::open(&folder.0, &["a.json", "bad.json", "notes"], false);
    t.see("open: true");
    t.send("q");
    t.see("not valid JSON, line 3");
    t.send("q");
    t.see("line 11");
    t.send("250g");
    t.see("line 250");
    t.send("?");
    t.see("Commands");
    t.send("?q");
    assert_eq!(t.end(), Some(0));
}

#[test]
fn office() {
    let relation = |kind: &str, target: &str| {
        format!(
            r#"<Relationships><Relationship Id="r1" Type="http://schemas.openxmlformats.org/officeDocument/2006/relationships/{kind}" Target="{target}"/></Relationships>"#
        )
    };
    let word = zip(&[
        ("_rels/.rels", &relation("officeDocument", "word/document.xml")),
        (
            "word/document.xml",
            "<w:document><w:body><w:p><w:r><w:t>Hello </w:t></w:r><w:r><w:rPr><w:b/></w:rPr><w:t>world</w:t></w:r></w:p></w:body></w:document>",
        ),
    ]);
    let sheet = zip(&[
        ("_rels/.rels", &relation("officeDocument", "xl/workbook.xml")),
        ("xl/_rels/workbook.xml.rels", &relation("worksheet", "worksheets/sheet1.xml")),
        ("xl/workbook.xml", r#"<workbook><sheets><sheet name="Costs" sheetId="1" r:id="r1"/></sheets></workbook>"#),
        (
            "xl/worksheets/sheet1.xml",
            r#"<worksheet><sheetData><row r="1"><c r="A1" t="inlineStr"><is><t>Rent</t></is></c><c r="B1"><v>650</v></c></row></sheetData></worksheet>"#,
        ),
    ]);
    let slides = zip(&[
        ("_rels/.rels", &relation("officeDocument", "ppt/presentation.xml")),
        ("ppt/_rels/presentation.xml.rels", &relation("slide", "slides/slide1.xml")),
        (
            "ppt/presentation.xml",
            r#"<p:presentation><p:sldIdLst><p:sldId id="256" r:id="r1"/></p:sldIdLst><p:sldSz cx="9144000" cy="6858000"/></p:presentation>"#,
        ),
        ("ppt/slides/slide1.xml", "<p:sld><p:cSld><p:spTree/></p:cSld></p:sld>"),
    ]);
    // Without the extension they are known by their content
    let folder = Folder::new("office", &[("a", &word), ("b.xlsx", &sheet), ("c.pptx", &slides), ("d.docx", b"nothing")]);
    let mut t = Terminal::open(&folder.0, &["a", "b.xlsx", "c.pptx", "d.docx"], true);
    t.see("Hello world");
    t.send("q");
    t.wait("the sheet", |_, s| s.contains("Rent") && s.contains("650"));
    t.send("q");
    t.wait("the slide", |t, s| t.pictures > 0 && s.contains("c.pptx"));
    t.send("q");
    assert_eq!(t.end(), Some(1));
    assert!(t.said.contains("d.docx: the file is damaged"), "{}", t.said);
    let left: Vec<_> = std::fs::read_dir(&folder.0).unwrap().map(|f| f.unwrap().file_name()).collect();
    assert_eq!(left.len(), 4, "files left behind: {left:?}");
}

#[test]
fn examples() {
    let folder = PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("examples");
    for (file, wanted) in [
        ("report.docx", &["The corner bookshop", "1. People come back", "◦ one in three", "coffee machine", "│ B "][..]),
        ("report.odt", &["The corner bookshop", "1. People come back", "◦ one in three", "coffee machine", "│ B "]),
        ("report.rtf", &["The corner bookshop", "1. People come back", "◦ one in three", "│ B "]),
        ("sales.xlsx", &["4 Jan 2026", "€"]),
        ("people.csv", &["Okafor", "大阪"]),
        ("shop.json", &["Corner Books"]),
        ("report.pdf", &["1 / 2"]),
        ("slides.pptx", &["1 / 3"]),
        ("hills.jpg", &["1200 × 750"]),
    ] {
        let mut t = Terminal::open(&folder, &[file], true);
        t.resize(80);
        for text in wanted {
            t.wait(&format!("{text:?} in {file}"), |_, s| s.contains(text));
        }
        t.send("q");
        assert_eq!(t.end(), Some(0), "{file}");
    }
}

#[test]
fn pictures() {
    let svg = |color: &str| {
        format!(r#"<svg xmlns="http://www.w3.org/2000/svg" width="80" height="60"><rect width="80" height="60" fill="{color}"/></svg>"#).into_bytes()
    };
    let folder = Folder::new("pictures", &[("a.svg", &svg("red")), ("b.svg", &svg("blue"))]);
    let mut t = Terminal::open(&folder.0, &["a.svg", "b.svg"], true);
    t.wait("the first", |t, s| t.pictures > 0 && s.contains("1 / 2  a.svg"));
    t.send(" ");
    t.see("2 / 2  b.svg");
    t.send("\x1b");
    assert_eq!(t.end(), Some(0));
    let mut t = Terminal::open(&folder.0, &["a.svg"], false);
    assert_eq!(t.end(), Some(1));
    assert!(t.said.contains("can't show pictures"), "{}", t.said);
}

#[test]
fn sound() {
    let folder = Folder::new("sound", &[("a.wav", &wav())]);
    let mut t = Terminal::open(&folder.0, &["--mute", "a.wav"], false);
    t.wait("the shape of the sound", |_, s| s.contains("a.wav") && s.contains("0:02") && s.contains('█'));
    t.send(" ");
    t.see("‖");
    t.send("q");
    assert_eq!(t.end(), Some(0));
}

#[test]
fn mistakes() {
    let folder = Folder::new("mistakes", &[("a.pdf", b"%PDF-1.4 nothing"), ("b.mp4", b"nothing")]);
    for (args, said) in [
        (vec!["no.pdf"], "no.pdf: there is no such file"),
        (vec!["."], ".: this is not a file"),
        (vec!["a.pdf"], "a.pdf: the file is damaged"),
        (vec!["--mute", "b.mp4"], "b.mp4: macOS can't play this format"),
    ] {
        let mut t = Terminal::open(&folder.0, &args, true);
        assert_eq!(t.end(), Some(1));
        assert!(t.said.contains(said), "{}", t.said);
    }
}
