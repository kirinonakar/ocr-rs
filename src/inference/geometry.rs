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
    let mut bands = Vec::<(i32, i32)>::new();
    for y in -pad..h.ceil() as i32 + pad {
        let count = (0..n)
            .filter(|&i| {
                let [x, v] = q.point((i as f32 + 0.5) / n as f32, (y as f32 + 0.5) / h);
                x >= 0.
                    && v >= 0.
                    && x < im.width() as f32
                    && v < im.height() as f32
                    && ink(im, x as u32, v as u32)
            })
            .count();
        if count == 0 || count * 100 > n * 90 {
            continue;
        }
        if let Some(last) = bands.last_mut()
            && y - last.1 <= ((h * 0.09) as i32).max(2)
        {
            last.1 = y + 1;
        } else {
            bands.push((y, y + 1));
        }
    }
    if let Some((a, b)) = bands
        .into_iter()
        .max_by_key(|&(a, b)| b.min(h as i32) - a.max(0))
    {
        let mid = (a + b) as f32 * 0.5;
        if (mid - h * 0.5).abs() <= h * 0.28
            && (b - a) as f32 >= 0.55 * h
            && (b - a) as f32 <= 1.46 * h
        {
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
