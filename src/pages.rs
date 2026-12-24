//! The view of what has to be seen as it is: PDF, pictures, slides. A page is a small picture of the whole
//! (`Base`) covered by sharp tiles made for the current zoom. The terminal keeps them: moving only changes
//! where each one goes. Threads draw the tiles, and they are handed over a few per frame, because WezTerm
//! stops for about 40 ms per megapixel it loads.
use crate::mac::Color;
use crate::shelf::{Picture, Raster, Shelf, save};
use crate::term::{self, Input, Size, Term};
use crate::touch::Trackpad;
use crate::ui::{Panel, Ui};
use std::collections::{HashMap, HashSet, VecDeque};
use std::io::Write;
use std::os::fd::AsRawFd;
use std::os::unix::net::UnixStream;
use std::panic::{AssertUnwindSafe, catch_unwind};
use std::path::PathBuf;
use std::sync::atomic::Ordering;
use std::sync::mpsc::{Receiver, channel};
use std::sync::{Arc, Condvar, Mutex};
use std::time::{Duration, Instant};

const TILE: i32 = 384;
const BASE_PIXELS: f64 = 0.8e6;
const MAX_TILES: usize = 200;
const WORKERS: usize = 3;
const FRAME: Duration = Duration::from_millis(12); // a little under 1/60 s, so the screen always has a new frame
const EASE: f64 = 0.045; // seconds; how quickly the view follows the keys and the wheel
const PAN: f64 = 0.16; // part of the window moved by a key
const WHEEL: f64 = 0.08;
const ZOOM: f64 = 1.25;
/// Pixels to go beyond the edge with two fingers before the page turns.
const TURN: f64 = 260.0;

const HELP: [(&str, &str); 9] = [
    ("j k l ;", "move left, down, up, right"),
    ("r f · + −", "zoom in, zoom out"),
    ("0", "whole page"),
    ("space · b · arrows", "next page, previous page"),
    ("number, then g", "go to that page"),
    ("g · G", "first page, last page"),
    ("trackpad", "two fingers move, pinch zooms"),
    ("mouse", "wheel and dragging move, Ctrl+wheel zooms"),
    ("q · esc", "close"),
];

pub trait Source: Send + Sync {
    fn count(&self) -> usize;
    /// Size of a page, in units of its own.
    fn size(&self, page: usize) -> (f64, f64);
    /// Pixels per unit beyond which a page isn't enlarged to fill the window.
    fn largest_fit(&self) -> f64 {
        f64::MAX
    }
    /// Draws the part of a page that starts at `x`, `y`, in pixels at this zoom.
    fn draw(&self, page: usize, zoom: f64, at: (f64, f64), size: (usize, usize), back: Color) -> Vec<u8>;
    fn title(&self, page: usize) -> String;
}

pub fn color(c: term::Rgb) -> Color {
    Color(c.0 as f64 / 255.0, c.1 as f64 / 255.0, c.2 as f64 / 255.0, 1.0)
}

#[derive(Clone, Copy, PartialEq, Eq, Hash)]
struct Key {
    page: usize,
    /// The bits of the zoom.
    zoom: u64,
    x: i32,
    y: i32,
}

enum Job {
    Base {
        page: usize,
        zoom: f64,
        at: (f64, f64),
        size: (usize, usize),
    },
    /// Tiles close to each other, drawn together: first and last column, first and last row.
    Tiles {
        page: usize,
        zoom: f64,
        keys: Vec<Key>,
    },
}

enum Done {
    Base(usize, Option<Raster>),
    Tile(Key, Option<Raster>),
}

struct Studio {
    queue: Arc<(Mutex<VecDeque<Job>>, Condvar)>,
    done: Receiver<Done>,
    pipe: UnixStream,
}

impl Studio {
    fn new(source: &Arc<dyn Source>, back: Color, cell: (i32, i32), folder: PathBuf) -> std::io::Result<Studio> {
        let (send, done) = channel();
        let (pipe, wake) = UnixStream::pair()?;
        let queue: Arc<(Mutex<VecDeque<Job>>, Condvar)> = Arc::default();
        for _ in 0..WORKERS {
            let (queue, send, folder, mut wake, source) = (queue.clone(), send.clone(), folder.clone(), wake.try_clone()?, source.clone());
            std::thread::spawn(move || {
                loop {
                    let mut jobs = queue.0.lock().unwrap();
                    let job = loop {
                        match jobs.pop_front() {
                            Some(job) => break job,
                            None => jobs = queue.1.wait(jobs).unwrap(),
                        }
                    };
                    drop(jobs);
                    let failed = match &job {
                        Job::Base { page, .. } => vec![Done::Base(*page, None)],
                        Job::Tiles { keys, .. } => keys.iter().map(|key| Done::Tile(*key, None)).collect(),
                    };
                    let done = catch_unwind(AssertUnwindSafe(|| work(job, source.as_ref(), back, cell, &folder))).unwrap_or(failed);
                    for done in done {
                        if send.send(done).is_err() {
                            return;
                        }
                    }
                    if wake.write_all(b".").is_err() {
                        return;
                    }
                }
            });
        }
        Ok(Studio { queue, done, pipe })
    }

    fn add(&self, jobs: impl IntoIterator<Item = Job>) {
        self.queue.0.lock().unwrap().extend(jobs);
        self.queue.1.notify_all();
    }

    /// Takes back the tiles nobody has started.
    fn drop_tiles(&self) -> Vec<Key> {
        let mut dropped = vec![];
        self.queue.0.lock().unwrap().retain(|job| match job {
            Job::Tiles { keys, .. } => {
                dropped.extend(keys);
                false
            }
            Job::Base { .. } => true,
        });
        dropped
    }
}

/// First pixel of the tiles, a little outside of the page: a picture is shown only in the cells it fills.
fn grid(cell: (i32, i32)) -> (f64, f64) {
    (-(cell.0 + 2) as f64, -(cell.1 + 2) as f64)
}

fn work(job: Job, source: &dyn Source, back: Color, cell: (i32, i32), folder: &std::path::Path) -> Vec<Done> {
    match job {
        Job::Base { page, zoom, at, size } => {
            let pixels = source.draw(page, zoom, at, size, back);
            vec![Done::Base(page, save(folder, &pixels, size.0, size.1))]
        }
        Job::Tiles { page, zoom, keys } => {
            let (tw, th) = ((TILE + cell.0) as usize, (TILE + cell.1) as usize);
            let (x0, x1) = (keys.iter().map(|k| k.x).min().unwrap(), keys.iter().map(|k| k.x).max().unwrap());
            let (y0, y1) = (keys.iter().map(|k| k.y).min().unwrap(), keys.iter().map(|k| k.y).max().unwrap());
            let (gx, gy) = grid(cell);
            let (w, h) = (((x1 - x0) * TILE) as usize + tw, ((y1 - y0) * TILE) as usize + th);
            let pixels = source.draw(page, zoom, (gx + (x0 * TILE) as f64, gy + (y0 * TILE) as f64), (w, h), back);
            let cut = |key: Key| {
                let (left, top) = (((key.x - x0) * TILE) as usize, ((key.y - y0) * TILE) as usize);
                let mut tile = Vec::with_capacity(tw * th * 4);
                for row in top..top + th {
                    tile.extend_from_slice(&pixels[(row * w + left) * 4..][..tw * 4]);
                }
                Done::Tile(key, save(folder, &tile, tw, th))
            };
            keys.into_iter().map(cut).collect()
        }
    }
}

enum Tile {
    Asked,
    Blank,
    Ready(Raster),
    Loaded(Picture),
}

enum Base {
    Asked,
    Failed,
    Ready(Raster),
    Loaded(Picture),
}

/// Center of the window on the page, and pixels per unit.
#[derive(Clone, Copy, PartialEq, Default, Debug)]
struct View {
    x: f64,
    y: f64,
    zoom: f64,
}

struct Viewer {
    source: Arc<dyn Source>,
    count: usize,
    studio: Studio,
    shelf: Shelf,
    ui: Ui,
    panel: Option<Panel>,
    /// Page asked for; the window keeps showing the old one until the first picture of it is ready.
    page: usize,
    current: Option<usize>,
    /// Coming back from the page after: start from the end.
    from_below: bool,
    bases: HashMap<usize, (Base, f64)>,
    tiles: HashMap<Key, (Tile, u64)>,
    now: View,
    goal: View,
    /// The view shows the whole page, so it follows the window.
    fitted: bool,
    /// Point that stays still while zooming: pixels from the middle, and place on the page.
    anchor: Option<((f64, f64), (f64, f64))>,
    grab: Option<(f64, f64)>,
    trackpad: Option<Trackpad>,
    pointer: Option<(f64, f64)>,
    /// Pixels moved beyond the edge.
    beyond: f64,
    last_turn: Instant,
    shown: HashMap<u32, String>,
    bar: String,
    frames: u64,
    out: String,
    last_zoom: Instant,
    last_input: Instant,
    last_frame: Instant,
}

pub fn run(term: &Term, source: Arc<dyn Source>) -> Result<(), String> {
    if !term.graphics {
        return Err("this terminal can't show pictures; in WezTerm set config.enable_kitty_graphics = true".into());
    }
    let count = source.count();
    if count == 0 {
        return Err("there are no pages in this file".into());
    }
    let ui = Ui::new(term, String::new());
    let shelf = Shelf::new()?;
    let studio = Studio::new(&source, color(term.theme.back), ui.size.cell, shelf.folder.clone()).map_err(|e| e.to_string())?;
    let now = Instant::now();
    let mut viewer = Viewer {
        source,
        count,
        studio,
        shelf,
        ui,
        panel: None,
        page: 0,
        current: None,
        from_below: false,
        bases: HashMap::new(),
        tiles: HashMap::new(),
        now: View::default(),
        goal: View::default(),
        fitted: true,
        anchor: None,
        grab: None,
        trackpad: Trackpad::open(),
        pointer: None,
        beyond: 0.0,
        last_turn: now,
        shown: HashMap::new(),
        bar: String::new(),
        frames: 0,
        out: String::new(),
        last_zoom: now,
        last_input: now,
        last_frame: now,
    };
    viewer.show_page(0);
    viewer.run();
    viewer.studio.queue.0.lock().unwrap().clear();
    Ok(())
}

impl Viewer {
    /// Every frame ends with a question and the next one waits for the answer, so WezTerm never gets more
    /// frames than it can draw and a drag doesn't lag behind.
    fn run(&mut self) {
        let mut input = vec![];
        let (mut dirty, mut waiting) = (true, false);
        while !term::STOP.load(Ordering::Relaxed) {
            let due = self.last_frame + if waiting { Duration::from_millis(300) } else { FRAME };
            if dirty && Instant::now() >= due {
                dirty = self.frame();
                waiting = true;
                continue;
            }
            let timeout = match (dirty, input.is_empty()) {
                (true, _) => Some(due.saturating_duration_since(Instant::now())),
                (_, false) => Some(Duration::from_millis(40)),
                _ => None,
            };
            let trackpad = self.trackpad.as_ref().map_or(-1, |t| t.pipe.as_raw_fd());
            let ready = term::wait(&[0, self.studio.pipe.as_raw_fd(), trackpad], timeout);
            if ready[0] {
                let Some(bytes) = term::read(0) else { return };
                input.extend(bytes);
            } else if input == [0x1b] {
                input.clear();
                dirty = true;
                if self.input(Input::Esc) {
                    return;
                }
            }
            for event in term::parse(&mut input) {
                if event == Input::Answer {
                    waiting = false;
                    self.shelf.answered();
                    continue;
                }
                if self.track(&event) {
                    continue;
                }
                dirty = true;
                self.last_input = Instant::now();
                if self.input(event) {
                    return;
                }
            }
            if ready[2] {
                term::read(trackpad);
                dirty |= self.gesture();
            }
            if ready[1] {
                term::read(self.studio.pipe.as_raw_fd());
                self.collect();
                dirty = true;
            }
            dirty |= self.resized();
        }
    }

    fn window(&self) -> (f64, f64) {
        let Size { cols, rows, cell } = self.ui.size;
        (cols as f64 * cell.0 as f64, (rows - 1) as f64 * cell.1 as f64)
    }

    fn resized(&mut self) -> bool {
        let size = Term::size();
        if size == self.ui.size {
            return false;
        }
        // The threads cut the tiles for the cells there were at the start
        let cell = self.ui.size.cell;
        if size.cell != cell {
            self.forget_tiles(|_| true);
            self.studio.drop_tiles();
            if let Ok(studio) = Studio::new(&self.source, color(self.ui.theme.back), size.cell, self.shelf.folder.clone()) {
                self.studio = studio;
            }
            for (_, (base, _)) in self.bases.drain() {
                if let Base::Loaded(picture) = base {
                    self.out += &term::forget(picture.id);
                    self.shown.remove(&picture.id);
                }
            }
        }
        self.ui.size = size;
        self.out += "\x1b[2J";
        self.shown.clear();
        self.bar.clear();
        self.prepare(self.page);
        if self.fitted {
            self.fit()
        } else {
            self.goal = self.inside(self.goal)
        }
        self.now = self.goal;
        true
    }

    // ---- pages

    fn show_page(&mut self, page: usize) {
        self.page = page;
        self.prepare(page);
        self.swap();
    }

    fn turn(&mut self, step: isize) {
        let page = self.page.saturating_add_signed(step).min(self.count - 1);
        if page != self.page {
            self.from_below = step < 0;
            self.last_turn = Instant::now();
            self.show_page(page);
        }
    }

    fn fit_zoom(&self, page: usize) -> f64 {
        let ((w, h), (pw, ph)) = (self.window(), self.source.size(page));
        (w / pw).min(h / ph).min(self.source.largest_fit())
    }

    /// Asks for the first picture of a page, unless it is there already.
    fn prepare(&mut self, page: usize) {
        if page >= self.count || self.bases.contains_key(&page) {
            return;
        }
        let (w, h) = self.source.size(page);
        let fit = self.fit_zoom(page);
        let zoom = (BASE_PIXELS / (w * h)).sqrt().min(fit);
        // Room for a whole cell around the page, also when it is as large as the window
        let edge = |cell: i32| (cell as f64 + 4.0) * zoom / fit;
        let (left, top) = (edge(self.ui.size.cell.0).ceil(), edge(self.ui.size.cell.1).ceil());
        let size = ((w * zoom + left * 2.0).ceil() as usize, (h * zoom + top * 2.0).ceil() as usize);
        self.bases.insert(page, (Base::Asked, zoom));
        self.studio.queue.0.lock().unwrap().push_front(Job::Base { page, zoom, at: (-left, -top), size });
        self.studio.queue.1.notify_all();
    }

    /// Puts the wanted page in the window, if it can be seen.
    fn swap(&mut self) {
        if self.current == Some(self.page) || matches!(self.bases.get(&self.page), None | Some((Base::Asked, _))) {
            return;
        }
        self.current = Some(self.page);
        self.anchor = None;
        if self.fitted {
            self.fit();
        } else {
            let (w, h) = self.source.size(self.page);
            let y = if self.from_below { h } else { 0.0 };
            let zoom = self.goal.zoom.max(self.fit_zoom(self.page));
            self.goal = self.inside(View { x: self.goal.x.min(w), y, zoom });
        }
        (self.now, self.from_below, self.beyond) = (self.goal, false, 0.0);
        self.out += &term::title(&self.source.title(self.page));
        // Frees the pages far from this one
        let far = |page: usize| page.abs_diff(self.page) > 2;
        let old: Vec<usize> = self.bases.keys().copied().filter(|&p| far(p)).collect();
        for page in old {
            if let Some((Base::Asked, _)) = self.bases.get(&page) {
                continue;
            }
            match self.bases.remove(&page) {
                Some((Base::Loaded(picture), _)) => {
                    self.out += &term::forget(picture.id);
                    self.shown.remove(&picture.id);
                }
                Some((Base::Ready(raster), _)) => drop(std::fs::remove_file(raster.file)),
                _ => {}
            }
        }
        let page = self.page;
        self.forget_tiles(|key| key.page.abs_diff(page) > 1);
    }

    /// Takes what the threads have finished.
    fn collect(&mut self) {
        while let Ok(done) = self.studio.done.try_recv() {
            match done {
                Done::Tile(key, raster) => {
                    if let Some(tile) = self.tiles.get_mut(&key) {
                        tile.0 = raster.map_or(Tile::Blank, Tile::Ready);
                    } else if let Some(raster) = raster {
                        let _ = std::fs::remove_file(raster.file);
                    }
                }
                Done::Base(page, raster) => {
                    if let Some(base) = self.bases.get_mut(&page) {
                        base.0 = raster.map_or(Base::Failed, Base::Ready);
                    }
                    self.swap();
                }
            }
        }
    }

    // ---- moving

    fn fit(&mut self) {
        self.fitted = true;
        let page = self.current.unwrap_or(self.page);
        let (w, h) = self.source.size(page);
        self.goal = View { x: w / 2.0, y: h / 2.0, zoom: self.fit_zoom(page) };
        self.anchor = None;
        self.last_zoom = Instant::now() - Duration::from_secs(1);
    }

    /// The nearest view that doesn't leave the page.
    fn inside(&self, view: View) -> View {
        let ((w, h), (pw, ph)) = (self.window(), self.source.size(self.current.unwrap_or(self.page)));
        let axis = |at: f64, page: f64, window: f64| {
            let half = window / 2.0 / view.zoom;
            if half * 2.0 >= page { page / 2.0 } else { at.clamp(half, page - half) }
        };
        View { x: axis(view.x, pw, w), y: axis(view.y, ph, h), ..view }
    }

    /// Changes the size keeping still the point of the page at some window pixels, or in the middle.
    fn zoom(&mut self, factor: f64, at: Option<(f64, f64)>, at_once: bool) {
        let fit = self.fit_zoom(self.current.unwrap_or(self.page));
        let from = if at_once { self.now } else { self.goal };
        let zoom = (from.zoom * factor).clamp(fit, fit.max(4.0) * 12.0);
        if zoom <= fit * 1.001 {
            self.fit();
        } else {
            let (w, h) = self.window();
            let (px, py) = at.unwrap_or((w / 2.0, h / 2.0));
            let (dx, dy) = (px - w / 2.0, py - h / 2.0);
            let point = (self.now.x + dx / self.now.zoom, self.now.y + dy / self.now.zoom);
            self.goal = self.inside(View { x: point.0 - dx / zoom, y: point.1 - dy / zoom, zoom });
            self.anchor = Some(((dx, dy), point));
            self.fitted = false;
        }
        self.last_zoom = Instant::now();
        if at_once {
            (self.now, self.anchor) = (self.goal, None);
        }
    }

    /// Moves by a number of pixels; at once when dragging, smoothly with the keys. Says how many pixels
    /// were beyond the edge, up or down.
    fn pan(&mut self, dx: f64, dy: f64, at_once: bool) -> f64 {
        self.anchor = None;
        let from = if at_once { self.now } else { self.goal };
        let wanted = View { x: from.x + dx / from.zoom, y: from.y + dy / from.zoom, zoom: self.goal.zoom };
        self.goal = self.inside(wanted);
        if at_once {
            self.now = View { zoom: self.now.zoom, ..self.goal };
        }
        (wanted.y - self.goal.y) * from.zoom
    }

    /// Moves up or down, and to another page from the edge.
    fn walk(&mut self, dy: f64) {
        let before = self.goal.y;
        self.pan(0.0, dy, false);
        if (self.goal.y - before).abs() * self.goal.zoom > 1.0 {
            self.last_turn = Instant::now(); // reaching the edge must not turn the page at once
        } else if self.last_turn.elapsed() > Duration::from_millis(200) {
            self.turn(dy.signum() as isize);
        }
    }

    /// One step of the movement towards the goal. False when it has arrived.
    fn advance(&mut self, seconds: f64) -> bool {
        let part = 1.0 - (-seconds / EASE).exp();
        let (now, goal) = (&mut self.now, self.goal);
        now.zoom *= (goal.zoom / now.zoom).powf(part);
        now.x += (goal.x - now.x) * part;
        now.y += (goal.y - now.y) * part;
        if let Some(((dx, dy), (x, y))) = self.anchor {
            let view = View { x: x - dx / self.now.zoom, y: y - dy / self.now.zoom, zoom: self.now.zoom };
            self.now = self.inside(view);
        }
        let now = &mut self.now;
        let far = ((goal.x - now.x).abs().max((goal.y - now.y).abs())) * goal.zoom;
        if (goal.zoom / now.zoom - 1.0).abs() < 0.002 && far < 0.7 {
            (*now, self.anchor) = (goal, None);
        }
        self.now != self.goal
    }

    // ---- input

    /// Returns true to quit.
    fn input(&mut self, event: Input) -> bool {
        if let Input::Mouse(code, x, y, pressed) = event {
            self.mouse(code, x, y, pressed);
            return false;
        }
        if self.panel.take().is_some() {
            self.shown.clear();
            self.out += "\x1b[2J";
            self.bar.clear();
            return false;
        }
        if let Input::Key(digit @ '0'..='9') = event
            && (digit != '0' || !self.ui.number.is_empty())
        {
            self.ui.number.push(digit);
            return false;
        }
        let number = std::mem::take(&mut self.ui.number);
        let (w, h) = self.window();
        match event {
            Input::Key('j') => drop(self.pan(-w * PAN, 0.0, false)),
            Input::Key(';') => drop(self.pan(w * PAN, 0.0, false)),
            Input::Key('k') | Input::Down => self.walk(h * PAN),
            Input::Key('l') | Input::Up => self.walk(-h * PAN),
            Input::Key('r' | '+' | '=') => self.zoom(ZOOM, None, false),
            Input::Key('f' | '-') => self.zoom(1.0 / ZOOM, None, false),
            Input::Key('0') => self.fit(),
            Input::Key(' ') | Input::Right | Input::PageDown => self.turn(1),
            Input::Key('b') | Input::Left | Input::PageUp => {
                self.turn(-1);
                self.from_below = false;
            }
            Input::Key('g') | Input::Enter | Input::Home => {
                let page = number.parse::<usize>().unwrap_or(if event == Input::Enter { self.page + 1 } else { 1 });
                self.show_page(page.clamp(1, self.count) - 1);
            }
            Input::Key('G') | Input::End => self.show_page(self.count - 1),
            Input::Key('?') => self.panel = Some(Panel::commands(HELP.iter())),
            Input::Esc => return number.is_empty(),
            Input::Key('q') => return true,
            _ => {}
        }
        false
    }

    /// Keeps note of where the pointer is. True if the event says nothing else.
    fn track(&mut self, event: &Input) -> bool {
        let (over, pointer) = match event {
            Input::Mouse(_, x, y, _) => (true, Some((*x, *y))),
            Input::Focus(on) => (*on, None),
            _ => return false,
        };
        self.pointer = pointer;
        if let Some(trackpad) = &self.trackpad {
            trackpad.over(over);
        }
        !matches!(event, Input::Mouse(code, ..) if code & !28 != 35)
    }

    /// Follows the fingers on the trackpad. True if something changed.
    fn gesture(&mut self) -> bool {
        let Some(moves) = self.trackpad.as_ref().map(Trackpad::take).filter(|_| self.panel.is_none()) else { return false };
        self.last_input = Instant::now();
        if moves.pan != (0.0, 0.0) {
            let beyond = self.pan(-moves.pan.0, -moves.pan.1, true);
            self.beyond = if beyond * self.beyond < 0.0 || beyond == 0.0 { beyond } else { self.beyond + beyond };
            if self.beyond.abs() > TURN && self.last_turn.elapsed() > Duration::from_millis(250) {
                self.turn(self.beyond.signum() as isize);
                self.beyond = 0.0;
            }
        }
        if moves.zoom != 1.0 {
            self.zoom(moves.zoom, self.pointer, true);
        }
        true
    }

    fn mouse(&mut self, code: u32, x: f64, y: f64, pressed: bool) {
        let step = if code & 1 == 1 { 1.0 } else { -1.0 };
        let (w, h) = self.window();
        match code & !28 {
            _ if self.panel.is_some() => {}
            // The steps the terminal makes out of two fingers; Cmd+wheel (16) is never made by them
            64 | 65 if code & 16 == 0 && self.trackpad.as_ref().is_some_and(Trackpad::scrolling) => {}
            64 | 65 if code & 16 != 0 => {
                // Cmd+wheel comes from ~/.wezterm.lua, without the place of the pointer
                self.zoom(1.1f64.powf(-step), None, false);
            }
            64 | 65 if code & 12 != 0 => drop(self.pan(step * w * WHEEL, 0.0, false)),
            64 | 65 => self.walk(step * h * WHEEL),
            0 | 2 => self.grab = pressed.then_some((x, y)),
            32 | 34 => {
                if let Some((from_x, from_y)) = self.grab.replace((x, y)) {
                    self.pan(from_x - x, from_y - y, true);
                }
            }
            _ => {}
        }
    }

    // ---- drawing

    fn load(&mut self, raster: Raster) -> Picture {
        let (picture, command) = self.shelf.load(raster);
        self.out += &command;
        picture
    }

    fn forget_tiles(&mut self, which: impl Fn(&Key) -> bool) {
        let (out, shown) = (&mut self.out, &mut self.shown);
        self.tiles.retain(|key, (tile, _)| {
            let gone = which(key);
            match tile {
                Tile::Loaded(picture) if gone => {
                    *out += &term::forget(picture.id);
                    shown.remove(&picture.id);
                }
                Tile::Ready(raster) if gone => drop(std::fs::remove_file(&raster.file)),
                _ => {}
            }
            !gone
        });
    }

    /// Command that shows a picture with its corner at window pixel (x, y), enlarged by `scale`, only in
    /// the cells it fills completely. `clip` is a range of pixels where it is allowed to be.
    fn place(&self, p: &Picture, (x, y): (f64, f64), scale: f64, clip: Option<(f64, f64, f64, f64)>, z: i32) -> Option<String> {
        let Size { cols, rows, cell } = self.ui.size;
        let (cw, ch) = (cell.0 as f64, cell.1 as f64);
        let (left, top, right, bottom) = clip.unwrap_or((f64::MIN, f64::MIN, f64::MAX, f64::MAX));
        // A cell belongs to the clip that contains its top left corner
        let first = |at: f64, clip: f64, cell: f64| ((at - 0.01).max(clip) / cell).ceil().max(0.0);
        let last = |end: f64, clip: f64, cell: f64, count: usize| ((end + 0.01) / cell).floor().min((clip / cell).ceil()).min(count as f64);
        let (c0, c1) = (first(x, left, cw), last(x + p.w * scale, right, cw, cols));
        let (r0, r1) = (first(y, top, ch), last(y + p.h * scale, bottom, ch, rows - 1));
        if c1 <= c0 || r1 <= r0 {
            return None;
        }
        let cut = |cell0: f64, cell1: f64, size: f64, at: f64, max: f64| {
            let from = ((cell0 * size - at) / scale).round().clamp(0.0, max - 1.0);
            (from as u32, ((cell1 - cell0) * size / scale).round().clamp(1.0, max - from) as u32)
        };
        let ((sx, sw), (sy, sh)) = (cut(c0, c1, cw, x, p.w), cut(r0, r1, ch, y, p.h));
        Some(term::place(p.id, (c0 as usize, r0 as usize), [sx, sy, sw, sh], ((c1 - c0) as usize, (r1 - r0) as usize), z))
    }

    /// Tiles for a zoom in the window of a view, plus `extra` around it, nearest to the middle first.
    fn visible(&self, page: usize, view: &View, zoom: f64, extra: i32) -> Vec<Key> {
        let (gx, gy) = grid(self.ui.size.cell);
        let ((w, h), (pw, ph)) = (self.window(), self.source.size(page));
        let tile = TILE as f64;
        let range = |center: f64, window: f64, start: f64, page: f64, cell: i32| {
            let count = ((page * zoom + cell as f64 - start) / tile).ceil() as i32;
            let (center, half) = (center * zoom - start, window / 2.0 * zoom / view.zoom);
            let first = ((center - half) / tile).floor() as i32 - extra;
            ((first.max(0), (((center + half) / tile).ceil() as i32 + extra).min(count)), center / tile - 0.5)
        };
        let ((x0, x1), mx) = range(view.x, w, gx, pw, self.ui.size.cell.0);
        let ((y0, y1), my) = range(view.y, h, gy, ph, self.ui.size.cell.1);
        let mut keys: Vec<Key> = (y0..y1).flat_map(|y| (x0..x1).map(move |x| Key { page, zoom: zoom.to_bits(), x, y })).collect();
        keys.sort_by(|a, b| {
            let far = |k: &Key| (k.x as f64 - mx).powi(2) + (k.y as f64 - my).powi(2);
            far(a).total_cmp(&far(b))
        });
        keys
    }

    /// Draws one frame. True if another one is needed right after.
    fn frame(&mut self) -> bool {
        let seconds = self.last_frame.elapsed().as_secs_f64().min(0.05);
        self.last_frame = Instant::now();
        self.frames += 1;
        let mut wanted: HashMap<u32, String> = HashMap::new();
        let mut more = false;
        let mut over = String::new();
        if let Some(mut panel) = self.panel.take() {
            over = self.ui.draw_panel(&mut panel);
            self.panel = Some(panel);
        } else if let Some(page) = self.current {
            let moving = self.now != self.goal && self.advance(seconds);
            let busy = moving || self.grab.is_some() || self.last_input.elapsed() < Duration::from_millis(80);
            more = self.draw_page(page, &mut wanted, busy) || moving;
        }
        let mut frame = std::mem::take(&mut self.out);
        for id in self.shown.keys().filter(|id| !wanted.contains_key(id)) {
            frame += &term::hide(*id);
        }
        for (id, command) in &wanted {
            if self.shown.get(id) != Some(command) {
                frame += command;
            }
        }
        self.shown = wanted;
        let zoom = self.goal.zoom / self.fit_zoom(self.current.unwrap_or(self.page));
        let pages = if self.count > 1 { format!("{}{} / {}  ", self.ui.theme.text.fore(), self.page + 1, self.count) } else { String::new() };
        let failed = if matches!(self.bases.get(&self.page), Some((Base::Failed, _))) { "  can't be drawn" } else { "" };
        let name = format!(" {pages}{}{}{failed}", self.ui.theme.soft.fore(), term::plain(&self.source.title(self.page), 200));
        let zoom = if self.goal.zoom > 0.0 { format!("{:.0}%", zoom * 100.0) } else { String::new() };
        let bar = self.ui.bar(&name, &zoom);
        if bar != self.bar {
            frame += &bar;
            self.bar = bar;
        }
        term::frame(&(frame + &over));
        more
    }

    fn draw_page(&mut self, page: usize, wanted: &mut HashMap<u32, String>, busy: bool) -> bool {
        let (view, zoom) = (self.now, self.goal.zoom);
        let (w, h) = self.window();
        // Whole pixels, so tiles are copied one to one
        let corner = ((view.x * view.zoom - w / 2.0).round(), (view.y * view.zoom - h / 2.0).round());
        let keys = self.visible(page, &view, zoom, 0);
        let settled = self.last_zoom.elapsed() > Duration::from_millis(90);

        // Hand over some of the finished tiles, those in the window first
        let mut allowed = if busy { 1 } else { 4 };
        let around = self.visible(page, &self.goal, zoom, 1);
        for key in keys.iter().chain(around.iter().filter(|_| !busy)) {
            if allowed == 0 {
                break;
            }
            if matches!(self.tiles.get(key), Some((Tile::Ready(_), _))) {
                let Some((Tile::Ready(raster), _)) = self.tiles.remove(key) else { break };
                let picture = self.load(raster);
                self.tiles.insert(*key, (Tile::Loaded(picture), self.frames));
                allowed -= 1;
            }
        }
        let mut more = allowed == 0;

        let grid = grid(self.ui.size.cell);
        let mut layer = |viewer: &mut Viewer, keys: &[Key], z: i32| {
            let mut complete = true;
            for key in keys {
                let scale = view.zoom / f64::from_bits(key.zoom);
                let start = |i: i32, g: f64, corner: f64| (g + (i * TILE) as f64) * scale - corner;
                let at = (start(key.x, grid.0, corner.0), start(key.y, grid.1, corner.1));
                let end = (start(key.x + 1, grid.0, corner.0), start(key.y + 1, grid.1, corner.1));
                let frames = viewer.frames;
                match viewer.tiles.get_mut(key) {
                    Some((Tile::Loaded(picture), used)) => {
                        *used = frames;
                        let picture = *picture;
                        let command = viewer.place(&picture, at, scale, Some((at.0, at.1, end.0, end.1)), z);
                        wanted.extend(command.map(|command| (picture.id, command)));
                    }
                    Some((Tile::Blank, _)) => {}
                    _ => complete = false,
                }
            }
            complete
        };
        let complete = layer(self, &keys, 3);
        if !complete || view.zoom < zoom * 0.99 {
            // Meanwhile: the tiles of the nearest zoom that has some, over the base
            let zooms: HashSet<u64> = self.tiles.iter().filter(|(k, t)| k.page == page && matches!(t.0, Tile::Loaded(_))).map(|(k, _)| k.zoom).collect();
            let far = |z: &f64| (z / view.zoom).log2().abs();
            let near = zooms.into_iter().map(f64::from_bits).filter(|z| *z != zoom && far(z) < 1.3);
            if let Some(near) = near.min_by(|a, b| far(a).total_cmp(&far(b))) {
                let keys = self.visible(page, &view, near, 0);
                layer(self, &keys, 2);
            }
        }
        self.load_base(page);
        if let Some((Base::Loaded(base), scale)) = self.bases.get(&page)
            && (!complete || view.zoom != zoom)
        {
            let (pw, ph) = self.source.size(page);
            let scale = view.zoom / scale;
            // The page is in the middle of its base
            let at = |page: f64, base: f64, corner: f64| (page * view.zoom - base * scale) / 2.0 - corner;
            let command = self.place(base, (at(pw, base.w, corner.0), at(ph, base.h, corner.1)), scale, None, 1);
            wanted.extend(command.map(|command| (base.id, command)));
        }

        // Ask for the missing tiles, then for the ones around, then for the pages nearby
        if !settled {
            return true;
        }
        let missing = around.iter().any(|k| !self.tiles.contains_key(k));
        if missing {
            for key in self.studio.drop_tiles() {
                self.tiles.remove(&key);
            }
            let inside = self.visible(page, &self.goal, zoom, 0);
            for keys in [inside, around] {
                let mut keys: Vec<Key> = keys.into_iter().filter(|k| !self.tiles.contains_key(k)).collect();
                keys.iter().for_each(|key| drop(self.tiles.insert(*key, (Tile::Asked, self.frames))));
                // Some rows for each thread
                keys.sort_by_key(|k| (k.y, k.x));
                let mut rows: Vec<Vec<Key>> = keys.chunk_by(|a, b| a.y == b.y).map(<[Key]>::to_vec).collect();
                let part = rows.len().div_ceil(WORKERS).max(1);
                let jobs: Vec<Job> = rows.chunks_mut(part).map(|rows| Job::Tiles { page, zoom, keys: rows.concat() }).collect();
                self.studio.add(jobs);
            }
        } else if complete && !busy && !more {
            for near in [page + 1, page.wrapping_sub(1)] {
                self.prepare(near);
                // Given to the terminal now, it will be there at once
                if self.load_base(near) {
                    more = true;
                    break;
                }
            }
            self.evict();
        }
        more || busy
    }

    /// Hands over the first picture of a page, if it is ready and still here.
    fn load_base(&mut self, page: usize) -> bool {
        match self.bases.remove(&page) {
            Some((Base::Ready(raster), scale)) => {
                let picture = self.load(raster);
                self.bases.insert(page, (Base::Loaded(picture), scale));
                true
            }
            other => {
                self.bases.extend(other.map(|base| (page, base)));
                false
            }
        }
    }

    /// Frees the tiles unused for longest.
    fn evict(&mut self) {
        let mut ages: Vec<u64> = self.tiles.values().filter(|t| matches!(t.0, Tile::Loaded(_))).map(|t| t.1).collect();
        if ages.len() > MAX_TILES {
            ages.sort();
            let oldest = ages[ages.len() - MAX_TILES * 3 / 4];
            let old: HashSet<Key> = self.tiles.iter().filter(|(_, t)| t.1 < oldest && matches!(t.0, Tile::Loaded(_))).map(|(k, _)| *k).collect();
            self.forget_tiles(|key| old.contains(key));
        }
    }
}
