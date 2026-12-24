//! The parts of macOS that draw: Core Graphics, ImageIO, Core Text.
#![allow(non_upper_case_globals)]
use objc2::encode::{Encode, Encoding, RefEncode};
use objc2::msg_send;
use objc2::rc::{Allocated, Retained, autoreleasepool};
use objc2::runtime::{AnyClass, AnyObject};
use std::collections::HashMap;
use std::ffi::{CString, c_char, c_void};
use std::path::Path;
use std::ptr::{null, null_mut};
use std::sync::Mutex;

pub type Ref = *const c_void;

#[repr(C)]
#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub struct Point {
    pub x: f64,
    pub y: f64,
}

#[repr(C)]
#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub struct Rect {
    pub x: f64,
    pub y: f64,
    pub w: f64,
    pub h: f64,
}

#[repr(C)]
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Matrix {
    pub a: f64,
    pub b: f64,
    pub c: f64,
    pub d: f64,
    pub tx: f64,
    pub ty: f64,
}

impl Matrix {
    pub fn shift(tx: f64, ty: f64) -> Matrix {
        Matrix { a: 1.0, b: 0.0, c: 0.0, d: 1.0, tx, ty }
    }

    pub fn scale(a: f64, d: f64) -> Matrix {
        Matrix { a, b: 0.0, c: 0.0, d, tx: 0.0, ty: 0.0 }
    }

    pub fn rotate(degrees: f64) -> Matrix {
        let (sin, cos) = degrees.to_radians().sin_cos();
        Matrix { a: cos, b: sin, c: -sin, d: cos, tx: 0.0, ty: 0.0 }
    }
}

#[repr(C)]
struct Range {
    start: isize,
    len: isize,
}

#[repr(C)]
struct Setting {
    kind: u32,
    size: usize,
    value: Ref,
}

#[link(name = "CoreFoundation", kind = "framework")]
unsafe extern "C" {
    fn CFRelease(object: Ref);
    fn CFRetain(object: Ref) -> Ref;
    fn CFDataCreate(allocator: Ref, bytes: *const u8, len: isize) -> Ref;
    fn CFURLCreateFromFileSystemRepresentation(allocator: Ref, path: *const u8, len: isize, folder: bool) -> Ref;
    fn CFStringCreateWithBytes(allocator: Ref, bytes: *const u8, len: isize, encoding: u32, external: bool) -> Ref;
    fn CFStringGetLength(string: Ref) -> isize;
    fn CFStringCompare(a: Ref, b: Ref, options: usize) -> isize;
    fn CFArrayCreate(allocator: Ref, values: *const Ref, count: isize, calls: *const c_void) -> Ref;
    static kCFTypeArrayCallBacks: c_void;
    fn CFDictionaryCreateMutable(allocator: Ref, room: isize, keys: *const c_void, values: *const c_void) -> Ref;
    fn CFDictionarySetValue(dictionary: Ref, key: Ref, value: Ref);
    fn CFDictionaryGetValue(dictionary: Ref, key: Ref) -> Ref;
    fn CFNumberCreate(allocator: Ref, kind: isize, value: *const c_void) -> Ref;
    fn CFNumberGetValue(number: Ref, kind: isize, value: *mut c_void) -> bool;
    fn CFAttributedStringCreateMutable(allocator: Ref, room: isize) -> Ref;
    fn CFAttributedStringReplaceString(string: Ref, range: Range, with: Ref);
    fn CFAttributedStringSetAttribute(string: Ref, range: Range, name: Ref, value: Ref);
    fn CFAttributedStringGetLength(string: Ref) -> isize;
    static kCFTypeDictionaryKeyCallBacks: c_void;
    static kCFTypeDictionaryValueCallBacks: c_void;
    static kCFBooleanTrue: Ref;
}

#[link(name = "CoreGraphics", kind = "framework")]
unsafe extern "C" {
    fn CGColorSpaceCreateWithName(name: Ref) -> Ref;
    static kCGColorSpaceSRGB: Ref;
    fn CGBitmapContextCreate(data: *mut c_void, w: usize, h: usize, bits: usize, row: usize, space: Ref, info: u32) -> Ref;
    fn CGContextDrawImage(context: Ref, rect: Rect, image: Ref);
    fn CGContextSetInterpolationQuality(context: Ref, quality: i32);
    fn CGContextSetRGBFillColor(context: Ref, r: f64, g: f64, b: f64, a: f64);
    fn CGContextSetRGBStrokeColor(context: Ref, r: f64, g: f64, b: f64, a: f64);
    fn CGContextSetLineWidth(context: Ref, width: f64);
    fn CGContextSetLineDash(context: Ref, phase: f64, lengths: *const f64, count: usize);
    fn CGContextFillRect(context: Ref, rect: Rect);
    fn CGContextGetCTM(context: Ref) -> Matrix;
    fn CGContextConcatCTM(context: Ref, matrix: Matrix);
    fn CGContextSaveGState(context: Ref);
    fn CGContextRestoreGState(context: Ref);
    fn CGContextClipToRect(context: Ref, rect: Rect);
    fn CGContextBeginPath(context: Ref);
    fn CGContextMoveToPoint(context: Ref, x: f64, y: f64);
    fn CGContextAddLineToPoint(context: Ref, x: f64, y: f64);
    fn CGContextAddCurveToPoint(context: Ref, ax: f64, ay: f64, bx: f64, by: f64, x: f64, y: f64);
    fn CGContextClosePath(context: Ref);
    fn CGContextDrawPath(context: Ref, mode: i32);
    fn CGContextClip(context: Ref);
    fn CGContextSetTextMatrix(context: Ref, matrix: Matrix);
    fn CGContextDrawLinearGradient(context: Ref, gradient: Ref, from: Point, to: Point, options: u32);
    fn CGGradientCreateWithColorComponents(space: Ref, colors: *const f64, places: *const f64, count: usize) -> Ref;
    fn CGColorCreateSRGB(r: f64, g: f64, b: f64, a: f64) -> Ref;
    fn CGPathCreateWithRect(rect: Rect, matrix: *const Matrix) -> Ref;
    fn CGImageGetWidth(image: Ref) -> usize;
    fn CGImageGetHeight(image: Ref) -> usize;
    fn CGImageCreateWithImageInRect(image: Ref, rect: Rect) -> Ref;
    fn CGPDFDocumentCreateWithURL(url: Ref) -> Ref;
    fn CGPDFDocumentGetNumberOfPages(document: Ref) -> usize;
    fn CGPDFDocumentIsUnlocked(document: Ref) -> bool;
    fn CGPDFDocumentUnlockWithPassword(document: Ref, password: *const c_char) -> bool;
    fn CGPDFDocumentGetPage(document: Ref, page: usize) -> Ref;
    fn CGPDFPageGetBoxRect(page: Ref, kind: i32) -> Rect;
    fn CGPDFPageGetRotationAngle(page: Ref) -> i32;
    fn CGContextDrawPDFPage(context: Ref, page: Ref);
}

#[link(name = "ImageIO", kind = "framework")]
unsafe extern "C" {
    fn CGImageSourceCreateWithData(data: Ref, options: Ref) -> Ref;
    fn CGImageSourceCreateWithURL(url: Ref, options: Ref) -> Ref;
    fn CGImageSourceCreateThumbnailAtIndex(source: Ref, index: usize, options: Ref) -> Ref;
    fn CGImageSourceCopyPropertiesAtIndex(source: Ref, index: usize, options: Ref) -> Ref;
    fn CGImageSourceGetCount(source: Ref) -> usize;
    static kCGImageSourceCreateThumbnailFromImageAlways: Ref;
    static kCGImageSourceCreateThumbnailWithTransform: Ref;
    static kCGImageSourceThumbnailMaxPixelSize: Ref;
    static kCGImageSourceShouldCacheImmediately: Ref;
    static kCGImagePropertyPixelWidth: Ref;
    static kCGImagePropertyPixelHeight: Ref;
    static kCGImagePropertyOrientation: Ref;
}

#[link(name = "CoreText", kind = "framework")]
unsafe extern "C" {
    fn CTFontCreateWithName(name: Ref, size: f64, matrix: *const Matrix) -> Ref;
    fn CTFontCreateCopyWithSymbolicTraits(font: Ref, size: f64, matrix: *const Matrix, traits: u32, mask: u32) -> Ref;
    fn CTParagraphStyleCreate(settings: *const Setting, count: usize) -> Ref;
    fn CTFramesetterCreateWithAttributedString(string: Ref) -> Ref;
    fn CTFramesetterSuggestFrameSizeWithConstraints(setter: Ref, range: Range, options: Ref, room: Point, fit: *mut Range) -> Point;
    fn CTFramesetterCreateFrame(setter: Ref, range: Range, path: Ref, options: Ref) -> Ref;
    fn CTFrameDraw(frame: Ref, context: Ref);
    fn CTFontCopyFamilyName(font: Ref) -> Ref;
    fn CTFontManagerRegisterFontsForURL(url: Ref, scope: u32, error: *mut Ref) -> bool;
    fn CTTextTabCreate(align: u8, place: f64, options: Ref) -> Ref;
    static kCTFontAttributeName: Ref;
    static kCTForegroundColorAttributeName: Ref;
    static kCTParagraphStyleAttributeName: Ref;
    static kCTUnderlineStyleAttributeName: Ref;
    static kCTBaselineOffsetAttributeName: Ref;
}

/// An object of macOS, released when nobody has it.
pub struct Cf(Ref);

// Everything kept here never changes after it is made, except contexts and PDF documents: those stay
// with one thread at a time
unsafe impl Send for Cf {}
unsafe impl Sync for Cf {}

impl Cf {
    fn new(object: Ref) -> Option<Cf> {
        (!object.is_null()).then(|| Cf(object))
    }

    fn string(text: &str) -> Cf {
        Cf(unsafe { CFStringCreateWithBytes(null(), text.as_ptr(), text.len() as isize, 0x0800_0100, false) })
    }

    fn url(path: &Path) -> Option<Cf> {
        let path = CString::new(path.as_os_str().as_encoded_bytes()).ok()?;
        Cf::new(unsafe { CFURLCreateFromFileSystemRepresentation(null(), path.as_ptr().cast(), path.count_bytes() as isize, false) })
    }

    fn number(value: f64) -> Cf {
        Cf(unsafe { CFNumberCreate(null(), 13, (&raw const value).cast()) })
    }

    fn dictionary(pairs: &[(Ref, Ref)]) -> Cf {
        unsafe {
            let made = CFDictionaryCreateMutable(null(), 0, &kCFTypeDictionaryKeyCallBacks, &kCFTypeDictionaryValueCallBacks);
            pairs.iter().for_each(|(key, value)| CFDictionarySetValue(made, *key, *value));
            Cf(made)
        }
    }
}

impl Clone for Cf {
    fn clone(&self) -> Cf {
        Cf(unsafe { CFRetain(self.0) })
    }
}

impl Drop for Cf {
    fn drop(&mut self) {
        unsafe { CFRelease(self.0) };
    }
}

// ---- pictures

#[derive(Clone)]
pub struct Image(Cf);

impl Image {
    pub fn size(&self) -> (f64, f64) {
        unsafe { (CGImageGetWidth(self.0.0) as f64, CGImageGetHeight(self.0.0) as f64) }
    }

    /// Part of the picture, in fractions of it.
    pub fn crop(&self, left: f64, top: f64, right: f64, bottom: f64) -> Image {
        let (w, h) = self.size();
        let rect = Rect { x: left * w, y: top * h, w: (1.0 - left - right) * w, h: (1.0 - top - bottom) * h };
        Cf::new(unsafe { CGImageCreateWithImageInRect(self.0.0, rect) }).map_or_else(|| self.clone(), Image)
    }
}

/// A file with one or more pictures, not decoded yet.
pub struct Album(Cf);

impl Album {
    pub fn open(path: &Path) -> Option<Album> {
        Album::check(unsafe { CGImageSourceCreateWithURL(Cf::url(path)?.0, null()) })
    }

    pub fn read(bytes: &[u8]) -> Option<Album> {
        Album::check(unsafe { CGImageSourceCreateWithData(Cf::new(CFDataCreate(null(), bytes.as_ptr(), bytes.len() as isize))?.0, null()) })
    }

    fn check(source: Ref) -> Option<Album> {
        Cf::new(source).map(Album).filter(|a| a.count() > 0 && a.size(0).is_some())
    }

    pub fn count(&self) -> usize {
        unsafe { CGImageSourceGetCount(self.0.0) }
    }

    /// Size as it has to be seen: a phone writes on the side which way is up.
    pub fn size(&self, i: usize) -> Option<(f64, f64)> {
        let about = Cf::new(unsafe { CGImageSourceCopyPropertiesAtIndex(self.0.0, i, null()) })?;
        let number = |key: Ref| {
            let mut value = 0f64;
            let found = unsafe { CFDictionaryGetValue(about.0, key) };
            (!found.is_null() && unsafe { CFNumberGetValue(found, 13, (&raw mut value).cast()) }).then_some(value)
        };
        let (w, h) = unsafe { (number(kCGImagePropertyPixelWidth)?, number(kCGImagePropertyPixelHeight)?) };
        let turned = unsafe { number(kCGImagePropertyOrientation) }.is_some_and(|o| o >= 5.0);
        (w >= 1.0 && h >= 1.0).then_some(if turned { (h, w) } else { (w, h) })
    }

    /// Decodes a picture the right way up, with its longest side of at most `longest` pixels. For a photo
    /// this is much faster than decoding all of it.
    pub fn image(&self, i: usize, longest: f64) -> Option<Image> {
        let longest = Cf::number(longest.ceil());
        unsafe {
            let options = Cf::dictionary(&[
                (kCGImageSourceCreateThumbnailFromImageAlways, kCFBooleanTrue),
                (kCGImageSourceCreateThumbnailWithTransform, kCFBooleanTrue),
                (kCGImageSourceShouldCacheImmediately, kCFBooleanTrue),
                (kCGImageSourceThumbnailMaxPixelSize, longest.0),
            ]);
            Cf::new(CGImageSourceCreateThumbnailAtIndex(self.0.0, i, options.0)).map(Image)
        }
    }
}

/// An svg, which stays sharp at any size. AppKit is loaded only for this.
pub struct Svg {
    image: Retained<AnyObject>,
    size: (f64, f64),
}

unsafe impl Send for Svg {}
unsafe impl Sync for Svg {}

#[repr(C)]
#[derive(Clone, Copy, Debug)]
pub struct Size {
    pub w: f64,
    pub h: f64,
}

unsafe impl Encode for Size {
    const ENCODING: Encoding = Encoding::Struct("CGSize", &[f64::ENCODING, f64::ENCODING]);
}
unsafe impl Encode for Point {
    const ENCODING: Encoding = Encoding::Struct("CGPoint", &[f64::ENCODING, f64::ENCODING]);
}
unsafe impl Encode for Matrix {
    const ENCODING: Encoding = Encoding::Struct("CGAffineTransform", &[f64::ENCODING; 6]);
}
unsafe impl Encode for Rect {
    const ENCODING: Encoding = Encoding::Struct("CGRect", &[Point::ENCODING, Size::ENCODING]);
}

/// Loads a framework that only some files need, so that the others open sooner.
pub fn framework(name: &str) -> Result<(), String> {
    let path = CString::new(format!("/System/Library/Frameworks/{name}.framework/{name}")).unwrap_or_default();
    if unsafe { libc::dlopen(path.as_ptr(), libc::RTLD_LAZY | libc::RTLD_GLOBAL) }.is_null() { Err(format!("macOS has no {name}")) } else { Ok(()) }
}

pub fn class(name: &str) -> Result<&'static AnyClass, String> {
    CString::new(name).ok().and_then(|n| AnyClass::get(&n)).ok_or(format!("macOS has no {name}"))
}

/// A path as the objects of macOS want it, a NSURL. CFURL is the same thing.
pub fn url(path: &Path) -> Option<Cf> {
    Cf::url(path)
}

impl Cf {
    pub fn object(&self) -> &AnyObject {
        unsafe { &*self.0.cast() }
    }
}

/// A function of a framework loaded with `framework`. The caller says its type.
pub unsafe fn function<T: Copy>(name: &str) -> Result<T, String> {
    let name = CString::new(name).unwrap_or_default();
    let found = unsafe { libc::dlsym(libc::RTLD_DEFAULT, name.as_ptr()) };
    if found.is_null() { Err(format!("macOS has no {name:?}")) } else { Ok(unsafe { std::mem::transmute_copy(&found) }) }
}

/// A NSString.
pub fn string(text: &str) -> Cf {
    Cf::string(text)
}

/// Lets the system do its part, such as loading a video.
pub fn pump() {
    #[link(name = "CoreFoundation", kind = "framework")]
    unsafe extern "C" {
        fn CFRunLoopRunInMode(mode: Ref, seconds: f64, once: bool) -> i32;
        static kCFRunLoopDefaultMode: Ref;
    }
    // More than one thing may be waiting
    for _ in 0..20 {
        if unsafe { CFRunLoopRunInMode(kCFRunLoopDefaultMode, 0.0, true) } != 4 {
            break;
        }
    }
}

impl Svg {
    pub fn open(path: &Path) -> Option<Svg> {
        framework("AppKit").ok()?;
        let url = url(path)?;
        autoreleasepool(|_| unsafe {
            let image: Allocated<AnyObject> = msg_send![class("NSImage").ok()?, alloc];
            let image: Option<Retained<AnyObject>> = msg_send![image, initWithContentsOfURL: url.object()];
            let image = image?;
            let size: Size = msg_send![&image, size];
            (size.w > 0.0 && size.h > 0.0).then_some(Svg { image, size: (size.w, size.h) })
        })
    }

    pub fn size(&self) -> (f64, f64) {
        self.size
    }

    pub fn draw(&self, canvas: &Canvas) {
        let Ok(contexts) = class("NSGraphicsContext") else { return };
        autoreleasepool(|_| {
            canvas.save(|| unsafe {
                canvas.transform(Matrix { ty: self.size.1, ..UP });
                let context: Option<Retained<AnyObject>> =
                    msg_send![contexts, graphicsContextWithCGContext: canvas.context.0.cast::<CGContext>(), flipped: false];
                let _: () = msg_send![contexts, setCurrentContext: context.as_deref()];
                let _: () = msg_send![&self.image, drawInRect: Rect { x: 0.0, y: 0.0, w: self.size.0, h: self.size.1 }];
                let _: () = msg_send![contexts, setCurrentContext: None::<&AnyObject>];
            });
        });
    }
}

/// Only its name matters, to say what the pointer is.
#[repr(C)]
struct CGContext([u8; 0]);

unsafe impl RefEncode for CGContext {
    const ENCODING_REF: Encoding = Encoding::Pointer(&Encoding::Struct("CGContext", &[]));
}

// ---- PDF

pub struct Pdf(Cf);

impl Pdf {
    /// None if it isn't a PDF, false if it needs a password.
    pub fn readable(path: &Path) -> Option<bool> {
        let pdf = Cf::new(unsafe { CGPDFDocumentCreateWithURL(Cf::url(path)?.0) })?;
        Some(unsafe { CGPDFDocumentIsUnlocked(pdf.0) })
    }

    pub fn open(path: &Path, password: &str) -> Option<Pdf> {
        let pdf = Pdf(Cf::new(unsafe { CGPDFDocumentCreateWithURL(Cf::url(path)?.0) })?);
        let password = CString::new(password).ok()?;
        unsafe { CGPDFDocumentIsUnlocked(pdf.0.0) || CGPDFDocumentUnlockWithPassword(pdf.0.0, password.as_ptr()) }.then_some(pdf)
    }

    pub fn count(&self) -> usize {
        unsafe { CGPDFDocumentGetNumberOfPages(self.0.0) }
    }

    /// The box of a page and how it is turned.
    fn page(&self, i: usize) -> Option<(Ref, Rect, i32)> {
        let page = unsafe { CGPDFDocumentGetPage(self.0.0, i + 1) };
        if page.is_null() {
            return None;
        }
        let (rect, turn) = unsafe { (CGPDFPageGetBoxRect(page, 1), CGPDFPageGetRotationAngle(page)) };
        (rect.w >= 1.0 && rect.h >= 1.0).then_some((page, rect, turn.rem_euclid(360)))
    }

    pub fn size(&self, i: usize) -> Option<(f64, f64)> {
        self.page(i).map(|(_, r, turn)| if turn % 180 == 90 { (r.h, r.w) } else { (r.w, r.h) })
    }

    /// Draws a page with its top left corner at 0, 0, one unit per point.
    pub fn draw(&self, i: usize, canvas: &Canvas) {
        let Some((page, r, turn)) = self.page(i) else { return };
        // From the page, which has y going up, to us
        let matrix = match turn {
            90 => Matrix { a: 0.0, b: 1.0, c: 1.0, d: 0.0, tx: -r.y, ty: -r.x },
            180 => Matrix { a: -1.0, b: 0.0, c: 0.0, d: 1.0, tx: r.x + r.w, ty: -r.y },
            270 => Matrix { a: 0.0, b: -1.0, c: -1.0, d: 0.0, tx: r.y + r.h, ty: r.x + r.w },
            _ => Matrix { a: 1.0, b: 0.0, c: 0.0, d: -1.0, tx: -r.x, ty: r.y + r.h },
        };
        canvas.save(|| unsafe {
            CGContextConcatCTM(canvas.context.0, matrix);
            CGContextClipToRect(canvas.context.0, r);
            CGContextDrawPDFPage(canvas.context.0, page);
        });
    }
}

// ---- drawing

#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Color(pub f64, pub f64, pub f64, pub f64);

impl Color {
    pub fn hex(text: &str) -> Option<Color> {
        let v = u32::from_str_radix(text.get(..6)?, 16).ok()?;
        Some(Color((v >> 16 & 255) as f64 / 255.0, (v >> 8 & 255) as f64 / 255.0, (v & 255) as f64 / 255.0, 1.0))
    }
}

/// Something to draw. A drawing is a list of these.
pub enum Op {
    Save,
    Restore,
    Transform(Matrix),
    Clip(Vec<Step>),
    Fill(Vec<Step>, Color),
    /// Color stops, and the line they are on.
    Gradient(Vec<(f64, Color)>, Point, Point),
    Stroke(Vec<Step>, Color, f64, Vec<f64>),
    Image(Image, Rect),
    Text(Text, Rect),
}

#[derive(Clone, Copy, Debug)]
pub enum Step {
    Move(f64, f64),
    Line(f64, f64),
    Curve([f64; 6]),
    Close,
}

/// Pixels to draw on, with 0, 0 at the top left.
pub struct Canvas {
    context: Cf,
    pub pixels: Vec<u8>,
}

const UP: Matrix = Matrix { a: 1.0, b: 0.0, c: 0.0, d: -1.0, tx: 0.0, ty: 0.0 };

impl Canvas {
    pub fn new(w: usize, h: usize, back: Color) -> Canvas {
        let (w, h) = (w.max(1), h.max(1));
        let mut pixels = vec![0u8; w * h * 4];
        unsafe {
            let space = Cf(CGColorSpaceCreateWithName(kCGColorSpaceSRGB));
            let context = Cf(CGBitmapContextCreate(pixels.as_mut_ptr().cast(), w, h, 8, w * 4, space.0, 1));
            CGContextSetInterpolationQuality(context.0, 3);
            CGContextConcatCTM(context.0, Matrix { ty: h as f64, ..UP });
            let canvas = Canvas { context, pixels };
            canvas.rect(Rect { x: 0.0, y: 0.0, w: w as f64, h: h as f64 }, back);
            canvas
        }
    }

    pub fn save(&self, draw: impl FnOnce()) {
        unsafe { CGContextSaveGState(self.context.0) };
        draw();
        unsafe { CGContextRestoreGState(self.context.0) };
    }

    pub fn transform(&self, matrix: Matrix) {
        unsafe { CGContextConcatCTM(self.context.0, matrix) };
    }

    pub fn play(&self, ops: &[Op]) {
        for op in ops {
            match op {
                Op::Save => unsafe { CGContextSaveGState(self.context.0) },
                Op::Restore => unsafe { CGContextRestoreGState(self.context.0) },
                Op::Transform(matrix) => self.transform(*matrix),
                Op::Clip(steps) => self.clip(steps),
                Op::Fill(steps, color) => self.fill(steps, *color),
                Op::Gradient(stops, from, to) => self.gradient(stops, *from, *to),
                Op::Stroke(steps, color, width, dash) => self.stroke(steps, *color, *width, dash),
                Op::Image(image, rect) => self.image(image, *rect),
                Op::Text(text, rect) => self.text(text, *rect),
            }
        }
    }

    pub fn shift(&self, tx: f64, ty: f64) {
        self.transform(Matrix::shift(tx, ty));
    }

    pub fn scale(&self, a: f64, d: f64) {
        self.transform(Matrix::scale(a, d));
    }

    pub fn rect(&self, r: Rect, c: Color) {
        unsafe {
            CGContextSetRGBFillColor(self.context.0, c.0, c.1, c.2, c.3);
            CGContextFillRect(self.context.0, r);
        }
    }

    fn path(&self, steps: &[Step]) {
        let c = self.context.0;
        unsafe { CGContextBeginPath(c) };
        let mut started = false;
        for step in steps {
            unsafe {
                match *step {
                    Step::Move(x, y) => CGContextMoveToPoint(c, x, y),
                    _ if !started => continue,
                    Step::Line(x, y) => CGContextAddLineToPoint(c, x, y),
                    Step::Curve([ax, ay, bx, by, x, y]) => CGContextAddCurveToPoint(c, ax, ay, bx, by, x, y),
                    Step::Close => CGContextClosePath(c),
                }
            }
            started = true;
        }
    }

    fn fill(&self, steps: &[Step], color: Color) {
        self.path(steps);
        unsafe {
            CGContextSetRGBFillColor(self.context.0, color.0, color.1, color.2, color.3);
            CGContextDrawPath(self.context.0, 0);
        }
    }

    fn stroke(&self, steps: &[Step], color: Color, width: f64, dash: &[f64]) {
        self.path(steps);
        unsafe {
            CGContextSetRGBStrokeColor(self.context.0, color.0, color.1, color.2, color.3);
            CGContextSetLineWidth(self.context.0, width);
            CGContextSetLineDash(self.context.0, 0.0, dash.as_ptr(), dash.len());
            CGContextDrawPath(self.context.0, 2);
        }
    }

    fn clip(&self, steps: &[Step]) {
        self.path(steps);
        unsafe { CGContextClip(self.context.0) };
    }

    fn gradient(&self, stops: &[(f64, Color)], from: Point, to: Point) {
        let colors: Vec<f64> = stops.iter().flat_map(|(_, c)| [c.0, c.1, c.2, c.3]).collect();
        let places: Vec<f64> = stops.iter().map(|s| s.0).collect();
        unsafe {
            let space = Cf(CGColorSpaceCreateWithName(kCGColorSpaceSRGB));
            if let Some(gradient) = Cf::new(CGGradientCreateWithColorComponents(space.0, colors.as_ptr(), places.as_ptr(), stops.len())) {
                CGContextDrawLinearGradient(self.context.0, gradient.0, from, to, 3);
            }
        }
    }

    pub fn image(&self, image: &Image, r: Rect) {
        self.save(|| {
            self.transform(Matrix { tx: r.x, ty: r.y + r.h, ..UP });
            unsafe { CGContextDrawImage(self.context.0, Rect { x: 0.0, y: 0.0, ..r }, image.0.0) };
        });
    }

    /// Draws a text that has been measured in a box of this size.
    fn text(&self, text: &Text, r: Rect) {
        // Core Graphics writes out of its memory with letters that are too large or too far
        let m = unsafe { CGContextGetCTM(self.context.0) };
        let sane = |values: &[f64], most: f64| values.iter().all(|v| v.abs() < most);
        if !sane(&[m.a, m.b, m.c, m.d], 1e3) || !sane(&[m.tx, m.ty], 1e6) || !sane(&[r.x, r.y, r.w, r.h], 1e6) {
            return;
        }
        self.save(|| unsafe {
            // Core Text wants y going up. A little more room, or the last line may be left out
            let h = r.h + 4.0;
            self.transform(Matrix { tx: r.x, ty: r.y + h, ..UP });
            CGContextSetTextMatrix(self.context.0, Matrix { d: 1.0, ..UP });
            let path = Cf(CGPathCreateWithRect(Rect { x: 0.0, y: 0.0, w: r.w, h }, null()));
            if let Some(frame) = Cf::new(CTFramesetterCreateFrame(text.setter.0, Range { start: 0, len: 0 }, path.0, null())) {
                CTFrameDraw(frame.0, self.context.0);
            }
        });
    }
}

// ---- text

#[derive(Clone, Debug, PartialEq)]
pub struct Font {
    pub name: String,
    pub size: f64,
    pub bold: bool,
    pub italic: bool,
    pub underline: bool,
    pub color: Color,
    /// How much higher than the line, for exponents.
    pub raise: f64,
}

#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Paragraph {
    /// 0 left, 1 right, 2 center, 3 justified.
    pub align: u8,
    /// Space on the left of the first line, and of the others. A tab in the first goes to `left`.
    pub first: f64,
    pub left: f64,
    pub before: f64,
    pub after: f64,
    /// Height of a line compared with the normal one.
    pub line: f64,
}

/// The name of a font that is here, and how much to change its size to take about the same room.
pub fn font(name: &str) -> (String, f64) {
    static KNOWN: Mutex<Option<HashMap<String, (String, f64)>>> = Mutex::new(None);
    let mut known = KNOWN.lock().unwrap();
    let known = known.get_or_insert_default();
    if let Some(found) = known.get(name) {
        return found.clone();
    }
    let here = || unsafe {
        let wanted = Cf::string(name);
        let family = Cf(CTFontCopyFamilyName(Cf(CTFontCreateWithName(wanted.0, 12.0, null())).0));
        CFStringCompare(wanted.0, family.0, 1) == 0
    };
    let mut found = here();
    if !found {
        // The programs of Office keep theirs for themselves; only this process will see them
        let start = name.split(' ').next().unwrap_or("").to_lowercase();
        for app in ["PowerPoint", "Word", "Excel"] {
            let folder = format!("/Applications/Microsoft {app}.app/Contents/Resources/DFonts");
            for file in std::fs::read_dir(folder).into_iter().flatten().flatten() {
                if !start.is_empty() && file.file_name().to_string_lossy().to_lowercase().starts_with(&start) {
                    found = Cf::url(&file.path()).is_some_and(|url| unsafe { CTFontManagerRegisterFontsForURL(url.0, 1, null_mut()) }) || found;
                }
            }
            if found {
                found = here();
                break;
            }
        }
    }
    let narrow = ["calibri", "aptos", "carlito", "segoe", "corbel", "candara", "gill"].iter().any(|n| name.to_lowercase().starts_with(n));
    let result = if found { (name.to_string(), 1.0) } else { ("Helvetica Neue".into(), if narrow { 0.92 } else { 1.0 }) };
    known.insert(name.to_string(), result.clone());
    result
}

/// Text of many paragraphs, ready to be measured and drawn.
pub struct Text {
    setter: Cf,
}

impl Text {
    pub fn new(paragraphs: &[(Paragraph, Vec<(Font, String)>)]) -> Text {
        unsafe {
            let all = Cf(CFAttributedStringCreateMutable(null(), 0));
            let add = |text: &str| {
                let (text, start) = (Cf::string(text), CFAttributedStringGetLength(all.0));
                CFAttributedStringReplaceString(all.0, Range { start, len: 0 }, text.0);
                (start, CFStringGetLength(text.0))
            };
            let near = |v: f64| if v.is_finite() { v.clamp(-1e5, 1e5) } else { 0.0 };
            for (i, (paragraph, runs)) in paragraphs.iter().enumerate() {
                let begin = CFAttributedStringGetLength(all.0);
                for (n, (font, text)) in runs.iter().enumerate() {
                    let last = n + 1 == runs.len() && i + 1 < paragraphs.len();
                    let (start, len) = add(&if last { format!("{text}\n") } else { text.clone() });
                    let set = |name: Ref, value: &Cf| CFAttributedStringSetAttribute(all.0, Range { start, len }, name, value.0);
                    let plain = Cf(CTFontCreateWithName(Cf::string(&font.name).0, font.size.clamp(1.0, 2000.0), null()));
                    let traits = font.italic as u32 | (font.bold as u32) << 1;
                    let made = if traits == 0 { None } else { Cf::new(CTFontCreateCopyWithSymbolicTraits(plain.0, 0.0, null(), traits, traits)) };
                    set(kCTFontAttributeName, &made.unwrap_or(plain));
                    let c = font.color;
                    set(kCTForegroundColorAttributeName, &Cf(CGColorCreateSRGB(c.0, c.1, c.2, c.3)));
                    if font.underline {
                        set(kCTUnderlineStyleAttributeName, &Cf::number(1.0));
                    }
                    if font.raise != 0.0 {
                        set(kCTBaselineOffsetAttributeName, &Cf::number(near(font.raise)));
                    }
                }
                let p = Paragraph {
                    align: paragraph.align,
                    first: near(paragraph.first),
                    left: near(paragraph.left),
                    before: near(paragraph.before),
                    after: near(paragraph.after),
                    line: near(paragraph.line).clamp(0.1, 50.0),
                };
                let setting = |kind: u32, value: &f64| Setting { kind, size: 8, value: (value as *const f64).cast() };
                let tab = Cf(CTTextTabCreate(0, p.left, null()));
                let tabs = Cf(CFArrayCreate(null(), &tab.0, if p.left > 0.0 { 1 } else { 0 }, &kCFTypeArrayCallBacks));
                let interval = 72.0;
                let settings = [
                    Setting { kind: 4, size: 8, value: (&raw const tabs.0).cast() },
                    setting(5, &interval),
                    Setting { kind: 0, size: 1, value: (&raw const p.align).cast() },
                    setting(1, &p.first),
                    setting(2, &p.left),
                    setting(7, &p.line),
                    setting(11, &p.after),
                    setting(12, &p.before),
                ];
                let style = Cf(CTParagraphStyleCreate(settings.as_ptr(), settings.len()));
                let len = CFAttributedStringGetLength(all.0) - begin;
                CFAttributedStringSetAttribute(all.0, Range { start: begin, len }, kCTParagraphStyleAttributeName, style.0);
            }
            Text { setter: Cf(CTFramesetterCreateWithAttributedString(all.0)) }
        }
    }

    /// Width and height taken in lines not longer than this.
    pub fn size(&self, width: f64) -> (f64, f64) {
        let room = Point { x: width, y: 1e7 };
        let size = unsafe { CTFramesetterSuggestFrameSizeWithConstraints(self.setter.0, Range { start: 0, len: 0 }, null(), room, null_mut()) };
        (size.x, size.y)
    }
}
