//! Word documents.
use crate::file::Zip;
use crate::mac::Album;
use crate::prose::{Block, Cell, Look, Paragraph, Prose, Shape, number, visible};
use crate::term::{Rgb, Theme, width};
use crate::text::{Line, Style};
use crate::xml::{Node, relations};
use std::collections::HashMap;
use std::sync::Arc;

fn read_look(node: Option<&Node>, theme: &Theme) -> Look {
    let Some(n) = node else { return Look::default() };
    let highlight = |name: &str| match name {
        "none" => None,
        "yellow" => Some(Rgb::hex(0xf9e2af)),
        "green" | "darkGreen" => Some(Rgb::hex(0xa6e3a1)),
        "cyan" | "blue" | "darkBlue" | "darkCyan" => Some(Rgb::hex(0x89dceb)),
        "red" | "magenta" | "darkRed" | "darkMagenta" => Some(Rgb::hex(0xf5c2e7)),
        _ => Some(theme.shade),
    };
    Look {
        bold: n.on("b"),
        italic: n.on("i"),
        underline: n.on("u"),
        strike: n.on("strike").or(n.on("dstrike")),
        caps: n.on("caps"),
        hidden: n.on("vanish"),
        color: n.val("color").map(|c| u32::from_str_radix(c, 16).ok().map(Rgb::hex).filter(|c| visible(*c, theme))),
        back: n.val("highlight").map(highlight),
    }
}

fn read_shape(p: Option<&Node>, look: Look) -> Shape {
    let Some(p) = p else { return Shape { look, ..Shape::default() } };
    let number = |child: &str, name: &str| p.child(child)?.number(name).map(|v| v as i32);
    Shape {
        look,
        title: p.val("outlineLvl").and_then(|v| v.parse::<u8>().ok()).map(|v| if v < 9 { v + 1 } else { 0 }),
        list: p.path(&["numPr", "numId"]).and_then(|n| n.attr("val")).map(String::from),
        level: p.path(&["numPr", "ilvl"]).and_then(|n| n.attr("val")?.parse().ok()),
        align: p.val("jc").map(|v| match v {
            "center" => 1,
            "right" | "end" => 2,
            _ => 0,
        }),
        left: number("ind", "left").or(number("ind", "start")),
        hanging: number("ind", "hanging").or(number("ind", "firstLine").map(|v| -v)),
        before: number("spacing", "before"),
        after: number("spacing", "after"),
        close: p.on("contextualSpacing"),
    }
}

struct Level {
    kind: String,
    text: String,
    start: usize,
    left: Option<i32>,
    hanging: Option<i32>,
}

/// What is needed to read the body of the document.
struct Reader<'a> {
    zip: &'a Zip,
    theme: Theme,
    styles: HashMap<String, Shape>,
    normal: Shape,
    /// The levels of each list, and which count they share.
    lists: HashMap<String, (String, Vec<Level>)>,
    counts: HashMap<String, Vec<usize>>,
    links: HashMap<String, String>,
    /// Width of the text on the page, in the units of the pictures (914400 per inch).
    page: f64,
    figures: Vec<(Vec<u8>, f64, f64)>,
    notes: Vec<(String, String)>,
}

pub fn open(zip: &Zip, theme: Theme) -> Result<Prose, String> {
    let part = relations(zip, "").into_iter().find(|r| r.2 == "officeDocument").map_or("word/document.xml".into(), |r| r.1);
    let document = Node::parse(&zip.read(&part).ok_or("there is no document in this file")?);
    let body = document.child("body").ok_or("there is no text in this document")?;
    let links = relations(zip, &part);
    let read = |kind: &str| links.iter().find(|r| r.2 == kind).and_then(|r| zip.read(&r.1)).map(|data| Node::parse(&data)).unwrap_or_default();
    let (styles, normal) = styles(&read("styles"), &theme);
    let size = |names: [&str; 2]| document.find("sectPr")?.child(names[0])?.number(names[1]);
    let page = size(["pgSz", "w"]).unwrap_or(11906.0) - size(["pgMar", "left"]).unwrap_or(1134.0) - size(["pgMar", "right"]).unwrap_or(1134.0);
    let mut reader = Reader {
        zip,
        theme,
        styles,
        normal,
        lists: lists(&read("numbering")),
        counts: HashMap::new(),
        links: links.iter().map(|r| (r.0.clone(), r.1.clone())).collect(),
        page: page.max(1000.0) * 635.0,
        figures: vec![],
        notes: vec![],
    };
    let mut blocks = vec![];
    reader.blocks(body, &mut blocks);
    if !reader.notes.is_empty() {
        blocks.push(Block::Rule);
        let (feet, ends) = (read("footnotes"), read("endnotes"));
        for (i, (kind, id)) in std::mem::take(&mut reader.notes).into_iter().enumerate() {
            let list = if kind == "footnote" { &feet } else { &ends };
            let mut note = vec![];
            if let Some(node) = list.all(&kind).find(|n| n.attr("id") == Some(&id)) {
                reader.blocks(node, &mut note);
            }
            if let Some(Block::Text(p)) = note.first_mut() {
                p.first.push(&format!("[{}] ", i + 1), &Style { color: Some(theme.soft), ..Style::default() });
            }
            blocks.extend(note);
        }
    }
    Ok(Prose::new(blocks, reader.figures, &theme))
}

fn styles(root: &Node, theme: &Theme) -> (HashMap<String, Shape>, Shape) {
    let own = |n: &Node| read_shape(n.child("pPr"), read_look(n.child("rPr"), theme));
    let base = |names: [&str; 3]| root.path(&names);
    let normal = read_shape(base(["docDefaults", "pPrDefault", "pPr"]), read_look(base(["docDefaults", "rPrDefault", "rPr"]), theme));
    let nodes: HashMap<&str, &Node> = root.all("style").filter_map(|n| Some((n.attr("styleId")?, n))).collect();
    let mut out = HashMap::new();
    let mut default = normal.clone();
    for (id, node) in &nodes {
        let mut shape = Shape::default();
        let mut next = Some(*node);
        // A style may be based on itself, by mistake
        for _ in 0..12 {
            let Some(node) = next else { break };
            let name = node.val("name").unwrap_or("").to_lowercase();
            let mut one = own(node);
            one.title = match name.as_str() {
                "title" => Some(1),
                name => name.strip_prefix("heading ").and_then(|n| n.parse().ok()).or(one.title),
            };
            shape = shape.over(&one);
            next = node.val("basedOn").and_then(|id| nodes.get(id).copied());
        }
        let is_character = node.attr("type") == Some("character");
        if node.attr("default") == Some("1") && node.attr("type") == Some("paragraph") {
            default = shape.clone().over(&normal);
        }
        out.insert(id.to_string(), if is_character { shape } else { shape.over(&normal) });
    }
    (out, default)
}

fn lists(root: &Node) -> HashMap<String, (String, Vec<Level>)> {
    let level = |n: &Node| Level {
        kind: n.val("numFmt").unwrap_or("decimal").into(),
        text: n.val("lvlText").unwrap_or("").into(),
        start: n.val("start").and_then(|v| v.parse().ok()).unwrap_or(1),
        left: n.path(&["pPr", "ind"]).and_then(|i| i.number("left").or(i.number("start"))).map(|v| v as i32),
        hanging: n.path(&["pPr", "ind"]).and_then(|i| i.number("hanging")).map(|v| v as i32),
    };
    let list = |num: &Node| {
        let shared = num.val("abstractNumId")?;
        let base = root.all("abstractNum").find(|n| n.attr("abstractNumId") == Some(shared))?;
        let mut levels: Vec<Level> = base.all("lvl").map(level).collect();
        let mut count = shared.to_string();
        for change in num.all("lvlOverride") {
            let i: usize = change.attr("ilvl")?.parse().ok()?;
            if let (Some(level), Some(start)) = (levels.get_mut(i), change.val("startOverride").and_then(|v| v.parse().ok())) {
                level.start = start;
                count = format!("n{}", num.attr("numId")?);
            }
        }
        Some((num.attr("numId")?.to_string(), (count, levels)))
    };
    root.all("num").filter_map(list).collect()
}

impl Reader<'_> {
    fn blocks(&mut self, node: &Node, out: &mut Vec<Block>) {
        for child in &node.nodes {
            match child.name.as_str() {
                "p" => self.paragraph(child, out),
                "tbl" => {
                    let grid = child.child("tblGrid").map_or(vec![], |g| g.all("gridCol").map(|c| c.number("w").unwrap_or(0.0) as usize).collect());
                    let mut rows = vec![];
                    self.rows(child, &mut rows);
                    let first = child.path(&["tblPr", "tblLook"]);
                    let bold = first.is_some_and(|l| {
                        l.attr("firstRow") == Some("1") || l.attr("val").and_then(|v| u32::from_str_radix(v, 16).ok()).is_some_and(|v| v & 0x20 != 0)
                    });
                    if bold && rows.len() > 1 {
                        for block in rows[0].iter_mut().flat_map(|c: &mut Cell| &mut c.blocks) {
                            if let Block::Text(p) = block {
                                p.line.styles.iter_mut().for_each(|s| s.1.bold = true);
                            }
                        }
                    }
                    out.push(Block::Table(rows, grid));
                }
                "sdt" => {
                    if let Some(content) = child.child("sdtContent") {
                        self.blocks(content, out);
                    }
                }
                "ins" | "customXml" | "smartTag" | "moveTo" => self.blocks(child, out),
                _ => {}
            }
        }
    }

    fn rows(&mut self, table: &Node, rows: &mut Vec<Vec<Cell>>) {
        for child in &table.nodes {
            match child.name.as_str() {
                "tr" => {
                    let mut cells = vec![];
                    self.cells(child, &mut cells);
                    rows.push(cells);
                }
                "sdt" => {
                    if let Some(content) = child.child("sdtContent") {
                        self.rows(content, rows);
                    }
                }
                "ins" | "customXml" => self.rows(child, rows),
                _ => {}
            }
        }
    }

    fn cells(&mut self, row: &Node, cells: &mut Vec<Cell>) {
        for child in &row.nodes {
            match child.name.as_str() {
                "tc" => {
                    let mut blocks = vec![];
                    self.blocks(child, &mut blocks);
                    let span = child.path(&["tcPr", "gridSpan"]).and_then(|s| s.attr("val")?.parse().ok()).unwrap_or(1);
                    cells.push(Cell { blocks, span: usize::clamp(span, 1, 100) });
                }
                "sdt" => {
                    if let Some(content) = child.child("sdtContent") {
                        self.cells(content, cells);
                    }
                }
                _ => {}
            }
        }
    }

    fn paragraph(&mut self, node: &Node, out: &mut Vec<Block>) {
        let own = node.child("pPr");
        let id = own.and_then(|p| p.val("pStyle")).unwrap_or("").to_string();
        let base = self.styles.get(&id).unwrap_or(&self.normal).clone();
        let shape = read_shape(own, Look::default()).over(&base);
        let mut p = Paragraph {
            align: shape.align.unwrap_or(0),
            title: shape.title.unwrap_or(0),
            before: shape.before.unwrap_or(0),
            after: shape.after.unwrap_or(0),
            style: if shape.close == Some(true) { id } else { String::new() },
            ..Paragraph::default()
        };
        let (mut left, mut hanging) = (shape.left, shape.hanging);
        let level = shape.level.unwrap_or(0).min(8);
        if let Some((count, levels)) = shape.list.as_ref().and_then(|id| self.lists.get(id))
            && let Some(here) = levels.get(level)
        {
            let counts = self.counts.entry(count.clone()).or_insert_with(|| vec![0; 9]);
            counts[level] = if counts[level] == 0 { here.start } else { counts[level] + 1 };
            counts[level + 1..].fill(0);
            let mark = if here.kind == "bullet" {
                // The font of the bullets is a matter of Word
                ["•", "◦", "▪"][level % 3].to_string()
            } else {
                let mut text = here.text.clone();
                for (i, level) in levels.iter().enumerate().take(9) {
                    let n = if counts[i] == 0 { level.start } else { counts[i] };
                    text = text.replace(&format!("%{}", i + 1), &number(n, &level.kind));
                }
                text
            };
            if !mark.is_empty() {
                p.first.push(&(mark + " "), &Style { color: Some(self.theme.blue), ..Style::default() });
            }
            // What the paragraph says wins over the list, and the list over the style
            let ind = own.and_then(|p| p.child("ind"));
            if ind.is_none() {
                (left, hanging) = (here.left.or(left), here.hanging.or(hanging));
            }
        }
        let start = left.unwrap_or(0) - if p.first.text.is_empty() { 0 } else { hanging.unwrap_or(0).max(0) };
        p.indent = (start.max(0) / 140).min(30) as usize;
        let mut look = shape.look;
        if p.title > 0 {
            // The color and the size of titles are ours
            (look.color, look.bold) = (None, Some(true));
        }
        let mut after = vec![];
        self.runs(node, &look, None, &mut p.line, &mut after);
        if p.title > 0 {
            let color = if p.title <= 2 { Some(self.theme.blue) } else { None };
            p.line.styles.iter_mut().for_each(|s| s.1.color = color);
        }
        let broken = own.is_some_and(|p| p.on("pageBreakBefore") == Some(true));
        if broken && !out.is_empty() {
            out.push(Block::Rule);
        }
        if !p.line.text.trim().is_empty() || after.is_empty() {
            out.push(Block::Text(p));
        }
        out.extend(after);
    }

    /// The text of a paragraph; what can't be in a line, such as pictures, goes in `after`.
    fn runs(&mut self, node: &Node, look: &Look, link: Option<&Arc<str>>, line: &mut Line, after: &mut Vec<Block>) {
        for child in &node.nodes {
            match child.name.as_str() {
                "r" => {
                    let own = child.child("rPr");
                    let named = own.and_then(|r| r.val("rStyle")).and_then(|id| self.styles.get(id)).map(|s| s.look.clone()).unwrap_or_default();
                    let look = read_look(own, &self.theme).over(&named).over(look);
                    if look.hidden != Some(true) {
                        let mut style = look.style(&self.theme);
                        if let Some(link) = link {
                            style = Style { link: Some(link.clone()), underline: true, color: Some(self.theme.blue), ..style };
                        }
                        self.run(child, &style, look.caps == Some(true), line, after);
                    }
                }
                "hyperlink" => {
                    let target = child.attr("r:id").and_then(|id| self.links.get(id)).map(|l| Arc::from(l.as_str()));
                    self.runs(child, look, target.as_ref(), line, after);
                }
                "del" | "moveFrom" | "pPr" => {}
                "oMath" | "oMathPara" => {
                    let mut text = String::new();
                    formula(child, &mut text);
                    line.push(&text, &Style { italic: true, ..Style::default() });
                }
                "ins" | "moveTo" | "smartTag" | "fldSimple" | "customXml" | "sdt" | "sdtContent" | "dir" | "bdo" => self.runs(child, look, link, line, after),
                _ => {}
            }
        }
    }

    fn run(&mut self, run: &Node, style: &Style, caps: bool, line: &mut Line, after: &mut Vec<Block>) {
        for child in &run.nodes {
            match child.name.as_str() {
                "t" => line.push(&if caps { child.text.to_uppercase() } else { child.text.clone() }, style),
                "tab" | "ptab" => line.push(&" ".repeat(4 - width(&line.text) % 4), style),
                "noBreakHyphen" => line.push("-", style),
                "sym" => line.push("•", style),
                // In a paragraph a new line stays in its text, and is cut when it is shown
                "br" if child.attr("type") == Some("page") => after.push(Block::Rule),
                "br" | "cr" => line.push("\n", style),
                "footnoteReference" | "endnoteReference" => {
                    self.notes.push((child.name.trim_end_matches("Reference").into(), child.attr("id").unwrap_or("").into()));
                    line.push(&format!("[{}]", self.notes.len()), &Style { color: Some(self.theme.blue), ..Style::default() });
                }
                "drawing" | "pict" | "object" => self.drawing(child, after),
                // The same thing for new and old programs: only one is needed
                "AlternateContent" => {
                    if let Some(choice) = child.child("Choice").or(child.child("Fallback")) {
                        self.run(choice, style, caps, line, after);
                    }
                }
                _ => {}
            }
        }
    }

    fn drawing(&mut self, node: &Node, after: &mut Vec<Block>) {
        let extent = node.find("extent").and_then(|e| Some((e.number("cx")?, e.number("cy")?)));
        let id = node.find("blip").and_then(|b| b.attr("embed")).or_else(|| node.find("imagedata").and_then(|b| b.attr("r:id")));
        if let Some(data) = id.and_then(|id| self.links.get(id)).and_then(|part| self.zip.read(part)) {
            let real = Album::read(&data).and_then(|a| a.size(0));
            if let Some((w, h)) = extent.filter(|e| e.0 > 0.0 && e.1 > 0.0).or(real.map(|(w, h)| (w * 9525.0, h * 9525.0)))
                && real.is_some()
            {
                self.figures.push((data, h / w, (w / self.page).min(1.0)));
                after.push(Block::Picture(self.figures.len() - 1));
            }
        }
        if let Some(text) = node.find("txbxContent") {
            self.blocks(text, after);
        }
        if node.find("chart").is_some() {
            let mut p = Paragraph::default();
            p.line.push("[chart]", &Style { color: Some(self.theme.soft), ..Style::default() });
            after.push(Block::Text(p));
        }
    }
}

fn formula(node: &Node, out: &mut String) {
    for child in &node.nodes {
        match child.name.as_str() {
            "t" => *out += &child.text,
            "den" => {
                *out += "/";
                formula(child, out);
            }
            "sup" => {
                *out += "^";
                formula(child, out);
            }
            _ => formula(child, out),
        }
    }
}
