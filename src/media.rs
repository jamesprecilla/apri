//! Audio and video, played by AVFoundation, which also keeps them together. We ask for the frame of this
//! moment already as small as needed, and give it to the terminal; the next one waits until it is drawn.
use crate::mac::{self, Album, Canvas, Matrix, Rect, Size as Pixels, class, framework, function};
use crate::pages::color;
use crate::shelf::{Picture, Shelf, save};
use crate::term::{self, Input, Size, Term, plain, width};
use crate::ui::{Panel, Ui};
use objc2::encode::{Encode, Encoding, RefEncode};
use objc2::msg_send;
use objc2::rc::{Allocated, Retained, autoreleasepool};
use objc2::runtime::AnyObject;
use std::ffi::c_void;
use std::path::Path;
use std::sync::atomic::Ordering;
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

type Object = Retained<AnyObject>;

const HELP: [(&str, &str); 9] = [
    ("space", "pause, play"),
    ("j ; · left, right", "5 seconds back, forward"),
    ("J : ", "1 minute back, forward"),
    ("k l · down, up", "volume"),
    ("m", "mute"),
    ("− +", "slower, faster"),
    (", .", "one frame back, forward"),
    ("0 … 9", "go to 0% … 90%"),
    ("mouse", "click on the line to go there"),
];

#[repr(C)]
#[derive(Clone, Copy, Debug)]
struct Time {
    value: i64,
    scale: i32,
    flags: u32,
    epoch: i64,
}

unsafe impl Encode for Time {
    const ENCODING: Encoding = Encoding::Struct("?", &[i64::ENCODING, i32::ENCODING, u32::ENCODING, i64::ENCODING]);
}

unsafe impl RefEncode for Time {
    const ENCODING_REF: Encoding = Encoding::Pointer(&Time::ENCODING);
}

impl Time {
    fn new(seconds: f64) -> Time {
        Time { value: (seconds.max(0.0) * 60000.0).round() as i64, scale: 60000, flags: 1, epoch: 0 }
    }

    fn seconds(self) -> Option<f64> {
        (self.flags & 0x1d == 1 && self.scale > 0).then(|| self.value as f64 / self.scale as f64)
    }
}

/// Only its name matters, to say what the pointer is.
#[repr(C)]
struct CVBuffer([u8; 0]);

unsafe impl RefEncode for CVBuffer {
    const ENCODING_REF: Encoding = Encoding::Pointer(&Encoding::Struct("__CVBuffer", &[]));
}

type Ask<T> = unsafe extern "C" fn(*const CVBuffer) -> T;

/// How to get to the pixels of a frame.
struct Buffers {
    lock: unsafe extern "C" fn(*const CVBuffer, u64) -> i32,
    unlock: unsafe extern "C" fn(*const CVBuffer, u64) -> i32,
    start: Ask<*const u8>,
    row: Ask<usize>,
    width: Ask<usize>,
    height: Ask<usize>,
    release: Ask<()>,
}

struct Player {
    player: Object,
    item: Object,
    output: Option<Object>,
    buffers: Option<Buffers>,
    /// Size of the video as it has to be seen.
    size: Option<(f64, f64)>,
    fps: f64,
    length: f64,
}

/// Seconds since the computer started, the clock of AVFoundation.
fn clock() -> f64 {
    unsafe extern "C" {
        fn clock_gettime_nsec_np(clock: u32) -> u64;
    }
    unsafe { clock_gettime_nsec_np(8) as f64 / 1e9 }
}

fn list(array: &Option<Object>) -> Vec<Object> {
    let Some(array) = array else { return vec![] };
    let count: usize = unsafe { msg_send![array, count] };
    (0..count).map(|i| unsafe { msg_send![array, objectAtIndex: i] }).collect()
}

fn text(string: Option<Object>) -> Option<String> {
    let bytes: *const std::ffi::c_char = unsafe { msg_send![&*string?, UTF8String] };
    (!bytes.is_null()).then(|| unsafe { std::ffi::CStr::from_ptr(bytes) }.to_string_lossy().into_owned())
}

struct Tags {
    title: Option<String>,
    artist: Option<String>,
    album: Option<String>,
    cover: Option<Vec<u8>>,
}

impl Player {
    fn open(path: &Path) -> Result<(Player, Tags), String> {
        framework("AVFoundation")?;
        let url = mac::url(path).ok_or("bad path")?;
        unsafe {
            let asset: Option<Object> = msg_send![class("AVURLAsset")?, assetWithURL: url.object()];
            let asset = asset.ok_or("macOS can't open this file")?;
            let tracks = |kind: &str| -> Vec<Object> { list(&msg_send![&asset, tracksWithMediaType: mac::string(kind).object()]) };
            let (video, audio) = (tracks("vide"), tracks("soun"));
            if video.is_empty() && audio.is_empty() {
                return Err("macOS can't play this format".into());
            }
            let item: Option<Object> = msg_send![class("AVPlayerItem")?, playerItemWithAsset: &*asset];
            let item = item.ok_or("macOS can't play this file")?;
            let (mut size, mut fps, mut buffers) = (None, 30.0, None);
            if let Some(track) = video.first() {
                let natural: Pixels = msg_send![track, naturalSize];
                let turn: Matrix = msg_send![track, preferredTransform];
                let rate: f32 = msg_send![track, nominalFrameRate];
                fps = if rate > 1.0 { rate as f64 } else { 30.0 };
                let (w, h) = (natural.w * turn.a.abs() + natural.h * turn.c.abs(), natural.w * turn.b.abs() + natural.h * turn.d.abs());
                size = (w >= 1.0 && h >= 1.0).then_some((w, h));
                if turn.a != 1.0 || turn.d != 1.0 {
                    // Filmed with the phone on its side: this turns the frames
                    let composition: Option<Object> = msg_send![class("AVMutableVideoComposition")?, videoCompositionWithPropertiesOfAsset: &*asset];
                    let _: () = msg_send![&item, setVideoComposition: composition.as_deref()];
                }
                buffers = Some(Buffers {
                    lock: function("CVPixelBufferLockBaseAddress")?,
                    unlock: function("CVPixelBufferUnlockBaseAddress")?,
                    start: function("CVPixelBufferGetBaseAddress")?,
                    row: function("CVPixelBufferGetBytesPerRow")?,
                    width: function("CVPixelBufferGetWidth")?,
                    height: function("CVPixelBufferGetHeight")?,
                    release: function("CVPixelBufferRelease")?,
                });
            }
            let player: Option<Object> = msg_send![class("AVPlayer")?, playerWithPlayerItem: &*item];
            let player = player.ok_or("macOS can't play this file")?;
            let length: Time = msg_send![&asset, duration];
            let mut tags = Tags { title: None, artist: None, album: None, cover: None };
            if video.is_empty() {
                for tag in list(&msg_send![&asset, commonMetadata]) {
                    let value = || text(msg_send![&tag, stringValue]).filter(|t| !t.trim().is_empty());
                    match text(msg_send![&tag, commonKey]).as_deref() {
                        Some("title") => tags.title = value(),
                        Some("artist") => tags.artist = value(),
                        Some("albumName") => tags.album = value(),
                        Some("artwork") => {
                            let data: Option<Object> = msg_send![&tag, dataValue];
                            if let Some(data) = data {
                                let (start, len): (*const c_void, usize) = (msg_send![&data, bytes], msg_send![&data, length]);
                                if !start.is_null() {
                                    tags.cover = Some(std::slice::from_raw_parts(start.cast(), len).to_vec());
                                }
                            }
                        }
                        _ => {}
                    }
                }
            }
            Ok((Player { player, item, output: None, buffers, size, fps, length: length.seconds().unwrap_or(0.0) }, tags))
        }
    }

    /// Asks for frames of this size from now on.
    fn frames_of(&mut self, w: usize, h: usize) -> Result<(), String> {
        unsafe {
            let number = |v: usize| -> Result<Object, String> { Ok(msg_send![class("NSNumber")?, numberWithInteger: v as isize]) };
            let settings: Object = msg_send![class("NSMutableDictionary")?, dictionary];
            for (key, value) in [("PixelFormatType", 0x4247_5241), ("Width", w), ("Height", h)] {
                let _: () = msg_send![&settings, setObject: &*number(value)?, forKey: mac::string(key).object()];
            }
            let output: Allocated<AnyObject> = msg_send![class("AVPlayerItemVideoOutput")?, alloc];
            let output: Option<Object> = msg_send![output, initWithPixelBufferAttributes: &*settings];
            let output = output.ok_or("macOS can't show this video")?;
            let _: () = msg_send![&self.item, addOutput: &*output];
            if let Some(old) = self.output.replace(output) {
                let _: () = msg_send![&self.item, removeOutput: &*old];
            }
            Ok(())
        }
    }

    /// The frame of this moment as RGBA, if it isn't the one of the last time.
    fn frame(&self) -> Option<(Vec<u8>, usize, usize)> {
        let (output, b) = (self.output.as_ref()?, self.buffers.as_ref()?);
        unsafe {
            let now: Time = msg_send![output, itemTimeForHostTime: clock()];
            let new: bool = msg_send![output, hasNewPixelBufferForItemTime: now];
            if !new {
                return None;
            }
            let buffer: *mut CVBuffer = msg_send![output, copyPixelBufferForItemTime: now, itemTimeForDisplay: std::ptr::null_mut::<Time>()];
            if buffer.is_null() {
                return None;
            }
            (b.lock)(buffer, 1);
            let (start, row, w, h) = ((b.start)(buffer), (b.row)(buffer), (b.width)(buffer), (b.height)(buffer));
            let mut pixels = vec![0u8; w * h * 4];
            for (y, to) in pixels.chunks_exact_mut(w * 4).enumerate() {
                let from = std::slice::from_raw_parts(start.add(y * row), w * 4);
                for (to, from) in to.as_chunks_mut::<4>().0.iter_mut().zip(from.as_chunks::<4>().0) {
                    *to = [from[2], from[1], from[0], 255];
                }
            }
            (b.unlock)(buffer, 1);
            (b.release)(buffer);
            Some((pixels, w, h))
        }
    }

    fn at(&self) -> f64 {
        let now: Time = unsafe { msg_send![&self.player, currentTime] };
        now.seconds().unwrap_or(0.0)
    }

    fn seek(&self, to: f64) {
        let to = Time::new(to.clamp(0.0, (self.length - 0.05).max(0.0)));
        // Exact, or the frame before would come back
        let _: () = unsafe { msg_send![&self.player, seekToTime: to, toleranceBefore: Time::new(0.0), toleranceAfter: Time::new(0.0)] };
    }

    fn play(&self, speed: f32) {
        let _: () = unsafe { msg_send![&self.player, setRate: speed] };
    }

    fn volume(&self, volume: f32) {
        let _: () = unsafe { msg_send![&self.player, setVolume: volume] };
    }

    fn step(&self, frames: isize) {
        let _: () = unsafe { msg_send![&self.item, stepByCount: frames] };
    }

    fn error(&self) -> Option<String> {
        unsafe {
            let status: isize = msg_send![&self.item, status];
            let error: Option<Object> = msg_send![&self.item, error];
            (status == 2).then(|| error.and_then(|e| text(msg_send![&e, localizedDescription])).unwrap_or("macOS can't play this file".into()))
        }
    }
}

const PEAKS: usize = 1200;

/// Reads all the audio, much faster than it is played, and notes how loud each part is.
fn peaks(path: &Path, out: &Mutex<Vec<f32>>) -> Result<(), String> {
    #[repr(C)]
    #[derive(Default)]
    struct Format {
        rate: f64,
        kind: u32,
        flags: u32,
        packet: u32,
        frames: u32,
        frame: u32,
        channels: u32,
        bits: u32,
        zero: u32,
    }
    #[repr(C)]
    struct List {
        count: u32,
        // The buffers after the count start at a multiple of 8
        gap: u32,
        channels: u32,
        size: u32,
        data: *mut c_void,
    }
    type File = *mut c_void;
    framework("AudioToolbox")?;
    let url = mac::url(path).ok_or("bad path")?;
    let fail = |code: i32| if code == 0 { Ok(()) } else { Err(format!("error {code}")) };
    unsafe {
        let open: unsafe extern "C" fn(*const AnyObject, *mut File) -> i32 = function("ExtAudioFileOpenURL")?;
        let get: unsafe extern "C" fn(File, u32, *mut u32, *mut c_void) -> i32 = function("ExtAudioFileGetProperty")?;
        let set: unsafe extern "C" fn(File, u32, u32, *const c_void) -> i32 = function("ExtAudioFileSetProperty")?;
        let read: unsafe extern "C" fn(File, *mut u32, *mut List) -> i32 = function("ExtAudioFileRead")?;
        let close: unsafe extern "C" fn(File) -> i32 = function("ExtAudioFileDispose")?;
        let mut file: File = std::ptr::null_mut();
        fail(open(url.object(), &mut file))?;
        let mut own = Format::default();
        let mut size = size_of::<Format>() as u32;
        let mut total = 0i64;
        let result = fail(get(file, u32::from_be_bytes(*b"ffmt"), &mut size, (&raw mut own).cast()))
            .and_then(|_| fail(get(file, u32::from_be_bytes(*b"#frm"), &mut 8, (&raw mut total).cast())))
            .and_then(|_| {
                let mono =
                    Format { rate: own.rate, kind: u32::from_be_bytes(*b"lpcm"), flags: 9, packet: 4, frames: 1, frame: 4, channels: 1, bits: 32, zero: 0 };
                fail(set(file, u32::from_be_bytes(*b"cfmt"), size, (&raw const mono).cast()))
            });
        if result.is_ok() && total > 0 {
            let mut samples = vec![0f32; 1 << 16];
            let mut at = 0u64;
            loop {
                let mut count = samples.len() as u32;
                let mut list = List { count: 1, gap: 0, channels: 1, size: count * 4, data: samples.as_mut_ptr().cast() };
                if read(file, &mut count, &mut list) != 0 || count == 0 || term::STOP.load(Ordering::Relaxed) {
                    break;
                }
                let mut out = out.lock().unwrap();
                for (i, sample) in samples[..count as usize].iter().enumerate() {
                    let bucket = ((at + i as u64) * PEAKS as u64 / total as u64).min(PEAKS as u64 - 1) as usize;
                    out[bucket] = out[bucket].max(sample.abs());
                }
                at += count as u64;
            }
        }
        close(file);
        result
    }
}

fn clock_text(seconds: f64) -> String {
    let s = seconds.max(0.0) as u64;
    if s >= 3600 { format!("{}:{:02}:{:02}", s / 3600, s / 60 % 60, s % 60) } else { format!("{}:{:02}", s / 60, s % 60) }
}

#[derive(PartialEq)]
pub enum End {
    Closed,
    /// It has been played to the end, or the next was asked for.
    Next,
}

struct View {
    player: Player,
    tags: Tags,
    name: String,
    shelf: Shelf,
    ui: Ui,
    panel: Option<Panel>,
    playing: bool,
    speed: f32,
    volume: f32,
    muted: bool,
    picture: Option<Picture>,
    /// Pixels of a frame the terminal seems able to follow, and the least that was too many.
    budget: f64,
    too_many: f64,
    asked: (usize, usize),
    /// How long the terminal takes for a frame, in seconds.
    delay: f64,
    changed: Instant,
    peaks: Arc<Mutex<Vec<f32>>>,
    /// What is on the screen now.
    bar: String,
    wave: String,
    /// The place asked for, until the player gets there.
    target: Option<(f64, Instant)>,
    /// First column and width of the line of time.
    line: (usize, usize),
}

pub fn run(term: &Term, path: &Path, muted: bool, more: bool) -> Result<End, String> {
    let (player, tags) = Player::open(path)?;
    if player.size.is_some() && !term.graphics {
        return Err("this terminal can't show pictures; in WezTerm set config.enable_kitty_graphics = true".into());
    }
    let peaks_ = Arc::new(Mutex::new(vec![0f32; PEAKS]));
    if player.size.is_none() {
        let (path, out) = (path.to_path_buf(), peaks_.clone());
        std::thread::spawn(move || peaks(&path, &out));
    }
    let mut view = View {
        name: crate::sources::name(path),
        player,
        tags,
        shelf: Shelf::new()?,
        ui: Ui::new(term, String::new()),
        panel: None,
        playing: true,
        speed: 1.0,
        volume: 1.0,
        muted,
        picture: None,
        budget: 0.5e6,
        too_many: f64::MAX,
        asked: (0, 0),
        delay: 0.0,
        changed: Instant::now(),
        peaks: peaks_,
        bar: String::new(),
        wave: String::new(),
        target: None,
        line: (0, 1),
    };
    term::write(&(term::title(&view.name) + "\x1b[2J"));
    view.set_volume(0.0);
    view.player.play(1.0);
    let end = view.run(more);
    view.player.play(0.0);
    if let Some(picture) = view.picture {
        term::write(&term::forget(picture.id));
    }
    end
}

impl View {
    fn run(&mut self, more: bool) -> Result<End, String> {
        let mut input = vec![];
        let (mut waiting, mut sent) = (false, Instant::now());
        let mut drawn = Instant::now() - Duration::from_secs(1);
        let mut dirty = true;
        while !term::STOP.load(Ordering::Relaxed) {
            autoreleasepool(|_| mac::pump());
            if let Some(error) = self.player.error() {
                return Err(error);
            }
            let size = Term::size();
            if size != self.ui.size {
                self.ui.size = size;
                self.bar.clear();
                self.wave.clear();
                self.asked = (0, 0);
                term::write("\x1b[2J");
                dirty = true;
            }
            let ended = self.player.length > 0.0 && self.target.is_none() && self.player.at() >= self.player.length - 0.06;
            if ended && self.playing {
                self.playing = false;
                dirty = true;
                if more {
                    return Ok(End::Next);
                }
            }
            if !waiting || sent.elapsed() > Duration::from_millis(500) {
                let mut out = String::new();
                if self.player.size.is_some() {
                    out += &autoreleasepool(|_| self.video())?;
                } else if dirty || drawn.elapsed() > Duration::from_millis(100) {
                    let audio = self.audio();
                    if audio != self.wave {
                        out += &audio;
                        self.wave = audio;
                    }
                }
                if dirty || drawn.elapsed() > Duration::from_millis(100) {
                    let bar = self.draw_bar();
                    if bar != self.bar {
                        out += &bar;
                        self.bar = bar;
                    }
                    if let Some(mut panel) = self.panel.take() {
                        out += &self.ui.draw_panel(&mut panel);
                        self.panel = Some(panel);
                    }
                    drawn = Instant::now();
                    dirty = false;
                }
                if !out.is_empty() {
                    term::frame(&out);
                    (waiting, sent) = (true, Instant::now());
                }
            }
            let moving = self.playing || self.target.is_some() || self.asked == (0, 0) || self.changed.elapsed() < Duration::from_millis(600);
            let pause = match () {
                _ if !input.is_empty() => 40,
                _ if moving && self.player.size.is_some() => 4,
                _ if moving => 25,
                _ => 250,
            };
            if !term::wait(&[0], Some(Duration::from_millis(pause)))[0] {
                if input == [0x1b] {
                    input.clear();
                    if self.panel.is_none() {
                        return Ok(End::Closed);
                    }
                    self.uncover();
                    dirty = true;
                }
                continue;
            }
            let Some(bytes) = term::read(0) else { return Ok(End::Closed) };
            input.extend(bytes);
            for event in term::parse(&mut input) {
                match event {
                    Input::Answer => {
                        waiting = false;
                        self.shelf.answered();
                        self.delay = self.delay * 0.8 + sent.elapsed().as_secs_f64() * 0.2;
                    }
                    Input::Focus(_) => {}
                    Input::Mouse(code, ..) if code & 35 == 35 => {}
                    event => {
                        dirty = true;
                        self.changed = Instant::now();
                        match self.input(event, more) {
                            Some(end) => return Ok(end),
                            None => continue,
                        }
                    }
                }
            }
        }
        Ok(End::Closed)
    }

    fn uncover(&mut self) {
        self.panel = None;
        self.bar.clear();
        self.wave.clear();
        self.asked = (0, 0);
        term::write("\x1b[2J");
    }

    fn seek(&mut self, to: f64) {
        let to = to.clamp(0.0, self.player.length);
        self.player.seek(to);
        self.target = Some((to, Instant::now()));
    }

    /// Where we are, or where we are going.
    fn now(&mut self) -> f64 {
        let at = self.player.at();
        if let Some((to, since)) = self.target {
            if (at - to).abs() < 0.3 || since.elapsed() > Duration::from_secs(2) {
                self.target = None;
            } else {
                return to;
            }
        }
        at
    }

    fn input(&mut self, event: Input, more: bool) -> Option<End> {
        if self.panel.is_some() {
            if !matches!(event, Input::Mouse(..)) {
                self.uncover();
            }
            return None;
        }
        let now = self.now();
        match event {
            Input::Key('q') => return Some(End::Closed),
            Input::Key(' ' | 'p') | Input::Enter => {
                self.playing = !self.playing;
                if self.playing && now >= self.player.length - 0.1 {
                    self.seek(0.0);
                }
                self.player.play(if self.playing { self.speed } else { 0.0 });
            }
            Input::Key('j') | Input::Left => self.seek(now - 5.0),
            Input::Key(';') | Input::Right => self.seek(now + 5.0),
            Input::Key('J') | Input::PageUp => self.seek(now - 60.0),
            Input::Key(':') | Input::PageDown => self.seek(now + 60.0),
            Input::Key('k') | Input::Down | Input::Mouse(65, ..) => self.set_volume(-0.05),
            Input::Key('l') | Input::Up | Input::Mouse(64, ..) => self.set_volume(0.05),
            Input::Key('m') => {
                self.muted = !self.muted;
                self.set_volume(0.0);
            }
            Input::Key('-' | '+' | '=') => {
                let step = if event == Input::Key('-') { -0.25 } else { 0.25 };
                self.speed = (self.speed + step).clamp(0.25, 3.0);
                if self.playing {
                    self.player.play(self.speed);
                }
            }
            Input::Key(',' | '.') => {
                self.playing = false;
                self.player.play(0.0);
                self.player.step(if event == Input::Key(',') { -1 } else { 1 });
            }
            Input::Key(digit @ '0'..='9') => self.seek(self.player.length * (digit as u8 - b'0') as f64 / 10.0),
            Input::Home => self.seek(0.0),
            Input::Tab | Input::Key('n') if more => return Some(End::Next),
            Input::Key('?') => {
                let next = [("tab", "next file"), ("q · esc", "close")];
                self.panel = Some(Panel::commands(HELP.iter().chain(&next)));
                if let Some(picture) = self.picture.take() {
                    term::write(&term::forget(picture.id));
                }
            }
            Input::Mouse(0 | 32, x, y, true) => {
                let Size { rows, cell, .. } = self.ui.size;
                let (col, row) = (x / cell.0 as f64, (y / cell.1 as f64) as usize);
                let (start, wide) =
                    if self.player.size.is_none() && row + 1 < rows { (0.0, self.ui.size.cols as f64) } else { (self.line.0 as f64, self.line.1 as f64) };
                if row + 1 == rows || self.player.size.is_none() {
                    self.seek(((col - start) / wide).clamp(0.0, 1.0) * self.player.length);
                }
            }
            _ => {}
        }
        None
    }

    fn set_volume(&mut self, change: f32) {
        self.volume = (self.volume + change).clamp(0.0, 1.0);
        if change != 0.0 {
            self.muted = false;
        }
        self.player.volume(if self.muted { 0.0 } else { self.volume });
    }

    // ---- drawing

    /// The next frame, if there is one.
    fn video(&mut self) -> Result<String, String> {
        let Some((vw, vh)) = self.player.size.filter(|_| self.panel.is_none()) else { return Ok(String::new()) };
        let Size { cols, rows, cell } = self.ui.size;
        let (cw, ch) = (cell.0 as f64, cell.1 as f64);
        let scale = (cols as f64 * cw / vw).min((rows - 1) as f64 * ch / vh);
        let wide = ((vw * scale / cw).round() as usize).clamp(1, cols);
        let tall = ((vh * scale / ch).round() as usize).clamp(1, rows - 1);

        // As sharp as the terminal can follow
        let interval = 1.0 / self.player.fps.min(60.0);
        let steady = self.changed.elapsed() > Duration::from_millis(1500) && self.playing;
        if steady && self.delay > interval * 1.1 && self.budget > 0.12e6 {
            self.too_many = self.budget;
            self.budget *= 0.75;
            self.changed = Instant::now();
        } else if steady && self.delay < interval * 0.6 && self.budget * 1.3 < self.too_many {
            self.budget *= 1.3;
            self.changed = Instant::now();
        }
        let part = (self.budget / (vw * vh)).sqrt().min(1.0).min(scale);
        let even = |v: f64| ((v * part / 2.0).round() as usize * 2).max(2);
        let size = (even(vw), even(vh));
        if size != self.asked {
            self.player.frames_of(size.0, size.1)?;
            self.asked = size;
        }
        let Some((pixels, w, h)) = self.player.frame() else { return Ok(String::new()) };
        let Some(raster) = save(&self.shelf.folder, &pixels, w, h) else { return Ok(String::new()) };
        let (picture, mut out) = self.shelf.load(raster);
        let corner = ((cols - wide) / 2, (rows - 1 - tall) / 2);
        out += &term::place(picture.id, corner, [0, 0, w as u32, h as u32], (wide, tall), 1);
        if let Some(old) = self.picture.replace(picture) {
            out += &term::forget(old.id);
        }
        Ok(out)
    }

    /// Name, cover and the shape of the sound.
    fn audio(&mut self) -> String {
        if self.panel.is_some() {
            return String::new();
        }
        let t = self.ui.theme;
        let Size { cols, rows, cell } = self.ui.size;
        let half = ((rows - 1) / 6).clamp(1, 8);
        let middle = (rows - 1) * 3 / 5;
        let mut out = String::from("\x1b[0m");

        let head = middle.saturating_sub(half + 1);
        let tall = head.saturating_sub(2).min(16);
        let wide = (tall as f64 * cell.1 as f64 / cell.0 as f64).round() as usize;
        let mut left = 2;
        if self.ui.graphics
            && tall >= 4
            && wide + 20 < cols
            && let Some(data) = &self.tags.cover
        {
            if self.picture.is_none() {
                let (w, h) = (wide * cell.0 as usize, tall * cell.1 as usize);
                let raster = Album::read(data).and_then(|a| a.image(0, w.max(h) as f64)).and_then(|image| {
                    let canvas = Canvas::new(w, h, color(t.back));
                    let (iw, ih) = image.size();
                    let scale = (w as f64 / iw).min(h as f64 / ih);
                    let (iw, ih) = (iw * scale, ih * scale);
                    canvas.image(&image, Rect { x: (w as f64 - iw) / 2.0, y: 0.0, w: iw, h: ih });
                    save(&self.shelf.folder, &canvas.pixels, w, h)
                });
                if let Some(raster) = raster {
                    let (picture, command) = self.shelf.load(raster);
                    out += &command;
                    self.picture = Some(picture);
                }
            }
            if let Some(picture) = &self.picture {
                out += &term::place(picture.id, (2, 1), [0, 0, picture.w as u32, picture.h as u32], (wide, tall), 1);
                left = wide + 4;
            }
        }
        let title = self.tags.title.as_ref().unwrap_or(&self.name);
        let lines = [Some((title, t.text, "\x1b[1m")), self.tags.artist.as_ref().map(|a| (a, t.blue, "")), self.tags.album.as_ref().map(|a| (a, t.soft, ""))];
        for (i, (text, color, style)) in lines.into_iter().flatten().enumerate() {
            if i + 1 < head.max(2) {
                out += &format!("\x1b[{};{}H\x1b[0m{style}{}{}\x1b[K", i + 2, left + 1, color.fore(), plain(text, cols.saturating_sub(left)));
            }
        }

        // Heights in eighths of a row, the same up and down
        let now = self.now();
        let peaks = self.peaks.lock().unwrap();
        let loudest = peaks.iter().copied().fold(0.05, f32::max);
        let eighths: Vec<usize> = (0..cols)
            .map(|col| {
                let (a, b) = (col * PEAKS / cols, ((col + 1) * PEAKS / cols).max(col * PEAKS / cols + 1));
                let peak = peaks[a..b.min(PEAKS)].iter().copied().fold(0.0, f32::max) / loudest;
                ((peak * (half * 8) as f32) as usize).max(1)
            })
            .collect();
        drop(peaks);
        let played = (now / self.player.length.max(0.001) * cols as f64) as usize;
        const BLOCKS: [char; 9] = [' ', '▁', '▂', '▃', '▄', '▅', '▆', '▇', '█'];
        for row in 0..half * 2 {
            let y = (middle + row).saturating_sub(half);
            if y + 1 >= rows {
                break;
            }
            out += &format!("\x1b[{};1H", y + 1);
            let mut last = None;
            for (col, tall) in eighths.iter().enumerate() {
                let color = if col <= played { t.blue } else { t.soft };
                let up = row < half;
                let from = if up { half - 1 - row } else { row - half } * 8;
                let fill = tall.saturating_sub(from).min(8);
                // Below the middle a block hangs from the top: its opposite, with the colors swapped
                let normal = up || fill == 0;
                if last != Some((color, normal)) {
                    out += &if normal { format!("\x1b[0m{}", color.fore()) } else { format!("\x1b[0m{}{}", t.back.fore(), color.back()) };
                    last = Some((color, normal));
                }
                out.push(BLOCKS[if normal { fill } else { 8 - fill }]);
            }
        }
        out + "\x1b[0m"
    }

    fn draw_bar(&mut self) -> String {
        let t = self.ui.theme;
        let (now, length) = (self.now(), self.player.length);
        let sign = if self.playing { "▶" } else { "‖" };
        let mut right = String::new();
        if self.speed != 1.0 {
            right += &format!("{}x  ", self.speed);
        }
        right += &if self.muted { "mute".into() } else { format!("vol {:.0}%", self.volume * 100.0) };
        let (start, end) = (format!(" {sign} {} ", clock_text(now)), format!(" {} ", clock_text(length)));
        let room = self.ui.size.cols.saturating_sub(width(&start) + width(&end) + width(&right) + 14);
        let done = if length > 0.0 { ((now / length * room as f64) as usize).min(room) } else { 0 };
        self.line = (width(&start), room.max(1));
        let left = format!("{}{start}{}{}{}{}{}{end}", t.text.fore(), t.blue.fore(), "━".repeat(done), t.soft.fore(), "─".repeat(room - done), t.text.fore());
        self.ui.bar(&left, &right)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn times() {
        assert_eq!((clock_text(65.9), clock_text(3661.0)), ("1:05".into(), "1:01:01".into()));
        assert_eq!(Time::new(1.5).seconds(), Some(1.5));
        assert_eq!(Time { value: 0, scale: 0, flags: 17, epoch: 0 }.seconds(), None);
    }
}
