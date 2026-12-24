//! PowerPoint slides, drawn from what is written in the file. Each slide becomes a list of things to draw,
//! in points, made once; what it doesn't say comes from its layout, then from its master.
use crate::chart;
use crate::file::{Bytes, Zip};
use crate::mac::{Album, Canvas, Color, Font, Image, Matrix, Op, Paragraph, Point, Rect, Step, Text, font};
use crate::pages::Source;
use crate::shape::{custom, outline, rectangle};
use crate::xml::{Node, relations};
use std::collections::HashMap;
use std::path::Path;
use std::sync::{Arc, Mutex};

const EMU: f64 = 12700.0; // in a point

/// A file of the presentation, with its links to the others.
#[derive(Default)]
pub struct Part {
    root: Node,
    links: Vec<(String, String, String)>,
}

impl Part {
    fn link(&self, id: &str) -> Option<&str> {
        self.links.iter().find(|l| l.0 == id).map(|l| l.1.as_str())
    }

    fn kind(&self, kind: &str) -> Option<&str> {
        self.links.iter().find(|l| l.2 == kind).map(|l| l.1.as_str())
    }
}

pub struct Slides {
    name: String,
    zip: Zip,
    size: (f64, f64),
    slides: Vec<String>,
    main: Part,
    parts: Mutex<HashMap<String, Arc<Part>>>,
    drawings: Mutex<HashMap<usize, Arc<Vec<Op>>>>,
}

/// What a slide is made of, from the most important to the least.
struct Slide<'a> {
    slides: &'a Slides,
    /// The file being drawn: the slide, or its layout or master for what they add.
    part: &'a Part,
    layout: &'a Part,
    master: &'a Part,
    theme: &'a Part,
}

impl Slides {
    pub fn open(data: Bytes, path: &Path) -> Result<Slides, String> {
        let zip = Zip::open(data)?;
        let part = relations(&zip, "").into_iter().find(|r| r.2 == "officeDocument").map_or("ppt/presentation.xml".into(), |r| r.1);
        let root = Node::parse(&zip.read(&part).ok_or("there is no presentation in this file")?);
        let main = Part { links: relations(&zip, &part), root };
        let slides = main.root.child("sldIdLst").map_or(&[][..], |l| &l.nodes).iter().filter_map(|s| Some(main.link(s.attr("r:id")?)?.to_string())).collect();
        let side = |name: &str, usual: f64| main.root.child("sldSz").and_then(|s| s.number(name)).unwrap_or(usual).max(EMU) / EMU;
        let size = (side("cx", 12_192_000.0), side("cy", 6_858_000.0));
        Ok(Slides { name: crate::sources::name(path), zip, size, slides, main, parts: Mutex::default(), drawings: Mutex::default() })
    }

    fn part(&self, name: Option<&str>) -> Arc<Part> {
        let Some(name) = name else { return Arc::default() };
        if let Some(part) = self.parts.lock().unwrap().get(name) {
            return part.clone();
        }
        let root = self.zip.read(name).map(|data| Node::parse(&data)).unwrap_or_default();
        let part = Arc::new(Part { root, links: relations(&self.zip, name) });
        self.parts.lock().unwrap().insert(name.into(), part.clone());
        part
    }

    fn drawing(&self, page: usize) -> Arc<Vec<Op>> {
        // The other threads wait for the same slide
        let mut drawings = self.drawings.lock().unwrap();
        drawings.retain(|p, _| p.abs_diff(page) <= 3);
        drawings.entry(page).or_insert_with(|| Arc::new(self.compose(page))).clone()
    }

    fn compose(&self, page: usize) -> Vec<Op> {
        let slide = self.part(Some(&self.slides[page]));
        let layout = self.part(slide.kind("slideLayout"));
        let master = self.part(layout.kind("slideMaster"));
        let theme = self.part(master.kind("theme"));
        let on = |part: &'_ Arc<Part>| part.clone();
        let (a, b, c, d) = (on(&slide), on(&layout), on(&master), on(&theme));
        let with = |part| Slide { slides: self, part, layout: &b, master: &c, theme: &d };
        let mut out = vec![];
        let all = Rect { x: 0.0, y: 0.0, w: self.size.0, h: self.size.1 };
        for part in [&*a, &*b, &*c] {
            if let Some(bg) = part.root.path(&["cSld", "bg"]) {
                let view = with(part);
                let paint = match (bg.child("bgPr"), bg.child("bgRef")) {
                    (Some(own), _) => view.paint(own, None),
                    (_, Some(named)) => view.color(named, None).map(Paint::Solid),
                    _ => None,
                };
                view.fill(&rectangle(all), all, paint, &mut out);
                break;
            }
        }
        let shows = |part: &Part| part.root.attr("showMasterSp") != Some("0");
        if shows(&a) {
            for part in [if shows(&b) { Some(&*c) } else { None }, Some(&*b)].into_iter().flatten() {
                if let Some(tree) = part.root.path(&["cSld", "spTree"]) {
                    with(part).tree(tree, false, &mut out);
                }
            }
        }
        if let Some(tree) = a.root.path(&["cSld", "spTree"]) {
            with(&a).tree(tree, true, &mut out);
        }
        out
    }
}

impl Source for Slides {
    fn count(&self) -> usize {
        self.slides.len()
    }

    fn size(&self, _: usize) -> (f64, f64) {
        self.size
    }

    fn draw(&self, page: usize, zoom: f64, at: (f64, f64), size: (usize, usize), back: Color) -> Vec<u8> {
        let drawing = self.drawing(page);
        let mut canvas = Canvas::new(size.0, size.1, back);
        canvas.shift(-at.0, -at.1);
        canvas.scale(zoom, zoom);
        let all = Rect { x: 0.0, y: 0.0, w: self.size.0, h: self.size.1 };
        canvas.play(&[Op::Clip(rectangle(all)), Op::Fill(rectangle(all), Color(1.0, 1.0, 1.0, 1.0))]);
        canvas.play(&drawing);
        std::mem::take(&mut canvas.pixels)
    }

    fn title(&self, _: usize) -> String {
        self.name.clone()
    }
}

#[derive(Clone)]
enum Paint {
    None,
    Solid(Color),
    /// Stops, and the angle in degrees.
    Gradient(Vec<(f64, Color)>, f64),
    Picture(Image),
}

/// Where a shape is: rectangle, degrees, turned over.
#[derive(Clone, Copy)]
struct Frame {
    rect: Rect,
    turn: f64,
    flip: (bool, bool),
}

fn frame(xfrm: &Node) -> Option<Frame> {
    let (off, ext) = (xfrm.child("off")?, xfrm.child("ext")?);
    let n = |node: &Node, name: &str| node.number(name).unwrap_or(0.0) / EMU;
    let on = |name: &str| matches!(xfrm.attr(name), Some("1" | "true"));
    let rect = Rect { x: n(off, "x"), y: n(off, "y"), w: n(ext, "cx"), h: n(ext, "cy") };
    Some(Frame { rect, turn: xfrm.number("rot").unwrap_or(0.0) / 60000.0, flip: (on("flipH"), on("flipV")) })
}

fn placeholder(shape: &Node) -> Option<&Node> {
    shape.nodes.iter().find(|n| n.name.starts_with("nv")).and_then(|n| n.path(&["nvPr", "ph"]))
}

/// The placeholder of a layout or master that this one fills.
fn model<'a>(part: &'a Part, ph: &Node, is_master: bool) -> Option<&'a Node> {
    let kind = |ph: &Node| match ph.attr("type").unwrap_or("body") {
        "ctrTitle" => "title".to_string(),
        "subTitle" | "obj" | "tbl" | "chart" | "pic" | "media" | "dgm" | "clipArt" => "body".into(),
        kind => kind.into(),
    };
    let shapes = || part.root.path(&["cSld", "spTree"]).into_iter().flat_map(|t| &t.nodes).filter_map(|s| Some((s, placeholder(s)?)));
    let index = ph.attr("idx");
    let same = |other: &Node| !is_master && index.is_some() && other.attr("idx") == index;
    shapes().find(|(_, p)| same(p)).or_else(|| shapes().find(|(_, p)| kind(p) == kind(ph))).map(|(s, _)| s)
}

fn around(rect: Rect) -> (Op, Op) {
    let (x, y) = (rect.x + rect.w / 2.0, rect.y + rect.h / 2.0);
    (Op::Transform(Matrix::shift(x, y)), Op::Transform(Matrix::shift(-x, -y)))
}

impl Slide<'_> {
    // ---- colors

    fn scheme(&self, name: &str) -> Option<Color> {
        let map = |part: &Part| part.root.path(&["clrMapOvr", "overrideClrMapping"]).and_then(|m| m.attr(name).map(String::from));
        let name = map(self.part).or_else(|| self.master.root.child("clrMap").and_then(|m| m.attr(name).map(String::from))).unwrap_or(name.into());
        let name = match name.as_str() {
            "tx1" => "dk1",
            "bg1" => "lt1",
            "tx2" => "dk2",
            "bg2" => "lt2",
            name => name,
        };
        let color = self.theme.root.path(&["themeElements", "clrScheme", name])?.nodes.first()?;
        Color::hex(color.attr("lastClr").or(color.attr("val"))?)
    }

    /// The color inside an element. `given` is the one that a style leaves to who uses it.
    fn color(&self, node: &Node, given: Option<Color>) -> Option<Color> {
        let c = node.nodes.iter().find(|n| n.name.ends_with("Clr"))?;
        let value = c.attr("val").unwrap_or("");
        let part = |name: &str| c.number(name).unwrap_or(0.0) / 100_000.0;
        let mut color = match c.name.as_str() {
            "srgbClr" => Color::hex(value)?,
            "sysClr" => Color::hex(c.attr("lastClr").unwrap_or("000000"))?,
            "scrgbClr" => Color(part("r").sqrt(), part("g").sqrt(), part("b").sqrt(), 1.0),
            "schemeClr" if value == "phClr" => given?,
            "schemeClr" => self.scheme(value)?,
            _ => Color::hex(match value {
                "white" => "FFFFFF",
                "red" => "FF0000",
                "green" => "008000",
                "blue" => "0000FF",
                "yellow" => "FFFF00",
                "orange" => "FFA500",
                "gray" | "grey" => "808080",
                _ => "000000",
            })?,
        };
        for change in &c.nodes {
            let v = change.number("val").unwrap_or(100_000.0) / 100_000.0;
            let mix = |color: Color, to: f64, v: f64| Color(color.0 * v + to * (1.0 - v), color.1 * v + to * (1.0 - v), color.2 * v + to * (1.0 - v), color.3);
            color = match change.name.as_str() {
                "alpha" => Color(color.0, color.1, color.2, v),
                "tint" => mix(color, 1.0, v),
                "shade" => mix(color, 0.0, v),
                "lumMod" => lightness(color, |l| l * v),
                "lumOff" => lightness(color, |l| l + v),
                _ => color,
            };
        }
        Some(color)
    }

    /// How the inside of something is filled; None if it isn't said.
    fn paint(&self, node: &Node, given: Option<Color>) -> Option<Paint> {
        node.nodes.iter().find_map(|fill| match fill.name.as_str() {
            "noFill" => Some(Paint::None),
            "solidFill" => self.color(fill, given).map(Paint::Solid),
            "gradFill" => {
                let stops = fill.child("gsLst")?.all("gs");
                let mut stops: Vec<(f64, Color)> = stops.filter_map(|s| Some((s.number("pos")? / 100_000.0, self.color(s, given)?))).collect();
                stops.sort_by(|a, b| a.0.total_cmp(&b.0));
                let angle = fill.child("lin").and_then(|l| l.number("ang")).unwrap_or(5_400_000.0) / 60000.0;
                (!stops.is_empty()).then_some(Paint::Gradient(stops, angle))
            }
            "blipFill" => Some(self.picture(fill).map_or(Paint::None, Paint::Picture)),
            "pattFill" => fill.child("bgClr").and_then(|c| self.color(c, given)).map(Paint::Solid),
            _ => None,
        })
    }

    fn picture(&self, fill: &Node) -> Option<Image> {
        let part = self.part.link(fill.child("blip")?.attr("embed")?)?;
        let image = Album::read(&self.slides.zip.read(part)?)?.image(0, 2600.0)?;
        let cut = fill.child("srcRect");
        let side = |name: &str| cut.and_then(|c| c.number(name)).unwrap_or(0.0).clamp(0.0, 99_000.0) / 100_000.0;
        let (l, t, r, b) = (side("l"), side("t"), side("r"), side("b"));
        Some(if l + t + r + b > 0.0 && l + r < 0.99 && t + b < 0.99 { image.crop(l, t, r, b) } else { image })
    }

    fn fill(&self, path: &[Step], rect: Rect, paint: Option<Paint>, out: &mut Vec<Op>) {
        match paint {
            None | Some(Paint::None) => {}
            Some(Paint::Solid(color)) => out.push(Op::Fill(path.to_vec(), color)),
            Some(Paint::Gradient(stops, angle)) => {
                let (sin, cos) = angle.to_radians().sin_cos();
                let half = (rect.w * cos).abs() / 2.0 + (rect.h * sin).abs() / 2.0;
                let (x, y) = (rect.x + rect.w / 2.0, rect.y + rect.h / 2.0);
                let end = |side: f64| Point { x: x + cos * half * side, y: y + sin * half * side };
                out.extend([Op::Save, Op::Clip(path.to_vec()), Op::Gradient(stops, end(-1.0), end(1.0)), Op::Restore]);
            }
            Some(Paint::Picture(image)) => out.extend([Op::Save, Op::Clip(path.to_vec()), Op::Image(image, rect), Op::Restore]),
        }
    }

    /// Color, width and dashes of a line.
    fn pen(&self, shape: &Node) -> Option<(Color, f64, Vec<f64>)> {
        let own = shape.path(&["spPr", "ln"]);
        let named = shape.path(&["style", "lnRef"]).filter(|r| r.attr("idx") != Some("0"));
        let color = match own.and_then(|ln| self.paint(ln, None)) {
            Some(Paint::Solid(color)) => color,
            Some(Paint::Gradient(stops, _)) => stops[0].1,
            Some(_) => return None,
            None => self.color(named?, None)?,
        };
        let width = own.and_then(|ln| ln.number("w")).map_or(1.0, |w| w / EMU).max(0.25);
        let dash = match own.and_then(|ln| ln.val("prstDash")).unwrap_or("solid") {
            "solid" => vec![],
            "dot" | "sysDot" => vec![width, width * 2.0],
            _ => vec![width * 4.0, width * 3.0],
        };
        Some((color, width, dash))
    }

    // ---- shapes

    fn tree(&self, tree: &Node, is_slide: bool, out: &mut Vec<Op>) {
        for shape in &tree.nodes {
            // The placeholders of a layout only say where things go
            if !is_slide && placeholder(shape).is_some() || shape.nodes.first().and_then(|n| n.child("cNvPr")).is_some_and(|c| c.attr("hidden") == Some("1")) {
                continue;
            }
            match shape.name.as_str() {
                "sp" | "cxnSp" | "pic" => self.shape(shape, out),
                "grpSp" => {
                    out.push(Op::Save);
                    let xfrm = shape.path(&["grpSpPr", "xfrm"]);
                    if let Some((x, f)) = xfrm.and_then(|x| Some((x, frame(x)?))) {
                        let n = |child: &str, name: &str, usual: f64| x.child(child).and_then(|c| c.number(name)).map_or(usual, |v| v / EMU);
                        let (cw, ch) = (n("chExt", "cx", f.rect.w), n("chExt", "cy", f.rect.h));
                        self.turn(&f, out);
                        out.push(Op::Transform(Matrix::shift(f.rect.x, f.rect.y)));
                        if cw > 0.0 && ch > 0.0 {
                            out.push(Op::Transform(Matrix::scale(f.rect.w / cw, f.rect.h / ch)));
                        }
                        out.push(Op::Transform(Matrix::shift(-n("chOff", "x", f.rect.x), -n("chOff", "y", f.rect.y))));
                    }
                    self.tree(shape, is_slide, out);
                    out.push(Op::Restore);
                }
                "graphicFrame" => self.graphic(shape, out),
                "AlternateContent" => {
                    // Fallback is made for programs that know less, such as this one
                    if let Some(inside) = shape.child("Fallback").filter(|f| !f.nodes.is_empty()).or(shape.child("Choice")) {
                        self.tree(inside, is_slide, out);
                    }
                }
                _ => {}
            }
        }
    }

    fn turn(&self, f: &Frame, out: &mut Vec<Op>) {
        if f.turn != 0.0 || f.flip != (false, false) {
            let (to, back) = around(f.rect);
            let side = |on: bool| if on { -1.0 } else { 1.0 };
            out.extend([to, Op::Transform(Matrix::rotate(f.turn)), Op::Transform(Matrix::scale(side(f.flip.0), side(f.flip.1))), back]);
        }
    }

    fn shape(&self, shape: &Node, out: &mut Vec<Op>) {
        let ph = placeholder(shape);
        let models = [ph.and_then(|ph| model(self.layout, ph, false)), ph.and_then(|ph| model(self.master, ph, true))];
        let all = || std::iter::once(shape).chain(models.into_iter().flatten());
        let Some(f) = all().find_map(|s| frame(s.path(&["spPr", "xfrm"])?)) else { return };
        let Rect { x, y, w, h } = f.rect;
        let own = shape.child("spPr");
        let geometry = all().find_map(|s| s.path(&["spPr", "prstGeom"]));
        let kind = geometry.and_then(|g| g.attr("prst")).unwrap_or("rect");
        let path = match own.and_then(|p| p.child("custGeom")) {
            Some(custom_shape) => custom(custom_shape, f.rect),
            None => outline(kind, f.rect, |name| {
                let guide = geometry?.child("avLst")?.all("gd").find(|g| g.attr("name") == Some(name))?;
                guide.attr("fmla")?.strip_prefix("val ")?.trim().parse().ok()
            }),
        };
        let is_line = shape.name == "cxnSp" || kind == "line" || kind.contains("Connector");
        out.push(Op::Save);
        out.push(Op::Save);
        self.turn(&f, out);
        if shape.name == "pic" {
            match shape.child("blipFill").and_then(|b| self.picture(b)) {
                Some(image) => self.fill(&path, f.rect, Some(Paint::Picture(image)), out),
                None => out.push(Op::Fill(path.clone(), Color(0.85, 0.85, 0.87, 1.0))),
            }
        } else if !is_line {
            let named = shape.path(&["style", "fillRef"]).filter(|r| r.attr("idx") != Some("0"));
            let paint = all().find_map(|s| self.paint(s.child("spPr")?, None)).or_else(|| self.color(named?, None).map(Paint::Solid));
            self.fill(&path, f.rect, paint, out);
        }
        if let Some((color, width, dash)) = self.pen(shape) {
            out.push(Op::Stroke(path.clone(), color, width, dash));
            for (end, name) in [(true, "tailEnd"), (false, "headEnd")] {
                let has = shape.path(&["spPr", "ln", name]).is_some_and(|e| e.attr("type").is_some_and(|t| t != "none"));
                if is_line && has {
                    out.extend(arrow(&path, end, width).map(|head| Op::Fill(head, color)));
                }
            }
        }
        out.push(Op::Restore);
        if let Some(body) = shape.child("txBody") {
            // The text turns with the shape, but it isn't seen in a mirror
            self.turn(&Frame { flip: (false, false), turn: f.turn + if f.flip.1 { 180.0 } else { 0.0 }, ..f }, out);
            let room = match (shape.child("txXfrm").and_then(frame), kind) {
                (Some(f), _) => f.rect,
                (_, "ellipse") => Rect { x: x + w * 0.146, y: y + h * 0.146, w: w * 0.708, h: h * 0.708 },
                (_, "diamond") => Rect { x: x + w * 0.25, y: y + h * 0.25, w: w * 0.5, h: h * 0.5 },
                _ => f.rect,
            };
            let bodies: Vec<&Node> = all().filter_map(|s| s.child("txBody")).collect();
            let style = match ph.map(|p| p.attr("type").unwrap_or("body")) {
                Some("title" | "ctrTitle") => "titleStyle",
                Some("dt" | "ftr" | "sldNum") | None => "otherStyle",
                _ => "bodyStyle",
            };
            let given = shape.path(&["style", "fontRef"]).and_then(|r| self.color(r, None));
            self.text(body, &bodies, style, given, room, out);
        }
        out.push(Op::Restore);
    }

    // ---- text

    fn typeface(&self, name: &str) -> (String, f64) {
        let scheme = |kind: &str| self.theme.root.path(&["themeElements", "fontScheme", kind, "latin"]).and_then(|l| l.attr("typeface"));
        font(match name.get(..3) {
            Some("+mj") => scheme("majorFont").unwrap_or("Helvetica Neue"),
            Some("+mn") => scheme("minorFont").unwrap_or("Helvetica Neue"),
            _ => name,
        })
    }

    /// The paragraphs of a text, ready to be drawn. `bodies` are this text and those it takes after.
    fn compose(&self, body: &Node, bodies: &[&Node], style: &str, given: Option<Color>, bold: bool) -> Option<Text> {
        let fit = body.path(&["bodyPr", "normAutofit"]);
        let shrink = fit.and_then(|f| f.number("fontScale")).map_or(1.0, |v| v / 100_000.0);
        let tight = fit.and_then(|f| f.number("lnSpcReduction")).unwrap_or(0.0) / 100_000.0;
        let mut paragraphs = vec![];
        let mut counts = [0usize; 9];
        for p in body.all("p") {
            let own = p.child("pPr");
            let level = own.and_then(|p| p.number("lvl")).unwrap_or(0.0).clamp(0.0, 8.0) as usize;
            let name = format!("lvl{}pPr", level + 1);
            let mut chain: Vec<&Node> = own.into_iter().collect();
            chain.extend(bodies.iter().filter_map(|b| b.path(&["lstStyle", &name])));
            // Up to here it is about this shape; the rest is the same for all
            let close = chain.iter().filter(|n| n.child("defRPr").is_some()).count();
            chain.extend(self.master.root.path(&["txStyles", style, &name]));
            chain.extend(self.slides.main.root.path(&["defaultTextStyle", &name]));
            let number = |name: &str| chain.iter().find_map(|n| n.number(name));
            let letters: Vec<&Node> = chain.iter().filter_map(|n| n.child("defRPr")).collect();
            let make = |run: Option<&Node>| {
                let all = || run.into_iter().chain(letters.iter().copied());
                let on = |name: &str| all().find_map(|n| n.attr(name)).is_some_and(|v| v == "1" || v == "true");
                let color = all().take(run.is_some() as usize + close).find_map(|n| self.color(n.child("solidFill")?, None));
                let color = color.or(given).or_else(|| all().find_map(|n| self.color(n.child("solidFill")?, None))).or_else(|| self.scheme("tx1"));
                let (name, scale) = self.typeface(all().find_map(|n| n.child("latin")?.attr("typeface")).unwrap_or("+mn-lt"));
                let link = run.is_some_and(|r| r.child("hlinkClick").is_some());
                let raise = all().find_map(|n| n.number("baseline")).unwrap_or(0.0) / 100_000.0;
                let size = all().find_map(|n| n.number("sz")).unwrap_or(1800.0) / 100.0 * shrink;
                Font {
                    name,
                    size: size * scale * if raise != 0.0 { 0.66 } else { 1.0 },
                    bold: on("b") || bold,
                    italic: on("i"),
                    underline: link || all().find_map(|n| n.attr("u")).is_some_and(|u| u != "none"),
                    color: if link { self.scheme("hlink") } else { None }.or(color).unwrap_or(Color(0.0, 0.0, 0.0, 1.0)),
                    raise: raise * size,
                }
            };
            let mut runs: Vec<(Font, String)> = vec![];
            for run in &p.nodes {
                match run.name.as_str() {
                    "r" | "fld" => {
                        let text = run.child("t").map_or("", |t| &t.text);
                        let own = run.child("rPr");
                        let caps = own.into_iter().chain(letters.iter().copied()).find_map(|n| n.attr("cap")) == Some("all");
                        runs.push((make(own), if caps { text.to_uppercase() } else { text.into() }));
                    }
                    "br" => runs.push((make(run.child("rPr")), "\u{2028}".into())),
                    _ => {}
                }
            }
            let empty = runs.iter().all(|r| r.1.is_empty());
            if runs.is_empty() {
                runs.push((make(p.child("endParaRPr")), String::new()));
            }
            let size = runs[0].0.size;
            let (left, indent) = (number("marL").unwrap_or(0.0) / EMU, number("indent").unwrap_or(0.0) / EMU);
            // The nearest that says something about the bullet
            let bullet = chain.iter().find_map(|n| n.nodes.iter().find(|n| matches!(n.name.as_str(), "buNone" | "buChar" | "buAutoNum" | "buBlip")));
            let mark = match bullet.map(|b| (b.name.as_str(), b)) {
                Some(("buChar", b)) => {
                    let font = chain.iter().find_map(|n| n.child("buFont")?.attr("typeface")).unwrap_or("");
                    let mark = b.attr("char").unwrap_or("•");
                    Some(if font.starts_with("Wingdings") { symbol(mark) } else { mark.to_string() })
                }
                Some(("buBlip", _)) => Some("•".into()),
                Some(("buAutoNum", b)) if !empty => {
                    counts[level] = if counts[level] == 0 { b.number("startAt").unwrap_or(1.0) as usize } else { counts[level] + 1 };
                    Some(automatic(counts[level], b.attr("type").unwrap_or("")))
                }
                _ => None,
            };
            if !matches!(bullet.map(|b| b.name.as_str()), Some("buAutoNum")) {
                counts[level] = 0;
            }
            counts[level + 1..].fill(0);
            if let Some(mark) = mark.filter(|_| !empty) {
                let color = chain.iter().find_map(|n| self.color(n.child("buClr")?, None)).unwrap_or(runs[0].0.color);
                let part = chain.iter().find_map(|n| n.child("buSzPct")?.number("val")).map_or(1.0, |v| v / 100_000.0);
                let first = &runs[0].0;
                let look = Font { color, size: size * part, underline: false, raise: 0.0, ..first.clone() };
                runs.insert(0, (look, format!("{mark}\t")));
            }
            let space = |name: &str| {
                let node = chain.iter().find_map(|n| n.child(name));
                node.map_or(0.0, |n| match (n.val("spcPts"), n.val("spcPct")) {
                    (Some(points), _) => points.parse().unwrap_or(0.0) / 100.0,
                    (_, Some(part)) => part.trim_end_matches('%').parse().unwrap_or(0.0) / 100_000.0 * size * 1.2,
                    _ => 0.0,
                })
            };
            let line = chain.iter().find_map(|n| n.child("lnSpc")).map_or(1.0, |n| match n.val("spcPct") {
                Some(part) => part.trim_end_matches('%').parse().unwrap_or(100_000.0) / 100_000.0,
                None => n.val("spcPts").and_then(|v| v.parse::<f64>().ok()).map_or(1.0, |v| v / 100.0 / (size * 1.2)),
            });
            let align = match chain.iter().find_map(|n| n.attr("algn")) {
                Some("ctr") => 2,
                Some("r") => 1,
                Some("just" | "dist") => 3,
                _ => 0,
            };
            let before = if paragraphs.is_empty() { 0.0 } else { space("spcBef") * shrink };
            let shape = Paragraph { align, first: (left + indent).max(0.0), left, before, after: space("spcAft") * shrink, line: (line - tight).max(0.5) };
            paragraphs.push((shape, runs));
        }
        let empty = paragraphs.iter().all(|p| p.1.iter().all(|r| r.1.trim().is_empty()));
        (!empty).then(|| Text::new(&paragraphs))
    }

    fn text(&self, body: &Node, bodies: &[&Node], style: &str, given: Option<Color>, room: Rect, out: &mut Vec<Op>) {
        let Some(text) = self.compose(body, bodies, style, given, false) else { return };
        let settings: Vec<&Node> = bodies.iter().filter_map(|b| b.child("bodyPr")).collect();
        let attr = |name: &str| settings.iter().find_map(|s| s.attr(name));
        let inset = |name: &str, usual: f64| attr(name).and_then(|v| v.parse::<f64>().ok()).map_or(usual, |v| v / EMU);
        let mut r = room;
        let sideways = match attr("vert") {
            Some("vert" | "eaVert") => 90.0,
            Some("vert270") => 270.0,
            _ => 0.0,
        };
        out.push(Op::Save);
        if sideways != 0.0 {
            let (to, back) = around(r);
            out.extend([to, Op::Transform(Matrix::rotate(sideways)), back]);
            r = Rect { x: r.x + (r.w - r.h) / 2.0, y: r.y + (r.h - r.w) / 2.0, w: r.h, h: r.w };
        }
        let (left, top) = (inset("lIns", 7.2), inset("tIns", 3.6));
        r = Rect { x: r.x + left, y: r.y + top, w: r.w - left - inset("rIns", 7.2), h: r.h - top - inset("bIns", 3.6) };
        if attr("wrap") == Some("none") {
            // As long as it needs, from the middle of its room
            let (wide, _) = text.size(1e5);
            let align = body.all("p").find_map(|p| p.child("pPr")?.attr("algn"));
            let more = (wide + 1.0 - r.w).max(0.0);
            r.x -= more
                * if align == Some("ctr") {
                    0.5
                } else if align == Some("r") {
                    1.0
                } else {
                    0.0
                };
            r.w += more;
        }
        r.w = r.w.max(1.0);
        let (_, tall) = text.size(r.w);
        r.y += match attr("anchor") {
            Some("ctr") => (r.h - tall) / 2.0,
            Some("b") => r.h - tall,
            _ => 0.0,
        };
        r.h = tall;
        out.extend([Op::Text(text, r), Op::Restore]);
    }

    // ---- tables, charts, diagrams

    fn graphic(&self, shape: &Node, out: &mut Vec<Op>) {
        let (Some(f), Some(data)) = (shape.child("xfrm").and_then(frame), shape.path(&["graphic", "graphicData"])) else { return };
        if let Some(table) = data.child("tbl") {
            return self.table(table, f.rect, out);
        }
        if let Some(part) = data.child("chart").and_then(|c| self.part.link(c.attr("r:id")?)) {
            let part = self.slides.part(Some(part));
            let accents: Vec<Color> = (1..=6).filter_map(|i| self.scheme(&format!("accent{i}"))).collect();
            let text = self.scheme("tx1").unwrap_or(Color(0.0, 0.0, 0.0, 1.0));
            return chart::draw(&part.root, f.rect, &accents, text, &self.typeface("+mn-lt").0, &|node| self.color(node, None), out);
        }
        // The drawing of a diagram is in a file named by another file
        if let Some(ids) = data.child("relIds") {
            let model = self.slides.part(ids.attr("r:dm").and_then(|id| self.part.link(id)));
            let id = model.root.find("dataModelExt").and_then(|d| d.attr("relId"));
            let drawing = self.slides.part(id.and_then(|id| self.part.link(id)).or(self.part.kind("diagramDrawing")));
            if let Some(tree) = drawing.root.child("spTree") {
                out.extend([Op::Save, Op::Transform(Matrix::shift(f.rect.x, f.rect.y))]);
                Slide { part: &drawing, ..*self }.tree(tree, true, out);
                out.push(Op::Restore);
            }
            return;
        }
        if let Some(pic) = data.find("pic") {
            self.shape(pic, out);
        }
    }

    fn table(&self, table: &Node, at: Rect, out: &mut Vec<Op>) {
        let cols: Vec<f64> = table.child("tblGrid").map_or(vec![], |g| g.all("gridCol").map(|c| c.number("w").unwrap_or(0.0) / EMU).collect());
        let settings = table.child("tblPr");
        let on = |name: &str| settings.is_some_and(|p| p.attr(name) == Some("1"));
        // The usual style of PowerPoint, which isn't in the file
        let styled = settings.is_some_and(|p| p.child("tableStyleId").is_some_and(|id| !id.text.contains("2D5ABB26")));
        let accent = self.scheme("accent1").unwrap_or(Color(0.3, 0.5, 0.8, 1.0));
        let pale = |v: f64| Color(1.0 - (1.0 - accent.0) * v, 1.0 - (1.0 - accent.1) * v, 1.0 - (1.0 - accent.2) * v, 1.0);
        let white = Color(1.0, 1.0, 1.0, 1.0);
        let rows: Vec<&Node> = table.all("tr").collect();
        struct Made<'a> {
            row: usize,
            x: f64,
            w: f64,
            rows: usize,
            text: Option<Text>,
            settings: Option<&'a Node>,
            edge: [f64; 4],
            head: bool,
        }
        let mut cells = vec![];
        let mut heights: Vec<f64> = rows.iter().map(|r| r.number("h").unwrap_or(0.0) / EMU).collect();
        for (i, row) in rows.iter().enumerate() {
            for (n, cell) in row.all("tc").enumerate() {
                if matches!(cell.attr("hMerge").or(cell.attr("vMerge")), Some("1" | "true")) {
                    continue;
                }
                let span = |name: &str| cell.number(name).unwrap_or(1.0).max(1.0) as usize;
                let x = at.x + cols.iter().take(n).sum::<f64>();
                let w = cols.iter().skip(n).take(span("gridSpan")).sum::<f64>();
                let settings = cell.child("tcPr");
                let side = |name: &str, usual: f64| settings.and_then(|s| s.number(name)).map_or(usual, |v| v / EMU);
                let edge = [side("marL", 7.2), side("marT", 3.6), side("marR", 7.2), side("marB", 3.6)];
                let head = on("firstRow") && i == 0 || on("firstCol") && n == 0;
                let given = if head && styled { Some(self.scheme("bg1").unwrap_or(white)) } else { None };
                let text = cell.child("txBody").and_then(|body| self.compose(body, &[body], "otherStyle", given, head && styled));
                if let (Some(text), 1) = (&text, span("rowSpan")) {
                    heights[i] = heights[i].max(text.size((w - edge[0] - edge[2]).max(1.0)).1 + edge[1] + edge[3]);
                }
                cells.push(Made { row: i, x, w, rows: span("rowSpan"), text, settings, edge, head });
            }
        }
        for cell in cells {
            let y = at.y + heights[..cell.row].iter().sum::<f64>();
            let r = Rect { x: cell.x, y, w: cell.w, h: heights.iter().skip(cell.row).take(cell.rows).sum() };
            let band = if on("bandRow") && (cell.row + on("firstRow") as usize).is_multiple_of(2) { 0.4 } else { 0.2 };
            let usual = styled.then(|| Paint::Solid(if cell.head { accent } else { pale(band) }));
            self.fill(&rectangle(r), r, cell.settings.and_then(|s| self.paint(s, None)).or(usual), out);
            for (name, from, to) in [
                ("lnL", (r.x, r.y), (r.x, r.y + r.h)),
                ("lnR", (r.x + r.w, r.y), (r.x + r.w, r.y + r.h)),
                ("lnT", (r.x, r.y), (r.x + r.w, r.y)),
                ("lnB", (r.x, r.y + r.h), (r.x + r.w, r.y + r.h)),
            ] {
                let own = cell.settings.and_then(|s| s.child(name));
                let color = match own.and_then(|ln| self.paint(ln, None)) {
                    Some(Paint::Solid(color)) => Some(color),
                    Some(_) => None,
                    None if styled => Some(white),
                    None => Some(self.scheme("tx1").unwrap_or(Color(0.0, 0.0, 0.0, 1.0))),
                };
                if let Some(color) = color {
                    let width = own.and_then(|ln| ln.number("w")).map_or(1.0, |w| w / EMU);
                    out.push(Op::Stroke(vec![Step::Move(from.0, from.1), Step::Line(to.0, to.1)], color, width, vec![]));
                }
            }
            if let Some(text) = cell.text {
                let [left, top, right, bottom] = cell.edge;
                let w = (r.w - left - right).max(1.0);
                let tall = text.size(w).1;
                let free = r.h - top - bottom - tall;
                let down = match cell.settings.and_then(|s| s.attr("anchor")) {
                    Some("ctr") => free / 2.0,
                    Some("b") => free,
                    _ => 0.0,
                };
                out.push(Op::Text(text, Rect { x: r.x + left, y: r.y + top + down.max(0.0), w, h: tall }));
            }
        }
    }
}

/// Changes how light a color is, from 0 to 1, and keeps the rest.
fn lightness(c: Color, change: impl Fn(f64) -> f64) -> Color {
    let (high, low) = (c.0.max(c.1).max(c.2), c.0.min(c.1).min(c.2));
    let (l, d) = ((high + low) / 2.0, high - low);
    let s = if d == 0.0 { 0.0 } else { d / (1.0 - (2.0 * l - 1.0).abs()).max(1e-9) };
    let new = change(l).clamp(0.0, 1.0);
    let wide = (1.0 - (2.0 * new - 1.0).abs()) * s;
    // Each channel keeps its place between the lowest and the highest
    let move_ = |v: f64| if d == 0.0 { new } else { (new - wide / 2.0 + (v - low) / d * wide).clamp(0.0, 1.0) };
    Color(move_(c.0), move_(c.1), move_(c.2), c.3)
}

/// The signs most used as bullets in the font of signs of Microsoft.
fn symbol(mark: &str) -> String {
    match mark {
        "§" => "▪",
        "ü" => "✓",
        "Ø" => "➢",
        "q" => "❑",
        "v" => "❖",
        "l" => "●",
        "n" => "■",
        "u" => "◆",
        "à" => "→",
        _ => "•",
    }
    .into()
}

fn automatic(n: usize, kind: &str) -> String {
    let letter = |a: u8| ((a + ((n - 1) % 26) as u8) as char).to_string();
    let text = match kind {
        k if k.starts_with("alphaLc") => letter(b'a'),
        k if k.starts_with("alphaUc") => letter(b'A'),
        _ => n.to_string(),
    };
    match kind {
        k if k.ends_with("ParenBoth") => format!("({text})"),
        k if k.ends_with("ParenR") => format!("{text})"),
        k if k.ends_with("Plain") => text,
        _ => format!("{text}."),
    }
}

/// The point of an arrow at the end of a path, or at its start.
fn arrow(path: &[Step], at_end: bool, width: f64) -> Option<Vec<Step>> {
    let mut points = vec![];
    for step in path {
        match *step {
            Step::Move(x, y) | Step::Line(x, y) => points.push((x, y)),
            Step::Curve([ax, ay, bx, by, x, y]) => points.extend([(ax, ay), (bx, by), (x, y)]),
            Step::Close => {}
        }
    }
    if !at_end {
        points.reverse();
    }
    let tip = *points.last()?;
    let from = *points.iter().rev().find(|p| (p.0 - tip.0).hypot(p.1 - tip.1) > 0.01)?;
    let long = (tip.0 - from.0).hypot(tip.1 - from.1);
    let (dx, dy) = ((tip.0 - from.0) / long, (tip.1 - from.1) / long);
    let size = (width * 3.0).max(5.0);
    let corner = |side: f64| Step::Line(tip.0 - dx * size + dy * size * side * 0.5, tip.1 - dy * size - dx * size * side * 0.5);
    Some(vec![Step::Move(tip.0 + dx * width, tip.1 + dy * width), corner(1.0), corner(-1.0), Step::Close])
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn colors_get_lighter() {
        let Color(r, g, b, _) = lightness(Color(0.2, 0.4, 0.8, 1.0), |l| l * 0.4 + 0.6);
        assert!((r - 0.68).abs() < 0.01 && (g - 0.76).abs() < 0.02 && (b - 0.92).abs() < 0.01, "{r} {g} {b}");
        assert_eq!(lightness(Color(0.0, 0.0, 0.0, 1.0), |l| l + 0.5), Color(0.5, 0.5, 0.5, 1.0));
    }

    #[test]
    fn signs() {
        assert_eq!(automatic(28, "alphaLcParenR"), "b)");
        assert_eq!(automatic(3, "arabicPeriod"), "3.");
    }
}
