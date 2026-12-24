//! What the views made of text share: the loop, the bar, searching, the panels.
use crate::term::{self, Input, Size, Term, Theme, plain, width};
use std::ops::Range;
use std::sync::atomic::Ordering;
use std::time::{Duration, Instant};
use unicode_width::UnicodeWidthChar;

/// Rows moved by a step of the wheel.
const WHEEL: usize = 3;

pub trait Screen {
    /// Everything above the bar, and the bar through `Ui::bar`.
    fn draw(&mut self, ui: &Ui) -> String;
    /// Movements, and the keys nobody else has taken.
    fn input(&mut self, event: Input, ui: &mut Ui);
    /// `<number>g`, counting from 1; `usize::MAX` is the end.
    fn go(&mut self, to: usize);
    /// Goes to the next or previous place with this text. `fresh`: also where we are now.
    fn search(&mut self, text: &str, forward: bool, fresh: bool) -> bool;
    fn scroll(&mut self, rows: isize);
    fn help(&self) -> &'static [(&'static str, &'static str)];
    /// Something is still being read: it will have to be drawn again.
    fn loading(&mut self) -> bool {
        false
    }
    /// The terminal has taken what was sent.
    fn answered(&mut self) {}
}

pub struct Panel {
    title: String,
    text: String,
    top: usize,
    copies: bool,
}

impl Panel {
    pub fn commands<'a>(list: impl Iterator<Item = &'a (&'static str, &'static str)>) -> Panel {
        let line = |(keys, what): &(&str, &str)| format!("{keys}{}  {what}\n", " ".repeat(20usize.saturating_sub(width(keys))));
        Panel { title: "Commands".into(), text: list.map(line).collect(), top: 0, copies: false }
    }
}

pub struct Ui {
    pub size: Size,
    pub theme: Theme,
    pub graphics: bool,
    pub message: String,
    prompt: Option<String>,
    /// Last text searched.
    pub query: String,
    pub number: String,
    panel: Option<Panel>,
}

const HELP: [(&str, &str); 7] = [
    ("space · b", "next screen, previous screen"),
    ("g · G", "start, end"),
    ("number, then g", "go to that row"),
    ("/", "search"),
    ("n · N", "next, previous result"),
    ("?", "this list"),
    ("q · esc", "close"),
];

impl Ui {
    pub fn new(term: &Term, message: String) -> Ui {
        let (theme, graphics) = (term.theme, term.graphics);
        Ui { size: Term::size(), theme, graphics, message, prompt: None, query: String::new(), number: String::new(), panel: None }
    }

    #[cfg(test)]
    pub fn sized(theme: Theme, cols: usize, rows: usize) -> Ui {
        let size = Size { cols, rows, cell: (10, 20) };
        Ui { size, theme, graphics: false, message: String::new(), prompt: None, query: String::new(), number: String::new(), panel: None }
    }

    pub fn rows(&self) -> usize {
        self.size.rows - 1
    }

    /// A panel is over the view: pictures would cover it.
    pub fn covered(&self) -> bool {
        self.panel.is_some()
    }

    pub fn show(&mut self, title: &str, text: &str) {
        self.panel = Some(Panel { title: title.into(), text: text.into(), top: 0, copies: true });
    }

    pub fn copy(&mut self, text: &str) {
        term::copy(text);
        self.message = format!("copied {} characters", text.chars().count());
    }

    /// The last line. The left part may have colors, the right one may not.
    pub fn bar(&self, left: &str, right: &str) -> String {
        let t = &self.theme;
        let (mut left, mut right) = (left.to_string(), format!(" {}  ? help ", right.trim()));
        if let Some(text) = &self.prompt {
            left = format!(" {}/{}{}▏", t.blue.fore(), t.text.fore(), plain(text, self.size.cols));
        } else if !self.message.is_empty() {
            left = format!(" {}{}", t.orange.fore(), plain(&self.message, self.size.cols));
        }
        if !self.number.is_empty() {
            right = format!(" {}g ", self.number);
        }
        let room = self.size.cols.saturating_sub(width(&right));
        let left = cut(&left, room);
        let gap = " ".repeat(room.saturating_sub(shown(&left)));
        let paint = t.shade.back() + &t.soft.fore();
        format!("\x1b[{};1H\x1b[0m{paint}{left}{paint}{gap}{}\x1b[0m", self.size.rows, plain(&right, self.size.cols))
    }

    pub fn draw_panel(&self, panel: &mut Panel) -> String {
        let t = &self.theme;
        let wide = self.size.cols.saturating_sub(8).clamp(10, 100);
        let lines: Vec<String> = panel.text.lines().flat_map(|line| wrap(line, wide)).collect();
        let tall = lines.len().clamp(1, self.rows().saturating_sub(5).max(1));
        panel.top = panel.top.min(lines.len().saturating_sub(tall));
        let wide = lines.iter().map(|l| width(l)).max().unwrap_or(0).max(width(&panel.title)).min(wide);
        let (col, row) = ((self.size.cols.saturating_sub(wide + 4)) / 2 + 1, (self.rows().saturating_sub(tall + 3)) / 3 + 1);
        let paint = t.shade.back() + &t.text.fore();
        let mut out = String::new();
        let mut line = |i: usize, text: &str, style: &str| {
            let gap = " ".repeat(wide.saturating_sub(width(text)));
            out += &format!("\x1b[{};{col}H\x1b[0m{paint}  {style}{text}\x1b[0m{paint}{gap}  \x1b[0m", row + i);
        };
        let more = if lines.len() > tall { format!("  {}–{} / {}", panel.top + 1, panel.top + tall, lines.len()) } else { String::new() };
        line(0, &plain(&(panel.title.clone() + &more), wide), &format!("\x1b[1m{}", t.blue.fore()));
        line(1, "", "");
        for i in 0..tall {
            line(i + 2, lines.get(panel.top + i).map_or("", |l| l), "");
        }
        line(tall + 2, "", "");
        out
    }

    fn panel_input(&mut self, event: Input) {
        let page = self.rows() / 2;
        let Some(panel) = &mut self.panel else { return };
        match event {
            Input::Down | Input::Mouse(65, ..) => panel.top += 1,
            Input::Up | Input::Mouse(64, ..) => panel.top = panel.top.saturating_sub(1),
            Input::PageDown => panel.top += page,
            Input::PageUp => panel.top = panel.top.saturating_sub(page),
            Input::Key('y') if panel.copies => {
                let text = std::mem::take(&mut panel.text);
                self.panel = None;
                self.copy(&text);
            }
            Input::Mouse(_, _, _, false) => {}
            _ => self.panel = None,
        }
    }

    fn search(&mut self, screen: &mut dyn Screen, forward: bool, fresh: bool) {
        if !self.query.is_empty() && !screen.search(&self.query, forward, fresh) {
            self.message = format!("\"{}\" not found", self.query);
        }
    }

    /// Returns true to quit.
    fn input(&mut self, event: Input, screen: &mut dyn Screen) -> bool {
        self.message.clear();
        if let Some(text) = &mut self.prompt {
            match event {
                Input::Key(c) => text.push(c),
                Input::Backspace => {
                    if text.pop().is_none() {
                        self.prompt = None;
                    }
                }
                Input::Enter => {
                    let text = self.prompt.take().unwrap_or_default();
                    if !text.is_empty() {
                        self.query = text;
                    }
                    self.search(screen, true, true);
                }
                Input::Esc => self.prompt = None,
                _ => {}
            }
            return false;
        }
        // The keys of the arrows are under the right hand: j k l ;
        let event = match event {
            Input::Key('j') => Input::Left,
            Input::Key('k') => Input::Down,
            Input::Key('l') => Input::Up,
            Input::Key(';') => Input::Right,
            Input::Key(' ') => Input::PageDown,
            Input::Key('b') => Input::PageUp,
            event => event,
        };
        if self.panel.is_some() {
            self.panel_input(event);
            return false;
        }
        if let Input::Key(digit @ '0'..='9') = event {
            if self.number.len() < 12 {
                self.number.push(digit);
            }
            return false;
        }
        let number = std::mem::take(&mut self.number);
        match event {
            Input::Key('q') => return true,
            Input::Esc => return number.is_empty(),
            Input::Key('g') => screen.go(number.parse().unwrap_or(1)),
            Input::Key('G') | Input::End => screen.go(usize::MAX),
            Input::Home => screen.go(1),
            Input::Key('/') => self.prompt = Some(String::new()),
            Input::Key('n') => self.search(screen, true, false),
            Input::Key('N') => self.search(screen, false, false),
            Input::Key('?') => {
                self.panel = Some(Panel::commands(screen.help().iter().chain(&HELP)));
            }
            Input::Mouse(64, ..) => screen.scroll(-(WHEEL as isize)),
            Input::Mouse(65, ..) => screen.scroll(WHEEL as isize),
            event => screen.input(event, self),
        }
        false
    }
}

/// Runs a view until it is closed. At rest it uses no CPU.
pub fn run(term: &Term, screen: &mut dyn Screen, message: String) {
    let mut ui = Ui::new(term, message);
    let (mut buffer, mut dirty) = (vec![], true);
    // A frame waits for the terminal to have drawn the one before, so they never pile up
    let (mut waiting, mut last, mut loading) = (false, Instant::now(), false);
    while !term::STOP.load(Ordering::Relaxed) {
        let size = Term::size();
        if size != ui.size {
            ui.size = size;
            dirty = true;
        }
        if dirty && (!waiting || last.elapsed() > Duration::from_millis(300)) && !(loading && last.elapsed() < Duration::from_millis(30)) {
            loading = screen.loading();
            let mut out = screen.draw(&ui);
            if let Some(mut panel) = ui.panel.take() {
                out += &ui.draw_panel(&mut panel);
                ui.panel = Some(panel);
            }
            term::frame(&out);
            (dirty, waiting, last) = (loading, true, Instant::now());
        }
        let timeout = match () {
            _ if buffer == [0x1b] => Some(Duration::from_millis(40)),
            _ if dirty => Some(Duration::from_millis(if waiting && !loading { 300 } else { 10 })),
            _ => None,
        };
        if !term::wait(&[0], timeout)[0] {
            if buffer == [0x1b] {
                buffer.clear();
                dirty = true;
                if ui.input(Input::Esc, screen) {
                    return;
                }
            }
            continue;
        }
        let Some(bytes) = term::read(0) else { return };
        buffer.extend(bytes);
        for event in term::parse(&mut buffer) {
            match event {
                Input::Answer => {
                    waiting = false;
                    screen.answered();
                }
                Input::Mouse(code, ..) if code & 32 != 0 => {}
                event => {
                    dirty = true;
                    if ui.input(event, screen) {
                        return;
                    }
                }
            }
        }
    }
}

/// Columns taken by a text that may have colors in it.
pub fn shown(text: &str) -> usize {
    let (mut wide, mut escape) = (0, false);
    for c in text.chars() {
        match c {
            '\x1b' => escape = true,
            'm' if escape => escape = false,
            _ if escape => {}
            c => wide += c.width().unwrap_or(0),
        }
    }
    wide
}

/// The first columns of a text that may have colors in it.
fn cut(text: &str, max: usize) -> String {
    let (mut wide, mut escape, mut out) = (0, false, String::new());
    for c in text.chars() {
        match c {
            '\x1b' => escape = true,
            'm' if escape => escape = false,
            _ if escape => {}
            c => {
                wide += c.width().unwrap_or(0);
                if wide > max {
                    break;
                }
            }
        }
        out.push(c);
    }
    out
}

/// Breaks a line between the words, as ranges of bytes; a word longer than the line is broken where it
/// ends. The spaces at a break are left out.
pub fn breaks(text: &str, max: usize) -> Vec<Range<usize>> {
    let max = max.max(2);
    let mut lines = vec![];
    let (mut start, mut wide) = (0, 0);
    let mut space = None; // the last one: where it starts, where it ends, columns up to there
    for (at, c) in text.char_indices() {
        let w = c.width().unwrap_or(0);
        if wide + w > max {
            if c == ' ' {
                lines.push(start..at);
                (start, wide, space) = (at + 1, 0, None);
                continue;
            }
            let (end, next, cols) = space.take().unwrap_or((at, at, wide));
            lines.push(start..end);
            (start, wide) = (next, wide - cols);
        }
        wide += w;
        if c == ' ' {
            space = Some((at, at + 1, wide));
        }
    }
    lines.push(start..text.len().max(start));
    lines
}

fn wrap(text: &str, max: usize) -> Vec<String> {
    let text = plain(text, usize::MAX);
    breaks(&text, max).into_iter().map(|range| text[range].to_string()).collect()
}

/// A number with its thousands apart.
pub fn thousands(n: usize) -> String {
    let digits = n.to_string();
    let mut out = String::new();
    for (i, c) in digits.chars().enumerate() {
        if i > 0 && (digits.len() - i).is_multiple_of(3) {
            out.push(',');
        }
        out.push(c);
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn long_lines() {
        assert_eq!(wrap("one two three", 7), ["one two", "three"]);
        assert_eq!(wrap("abcdefgh ij", 3), ["abc", "def", "gh", "ij"]);
        assert_eq!(wrap("", 5), [""]);
        assert_eq!(wrap("日本語", 4), ["日本", "語"]);
        assert_eq!(cut("\x1b[1mabc\x1b[0m", 2), "\x1b[1mab");
        assert_eq!(thousands(1234567), "1,234,567");
    }
}
