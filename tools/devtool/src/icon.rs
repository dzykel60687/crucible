//! `devtool icon`: draw the app icons into app/src-tauri/icons, and print the same mark as SVG
//! for the top-bar logo in app/src/icons.ts.
//!
//! The mark (D-029): an anvil side on, after the reference picture Dzyan sent on 2026-11-25: a
//! long horn to the left, the step block, the face with its overhanging heel, a waist with deep
//! curves on both sides, and two feet with an arch between them. Thin cuts mark the edges that
//! make it read as an anvil. Since 2026-11-26 (his pick, number 3 of docs/logo-options):
//! analyser bars rise off the face like sparks, and two beamed eighth notes are cut into the body.
//!
//! Since 2026-11-29 ("our program icon is too small") the mark fills the icon's width with no
//! background: before, it sat at 85% of the width on a dark square that a dark taskbar hid. Each
//! size is drawn from the shapes, not scaled from a large picture, so small ones stay sharp.
//!
//! The anvil is written in the reference picture's pixels (540 x 360) and scaled into the logo's
//! 32 units; the bars and the notes are in logo units. One set of shapes makes the icons and the
//! SVG.

use std::f64::consts::PI;
use std::path::Path;

type P = (f64, f64);

const K: f64 = 30.0 / 440.0; // reference pixels to logo units: the anvil is 30 units long

fn r(x: f64, y: f64) -> P {
    (1.0 + (x - 50.0) * K, 8.6 + (y - 72.0) * K)
}

#[derive(Clone, Copy)]
enum Op {
    M(f64, f64),
    L(f64, f64),
    C(f64, f64, f64, f64, f64, f64),
}
use Op::{C, L, M};

/// The silhouette, in reference pixels.
const ANVIL: &[Op] = &[
    M(52., 94.),                                    // the horn's point
    C(70., 88., 120., 87., 186., 87.),              // the horn's top
    L(186., 80.),                                   // the step block
    L(214., 80.),
    L(214., 72.),
    L(490., 72.),                                   // the face
    L(490., 90.),                                   // the heel's end
    C(430., 92., 372., 114., 356., 160.),           // under the heel, into the waist
    C(346., 196., 366., 240., 424., 256.),          // down and out to the right foot
    L(424., 288.),
    L(342., 288.),
    C(338., 248., 248., 248., 244., 288.),          // the arch between the feet
    L(160., 288.),
    L(160., 256.),
    C(214., 242., 240., 214., 240., 182.),          // up the waist's left side
    C(180., 176., 96., 150., 52., 94.),             // under the horn, back to its point
];
/// Lines cut into it, drawn as strokes this wide (logo units).
const EDGE: f64 = 0.46;
const LINES: &[&[Op]] = &[
    &[M(110., 128.), C(136., 146., 162., 155., 184., 158.)], // the horn's underside
    &[M(189., 85.), L(189., 167.)],                          // the step block
    &[M(216., 83.), L(216., 172.)],
    &[M(216., 83.), L(468., 83.)],                           // the face plate
    &[M(250., 188.), C(250., 214., 228., 240., 190., 254.)], // the waist, left
    &[M(366., 123.), C(350., 146., 340., 186., 356., 220.), C(366., 240., 388., 256., 414., 264.)], // the waist, right
    &[M(236., 266.), C(252., 232., 334., 232., 350., 266.)], // over the arch
];
// The analyser bars over the face, in logo units.
const BARS_X: f64 = 13.07;
const BARS_STEP: f64 = 1.95;
const BAR_W: f64 = 1.4;
const BARS_BOTTOM: f64 = 7.7;
const BAR_R: f64 = 0.3;
const BAR_HEIGHTS: [f64; 9] = [3.0, 5.0, 7.5, 6.0, 4.0, 6.5, 4.5, 2.5, 1.5];
// Two beamed eighth notes cut into the body, in logo units.
const HEADS: [P; 2] = [(14.57, 14.65), (18.87, 14.15)];
const HEAD_RX: f64 = 1.2;
const HEAD_RY: f64 = 0.875;
const HEAD_TILT: f64 = -20.0;
const STEM_W: f64 = 0.5;
const STEM_H: f64 = 4.0;
const STEM_AT: f64 = 1.1;
const BEAM_H: f64 = 1.0;
/// Where the mark is: logo units 1.14 to 31.0 across, 0.2 (the tallest bar) to 23.33 (the feet)
/// down. It fills 98% of the icon's width, centred.
const SPAN: f64 = 29.86;
const MID: P = (16.07, 11.77);
const GREEN: [u8; 3] = [33, 163, 102]; // the accent, #21a366

fn bar_rects() -> Vec<(f64, f64, f64, f64)> {
    BAR_HEIGHTS.iter().enumerate().map(|(k, h)| (BARS_X + k as f64 * BARS_STEP, BARS_BOTTOM - h, BAR_W, *h)).collect()
}

/// The notes as polygons: head, stem, head, stem, then the beam.
fn note_parts() -> Vec<Vec<P>> {
    let a = HEAD_TILT.to_radians();
    let (mut parts, mut tops) = (Vec::new(), Vec::new());
    for (cx, cy) in HEADS {
        parts.push(
            (0..48)
                .map(|k| {
                    let t = 2.0 * PI * k as f64 / 48.0;
                    (cx + HEAD_RX * t.cos() * a.cos() - HEAD_RY * t.sin() * a.sin(), cy + HEAD_RX * t.cos() * a.sin() + HEAD_RY * t.sin() * a.cos())
                })
                .collect(),
        );
        let sx = cx + STEM_AT;
        parts.push(vec![(sx - STEM_W, cy - STEM_H), (sx, cy - STEM_H), (sx, cy), (sx - STEM_W, cy)]);
        tops.push((sx, cy - STEM_H));
    }
    let ((ax, ay), (bx, by)) = (tops[0], tops[1]);
    parts.push(vec![(ax - STEM_W, ay), (bx, by), (bx, by + BEAM_H), (ax - STEM_W, ay + BEAM_H)]);
    parts
}

fn rounded_rect(x: f64, y: f64, w: f64, h: f64, rad: f64) -> Vec<P> {
    let mut pts = Vec::new();
    for (cx, cy, a0) in [(x + w - rad, y + rad, -90.0), (x + w - rad, y + h - rad, 0.0), (x + rad, y + h - rad, 90.0), (x + rad, y + rad, 180.0)] {
        for k in 0..9 {
            let a = (a0 + 90.0 * k as f64 / 8.0_f64).to_radians();
            pts.push((cx + rad * a.cos(), cy + rad * a.sin()));
        }
    }
    pts
}

/// A path in reference pixels as points in logo units, curves flattened.
fn path_points(ops: &[Op]) -> Vec<P> {
    let (mut pts, mut cur) = (Vec::new(), (0.0, 0.0));
    for op in ops {
        match *op {
            M(x, y) | L(x, y) => {
                cur = r(x, y);
                pts.push(cur);
            }
            C(x1, y1, x2, y2, x3, y3) => {
                let (p1, p2, p3) = (r(x1, y1), r(x2, y2), r(x3, y3));
                for k in 1..=40 {
                    let t = k as f64 / 40.0;
                    let (a, b, c, e) = ((1.0 - t).powi(3), 3.0 * (1.0 - t).powi(2) * t, 3.0 * (1.0 - t) * t * t, t.powi(3));
                    pts.push((a * cur.0 + b * p1.0 + c * p2.0 + e * p3.0, a * cur.1 + b * p1.1 + c * p2.1 + e * p3.1));
                }
                cur = p3;
            }
        }
    }
    pts
}

/// A picture `n` pixels square of the mark, as one coverage bit per pixel: body and cuts.
struct Canvas {
    n: usize,
    scale: f64,
    body: Vec<bool>,
    cut: Vec<bool>,
}

impl Canvas {
    fn new(n: usize) -> Canvas {
        Canvas { n, scale: 0.98 * n as f64 / SPAN, body: vec![false; n * n], cut: vec![false; n * n] }
    }

    fn px(&self, (u, v): P) -> P {
        ((u - MID.0) * self.scale + self.n as f64 / 2.0, (v - MID.1) * self.scale + self.n as f64 / 2.0)
    }

    fn fill(&self, mask: &mut [bool], polygon: &[P]) {
        let poly: Vec<P> = polygon.iter().map(|p| self.px(*p)).collect();
        let (lo, hi) = poly.iter().fold((f64::MAX, f64::MIN), |(a, b), p| (a.min(p.1), b.max(p.1)));
        let n = self.n as i64;
        for yy in (lo as i64).max(0)..(hi as i64 + 2).min(n) {
            let y = yy as f64 + 0.5;
            let mut xs: Vec<f64> = poly
                .iter()
                .zip(poly.iter().cycle().skip(1))
                .filter(|((_, y0), (_, y1))| (*y0 <= y && y < *y1) || (*y1 <= y && y < *y0))
                .map(|((x0, y0), (x1, y1))| x0 + (y - y0) * (x1 - x0) / (y1 - y0))
                .collect();
            xs.sort_by(f64::total_cmp);
            for [a, b] in xs.as_chunks::<2>().0 {
                for xx in ((a + 0.5) as i64).max(0)..((b + 0.5) as i64).min(n) {
                    mask[(yy * n + xx) as usize] = true;
                }
            }
        }
    }

    fn stroke(&self, mask: &mut [bool], pts: &[P], width: f64) {
        let rad = width / 2.0 * self.scale;
        let n = self.n as i64;
        for w in pts.windows(2) {
            let ((u0, v0), (u1, v1)) = (w[0], w[1]);
            let steps = (((u1 - u0).hypot(v1 - v0) / 0.05) as usize).max(1);
            for k in 0..=steps {
                let t = k as f64 / steps as f64;
                let (x, y) = self.px((u0 + (u1 - u0) * t, v0 + (v1 - v0) * t));
                for yy in ((y - rad) as i64).max(0)..((y + rad) as i64 + 2).min(n) {
                    let dy = yy as f64 + 0.5 - y;
                    if dy.abs() > rad {
                        continue;
                    }
                    let half = (rad * rad - dy * dy).sqrt();
                    for xx in ((x - half) as i64).max(0)..((x + half) as i64 + 2).min(n) {
                        mask[(yy * n + xx) as usize] = true;
                    }
                }
            }
        }
    }
}

/// The mark at `size` pixels square, as RGBA: green where the anvil is, see-through elsewhere.
/// Drawn at a multiple of the size and averaged down, so the edges are smooth.
fn render(size: usize) -> Vec<u8> {
    let ss = (2048 / size).clamp(2, 16);
    let mut c = Canvas::new(size * ss);
    let (mut body, mut cut) = (std::mem::take(&mut c.body), std::mem::take(&mut c.cut));
    c.fill(&mut body, &path_points(ANVIL));
    for (x, y, w, h) in bar_rects() {
        c.fill(&mut body, &rounded_rect(x, y, w, h, BAR_R));
    }
    for ops in LINES {
        c.stroke(&mut cut, &path_points(ops), EDGE);
    }
    for part in note_parts() {
        c.fill(&mut cut, &part);
    }
    let n = c.n;
    let mut out = Vec::with_capacity(size * size * 4);
    for j in 0..size {
        for i in 0..size {
            let mut on = 0;
            for dy in 0..ss {
                for dx in 0..ss {
                    let k = (j * ss + dy) * n + i * ss + dx;
                    on += usize::from(body[k] && !cut[k]);
                }
            }
            out.extend_from_slice(&GREEN);
            out.push((on * 255 / (ss * ss)) as u8);
        }
    }
    out
}

fn png(size: usize) -> Result<Vec<u8>, String> {
    let mut bytes = Vec::new();
    let mut e = png::Encoder::new(&mut bytes, size as u32, size as u32);
    e.set_color(png::ColorType::Rgba);
    e.set_depth(png::BitDepth::Eight);
    e.set_compression(png::Compression::High);
    let mut w = e.write_header().map_err(|x| x.to_string())?;
    w.write_image_data(&render(size)).map_err(|x| x.to_string())?;
    w.finish().map_err(|x| x.to_string())?;
    Ok(bytes)
}

/// A Windows icon holding PNG pictures, smallest first.
fn ico(sizes: &[usize]) -> Result<Vec<u8>, String> {
    let pics: Vec<Vec<u8>> = sizes.iter().map(|s| png(*s)).collect::<Result<_, _>>()?;
    let mut out = vec![0, 0, 1, 0];
    out.extend_from_slice(&(sizes.len() as u16).to_le_bytes());
    let mut at = 6 + 16 * sizes.len();
    for (s, p) in sizes.iter().zip(&pics) {
        let d = if *s >= 256 { 0 } else { *s as u8 };
        out.extend_from_slice(&[d, d, 0, 0, 1, 0, 32, 0]);
        out.extend_from_slice(&(p.len() as u32).to_le_bytes());
        out.extend_from_slice(&(at as u32).to_le_bytes());
        at += p.len();
    }
    for p in pics {
        out.extend(p);
    }
    Ok(out)
}

/// A macOS icon holding PNG pictures: 128, 256, 512 and 1024 pixels.
fn icns() -> Result<Vec<u8>, String> {
    let mut body = Vec::new();
    for (kind, size) in [(b"ic07", 128), (b"ic08", 256), (b"ic09", 512), (b"ic10", 1024)] {
        let p = png(size)?;
        body.extend_from_slice(kind);
        body.extend_from_slice(&((p.len() + 8) as u32).to_be_bytes());
        body.extend(p);
    }
    let mut out = b"icns".to_vec();
    out.extend_from_slice(&((body.len() + 8) as u32).to_be_bytes());
    out.extend(body);
    Ok(out)
}

/// The mark as SVG for the top bar, cropped to it. The cuts are drawn in the top bar's colour.
fn svg() -> String {
    fn f(v: f64) -> String {
        let s = format!("{:.2}", v);
        let s = s.trim_end_matches('0').trim_end_matches('.');
        if s == "-0" { "0".into() } else { s.into() }
    }
    let d = |ops: &[Op]| -> String {
        ops.iter()
            .map(|op| match *op {
                M(x, y) => format!("M{} {}", f(r(x, y).0), f(r(x, y).1)),
                L(x, y) => format!("L{} {}", f(r(x, y).0), f(r(x, y).1)),
                C(a, b, c, d, e, g) => {
                    let (p, q, s) = (r(a, b), r(c, d), r(e, g));
                    format!("C{} {} {} {} {} {}", f(p.0), f(p.1), f(q.0), f(q.1), f(s.0), f(s.1))
                }
            })
            .collect()
    };
    let poly = |pts: &[P]| format!("M{}Z", pts.iter().map(|(x, y)| format!("{} {}", f(*x), f(*y))).collect::<Vec<_>>().join("L"));
    let lines: String = LINES.iter().map(|ops| format!("<path d=\"{}\"/>", d(ops))).collect();
    let bars: String = bar_rects().iter().map(|(x, y, w, h)| format!("<rect x=\"{}\" y=\"{}\" width=\"{}\" height=\"{}\" rx=\"{BAR_R}\"/>", f(*x), f(*y), f(*w), f(*h))).collect();
    let heads: String = HEADS.iter().map(|(x, y)| format!("<ellipse cx=\"{}\" cy=\"{}\" rx=\"{HEAD_RX}\" ry=\"{HEAD_RY}\" transform=\"rotate({} {} {})\"/>", f(*x), f(*y), f(HEAD_TILT), f(*x), f(*y))).collect();
    let parts = note_parts();
    let rest: String = [1, 3, 4].iter().map(|i| format!("<path d=\"{}\"/>", poly(&parts[*i]))).collect();
    format!(
        "<svg viewBox=\"0.4 -0.4 31.2 24.3\"><path d=\"{}Z\" fill=\"currentColor\"/><g fill=\"currentColor\">{bars}</g><g fill=\"none\" stroke-linecap=\"round\" stroke-linejoin=\"round\" stroke-width=\"{EDGE}\" style=\"stroke:var(--surface)\">{lines}</g><g style=\"fill:var(--surface)\">{heads}{rest}</g></svg>",
        d(ANVIL)
    )
}

pub fn run(root: &Path) -> Result<u8, String> {
    let dir = root.join("app/src-tauri/icons");
    let write = |name: &str, bytes: Vec<u8>| std::fs::write(dir.join(name), bytes).map_err(|e| format!("{name}: {e}"));
    write("icon.ico", ico(&[16, 24, 32, 48, 64, 256])?)?;
    write("32x32.png", png(32)?)?;
    write("128x128.png", png(128)?)?;
    write("128x128@2x.png", png(256)?)?;
    write("icon.png", png(512)?)?;
    write("icon.icns", icns()?)?;
    println!("icons written to {}", dir.display());
    println!("{}", svg());
    Ok(0)
}
