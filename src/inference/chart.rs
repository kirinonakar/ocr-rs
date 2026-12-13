//! Recover the geometry of labeled solid bars. Never synthesize missing
//! samples from a VLM answer or include the raster in the layout document.
use crate::{Bar, Line, Quad};
use image::RgbImage;

struct Column {
    start: u32,
    end: u32,
    rgb: [u8; 3],
}

fn similar(a: [u8; 3], b: [u8; 3]) -> bool {
    a.into_iter().zip(b).all(|(x, y)| x.abs_diff(y) <= 18)
}

fn longest(image: &RgbImage, x: u32) -> Option<Column> {
    let height = image.height();
    let mut best = None::<Column>;
    let mut y = 0;
    while y < height {
        let rgb = image.get_pixel(x, y).0;
        let start = y;
        y += 1;
        if rgb.iter().all(|&c| c > 204) {
            continue;
        }
        while y < height && similar(rgb, image.get_pixel(x, y).0) {
            y += 1;
        }
        if y - start > (height / 22).max(4)
            && best.as_ref().is_none_or(|b| b.end - b.start < y - start)
        {
            best = Some(Column { start, end: y, rgb });
        }
    }
    best
}

pub(super) fn bars(image: &RgbImage, area: Quad, labels: &[Line]) -> Vec<Bar> {
    let (w, h) = image.dimensions();
    let mut candidates = Vec::new();
    let mut x = 0;
    while x < w {
        let left = x;
        let first = longest(image, x);
        x += 1;
        let Some(mut bar) = first else {
            continue;
        };
        while x < w {
            let Some(next) = longest(image, x) else {
                break;
            };
            if !similar(bar.rgb, next.rgb)
                || bar.start.abs_diff(next.start) > 2
                || bar.end.abs_diff(next.end) > 2
            {
                break;
            }
            bar = next;
            x += 1;
        }
        if x - left < (w / 80).max(4) || x - left > w / 3 {
            continue;
        }
        let bounds = area.map(Quad::rect(
            left as f32 / w as f32,
            bar.start as f32 / h as f32,
            (x - left) as f32 / w as f32,
            (bar.end - bar.start) as f32 / h as f32,
        ));
        let [l, t, r, b] = bounds.bounds();
        let label = labels.iter().any(|span| {
            let [cx, cy] = span.quad.point(0.5, 0.5);
            let tolerance = span.quad.dimensions().1 * 2.5;
            (l..=r).contains(&cx) && ((t - cy).abs() < tolerance || (b - cy).abs() < tolerance)
        });
        if label {
            let [r, g, b] = bar.rgb;
            candidates.push((
                bar.end,
                Bar {
                    quad: bounds,
                    color: u32::from_be_bytes([0, r, g, b]),
                },
            ));
        }
    }
    let tolerance = (h / 60).max(3);
    let Some(&(base, _)) = candidates.iter().max_by_key(|(end, _)| {
        candidates
            .iter()
            .filter(|(y, _)| y.abs_diff(*end) < tolerance)
            .count()
    }) else {
        return Vec::new();
    };
    let valid = candidates
        .into_iter()
        .filter_map(|(y, b)| (y.abs_diff(base) < tolerance).then_some(b))
        .collect::<Vec<_>>();
    if valid.len() >= 2 { valid } else { Vec::new() }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn only_aligned_labeled_bars_are_returned() {
        let mut img = RgbImage::from_pixel(300, 180, image::Rgb([255; 3]));
        for x in 0..300 {
            for y in 0..180 {
                if (40..70).contains(&x) && (60..140).contains(&y)
                    || (170..200).contains(&x) && (20..140).contains(&y)
                {
                    img.put_pixel(x, y, image::Rgb([40, 75, 128]));
                }
            }
        }
        let labels = [50., 180.].map(|x| Line {
            text: "123".into(),
            quad: Quad::rect(x, 145., 10., 15.),
            estimated: false,
        });
        let area = Quad::rect(0., 0., 300., 180.);
        assert!(bars(&img, area, &[]).is_empty());
        let result = bars(&img, area, &labels);
        assert_eq!(result.len(), 2);
        assert_eq!(result[0].color, 0x284b80);
    }
}
