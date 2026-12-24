//! JSON as a tree that opens and closes. The file stays as it is: for each value we only note where it
//! starts, how many values it holds and which one it is in, 12 bytes in all.
use crate::file::{Bytes, decode, find, rfind, text_start};
use crate::term::{Input, plain, width};
use crate::ui::{Screen, Ui};
use memchr::memchr2;
use std::collections::HashMap;

const NONE: u32 = u32::MAX;

struct Node {
    /// First byte: of the key, if the value has one.
    start: u32,
    /// Values in the subtree, this one included. The next one that is not inside is `skip` further.
    skip: u32,
    parent: u32,
}

pub struct Json {
    data: Bytes,
    nodes: Vec<Node>,
    /// Closed (true) or open (false) by hand; the others are as `all_closed` says.
    folds: HashMap<u32, bool>,
    all_closed: bool,
    counts: HashMap<u32, usize>,
    /// Position of a value in its list, for each list seen: they are long to count.
    places: HashMap<u32, (u32, usize)>,
    top: u32,
    at: u32,
    rows: usize,
}

/// Skips spaces, and the comments that some programs allow.
fn space(data: &[u8], mut at: usize) -> usize {
    loop {
        while data.get(at).is_some_and(|b| matches!(b, b' ' | b'\n' | b'\r' | b'\t')) {
            at += 1;
        }
        let end = match data.get(at..at + 2) {
            Some(b"//") => memchr::memchr(b'\n', &data[at..]),
            Some(b"/*") => memchr::memmem::find(&data[at + 2..], b"*/").map(|i| i + 4),
            _ => return at,
        };
        at = end.map_or(data.len(), |i| at + i);
    }
}

/// Where a string that starts with a quote ends.
fn string_end(data: &[u8], start: usize) -> Option<usize> {
    let mut at = start + 1;
    loop {
        at += memchr2(b'"', b'\\', data.get(at..)?)?;
        if data[at] == b'"' {
            return Some(at + 1);
        }
        at += 2;
    }
}

fn is_plain(b: u8) -> bool {
    b.is_ascii_alphanumeric() || matches!(b, b'+' | b'-' | b'.')
}

fn scalar_end(data: &[u8], start: usize) -> Option<usize> {
    let end = start + data[start..].iter().position(|&b| !is_plain(b)).unwrap_or(data.len() - start);
    let word = &data[start..end];
    let number = || std::str::from_utf8(word).is_ok_and(|w| w.parse::<f64>().is_ok());
    (matches!(word, b"true" | b"false" | b"null") || word.first().is_some_and(|b| b.is_ascii_digit() || *b == b'-') && number()).then_some(end)
}

/// On a mistake says where it is, and what.
fn parse(data: &[u8]) -> Result<Vec<Node>, (usize, &'static str)> {
    if data.len() >= NONE as usize {
        return Err((0, "bigger than 4 GB"));
    }
    let mut nodes: Vec<Node> = Vec::with_capacity(data.len() / 24);
    let (mut parent, mut in_object) = (NONE, false);
    let mut at = space(data, text_start(data));
    while at < data.len() {
        let close = data[at];
        if close == b'}' || close == b']' {
            if parent == NONE {
                return Err((at, "closed, but never opened"));
            }
            if in_object != (close == b'}') {
                return Err((at, "closed with the wrong bracket"));
            }
            let count = nodes.len() as u32;
            let open = &mut nodes[parent as usize];
            open.skip = count - parent;
            parent = open.parent;
            in_object = is_object(data, &nodes, parent);
            at += 1;
        } else {
            let start = at;
            if in_object {
                if close != b'"' {
                    return Err((at, "a name in quotes was expected"));
                }
                at = space(data, string_end(data, at).ok_or((at, "the text never ends"))?);
                if data.get(at) != Some(&b':') {
                    return Err((at, "\":\" was expected"));
                }
                at = space(data, at + 1);
            }
            let node = nodes.len() as u32;
            nodes.push(Node { start: start as u32, skip: 1, parent });
            match data.get(at) {
                Some(b'{' | b'[') => {
                    (parent, in_object) = (node, data[at] == b'{');
                    at = space(data, at + 1);
                    if matches!(data.get(at), Some(b',')) {
                        return Err((at, "a value was expected"));
                    }
                    continue;
                }
                Some(b'"') => at = string_end(data, at).ok_or((at, "the text never ends"))?,
                Some(_) => at = scalar_end(data, at).ok_or((at, "a value was expected"))?,
                None => return Err((at, "a value was expected")),
            }
        }
        at = space(data, at);
        // Between the values: a comma, or nothing in files with one value per line
        match data.get(at) {
            Some(b',') if parent != NONE => at = space(data, at + 1),
            Some(b'}' | b']') | None => {}
            Some(_) if parent == NONE => {}
            Some(_) => return Err((at, "a comma was expected")),
        }
    }
    if parent != NONE {
        return Err((data.len(), "the file ends too early"));
    }
    if nodes.is_empty() {
        return Err((0, "the file is empty"));
    }
    Ok(nodes)
}

/// Where the value of a node starts, after its name if it has one.
fn value_start(data: &[u8], start: usize, keyed: bool) -> usize {
    if !keyed {
        return start;
    }
    let colon = space(data, string_end(data, start).unwrap_or(start));
    space(data, colon + 1)
}

/// If the children of this node have names.
fn is_object(data: &[u8], nodes: &[Node], node: u32) -> bool {
    let Some(n) = nodes.get(node as usize) else { return false };
    let first = data[n.start as usize];
    match first {
        b'{' => true,
        // A name comes first, so this node is itself in an object
        b'"' => data[value_start(data, n.start as usize, true)] == b'{',
        _ => false,
    }
}

fn unescape(raw: &[u8]) -> String {
    let text = decode(raw);
    let mut out = String::with_capacity(text.len());
    let mut chars = text.chars();
    let mut half = None; // first half of a character outside the first 65536
    while let Some(c) = chars.next() {
        if c != '\\' {
            out.push(c);
            continue;
        }
        match chars.next() {
            Some('n') => out.push('\n'),
            Some('t') => out.push('\t'),
            Some('r') => out.push('\r'),
            Some('b' | 'f') => {}
            Some('u') => {
                let hex: String = chars.by_ref().take(4).collect();
                let code = u32::from_str_radix(&hex, 16).unwrap_or(0xfffd);
                match (half.take(), code) {
                    (_, 0xd800..0xdc00) => half = Some(code),
                    (Some(high), 0xdc00..0xe000) => out.extend(char::from_u32(0x10000 + ((high - 0xd800) << 10) + (code - 0xdc00))),
                    _ => out.push(char::from_u32(code).unwrap_or('\u{fffd}')),
                }
            }
            Some(c) => out.push(c),
            None => {}
        }
    }
    out
}

impl Json {
    pub fn open(data: Bytes) -> Result<Json, (Bytes, usize, &'static str)> {
        match parse(&data) {
            Ok(nodes) => {
                Ok(Json { data, nodes, folds: HashMap::new(), all_closed: false, counts: HashMap::new(), places: HashMap::new(), top: 0, at: 0, rows: 1 })
            }
            Err((at, what)) => Err((data, at, what)),
        }
    }

    fn keyed(&self, i: u32) -> bool {
        is_object(&self.data, &self.nodes, self.nodes[i as usize].parent)
    }

    fn key(&self, i: u32) -> Option<String> {
        let start = self.nodes[i as usize].start as usize;
        self.keyed(i).then(|| unescape(&self.data[start + 1..string_end(&self.data, start).unwrap() - 1]))
    }

    fn value(&self, i: u32) -> usize {
        value_start(&self.data, self.nodes[i as usize].start as usize, self.keyed(i))
    }

    fn holds(&self, i: u32) -> bool {
        self.nodes[i as usize].skip > 1
    }

    fn depth(&self, i: u32) -> usize {
        std::iter::successors(Some(self.nodes[i as usize].parent), |&p| self.nodes.get(p as usize).map(|n| n.parent)).take_while(|&p| p != NONE).count()
    }

    fn closed(&self, i: u32) -> bool {
        self.folds.get(&i).copied().unwrap_or(self.all_closed && self.nodes[i as usize].parent != NONE)
    }

    fn next(&self, i: u32) -> Option<u32> {
        let next = i + if self.closed(i) { self.nodes[i as usize].skip } else { 1 };
        ((next as usize) < self.nodes.len()).then_some(next)
    }

    fn previous(&self, i: u32) -> Option<u32> {
        Some(self.visible(i.checked_sub(1)?))
    }

    /// The value itself, or the outermost closed one it is in.
    fn visible(&self, i: u32) -> u32 {
        let (mut seen, mut up) = (i, self.nodes[i as usize].parent);
        while up != NONE {
            if self.closed(up) {
                seen = up;
            }
            up = self.nodes[up as usize].parent;
        }
        seen
    }

    fn children(&self, i: u32) -> impl Iterator<Item = u32> {
        let end = i + self.nodes[i as usize].skip;
        std::iter::successors(Some(i + 1).filter(|&c| c < end), move |&c| Some(c + self.nodes[c as usize].skip).filter(|&c| c < end))
    }

    fn count(&mut self, i: u32) -> usize {
        if let Some(&count) = self.counts.get(&i) {
            return count;
        }
        let count = self.children(i).count();
        self.counts.insert(i, count);
        count
    }

    /// Position among the brothers.
    fn place(&mut self, i: u32) -> usize {
        let parent = self.nodes[i as usize].parent;
        let first = if parent == NONE { 0 } else { parent + 1 };
        let (mut at, mut place) = self.places.get(&parent).copied().unwrap_or((first, 0));
        if i < at && at - i > i - first {
            (at, place) = (first, 0);
        }
        while at < i {
            at += self.nodes[at as usize].skip;
            place += 1;
        }
        while at > i {
            // The one before is the brother that holds whatever comes just before
            at -= 1;
            while self.nodes[at as usize].parent != parent {
                at = self.nodes[at as usize].parent;
            }
            place -= 1;
        }
        self.places.insert(parent, (i, place));
        place
    }

    /// Text of a value that holds no others, with at most about `max` characters.
    fn scalar(&self, i: u32, max: usize) -> String {
        let start = self.value(i);
        match self.data[start] {
            b'"' => {
                let end = string_end(&self.data, start).unwrap() - 1;
                let mut cut = end.min((start + 1).saturating_add(max.saturating_mul(6)));
                while cut < end && self.data[cut] & 0xc0 == 0x80 {
                    cut -= 1;
                }
                unescape(&self.data[start + 1..cut])
            }
            b'{' => "{}".into(),
            b'[' => "[]".into(),
            _ => decode(&self.data[start..scalar_end(&self.data, start).unwrap()]).into_owned(),
        }
    }

    /// What is inside, on one line.
    fn summary(&self, i: u32, max: usize) -> String {
        let (open, close) = if self.data[self.value(i)] == b'{' { ('{', '}') } else { ('[', ']') };
        let mut out = String::from(open);
        for (n, child) in self.children(i).enumerate() {
            if n > 0 {
                out += ", ";
            }
            if width(&out) > max {
                return plain(&out, max.saturating_sub(2)) + "…" + &close.to_string();
            }
            if let Some(key) = self.key(child) {
                out += &(key + ": ");
            }
            let first = self.data[self.value(child)];
            out += &match (self.holds(child), first) {
                (true, b'{') => "{…}".into(),
                (true, _) => "[…]".into(),
                (_, b'"') => format!("\"{}\"", self.scalar(child, max)),
                _ => self.scalar(child, max),
            };
        }
        out.push(close);
        if width(&out) > max { plain(&out, max.saturating_sub(2)) + "…" + &close.to_string() } else { out }
    }

    fn path(&mut self) -> String {
        let mut parts = vec![];
        let mut i = self.at;
        while i != NONE {
            let parent = self.nodes[i as usize].parent;
            match self.key(i) {
                Some(key) if !key.is_empty() && key.chars().all(|c| c.is_alphanumeric() || c == '_') => parts.push(format!(".{key}")),
                Some(key) => parts.push(format!("[\"{key}\"]")),
                None if parent != NONE || self.nodes[0].skip as usize != self.nodes.len() => parts.push(format!("[{}]", self.place(i))),
                None => {}
            }
            i = parent;
        }
        parts.reverse();
        let path = parts.concat();
        path.strip_prefix('.').map(String::from).unwrap_or(path)
    }

    /// Text to copy or to read: strings without quotes, the others as they are in the file.
    fn whole(&self, i: u32) -> String {
        let start = self.value(i);
        if !self.holds(i) {
            return self.scalar(i, usize::MAX);
        }
        let (mut at, mut depth) = (start, 0);
        while at < self.data.len() {
            match self.data[at] {
                b'"' => {
                    at = string_end(&self.data, at).unwrap_or(self.data.len());
                    continue;
                }
                b'/' => {
                    at = space(&self.data, at).max(at + 1);
                    continue;
                }
                b'{' | b'[' => depth += 1,
                b'}' | b']' => depth -= 1,
                _ => {}
            }
            at += 1;
            if depth == 0 {
                break;
            }
        }
        decode(&self.data[start..at]).into_owned()
    }

    fn reveal(&mut self, i: u32) {
        let mut up = self.nodes[i as usize].parent;
        while up != NONE {
            if self.closed(up) {
                self.folds.insert(up, false);
            }
            up = self.nodes[up as usize].parent;
        }
        self.at = i;
    }

    /// Moves the window so that the current value is in it, near the middle if it was far.
    fn follow(&mut self) {
        self.top = self.visible(self.top);
        if self.at < self.top {
            let near = self.back(self.top, self.rows);
            self.top = if self.at >= near { self.at } else { self.back(self.at, self.rows / 3) };
            return self.fill();
        }
        let (mut i, mut rows) = (self.top, 1);
        while i < self.at && rows < self.rows * 2 {
            i = self.next(i).unwrap_or(self.at);
            rows += 1;
        }
        if rows > self.rows {
            let above = if i == self.at { self.rows - 1 } else { self.rows / 3 };
            self.top = self.back(self.at, above);
        }
        self.fill();
    }

    /// The last screen stays full.
    fn fill(&mut self) {
        self.top = self.top.min(self.back(self.visible(self.nodes.len() as u32 - 1), self.rows - 1));
    }

    fn back(&self, from: u32, rows: usize) -> u32 {
        (0..rows).try_fold(from, |i, _| self.previous(i).ok_or(i)).unwrap_or_else(|i| i)
    }

    fn step(&mut self, rows: isize) {
        for _ in 0..rows.unsigned_abs() {
            match if rows > 0 { self.next(self.at) } else { self.previous(self.at) } {
                Some(i) => self.at = i,
                None => break,
            }
        }
    }
}

impl Screen for Json {
    fn draw(&mut self, ui: &Ui) -> String {
        let t = &ui.theme;
        if self.rows != ui.rows() {
            self.rows = ui.rows();
            self.follow();
        }
        let cols = ui.size.cols;
        let mut out = String::new();
        let mut at = Some(self.top);
        for row in 0..self.rows {
            out += &format!("\x1b[{};1H\x1b[0m", row + 1);
            if let Some(i) = at {
                let back = if i == self.at { t.shade.back() } else { String::new() };
                let holds = self.holds(i);
                let mark = if !holds {
                    "  "
                } else if self.closed(i) {
                    "▸ "
                } else {
                    "▾ "
                };
                let start = " ".repeat((self.depth(i) * 2).min(cols / 2)) + mark;
                let single = self.nodes[i as usize].parent == NONE && self.nodes[0].skip as usize == self.nodes.len();
                let (label, color) = match self.key(i) {
                    Some(key) => (key + ": ", t.blue),
                    None if single => (String::new(), t.soft),
                    None => (format!("{}: ", self.place(i)), t.soft),
                };
                let label = plain(&label, cols / 2);
                out += &format!("{back}{}{start}{}{label}", t.soft.fore(), color.fore());
                let room = cols.saturating_sub(width(&start) + width(&label));
                let value = self.value(i);
                let (text, color) = if holds {
                    let count = self.count(i);
                    let count = if self.data[value] == b'{' { format!("{{{count}}}") } else { format!("[{count}]") };
                    let more = if self.closed(i) { format!(" {}", self.summary(i, room.saturating_sub(width(&count) + 1))) } else { String::new() };
                    (count + &more, t.soft)
                } else {
                    let color = match self.data[value] {
                        b'"' => t.green,
                        b'{' | b'[' => t.soft,
                        b't' | b'f' | b'n' => t.purple,
                        _ => t.orange,
                    };
                    match self.scalar(i, cols) {
                        text if text.is_empty() => ("\"\"".into(), t.soft),
                        text => (text.replace(['\n', '\r'], "⏎"), color),
                    }
                };
                let cut = plain(&text, room);
                let cut = if width(&text) > room { plain(&cut, room.saturating_sub(1)) + "…" } else { cut };
                out += &(color.fore() + &cut);
                at = self.next(i);
            }
            out += "\x1b[K";
        }
        let percent = self.nodes[self.at as usize].start as usize * 100 / self.data.len();
        let path = self.path();
        out + &ui.bar(&format!(" {}{}", t.text.fore(), plain(&path, cols)), &format!("{percent}%"))
    }

    fn input(&mut self, event: Input, ui: &mut Ui) {
        let at = self.at;
        match event {
            Input::Up => self.step(-1),
            Input::Down => self.step(1),
            Input::PageDown => {
                self.scroll(self.rows as isize);
                self.at = self.top;
            }
            Input::PageUp => {
                self.scroll(-(self.rows as isize));
                self.at = self.top;
            }
            Input::Left if self.holds(at) && !self.closed(at) => drop(self.folds.insert(at, true)),
            Input::Left => {
                let parent = self.nodes[at as usize].parent;
                if parent != NONE {
                    self.at = parent;
                }
            }
            Input::Right if self.holds(at) && self.closed(at) => drop(self.folds.insert(at, false)),
            Input::Right if self.holds(at) => self.at += 1,
            Input::Enter if self.holds(at) => drop(self.folds.insert(at, !self.closed(at))),
            Input::Enter => {
                let title = self.path();
                ui.show(&title, &self.whole(at));
            }
            Input::Key('y') => ui.copy(&self.whole(at)),
            Input::Key('Y') => {
                let path = self.path();
                ui.copy(&path);
            }
            Input::Key('c' | 'e') => {
                self.folds.clear();
                self.all_closed = event == Input::Key('c');
                self.at = self.visible(self.at);
            }
            Input::Mouse(0, _, y, true) if (y as usize) < self.rows => {
                let clicked = (0..y as usize).try_fold(self.top, |i, _| self.next(i));
                if let Some(i) = clicked {
                    self.at = i;
                    if self.holds(i) {
                        self.folds.insert(i, !self.closed(i));
                    }
                }
            }
            _ => return,
        }
        self.follow();
    }

    fn go(&mut self, to: usize) {
        self.at = if to == usize::MAX { self.visible(self.nodes.len() as u32 - 1) } else { 0 };
        if to != usize::MAX {
            self.step(to as isize - 1);
        }
        self.follow();
    }

    fn search(&mut self, text: &str, forward: bool, fresh: bool) -> bool {
        let needle = text.as_bytes();
        let start = |i: u32| self.nodes.get(i as usize).map_or(self.data.len(), |n| n.start as usize);
        let found = match (forward, fresh) {
            (true, _) => find(&self.data, needle, start(self.at + !fresh as u32)).or_else(|| find(&self.data, needle, 0)),
            _ => rfind(&self.data, needle, start(self.at)).or_else(|| rfind(&self.data, needle, self.data.len())),
        };
        let Some(place) = found else { return false };
        let node = self.nodes.partition_point(|n| n.start as usize <= place).max(1) - 1;
        self.reveal(node as u32);
        self.follow();
        true
    }

    fn scroll(&mut self, rows: isize) {
        for _ in 0..rows.unsigned_abs() {
            match if rows > 0 { self.next(self.top) } else { self.previous(self.top) } {
                Some(i) => self.top = i,
                None => break,
            }
        }
        self.fill();
        let bottom = (1..self.rows).try_fold(self.top, |i, _| self.next(i).ok_or(i)).unwrap_or_else(|i| i);
        self.at = self.at.clamp(self.top, bottom);
        self.at = self.visible(self.at);
    }

    fn help(&self) -> &'static [(&'static str, &'static str)] {
        &[
            ("k l · up, down", "move"),
            ("; · right", "open, or go inside"),
            ("j · left", "close, or go to the one that holds it"),
            ("enter · click", "open or close; read a long text"),
            ("c · e", "close all, open all"),
            ("y · Y", "copy the value, copy its path"),
        ]
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn json(text: &str) -> Json {
        Json::open(Bytes::Owned(text.into())).map_err(|e| (e.1, e.2)).unwrap()
    }

    #[test]
    fn a_tree() {
        let mut j = json(r#"{"a": [1, {"b": "x\u00e8\n"}, []], "c d" : null, "e": -1.5e3}"#);
        assert_eq!(j.nodes.iter().map(|n| n.skip).collect::<Vec<_>>(), [8, 5, 1, 2, 1, 1, 1, 1]);
        assert_eq!(j.scalar(4, 100), "xè\n");
        assert_eq!(j.summary(0, 80), "{a: […], c d: null, e: -1.5e3}");
        assert_eq!(j.whole(1), r#"[1, {"b": "x\u00e8\n"}, []]"#);
        j.at = 4;
        assert_eq!(j.path(), "a[1].b");
        j.folds.insert(1, true);
        assert_eq!((j.next(1), j.previous(6), j.visible(4)), (Some(6), Some(1), 1));
        assert!(j.search("X", true, true) && j.at == 4 && !j.closed(1));
        assert!(j.search("c D", true, false) && j.at == 6);
        assert!(!j.search("zz", false, false));
        assert!(j.search("a\"", true, false) && j.at == 1);
        assert!(j.search("null", false, false) && j.at == 6);
        j.at = 4;
        assert_eq!((j.place(5), j.place(3), j.place(2)), (2, 1, 0));
    }

    #[test]
    fn one_value_per_line_and_comments() {
        let mut j = json("{\"a\":1}\n{\"a\":2}\n");
        j.at = 3;
        assert_eq!(j.path(), "[1].a");
        json("// note\n{\"a\": [1, 2,], /* x */ }");
    }

    #[test]
    fn mistakes_have_a_place() {
        let bad = |text: &str| Json::open(Bytes::Owned(text.into())).err().map(|e| e.1);
        assert_eq!(bad("{\"a\": }"), Some(6));
        assert_eq!(bad("[1 2]"), Some(3));
        assert_eq!(bad("[1}"), Some(2));
        assert_eq!(bad("{\"a\": 1"), Some(7));
        assert_eq!(bad("{\"a"), Some(1));
        assert_eq!(bad("[tru]"), Some(1));
        assert_eq!(bad("]"), Some(0));
        assert_eq!(bad(""), Some(0));
        assert_eq!(bad("{\"a\":[1,\"b\":2]}"), Some(12 - 1));
        // Deep, but it doesn't call itself
        json(&("[".repeat(100_000) + &"]".repeat(100_000)));
    }
}
