//! The charts of Office, simplified: columns, bars, lines, areas, pies and points, from the numbers that
//! are saved in the file.
use crate::mac::{Color, Font, Op, Paragraph, Rect, Step, Text};
use crate::shape::{ellipse, rectangle, slice};
use crate::xml::Node;

struct Series {
    name: String,
    names: Vec<String>,
    values: Vec<f64>,
    /// Places on the horizontal axis, for charts of points.
    xs: Vec<f64>,
    color: Color,
}

fn points(node: Option<&Node>) -> Vec<(usize, String)> {
    let Some(node) = node else { return vec![] };
    let list = ["numCache", "strCache", "numLit", "strLit", "lvl"].iter().find_map(|n| node.find(n));
    let point = |p: &Node| Some((p.number("idx")? as usize, p.child("v")?.text.clone()));
    list.map_or(vec![], |l| l.all("pt").filter_map(point).filter(|p| p.0 < 10_000).collect())
}

fn numbers(node: Option<&Node>) -> Vec<f64> {
    let mut out = vec![];
    for (i, text) in points(node) {
        out.resize(out.len().max(i + 1), f64::NAN);
        out[i] = text.parse().unwrap_or(f64::NAN);
    }
    out
}

/// Numbers for the axis: from, to, step.
fn scale(low: f64, high: f64) -> (f64, f64, f64) {
    let (low, high) = (low.min(0.0), if high <= low.min(0.0) { low.min(0.0) + 1.0 } else { high });
    let rough = (high - low) / 5.0;
    let ten = 10f64.powf(rough.log10().floor());
    let step = [1.0, 2.0, 2.5, 5.0, 10.0].iter().map(|v| v * ten).find(|s| *s >= rough).unwrap_or(ten);
    ((low / step).floor() * step, (high / step - 1e-9).ceil() * step, step)
}

fn short(v: f64) -> String {
    let text = |v: f64| format!("{:.2}", v + 0.0).trim_end_matches('0').trim_end_matches('.').to_string();
    match v.abs() {
        a if a >= 1e9 => text(v / 1e9) + "B",
        a if a >= 1e6 => text(v / 1e6) + "M",
        a if a >= 1e4 => text(v / 1e3) + "K",
        _ => text(v),
    }
}

pub fn draw(root: &Node, at: Rect, accents: &[Color], text: Color, font: &str, color: &dyn Fn(&Node) -> Option<Color>, out: &mut Vec<Op>) {
    let size = (at.h / 24.0).clamp(7.0, 14.0);
    let label = |value: &str, align: u8, r: Rect, size: f64, bold: bool, out: &mut Vec<Op>| {
        let font = Font { name: font.into(), size, bold, italic: false, underline: false, color: text, raise: 0.0 };
        let shape = Paragraph { align, first: 0.0, left: 0.0, before: 0.0, after: 0.0, line: 1.0 };
        out.push(Op::Text(Text::new(&[(shape, vec![(font, value.to_string())])]), r));
    };
    let accent = |i: usize| accents.get(i % accents.len().max(1)).copied().unwrap_or(Color(0.3, 0.5, 0.8, 1.0));
    let Some(plot) = root.find("plotArea") else { return };
    let kinds: Vec<&Node> = plot.nodes.iter().filter(|n| n.name.ends_with("Chart")).collect();
    let read = |(i, s): (usize, &Node)| {
        let look = s.child("spPr");
        let fill = look.and_then(|l| color(l.child("solidFill")?)).or_else(|| look.and_then(|l| color(l.path(&["ln", "solidFill"])?)));
        Series {
            name: points(s.child("tx")).pop().map_or(format!("{}", i + 1), |p| p.1),
            names: points(s.child("cat")).into_iter().map(|p| p.1).collect(),
            values: numbers(s.child("val").or(s.child("yVal"))),
            xs: numbers(s.child("xVal")),
            color: fill.unwrap_or(accent(i)),
        }
    };
    // Each kind with its series: a chart can have columns and lines together
    let mut count = 0;
    let groups: Vec<(&Node, Vec<Series>)> = kinds
        .into_iter()
        .map(|kind| {
            let series: Vec<Series> = kind.all("ser").enumerate().map(|(i, s)| read((count + i, s))).collect();
            count += series.len();
            (kind, series)
        })
        .collect();
    let mut room = Rect { x: at.x + size, y: at.y + size / 2.0, w: at.w - size * 2.0, h: at.h - size };
    let mut title = String::new();
    if let Some(node) = root.path(&["chart", "title"]) {
        collect(node, &mut title);
    }
    if title.is_empty() && count == 1 && root.path(&["chart", "autoTitleDeleted"]).and_then(|a| a.attr("val")) != Some("1") {
        title = groups.iter().flat_map(|g| &g.1).next().map_or(String::new(), |s| s.name.clone());
    }
    if !title.is_empty() {
        label(&title, 2, Rect { h: size * 2.0, ..room }, size * 1.3, true, out);
        (room.y, room.h) = (room.y + size * 2.2, room.h - size * 2.2);
    }
    let round = groups.first().is_some_and(|g| g.0.name.starts_with("pie") || g.0.name.starts_with("doughnut") || g.0.name.starts_with("ofPie"));
    // The legend: a line at the bottom, or on the right for what is round
    let legend: Vec<(String, Color)> = if round {
        groups[0].1.first().map_or(vec![], |s| {
            let points: Vec<&Node> = groups[0].0.child("ser").map_or(vec![], |s| s.all("dPt").collect());
            let own = |i: usize| {
                points.iter().find(|p| p.path(&["idx"]).and_then(|n| n.number("val")) == Some(i as f64)).and_then(|p| color(p.path(&["spPr", "solidFill"])?))
            };
            (0..s.values.len()).map(|i| (s.names.get(i).cloned().unwrap_or((i + 1).to_string()), own(i).unwrap_or(accent(i)))).collect()
        })
    } else {
        groups.iter().flat_map(|g| &g.1).map(|s| (s.name.clone(), s.color)).collect()
    };
    if root.path(&["chart", "legend"]).is_some() && !legend.is_empty() {
        let square = |x: f64, y: f64| rectangle(Rect { x, y: y + size * 0.35, w: size * 0.7, h: size * 0.7 });
        if round {
            let wide = room.w * 0.3;
            room.w -= wide;
            let top = room.y + (room.h - legend.len() as f64 * size * 1.5).max(0.0) / 2.0;
            for (i, (name, color)) in legend.iter().enumerate() {
                let (x, y) = (room.x + room.w, top + i as f64 * size * 1.5);
                out.push(Op::Fill(square(x, y), *color));
                label(name, 0, Rect { x: x + size, y, w: wide - size, h: size * 1.4 }, size, false, out);
            }
        } else {
            let each = (room.w / legend.len() as f64).min(size * 12.0);
            let (left, y) = (room.x + (room.w - each * legend.len() as f64) / 2.0, room.y + room.h - size * 1.4);
            for (i, (name, color)) in legend.iter().enumerate() {
                let x = left + i as f64 * each;
                out.push(Op::Fill(square(x, y), *color));
                label(name, 0, Rect { x: x + size, y, w: each - size, h: size * 1.4 }, size, false, out);
            }
            room.h -= size * 1.8;
        }
    }
    if room.w < 10.0 || room.h < 10.0 {
        return;
    }
    if round {
        let Some(series) = groups[0].1.first() else { return };
        let total: f64 = series.values.iter().filter(|v| **v > 0.0).sum();
        let d = room.w.min(room.h) * 0.92;
        let r = Rect { x: room.x + (room.w - d) / 2.0, y: room.y + (room.h - d) / 2.0, w: d, h: d };
        let mut start = -90.0;
        for (value, (_, color)) in series.values.iter().zip(&legend) {
            let sweep = if *value > 0.0 { value / total * 360.0 } else { 0.0 };
            let part = slice(r, start, sweep, true, true);
            out.extend([Op::Fill(part.clone(), *color), Op::Stroke(part, Color(1.0, 1.0, 1.0, 1.0), 1.0, vec![])]);
            start += sweep;
        }
        if groups[0].0.name.starts_with("doughnut") {
            let hole = Rect { x: r.x + d * 0.25, y: r.y + d * 0.25, w: d * 0.5, h: d * 0.5 };
            out.push(Op::Fill(ellipse(hole), Color(1.0, 1.0, 1.0, 1.0)));
        }
        return;
    }

    let stacked = |kind: &Node| kind.val("grouping").is_some_and(|g| g.contains("tacked"));
    let whole = |kind: &Node| kind.val("grouping") == Some("percentStacked");
    let slots = groups.iter().flat_map(|g| &g.1).map(|s| s.values.len()).max().unwrap_or(0);
    let sum = |series: &[Series], i: usize| series.iter().filter_map(|s| s.values.get(i)).filter(|v| v.is_finite()).map(|v| v.abs()).sum::<f64>();
    let (mut low, mut high) = (0f64, 0f64);
    for (kind, series) in &groups {
        for i in 0..slots {
            let values = || series.iter().filter_map(|s| s.values.get(i)).filter(|v| v.is_finite());
            if whole(kind) {
                high = high.max(1.0);
            } else if stacked(kind) {
                high = high.max(values().filter(|v| **v > 0.0).sum());
                low = low.min(values().filter(|v| **v < 0.0).sum());
            } else {
                (low, high) = values().fold((low, high), |(a, b), v| (a.min(*v), b.max(*v)));
            }
        }
    }
    let (from, to, step) = scale(low, high);
    let sideways = groups.first().is_some_and(|g| g.0.name.starts_with("bar") && g.0.val("barDir") == Some("bar"));
    let names: Vec<String> = groups.iter().flat_map(|g| &g.1).map(|s| s.names.clone()).max_by_key(Vec::len).unwrap_or_default();
    let left = if sideways { names.iter().map(|n| n.chars().count()).max().unwrap_or(1).min(20) as f64 * size * 0.55 + size * 0.5 } else { size * 3.2 };
    let area = Rect { x: room.x + left, y: room.y + size * 0.5, w: room.w - left - size, h: room.h - size * 2.0 };
    let grid = Color(text.0, text.1, text.2, 0.15);
    let along = |v: f64| (v - from) / (to - from);
    let mut v = from;
    while v <= to + step * 0.01 {
        if v.abs() < step * 0.01 {
            v = 0.0;
        }
        let part = along(v);
        let shown = if groups.iter().any(|g| whole(g.0)) { format!("{:.0}%", v * 100.0) } else { short(v) };
        let (a, b, r, align) = if sideways {
            let x = area.x + part * area.w;
            ((x, area.y), (x, area.y + area.h), Rect { x: x - size * 2.0, y: area.y + area.h + size * 0.2, w: size * 4.0, h: size * 1.4 }, 2)
        } else {
            let y = area.y + (1.0 - part) * area.h;
            ((area.x, y), (area.x + area.w, y), Rect { x: room.x, y: y - size * 0.65, w: left - size * 0.4, h: size * 1.4 }, 1)
        };
        out.push(Op::Stroke(vec![Step::Move(a.0, a.1), Step::Line(b.0, b.1)], grid, 0.7, vec![]));
        label(&shown, align, r, size * 0.85, false, out);
        v += step;
    }
    let points = groups.iter().flat_map(|g| &g.1).any(|s| !s.xs.is_empty());
    let (x_from, x_to, x_step) = {
        let all = || groups.iter().flat_map(|g| &g.1).flat_map(|s| &s.xs).copied().filter(|v| v.is_finite());
        scale(all().fold(0.0, f64::min), all().fold(0.0, f64::max))
    };
    let slot = (if sideways { area.h } else { area.w }) / slots.max(1) as f64;
    if points {
        let mut v = x_from;
        while v <= x_to + x_step * 0.01 {
            let x = area.x + (v - x_from) / (x_to - x_from) * area.w;
            label(&short(v), 2, Rect { x: x - size * 2.0, y: area.y + area.h + size * 0.2, w: size * 4.0, h: size * 1.4 }, size * 0.85, false, out);
            v += x_step;
        }
    } else {
        // Not all the names, if they are too close
        let every = if sideways { (size * 1.2 / slot).ceil() } else { (size * 3.0 / slot).ceil() }.max(1.0) as usize;
        for (i, name) in names.iter().enumerate().step_by(every) {
            let r = if sideways {
                // The first is at the bottom
                Rect { x: room.x, y: area.y + area.h - slot * (i as f64 + 0.5) - size * 0.65, w: left - size * 0.4, h: size * 1.4 }
            } else {
                Rect { x: area.x + slot * i as f64, y: area.y + area.h + size * 0.2, w: slot * every as f64, h: size * 1.4 }
            };
            label(name, if sideways { 1 } else { 2 }, r, size * 0.85, false, out);
        }
    }
    let height = |v: f64| area.y + (1.0 - along(v)) * area.h;
    for (kind, series) in &groups {
        let is_bar = kind.name.starts_with("bar");
        let gap = kind.val("gapWidth").and_then(|v| v.trim_end_matches('%').parse::<f64>().ok()).unwrap_or(150.0) / 100.0;
        let side_by_side = if stacked(kind) { 1 } else { series.len().max(1) };
        let thick = slot / (side_by_side as f64 + gap);
        // Where each stack has arrived, up and down
        let mut stack = vec![(0.0, 0.0); slots];
        for (n, s) in series.iter().enumerate() {
            let mut line: Vec<(f64, f64)> = vec![];
            let mut under: Vec<(f64, f64)> = vec![];
            for (i, value) in s.values.iter().enumerate().filter(|v| v.1.is_finite()) {
                let value = if whole(kind) { value / sum(series, i).max(1e-12) } else { *value };
                let side = if value >= 0.0 { &mut stack[i].0 } else { &mut stack[i].1 };
                let start = if stacked(kind) { *side } else { 0.0 };
                *side += value;
                if is_bar {
                    let across = slot * i as f64 + thick * (gap / 2.0 + if stacked(kind) { 0.0 } else { n as f64 });
                    let (a, b) = (along(start).min(along(start + value)), along(start).max(along(start + value)));
                    let r = if sideways {
                        Rect { x: area.x + a * area.w, y: area.y + area.h - across - thick, w: (b - a) * area.w, h: thick }
                    } else {
                        Rect { x: area.x + across, y: area.y + (1.0 - b) * area.h, w: thick, h: (b - a) * area.h }
                    };
                    out.push(Op::Fill(rectangle(r), s.color));
                } else {
                    let x = match s.xs.get(i) {
                        Some(x) if x.is_finite() => area.x + (x - x_from) / (x_to - x_from) * area.w,
                        _ => area.x + slot * (i as f64 + 0.5),
                    };
                    line.push((x, height(start + value)));
                    under.push((x, height(start)));
                }
            }
            if line.is_empty() {
                continue;
            }
            let path = |points: &[(f64, f64)]| -> Vec<Step> {
                points.iter().enumerate().map(|(i, p)| if i == 0 { Step::Move(p.0, p.1) } else { Step::Line(p.0, p.1) }).collect()
            };
            if kind.name.starts_with("area") {
                under.reverse();
                let mut shape = path(&[line.clone(), under].concat());
                shape.push(Step::Close);
                out.push(Op::Fill(shape, s.color));
            } else {
                let dots = kind.name.starts_with("scatter") || kind.name.starts_with("bubble");
                if !dots
                    || kind.val("scatterStyle").is_some_and(|v| v.contains("line") || v.contains("smooth"))
                        && kind.child("ser").is_some_and(|s| s.path(&["spPr", "ln", "noFill"]).is_none())
                {
                    out.push(Op::Stroke(path(&line), s.color, 2.0, vec![]));
                }
                if dots || line.len() < 30 {
                    let d = if dots { 6.0 } else { 5.0 };
                    out.extend(line.iter().map(|(x, y)| Op::Fill(ellipse(Rect { x: x - d / 2.0, y: y - d / 2.0, w: d, h: d }), s.color)));
                }
            }
        }
    }
}

fn collect(node: &Node, out: &mut String) {
    for child in &node.nodes {
        if child.name == "t" || child.name == "v" {
            *out += &child.text;
        }
        collect(child, out);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn axis() {
        assert_eq!(scale(0.0, 93.0), (0.0, 100.0, 20.0));
        assert_eq!(scale(-4.0, 7.0), (-5.0, 7.5, 2.5));
        assert_eq!(scale(0.0, 0.0).0, 0.0);
        assert_eq!((short(12_500.0), short(3.0), short(0.25)), ("12.5K".into(), "3".into(), "0.25".into()));
    }
}
