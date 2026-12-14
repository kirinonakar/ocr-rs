use super::structure;
use crate::{Block, Page, Quad};
use image::RgbImage;
use std::collections::HashMap;

fn dark(rgb: &image::Rgb<u8>) -> bool {
    let [r, g, b] = rgb.0;
    r as u32 * 30 + g as u32 * 59 + b as u32 * 11 < 16000
}

/// Locate ruled table boundaries. If not all separators are visible (merged
/// cells or no ruling), retain the inferred proportions instead of guessing.
fn rulings(image: &RgbImage, vertical: bool, expected: usize) -> Option<Vec<f32>> {
    let (w, h) = image.dimensions();
    let (cross, span) = if vertical { (w, h) } else { (h, w) };
    let mut rules = Vec::new();
    let mut start = None;
    for i in 0..=cross {
        let strong = i < cross
            && (0..span)
                .filter(|&j| {
                    let (x, y) = if vertical { (i, j) } else { (j, i) };
                    dark(image.get_pixel(x, y))
                })
                .count()
                * 100
                >= span as usize * 52;
        if strong {
            start.get_or_insert(i);
        } else if let Some(begin) = start.take() {
            rules.push((begin + i) as f32 * 0.5);
        }
    }
    if rules.len() != expected || rules.len() < 2 {
        return None;
    }
    let left = rules[0];
    let width = rules.last()? - left;
    if width < cross as f32 * 0.67 {
        return None;
    }
    for value in &mut rules {
        *value = (*value - left) / width;
    }
    Some(rules)
}

pub(super) fn table_geometry(block: &mut Block, image: &RgbImage) {
    let Some(grid) = block.table.as_mut() else {
        return;
    };
    if let Some(edges) = rulings(image, true, grid.columns.len()) {
        grid.columns = edges;
    }
    if let Some(edges) = rulings(image, false, grid.rows.len()) {
        grid.rows = edges;
    }
    for cell in &grid.cells {
        let q = block.quad.map(grid.bounds(cell));
        for (i, line) in block.lines[cell.first_line..cell.first_line + cell.line_count]
            .iter_mut()
            .enumerate()
        {
            if line.estimated || !q.contains(line.quad.point(0.5, 0.5)) {
                let line_height = 1. / cell.line_count as f32;
                line.quad = q.map(Quad::rect(
                    0.055,
                    (i as f32 + 0.18) * line_height,
                    0.89,
                    0.64 * line_height,
                ));
                line.estimated = true;
            }
        }
    }
}

fn key(text: &str) -> String {
    text.chars()
        .filter(|c| !c.is_whitespace() && !c.is_control())
        .flat_map(char::to_lowercase)
        .collect()
}

/// Keep repeated words in different positions. For overlapping hypotheses,
/// the structured element wins over its inner text, then the more specific
/// classification wins over generic text.
pub(super) fn clean_page(page: &mut Page) {
    let mut sequence = (0..page.blocks.len()).collect::<Vec<_>>();
    sequence.sort_by_key(|&i| match page.blocks[i].kind.as_str() {
        "table" | "chart" | "display_formula" => 0,
        "doc_title" | "paragraph_title" | "figure_title" => 1,
        "text" => 2,
        _ => 3,
    });
    let mut seen = HashMap::<String, Vec<Quad>>::new();
    for i in sequence {
        let block = &mut page.blocks[i];
        let count = block.lines.len();
        let table = block.table.is_some();
        block.lines.retain(|line| {
            let normalized = key(&line.text);
            if normalized.is_empty() {
                return table;
            }
            let prior = seen.entry(normalized).or_default();
            if !table
                && prior
                    .iter()
                    .any(|q| q.overlap(line.quad) > 0.68 * q.area().min(line.quad.area()))
            {
                return false;
            }
            prior.push(line.quad);
            true
        });
        if count != block.lines.len()
            && !matches!(block.kind.as_str(), "table" | "chart" | "display_formula")
        {
            update_text(block);
        }
    }
    page.blocks
        .retain(|b| !b.lines.is_empty() && !b.text.trim().is_empty());
    if let Some(first) = page.blocks.first_mut()
        && first.kind == "paragraph_title"
        && first.quad.bounds()[1] < page.height as f32 * 0.16
        && !first.text.starts_with(char::is_numeric)
    {
        first.kind = "doc_title".into();
        update_text(first);
    }
}

pub(crate) fn update_text(block: &mut Block) {
    block.text = structure::join_spots(&block.lines);
    block.markdown = match block.kind.as_str() {
        "doc_title" => format!("# {}", block.text),
        "paragraph_title" => format!("## {}", block.text),
        "display_formula" | "inline_formula" => format!("$$\n{}\n$$", block.text),
        _ => block.text.clone(),
    };
}

/// Find isolated horizontal ink bands the layout detector skipped, for
/// example a short chart title surrounded by whitespace. Only consider gaps
/// on high-contrast pages. Never run a second OCR pass over existing regions.
pub(super) fn uncovered(image: &RgbImage, regions: &[super::layout::Region]) -> Vec<Quad> {
    let (w, h) = image.dimensions();
    if regions.len() < 2 || w < 240 || h < 160 {
        return Vec::new();
    }
    let step = w.max(h).div_ceil(1800).max(1) as usize;
    let mut gaps = vec![true; h as usize];
    for region in regions {
        let [_, t, _, b] = region.quad.bounds();
        let start = (t.max(0.) as usize).saturating_sub(2);
        let end = ((b.ceil() as usize) + 2).min(h as usize);
        if start < end {
            gaps[start..end].fill(false);
        }
    }
    let mut out = Vec::new();
    let mut active = None::<(u32, u32, u32, u32, usize)>;
    let min_height = (h / 350).max(5);
    let mut finish = |start: u32, end: u32, left: u32, right: u32, ink: usize| {
        let width = right - left + 1;
        let height = end - start + 1;
        if height < min_height
            || height > h / 9
            || width < height * 2
            || width < w / 18
            || ink * step * step < width as usize * height as usize / 32
            || ink * step * step > width as usize * height as usize / 2
        {
            return;
        }
        let pad = height as f32 * 0.12;
        out.push(
            Quad::rect(
                left as f32 - pad,
                start as f32 - pad,
                width as f32 + 2. * pad,
                height as f32 + 2. * pad,
            )
            .clamp(w as f32, h as f32),
        );
    };
    for y in (0..h).step_by(step) {
        let mut left = w;
        let mut right = 0;
        let mut ink = 0;
        if gaps[y as usize] {
            for x in (0..w).step_by(step) {
                if dark(image.get_pixel(x, y)) {
                    left = left.min(x);
                    right = x;
                    ink += 1;
                }
            }
        }
        if ink >= 3 && ink * step < w as usize / 2 {
            active = Some(if let Some((start, _, l, r, n)) = active {
                (start, y, l.min(left), r.max(right), n + ink)
            } else {
                (y, y, left, right, ink)
            });
        } else if let Some((start, end, l, r, n)) = active
            && (y - end > step as u32 * 2 || !gaps[y as usize])
        {
            finish(start, end, l, r, n);
            active = None;
        }
    }
    if let Some((s, e, l, r, n)) = active {
        finish(s, e, l, r, n);
    }
    if out.len() > 12 {
        out.clear();
    }
    out
}

impl Block {
    /// Keep measured positions for corrections with unchanged line breaks.
    pub fn edit(&mut self, text: &str) -> anyhow::Result<()> {
        if let Some(grid) = &mut self.table
            && grid.cells.len() > 1
        {
            let rows: Vec<Vec<_>> = text.lines().map(|s| s.split('\t').collect()).collect();
            anyhow::ensure!(
                rows.len() + 1 == grid.rows.len()
                    && rows.iter().all(|r| r.len() + 1 == grid.columns.len()),
                crate::locale::tr(
                    "표의 행과 탭으로 구분한 열을 유지해주세요",
                    "Keep the row count and tab-separated columns"
                )
            );
            let mut lines = vec![];
            for cell in &mut grid.cells {
                let value = rows[cell.row][cell.column];
                let mut line = self
                    .lines
                    .get(cell.first_line)
                    .filter(|_| cell.line_count > 0)
                    .cloned();
                cell.first_line = lines.len();
                cell.line_count = usize::from(!value.is_empty());
                if !value.is_empty() {
                    let col = &grid.columns;
                    let row = &grid.rows;
                    let area = self.quad.map(Quad::rect(
                        col[cell.column],
                        row[cell.row],
                        col[cell.column + cell.colspan] - col[cell.column],
                        row[cell.row + cell.rowspan] - row[cell.row],
                    ));
                    let mut l = line.take().unwrap_or(crate::Line {
                        text: String::new(),
                        quad: area,
                        estimated: true,
                    });
                    l.text = value.to_owned();
                    lines.push(l);
                }
            }
            self.lines = lines;
            super::correction::replace_cell_text(self);
            return Ok(());
        }
        if text.lines().count() == self.lines.len() {
            for (l, value) in self.lines.iter_mut().zip(text.lines()) {
                l.text = value.to_owned();
            }
        } else {
            self.lines = structure::estimate_lines(text, self.quad);
        }
        if let Some(grid) = &mut self.table
            && let Some(cell) = grid.cells.first_mut()
        {
            cell.line_count = self.lines.len();
        }
        self.text = text.to_owned();
        self.markdown = match self.kind.as_str() {
            "doc_title" => format!("# {text}"),
            "paragraph_title" => format!("## {text}"),
            "display_formula" | "inline_formula" => format!("$$\n{text}\n$$"),
            _ => text.to_owned(),
        };
        Ok(())
    }
}
#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn table_uses_unequal_widths() {
        let img = RgbImage::from_fn(200, 80, |x, _| {
            if [3, 51, 195].contains(&x) {
                image::Rgb([0; 3])
            } else {
                image::Rgb([255; 3])
            }
        });
        assert_eq!(rulings(&img, true, 3).unwrap(), vec![0., 0.25, 1.]);
        assert!(rulings(&img, true, 4).is_none());
    }
}
