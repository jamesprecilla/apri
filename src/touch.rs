//! The trackpad. The terminal passes on neither the pinch nor the exact movement of two fingers (only
//! wheel steps), so both come from macOS, already with its direction, speed and inertia.
//! WezTerm needs the Accessibility permission; without it `open` gives None.
use std::ffi::c_void;
use std::io::Write;
use std::os::unix::net::UnixStream;
use std::ptr::{null, null_mut};
use std::sync::Mutex;
use std::sync::atomic::{AtomicPtr, Ordering};
use std::time::Instant;

type Ref = *mut c_void;

#[repr(C)]
#[derive(Clone, Copy, PartialEq)]
struct Point {
    x: f64,
    y: f64,
}

#[link(name = "ApplicationServices", kind = "framework")]
unsafe extern "C" {
    fn CGEventTapCreate(tap: u32, place: u32, options: u32, mask: u64, callback: extern "C" fn(Ref, u32, Ref, Ref) -> Ref, info: Ref) -> Ref;
    fn CGEventTapEnable(tap: Ref, on: bool);
    fn CGEventCreate(source: *const c_void) -> Ref;
    fn CGEventGetLocation(event: Ref) -> Point;
    fn CGEventGetDoubleValueField(event: Ref, field: u32) -> f64;
    fn CGGetDisplaysWithPoint(at: Point, max: u32, displays: *mut u32, count: *mut u32) -> i32;
    fn CGDisplayCopyDisplayMode(display: u32) -> Ref;
    fn CGDisplayModeGetPixelWidth(mode: Ref) -> usize;
    fn CGDisplayModeGetWidth(mode: Ref) -> usize;
    fn CGDisplayModeRelease(mode: Ref);
}

#[link(name = "CoreFoundation", kind = "framework")]
unsafe extern "C" {
    fn CFMachPortCreateRunLoopSource(allocator: *const c_void, port: Ref, order: isize) -> Ref;
    fn CFRunLoopGetCurrent() -> Ref;
    fn CFRunLoopAddSource(run_loop: Ref, source: Ref, mode: *const c_void);
    fn CFRunLoopRun();
    fn CFRelease(object: *const c_void);
    static kCFRunLoopCommonModes: *const c_void;
}

// Kinds of event
const SCROLL: u32 = 22;
const GESTURE: u32 = 29;
// Fields of an event
const TARGET: u32 = 40; // process that gets it
const SMOOTH: u32 = 88; // 1 = trackpad, 0 = wheel with steps
const DOWN: u32 = 96;
const RIGHT: u32 = 97;
const SCROLL_PHASE: u32 = 99;
const KIND: u32 = 110; // of gesture
const PINCH: f64 = 8.0;
const AMOUNT: u32 = 113;
const PHASE: u32 = 132;
const BEGAN: f64 = 1.0;
const ENDED: f64 = 4.0; // or more: cancelled

/// What the fingers have done since the last time.
#[derive(Clone, Copy)]
pub struct Moves {
    /// Pixels the drawing has to move.
    pub pan: (f64, f64),
    /// How much bigger it has to be.
    pub zoom: f64,
    /// The fingers of a pinch have left the trackpad.
    pub released: bool,
}

const STILL: Moves = Moves { pan: (0.0, 0.0), zoom: 1.0, released: false };

struct State {
    moves: Moves,
    /// Where the pointer is when it is over our pane.
    here: Option<Point>,
    /// Pixels per point of the screen.
    density: f64,
    last_scroll: Option<Instant>,
}

struct Shared {
    state: Mutex<State>,
    tap: AtomicPtr<c_void>,
    wake: UnixStream,
    terminal: Option<f64>,
}

impl Shared {
    fn new(wake: UnixStream, terminal: Option<f64>) -> Shared {
        let state = State { moves: STILL, here: None, density: 0.0, last_scroll: None };
        Shared { state: Mutex::new(state), tap: AtomicPtr::new(null_mut()), wake, terminal }
    }
}

pub struct Trackpad {
    shared: &'static Shared,
    pub pipe: UnixStream,
}

extern "C" fn event(_: Ref, kind: u32, event: Ref, info: Ref) -> Ref {
    let shared = unsafe { &*(info as *const Shared) };
    let field = |field: u32| unsafe { CGEventGetDoubleValueField(event, field) };
    let mut state = shared.state.lock().unwrap();
    if kind != SCROLL && kind != GESTURE {
        // Turned off: by us, or by macOS because an answer was late
        if state.here.is_some() {
            unsafe { CGEventTapEnable(shared.tap.load(Ordering::Relaxed), true) };
        }
        return event;
    }
    let (scroll, pinch) = (kind == SCROLL && field(SMOOTH) != 0.0, kind == GESTURE && field(KIND) == PINCH);
    if !scroll && !pinch {
        return event;
    }
    if scroll {
        state.last_scroll = Some(Instant::now());
    }
    let at = unsafe { CGEventGetLocation(event) };
    let ours = state.here.is_some_and(|here| (here.x - at.x).abs().max((here.y - at.y).abs()) < 2.0);
    if !ours || shared.terminal.is_some_and(|pid| pid != field(TARGET)) {
        return event;
    }
    if scroll {
        if state.density == 0.0 || field(SCROLL_PHASE) == BEGAN {
            state.density = density(at);
        }
        state.moves.pan.0 += field(RIGHT) * state.density;
        state.moves.pan.1 += field(DOWN) * state.density;
    } else {
        state.moves.zoom *= (1.0 + field(AMOUNT)).max(0.1);
        state.moves.released = field(PHASE) >= ENDED;
    }
    drop(state);
    let _ = (&shared.wake).write_all(b".");
    event
}

fn density(at: Point) -> f64 {
    let (mut display, mut count) = (0, 0);
    unsafe {
        CGGetDisplaysWithPoint(at, 1, &mut display, &mut count);
        let mode = CGDisplayCopyDisplayMode(display);
        if mode.is_null() {
            return 2.0;
        }
        let density = CGDisplayModeGetPixelWidth(mode) as f64 / CGDisplayModeGetWidth(mode).max(1) as f64;
        CGDisplayModeRelease(mode);
        density
    }
}

impl Trackpad {
    pub fn open() -> Option<Trackpad> {
        let (pipe, wake) = UnixStream::pair().ok()?;
        // Nobody is reading while a long page loads: better to lose a wake-up than to stop here
        wake.set_nonblocking(true).ok()?;
        let terminal = std::env::var("WEZTERM_UNIX_SOCKET").ok().and_then(|s| s.rsplit('-').next()?.parse().ok());
        let shared: &'static Shared = Box::leak(Box::new(Shared::new(wake, terminal)));
        // Only listens (1), after macOS has chosen who gets the event (2)
        let tap = unsafe { CGEventTapCreate(2, 1, 1, 1 << SCROLL | 1 << GESTURE, event, shared as *const Shared as Ref) };
        if tap.is_null() {
            return None;
        }
        shared.tap.store(tap, Ordering::Relaxed);
        std::thread::spawn(|| unsafe {
            let source = CFMachPortCreateRunLoopSource(null(), shared.tap.load(Ordering::Relaxed), 0);
            CFRunLoopAddSource(CFRunLoopGetCurrent(), source, kCFRunLoopCommonModes);
            CFRunLoopRun();
        });
        let trackpad = Trackpad { shared, pipe };
        trackpad.over(true);
        Some(trackpad)
    }

    /// The pointer is over our pane now, or our pane has gone from view. A gesture is ours if it happens
    /// where the pointer was the last time the terminal told us about it.
    pub fn over(&self, over: bool) {
        let here = over.then(|| unsafe {
            let event = CGEventCreate(null());
            let at = CGEventGetLocation(event);
            CFRelease(event);
            at
        });
        let before = std::mem::replace(&mut self.shared.state.lock().unwrap().here, here);
        if before.is_some() != over {
            unsafe { CGEventTapEnable(self.shared.tap.load(Ordering::Relaxed), over) };
        }
    }

    pub fn take(&self) -> Moves {
        std::mem::replace(&mut self.shared.state.lock().unwrap().moves, STILL)
    }

    /// The terminal's wheel steps come from two fingers, not from a wheel.
    pub fn scrolling(&self) -> bool {
        self.shared.state.lock().unwrap().last_scroll.is_some_and(|at| at.elapsed().as_millis() < 600)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    unsafe extern "C" {
        fn CGEventSetDoubleValueField(event: Ref, field: u32, value: f64);
        fn CGEventSetLocation(event: Ref, at: Point);
        fn CGEventSetType(event: Ref, kind: u32);
    }

    /// What is left to do after an event with these fields, 300 points from the left.
    fn after(here: Option<f64>, terminal: f64, kind: u32, fields: &[(u32, f64)]) -> (Moves, bool) {
        let (_pipe, wake) = UnixStream::pair().unwrap();
        let shared = Shared::new(wake, Some(terminal));
        shared.state.lock().unwrap().here = here.map(|x| Point { x, y: 200.0 });
        shared.state.lock().unwrap().density = 2.0;
        unsafe {
            let made = CGEventCreate(null());
            CGEventSetType(made, kind);
            CGEventSetLocation(made, Point { x: 300.0, y: 200.0 });
            fields.iter().for_each(|&(field, value)| CGEventSetDoubleValueField(made, field, value));
            event(null_mut(), kind, made, &shared as *const Shared as Ref);
            CFRelease(made);
        }
        let state = shared.state.lock().unwrap();
        (state.moves, state.last_scroll.is_some())
    }

    #[test]
    fn only_gestures_over_the_pane_count() {
        let scroll = [(TARGET, 7.0), (SMOOTH, 1.0), (DOWN, -5.0), (RIGHT, 3.0), (SCROLL_PHASE, 2.0)];
        let pinch = [(TARGET, 7.0), (KIND, PINCH), (AMOUNT, 0.25), (PHASE, 2.0)];
        let still = |moves: Moves| moves.pan == (0.0, 0.0) && moves.zoom == 1.0 && !moves.released;

        assert_eq!(after(Some(300.0), 7.0, SCROLL, &scroll).0.pan, (6.0, -10.0));
        let (moves, scrolling) = after(Some(300.0), 7.0, GESTURE, &pinch);
        assert!(moves.zoom == 1.25 && !moves.released && !scrolling);
        let end = [pinch[0], pinch[1], (AMOUNT, 0.0), (PHASE, ENDED)];
        assert!(after(Some(300.0), 7.0, GESTURE, &end).0.released);

        // The pointer has left the pane, the pane is hidden, the event is for another app
        for (here, terminal) in [(Some(340.0), 7.0), (None, 7.0), (Some(300.0), 8.0)] {
            assert!(still(after(here, terminal, SCROLL, &scroll).0));
            assert!(still(after(here, terminal, GESTURE, &pinch).0));
        }
        // A wheel with steps stays with the terminal, and so do the other gestures
        let (moves, scrolling) = after(Some(300.0), 7.0, SCROLL, &[(TARGET, 7.0), (DOWN, 1.0)]);
        assert!(still(moves) && !scrolling);
        assert!(still(after(Some(300.0), 7.0, GESTURE, &[(TARGET, 7.0), (KIND, 5.0), (AMOUNT, 0.3)]).0));
    }
}
