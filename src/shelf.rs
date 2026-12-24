//! Pictures on their way to the terminal. They go through files, much faster than through the terminal's
//! input; a file is removed when the terminal says that it has read it.
use crate::term;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU64, Ordering};

/// Pixels in a file.
pub struct Raster {
    pub file: PathBuf,
    pub w: u32,
    pub h: u32,
}

/// A picture that the terminal holds.
#[derive(Clone, Copy, Debug)]
pub struct Picture {
    pub id: u32,
    pub w: f64,
    pub h: f64,
}

pub struct Shelf {
    pub folder: PathBuf,
    last_id: u32,
    sent: Vec<PathBuf>,
}

/// Writes pixels in the folder of a shelf, from any thread.
pub fn save(folder: &Path, pixels: &[u8], w: usize, h: usize) -> Option<Raster> {
    static COUNT: AtomicU64 = AtomicU64::new(0);
    let file = folder.join(format!("{}.rgba", COUNT.fetch_add(1, Ordering::Relaxed)));
    std::fs::write(&file, pixels).ok()?;
    Some(Raster { file, w: w as u32, h: h as u32 })
}

impl Shelf {
    pub fn new() -> Result<Shelf, String> {
        let temporary = std::env::temp_dir();
        // What is left by one that was killed
        for entry in std::fs::read_dir(&temporary).into_iter().flatten().flatten() {
            let pid = entry.file_name().to_str().and_then(|n| n.strip_prefix("apri-")?.parse::<i32>().ok());
            if pid.is_some_and(|pid| unsafe { libc::kill(pid, 0) } != 0) {
                let _ = std::fs::remove_dir_all(entry.path());
            }
        }
        let folder = temporary.join(format!("apri-{}", std::process::id()));
        std::fs::create_dir_all(&folder).map_err(|e| format!("{}: {e}", folder.display()))?;
        Ok(Shelf { folder, last_id: 0, sent: vec![] })
    }

    /// The command that gives a picture to the terminal.
    pub fn load(&mut self, raster: Raster) -> (Picture, String) {
        self.last_id += 1;
        let command = term::upload(self.last_id, &raster.file, raster.w, raster.h);
        self.sent.push(raster.file);
        (Picture { id: self.last_id, w: raster.w as f64, h: raster.h as f64 }, command)
    }

    pub fn answered(&mut self) {
        self.sent.drain(..).for_each(|file| drop(std::fs::remove_file(file)));
    }
}

impl Drop for Shelf {
    fn drop(&mut self) {
        // A thread may still be writing
        for _ in 0..10 {
            if std::fs::remove_dir_all(&self.folder).is_ok() {
                break;
            }
            std::thread::sleep(std::time::Duration::from_millis(20));
        }
    }
}
