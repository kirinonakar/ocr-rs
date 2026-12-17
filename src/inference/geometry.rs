use crate::{Line, Quad};
use image::RgbImage;

fn ink(im: &RgbImage, x: u32, y: u32) -> bool {
    let [r, g, b] = im.get_pixel(x, y).0;
    r as u32 + 2 * g as u32 + (b as u32) < 620
}

// Find independent vertical columns by their white gutters. Narrow punctuation
// strokes belong to the adjacent column, not a separate reading unit.
pub(super) fn columns(im: &RgbImage) -> Vec<(u32, u32, u32, u32)> {
    let (w, h) = im.dimensions();
    let mut bands: Vec<(u32, u32)> = vec![];
    for x in 0..w {
        if (0..h).filter(|&y| ink(im, x, y)).count() < (h as usize / 40).max(2) {
            continue;
        }
        if let Some(last) = bands.last_mut()
            && x <= last.1 + 1
        {
            last.1 = x + 1;
        } else {
            bands.push((x, x + 1));
        }
    }
    let mut out = Vec::new();
    // Text surrounded by dark artwork can include a thin strip of the
    // drawing in the crop padding. Remove that border before splitting.
    let typical = bands
        .iter()
        .map(|(a, b)| b - a)
        .filter(|&n| n >= 8)
        .min()
        .unwrap_or(w);
    let mut separated = vec![];
    for (l, r) in bands {
        if typical >= 12 && r - l > typical * 17 / 10 {
            let n = ((r - l) as f32 / (typical as f32 * 1.1)).round().max(2.) as u32;
            let mut a = l;
            for i in 1..n {
                let mid = l + (r - l) * i / n;
                let gap = (mid - typical / 5..=mid + typical / 5)
                    .min_by_key(|&x| (0..h).filter(|&y| ink(im, x, y)).count())
                    .unwrap();
                separated.push((a, gap));
                a = gap;
            }
            separated.push((a, r));
        } else {
            separated.push((l, r));
        }
    }
    for (x, r) in separated.into_iter().rev() {
        if r - x < 5 || (r - x < typical / 2 && (x < 3 || r > w - 3)) {
            continue;
        }
        let inset = (r - x) / 9;
        let mut rows = (0..h).filter(|&y| (x + inset..r - inset).any(|u| ink(im, u, y)));
        if let Some(top) = rows.next()
            && let Some(end) = rows.next_back()
            && end - top > 5
        {
            let mut active =
                (x..r).filter(|&u| (top..=end).filter(|&v| ink(im, u, v)).count() >= 2);
            if let Some(a) = active.next()
                && let Some(z) = active.next_back()
            {
                out.push((a, top, z + 1, end + 1));
            }
        }
    }
    out
}

// Snap gently tilted line boxes to the nearest connected band of ink.
// Preserve the original slope and reject large shifts to neighbouring rows.
pub(super) fn align_y(im: &RgbImage, line: &mut Line) {
    let q = line.quad;
    let (w, h) = q.dimensions();
    if h < 7. || h > w || h > 250. || (q.0[0][1] - q.0[1][1]).abs() > h * 0.45 {
        return;
    }
    let pad = (0.34 * h) as i32;
    let n = (w as usize).clamp(4, 1500);
    // Estimate paper and ink locally. On grey or shadowed paper a fixed
    // threshold merges adjacent lines and even the whitespace between them.
    let mut histogram = [0usize; 256];
    let mut samples = Vec::new();
    for y in -pad..h.ceil() as i32 + pad {
        for i in 0..n {
            let [x, v] = q.point((i as f32 + 0.5) / n as f32, (y as f32 + 0.5) / h);
            let level = if x >= 0. && v >= 0. && x < im.width() as f32 && v < im.height() as f32 {
                let [r, g, b] = im.get_pixel(x as u32, v as u32).0;
                ((r as u16 + 2 * g as u16 + b as u16) / 4) as u8
            } else {
                255
            };
            samples.push(level);
            histogram[level as usize] += 1;
        }
    }
    let percentile = |p: usize| {
        let mut sum = 0;
        histogram
            .iter()
            .position(|&freq| {
                sum += freq;
                sum * 100 > samples.len() * p
            })
            .unwrap_or(255)
    };
    let (dark, paper) = (percentile(5), percentile(80));
    if paper < dark + 24 {
        return;
    }
    let threshold = (dark + (paper - dark) * 3 / 5) as u8;
    let mut bands = Vec::<(i32, i32)>::new();
    let mut density = Vec::new();
    for (index, row) in samples.chunks_exact(n).enumerate() {
        let y = index as i32 - pad;
        let count = row.iter().filter(|&&p| p < threshold).count();
        density.push(count);
        if count == 0 || count * 100 < n * 3 || count * 100 > n * 90 {
            continue;
        }
        if let Some(last) = bands.last_mut()
            && y - last.1 <= (h * 0.065) as i32
        {
            last.1 = y + 1;
        } else {
            bands.push((y, y + 1));
        }
    }
    let plausible = |&(a, b): &(i32, i32)| {
        let mid = (a + b) as f32 * 0.5;
        (mid - h * 0.5).abs() <= h * 0.28 && (b - a) as f32 >= 0.55 * h && (b - a) as f32 <= 1.2 * h
    };
    let band = bands
        .into_iter()
        .filter(plausible)
        .max_by_key(|&(a, b)| b.min(h as i32) - a.max(0))
        .or_else(|| {
            // Adjacent printed rows can touch. Look for sparse scanlines
            // near BOTH edges; a single valley might be inside a glyph.
            let center = &density[pad as usize..pad as usize + h as usize];
            let mean = center.iter().sum::<usize>() / center.len();
            let edge = |target: usize| {
                let range = target.saturating_sub(pad as usize)
                    ..(target + pad as usize + 1).min(density.len());
                range
                    .filter(|&i| density[i] * 2 < mean)
                    .min_by_key(|&i| (density[i], i.abs_diff(target)))
                    .map(|i| i as i32 - pad)
            };
            Some((edge(pad as usize)? + 1, edge(pad as usize + h as usize)?))
        })
        .filter(plausible);
    if let Some((a, b)) = band {
        line.quad = q
            .map(Quad::rect(
                0.,
                (a as f32 - 1.) / h,
                1.,
                (b - a + 2) as f32 / h,
            ))
            .clamp(im.width() as f32, im.height() as f32);
    }
}
// Remove frame artwork touching the border of padded vertical crops.
// A column's leading/trailing whitespace is part of its position.
pub(super) fn clear_edge(im: &mut RgbImage) {
    let (w, h) = im.dimensions();
    let mut queue = vec![];
    for x in 0..w {
        queue.extend([(x, 0), (x, h - 1)]);
    }
    for y in 0..h {
        queue.extend([(0, y), (w - 1, y)]);
    }
    while let Some((x, y)) = queue.pop() {
        if !ink(im, x, y) {
            continue;
        }
        im.put_pixel(x, y, image::Rgb([255; 3]));
        if x > 0 {
            queue.push((x - 1, y));
        }
        if y > 0 {
            queue.push((x, y - 1));
        }
        if x + 1 < w {
            queue.push((x + 1, y));
        }
        if y + 1 < h {
            queue.push((x, y + 1));
        }
    }
}

// Compare character pairs so a few different punctuation marks or a
// short caption don't discard an otherwise complete set of spotted rows.
pub(super) fn same_paragraph(text: &str, labels: &[Line]) -> bool {
    use std::collections::HashSet;
    if labels.len() < 2 {
        return false;
    }
    let letters = |s: &str| {
        s.chars()
            .filter(|c| c.is_alphanumeric())
            .collect::<Vec<_>>()
    };
    let body = letters(text);
    let found = labels
        .iter()
        .flat_map(|l| letters(&l.text))
        .collect::<Vec<_>>();
    if body.len() < 10 || found.len().abs_diff(body.len()) > body.len() / 4 {
        return false;
    }
    let pairs = found.windows(2).collect::<HashSet<_>>();
    body.windows(2).filter(|p| pairs.contains(p)).count() * 4 >= body.len() * 3
}

// Match the complete paragraph in reading order. Independent nearest-row
// matching can jump to the previous row as spotting errors accumulate.
pub(super) fn align_rows(im: &RgbImage, block: &mut crate::Block) -> bool {
    let n = block.lines.len();
    let single = n == 1 && block.lines[0].estimated && block.lines[0].text.chars().count() >= 12;
    if !(matches!(
        block.kind.as_str(),
        "text"
            | "vision_footnote"
            | "footnote"
            | "abstract"
            | "reference_content"
            | "paragraph_title"
    ) || block.table.as_ref().is_some_and(|t| t.cells.len() == 1))
        || (n < 2 && !single)
    {
        return false;
    }
    let q = block.quad;
    let (w, h) = q.dimensions();
    // Layout corners can drift by several pixels over a wide paragraph.
    // Allow that uncertainty relative to line spacing, provided the ink
    // still separates into one independent band per recognized line.
    let tolerance = (h / n as f32 * 0.25).min(w * 0.02).max(3.);
    let tilt = (q.0[0][1] - q.0[1][1])
        .abs()
        .max((q.0[3][1] - q.0[2][1]).abs());
    if w < 40. || h < 16. || tilt > tolerance || q.0[1][0] <= q.0[0][0] {
        return false;
    }
    let [l, t, r, b] = q.clamp(im.width() as f32, im.height() as f32).bounds();
    let (x0, x1) = (l as u32, r.ceil() as u32);
    let mut rows: Vec<(u32, u32, u32, u32)> = Vec::new();
    let gap = (h / n as f32 * 0.06).clamp(1., 4.) as u32;
    for y in t as u32..b.ceil() as u32 {
        let mut left = x1;
        let mut right = x0;
        let mut count = 0;
        for x in x0..x1 {
            if ink(im, x, y) {
                left = left.min(x);
                right = x + 1;
                count += 1;
            }
        }
        if count < 4 || count as f32 > w * 0.65 {
            continue;
        }
        if let Some(last) = rows.last_mut()
            && y - last.3 <= gap
        {
            last.0 = last.0.min(left);
            last.1 = last.1.max(right);
            last.3 = y + 1;
        } else {
            rows.push((left, right, y, y + 1));
        }
    }
    rows.retain(|&(_, _, a, b)| b - a >= 4);
    if rows.len() < 2 || (!single && rows.len() != n) {
        return false;
    }
    let mut heights = rows.iter().map(|r| r.3 - r.2).collect::<Vec<_>>();
    heights.sort_unstable();
    let typical = heights[heights.len() / 2] as f32;
    // A short caption may straddle the upper rule of a framed passage.
    if block.table.is_some()
        && let Some((left, right, top, _)) = rows.first_mut()
    {
        let limit = top.saturating_sub(typical as u32);
        while *top > limit && (*left..*right).any(|x| ink(im, x, *top - 1)) {
            *top -= 1;
        }
    }
    if rows.iter().any(|&(l, r, a, b)| {
        let height = (b - a) as f32;
        height < typical * 0.50 || height > typical * 1.65 || ((r - l) as f32) < height
    }) {
        return false;
    }
    if single {
        if block.table.is_some() || block.text.contains(['\\', '$']) {
            return false;
        }
        let Some(lines) = split_rows(&block.text, &rows) else {
            return false;
        };
        block.lines = lines;
        super::refine::update_text(block);
        return true;
    }
    if block
        .lines
        .windows(2)
        .any(|p| p[1].quad.point(0.5, 0.5)[1] - p[0].quad.point(0.5, 0.5)[1] < typical * 0.5)
    {
        return false;
    }
    for (line, (l, right, a, b)) in block.lines.iter_mut().zip(rows) {
        let [x, _, r, _] = line.quad.bounds();
        let (x, r) =
            if (x - l as f32).abs() < typical * 2. && (r - right as f32).abs() < typical * 2. {
                (l as f32 - 1., right as f32 + 1.)
            } else {
                (x, r)
            };
        line.quad = Quad::rect(x, a as f32 - 1., r - x, (b - a + 2) as f32);
    }
    true
}

fn split_rows(text: &str, rows: &[(u32, u32, u32, u32)]) -> Option<Vec<Line>> {
    use unicode_width::UnicodeWidthChar;
    let mut rest = text.trim();
    let mut width = rows.iter().map(|r| r.1 - r.0).sum::<u32>() as f32;
    let mut lines = vec![];
    for &(l, r, a, b) in rows {
        let fraction = (r - l) as f32 / width;
        let total = unicode_width::UnicodeWidthStr::width(rest) as f32;
        // A short final line is not justified. Estimate it from glyph
        // height rather than the stretched spacing on the preceding line.
        let target = if lines.len() + 2 == rows.len()
            && let Some(&(x, end, top, bottom)) = rows.last()
            && end - x < (bottom - top) * 6
            && rest
                .chars()
                .any(|c| matches!(c,'가'..='힣'|'一'..='龥'|'ぁ'..='ヿ'))
        {
            total - 2.1 * (end - x) as f32 / (bottom - top) as f32
        } else {
            total * fraction
        };
        let mut units = 0;
        let end = if lines.len() + 1 == rows.len() {
            rest.len()
        } else {
            rest.char_indices()
                .skip(1)
                .min_by_key(|&(i, c)| {
                    let prev = rest[..i].chars().next_back().unwrap();
                    units += prev.width().unwrap_or(1);
                    (((units as f32 - target).abs()
                        + if c.is_whitespace() || prev.is_whitespace() {
                            0.
                        } else {
                            1.5
                        })
                        * 100.) as u32
                })?
                .0
        };
        let part = rest[..end].trim();
        if part.is_empty() {
            return None;
        }
        lines.push(Line {
            text: part.to_owned(),
            quad: Quad::rect(l as f32, a as f32 - 1., (r - l) as f32, (b - a + 2) as f32),
            estimated: true,
        });
        rest = rest[end..].trim_start();
        width -= (r - l) as f32;
    }
    Some(lines)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::Block;

    #[test]
    fn dense_shaded_rows_snap_to_sparse_boundaries() {
        let image = RgbImage::from_fn(100, 60, |x, y| {
            let edge = y % 16 == 0;
            image::Rgb(
                [if x % 4 == 0 && (!edge || x < 30) {
                    45
                } else {
                    147
                }; 3],
            )
        });
        let mut line = Line {
            text: "sample".into(),
            quad: Quad::rect(0., 19., 100., 16.),
            estimated: false,
        };
        align_y(&image, &mut line);
        assert_eq!(line.quad.bounds(), [0., 16., 100., 33.]);
    }

    fn paragraph(count: u32) -> (RgbImage, Block) {
        let mut image = RgbImage::from_pixel(140, count * 20, image::Rgb([255; 3]));
        let mut lines = vec![];
        for i in 0..count {
            for y in i * 20 + 4..i * 20 + 16 {
                for x in (10..130).step_by(3) {
                    image.put_pixel(x, y, image::Rgb([0; 3]));
                }
            }
            lines.push(Line {
                text: format!("한글 문단 {i}"),
                quad: Quad::rect(10., (i * 19 + 4) as f32, 120., 12.),
                estimated: false,
            });
        }
        let block = Block {
            kind: "text".into(),
            quad: Quad::rect(0., 0., 140., (count * 20) as f32),
            text: String::new(),
            markdown: String::new(),
            layout_score: None,
            table: None,
            bars: vec![],
            lines,
        };
        (image, block)
    }

    #[test]
    fn aligns_accumulated_drift_without_stealing_adjacent_rows() {
        let (image, mut block) = paragraph(26);
        assert!(align_rows(&image, &mut block));
        for (i, line) in block.lines.iter().enumerate() {
            assert_eq!(line.quad.point(0.5, 0.5)[1], (i * 20 + 10) as f32);
        }
        block.lines.pop();
        assert!(!align_rows(&image, &mut block));
    }

    #[test]
    fn small_corner_errors_do_not_disable_paragraph_alignment() {
        let (image, mut block) = paragraph(17);
        let image = image::imageops::resize(&image, 560, 680, image::imageops::FilterType::Nearest);
        block.quad = Quad([[0., 0.], [556., 4.], [560., 680.], [4., 676.]]);
        for (i, line) in block.lines.iter_mut().enumerate() {
            line.quad = Quad::rect(40., 8. + i as f32 * 36., 480., 24.);
        }
        assert!(align_rows(&image, &mut block));
        for (i, line) in block.lines.iter().enumerate() {
            assert_eq!(line.quad.point(0.5, 0.5)[1], 20. + i as f32 * 40.);
        }
    }

    #[test]
    fn preserves_text_when_spotting_falls_back_to_a_paragraph() {
        let (image, mut block) = paragraph(2);
        block.text = "첫 번째 줄입니다 두 번째 줄입니다".into();
        block.lines = super::super::structure::estimate_lines(&block.text, block.quad);
        assert!(align_rows(&image, &mut block));
        assert_eq!(block.lines.len(), 2);
        assert_eq!(block.text, "첫 번째 줄입니다\n두 번째 줄입니다");
        assert!(same_paragraph(
            "첫 번째 줄입니다 두 번째 줄입니다",
            &block.lines
        ));
        assert!(!same_paragraph(
            "다른 내용이 들어 있는 표입니다",
            &block.lines
        ));
    }
}
