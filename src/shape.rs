//! The outlines of the shapes of Office. The rare ones are drawn as rectangles.
use crate::mac::{Rect, Step};
use crate::xml::Node;
use std::collections::HashMap;

pub fn rectangle(r: Rect) -> Vec<Step> {
    polygon(r, &[(0.0, 0.0), (1.0, 0.0), (1.0, 1.0), (0.0, 1.0)])
}

/// Corners given as parts of the rectangle.
fn polygon(r: Rect, corners: &[(f64, f64)]) -> Vec<Step> {
    let at = |p: &(f64, f64)| (r.x + p.0 * r.w, r.y + p.1 * r.h);
    let mut steps: Vec<Step> = corners.iter().map(at).map(|(x, y)| Step::Line(x, y)).collect();
    if let Some(Step::Line(x, y)) = steps.first().copied() {
        steps[0] = Step::Move(x, y);
    }
    steps.push(Step::Close);
    steps
}

/// Part of an ellipse with this center, as curves. Angles in degrees, clockwise from the right.
fn arc(steps: &mut Vec<Step>, (cx, cy): (f64, f64), (rx, ry): (f64, f64), start: f64, sweep: f64) {
    let parts = (sweep.abs() / 90.0).ceil().clamp(1.0, 8.0);
    let part = (sweep / parts).to_radians();
    let k = 4.0 / 3.0 * (part / 4.0).tan();
    let mut a = start.to_radians();
    for _ in 0..parts as usize {
        let b = a + part;
        let ((sa, ca), (sb, cb)) = (a.sin_cos(), b.sin_cos());
        let at = |x: f64, y: f64| (cx + x * rx, cy + y * ry);
        let (p, q, end) = (at(ca - k * sa, sa + k * ca), at(cb + k * sb, sb - k * cb), at(cb, sb));
        steps.push(Step::Curve([p.0, p.1, q.0, q.1, end.0, end.1]));
        a = b;
    }
}

pub fn ellipse(r: Rect) -> Vec<Step> {
    let (rx, ry) = (r.w / 2.0, r.h / 2.0);
    let mut steps = vec![Step::Move(r.x + r.w, r.y + ry)];
    arc(&mut steps, (r.x + rx, r.y + ry), (rx, ry), 0.0, 360.0);
    steps.push(Step::Close);
    steps
}

/// A rectangle with corners of these radiuses: top left, top right, bottom right, bottom left.
fn round(r: Rect, corners: [f64; 4]) -> Vec<Step> {
    let [a, b, c, d] = corners.map(|v| v.clamp(0.0, r.w.min(r.h) / 2.0));
    let (right, bottom) = (r.x + r.w, r.y + r.h);
    let mut steps = vec![Step::Move(r.x + a, r.y), Step::Line(right - b, r.y)];
    arc(&mut steps, (right - b, r.y + b), (b, b), -90.0, 90.0);
    steps.push(Step::Line(right, bottom - c));
    arc(&mut steps, (right - c, bottom - c), (c, c), 0.0, 90.0);
    steps.push(Step::Line(r.x + d, bottom));
    arc(&mut steps, (r.x + d, bottom - d), (d, d), 90.0, 90.0);
    steps.push(Step::Line(r.x, r.y + a));
    arc(&mut steps, (r.x + a, r.y + a), (a, a), 180.0, 90.0);
    steps.push(Step::Close);
    steps
}

/// A shape by its name. `adjust` says where its yellow handles are, in 100000ths.
pub fn outline(kind: &str, r: Rect, adjust: impl Fn(&str) -> Option<f64>) -> Vec<Step> {
    let Rect { x, y, w, h } = r;
    let small = w.min(h);
    let adj = |name: &str, usual: f64| adjust(name).unwrap_or(usual) / 100_000.0;
    let first = |usual: f64| adjust("adj").or_else(|| adjust("adj1")).unwrap_or(usual) / 100_000.0;
    let line = |points: &[(f64, f64)]| {
        let mut steps = polygon(r, points);
        steps.pop();
        steps
    };
    // Parts of the width and of the height taken by a length
    let (pw, ph) = (|v: f64| v / w.max(0.01), |v: f64| v / h.max(0.01));
    match kind {
        "ellipse" | "flowChartConnector" => ellipse(r),
        "roundRect" | "flowChartAlternateProcess" | "wedgeRoundRectCallout" => {
            let corner = if kind == "roundRect" { first(16667.0) } else { 0.16667 };
            round(r, [corner * small; 4])
        }
        "flowChartTerminator" => round(r, [small / 2.0; 4]),
        "round1Rect" => round(r, [0.0, first(16667.0) * small, 0.0, 0.0]),
        "round2SameRect" => round(r, [first(16667.0) * small, first(16667.0) * small, adj("adj2", 0.0) * small, adj("adj2", 0.0) * small]),
        "round2DiagRect" => round(r, [first(16667.0) * small, adj("adj2", 0.0) * small, first(16667.0) * small, adj("adj2", 0.0) * small]),
        "line" | "straightConnector1" => line(&[(0.0, 0.0), (1.0, 1.0)]),
        "bentConnector2" => line(&[(0.0, 0.0), (1.0, 0.0), (1.0, 1.0)]),
        k if k.starts_with("bentConnector") => {
            let middle = first(50000.0);
            line(&[(0.0, 0.0), (middle, 0.0), (middle, 1.0), (1.0, 1.0)])
        }
        k if k.starts_with("curvedConnector") => {
            let middle = x + w * first(50000.0);
            vec![Step::Move(x, y), Step::Curve([middle, y, middle, y + h, x + w, y + h])]
        }
        "triangle" | "flowChartExtract" => polygon(r, &[(first(50000.0), 0.0), (1.0, 1.0), (0.0, 1.0)]),
        "rtTriangle" => polygon(r, &[(0.0, 0.0), (1.0, 1.0), (0.0, 1.0)]),
        "diamond" | "flowChartDecision" => polygon(r, &[(0.5, 0.0), (1.0, 0.5), (0.5, 1.0), (0.0, 0.5)]),
        "parallelogram" | "flowChartInputOutput" => {
            let d = pw(first(25000.0) * small);
            polygon(r, &[(d, 0.0), (1.0, 0.0), (1.0 - d, 1.0), (0.0, 1.0)])
        }
        "trapezoid" => {
            let d = pw(first(25000.0) * small);
            polygon(r, &[(d, 0.0), (1.0 - d, 0.0), (1.0, 1.0), (0.0, 1.0)])
        }
        "hexagon" => {
            let d = pw(first(25000.0) * small);
            polygon(r, &[(d, 0.0), (1.0 - d, 0.0), (1.0, 0.5), (1.0 - d, 1.0), (d, 1.0), (0.0, 0.5)])
        }
        "octagon" => {
            let (d, e) = (pw(first(29289.0) * small), ph(first(29289.0) * small));
            polygon(r, &[(d, 0.0), (1.0 - d, 0.0), (1.0, e), (1.0, 1.0 - e), (1.0 - d, 1.0), (d, 1.0), (0.0, 1.0 - e), (0.0, e)])
        }
        "pentagon" => polygon(r, &[(0.5, 0.0), (1.0, 0.382), (0.809, 1.0), (0.191, 1.0), (0.0, 0.382)]),
        "homePlate" => {
            let d = pw(first(50000.0) * small);
            polygon(r, &[(0.0, 0.0), (1.0 - d, 0.0), (1.0, 0.5), (1.0 - d, 1.0), (0.0, 1.0)])
        }
        "chevron" => {
            let d = pw(first(50000.0) * small);
            polygon(r, &[(0.0, 0.0), (1.0 - d, 0.0), (1.0, 0.5), (1.0 - d, 1.0), (0.0, 1.0), (d, 0.5)])
        }
        "rightArrow" | "leftArrow" | "leftRightArrow" => {
            let (t, d) = ((1.0 - adj("adj1", 50000.0)) / 2.0, pw(adj("adj2", 50000.0) * small));
            let right = [(1.0 - d, t), (1.0 - d, 0.0), (1.0, 0.5), (1.0 - d, 1.0), (1.0 - d, 1.0 - t)];
            let left = right.map(|(x, y)| (1.0 - x, 1.0 - y));
            match kind {
                "rightArrow" => polygon(r, &[&[(0.0, t)], &right[..], &[(0.0, 1.0 - t)]].concat()),
                "leftArrow" => polygon(r, &[&[(1.0, 1.0 - t)], &left[..], &[(1.0, t)]].concat()),
                _ => polygon(r, &[right, left].concat()),
            }
        }
        "downArrow" | "upArrow" | "upDownArrow" => {
            let (t, d) = ((1.0 - adj("adj1", 50000.0)) / 2.0, ph(adj("adj2", 50000.0) * small));
            let down = [(1.0 - t, 1.0 - d), (1.0, 1.0 - d), (0.5, 1.0), (0.0, 1.0 - d), (t, 1.0 - d)];
            let up = down.map(|(x, y)| (1.0 - x, 1.0 - y));
            match kind {
                "downArrow" => polygon(r, &[&[(1.0 - t, 0.0)], &down[..], &[(t, 0.0)]].concat()),
                "upArrow" => polygon(r, &[&[(t, 1.0)], &up[..], &[(1.0 - t, 1.0)]].concat()),
                _ => polygon(r, &[down, up].concat()),
            }
        }
        "plus" | "mathPlus" => {
            let d = first(if kind == "plus" { 25000.0 } else { 38240.0 });
            let (a, b) = (pw(d * small), ph(d * small));
            let (c, e) = (1.0 - a, 1.0 - b);
            polygon(r, &[(a, 0.0), (c, 0.0), (c, b), (1.0, b), (1.0, e), (c, e), (c, 1.0), (a, 1.0), (a, e), (0.0, e), (0.0, b), (a, b)])
        }
        k if k.starts_with("star") && k[4..].parse::<usize>().is_ok() => {
            let count = k[4..].parse::<usize>().unwrap_or(5).clamp(3, 32);
            let inner = if count == 5 { 0.382 } else { adj("adj", 37500.0) * 2.0 };
            let corner = |i: usize| {
                let angle = std::f64::consts::PI * i as f64 / count as f64;
                let far = if i.is_multiple_of(2) { 0.5 } else { 0.5 * inner };
                (0.5 + far * angle.sin(), 0.5 - far * angle.cos())
            };
            polygon(r, &(0..count * 2).map(corner).collect::<Vec<_>>())
        }
        "donut" => {
            let d = first(25000.0) * small;
            // The hole goes the other way round
            let mut steps = ellipse(r);
            let (rx, ry) = (w / 2.0 - d, h / 2.0 - d);
            steps.push(Step::Move(x + w / 2.0 + rx, y + h / 2.0));
            arc(&mut steps, (x + w / 2.0, y + h / 2.0), (rx, ry), 0.0, -360.0);
            steps.push(Step::Close);
            steps
        }
        "pie" | "chord" | "arc" => {
            let angle = |name: &str, usual: f64| adjust(name).unwrap_or(usual) / 60000.0;
            let (a, b) = match kind {
                "pie" => (angle("adj1", 0.0), angle("adj2", 16_200_000.0)),
                "chord" => (angle("adj1", 2_700_000.0), angle("adj2", 16_200_000.0)),
                _ => (angle("adj1", 16_200_000.0), angle("adj2", 0.0)),
            };
            slice(r, a, (b - a).rem_euclid(360.0), kind != "arc", kind == "pie")
        }
        "can" | "flowChartMagneticDisk" => {
            let d = first(25000.0) * small / 2.0;
            let (rx, cx) = (w / 2.0, x + w / 2.0);
            let mut steps = vec![Step::Move(x, y + d)];
            arc(&mut steps, (cx, y + d), (rx, d), 180.0, 180.0);
            steps.push(Step::Line(x + w, y + h - d));
            arc(&mut steps, (cx, y + h - d), (rx, d), 0.0, 180.0);
            steps.push(Step::Close);
            steps
        }
        _ => rectangle(r),
    }
}

/// Part of an ellipse: only its edge, closed, or closed through the middle.
pub fn slice(r: Rect, start: f64, sweep: f64, closed: bool, middle: bool) -> Vec<Step> {
    let (rx, ry) = (r.w / 2.0, r.h / 2.0);
    let (cx, cy) = (r.x + rx, r.y + ry);
    let (sin, cos) = start.to_radians().sin_cos();
    let mut steps = vec![Step::Move(cx + cos * rx, cy + sin * ry)];
    arc(&mut steps, (cx, cy), (rx, ry), start, sweep);
    if middle {
        steps.push(Step::Line(cx, cy));
    }
    if closed {
        steps.push(Step::Close);
    }
    steps
}

/// A shape drawn by hand, which has its own points.
pub fn custom(shape: &Node, r: Rect) -> Vec<Step> {
    let mut out = vec![];
    for path in shape.path(&["pathLst"]).into_iter().flat_map(|l| l.all("path")) {
        let side = |name: &str, own: f64| path.number(name).filter(|v| *v > 0.0).unwrap_or(own * 12700.0);
        let (pw, ph) = (side("w", r.w), side("h", r.h));
        // The measures that have a name, some of them calculated
        let mut names: HashMap<&str, f64> =
            HashMap::from([("l", 0.0), ("t", 0.0), ("w", pw), ("r", pw), ("h", ph), ("b", ph), ("hc", pw / 2.0), ("vc", ph / 2.0), ("ss", pw.min(ph))]);
        for guide in ["avLst", "gdLst"].iter().filter_map(|l| shape.child(l)).flat_map(|l| l.all("gd")) {
            let mut words = guide.attr("fmla").unwrap_or("").split_whitespace();
            let kind = words.next().unwrap_or("");
            let v: Vec<f64> = words.map(|w| w.parse().unwrap_or_else(|_| names.get(w).copied().unwrap_or(0.0))).collect();
            let v = |i: usize| v.get(i).copied().unwrap_or(0.0);
            let value = match kind {
                "*/" => v(0) * v(1) / if v(2) == 0.0 { 1.0 } else { v(2) },
                "+-" => v(0) + v(1) - v(2),
                "+/" => (v(0) + v(1)) / if v(2) == 0.0 { 1.0 } else { v(2) },
                "max" => v(0).max(v(1)),
                "min" => v(0).min(v(1)),
                "pin" => v(1).clamp(v(0).min(v(2)), v(2).max(v(0))),
                "?:" => {
                    if v(0) > 0.0 {
                        v(1)
                    } else {
                        v(2)
                    }
                }
                _ => v(0),
            };
            names.insert(guide.attr("name").unwrap_or(""), value);
        }
        let number = |node: &Node, name: &str| node.attr(name).map_or(0.0, |v| v.parse().unwrap_or_else(|_| names.get(v).copied().unwrap_or(0.0)));
        let at = |p: &Node| (r.x + number(p, "x") / pw * r.w, r.y + number(p, "y") / ph * r.h);
        let mut last = (r.x, r.y);
        for step in &path.nodes {
            let points: Vec<(f64, f64)> = step.all("pt").map(at).collect();
            match (step.name.as_str(), points.as_slice()) {
                ("moveTo", [p]) => out.push(Step::Move(p.0, p.1)),
                ("lnTo", [p]) => out.push(Step::Line(p.0, p.1)),
                ("cubicBezTo", [a, b, c]) => out.push(Step::Curve([a.0, a.1, b.0, b.1, c.0, c.1])),
                ("quadBezTo", [a, b]) => {
                    let near = |p: (f64, f64)| (p.0 + (a.0 - p.0) * 2.0 / 3.0, p.1 + (a.1 - p.1) * 2.0 / 3.0);
                    let (p, q) = (near(last), near(*b));
                    out.push(Step::Curve([p.0, p.1, q.0, q.1, b.0, b.1]));
                }
                ("arcTo", _) => {
                    let (rx, ry) = (number(step, "wR") / pw * r.w, number(step, "hR") / ph * r.h);
                    let (start, sweep) = (number(step, "stAng") / 60000.0, number(step, "swAng") / 60000.0);
                    let (sin, cos) = start.to_radians().sin_cos();
                    let center = (last.0 - cos * rx, last.1 - sin * ry);
                    arc(&mut out, center, (rx, ry), start, sweep);
                    if let Some(Step::Curve(c)) = out.last() {
                        last = (c[4], c[5]);
                    }
                }
                ("close", _) => out.push(Step::Close),
                _ => {}
            }
            last = points.last().copied().unwrap_or(last);
        }
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn curves_end_where_they_should() {
        let r = Rect { x: 10.0, y: 10.0, w: 100.0, h: 50.0 };
        let Some(Step::Curve(c)) = ellipse(r).get(1).copied() else { panic!() };
        assert!((c[4] - 60.0).abs() < 1e-9 && (c[5] - 60.0).abs() < 1e-9);
        let node = Node::parse(b"<custGeom><gdLst><gd name='a' fmla='*/ w 1 2'/></gdLst><pathLst><path w='200' h='100'><moveTo><pt x='a' y='0'/></moveTo><arcTo wR='100' hR='50' stAng='16200000' swAng='5400000'/><close/></path></pathLst></custGeom>");
        let steps = custom(&node, r);
        assert!(matches!(steps[0], Step::Move(x, y) if x == 60.0 && y == 10.0));
        assert!(matches!(steps[1], Step::Curve(c) if (c[4] - 110.0).abs() < 1e-9 && (c[5] - 35.0).abs() < 1e-9));
        for kind in ["rightArrow", "leftArrow", "star5", "donut", "can", "pie", "unknown", "starless"] {
            assert!(outline(kind, r, |_| None).len() > 3, "{kind}");
        }
    }
}
