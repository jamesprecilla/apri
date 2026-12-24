//! What the picture viewer can show: pictures and PDF.
use crate::mac::{Album, Canvas, Color, Image, Pdf, Svg};
use crate::pages::Source;
use std::collections::HashMap;
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex};

pub fn name(path: &Path) -> String {
    path.file_name().unwrap_or(path.as_os_str()).to_string_lossy().into_owned()
}

enum Photo {
    Pixels(Album, usize, (f64, f64)),
    Lines(Svg),
    Broken,
}

impl Photo {
    fn open(path: &Path, i: usize) -> Photo {
        if path.extension().is_some_and(|e| e.eq_ignore_ascii_case("svg")) {
            return Svg::open(path).map_or(Photo::Broken, Photo::Lines);
        }
        Album::open(path).and_then(|album| album.size(i).map(|size| Photo::Pixels(album, i, size))).unwrap_or(Photo::Broken)
    }

    fn size(&self) -> (f64, f64) {
        match self {
            Photo::Pixels(_, _, size) => *size,
            Photo::Lines(svg) => svg.size(),
            Photo::Broken => (400.0, 300.0),
        }
    }
}

/// A picture, and the pixels decoded so far with their longest side.
struct Slot {
    photo: Photo,
    pixels: Mutex<Option<(f64, Image)>>,
}

/// One or more pictures, one per page. A tiff can have many.
pub struct Photos {
    pages: Vec<(PathBuf, usize)>,
    slots: Mutex<HashMap<usize, Arc<Slot>>>,
    sizes: Mutex<HashMap<usize, (f64, f64)>>,
}

impl Photos {
    pub fn open(paths: &[PathBuf]) -> Result<Photos, String> {
        let is_tiff = |p: &Path| p.extension().is_some_and(|e| e.eq_ignore_ascii_case("tif") || e.eq_ignore_ascii_case("tiff"));
        let count = |p: &Path| if is_tiff(p) { Album::open(p).map_or(1, |a| a.count()) } else { 1 };
        let pages = paths.iter().flat_map(|p| (0..count(p)).map(move |i| (p.clone(), i))).collect();
        let photos = Photos { pages, slots: Mutex::default(), sizes: Mutex::default() };
        if paths.len() == 1 && matches!(photos.slot(0).photo, Photo::Broken) {
            return Err("macOS can't read this picture".into());
        }
        Ok(photos)
    }

    fn slot(&self, page: usize) -> Arc<Slot> {
        let mut slots = self.slots.lock().unwrap();
        if !slots.contains_key(&page) {
            slots.retain(|&p, _| p.abs_diff(page) <= 2);
        }
        let (path, i) = &self.pages[page];
        slots.entry(page).or_insert_with(|| Arc::new(Slot { photo: Photo::open(path, *i), pixels: Mutex::default() })).clone()
    }
}

impl Source for Photos {
    fn count(&self) -> usize {
        self.pages.len()
    }

    fn size(&self, page: usize) -> (f64, f64) {
        if let Some(&size) = self.sizes.lock().unwrap().get(&page) {
            return size;
        }
        let size = self.slot(page).photo.size();
        self.sizes.lock().unwrap().insert(page, size);
        size
    }

    fn largest_fit(&self) -> f64 {
        // On a screen with small pixels, an icon at its real size would be tiny
        if self.pages.iter().all(|(p, _)| p.extension().is_some_and(|e| e.eq_ignore_ascii_case("svg"))) { f64::MAX } else { 2.0 }
    }

    fn draw(&self, page: usize, zoom: f64, at: (f64, f64), size: (usize, usize), back: Color) -> Vec<u8> {
        let slot = self.slot(page);
        let mut canvas = Canvas::new(size.0, size.1, back);
        canvas.shift(-at.0, -at.1);
        match &slot.photo {
            Photo::Broken => {}
            Photo::Lines(svg) => {
                canvas.scale(zoom, zoom);
                svg.draw(&canvas);
            }
            Photo::Pixels(album, i, (w, h)) => {
                let longest = w.max(*h);
                let wanted = (longest * zoom).ceil().min(longest);
                // The other threads wait here for the same pixels
                let mut pixels = slot.pixels.lock().unwrap();
                if pixels.as_ref().is_none_or(|p| p.0 < wanted) {
                    *pixels = album.image(*i, wanted).map(|image| (wanted, image));
                }
                let image = pixels.as_ref().map(|p| p.1.clone());
                drop(pixels);
                if let Some(image) = image {
                    canvas.image(&image, crate::mac::Rect { x: 0.0, y: 0.0, w: w * zoom, h: h * zoom });
                }
            }
        }
        std::mem::take(&mut canvas.pixels)
    }

    fn title(&self, page: usize) -> String {
        let (w, h) = self.size(page);
        let (path, _) = &self.pages[page];
        if matches!(self.slot(page).photo, Photo::Broken) {
            return format!("{}  can't be read", name(path));
        }
        format!("{}  {w:.0} × {h:.0}", name(path))
    }
}

pub struct Document {
    path: PathBuf,
    password: String,
    /// A document can be used by one thread at a time: each takes one, or opens another.
    free: Mutex<Vec<Pdf>>,
    count: usize,
    sizes: Mutex<HashMap<usize, (f64, f64)>>,
}

impl Document {
    /// None if the password is wrong, or the file is damaged.
    pub fn open(path: &Path, password: &str) -> Option<Document> {
        let pdf = Pdf::open(path, password)?;
        Some(Document { path: path.into(), password: password.into(), count: pdf.count(), free: Mutex::new(vec![pdf]), sizes: Mutex::default() })
    }

    fn with<T>(&self, work: impl FnOnce(&Pdf) -> T) -> Option<T> {
        let free = self.free.lock().unwrap().pop();
        let pdf = free.or_else(|| Pdf::open(&self.path, &self.password))?;
        let result = work(&pdf);
        self.free.lock().unwrap().push(pdf);
        Some(result)
    }
}

impl Source for Document {
    fn count(&self) -> usize {
        self.count
    }

    fn size(&self, page: usize) -> (f64, f64) {
        if let Some(&size) = self.sizes.lock().unwrap().get(&page) {
            return size;
        }
        let size = self.with(|pdf| pdf.size(page)).flatten().unwrap_or((595.0, 842.0));
        self.sizes.lock().unwrap().insert(page, size);
        size
    }

    fn draw(&self, page: usize, zoom: f64, at: (f64, f64), size: (usize, usize), back: Color) -> Vec<u8> {
        let mut canvas = Canvas::new(size.0, size.1, back);
        canvas.shift(-at.0, -at.1);
        let (w, h) = self.size(page);
        canvas.rect(crate::mac::Rect { x: 0.0, y: 0.0, w: w * zoom, h: h * zoom }, Color(1.0, 1.0, 1.0, 1.0));
        canvas.scale(zoom, zoom);
        self.with(|pdf| pdf.draw(page, &canvas));
        std::mem::take(&mut canvas.pixels)
    }

    fn title(&self, _: usize) -> String {
        name(&self.path)
    }
}
