//! Match the interior of small, isolated ring glyphs against system
//! fonts. No font data is distributed or written to the document.
use super::refine;
use crate::Block;
use hayro::kurbo::{BezPath, Shape};
use image::RgbImage;
use std::sync::LazyLock;

#[derive(Default)]
struct Outline(BezPath);
impl ttf_parser::OutlineBuilder for Outline {
    fn move_to(&mut self, x: f32, y: f32) {
        self.0.move_to((x as f64, -y as f64))
    }
    fn line_to(&mut self, x: f32, y: f32) {
        self.0.line_to((x as f64, -y as f64))
    }
    fn quad_to(&mut self, x: f32, y: f32, a: f32, b: f32) {
        self.0.quad_to((x as f64, -y as f64), (a as f64, -b as f64))
    }
    fn curve_to(&mut self, x: f32, y: f32, a: f32, b: f32, u: f32, v: f32) {
        self.0.curve_to(
            (x as f64, -y as f64),
            (a as f64, -b as f64),
            (u as f64, -v as f64),
        )
    }
    fn close(&mut self) {
        self.0.close_path()
    }
}

const N: usize = 14;
type Mask = [f32; N * N];
fn mask(sample: impl Fn(f32, f32) -> f32) -> Option<Mask> {
    let mut out = [0.; N * N];
    for (i, p) in out.iter_mut().enumerate() {
        for a in 0..3 {
            for b in 0..3 {
                let coord = |v: usize, k: usize| ((v * 3 + k) as f32 + 0.5) / (3 * N) as f32;
                let (x, y) = (coord(i % N, a), coord(i / N, b));
                if (x - 0.5).hypot(y - 0.5) < 0.395 {
                    *p += sample(x, y);
                }
            }
        }
    }
    let norm = out.iter().map(|v| v * v).sum::<f32>().sqrt();
    if norm < 4. {
        return None;
    }
    for v in &mut out {
        *v /= norm;
    }
    Some(out)
}
static TEMPLATES: LazyLock<Vec<(char, Mask)>> = LazyLock::new(|| {
    let mut result = Vec::new();
    let Some(root) = std::env::var_os("WINDIR") else {
        return result;
    };
    let dir = std::path::PathBuf::from(root).join("Fonts");
    for name in [
        "batang.ttc",
        "malgun.ttf",
        "seguisym.ttf",
        "gulim.ttc",
        "yumin.ttf",
    ] {
        let Ok(data) = std::fs::read(dir.join(name)) else {
            continue;
        };
        let Ok(face) = ttf_parser::Face::parse(&data, 0) else {
            continue;
        };
        for c in ('①'..='⑳').chain('ⓐ'..='ⓩ').chain('㉠'..='㉻') {
            let Some(id) = face.glyph_index(c) else {
                continue;
            };
            let mut outline = Outline::default();
            if face.outline_glyph(id, &mut outline).is_none() {
                continue;
            }
            let rect = outline.0.bounding_box();
            if let Some(m) = mask(|x, y| {
                f32::from(
                    outline.0.contains(
                        (
                            rect.x0 + rect.width() * x as f64,
                            rect.y0 + rect.height() * y as f64,
                        )
                            .into(),
                    ),
                )
            }) {
                result.push((c, m));
            }
        }
    }
    result
});

fn classify(im: &RgbImage, x: u32, y: u32, w: u32, h: u32) -> Option<(char, f32)> {
    let sample = |a: f32, b: f32| {
        1. - im.get_pixel(x + (a * w as f32) as u32, y + (b * h as f32) as u32)[1] as f32 / 255.
    };
    let hits = (0..32)
        .filter(|i| {
            let (s, c) = (*i as f32 * std::f32::consts::TAU / 32.).sin_cos();
            [0.44, 0.46, 0.48, 0.495]
                .iter()
                .any(|r| sample(0.5 + s * r, 0.5 + c * r) > 0.38)
        })
        .count();
    if hits < 26 {
        return None;
    }
    let input = mask(sample)?;
    let mut best = (' ', 0.);
    let mut second = 0f32;
    for (c, m) in TEMPLATES.iter() {
        let score = m.iter().zip(input.iter()).map(|(a, b)| a * b).sum::<f32>();
        if score > best.1 {
            if best.0 != *c {
                second = best.1;
            }
            best = (*c, score);
        } else if best.0 != *c {
            second = second.max(score);
        }
    }
    (best.1 > 0.86 && best.1 - second > 0.055).then_some((best.0, best.1 + hits as f32 * 0.005))
}

pub(super) fn correct(image: &RgbImage, block: &mut Block) {
    if block.is_formula()
        || block.table.as_ref().is_some_and(|t| t.cells.len() > 1)
        || !block.bars.is_empty()
    {
        return;
    }
    let mut changed = false;
    for line in &mut block.lines {
        let [l, t, r, b] = line.quad.bounds();
        if !(12.0..=110.).contains(&(b - t)) || r - l < b - t {
            continue;
        }
        let mut symbols: Vec<_> = line
            .characters()
            .filter(|(_, c, _)| matches!(c,'①'..='⓿'|'㉠'..='㉿'|'ㄱ'..='ㅎ'|'⊏'|'a'..='z'|'A'..='Z'|'0'..='9'))
            .collect();
        if symbols.is_empty() {
            continue;
        }
        // Allow the detector to clip a few pixels off an enclosing ring.
        let t = (t - 2.).max(0.);
        let b = (b + 2.).min(image.height() as f32);
        let l = (l - 4.).max(0.);
        let r = (r + 4.).min(image.width() as f32);
        let mut replacements = vec![];
        // Search for a vertical diameter instead of splitting on
        // whitespace. An enclosing stroke can touch the next character.
        let mut candidates = vec![];
        for mid in l as u32..r.ceil() as u32 {
            let mut column =
                (t as u32..b.ceil() as u32).filter(|&v| image.get_pixel(mid, v)[1] < 165);
            let (Some(top), Some(end)) = (column.next(), column.next_back()) else {
                continue;
            };
            let h = end - top + 1;
            if h < 12 || (h as f32) < (b - t) * 0.58 {
                continue;
            }
            if !symbols
                .iter()
                .any(|(_, _, q)| (q.point(0.5, 0.5)[0] - mid as f32).abs() < h as f32 * 1.65)
            {
                continue;
            }
            for w in h - 1..=h + 1 {
                let Some(start) = mid.checked_sub(w / 2) else {
                    continue;
                };
                if start + w > image.width() {
                    continue;
                }
                if let Some((c, score)) = classify(image, start, top, w, h) {
                    candidates.push((score, mid, c, h));
                }
            }
        }
        candidates.sort_unstable_by(|a, b| b.0.total_cmp(&a.0));
        let mut assigned: Vec<u32> = Vec::new();
        for (_, mid, c, h) in candidates {
            if assigned.iter().any(|p| p.abs_diff(mid) < h / 2) {
                continue;
            }
            let distance = |q: crate::Quad| (q.point(0.5, 0.5)[0] - mid as f32).abs();
            if let Some((idx, (_, _, q))) =
                symbols
                    .iter()
                    .enumerate()
                    .min_by_key(|(_, (_, q_char, q))| {
                        let compatible = q_char.is_ascii_alphabetic() && matches!(c, 'ⓐ'..='ⓩ')
                            || matches!(q_char, 'ㄱ'..='ㅎ') && matches!(c, '㉠'..='㉭');
                        (distance(*q) * if compatible { 0.7 } else { 1. }) as u32
                    })
                && distance(*q) < h as f32 * 1.65
            {
                let (i, old, _) = symbols.remove(idx);
                assigned.push(mid);
                if old != c {
                    replacements.push((i, old, c));
                }
            }
        }
        replacements.sort_unstable();
        for (i, old, new) in replacements.into_iter().rev() {
            line.text
                .replace_range(i..i + old.len_utf8(), &new.to_string());
            changed = true;
        }
    }
    if changed {
        refine::update_text(block);
    }
}
