//! PP-OCRv6 DB probability map. The detector runs alongside layout and VL.
use super::{Mode, layout::Layout};
use crate::{Assets, Block, Quad};
use anyhow::{Result, ensure};
use image::{RgbImage, imageops};
use ort::{session::Session, value::Tensor};

pub(super) struct Detector(Session);

impl Detector {
    pub fn new(assets: &Assets) -> Result<Self> {
        Ok(Self(Layout::session(assets, "PP-OCRv6_medium_det.onnx")?))
    }

    pub fn detect(&mut self, image: &RgbImage) -> Result<Vec<Quad>> {
        let (width, height) = image.dimensions();
        let ratio = (1536. / width.max(height) as f32).min(1.);
        let resize = |n: u32| ((n as f32 * ratio / 32.).round() as usize).max(1) * 32;
        let (w, h) = (resize(width), resize(height));
        let scaled = imageops::resize(image, w as u32, h as u32, imageops::FilterType::Triangle);
        let mut data = vec![0.; 3 * w * h];
        for (i, p) in scaled.pixels().enumerate() {
            for c in 0..3 {
                data[c * w * h + i] =
                    (p[2 - c] as f32 / 255. - [0.485, 0.456, 0.406][c]) / [0.229, 0.224, 0.225][c];
            }
        }
        let input = Tensor::from_array(([1, 3, h, w], data))?;
        let out = self.0.run(ort::inputs![input])?;
        let (shape, probs) = out[0].try_extract_tensor::<f32>()?;
        ensure!(
            shape.len() == 4 && shape[0] == 1 && shape[1] == 1,
            "PP-OCRv6 invalid probability map {shape:?}"
        );
        let (w, h) = (shape[3] as usize, shape[2] as usize);
        let mut boxes = components(probs, w, h);
        for q in &mut boxes {
            for [x, y] in &mut q.0 {
                *x *= width as f32 / w as f32;
                *y *= height as f32 / h as f32;
            }
            *q = q.clamp(width as f32, height as f32);
        }
        if super::trace() {
            eprintln!("PP-OCRv6: {} detections", boxes.len());
        }
        Ok(boxes)
    }
}

fn components(map: &[f32], w: usize, h: usize) -> Vec<Quad> {
    let mut mask: Vec<_> = map.iter().map(|v| *v >= 0.2).collect();
    let mut todo = vec![];
    let mut out = vec![];
    for i in 0..mask.len() {
        if !mask[i] {
            continue;
        }
        let (mut x0, mut x1, mut y0, mut y1) = (w, 0, h, 0);
        mask[i] = false;
        todo.push(i);
        let mut sum = 0.;
        let mut count = 0;
        while let Some(k) = todo.pop() {
            let (x, y) = (k % w, k / w);
            x0 = x0.min(x);
            x1 = x1.max(x + 1);
            y0 = y0.min(y);
            y1 = y1.max(y + 1);
            count += 1;
            sum += map[k];
            for v in y.saturating_sub(1)..=(y + 1).min(h - 1) {
                for u in x.saturating_sub(1)..=(x + 1).min(w - 1) {
                    if std::mem::take(&mut mask[v * w + u]) {
                        todo.push(v * w + u);
                    }
                }
            }
        }
        let (a, b) = ((x1 - x0) as f32, (y1 - y0) as f32);
        if a.min(b) < 3. || sum / (count as f32) < 0.45 {
            continue;
        }
        let d = 1.4 * a * b / (2. * (a + b));
        out.push(Quad::rect(
            x0 as f32 - d,
            y0 as f32 - d,
            a + 2. * d,
            b + 2. * d,
        ));
        if out.len() >= 3000 {
            break;
        }
    }
    out
}

// Never turn a word-sized component into a full line, nor override a
// reliable ink projection. Match by row order if every row is covered.
pub(super) fn refine(block: &mut Block, boxes: &[Quad]) {
    if !matches!(
        block.kind.as_str(),
        "text"
            | "paragraph_title"
            | "vision_footnote"
            | "footnote"
            | "header"
            | "footer"
            | "doc_title"
    ) {
        return;
    }
    let mut candidates: Vec<_> = boxes
        .iter()
        .filter(|q| block.quad.contains(q.point(0.5, 0.5)))
        .collect();
    if candidates.len() != block.lines.len() {
        return;
    }
    candidates.sort_by(|a, b| a.bounds()[1].total_cmp(&b.bounds()[1]));
    for (line, q) in block.lines.iter_mut().zip(candidates) {
        let (w, h) = line.quad.dimensions();
        let (a, b) = q.dimensions();
        let [x, y] = line.quad.point(0.5, 0.5);
        let [u, v] = q.point(0.5, 0.5);
        if w > h
            && (a / w - 1.).abs() < 0.22
            && (b / h - 1.).abs() < 0.65
            && (x - u).abs() < w * 0.15
            && (y - v).abs() < h
            && (line.quad.0[0][1] - line.quad.0[1][1]).abs() < h * 0.15
        {
            line.quad = *q;
            line.estimated = false;
        }
    }
}

// A missing diagram label often has a counterpart in the same row
// or column. Require a recognized peer to avoid reading isolated graphics.
pub(super) fn missing_label(q: Quad, blocks: &[Block], chart: bool) -> Option<Mode> {
    let (w, h) = q.dimensions();
    let [x, y] = q.point(0.5, 0.5);
    if blocks
        .iter()
        .any(|b| b.quad.contains([x, y]) || b.quad.overlap(q) > q.area() * 0.4)
    {
        return None;
    }
    if chart && (6.0..=35.0).contains(&h) && w > h * 1.4 {
        return Some(Mode::Text);
    }
    if w.min(h) < 8. || w.max(h) < 1.4 * w.min(h) {
        return None;
    }
    blocks
        .iter()
        .any(|b| {
            if !matches!(
                b.kind.as_str(),
                "text" | "paragraph_title" | "doc_title" | "vertical_text"
            ) || b.lines.len() != 1
            {
                return false;
            }
            let (a, d) = b.quad.dimensions();
            let [u, v] = b.quad.point(0.5, 0.5);
            (a / w - 1.).abs() < 0.25
                && (d / h - 1.).abs() < 0.25
                && ((x - u).abs() < 0.2 * w || (y - v).abs() < 0.2 * h)
        })
        .then_some(Mode::Spotting)
}

#[test]
fn only_recover_uncovered_aligned_labels() {
    for (w, h) in [(45., 150.), (150., 45.)] {
        let quad = Quad::rect(0., 0., w, h);
        let blocks = [Block {
            kind: if w > h {
                "paragraph_title"
            } else {
                "vertical_text"
            }
            .into(),
            quad,
            layout_score: None,
            text: "例".into(),
            markdown: "例".into(),
            lines: super::structure::estimate_lines("例", quad),
            table: None,
            bars: vec![],
        }];
        let check = |x, y| missing_label(Quad::rect(x, y, w, h), &blocks, false);
        assert_eq!(check(300., 2.), Some(Mode::Spotting));
        assert_eq!(check(0., 300.), Some(Mode::Spotting));
        assert_eq!(check(0., 0.), None);
        assert_eq!(check(300., 300.), None);
    }
}

pub(super) fn missing_rows(block: &Block, boxes: &[Quad]) -> Option<Vec<Quad>> {
    if block.kind != "text" || boxes.is_empty() {
        return None;
    }
    let [l, t, r, b] = block.quad.bounds();
    let mut rows: Vec<_> = boxes
        .iter()
        .copied()
        .filter(|q| {
            let (w, h) = q.dimensions();
            block.quad.contains(q.point(0.5, 0.5))
                && w > h * 1.7
                && w > (r - l) * 0.07
                && h < 0.45 * (b - t)
        })
        .collect();
    if rows.len() < 4.max(block.lines.len() * 2) || rows.len() > 100 {
        return None;
    }
    rows.sort_by(|a, b| a.bounds()[1].total_cmp(&b.bounds()[1]));
    if rows.windows(2).any(|pair| {
        pair[1].point(0.5, 0.5)[1] - pair[0].point(0.5, 0.5)[1] < pair[0].dimensions().1 * 0.55
    }) {
        return None;
    }
    Some(rows)
}

#[test]
fn distinct_rows_survive_thresholding() {
    let mut map = vec![0.; 24 * 20];
    for y in [2, 12] {
        for i in y..y + 4 {
            map[i * 24 + 2..i * 24 + 22].fill(0.9);
        }
    }
    let rows = components(&map, 24, 20);
    assert_eq!(rows.len(), 2);
    let [x, y] = rows[1].point(0.5, 0.5);
    assert!((x - 12.).abs() < 0.001 && (y - 14.).abs() < 0.001);
}
