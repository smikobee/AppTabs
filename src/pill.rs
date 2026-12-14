//! The pill: AppTabs's tab shape, coloured from the docked window.
//!
//! Each docked app has a rounded pill on the screen edge. When it opens, a
//! plain panel holding the app slides out from the edge, with the pill
//! riding on the panel's outer side as its handle.
//!
//! Shapes are described in edge coordinates: `s` runs out from the screen
//! edge, `v` runs along it from the panel's start. `edge_xy` / `edge_sv` map
//! them to pixels in a box against any of the four edges, so one shape works
//! everywhere.
//!
//! Closed, the panel is slid all the way off screen and only the pill shows.
//! The open picture slid back by the panel's depth is exactly the closed
//! picture, so opening and closing never swap one image for a different one.

use crate::render::{Canvas, Image, Mask};
use crate::settings::Edge;

pub fn mix(a: u32, b: u32, t: f32) -> u32 {
    let ch = |c: u32, s: u32| ((c >> s) & 255) as f32;
    let m = |s: u32| ((ch(a, s) + (ch(b, s) - ch(a, s)) * t).round().clamp(0.0, 255.0) as u32) << s;
    m(16) | m(8) | m(0)
}

/// 0xRRGGBB to hue (0–360), saturation and value (0–1).
pub fn rgb_to_hsv(c: u32) -> (f32, f32, f32) {
    let r = ((c >> 16) & 255) as f32 / 255.0;
    let g = ((c >> 8) & 255) as f32 / 255.0;
    let b = (c & 255) as f32 / 255.0;
    let max = r.max(g).max(b);
    let min = r.min(g).min(b);
    let d = max - min;
    let h = if d <= 0.0 {
        0.0
    } else if max == r {
        60.0 * ((g - b) / d).rem_euclid(6.0)
    } else if max == g {
        60.0 * ((b - r) / d + 2.0)
    } else {
        60.0 * ((r - g) / d + 4.0)
    };
    let s = if max <= 0.0 { 0.0 } else { d / max };
    (h, s, max)
}

/// Hue (degrees), saturation and value (0–1) to 0xRRGGBB.
pub fn hsv_to_rgb(h: f32, s: f32, v: f32) -> u32 {
    let h = h.rem_euclid(360.0) / 60.0;
    let (s, v) = (s.clamp(0.0, 1.0), v.clamp(0.0, 1.0));
    let c = v * s;
    let x = c * (1.0 - (h % 2.0 - 1.0).abs());
    let (r, g, b) = match h as i32 {
        0 => (c, x, 0.0),
        1 => (x, c, 0.0),
        2 => (0.0, c, x),
        3 => (0.0, x, c),
        4 => (x, 0.0, c),
        _ => (c, 0.0, x),
    };
    let m = v - c;
    let ch = |t: f32| (((t + m) * 255.0).round().clamp(0.0, 255.0)) as u32;
    ch(r) << 16 | ch(g) << 8 | ch(b)
}

/// The most prominent colour in a logo (premultiplied ARGB pixels): the
/// largest family of similar, colourful pixels, averaged. Logos with no
/// real colour (black, white, grey) give their most common shade.
pub fn logo_colour(px: &[u32]) -> Option<u32> {
    let solid: Vec<u32> = px
        .iter()
        .filter(|&&p| p >> 24 >= 200)
        .map(|&p| {
            let a = p >> 24;
            let un = |s: u32| (((p >> s) & 255) * 255 / a).min(255);
            un(16) << 16 | un(8) << 8 | un(0)
        })
        .collect();
    if solid.is_empty() {
        return None;
    }
    let avg = |list: &[u32]| {
        let n = list.len() as u64;
        let sum = |s: u32| list.iter().map(|&c| ((c >> s) & 255) as u64).sum::<u64>() / n;
        (sum(16) << 16 | sum(8) << 8 | sum(0)) as u32
    };
    // Colourful pixels, grouped by hue (24 families of 15°).
    let mut fam: Vec<Vec<u32>> = vec![Vec::new(); 24];
    for &c in &solid {
        let (h, s, v) = rgb_to_hsv(c);
        if s >= 0.28 && v >= 0.22 {
            fam[(h / 15.0) as usize % 24].push(c);
        }
    }
    // A family and its two neighbours count together (a hue on a border).
    let best = (0..24).max_by_key(|&k| fam[(k + 23) % 24].len() + 2 * fam[k].len() + fam[(k + 1) % 24].len()).unwrap();
    let group: Vec<u32> = [fam[(best + 23) % 24].as_slice(), fam[best].as_slice(), fam[(best + 1) % 24].as_slice()].concat();
    if group.len() * 100 >= solid.len() * 6 {
        return Some(avg(&group));
    }
    // No real colour: the most common shade (to 16 levels per channel).
    let mut counts: std::collections::HashMap<u32, Vec<u32>> = std::collections::HashMap::new();
    for &c in &solid {
        counts.entry(c & 0xF0F0F0).or_default().push(c);
    }
    counts.values().max_by_key(|v| v.len()).map(|v| avg(v))
}

/// Perceived brightness, 0..1.
pub fn luma(c: u32) -> f32 {
    let ch = |s: u32| ((c >> s) & 255) as f32 / 255.0;
    0.2126 * ch(16) + 0.7152 * ch(8) + 0.0722 * ch(0)
}

/// Everything a pill and its panel are painted with, from one fill colour
/// (the docked window's own colour).
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub struct Colors {
    pub fill: u32,
    pub line: u32,
    pub text: u32,
}

impl Colors {
    pub fn from_fill(fill: u32) -> Colors {
        let dark = luma(fill) < 0.35;
        Colors {
            fill,
            // Dark pills get lighter edges so they still read against the desktop.
            line: if dark { mix(fill, 0xFFFFFF, 0.18) } else { mix(fill, 0x000000, 0.25) },
            text: if luma(fill) < 0.55 { 0xF5F5F5 } else { mix(fill, 0x000000, 0.72) },
        }
    }
}

/// How much a rounded corner of radius r eats into the depth at distance `x` from the end.
/// Is (s, v) inside the rounded rectangle s0..s1 × v0..v1 (corner radius r)?
fn in_rrect(s: f32, v: f32, s0: f32, v0: f32, s1: f32, v1: f32, r: f32) -> bool {
    if s < s0 || s > s1 || v < v0 || v > v1 {
        return false;
    }
    let r = r.min((s1 - s0) / 2.0).min((v1 - v0) / 2.0).max(0.0);
    let ds = if s < s0 + r { s0 + r - s } else if s > s1 - r { s - (s1 - r) } else { 0.0 };
    let dv = if v < v0 + r { v0 + r - v } else if v > v1 - r { v - (v1 - r) } else { 0.0 };
    ds * ds + dv * dv <= r * r
}

fn corner(r: f32, x: f32) -> f32 {
    if x >= r {
        0.0
    } else {
        r - (r * r - (r - x) * (r - x)).max(0.0).sqrt()
    }
}

/// A pill and its panel's proportions (px). The pill sits between `start`
/// and `tw` along the panel; in a stack each pill is at a different `start`.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Pill {
    /// How far the pill stands out from the screen edge (or the open panel).
    pub dd: f32,
    pub start: f32,
    pub tw: f32,
    /// The open panel's corner radius.
    pub pr: f32,
    /// The pill's corner radius.
    pub round: f32,
    /// Floating look: the gap between the screen edge and the pill (and the
    /// panel), the gap between an open panel and its pill, and room for the
    /// soft shadow. All 0 for the attached look.
    pub lift: f32,
    pub sep: f32,
    pub shade: f32,
}

impl Pill {
    /// A pill at scale `k`. `thick` is how far it stands out from the edge
    /// and `long` its length along the edge (both in 96-dpi px); it never
    /// gets shorter than its `label` (icon, and name if shown) needs.
    /// `roundness` 0–100 % goes from softly rounded corners to fully round ends.
    pub fn new(k: f32, label: f32, roundness: i32, thick: i32, long: i32) -> Pill {
        let dd = (thick.max(4) as f32 * k).round();
        let pr = 10.0 * k;
        let start = pr + 3.0 * k;
        let len = (long.max(8) as f32 * k).max(label + 12.0 * k).round();
        let full = dd.min(len / 2.0);
        let soft = (4.0 * k).min(full);
        let round = soft + (full - soft).max(0.0) * roundness.clamp(0, 100) as f32 / 100.0;
        Pill { dd, start, tw: start + len, pr, round, lift: 0.0, sep: 0.0, shade: 0.0 }
    }

    /// The floating look: the pill (and an open panel) sits `gap` px off the
    /// screen edge, fully rounded, with a soft shadow; an open panel carries
    /// its pill alongside, `6` px apart.
    pub fn floating(mut self, k: f32, gap: i32) -> Pill {
        self.lift = (gap.max(0) as f32 * k).round();
        self.sep = (6.0 * k).round();
        self.shade = (10.0 * k).round();
        self.pr = 12.0 * k;
        // Fully rounded corners on all four sides need the radius to fit
        // across the pill as well as along it.
        self.round = self.round.min(self.dd / 2.0);
        self
    }

    pub fn is_floating(&self) -> bool {
        self.sep > 0.0
    }

    pub fn tab_len(&self) -> f32 {
        self.tw - self.start
    }

    /// The same pill moved to `start` along its panel.
    pub fn at(mut self, start: f32) -> Pill {
        let len = self.tab_len();
        self.start = start;
        self.tw = start + len;
        self
    }

    /// Depth of the closed picture (just the pill, plus the floating gap and
    /// shadow room).
    pub fn closed_depth(&self) -> f32 {
        self.lift + self.dd + self.shade
    }

    pub fn label_v(&self) -> f32 {
        (self.start + self.tw) / 2.0
    }

    /// How far the pill stands out at v (≤ 0 outside it): full depth in the
    /// middle, rounded at both ends.
    pub fn tab(&self, v: f32) -> f32 {
        if v < self.start || v > self.tw {
            return -1.0;
        }
        self.dd - corner(self.round, v - self.start) - corner(self.round, self.tw - v)
    }

    /// Is (u, v) inside? u is measured from the panel's outer side (negative
    /// = into the panel), `len` is the panel's length along the edge.
    pub fn inside(&self, u: f32, v: f32, len: f32) -> bool {
        if v < 0.0 || v > len {
            return false;
        }
        if u <= 0.0 {
            let r = self.pr;
            if u > -r {
                let near = if v < r {
                    Some(r - v)
                } else if v > len - r {
                    Some(v - (len - r))
                } else {
                    None
                };
                if let Some(dv) = near {
                    let du = u + r;
                    return du * du + dv * dv <= r * r;
                }
            }
            return true;
        }
        u <= self.tab(v)
    }

    /// The open panel, `depth` deep from the screen edge (s = 0) to its outer
    /// side, flush against the screen edge, with the pill on its outer side.
    pub fn inside_open(&self, s: f32, v: f32, depth: f32, len: f32) -> bool {
        if s < 0.0 {
            return false;
        }
        if self.is_floating() {
            // The panel floats `lift` off the edge, `depth - sep` deep, with
            // round corners; its pill sits alongside, exactly as when closed
            // but `depth` further out (so sliding by `depth` matches).
            let (s0, s1) = (self.lift, self.lift + depth - self.sep);
            return in_rrect(s, v, s0, 0.0, s1, len, self.pr) || self.inside_closed(s - depth, v, len);
        }
        if s < depth / 2.0 {
            return v >= 0.0 && v <= len;
        }
        self.inside(s - depth, v, len)
    }

    /// The closed picture: just the pill. (No border along the screen edge
    /// itself: the shape carries on past it, exactly like the open panel
    /// slid back.)
    pub fn inside_closed(&self, s: f32, v: f32, len: f32) -> bool {
        if self.is_floating() {
            return in_rrect(s, v, self.lift, self.start, self.lift + self.dd, self.tw, self.round);
        }
        self.inside(s, v, len)
    }

    /// The pill's middle, measured out from the screen edge (closed).
    pub fn label_s(&self) -> f32 {
        self.lift + self.dd / 2.0
    }
}

/// Edge coords (s out from the screen edge, v along it) → pixels in a w×h box
/// whose screen-side is against `edge`.
pub fn edge_xy(edge: Edge, w: f32, h: f32, s: f32, v: f32) -> (f32, f32) {
    match edge {
        Edge::Right => (w - s, v),
        Edge::Left => (s, v),
        Edge::Top => (v, s),
        Edge::Bottom => (v, h - s),
    }
}

/// Pixels → edge coords (the inverse of `edge_xy`).
pub fn edge_sv(edge: Edge, w: f32, h: f32, x: f32, y: f32) -> (f32, f32) {
    match edge {
        Edge::Right => (w - x, y),
        Edge::Left => (x, y),
        Edge::Top => (y, x),
        Edge::Bottom => (h - y, x),
    }
}

/// Box size for something `depth` deep and `len` long against `edge`.
pub fn box_size(edge: Edge, depth: i32, len: i32) -> (i32, i32) {
    if edge.is_side() {
        (depth, len)
    } else {
        (len, depth)
    }
}

/// Blend one premultiplied pixel over another.
#[inline]
fn over(dst: u32, src: u32) -> u32 {
    let sa = src >> 24;
    if sa == 255 {
        return src;
    }
    let inv = 255 - sa;
    let ch = |v: u32, s: u32| (v >> s) & 255;
    let m = |s: u32| (ch(src, s) + (ch(dst, s) * inv + 127) / 255).min(255) << s;
    m(24) | m(16) | m(8) | m(0)
}

/// Fill a shape given by `inside(x, y)` within a box, anti-aliased, with a
/// 1 px outline in `line`. Pixels well inside the shape are filled directly;
/// only those near its border are sampled (4×4), which keeps a big open
/// folder fast to draw.
/// Rectangles (x0, y0, x1, y1) known to be well inside the shape are filled
/// straight away.
#[allow(clippy::too_many_arguments)]
pub fn paint_shape_solid(c: &mut Canvas, x0: i32, y0: i32, x1: i32, y1: i32, inside: &dyn Fn(f32, f32) -> bool, fill: u32, line: u32, solid_rects: &[(i32, i32, i32, i32)]) {
    // 4×4 samples at exact binary fractions (1/8, 3/8, …): the closed edge
    // and the open folder slid back then compute bit-identical coordinates,
    // so their pixels match exactly.
    const N: i32 = 4;
    let solid = 0xFF00_0000 | (fill & 0xFFFFFF);
    let (cw, ch) = (c.w, c.h);
    let (x0, y0, x1, y1) = (x0.max(0), y0.max(0), x1.min(cw), y1.min(ch));
    for &(rx0, ry0, rx1, ry1) in solid_rects {
        for py in ry0.max(y0)..ry1.min(y1) {
            let row = (py * cw) as usize;
            c.px[row + rx0.max(x0) as usize..row + rx1.min(x1).max(rx0.max(x0)) as usize].fill(solid);
        }
    }
    let in_solid = |px: i32, py: i32| solid_rects.iter().any(|&(a, b, cc, d)| px >= a && px < cc && py >= b && py < d);
    for py in y0..y1 {
        for px in x0..x1 {
            if in_solid(px, py) {
                continue;
            }
            let (cx, cy) = (px as f32 + 0.5, py as f32 + 0.5);
            // Clear of the border by more than the outline test reaches (±1.5 px)?
            const R: f32 = 1.6;
            let clear = inside(cx, cy)
                && inside(cx - R, cy - R)
                && inside(cx + R, cy - R)
                && inside(cx - R, cy + R)
                && inside(cx + R, cy + R)
                && inside(cx, cy - R)
                && inside(cx, cy + R)
                && inside(cx - R, cy)
                && inside(cx + R, cy);
            let idx = (py * cw + px) as usize;
            if clear {
                c.px[idx] = solid;
                continue;
            }
            let (mut cin, mut cedge) = (0, 0);
            for sy in 0..N {
                for sx in 0..N {
                    let x = px as f32 + (sx as f32 + 0.5) / N as f32;
                    let y = py as f32 + (sy as f32 + 0.5) / N as f32;
                    if inside(x, y) {
                        cin += 1;
                        if !(inside(x - 1.0, y) && inside(x + 1.0, y) && inside(x, y - 1.0) && inside(x, y + 1.0)) {
                            cedge += 1;
                        }
                    }
                }
            }
            if cin == 0 {
                continue;
            }
            let col = mix(fill, line, cedge as f32 / cin as f32);
            let a = cin as f32 / (N * N) as f32;
            let a8 = (a * 255.0 + 0.5) as u32;
            let pm = |s: u32| ((col >> s) & 255) * a8 / 255;
            let src = a8 << 24 | pm(16) << 16 | pm(8) << 8 | pm(0);
            c.px[idx] = over(c.px[idx], src);
        }
    }
}

/// Paint `shape(s, v)` filling a w×h canvas against `edge`. Interior rows are
/// filled directly (most of an open folder), only the borders are sampled.
fn paint_edge_shape(c: &mut Canvas, w: i32, h: i32, edge: Edge, shape: &dyn Fn(f32, f32) -> bool, fill: u32, line: u32) {
    paint_edge_shape_solid(c, w, h, edge, shape, fill, line, &[]);
}

/// The same, with areas (s0, v0, s1, v1) in edge coordinates known to be
/// well inside the shape.
#[allow(clippy::too_many_arguments)]
fn paint_edge_shape_solid(c: &mut Canvas, w: i32, h: i32, edge: Edge, shape: &dyn Fn(f32, f32) -> bool, fill: u32, line: u32, solid: &[(f32, f32, f32, f32)]) {
    let (wf, hf) = (w as f32, h as f32);
    let rects: Vec<(i32, i32, i32, i32)> = solid
        .iter()
        .filter(|r| r.2 > r.0 && r.3 > r.1)
        .map(|&(s0, v0, s1, v1)| {
            let (ax, ay) = edge_xy(edge, wf, hf, s0, v0);
            let (bx, by) = edge_xy(edge, wf, hf, s1, v1);
            (ax.min(bx).ceil() as i32, ay.min(by).ceil() as i32, ax.max(bx).floor() as i32, ay.max(by).floor() as i32)
        })
        .collect();
    paint_shape_solid(c, 0, 0, w, h, &|x, y| {
        let (s, v) = edge_sv(edge, wf, hf, x, y);
        shape(s, v)
    }, fill, line, &rects);
}

/// A label: icon then name, on one line, upright.
pub fn make_label(icon: &Image, text: &Mask, gap: i32, color: u32) -> Image {
    let w = icon.w + if icon.w > 0 { gap } else { 0 } + text.w;
    let h = icon.h.max(text.h).max(1);
    let mut data = vec![0u32; (w.max(1) * h) as usize];
    {
        let mut c = Canvas::new(&mut data, w.max(1), h);
        if icon.w > 0 {
            c.blit(icon, 0, (h - icon.h) / 2);
        }
        c.mask(text, w - text.w, (h - text.h) / 2, color, 1.0);
    }
    Image { w: w.max(1), h, data }
}

/// Turn an image 90°: clockwise (reads top-to-bottom) or counter-clockwise.
pub fn rotate(m: &Image, clockwise: bool) -> Image {
    let (w, h) = (m.h, m.w);
    let mut data = vec![0u32; (w * h) as usize];
    for y in 0..m.h {
        for x in 0..m.w {
            let (nx, ny) = if clockwise { (m.h - 1 - y, x) } else { (y, m.w - 1 - x) };
            data[(ny * w + nx) as usize] = m.data[(y * m.w + x) as usize];
        }
    }
    Image { w, h, data }
}

/// Flip an image left-to-right (a mirror image).
pub fn flip_x(m: &Image) -> Image {
    let mut data = vec![0u32; (m.w * m.h) as usize];
    for y in 0..m.h {
        for x in 0..m.w {
            data[(y * m.w + (m.w - 1 - x)) as usize] = m.data[(y * m.w + x) as usize];
        }
    }
    Image { w: m.w, h: m.h, data: data }
}

/// The label as it sits on a tab against `edge`. On the side edges, `mirror`
/// flips the (now vertical) text left-to-right.
pub fn label_for_edge(label: &Image, edge: Edge, mirror: bool) -> Image {
    let rotated = match edge {
        Edge::Right => rotate(label, false),
        Edge::Left => rotate(label, true),
        _ => return label.clone(),
    };
    if mirror {
        flip_x(&rotated)
    } else {
        rotated
    }
}

fn draw_label(c: &mut Canvas, label: &Image, edge: Edge, w: i32, h: i32, s: f32, v: f32) {
    let (cx, cy) = edge_xy(edge, w as f32, h as f32, s, v);
    c.blit(label, (cx - label.w as f32 / 2.0).round() as i32, (cy - label.h as f32 / 2.0).round() as i32);
}

/// The closed pill in a w×h box against `edge` (depth = closed_depth + 1).
pub fn paint_closed(c: &mut Canvas, f: &Pill, w: i32, h: i32, edge: Edge, len: f32, col: &Colors, label: &Image) {
    if f.is_floating() {
        shadow(c, edge, w, h, f.lift, f.start, f.lift + f.dd, f.tw, f.round, f.shade);
    }
    paint_edge_shape(c, w, h, edge, &|s, v| f.inside_closed(s, v, len), col.fill, col.line);
    draw_label(c, label, edge, w, h, f.label_s(), f.label_v());
}

/// A soft shadow under the rounded rectangle s0..s1 × v0..v1 (edge coords).
#[allow(clippy::too_many_arguments)]
fn shadow(c: &mut Canvas, edge: Edge, w: i32, h: i32, s0: f32, v0: f32, s1: f32, v1: f32, r: f32, size: f32) {
    let (x0, y0) = edge_xy(edge, w as f32, h as f32, s0, v0);
    let (x1, y1) = edge_xy(edge, w as f32, h as f32, s1, v1);
    let (x, y) = (x0.min(x1), y0.min(y1));
    let (rw, rh) = ((x1 - x0).abs(), (y1 - y0).abs());
    // Centred, faint and wide: a soft halo rather than a dark lip.
    c.shadow_rrect(x, y, rw, rh, r, size, 0.14);
}

/// The open panel and its pill in a w×h box against `edge` (box depth =
/// depth + dd + 1).
/// A label for glass tabs: white name over a soft dark shadow.
pub fn make_glass_label(icon: &Image, text: &Mask, gap: i32, dark: bool) -> Image {
    let w = icon.w + if icon.w > 0 { gap } else { 0 } + text.w + 2;
    let h = icon.h.max(text.h + 2).max(1);
    let mut data = vec![0u32; (w.max(1) * h) as usize];
    {
        let mut c = Canvas::new(&mut data, w.max(1), h);
        if icon.w > 0 {
            c.blit(icon, 0, (h - icon.h) / 2);
        }
        let (x, y) = (w - text.w - 2, (h - text.h) / 2);
        if dark {
            // Dark names over light backgrounds: a faint light glow instead.
            c.mask(text, x + 1, y + 1, 0xFFFFFF, 0.35);
            c.mask(text, x, y, 0x1E1E1E, 1.0);
        } else {
            c.mask(text, x + 1, y + 1, 0x000000, 0.30);
            c.mask(text, x, y + 1, 0x000000, 0.25);
            c.mask(text, x, y, 0xFFFFFF, 1.0);
        }
    }
    Image { w: w.max(1), h, data }
}

/// A glass pill: see-through (clear, or tinted with `tint`), lit from the
/// top left: a bright rim that's strongest where light would catch it, a
/// sheen across the top, and a soft shadow outside. Windows blurs what's
/// behind it (see glass.rs).
#[allow(clippy::too_many_arguments)]
pub fn paint_glass(c: &mut Canvas, f: &Pill, w: i32, h: i32, edge: Edge, _len: f32, tint: Option<u32>, label: &Image) {
    let (wf, hf) = (w as f32, h as f32);
    // The tab's rounded rectangle on screen.
    let (ax, ay) = edge_xy(edge, wf, hf, f.lift, f.start);
    let (bx, by) = edge_xy(edge, wf, hf, f.lift + f.dd, f.tw);
    let (x0, y0, x1, y1) = (ax.min(bx), ay.min(by), ax.max(bx), ay.max(by));
    let (cx, cy) = ((x0 + x1) / 2.0, (y0 + y1) / 2.0);
    let (hx, hy) = ((x1 - x0) / 2.0, (y1 - y0) / 2.0);
    let r = f.round.min(hx).min(hy).max(0.0);
    // Signed distance to its outline (negative inside) and the way it faces.
    let sdf = |x: f32, y: f32| -> (f32, f32, f32) {
        let (px, py) = (x - cx, y - cy);
        let (qx, qy) = (px.abs() - (hx - r), py.abs() - (hy - r));
        let (mx, my) = (qx.max(0.0), qy.max(0.0));
        let out = (mx * mx + my * my).sqrt();
        let d = out + qx.max(qy).min(0.0) - r;
        let (nx, ny) = if out > 0.0 {
            (mx / out * px.signum(), my / out * py.signum())
        } else if qx > qy {
            (px.signum(), 0.0)
        } else {
            (0.0, py.signum())
        };
        (d, nx, ny)
    };
    shadow(c, edge, w, h, f.lift, f.start, f.lift + f.dd, f.tw, f.round, f.shade);
    let (col, base) = match tint {
        Some(t) => (t, 0.40f32),
        None => (0xFFFFFF, 0.14f32),
    };
    const RIM: f32 = 6.0;
    let smooth = |e0: f32, e1: f32, x: f32| {
        let t = ((x - e0) / (e1 - e0)).clamp(0.0, 1.0);
        t * t * (3.0 - 2.0 * t)
    };
    for py in (y0.floor() as i32 - 1).max(0)..((y1.ceil() as i32 + 1).min(h)) {
        for px in (x0.floor() as i32 - 1).max(0)..((x1.ceil() as i32 + 1).min(w)) {
            let (d, nx, ny) = sdf(px as f32 + 0.5, py as f32 + 0.5);
            let cov = (0.5 - d).clamp(0.0, 1.0);
            let idx = (py * w + px) as usize;
            // No shadow showing through the glass.
            if cov > 0.0 {
                let keep = 1.0 - cov;
                let q = c.px[idx];
                let sc = |s: u32| (((q >> s) & 255) as f32 * keep) as u32;
                c.px[idx] = sc(24) << 24 | sc(16) << 16 | sc(8) << 8 | sc(0);
            } else {
                continue;
            }
            let depth = -d; // how far inside
            let rim = 1.0 - smooth(0.0, RIM, depth);
            let line = 1.0 - smooth(0.0, 1.6, depth);
            // Light from the top left; a fainter bounce off the far edges.
            let lit = (-(nx * 0.6 + ny * 0.8)).max(0.0);
            let back = (nx * 0.6 + ny * 0.8).max(0.0);
            let sheen = 1.0 - smooth(0.0, (y1 - y0) * 0.45, py as f32 + 0.5 - y0);
            let ga = (base + sheen * 0.10).min(1.0);
            let wa = (rim * rim * (0.10 + 0.50 * lit + 0.20 * back) + line * (0.20 + 0.50 * lit + 0.10 * back)).min(1.0);
            let out_a = ga + wa * (1.0 - ga);
            let ch = |s: u32| {
                let g = ((col >> s) & 255) as f32 / 255.0;
                ((g * ga * (1.0 - wa) + wa) / out_a.max(1e-4) * 255.0).round().min(255.0) as u32
            };
            let a8 = (out_a * cov * 255.0).round().min(255.0) as u32;
            let pm = |s: u32| ch(s) * a8 / 255;
            c.px[idx] = over(c.px[idx], a8 << 24 | pm(16) << 16 | pm(8) << 8 | pm(0));
        }
    }
    draw_label(c, label, edge, w, h, f.label_s(), f.label_v());
}

pub fn paint_open(c: &mut Canvas, f: &Pill, w: i32, h: i32, edge: Edge, depth: f32, len: f32, col: &Colors, label: &Image) {
    // The panel away from its border and corners is one flat colour.
    let m = 3.0;
    let r = f.pr + m;
    let solid = [(m, r, depth - m, len - r), (r, m, depth - r, len - m)];
    if f.is_floating() {
        let (s0, s1) = (f.lift, f.lift + depth - f.sep);
        // The panel's shadow stops short of the pill's lane, so the pill looks
        // exactly the same open as closed.
        let (q0, q1) = (edge_xy(edge, w as f32, h as f32, 0.0, 0.0), edge_xy(edge, w as f32, h as f32, depth + f.lift, len));
        c.set_clip(q0.0.min(q1.0).floor() as i32, q0.1.min(q1.1).floor() as i32, q0.0.max(q1.0).ceil() as i32, q0.1.max(q1.1).ceil() as i32);
        shadow(c, edge, w, h, s0, 0.0, s1, len, f.pr, f.shade);
        c.reset_clip();
        shadow(c, edge, w, h, depth + f.lift, f.start, depth + f.lift + f.dd, f.tw, f.round, f.shade);
        let solid = [(s0 + m, r, s1 - m, len - r), (s0 + r, m, s1 - r, len - m)];
        paint_edge_shape_solid(c, w, h, edge, &|s, v| f.inside_open(s, v, depth, len), col.fill, col.line, &solid);
        draw_label(c, label, edge, w, h, depth + f.label_s(), f.label_v());
        return;
    }
    paint_edge_shape_solid(c, w, h, edge, &|s, v| f.inside_open(s, v, depth, len), col.fill, col.line, &solid);
    draw_label(c, label, edge, w, h, depth + f.dd / 2.0, f.label_v());
}

/// Colours for an app that isn't running: one quiet neutral grey.
pub fn inactive_colors() -> Colors {
    Colors::from_fill(0x55565B)
}

/// Make a label (icon + name) look inactive: greyscale, at `alpha` opacity.
pub fn grey_out(img: &mut Image, alpha: f32) {
    for p in img.data.iter_mut() {
        let a = (*p >> 24) as f32;
        if a == 0.0 {
            continue;
        }
        let (r, g, b) = (((*p >> 16) & 255) as f32, ((*p >> 8) & 255) as f32, (*p & 255) as f32);
        // (Premultiplied: grey of the premultiplied channels stays premultiplied.)
        let y = 0.30 * r + 0.59 * g + 0.11 * b;
        let k = alpha.clamp(0.0, 1.0);
        let ch = |v: f32| ((v * k).round().clamp(0.0, 255.0)) as u32;
        *p = ch(a) << 24 | ch(y) << 16 | ch(y) << 8 | ch(y);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Mockup: running tabs and greyed-out (not running) tabs, side by side.
    #[test]
    #[ignore]
    fn mock_inactive_tabs() {
        let k = 2.0;
        let f = Pill::new(k, 0.0, 60, 22, 56);
        let len = 56.0 * k;
        let (bw, bh) = ((f.closed_depth() + 1.0) as i32, len as i32 + 8);
        let icon = |c: u32| {
            let n = (16.0 * k) as i32;
            let mut img = Image { w: n, h: n, data: vec![0; (n * n) as usize] };
            let mut cv = Canvas::new(&mut img.data, n, n);
            cv.fill_rrect(0.0, 0.0, n as f32, n as f32, n as f32 / 2.0, c, 1.0);
            cv.fill_rrect(n as f32 * 0.3, n as f32 * 0.3, n as f32 * 0.4, n as f32 * 0.4, n as f32 * 0.2, 0xFFFFFF, 1.0);
            img
        };
        let apps = [(0xD97757u32, 0xD97757u32), (0x5865F2, 0x5865F2), (0x1DB954, 0x1DB954)];
        let gap = 14;
        let (cw, ch) = (bw * 2 + 260, (bh + gap) * 3 + 40);
        let mut px = vec![0u32; (cw * ch) as usize];
        for (col, inactive) in [(0, false), (1, true)] {
            for (row, (fill, ic)) in apps.iter().enumerate() {
                let mut tab = vec![0u32; (bw * bh) as usize];
                let mut c = Canvas::new(&mut tab, bw, bh);
                let mut lab = icon(*ic);
                let colors = if inactive || row == 1 && col == 1 { inactive_colors() } else { Colors::from_fill(*fill) };
                if inactive {
                    grey_out(&mut lab, 0.55);
                }
                paint_closed(&mut c, &f, bw, bh, Edge::Left, len, &colors, &lab);
                let (ox, oy) = (col * (bw + 260), 20 + row as i32 * (bh + gap));
                for y in 0..bh {
                    for x in 0..bw {
                        px[((oy + y) * cw + ox + x) as usize] = tab[(y * bw + x) as usize];
                    }
                }
            }
        }
        ppm(&px, cw, ch, "/tmp/inactive.ppm");
    }

    fn ppm(px: &[u32], w: i32, h: i32, path: &str) {
        let mut out = format!("P6 {w} {h} 255\n").into_bytes();
        for p in px {
            let a = (p >> 24) as f32 / 255.0;
            for (i, s) in [16, 8, 0].iter().enumerate() {
                let bg = [58.0, 74.0, 92.0][i];
                out.push(((((p >> s) & 255) as f32) + bg * (1.0 - a)).min(255.0) as u8);
            }
        }
        std::fs::write(path, out).unwrap();
    }

    #[test]
    fn colours_follow_window_brightness() {
        let dark = Colors::from_fill(0x1E1F22);
        assert!(luma(dark.line) > luma(dark.fill), "dark pills get a lighter outline");
        assert_eq!(dark.text, 0xF5F5F5);
        let light = Colors::from_fill(0xFFF2AB);
        assert!(luma(light.line) < luma(light.fill), "light pills get a darker outline");
        assert!(luma(light.text) < 0.3, "dark text on a light pill");
    }

    /// Closed and open-slid-all-the-way-back must be the same shape, or the
    /// hand-over between the edge window and the panel would flicker.
    #[test]
    fn closed_matches_open_slid_back() {
        let f = Pill::new(1.25, 20.0, 60, 22, 56).at(40.0);
        let (depth, len) = (420.0, 560.0);
        for vi in 0..560 {
            for si in 0..40 {
                let (s, v) = (si as f32 + 0.5, vi as f32 + 0.5);
                assert_eq!(f.inside_closed(s, v, len), f.inside_open(s + depth, v, depth, len), "s={s} v={v}");
            }
        }
    }

    /// The same, pixel for pixel, as painted.
    #[test]
    fn closed_pixels_match_open_slid_back() {
        for round in [0, 50, 100] {
            pixels_match(Pill::new(1.25, 20.0, round, 22, 56).at(40.0));
            pixels_match(Pill::new(1.25, 90.0, round, 26, 40).at(40.0));
        }
        for (thick, long) in [(12, 30), (60, 200), (40, 40)] {
            pixels_match(Pill::new(1.25, 20.0, 60, thick, long).at(40.0));
        }
    }

    fn pixels_match(f: Pill) {
        let (depth, len) = (300.0f32, 400.0f32);
        let col = Colors::from_fill(0x1E1F22);
        let label = Image { w: 30, h: 12, data: vec![0xFF80_8080; 360] };
        let cd = f.closed_depth().ceil() as i32 + 1;
        let mut closed = vec![0u32; (cd * len as i32) as usize];
        paint_closed(&mut Canvas::new(&mut closed, cd, len as i32), &f, cd, len as i32, Edge::Left, len, &col, &label);
        let ow = (depth + f.dd + 1.0) as i32;
        let mut open = vec![0u32; (ow * len as i32) as usize];
        paint_open(&mut Canvas::new(&mut open, ow, len as i32), &f, ow, len as i32, Edge::Left, depth, len, &col, &label);
        assert!(closed.iter().any(|&p| p != 0), "the closed shape drew something");
        let travel = depth as i32;
        for y in 0..len as i32 {
            for x in 0..cd {
                let want = closed[(y * cd + x) as usize];
                let got = if x + travel < ow { open[(y * ow + x + travel) as usize] } else { 0 };
                assert_eq!(want, got, "x={x} y={y}");
            }
        }
    }

    #[test]
    #[ignore]
    fn mock_floating() {
        let k = 2.0;
        let f = Pill::new(k, 0.0, 60, 22, 56).at(60.0).floating(k, 8);
        let col = Colors::from_fill(0x5865F2);
        let label = Image { w: 28, h: 28, data: vec![0xFFFFFFFF; 784] };
        let (depth, len) = (360.0f32, 300.0f32);
        let ow = (depth + f.closed_depth() + 1.0) as i32;
        let cd = f.closed_depth().ceil() as i32 + 1;
        let (cw, ch) = (ow + 40 + cd, len as i32);
        let mut px = vec![0xFF2C3846u32; (cw * ch) as usize];
        {
            let mut c = Canvas::new(&mut px, cw, ch);
            let mut open = vec![0u32; (ow * ch) as usize];
            paint_open(&mut Canvas::new(&mut open, ow, ch), &f, ow, ch, Edge::Left, depth, len, &col, &label);
            c.blit_raw(&open, ow, ch, 0, 0, 1.0);
            let mut closed = vec![0u32; (cd * ch) as usize];
            paint_closed(&mut Canvas::new(&mut closed, cd, ch), &f, cd, ch, Edge::Left, len, &col, &label);
            c.blit_raw(&closed, cd, ch, ow + 40, 0, 1.0);
        }
        ppm(&px, cw, ch, "/tmp/floating.ppm");
    }

    /// Floating: the closed pill matches the open picture slid back by
    /// `depth`, from the pill outward (the panel's shadow may tint the gap
    /// between them, which the closed picture doesn't have).
    #[test]
    fn floating_pixels_match() {
        for gap in [0, 8, 20] {
            let f = Pill::new(1.25, 20.0, 60, 22, 56).at(40.0).floating(1.25, gap);
            let (depth, len) = (300.0f32, 400.0f32);
            let col = Colors::from_fill(0x5865F2);
            let label = Image { w: 12, h: 12, data: vec![0xFF80_8080; 144] };
            let cd = f.closed_depth().ceil() as i32 + 1;
            let mut closed = vec![0u32; (cd * len as i32) as usize];
            paint_closed(&mut Canvas::new(&mut closed, cd, len as i32), &f, cd, len as i32, Edge::Left, len, &col, &label);
            let ow = (depth + f.closed_depth() + 1.0) as i32;
            let mut open = vec![0u32; (ow * len as i32) as usize];
            paint_open(&mut Canvas::new(&mut open, ow, len as i32), &f, ow, len as i32, Edge::Left, depth, len, &col, &label);
            let travel = depth as i32;
            let x0 = (f.lift + 1.0) as i32;
            for y in 0..len as i32 {
                for x in x0..cd {
                    let want = closed[(y * cd + x) as usize];
                    let got = open[(y * ow + x + travel) as usize];
                    assert_eq!(want, got, "gap={gap} x={x} y={y}");
                }
            }
            // The pill really is off the edge.
            if gap >= 8 {
                assert!((0..len as i32).all(|y| closed[(y * cd) as usize] >> 24 < 40), "gap={gap}");
            }
        }
    }

    #[test]
    fn width_and_height() {
        let f = Pill::new(1.0, 16.0, 60, 40, 120);
        assert_eq!((f.dd, f.tab_len()), (40.0, 120.0));
        // Never shorter than its label needs.
        assert!(Pill::new(1.0, 100.0, 60, 22, 30).tab_len() >= 112.0);
    }

    #[test]
    fn roundness() {
        let full = Pill::new(1.0, 16.0, 100, 22, 56);
        assert_eq!(full.round, full.dd.min(full.tab_len() / 2.0), "100 %: fully round ends");
        let soft = Pill::new(1.0, 16.0, 0, 22, 56);
        assert!(soft.round < full.round && soft.round > 0.0);
        assert!(full.tab(full.start + 1.0) < full.dd * 0.5);
        assert!((full.tab(full.label_v()) - full.dd).abs() < 0.01);
    }

    #[test]
    fn moves_with_start() {
        let f = Pill::new(1.0, 20.0, 60, 22, 56);
        let g = f.at(200.0);
        assert_eq!(g.tab_len(), f.tab_len());
        assert!(g.tab(g.label_v()) > g.dd * 0.9);
        assert!(g.tab(100.0) <= 0.0);
    }

    /// Writes /tmp/apptabs_pills.ppm: pills at three roundnesses and an open
    /// panel, against the right edge.
    #[test]
    #[ignore]
    fn preview_pills() {
        let k = 1.25;
        let (w, h) = (560, 520);
        let mut px = vec![0u32; (w * h) as usize];
        let icon = Image { w: 20, h: 20, data: vec![0xFFF5_F5F5; 400] };
        let named = Image { w: 80, h: 20, data: vec![0xFFF5_F5F5; 1600] };
        {
            let mut c = Canvas::new(&mut px, w, h);
            let len = 480.0;
            for (n, round) in [100, 50, 0].iter().enumerate() {
                let mut y = 20.0;
                for (i, fill) in [0x1E1F22u32, 0x121212, 0xFFF2AB].iter().enumerate() {
                    let lab = if n == 2 && i == 0 { &named } else { &icon };
                    let f = Pill::new(k, (lab.h as f32).max(lab.w as f32), *round, 22, 56).at(y);
                    y += f.tab_len() + 12.0;
                    let cd = (f.closed_depth() + 1.0) as i32;
                    let mut sub = vec![0u32; (cd * len as i32) as usize];
                    let lab = label_for_edge(lab, Edge::Right, false);
                    paint_closed(&mut Canvas::new(&mut sub, cd, len as i32), &f, cd, len as i32, Edge::Right, len, &Colors::from_fill(*fill), &lab);
                    c.blit_raw(&sub, cd, len as i32, w - cd - n as i32 * 50, 20, 1.0);
                }
            }
            let f = Pill::new(k, 20.0, 100, 22, 56).at(60.0);
            let (depth, olen) = (300.0, 440.0);
            let ow = (depth + f.dd + 1.0) as i32;
            let mut sub = vec![0u32; (ow * olen as i32) as usize];
            paint_open(&mut Canvas::new(&mut sub, ow, olen as i32), &f, ow, olen as i32, Edge::Right, depth, olen, &Colors::from_fill(0x1E1F22), &label_for_edge(&icon, Edge::Right, false));
            c.blit_raw(&sub, ow, olen as i32, 20, 40, 1.0);
        }
        ppm(&px, w, h, "/tmp/apptabs_pills.ppm");
    }

    #[test]
    #[ignore]
    fn time_paint_open() {
        let f = Pill::new(1.5, 30.0, 60, 22, 56).at(30.0);
        let (depth, len) = (980.0f32, 760.0f32);
        let w = (depth + f.dd + 1.0) as i32;
        let h = len as i32;
        let mut px = vec![0u32; (w * h) as usize];
        let label = Image { w: 30, h: 24, data: vec![0xFFFFFFFF; 30 * 24] };
        let t = std::time::Instant::now();
        paint_open(&mut Canvas::new(&mut px, w, h), &f, w, h, Edge::Right, depth, len, &Colors::from_fill(0x1E1F22), &label);
        println!("paint_open {}x{}: {:?}", w, h, t.elapsed());
    }
}

#[cfg(test)]
mod colour_tests {
    use super::*;
    fn opaque(c: u32) -> u32 {
        0xFF00_0000 | c
    }
    #[test]
    fn logo_picks_the_main_colour() {
        // Mostly blurple with a white glyph and a transparent surround.
        let mut px = vec![0u32; 400];
        px.extend(std::iter::repeat(opaque(0x5865F2)).take(300));
        px.extend(std::iter::repeat(opaque(0xFFFFFF)).take(200));
        assert_eq!(logo_colour(&px), Some(0x5865F2));
        // Black and white only: the most common shade.
        let mono: Vec<u32> = std::iter::repeat(opaque(0x111111)).take(50).chain(std::iter::repeat(opaque(0xFFFFFF)).take(20)).collect();
        assert_eq!(logo_colour(&mono), Some(0x111111));
        assert_eq!(logo_colour(&[0, 0]), None);
    }
    #[test]
    fn hsv_round_trip() {
        for c in [0xE5484D, 0x30A46C, 0x0090FF, 0xFFFFFF, 0x000000, 0x6E56CF] {
            let (h, s, v) = rgb_to_hsv(c);
            let back = hsv_to_rgb(h, s, v);
            for sh in [16, 8, 0] {
                assert!((((back >> sh) & 255) as i32 - ((c >> sh) & 255) as i32).abs() <= 1, "{c:06X} {back:06X}");
            }
        }
    }
}

#[cfg(test)]
mod glass_preview {
    use super::*;
    #[test]
    #[ignore]
    fn glass_preview() {
        let (w, h) = (60, 150);
        for (n, tint) in [("clear", None), ("tint", Some(0x5865F2u32))] {
            let f = Pill::new(1.5, 0.0, 12, 30, 115).floating(1.5, 8).at(10.0);
            let mut px = vec![0u32; (w * h) as usize];
            paint_glass(&mut Canvas::new(&mut px, w, h), &f, w, h, Edge::Left, 150.0, tint, &Image::default());
            // over a two-tone background
            let mut out = String::from(format!("P3\n{w} {h}\n255\n"));
            for (i, p) in px.iter().enumerate() {
                let y = i as i32 / w;
                let bg: u32 = if y < 75 { 0xB89A72 } else { 0x3B3540 };
                let a = p >> 24;
                let ch = |s: u32| ((p >> s) & 255) + ((bg >> s) & 255) * (255 - a) / 255;
                out += &format!("{} {} {} ", ch(16), ch(8), ch(0));
            }
            std::fs::write(format!("/tmp/glass_{n}.ppm"), out).unwrap();
        }
    }
}
