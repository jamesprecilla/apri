//! A small XML reader, enough for the files of Office. It copies nothing until asked.
use crate::file::decode;
use memchr::memchr;
use std::borrow::Cow;

pub enum Token<'a> {
    /// Name without prefix, attributes as written, closed at once.
    Open(&'a [u8], &'a [u8], bool),
    Close(&'a [u8]),
    Text(&'a [u8]),
}

pub struct Reader<'a> {
    pub data: &'a [u8],
    pub at: usize,
}

fn local(name: &[u8]) -> &[u8] {
    memchr(b':', name).map_or(name, |i| &name[i + 1..])
}

impl<'a> Iterator for Reader<'a> {
    type Item = Token<'a>;

    #[inline]
    fn next(&mut self) -> Option<Token<'a>> {
        loop {
            let rest = &self.data[self.at.min(self.data.len())..];
            if *rest.first()? != b'<' {
                let end = memchr(b'<', rest).unwrap_or(rest.len());
                self.at += end;
                return Some(Token::Text(&rest[..end]));
            }
            if rest.starts_with(b"<!--") {
                self.at += memchr::memmem::find(rest, b"-->")? + 3;
                continue;
            }
            if rest.starts_with(b"<![CDATA[") {
                let end = memchr::memmem::find(rest, b"]]>")?;
                self.at += end + 3;
                return Some(Token::Text(&rest[9..end]));
            }
            let mut end = memchr(b'>', rest)?;
            // A ">" inside an attribute doesn't end the tag
            while memchr::memchr_iter(b'"', &rest[..end]).count() % 2 == 1 {
                end += 1 + memchr(b'>', &rest[end + 1..])?;
            }
            self.at += end + 1;
            return Some(match rest[1] {
                b'?' | b'!' => continue,
                b'/' => Token::Close(local(&rest[2..end])),
                _ => {
                    let closed = rest[end - 1] == b'/';
                    let tag = &rest[1..end - closed as usize];
                    let name = tag.iter().position(|b| b.is_ascii_whitespace()).unwrap_or(tag.len());
                    Token::Open(local(&tag[..name]), &tag[name..], closed)
                }
            });
        }
    }
}

/// The attributes of a tag, with their names as written.
pub fn attrs(mut text: &[u8]) -> impl Iterator<Item = (&[u8], &[u8])> {
    std::iter::from_fn(move || {
        let equal = memchr(b'=', text)?;
        let name = text[..equal].trim_ascii();
        let rest = text[equal + 1..].trim_ascii_start();
        let quote = *rest.first()?;
        let end = memchr(quote, &rest[1..])? + 1;
        text = &rest[end + 1..];
        Some((name, &rest[1..end]))
    })
}

pub fn attr<'a>(text: &'a [u8], name: &str) -> Option<&'a [u8]> {
    attrs(text).find(|a| a.0 == name.as_bytes()).map(|a| a.1)
}

/// Text with `&amp;` and the others replaced.
pub fn unescape(bytes: &[u8]) -> Cow<'_, str> {
    let text = decode(bytes);
    if !text.contains('&') {
        return text;
    }
    let mut out = String::with_capacity(text.len());
    let mut parts = text.split('&');
    out += parts.next().unwrap_or("");
    for part in parts {
        let (name, rest) = part.split_once(';').unwrap_or(("", part));
        let code = |n: &str| match n.strip_prefix(['x', 'X']) {
            Some(hex) => u32::from_str_radix(hex, 16).ok(),
            None => n.parse().ok(),
        };
        match name {
            "amp" => out.push('&'),
            "lt" => out.push('<'),
            "gt" => out.push('>'),
            "quot" => out.push('"'),
            "apos" => out.push('\''),
            _ => match name.strip_prefix('#').and_then(code).and_then(char::from_u32) {
                Some(c) => out.push(c),
                None => {
                    out.push('&');
                    out += part;
                    continue;
                }
            },
        }
        out += rest;
    }
    Cow::Owned(out)
}

/// An element with everything inside it.
#[derive(Clone, Default, Debug)]
pub struct Node {
    pub name: String,
    pub attrs: Vec<(String, String)>,
    pub nodes: Vec<Node>,
    /// Text directly inside.
    pub text: String,
}

impl Node {
    /// The first element of a document; empty if there is none.
    pub fn parse(data: &[u8]) -> Node {
        Node::tree(data, false)
    }

    /// Like `parse`, but each piece of text is a node without a name, in its place among the others.
    /// It reads simple HTML too.
    pub fn mixed(data: &[u8]) -> Node {
        Node::tree(data, true)
    }

    fn tree(data: &[u8], mixed: bool) -> Node {
        let mut open = vec![Node::default()];
        for token in (Reader { data, at: 0 }) {
            match token {
                Token::Open(name, list, closed) => {
                    let attrs = attrs(list).map(|(k, v)| (decode(k).into_owned(), unescape(v).into_owned())).collect();
                    let node = Node { name: decode(name).into_owned(), attrs, ..Node::default() };
                    // Nobody nests this much, except to break who reads
                    // The tags of HTML that nobody closes
                    let alone = mixed && matches!(name, b"br" | b"meta" | b"hr" | b"img" | b"link" | b"col");
                    if closed || alone || open.len() > 200 {
                        open.last_mut().unwrap().nodes.push(node);
                    } else {
                        open.push(node);
                    }
                }
                Token::Close(name) => {
                    if open.len() > 1 && open.last().unwrap().name.as_bytes() == name.trim_ascii_end() {
                        let node = open.pop().unwrap();
                        open.last_mut().unwrap().nodes.push(node);
                    }
                }
                Token::Text(text) if mixed => {
                    let text = unescape(text).into_owned();
                    open.last_mut().unwrap().nodes.push(Node { text, ..Node::default() });
                }
                Token::Text(text) => open.last_mut().unwrap().text += &unescape(text),
            }
        }
        while open.len() > 1 {
            let node = open.pop().unwrap();
            open.last_mut().unwrap().nodes.push(node);
        }
        open.pop().unwrap().nodes.into_iter().find(|n| !n.name.is_empty()).unwrap_or_default()
    }

    pub fn child(&self, name: &str) -> Option<&Node> {
        self.nodes.iter().find(|n| n.name == name)
    }

    /// Follows names from an element to the one inside it.
    pub fn path(&self, names: &[&str]) -> Option<&Node> {
        names.iter().try_fold(self, |node, name| node.child(name))
    }

    pub fn all<'a>(&'a self, name: &'a str) -> impl Iterator<Item = &'a Node> {
        self.nodes.iter().filter(move |n| n.name == name)
    }

    /// The first element with this name at any depth.
    pub fn find(&self, name: &str) -> Option<&Node> {
        self.nodes.iter().find_map(|n| if n.name == name { Some(n) } else { n.find(name) })
    }

    /// An attribute, by the name without prefix or by the whole one.
    pub fn attr(&self, name: &str) -> Option<&str> {
        let same = |k: &str| k == name || k.rsplit_once(':').is_some_and(|(_, k)| k == name);
        self.attrs.iter().find(|a| a.0 == name).or_else(|| self.attrs.iter().find(|a| same(&a.0))).map(|a| a.1.as_str())
    }

    /// Nothing in these files is larger than this, except by mistake.
    pub fn number(&self, name: &str) -> Option<f64> {
        self.attr(name)?.trim_end_matches('%').parse().ok().filter(|v: &f64| v.abs() < 1e12)
    }

    /// Attribute "val" of a child, the way Word and Excel write most settings.
    pub fn val(&self, child: &str) -> Option<&str> {
        self.child(child)?.attr("val")
    }

    /// A setting such as `<w:b/>`: there, and not turned off.
    pub fn on(&self, child: &str) -> Option<bool> {
        self.child(child).map(|n| !matches!(n.attr("val"), Some("0" | "false" | "off" | "none")))
    }
}

/// Links from a part of an Office file to the others: id, target, type.
pub fn relations(zip: &crate::file::Zip, part: &str) -> Vec<(String, String, String)> {
    let (folder, name) = part.rsplit_once('/').unwrap_or(("", part));
    let Some(data) = zip.read(&format!("{folder}/_rels/{name}.rels")) else { return vec![] };
    let field = |node: &Node, name: &str| node.attr(name).unwrap_or("").to_string();
    let link = |node: &Node| {
        let target = field(node, "Target");
        let target = if node.attr("TargetMode") == Some("External") { target } else { join(folder, &target) };
        (field(node, "Id"), target, field(node, "Type").rsplit('/').next().unwrap_or("").to_string())
    };
    Node::parse(&data).nodes.iter().map(link).collect()
}

fn join(folder: &str, target: &str) -> String {
    let mut path: Vec<&str> = if target.starts_with('/') { vec![] } else { folder.split('/').filter(|p| !p.is_empty()).collect() };
    for part in target.split('/') {
        match part {
            "" | "." => {}
            ".." => drop(path.pop()),
            part => path.push(part),
        }
    }
    path.join("/")
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_tree() {
        let node = Node::parse(b"<?xml version='1.0'?><!-- <no> --><w:p a='1' w:b=\"x &gt; > y\"><w:t>caf&#233; &amp; <![CDATA[<b>]]></w:t><w:br/></w:p>");
        assert_eq!((node.name.as_str(), node.attr("b"), node.attr("w:b")), ("p", Some("x > > y"), Some("x > > y")));
        assert_eq!(node.child("t").unwrap().text, "café & <b>");
        assert_eq!(node.nodes.len(), 2);
        let node = Node::mixed(b"<!DOCTYPE html>\n<p>one <b>two</b><br> three</p>");
        assert_eq!(node.nodes.iter().map(|n| n.name.as_str()).collect::<Vec<_>>(), ["", "b", "br", ""]);
        assert_eq!(join("ppt/slides", "../media/a.png"), "ppt/media/a.png");
        assert_eq!(join("ppt", "/xl/b.xml"), "xl/b.xml");
    }

    #[test]
    fn broken_files_do_not_stop_it() {
        for text in ["", "<", "<a", "<a b='", "</a></a>", "<a><b></a>", "<a><!-- ", "&&;&#xffffffff;", "<a b=c d>"] {
            Node::parse(text.as_bytes());
        }
        Node::parse("<a>".repeat(100_000).as_bytes());
    }
}
