use crate::Quad;
use hayro::kurbo::Rect;
use image::RgbImage;
use std::ops::Range;

#[derive(Default)]
pub(super) struct Positions<'a> {
    pub glyphs: Vec<(Rect, char)>,
    pub image: Option<&'a RgbImage>,
}

type Anchor = (Range<usize>, Rect);

impl Positions<'_> {
    pub fn parts<'a>(&self, text: &'a str, quad: Quad) -> Vec<(&'a str, Quad)> {
        let fallback = || vec![(text, quad)];
        let (w, h) = quad.dimensions();
        if !quad.valid() || text.trim().is_empty() {
            return fallback();
        }
        let count = text.chars().count();
        if h > 1.7 * w && count > 1 {
            let step = 1. / count as f32;
            return text
                .char_indices()
                .enumerate()
                .map(|(i, (start, c))| {
                    (
                        &text[start..start + c.len_utf8()],
                        quad.map(Quad::rect(0., i as f32 * step, 1., step)),
                    )
                })
                .collect();
        }
        // Keep rotated and perspective-corrected baselines intact.
        if (quad.0[1][1] - quad.0[0][1]).abs() > h * 0.12
            || quad.0[1][0] <= quad.0[0][0]
            || quad.0[3][1] <= quad.0[0][1]
            || (quad.0[3][0] - quad.0[0][0]).abs() > h * 0.12
        {
            return fallback();
        }
        let [l, t, r, b] = quad.bounds().map(f64::from);
        let area = Rect::new(l, t, r, b);
        if self.glyphs.is_empty() && self.image.is_none() {
            return fallback();
        }
        let mut cursor = 0;
        let words: Vec<_> = text
            .split_whitespace()
            .map(|word| {
                let start = cursor + text[cursor..].find(word).unwrap();
                cursor = start + word.len();
                start..cursor
            })
            .collect();
        let anchors = if let Some(image) = self.image {
            scan(image, area, &words)
        } else {
            self.native(text, area, &words)
        };
        if anchors.is_empty() {
            return fallback();
        }
        let mut out = Vec::new();
        let mut offset = 0;
        let mut x = l;
        let mut push = |part: &'a str, rect: Rect| {
            out.push((
                part,
                Quad::rect(
                    rect.x0 as f32,
                    rect.y0 as f32,
                    rect.width() as f32,
                    rect.height() as f32,
                ),
            ));
        };
        for (range, rect) in anchors {
            if range.start > offset {
                let gap = &text[offset..range.start];
                if rect.x0 - x < 1. && !gap.trim().is_empty() {
                    return fallback();
                }
                push(gap, Rect::new(x, t, rect.x0.max(x + 1.), b));
            }
            push(&text[range.clone()], rect);
            offset = range.end;
            x = rect.x1;
        }
        if offset < text.len() {
            if r - x < 1. && !text[offset..].trim().is_empty() {
                return fallback();
            }
            push(&text[offset..], Rect::new(x, t, r.max(x + 1.), b));
        }
        out
    }

    // Only trust unambiguous words on this row. Unmatched OCR (for example
    // LaTeX representing private-use PDF symbols) fills the gap between them.
    fn native(&self, text: &str, area: Rect, words: &[Range<usize>]) -> Vec<Anchor> {
        let mut row: Vec<_> = self
            .glyphs
            .iter()
            .copied()
            .filter(|(rect, _)| area.contains(rect.center()))
            .collect();
        row.sort_by(|a, b| a.0.x0.total_cmp(&b.0.x0));
        row.dedup();
        let mut anchors = Vec::new();
        let mut used = 0;
        for token in words {
            // Korean particles can immediately follow a closing math delimiter.
            let mut range = token.clone();
            if let Some((_, tail)) = text[range.clone()].rsplit_once(r"\)")
                && tail.chars().any(|c| matches!(c, '가'..='힣'))
            {
                range.start = range.end - tail.len();
            }
            let word = &text[range.clone()];
            let n = word.chars().count();
            if (n == 1 && word.is_ascii()) || word.contains('\\') {
                continue;
            }
            let mut matches = row[used..]
                .windows(n)
                .enumerate()
                .filter(|(_, run)| run.iter().map(|g| g.1).eq(word.chars()));
            let Some((index, run)) = matches.next() else {
                continue;
            };
            if matches.next().is_some() {
                continue;
            }
            let rect = run.iter().map(|g| g.0).reduce(|a, b| a.union(b)).unwrap();
            if rect.height() < (area.height() * 0.27).max(1.)
                || rect.height() > area.height() * 1.6
                || rect.width() < 1.
                || run
                    .windows(2)
                    .any(|p| p[1].0.x0 - p[0].0.x1 > area.height())
                || anchors
                    .last()
                    .is_some_and(|(_, prev): &Anchor| prev.x1 > rect.x0)
            {
                continue;
            }
            anchors.push((range.clone(), rect));
            used += index + n;
        }
        anchors
    }
}

// Split only when the scan has a distinct, plausible gap for every space.
// Reject solid backgrounds, rules and ambiguous character spacing.
fn scan(image: &RgbImage, area: Rect, words: &[Range<usize>]) -> Vec<Anchor> {
    let (l, r) = (
        area.x0.floor() as u32,
        (area.x1.ceil() as u32).min(image.width()),
    );
    let (t, b) = (
        area.y0.floor() as u32,
        (area.y1.ceil() as u32).min(image.height()),
    );
    if r <= l || b <= t || b - t > 300 || r - l > 16000 {
        return vec![];
    }
    let mut bands = Vec::<(u32, u32)>::new();
    let mut rows = vec![0u32; (b - t) as usize];
    for x in l..r {
        let dark = (t..b)
            .filter(|&y| {
                let [red, g, blue] = image.get_pixel(x, y).0;
                let ink = red as u32 + 2 * g as u32 + (blue as u32) < 620;
                if ink {
                    rows[(y - t) as usize] += 1;
                }
                ink
            })
            .count();
        if dark == 0 {
            continue;
        }
        if let Some(last) = bands.last_mut()
            && last.1 == x
        {
            last.1 += 1;
        } else {
            bands.push((x, x + 1));
        }
    }
    if bands.len() < words.len() {
        return vec![];
    }
    let mut active = rows
        .iter()
        .enumerate()
        .filter(|&(_, n)| *n > (r - l) / 250 && *n * 10 < (r - l) * 9);
    let (Some((first, _)), Some((last, _))) = (active.next(), active.next_back()) else {
        return vec![];
    };
    let (top, bottom) = if (last + 1 - first) as f64 >= area.height() * 0.45 {
        ((t + first as u32) as f64, (t + last as u32 + 1) as f64)
    } else {
        (area.y0, area.y1)
    };
    let mut gaps: Vec<_> = bands
        .windows(2)
        .map(|p| (p[1].0 - p[0].1, p[0].1, p[1].0))
        .collect();
    gaps.sort_unstable_by(|a, b| b.cmp(a));
    let needed = words.len() - 1;
    if needed > 0
        && ((gaps[needed - 1].0 as f64) < area.height() * 0.17
            || gaps
                .get(needed)
                .is_some_and(|g| g.0 as f64 * 1.25 > gaps[needed - 1].0 as f64))
    {
        return vec![];
    }
    gaps.truncate(needed);
    gaps.sort_unstable_by_key(|g| g.1);
    let mut start = bands[0].0;
    let end = bands.last().unwrap().1;
    if end - start < (r - l) / 4 {
        return vec![];
    }
    gaps.push((0, end, end));
    let mut result = Vec::new();
    for (range, (_, stop, next)) in words.iter().zip(gaps) {
        result.push((
            range.clone(),
            Rect::new(start as f64, top, stop as f64, bottom),
        ));
        start = next;
    }
    result
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn native_words_bound_a_long_formula_without_changing_text() {
        let positions = Positions {
            glyphs: vec![
                (Rect::new(10., 4., 20., 16.), '두'),
                (Rect::new(68., 4., 78., 16.), '의'),
            ],
            image: None,
        };
        let text = r"두 \( \frac{1}{2} \)의";
        let parts = positions.parts(text, Quad::rect(0., 0., 80., 20.));
        assert_eq!(parts.iter().map(|p| p.0).collect::<String>(), text);
        assert_eq!(parts[0].1.bounds(), [10., 4., 20., 16.]);
        assert_eq!(parts[1].1.bounds(), [20., 0., 68., 20.]);
        assert_eq!(parts[2].1.bounds(), [68., 4., 78., 16.]);
    }

    #[test]
    fn scan_uses_ink_bounds_and_wide_word_gap() {
        let image = RgbImage::from_fn(140, 30, |x, y| {
            let ink = (6..24).contains(&y) && ((8..20).contains(&x) || (65..126).contains(&x));
            image::Rgb([if ink { 0 } else { 255 }; 3])
        });
        let positions = Positions {
            image: Some(&image),
            ..Default::default()
        };
        let parts = positions.parts("I WWW", Quad::rect(0., 0., 140., 30.));
        assert_eq!(parts[0].1.bounds(), [8., 6., 20., 24.]);
        assert_eq!(parts[2].1.bounds(), [65., 6., 126., 24.]);
    }

    #[test]
    fn vertical_column_advances_down_and_rotated_line_keeps_its_matrix() {
        let positions = Positions::default();
        let parts = positions.parts("日本語", Quad::rect(0., 0., 20., 60.));
        assert_eq!(parts[1], ("本", Quad::rect(0., 20., 20., 20.)));
        let rotated = Quad([[20., 0.], [20., 60.], [0., 60.], [0., 0.]]);
        assert_eq!(positions.parts("ABC", rotated), vec![("ABC", rotated)]);
    }
}
