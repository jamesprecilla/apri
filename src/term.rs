//! The terminal: raw mode, input events, kitty graphics commands, colors.
use base64::{Engine, engine::general_purpose::STANDARD as BASE64};
use std::io::Write;
use std::path::Path;
use std::sync::atomic::{AtomicBool, AtomicI32, Ordering};
use std::time::{Duration, Instant};
use unicode_width::UnicodeWidthChar;

/// The process has been asked to end.
pub static STOP: AtomicBool = AtomicBool::new(false);

#[derive(Clone, Copy, PartialEq, Debug)]
pub struct Size {
    pub cols: usize,
    pub rows: usize,
    /// Size of a cell in pixels.
    pub cell: (i32, i32),
}

#[derive(Debug, PartialEq, Clone, Copy)]
pub enum Input {
    Key(char),
    Up,
    Down,
    Left,
    Right,
    PageUp,
    PageDown,
    Home,
    End,
    Tab,
    BackTab,
    Enter,
    Backspace,
    Esc,
    /// SGR button code, position (pixels or cells, from 0), pressed or moved (false = released).
    Mouse(u32, f64, f64, bool),
    /// The pane has the keyboard, or has lost it.
    Focus(bool),
    /// The terminal has drawn everything sent before the question (`ASK`).
    Answer,
}

pub const ASK: &str = "\x1b[5n";
const SYNC: &str = "\x1b[?2026h";
const SYNC_END: &str = "\x1b[?2026l";

#[derive(Clone, Copy, PartialEq, Debug)]
pub struct Rgb(pub u8, pub u8, pub u8);

impl Rgb {
    pub const fn hex(v: u32) -> Rgb {
        Rgb((v >> 16) as u8, (v >> 8) as u8, v as u8)
    }
    pub fn fore(self) -> String {
        format!("\x1b[38;2;{};{};{}m", self.0, self.1, self.2)
    }
    pub fn back(self) -> String {
        format!("\x1b[48;2;{};{};{}m", self.0, self.1, self.2)
    }
}

/// Catppuccin, light or dark like the terminal.
#[derive(Clone, Copy)]
pub struct Theme {
    pub back: Rgb,
    pub text: Rgb,
    pub soft: Rgb,
    /// Background of the bar and of the current line.
    pub shade: Rgb,
    pub blue: Rgb,
    pub green: Rgb,
    pub orange: Rgb,
    pub purple: Rgb,
}

impl Theme {
    pub fn new(back: Rgb) -> Theme {
        let light = back.0 as u32 * 2 + back.1 as u32 * 5 + back.2 as u32 > 1020;
        let c = if light {
            [0x4c4f69, 0x7c7f93, 0xdce0e8, 0x1e66f5, 0x40a02b, 0xe05a00, 0x8839ef]
        } else {
            [0xcdd6f4, 0x9399b2, 0x313244, 0x89b4fa, 0xa6e3a1, 0xfab387, 0xcba6f7]
        }
        .map(Rgb::hex);
        Theme { back, text: c[0], soft: c[1], shade: c[2], blue: c[3], green: c[4], orange: c[5], purple: c[6] }
    }
}

pub struct Term {
    before: libc::termios,
    pub theme: Theme,
    /// The terminal can show pictures.
    pub graphics: bool,
}

#[derive(PartialEq, Clone, Copy)]
pub enum Mouse {
    /// The terminal keeps the mouse, for selecting text; the wheel becomes arrows.
    Terminal,
    Cells,
    Pixels,
}

pub fn write(text: &str) {
    let mut out = std::io::stdout().lock();
    let _ = out.write_all(text.as_bytes()).and_then(|_| out.flush());
}

/// Shows a frame all at once, and asks to be told when it is on the screen.
pub fn frame(text: &str) {
    write(&format!("{SYNC}{text}{SYNC_END}{ASK}"));
}

/// Text that can't give orders to the terminal, at most `max` columns wide.
pub fn plain(text: &str, max: usize) -> String {
    let mut wide = 0;
    let mut out = String::new();
    for c in text.chars() {
        let c = if c == '\t' { ' ' } else { c };
        let Some(w) = c.width().filter(|_| !c.is_control()) else { continue };
        if wide + w > max {
            break;
        }
        wide += w;
        out.push(c);
    }
    out
}

pub fn width(text: &str) -> usize {
    text.chars().map(|c| c.width().unwrap_or(0)).sum()
}

/// Waits until one of the descriptors has something to read. Any signal ends the wait, also if it came
/// just before: it leaves a byte in `SIGNALS`.
pub fn wait(fds: &[i32], timeout: Option<Duration>) -> Vec<bool> {
    let signals = SIGNALS[0].load(Ordering::Relaxed);
    let poll = |fd| libc::pollfd { fd, events: libc::POLLIN, revents: 0 };
    let mut polls: Vec<libc::pollfd> = fds.iter().copied().chain([signals]).map(poll).collect();
    let ms = timeout.map_or(-1, |t| t.as_micros().div_ceil(1000) as i32);
    let ready = unsafe { libc::poll(polls.as_mut_ptr(), polls.len() as _, ms) };
    if ready > 0 && polls.pop().is_some_and(|p| p.revents != 0) {
        read(signals);
    }
    polls.iter().take(fds.len()).map(|p| ready > 0 && p.revents != 0).collect()
}

/// Reads what is available; None if the other side is gone.
pub fn read(fd: i32) -> Option<Vec<u8>> {
    let mut buffer = [0u8; 8192];
    let n = unsafe { libc::read(fd, buffer.as_mut_ptr().cast(), buffer.len()) };
    if n > 0 { Some(buffer[..n as usize].to_vec()) } else { None }
}

extern "C" fn stop(signal: i32) {
    STOP.store(true, Ordering::Relaxed);
    resized(signal);
}
extern "C" fn resized(_: i32) {
    unsafe { libc::write(SIGNALS[1].load(Ordering::Relaxed), c"!".as_ptr().cast(), 1) };
}

/// The two ends of a pipe, -1 until it is open.
static SIGNALS: [AtomicI32; 2] = [AtomicI32::new(-1), AtomicI32::new(-1)];

impl Term {
    pub fn open(mouse: Mouse) -> Result<Term, String> {
        let mut before: libc::termios = unsafe { std::mem::zeroed() };
        if unsafe { libc::tcgetattr(0, &mut before) } != 0 || unsafe { libc::isatty(1) } == 0 {
            return Err("this needs a terminal".into());
        }
        if SIGNALS[0].load(Ordering::Relaxed) < 0 {
            let mut pipe = [-1; 2];
            unsafe { libc::pipe(pipe.as_mut_ptr()) };
            for (fd, slot) in pipe.into_iter().zip(&SIGNALS) {
                unsafe { libc::fcntl(fd, libc::F_SETFL, libc::O_NONBLOCK) };
                slot.store(fd, Ordering::Relaxed);
            }
        }
        // Without SA_RESTART, so that a signal ends the wait for input
        for (signal, handler) in [(libc::SIGHUP, stop as *const ()), (libc::SIGTERM, stop as _), (libc::SIGINT, stop as _), (libc::SIGWINCH, resized as _)] {
            unsafe {
                let mut action: libc::sigaction = std::mem::zeroed();
                action.sa_sigaction = handler as libc::sighandler_t;
                libc::sigaction(signal, &action, std::ptr::null_mut());
            }
        }
        let mut raw = before;
        unsafe {
            libc::cfmakeraw(&mut raw);
            libc::tcsetattr(0, libc::TCSANOW, &raw);
        }
        let mut term = Term { before, theme: Theme::new(Rgb::hex(0x1e1e2e)), graphics: false };
        // Kitty graphics query, background color, and a question every terminal answers
        write("\x1b_Gi=31,s=1,v=1,a=q,t=d,f=24;AAAA\x1b\\\x1b]11;?\x1b\\\x1b[c");
        let (mut reply, start) = (String::new(), Instant::now());
        while !(reply.contains("\x1b[?") && reply.ends_with('c')) && start.elapsed() < Duration::from_secs(2) {
            if wait(&[0], Some(Duration::from_millis(200)))[0] {
                let Some(bytes) = read(0) else { break };
                reply += &String::from_utf8_lossy(&bytes);
            }
        }
        term.graphics = reply.contains("_Gi=31;OK");
        if let Some(color) = reply.split("rgb:").nth(1) {
            let mut parts = color.split(['/', '\x1b', '\x07']).map(|c| u8::from_str_radix(c.get(..2).unwrap_or("0"), 16).unwrap_or(0));
            let mut next = || parts.next().unwrap_or(0);
            term.theme = Theme::new(Rgb(next(), next(), next()));
        }
        // Other screen, no cursor
        write("\x1b[?1049h\x1b[?25l\x1b[2J");
        match mouse {
            Mouse::Terminal => {}
            Mouse::Cells => write("\x1b[?1000h\x1b[?1006h"),
            // Also movements and focus. The user variable tells ~/.wezterm.lua to pass on Cmd+wheel
            Mouse::Pixels => write("\x1b[?1004h\x1b[?1003h\x1b[?1006h\x1b[?1016h\x1b]1337;SetUserVar=pdfview=MQ==\x07"),
        }
        Ok(term)
    }

    pub fn size() -> Size {
        let mut w: libc::winsize = unsafe { std::mem::zeroed() };
        unsafe { libc::ioctl(1, libc::TIOCGWINSZ, &mut w) };
        let (cols, rows) = (w.ws_col.max(1) as usize, w.ws_row.max(2) as usize);
        let (x, y) = if w.ws_xpixel > 0 { (w.ws_xpixel as usize, w.ws_ypixel as usize) } else { (cols * 10, rows * 20) };
        Size { cols, rows, cell: ((x / cols).max(1) as i32, (y / rows).max(1) as i32) }
    }
}

impl Drop for Term {
    fn drop(&mut self) {
        write(concat!(
            "\x1b_Ga=d,d=A,q=2\x1b\\\x1b]1337;SetUserVar=pdfview=\x07\x1b[?1016l\x1b[?1006l\x1b[?1003l\x1b[?1000l\x1b[?1004l",
            "\x1b[0m\x1b[2J\x1b[?25h\x1b[?1049l\x1b]2;\x1b\\"
        ));
        unsafe { libc::tcsetattr(0, libc::TCSAFLUSH, &self.before) };
    }
}

pub fn title(text: &str) -> String {
    format!("\x1b]2;{}\x1b\\", plain(text, usize::MAX))
}

/// Copies through the terminal, so it also works from another computer.
pub fn copy(text: &str) {
    write(&format!("\x1b]52;c;{}\x1b\\", BASE64.encode(text)));
}

/// Takes the complete events out of the buffer and leaves a sequence that is still arriving.
pub fn parse(buffer: &mut Vec<u8>) -> Vec<Input> {
    let mut events = vec![];
    let mut at = 0;
    while at < buffer.len() {
        let rest = &buffer[at..];
        let (event, used) = match rest {
            [] | [0x1b] => break,
            [0x1b, b'[' | b'O', tail @ ..] => {
                let Some(end) = tail.iter().position(|b| (0x40..=0x7e).contains(b)) else { break };
                (sequence(&tail[..end], tail[end]), end + 3)
            }
            [0x1b, 0x1b, ..] => (Some(Input::Esc), 1),
            [0x1b, _, ..] => (None, 2), // a key with Alt
            [b'\t', ..] => (Some(Input::Tab), 1),
            [b'\r' | b'\n', ..] => (Some(Input::Enter), 1),
            [0x7f | 0x08, ..] => (Some(Input::Backspace), 1),
            [0x03, ..] => (Some(Input::Key('q')), 1),
            [first, ..] => {
                let long = if matches!(first.leading_ones(), 2..=4) { first.leading_ones() as usize } else { 1 };
                let Some(bytes) = rest.get(..long) else { break };
                let key = std::str::from_utf8(bytes).ok().and_then(|s| s.chars().next()).filter(|c| !c.is_control());
                (key.map(Input::Key), long)
            }
        };
        events.extend(event);
        at += used;
    }
    buffer.drain(..at);
    events
}

fn sequence(body: &[u8], end: u8) -> Option<Input> {
    let body = std::str::from_utf8(body).ok()?;
    if let Some(mouse) = body.strip_prefix('<') {
        let mut numbers = mouse.split(';').map(|n| n.parse::<f64>().unwrap_or(0.0));
        let (code, x, y) = (numbers.next()?, numbers.next()?, numbers.next()?);
        return Some(Input::Mouse(code as u32, x - 1.0, y - 1.0, end == b'M'));
    }
    Some(match (end, body) {
        (b'A', _) => Input::Up,
        (b'B', _) => Input::Down,
        (b'C', _) => Input::Right,
        (b'D', _) => Input::Left,
        (b'H', _) | (b'~', "1" | "7") => Input::Home,
        (b'F', _) | (b'~', "4" | "8") => Input::End,
        (b'~', "5") => Input::PageUp,
        (b'~', "6") => Input::PageDown,
        (b'Z', _) => Input::BackTab,
        (b'n', _) => Input::Answer,
        (b'I', _) => Input::Focus(true),
        (b'O', _) => Input::Focus(false),
        _ => return None,
    })
}

/// Loads a raw RGBA file into the terminal's memory.
pub fn upload(id: u32, file: &Path, w: u32, h: u32) -> String {
    let name = BASE64.encode(file.to_string_lossy().as_bytes());
    format!("\x1b_Ga=t,t=f,f=32,s={w},v={h},i={id},q=2;{name}\x1b\\")
}

/// Shows part of a picture, `crop` = x, y, width, height, in `cols` x `rows` cells from a cell.
pub fn place(id: u32, (col, row): (usize, usize), crop: [u32; 4], (cols, rows): (usize, usize), z: i32) -> String {
    let [x, y, w, h] = crop;
    format!("\x1b[{};{}H\x1b_Ga=p,i={id},p=1,x={x},y={y},w={w},h={h},c={cols},r={rows},z={z},C=1,q=2\x1b\\", row + 1, col + 1)
}

pub fn forget(id: u32) -> String {
    format!("\x1b_Ga=d,d=I,i={id},q=2\x1b\\")
}

pub fn hide(id: u32) -> String {
    format!("\x1b_Ga=d,d=i,i={id},q=2\x1b\\")
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn input_is_read_in_pieces() {
        let mut buffer = b"j\x1b[A\x1b[<64;11;21M\x1b[<2;11;21m\xc3".to_vec();
        assert_eq!(parse(&mut buffer), [Input::Key('j'), Input::Up, Input::Mouse(64, 10.0, 20.0, true), Input::Mouse(2, 10.0, 20.0, false)]);
        buffer.extend(b"\xa8\x1b[<65;1");
        assert_eq!(parse(&mut buffer), [Input::Key('è')]);
        buffer.extend(b";1M\x1b[I\x1b[O\x1b[0n\x1b[Z\x1b[5~\x1b[F\x1b");
        assert_eq!(
            parse(&mut buffer),
            [Input::Mouse(65, 0.0, 0.0, true), Input::Focus(true), Input::Focus(false), Input::Answer, Input::BackTab, Input::PageUp, Input::End]
        );
        // Escape alone waits to see if a sequence follows; a key with Alt does nothing
        assert_eq!(buffer, [0x1b]);
        buffer.extend(b"q\x1b[200~\x01\xff\r");
        assert_eq!(parse(&mut buffer), [Input::Enter]);
        assert!(buffer.is_empty());
    }

    #[test]
    fn files_cannot_give_orders_to_the_terminal() {
        assert_eq!(plain("a\x1b]2;b\x07\n\u{9b}c", 80), "a]2;bc");
        assert_eq!(plain("日本語", 5), "日本");
    }
}
