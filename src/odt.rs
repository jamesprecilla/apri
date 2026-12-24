//! Text documents of LibreOffice.
use crate::file::Zip;
use crate::mac::Album;
use crate::prose::{Block, Cell, Look, Paragraph, Prose, Shape, collapse, number, visible};
use crate::term::{Rgb, Theme, width};
use crate::text::{Line, Style};
use crate::xml::Node;
use std::collections::HashMap;
use std::sync::Arc;

struct Level {
    /// Empty for a bullet.
    kind: String,
    before: String,
    after: String,
    start: usize,
    /// How many levels are shown: 2 for "1.2".
    shown: usize,
}

struct Reader<'a> {
    zip: &'a Zip,
    theme: Theme,
    styles: HashMap<String, Shape>,
    lists: HashMap<String, Vec<Level>>,
    /// Where each list has arrived, for those that go on later.
    counts: HashMap<String, Vec<usize>>,
    /// Width of the text on the page, in twentieths of a point.
    page: f64,
    figures: Vec<(Vec<u8>, f64, f64)>,
    notes: Vec<Vec<Block>>,
}

pub fn open(zip: &Zip, theme: Theme) -> Result<Prose, String> {
    let content = Node::mixed(&zip.read("content.xml").ok_or("there is no document in this file")?);
    let looks = zip.read("styles.xml").map(|data| Node::mixed(&data)).unwrap_or_default();
    let body = content.path(&["body", "text"]).ok_or("there is no text in this document, or it has a password")?;
    let groups = [looks.child("styles"), looks.child("automatic-styles"), content.child("automatic-styles")];
    let nodes: Vec<&Node> = groups.into_iter().flatten().flat_map(|g| &g.nodes).collect();
    let page = looks.find("page-layout-properties").map_or(9638.0, |p| {
        let side = |name: &str| p.attr(name).and_then(twips).unwrap_or(0.0);
        side("page-width") - side("margin-left") - side("margin-right")
    });
    let mut reader = Reader {
        zip,
        theme,
        styles: styles(&nodes, &theme),
        lists: nodes.iter().filter(|n| n.name == "list-style").filter_map(|n| Some((n.attr("name")?.to_string(), levels(n)))).collect(),
        counts: HashMap::new(),
        page: page.max(1000.0),
        figures: vec![],
        notes: vec![],
    };
    let mut blocks = vec![];
    reader.blocks(body, &mut blocks);
    if !reader.notes.is_empty() {
        blocks.push(Block::Rule);
        blocks.extend(reader.notes.into_iter().flatten());
    }
    Ok(Prose::new(blocks, reader.figures, &theme))
}

/// A measure such as "2.5cm", in twentieths of a point.
fn twips(text: &str) -> Option<f64> {
    let cut = text.find(|c: char| c.is_ascii_alphabetic() || c == '%')?;
    let unit = match &text[cut..] {
        "in" => 1440.0,
        "cm" => 1440.0 / 2.54,
        "mm" => 144.0 / 2.54,
        "pt" => 20.0,
        "pc" => 240.0,
        "px" => 15.0,
        _ => return None,
    };
    Some(text[..cut].trim().parse::<f64>().ok()? * unit)
}

fn styles(nodes: &[&Node], theme: &Theme) -> HashMap<String, Shape> {
    let named: HashMap<&str, &Node> = nodes.iter().filter(|n| n.name == "style").filter_map(|n| Some((n.attr("name")?, *n))).collect();
    let find = |name: &str| {
        let mut shape = Shape::default();
        let mut next = named.get(name);
        // A style may be based on itself, by mistake
        for _ in 0..12 {
            let Some(node) = next else { break };
            shape = shape.over(&own(node, theme));
            next = node.attr("parent-style-name").and_then(|n| named.get(n));
        }
        shape
    };
    named.keys().map(|name| (name.to_string(), find(name))).collect()
}

/// What a style says, without the one it is based on.
fn own(node: &Node, theme: &Theme) -> Shape {
    let empty = Node::default();
    let (letters, shape) = (node.child("text-properties").unwrap_or(&empty), node.child("paragraph-properties").unwrap_or(&empty));
    let line = |name: &str| letters.attr(name).map(|v| v != "none");
    let color = |text: &str| u32::from_str_radix(text.strip_prefix('#')?, 16).ok().map(Rgb::hex);
    let length = |name: &str| shape.attr(name).and_then(twips).map(|v| v as i32);
    Shape {
        look: Look {
            bold: letters.attr("font-weight").map(|w| w == "bold" || w.parse::<u32>().is_ok_and(|w| w >= 600)),
            italic: letters.attr("font-style").map(|s| s != "normal"),
            underline: line("text-underline-style"),
            strike: line("text-line-through-style").or(line("text-line-through-type")),
            caps: letters.attr("text-transform").map(|t| t == "uppercase"),
            hidden: letters.attr("display").map(|d| d == "none"),
            color: letters.attr("color").map(|c| color(c).filter(|c| visible(*c, theme))),
            // Only what looks like a highlighter: the text over it will be dark
            back: letters.attr("background-color").map(|c| color(c).filter(|c| c.0 as u32 + c.1 as u32 + c.2 as u32 > 380 && *c != Rgb::hex(0xffffff))),
        },
        title: (node.attr("name") == Some("Title")).then_some(1),
        list: node.attr("list-style-name").filter(|n| !n.is_empty()).map(String::from),
        align: shape.attr("text-align").map(|a| match a {
            "center" => 1,
            "end" | "right" => 2,
            _ => 0,
        }),
        left: length("margin-left"),
        before: length("margin-top"),
        after: length("margin-bottom"),
        close: shape.attr("contextual-spacing").map(|c| c == "true"),
        ..Shape::default()
    }
}

fn levels(list: &Node) -> Vec<Level> {
    let level = |n: &Node| {
        let text = |name: &str| n.attr(name).unwrap_or("").to_string();
        let kind = match n.attr("num-format").unwrap_or("") {
            "a" => "lowerLetter",
            "A" => "upperLetter",
            "i" => "lowerRoman",
            "I" => "upperRoman",
            "" => "none",
            _ => "decimal",
        };
        let count = |name: &str| n.number(name).map_or(1, |v| v as usize);
        Level {
            kind: if n.name == "list-level-style-number" { kind.into() } else { String::new() },
            before: text("num-prefix"),
            after: text("num-suffix"),
            start: count("start-value"),
            shown: count("display-levels").clamp(1, 10),
        }
    };
    list.nodes.iter().filter(|n| n.name.starts_with("list-level-style")).take(10).map(level).collect()
}

impl Reader<'_> {
    fn blocks(&mut self, node: &Node, out: &mut Vec<Block>) {
        for child in &node.nodes {
            match child.name.as_str() {
                "p" | "h" => self.paragraph(child, None, 0, out),
                "list" => {
                    let name = child.attr("style-name").unwrap_or("").to_string();
                    let mut counts = match child.attr("continue-numbering") == Some("true") || child.attr("continue-list").is_some() {
                        true => self.counts.get(&name).cloned().unwrap_or_default(),
                        false => vec![],
                    };
                    self.list(child, &name, 0, &mut counts, out);
                    self.counts.insert(name, counts);
                }
                "table" => {
                    let mut rows = vec![];
                    self.rows(child, &mut rows);
                    out.push(Block::Table(rows, vec![]));
                }
                "frame" => self.frame(child, out),
                "section" | "table-of-content" | "illustration-index" | "table-index" | "alphabetical-index" | "user-index" | "bibliography" | "index-body"
                | "index-title" | "text-box" | "g" | "custom-shape" => self.blocks(child, out),
                _ => {}
            }
        }
    }

    fn list(&mut self, node: &Node, name: &str, depth: usize, counts: &mut Vec<usize>, out: &mut Vec<Block>) {
        let name = node.attr("style-name").unwrap_or(name);
        for item in node.nodes.iter().filter(|n| n.name == "list-item" || n.name == "list-header") {
            let mut mark = None;
            if item.name == "list-item" {
                let levels = self.lists.get(name).map_or(&[][..], |l| l);
                let start = |i: usize| levels.get(i).map_or(1, |l| l.start);
                (counts.len()..=depth).for_each(|i| counts.push(start(i) - usize::from(start(i) > 0)));
                counts.truncate(depth + 1);
                counts[depth] = item.number("start-value").map_or(counts[depth] + 1, |v| v as usize);
                mark = Some(match levels.get(depth).filter(|l| !l.kind.is_empty()) {
                    None => ["•", "◦", "▪"][depth % 3].to_string(),
                    Some(level) => {
                        let first = (depth + 1).saturating_sub(level.shown);
                        let part = |i: usize| number(counts[i], levels.get(i).map_or("decimal", |l| &l.kind));
                        level.before.clone() + &(first..=depth).map(part).collect::<Vec<_>>().join(".") + &level.after
                    }
                });
            }
            for child in &item.nodes {
                match child.name.as_str() {
                    "p" | "h" => self.paragraph(child, mark.take().as_deref(), depth * 2 + 2, out),
                    "list" if depth < 9 => self.list(child, name, depth + 1, counts, out),
                    "" | "list" => {}
                    _ => self.blocks(&Node { nodes: vec![child.clone()], ..Node::default() }, out),
                }
            }
        }
    }

    fn rows(&mut self, node: &Node, rows: &mut Vec<Vec<Cell>>) {
        for child in &node.nodes {
            match child.name.as_str() {
                "table-row" => {
                    let mut cells: Vec<Cell> = vec![];
                    // Columns already taken by the cell before
                    let mut taken = 0;
                    for cell in &child.nodes {
                        match cell.name.as_str() {
                            "table-cell" => {
                                let mut blocks = vec![];
                                self.blocks(cell, &mut blocks);
                                let span = cell.number("number-columns-spanned").map_or(1, |s| s as usize).clamp(1, 100);
                                taken = span - 1;
                                cells.push(Cell { blocks, span });
                            }
                            "covered-table-cell" if taken > 0 => taken -= 1,
                            "covered-table-cell" => cells.push(Cell { blocks: vec![], span: 1 }),
                            _ => {}
                        }
                    }
                    rows.push(cells);
                }
                "table-header-rows" | "table-rows" | "table-row-group" => self.rows(child, rows),
                _ => {}
            }
        }
    }

    /// In a list the first paragraph of an item has a mark, the others only its indent.
    fn paragraph(&mut self, node: &Node, mark: Option<&str>, indent: usize, out: &mut Vec<Block>) {
        let name = node.attr("style-name").unwrap_or("");
        let shape = self.styles.get(name).cloned().unwrap_or_default();
        let title = if node.name == "h" { node.number("outline-level").map_or(1, |l| l.clamp(1.0, 9.0) as u8) } else { shape.title.unwrap_or(0) };
        let mut p = Paragraph {
            align: shape.align.unwrap_or(0),
            title,
            before: shape.before.unwrap_or(0),
            after: shape.after.unwrap_or(0),
            style: if shape.close == Some(true) { name.into() } else { String::new() },
            ..Paragraph::default()
        };
        p.indent = if indent > 0 { indent } else { (shape.left.unwrap_or(0).max(0) / 140).min(30) as usize };
        if let Some(mark) = mark.filter(|m| !m.is_empty()) {
            p.first.push(&format!("{mark} "), &Style { color: Some(self.theme.blue), ..Style::default() });
            p.indent -= 2;
        }
        let mut look = shape.look;
        if title > 0 {
            (look.color, look.bold) = (None, Some(true));
        }
        let mut after = vec![];
        self.runs(node, &look, None, &mut p.line, &mut after);
        if title > 0 {
            let color = if title <= 2 { Some(self.theme.blue) } else { None };
            p.line.styles.iter_mut().for_each(|s| s.1.color = color);
        }
        if !p.line.text.trim().is_empty() || after.is_empty() {
            out.push(Block::Text(p));
        }
        out.extend(after);
    }

    fn runs(&mut self, node: &Node, look: &Look, link: Option<&Arc<str>>, line: &mut Line, after: &mut Vec<Block>) {
        let mut style = look.style(&self.theme);
        if let Some(link) = link {
            style = Style { link: Some(link.clone()), underline: true, color: Some(self.theme.blue), ..style };
        }
        for child in &node.nodes {
            match child.name.as_str() {
                "" if look.hidden == Some(true) => {}
                "" if look.caps == Some(true) => collapse(&child.text.to_uppercase(), line, &style),
                "" => collapse(&child.text, line, &style),
                "s" => line.push(&" ".repeat(child.number("c").map_or(1, |c| c as usize).min(200)), &style),
                "tab" => line.push(&" ".repeat(4 - width(&line.text) % 4), &style),
                "line-break" => line.push("\n", &style),
                "a" => self.runs(child, look, child.attr("href").map(Arc::from).as_ref(), line, after),
                "span" => {
                    let own = child.attr("style-name").and_then(|n| self.styles.get(n)).map(|s| s.look.clone()).unwrap_or_default();
                    self.runs(child, &own.over(look), link, line, after);
                }
                "note" => {
                    let place = self.notes.len();
                    self.notes.push(vec![]);
                    line.push(&format!("[{}]", place + 1), &Style { color: Some(self.theme.blue), ..Style::default() });
                    let mut note = vec![];
                    if let Some(body) = child.child("note-body") {
                        self.blocks(body, &mut note);
                    }
                    if let Some(Block::Text(p)) = note.first_mut() {
                        p.indent = 0;
                        p.first.push(&format!("[{}] ", place + 1), &Style { color: Some(self.theme.soft), ..Style::default() });
                    }
                    self.notes[place] = note;
                }
                "frame" => self.frame(child, after),
                "custom-shape" | "g" => self.blocks(child, after),
                "annotation" | "annotation-end" | "ruby-text" => {}
                _ => self.runs(child, look, link, line, after),
            }
        }
    }

    fn frame(&mut self, node: &Node, out: &mut Vec<Block>) {
        // The same picture may be there in more formats
        let read = |image: &Node| {
            let data = self.zip.read(image.attr("href")?.trim_start_matches("./"))?;
            let size = Album::read(&data)?.size(0)?;
            Some((data, size))
        };
        if let Some((data, (w, h))) = node.all("image").find_map(read) {
            let side = |name: &str| node.attr(name).and_then(twips).filter(|v| *v > 0.0);
            let (w, h) = side("width").zip(side("height")).unwrap_or((w * 15.0, h * 15.0));
            self.figures.push((data, h / w, (w / self.page).min(1.0)));
            out.push(Block::Picture(self.figures.len() - 1));
        }
        self.blocks(node, out);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn measures() {
        assert_eq!((twips("1in"), twips("2.54cm"), twips("12pt"), twips("50%"), twips("")), (Some(1440.0), Some(1440.0), Some(240.0), None, None));
    }
}
