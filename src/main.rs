mod chart;
mod csv;
#[cfg(test)]
mod damaged;
mod docx;
mod file;
mod html;
mod json;
mod mac;
mod media;
mod odt;
mod pages;
mod pptx;
mod prose;
mod rows;
mod shape;
mod shelf;
mod sources;
mod table;
mod term;
mod text;
mod touch;
mod ui;
mod xlsx;
mod xml;

use file::{Bytes, Map, Zip};
use media::End;
use pages::Source;
use std::io::Write;
use std::os::fd::FromRawFd;
use std::panic::{AssertUnwindSafe, catch_unwind};
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex};
use term::{Mouse, Term};

const USAGE: &str = "Opens files in the terminal.

  apri <file> [file ...]    several pictures open together, the others one after the other
  apri --mute <file>        without sound
  apri --version

  documents    pdf docx odt pptx rtf doc
  tables       xlsx csv tsv
  data, text   json jsonl geojson, and any text file
  pictures     png jpg heic avif webp gif tiff bmp svg psd, raw photos
  video        mp4 mov m4v
  audio        mp3 wav m4a flac aac aiff

Inside, ? shows the commands and q closes.";

#[derive(Clone, Copy, PartialEq, Debug)]
enum Kind {
    Pdf,
    Word,
    /// Read by a program of macOS.
    OldWord,
    OpenText,
    Slides,
    Sheets,
    /// With tabs or not.
    Table(bool),
    Json,
    Picture,
    Media,
    Text,
}

/// What a file is: by its name, or by how it starts if the name doesn't say it.
fn kind(path: &Path, start: &[u8]) -> Result<Kind, String> {
    let extension = path.extension().map(|e| e.to_string_lossy().to_lowercase()).unwrap_or_default();
    Ok(match extension.as_str() {
        "pdf" => Kind::Pdf,
        "docx" | "docm" | "dotx" => Kind::Word,
        "doc" | "rtf" => Kind::OldWord,
        "odt" | "ott" => Kind::OpenText,
        "pptx" | "pptm" | "ppsx" | "potx" => Kind::Slides,
        "xlsx" | "xlsm" | "xltx" => Kind::Sheets,
        "csv" => Kind::Table(false),
        "tsv" | "tab" => Kind::Table(true),
        "json" | "jsonl" | "ndjson" | "geojson" | "ipynb" => Kind::Json,
        "png" | "jpg" | "jpeg" | "heic" | "heif" | "avif" | "webp" | "gif" | "tif" | "tiff" | "bmp" | "ico" | "icns" | "psd" | "svg" | "dng" | "cr2"
        | "cr3" | "nef" | "arw" | "raf" | "orf" | "rw2" => Kind::Picture,
        "mp4" | "mov" | "m4v" | "mp3" | "wav" | "m4a" | "m4b" | "flac" | "aac" | "aif" | "aiff" | "caf" => Kind::Media,
        _ => match start {
            [b'%', b'P', b'D', b'F', ..] => Kind::Pdf,
            [0x89, b'P', b'N', b'G', ..] | [0xff, 0xd8, 0xff, ..] | [b'G', b'I', b'F', b'8', ..] => Kind::Picture,
            [_, _, _, _, b'f', b't', b'y', b'p', ..] | [b'I', b'D', b'3', ..] => Kind::Media,
            [b'P', b'K', 3, 4, ..] => {
                let zip = Zip::open(Bytes::Map(Map::open(path)?))?;
                match () {
                    _ if zip.has("word/document.xml") => Kind::Word,
                    _ if zip.has("ppt/presentation.xml") => Kind::Slides,
                    _ if zip.has("xl/workbook.xml") => Kind::Sheets,
                    _ if zip.read("mimetype").is_some_and(|m| m.starts_with(b"application/vnd.oasis.opendocument.text")) => Kind::OpenText,
                    _ => return Err("this kind of file isn't supported yet".into()),
                }
            }
            // UTF-16 has zeros too
            [0xff, 0xfe, ..] | [0xfe, 0xff, ..] => Kind::Text,
            start if start.contains(&0) => return Err("this kind of file isn't supported yet".into()),
            _ => Kind::Text,
        },
    })
}

fn password() -> Option<String> {
    let mut before: libc::termios = unsafe { std::mem::zeroed() };
    if unsafe { libc::tcgetattr(0, &mut before) } != 0 {
        return None;
    }
    let mut hidden = before;
    hidden.c_lflag &= !libc::ECHO;
    print!("Password: ");
    let _ = std::io::stdout().flush();
    let mut line = String::new();
    unsafe { libc::tcsetattr(0, libc::TCSANOW, &hidden) };
    let read = std::io::stdin().read_line(&mut line);
    unsafe { libc::tcsetattr(0, libc::TCSANOW, &before) };
    println!();
    read.ok().map(|_| line.trim_end_matches(['\n', '\r']).to_string())
}

fn pdf(path: &Path) -> Result<Arc<dyn Source>, String> {
    let is_pdf = mac::Pdf::readable(path).ok_or("the file is damaged")?;
    let mut document = sources::Document::open(path, "");
    for _ in 0..3 {
        if document.is_some() || is_pdf {
            break;
        }
        document = sources::Document::open(path, &password().ok_or("it has a password")?);
    }
    Ok(Arc::new(document.ok_or("wrong password")?))
}

/// Opens files that can be seen together. Says if the next ones are to be opened.
fn open(paths: &[PathBuf], kind: Kind, mute: bool, more: bool) -> Result<bool, String> {
    let path = paths[0].as_path();
    let name = sources::name(path);
    let title = || term::write(&term::title(&name));
    let map = || Map::open(path);
    let show = |term: Term, screen: &mut dyn ui::Screen, message: String| {
        title();
        ui::run(&term, screen, message);
        Ok(true)
    };
    let plain = |data: Bytes, line: usize, message: String| {
        let term = Term::open(Mouse::Terminal)?;
        let is_markdown = path.extension().is_some_and(|e| e.eq_ignore_ascii_case("md") || e.eq_ignore_ascii_case("markdown"));
        let lines = text::Plain::open(data, is_markdown.then_some(term.theme.blue));
        show(term, &mut text::Text::new(lines, name.clone(), line), message)
    };
    let table = |tabs: Vec<table::Tab>| show(Term::open(Mouse::Cells)?, &mut table::Table::new(tabs), String::new());
    match kind {
        Kind::Pdf | Kind::Picture | Kind::Slides => {
            let source: Arc<dyn Source> = match kind {
                Kind::Pdf => pdf(path)?,
                Kind::Slides => Arc::new(pptx::Slides::open(Bytes::Map(map()?), path)?),
                _ => Arc::new(sources::Photos::open(paths)?),
            };
            pages::run(&Term::open(Mouse::Pixels)?, source).map(|_| true)
        }
        Kind::Media => media::run(&Term::open(Mouse::Pixels)?, path, mute, more).map(|end| end == End::Next),
        Kind::Table(tabs) => table(vec![table::Tab { name: name.clone(), sheet: csv::Csv::open(file::text(map()?), tabs) }]),
        Kind::Sheets => table(xlsx::open(Bytes::Map(map()?))?),
        Kind::Json => match json::Json::open(file::text(map()?)) {
            Ok(mut tree) => show(Term::open(Mouse::Cells)?, &mut tree, String::new()),
            // It can still be read, from where the mistake is
            Err((data, at, what)) => {
                let line = memchr::memchr_iter(b'\n', &data[..at.min(data.len())]).count();
                plain(data, line, format!("not valid JSON, line {}: {what}", line + 1))
            }
        },
        Kind::Text => plain(file::text(map()?), 0, String::new()),
        Kind::Word | Kind::OldWord | Kind::OpenText => {
            // First the file, so that its mistakes are said without opening the screen
            let (mut zip, mut page) = (None, vec![]);
            if kind == Kind::OldWord {
                let out = std::process::Command::new("/usr/bin/textutil").args(["-convert", "html", "-encoding", "UTF-8", "-stdout", "--"]).arg(path).output();
                page = out.map_err(|e| e.to_string())?.stdout;
                if page.is_empty() {
                    return Err("the file is damaged".into());
                }
            } else {
                zip = Some(Zip::open(Bytes::Map(map()?))?);
            }
            let term = Term::open(Mouse::Terminal)?;
            let document = match &zip {
                Some(zip) if kind == Kind::Word => docx::open(zip, term.theme)?,
                Some(zip) => odt::open(zip, term.theme)?,
                None => html::open(&page, term.theme),
            };
            show(term, &mut text::Text::new(document, name.clone(), 0), String::new())
        }
    }
}

fn start(path: &Path) -> Result<Vec<u8>, String> {
    use std::io::Read;
    let error = |e: std::io::Error| match e.kind() {
        std::io::ErrorKind::NotFound => "there is no such file".to_string(),
        std::io::ErrorKind::PermissionDenied => "it can't be read, for lack of permission".into(),
        _ => e.to_string(),
    };
    let file = std::fs::File::open(path).map_err(error)?;
    if !file.metadata().map_err(error)?.is_file() {
        return Err("this is not a file".into());
    }
    let mut start = vec![];
    file.take(4096).read_to_end(&mut start).map_err(error)?;
    Ok(start)
}

fn main() {
    let mut paths: Vec<PathBuf> = vec![];
    let (mut mute, mut options) = (false, true);
    for arg in std::env::args_os().skip(1) {
        match arg.to_str() {
            Some("--") if options => options = false,
            Some("-h" | "--help") if options => return println!("{USAGE}"),
            Some("-V" | "--version") if options => return println!("apri {}", env!("CARGO_PKG_VERSION")),
            Some("--mute") if options => mute = true,
            Some(other) if options && other.starts_with('-') => {
                eprintln!("apri: unknown option {other}\n\n{USAGE}");
                std::process::exit(2);
            }
            _ => paths.push(arg.into()),
        }
    }
    if paths.is_empty() {
        eprintln!("{USAGE}");
        std::process::exit(2);
    }
    // The frameworks of macOS write their complaints to the terminal, over the file: only ours go out
    let mut errors = unsafe {
        let errors = std::fs::File::from_raw_fd(libc::dup(2));
        let nothing = libc::open(c"/dev/null".as_ptr(), libc::O_WRONLY);
        libc::dup2(nothing, 2);
        errors
    };
    // Said once the terminal is back to normal
    static BUG: Mutex<String> = Mutex::new(String::new());
    std::panic::set_hook(Box::new(|bug| *BUG.lock().unwrap_or_else(|b| b.into_inner()) = bug.to_string()));

    let mut failed = false;
    let mut rest = &paths[..];
    while let Some(path) = rest.first() {
        let kind_of = |path: &PathBuf| start(path).and_then(|start| kind(path, &start));
        let found = kind_of(path);
        // Pictures one after the other become pages
        let together = if found == Ok(Kind::Picture) { rest.iter().take_while(|p| kind_of(p) == Ok(Kind::Picture)).count() } else { 1 };
        let (now, next) = rest.split_at(together);
        rest = next;
        let result = found.and_then(|kind| {
            catch_unwind(AssertUnwindSafe(|| open(now, kind, mute, !next.is_empty())))
                .unwrap_or_else(|_| Err(format!("this is a bug in apri: {}", BUG.lock().unwrap_or_else(|b| b.into_inner()))))
        });
        match result {
            Ok(true) if !term::STOP.load(std::sync::atomic::Ordering::Relaxed) => {}
            Ok(_) => break,
            Err(error) => {
                let _ = writeln!(errors, "apri: {}: {error}", path.display());
                failed = true;
            }
        }
    }
    if failed {
        std::process::exit(1);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn kinds() {
        let of = |name: &str, start: &[u8]| kind(Path::new(name), start);
        assert_eq!(of("A.PDF", b""), Ok(Kind::Pdf));
        assert_eq!(of("noname", b"%PDF-1.7"), Ok(Kind::Pdf));
        assert_eq!(of("Makefile", b"all:\n"), Ok(Kind::Text));
        assert_eq!(of("photo", b"\xff\xd8\xff\xe0"), Ok(Kind::Picture));
        assert!(of("program", b"\x7fELF\0\0").is_err());
    }
}
