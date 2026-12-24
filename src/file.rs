//! Reading files: memory maps, zip archives, text in old encodings.
use std::borrow::Cow;
use std::fs::File;
use std::os::fd::AsRawFd;
use std::path::Path;

/// A file as bytes, read by the system only where it is looked at.
pub struct Map {
    at: *const u8,
    len: usize,
}

unsafe impl Send for Map {}
unsafe impl Sync for Map {}

impl Map {
    pub fn open(path: &Path) -> Result<Map, String> {
        let error = |e: std::io::Error| format!("{}: {e}", path.display());
        let file = File::open(path).map_err(error)?;
        let len = file.metadata().map_err(error)?.len() as usize;
        if len == 0 {
            return Ok(Map { at: std::ptr::NonNull::dangling().as_ptr(), len });
        }
        let at = unsafe { libc::mmap(std::ptr::null_mut(), len, libc::PROT_READ, libc::MAP_PRIVATE, file.as_raw_fd(), 0) };
        if at == libc::MAP_FAILED {
            return Err(error(std::io::Error::last_os_error()));
        }
        Ok(Map { at: at.cast(), len })
    }
}

impl std::ops::Deref for Map {
    type Target = [u8];
    fn deref(&self) -> &[u8] {
        unsafe { std::slice::from_raw_parts(self.at, self.len) }
    }
}

impl Drop for Map {
    fn drop(&mut self) {
        if self.len > 0 {
            unsafe { libc::munmap(self.at as *mut _, self.len) };
        }
    }
}

/// Bytes from a file, or made here.
pub enum Bytes {
    Map(Map),
    Owned(Vec<u8>),
}

impl std::ops::Deref for Bytes {
    type Target = [u8];
    fn deref(&self) -> &[u8] {
        match self {
            Bytes::Map(map) => map,
            Bytes::Owned(bytes) => bytes,
        }
    }
}

/// A text file. UTF-16 becomes UTF-8, the mark at the start is skipped by `text_start`.
pub fn text(map: Map) -> Bytes {
    let wide = |unit: fn([u8; 2]) -> u16| {
        let units = map[2..].as_chunks().0.iter().map(|b| unit(*b));
        Bytes::Owned(char::decode_utf16(units).map(|c| c.unwrap_or('\u{fffd}')).collect::<String>().into_bytes())
    };
    match map.get(..2) {
        Some([0xff, 0xfe]) => wide(u16::from_le_bytes),
        Some([0xfe, 0xff]) => wide(u16::from_be_bytes),
        _ => Bytes::Map(map),
    }
}

pub fn text_start(data: &[u8]) -> usize {
    if data.starts_with(b"\xef\xbb\xbf") { 3 } else { 0 }
}

/// UTF-8, or else the old encoding of Windows.
pub fn decode(bytes: &[u8]) -> Cow<'_, str> {
    const HIGH: [char; 32] = [
        '€', ' ', '‚', 'ƒ', '„', '…', '†', '‡', 'ˆ', '‰', 'Š', '‹', 'Œ', ' ', 'Ž', ' ', ' ', '‘', '’', '“', '”', '•', '–', '—', '˜', '™', 'š', '›', 'œ', ' ',
        'ž', 'Ÿ',
    ];
    match std::str::from_utf8(bytes) {
        Ok(text) => Cow::Borrowed(text),
        Err(_) => Cow::Owned(bytes.iter().map(|&b| if (0x80..0xa0).contains(&b) { HIGH[b as usize - 0x80] } else { b as char }).collect()),
    }
}

/// First place of a text, without looking at the case of the plain letters.
pub fn find(data: &[u8], needle: &[u8], from: usize) -> Option<usize> {
    let first = *needle.first()?;
    let end = (data.len() + 1).checked_sub(needle.len())?;
    let hay = data.get(from..end)?;
    let same = |at: &usize| data[from + at..from + at + needle.len()].eq_ignore_ascii_case(needle);
    let (low, up) = (first.to_ascii_lowercase(), first.to_ascii_uppercase());
    memchr::memchr2_iter(low, up, hay).find(same).map(|at| from + at)
}

/// Last place of a text before `end`.
pub fn rfind(data: &[u8], needle: &[u8], end: usize) -> Option<usize> {
    const WINDOW: usize = 1 << 16;
    let mut end = end.min(data.len());
    while end > 0 && !needle.is_empty() {
        let start = end.saturating_sub(WINDOW);
        let window = &data[..(end + needle.len() - 1).min(data.len())];
        let (mut last, mut at) = (None, start);
        while let Some(i) = find(window, needle, at) {
            (last, at) = (Some(i), i + 1);
        }
        if last.is_some() {
            return last;
        }
        end = start;
    }
    None
}

#[link(name = "compression")]
unsafe extern "C" {
    fn compression_decode_buffer(to: *mut u8, room: usize, from: *const u8, len: usize, scratch: *mut u8, kind: i32) -> usize;
}

struct Entry {
    name: String,
    method: u16,
    /// Of the local header, which comes before the data.
    start: usize,
    packed: usize,
    size: usize,
}

/// A zip archive: xlsx, docx and pptx are zips.
pub struct Zip {
    data: Bytes,
    entries: Vec<Entry>,
}

impl Zip {
    pub fn open(data: Bytes) -> Result<Zip, String> {
        Zip::entries(&data).map(|entries| Zip { entries, data }).ok_or("the file is damaged, or protected by a password".to_string())
    }

    fn entries(data: &[u8]) -> Option<Vec<Entry>> {
        let short = |at: usize| Some(u16::from_le_bytes(data.get(at..at + 2)?.try_into().ok()?) as usize);
        let long = |at: usize| Some(u32::from_le_bytes(data.get(at..at + 4)?.try_into().ok()?) as usize);
        let end = memchr::memmem::rfind(data, b"PK\x05\x06")?;
        let (count, mut at) = (short(end + 10)?, long(end + 16)?);
        let mut entries = Vec::with_capacity(count);
        for _ in 0..count {
            if data.get(at..at + 4)? != b"PK\x01\x02" {
                return None;
            }
            let name = data.get(at + 46..at + 46 + short(at + 28)?)?;
            entries.push(Entry {
                name: decode(name).replace('\\', "/"),
                method: short(at + 10)? as u16,
                packed: long(at + 20)?,
                size: long(at + 24)?,
                start: long(at + 42)?,
            });
            at += 46 + short(at + 28)? + short(at + 30)? + short(at + 32)?;
        }
        Some(entries)
    }

    #[cfg(test)]
    pub fn names(&self) -> Vec<String> {
        self.entries.iter().map(|e| e.name.clone()).collect()
    }

    pub fn has(&self, name: &str) -> bool {
        self.entry(name).is_some()
    }

    fn entry(&self, name: &str) -> Option<&Entry> {
        let name = name.trim_start_matches('/');
        self.entries.iter().find(|e| e.name == name).or_else(|| self.entries.iter().find(|e| e.name.eq_ignore_ascii_case(name)))
    }

    pub fn read(&self, name: &str) -> Option<Vec<u8>> {
        self.start(name, usize::MAX)
    }

    /// The first bytes of a file, without unpacking the rest.
    pub fn start(&self, name: &str, most: usize) -> Option<Vec<u8>> {
        let entry = self.entry(name)?;
        let field = |at: usize| Some(u16::from_le_bytes(self.data.get(entry.start + at..entry.start + at + 2)?.try_into().ok()?) as usize);
        let from = entry.start + 30 + field(26)? + field(28)?;
        let packed = self.data.get(from..from.checked_add(entry.packed)?)?;
        // Deflate can't make more than 1032 bytes out of one: the size written in the file may be a lie
        let size = entry.size.min(most).min(entry.packed.saturating_mul(1032));
        match entry.method {
            0 => Some(packed[..size.min(packed.len())].to_vec()),
            8 => {
                let mut out: Vec<u8> = Vec::with_capacity(size.max(1));
                unsafe {
                    let made = compression_decode_buffer(out.as_mut_ptr(), size, packed.as_ptr(), packed.len(), std::ptr::null_mut(), 0x205);
                    out.set_len(made.min(size));
                }
                Some(out)
            }
            _ => None,
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn searching_and_decoding() {
        assert_eq!(find(b"Hello heLLo", b"hello", 1), Some(6));
        assert_eq!(find(b"abc", b"abcd", 0), None);
        assert_eq!(find(b"abc", b"c", 9), None);
        assert_eq!(rfind(b"abab", b"AB", 2), Some(0));
        assert_eq!(rfind(b"abab", b"ab", 4), Some(2));
        assert_eq!(rfind(&[b"xy".as_slice(), &[b' '; 70000]].concat(), b"xy", 60000), Some(0));
        assert_eq!(decode(b"perch\xe9 5 \x80"), "perché 5 €");
    }

    #[test]
    fn damaged_archives() {
        assert!(Zip::open(Bytes::Owned(b"PK\x05\x06".to_vec())).is_err());
        assert!(Zip::open(Bytes::Owned(vec![])).is_err());
    }
}
