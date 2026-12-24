//! Old Word files and RTF, from the simple HTML that `textutil` of macOS makes of them.
use crate::prose::{Block, Cell, Look, Paragraph, Prose, Shape, collapse, number, visible};
use crate::term::{Rgb, Theme};
use crate::text::Style;
use crate::xml::Node;
use std::collections::HashMap;
use std::sync::Arc;

struct Reader {
    theme: Theme,
    /// What `p.p1 {...}` says, by its class.
    styles: HashMap<String, Shape>,
}

pub fn open(data: &[u8], theme: Theme) -> Prose {
    let page = Node::mixed(data);
    let css = page.path(&["head", "style"]).map_or(String::new(), |s| s.nodes.iter().map(|n| n.text.as_str()).collect());
    let rules: Vec<(&str, &str)> = css.lines().filter_map(|l| l.trim().trim_end_matches('}').split_once('{')).collect();
    let mut blocks = vec![];
    if let Some(body) = page.child("body") {
        // Titles are only larger than the text, that is most of what there is
        let mut sizes: HashMap<&str, (f64, usize)> = rules.iter().filter_map(|(name, rule)| Some((class(name), (size(rule)?, 0)))).collect();
        measure(body, "", &mut sizes);
        let mut much: HashMap<u64, usize> = HashMap::new();
        for (size, letters) in sizes.values() {
            *much.entry(size.to_bits()).or_default() += letters;
        }
        let usual = much.into_iter().max_by_key(|m| m.1).map_or(12.0, |m| f64::from_bits(m.0));
        let styles = rules.iter().map(|(name, rule)| (class(name).to_string(), shape(rule, usual, &theme))).collect();
        Reader { theme, styles }.blocks(body, 0, &mut blocks);
    }
    Prose::new(blocks, vec![], &theme)
}

fn class(selector: &str) -> &str {
    selector.trim().rsplit('.').next().unwrap_or("")
}

fn size(rule: &str) -> Option<f64> {
    let font = rule.split(';').find_map(|p| p.trim().strip_prefix("font:"))?;
    font.split_whitespace().find_map(|w| w.strip_suffix("px")?.parse().ok())
}

/// Counts the letters of each class.
fn measure<'a>(node: &'a Node, class: &'a str, sizes: &mut HashMap<&'a str, (f64, usize)>) {
    for child in &node.nodes {
        if child.name.is_empty() {
            if let Some(size) = sizes.get_mut(class) {
                size.1 += child.text.trim().len();
            }
        } else {
            measure(child, child.attr("class").filter(|c| sizes.contains_key(c)).unwrap_or(class), sizes);
        }
    }
}

fn shape(rule: &str, usual: f64, theme: &Theme) -> Shape {
    let mut out = Shape::default();
    // From pixels, which here are points, to their twentieths
    let twips = |text: &str| text.trim_end_matches("px").parse::<f64>().map_or(0, |v| (v * 20.0) as i32);
    for (name, value) in rule.split(';').filter_map(|p| p.split_once(':')) {
        let value = value.trim();
        match name.trim() {
            "margin" => {
                let sides: Vec<i32> = value.split_whitespace().map(twips).collect();
                if let [top, _, bottom, left] = sides[..] {
                    (out.before, out.after, out.left) = (Some(top), Some(bottom), Some(left));
                }
            }
            "list-style-type" => {
                let kind = ["lower-alpha", "upper-alpha", "lower-roman", "upper-roman"].iter().position(|k| *k == value);
                out.list = kind.map(|i| ["lowerLetter", "upperLetter", "lowerRoman", "upperRoman"][i].into());
            }
            "text-align" => out.align = Some(["center", "right"].iter().position(|a| *a == value).map_or(0, |i| i as u8 + 1)),
            "text-decoration" => {
                out.look.underline = Some(value.contains("underline"));
                out.look.strike = Some(value.contains("line-through"));
            }
            "color" => {
                let color = value.strip_prefix('#').and_then(|c| u32::from_str_radix(c, 16).ok()).map(Rgb::hex);
                out.look.color = Some(color.filter(|c| visible(*c, theme)));
            }
            "font" => {
                let words: Vec<&str> = value.split_whitespace().collect();
                out.look.bold = words.contains(&"bold").then_some(true);
                out.look.italic = words.contains(&"italic").then_some(true);
                let large = size(rule).unwrap_or(usual) / usual;
                out.title = [1.45, 1.25, 1.1].iter().position(|l| large >= *l).map(|i| i as u8 + 1);
            }
            _ => {}
        }
    }
    out
}

impl Reader {
    fn style(&self, node: &Node) -> Shape {
        node.attr("class").and_then(|c| self.styles.get(c)).cloned().unwrap_or_default()
    }

    /// `depth` is how many lists we are in.
    fn blocks(&self, node: &Node, depth: usize, out: &mut Vec<Block>) {
        for child in &node.nodes {
            match child.name.as_str() {
                "p" | "h1" | "h2" | "h3" | "h4" | "h5" | "h6" => out.push(Block::Text(self.paragraph(child, None, depth))),
                "ul" | "ol" => self.list(child, depth + 1, out),
                "table" => {
                    let mut rows = vec![];
                    self.rows(child, &mut rows);
                    out.push(Block::Table(rows, vec![]));
                }
                "hr" => out.push(Block::Rule),
                "" => {}
                _ => self.blocks(child, depth, out),
            }
        }
    }

    fn list(&self, node: &Node, depth: usize, out: &mut Vec<Block>) {
        let own = node.attr("class").unwrap_or("");
        let kind = if node.name == "ul" { "bullet" } else { self.styles.get(own).and_then(|s| s.list.as_deref()).unwrap_or("decimal") };
        let mut count = node.number("start").map_or(1, |s| s as usize);
        for child in &node.nodes {
            match child.name.as_str() {
                "li" => {
                    let mark = if kind == "bullet" { ["•", "◦", "▪"][(depth - 1) % 3].to_string() } else { number(count, kind) + "." };
                    count += 1;
                    out.push(Block::Text(self.paragraph(child, Some(&mark), depth - 1)));
                    // Lists and tables inside the item
                    let inside = child.nodes.iter().filter(|n| matches!(n.name.as_str(), "ul" | "ol" | "table"));
                    for node in inside {
                        self.blocks(&Node { nodes: vec![node.clone()], ..Node::default() }, depth, out);
                    }
                }
                "ul" | "ol" => self.list(child, depth + 1, out),
                _ => {}
            }
        }
    }

    fn rows(&self, node: &Node, rows: &mut Vec<Vec<Cell>>) {
        for child in &node.nodes {
            match child.name.as_str() {
                "tr" => {
                    let cell = |node: &Node| {
                        let mut blocks = vec![];
                        self.blocks(node, 0, &mut blocks);
                        Cell { blocks, span: node.number("colspan").map_or(1, |s| s as usize).clamp(1, 100) }
                    };
                    rows.push(child.nodes.iter().filter(|n| n.name == "td" || n.name == "th").map(cell).collect());
                }
                "" => {}
                _ => self.rows(child, rows),
            }
        }
    }

    fn paragraph(&self, node: &Node, mark: Option<&str>, depth: usize) -> Paragraph {
        let mut shape = self.style(node);
        let mut p = Paragraph { align: shape.align.unwrap_or(0), before: shape.before.unwrap_or(0), after: shape.after.unwrap_or(0), ..Paragraph::default() };
        p.indent = depth * 2 + (shape.left.unwrap_or(0).max(0) / 280).min(15) as usize;
        self.runs(node, &shape.look, None, &mut p.line);
        while p.line.text.ends_with([' ', '\n']) {
            p.line = p.line.cut(0, p.line.text.len() - 1);
        }
        let blue = Style { color: Some(self.theme.blue), ..Style::default() };
        if let Some(mark) = mark {
            p.first.push(&format!("{mark} "), &blue);
            return p;
        }
        // In the old Word files the items of a list are written by hand: tab, mark, tab
        if let Some((mark, _)) = p.line.text.strip_prefix('\t').and_then(|t| t.split_once('\t'))
            && mark.chars().count() <= 6
        {
            p.first.push(&format!("{} ", mark.trim()), &blue);
            p.line = p.line.cut(mark.len() + 2, p.line.text.len());
            return p;
        }
        // A long paragraph is text, even if it is large
        if let Some(title) = shape.title.take().filter(|_| !p.line.text.is_empty() && p.line.text.len() < 200) {
            p.title = title;
            let color = if title <= 2 { Some(self.theme.blue) } else { None };
            p.line.styles.iter_mut().for_each(|s| (s.1.bold, s.1.color) = (true, color));
        }
        p
    }

    fn runs(&self, node: &Node, look: &Look, link: Option<&Arc<str>>, line: &mut crate::text::Line) {
        for child in &node.nodes {
            let own = |change: Look| change.over(look);
            let yes = Some(true);
            match child.name.as_str() {
                "" => {
                    let mut style = look.style(&self.theme);
                    if let Some(link) = link {
                        style = Style { link: Some(link.clone()), underline: true, color: Some(self.theme.blue), ..style };
                    }
                    collapse(&child.text.replace('\u{a0}', " "), line, &style);
                }
                "br" => line.push("\n", &Style::default()),
                "b" | "strong" => self.runs(child, &own(Look { bold: yes, ..Look::default() }), link, line),
                "i" | "em" => self.runs(child, &own(Look { italic: yes, ..Look::default() }), link, line),
                "u" => self.runs(child, &own(Look { underline: yes, ..Look::default() }), link, line),
                "s" | "strike" => self.runs(child, &own(Look { strike: yes, ..Look::default() }), link, line),
                "a" => self.runs(child, look, child.attr("href").map(Arc::from).as_ref(), line),
                "span" if child.attr("class") == Some("Apple-tab-span") => line.push("\t", &Style::default()),
                "ul" | "ol" | "table" => {}
                _ => self.runs(child, &own(self.style(child).look), link, line),
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::text::Lines;

    #[test]
    fn a_page() {
        let page = "<!DOCTYPE html>\n<html><head><meta charset='x'><style>\n p.p1 {margin: 0.0px 0.0px 9.0px 0.0px; font: 18.0px Times}\n p.p2 {font: 12.0px Times}\n ol.ol1 {list-style-type: lower-alpha}\n</style></head><body>\n\
            <p class='p1'>Title</p>\n<p class='p2'>Some <b>bold</b>  text<br>\nnew line</p>\n<ol class='ol1'>\n<li>one</li><li>two</li></ol><ul><ul><li>deep</li></ul></ul>\n\
            <p class='p2'><span class='Apple-tab-span'>\t</span>1.<span class='Apple-tab-span'>\t</span>by hand</p>\
            <table><tbody><tr><td colspan='2'><p>wide</p></td></tr><tr><td><p>a</p></td><td><p>b<br></p></td></tr></tbody></table></body></html>";
        let mut prose = open(page.as_bytes(), Theme::new(Rgb::hex(0)));
        prose.resize(42, (10, 20));
        let text: Vec<String> = (0..prose.count().0).map(|i| prose.line(i).text.trim_end().to_string()).collect();
        assert!(text[0] == "Title" && text[1].starts_with("───"), "{text:#?}");
        for wanted in ["Some bold text", "new line", "a. one", "b. two", "  ◦ deep", "1. by hand", "│ wide  │", "│ a │ b │"] {
            assert!(text.iter().any(|t| t == wanted), "{wanted:?} in {text:#?}");
        }
    }
}
