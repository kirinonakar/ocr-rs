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

// A single region may contain both columns and free text. Prefer measured
// positions when the model collapses multiple cells into individual lines
// and the raster does not support the predicted grid.
pub(super) fn mixed_layout(
    grid: &crate::Table,
    text: &str,
    labels: &[crate::Line],
    image: &RgbImage,
) -> bool {
    let columns = grid.columns.len() - 1;
    let rows = grid.rows.len() - 1;
    let spanning = grid
        .cells
        .iter()
        .filter(|c| c.colspan == columns && c.line_count > 0)
        .count();
    let populated = grid.cells.iter().filter(|c| c.line_count > 0).count();
    columns >= 2
        && spanning >= 2
        && spanning * 4 >= rows
        && labels.len() >= rows
        && labels.len() * 3 <= populated * 2
        && super::geometry::same_paragraph(text, labels)
        && text.chars().filter(char::is_ascii_digit).eq(labels
            .iter()
            .flat_map(|l| l.text.chars())
            .filter(char::is_ascii_digit))
        && rulings(image, true, columns + 1).is_none()
        && rulings(image, false, rows + 1).is_none()
}

// Associate repeated values in reading order when both passes saw the
// same number of copies. Otherwise consume the nearest unused match.
pub(super) fn match_table_lines(lines: &mut [crate::Line], labels: &[crate::Line]) {
    let ordered = structure::spot_rows(labels)
        .into_iter()
        .flatten()
        .collect::<Vec<_>>();
    // Minor OCR differences need not force an estimated position if the
    // surrounding cells independently establish a one-to-one alignment.
    if lines.len() == ordered.len() && lines.len() >= 4 {
        let matches = lines
            .iter()
            .zip(&ordered)
            .map(|(a, b)| key(&a.text) == key(&b.text))
            .collect::<Vec<_>>();
        if matches.iter().filter(|&&same| same).count() * 4 >= lines.len() * 3
            && matches.windows(2).all(|pair| pair[0] || pair[1])
        {
            for (line, spot) in lines.iter_mut().zip(ordered) {
                line.quad = spot.quad;
                line.estimated = false;
            }
            return;
        }
    }
    let mut spots = HashMap::<String, Vec<&crate::Line>>::new();
    for label in ordered {
        spots.entry(key(&label.text)).or_default().push(label);
    }
    let mut targets = HashMap::<String, Vec<&mut crate::Line>>::new();
    for line in lines {
        targets.entry(key(&line.text)).or_default().push(line);
    }
    for (text, cells) in targets {
        let Some(mut candidates) = spots.remove(&text) else {
            continue;
        };
        if candidates.len() == cells.len() {
            for (cell, spot) in cells.into_iter().zip(candidates) {
                cell.quad = spot.quad;
                cell.estimated = false;
            }
            continue;
        }
        for cell in cells {
            let [x, y] = cell.quad.point(0.5, 0.5);
            let Some((best, _)) = candidates.iter().enumerate().min_by_key(|(_, spot)| {
                let [u, v] = spot.quad.point(0.5, 0.5);
                ((x - u).hypot(y - v) * 100.) as u32
            }) else {
                break;
            };
            cell.quad = candidates.swap_remove(best).quad;
            cell.estimated = false;
        }
    }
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
            if line.estimated {
                line.quad = crate::Table::line_bounds(q, i, cell.line_count);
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

pub(crate) fn trace_correction(rule: &str, quad: Quad) {
    if super::trace() {
        eprintln!("postprocess · {rule} · {:?}", quad.bounds());
    }
}

// A shared prefix is not evidence that a chart label is wrong (e.g. 서울 수입
// and 서울 수출). Only restore a single Han character in a repeated headline.
pub(super) fn repeated_headings(blocks: &mut [Block]) {
    let mut headings = HashMap::<String, usize>::new();
    for b in blocks.iter().filter(|b| b.kind.ends_with("_title")) {
        *headings.entry(b.text.clone()).or_default() += 1;
    }
    for b in blocks {
        if b.kind == "text"
            && b.lines.len() == 1
            && let Some(body) = b.text.strip_prefix("• ")
            && body.chars().count() >= 14
            && !headings.contains_key(body)
        {
            let len = body.chars().count();
            let mut candidates = headings.iter().filter(|(title, count)| {
                if **count < 2 || title.chars().count() != len {
                    return false;
                }
                let mut diff = body.chars().zip(title.chars()).filter(|(a, b)| a != b);
                matches!(diff.next(), Some(('가'..='힣', '一'..='龥'))) && diff.next().is_none()
            });
            if let Some((title, _)) = candidates.next()
                && candidates.next().is_none()
            {
                trace_correction("repeated_headings", b.quad);
                b.lines[0].text = format!("• {title}");
                update_text(b);
            }
        }
    }
}

// Layout can return both adjacent tables and a single region spanning
// them. Keep the separate grids only if they account for every outer cell.
fn combined_table(outer: &Block, blocks: &[Block]) -> bool {
    if outer.kind != "table" || outer.table.is_none() || outer.lines.len() < 4 {
        return false;
    }
    let area = outer.quad.area();
    let mut parts = Vec::<&Block>::new();
    let mut covered = 0.;
    for inner in blocks {
        if inner.kind != "table" || inner.table.is_none() || inner.lines.len() < 2 {
            continue;
        }
        let size = inner.quad.area();
        let overlap = outer.quad.overlap(inner.quad);
        if size > area * 0.85
            || overlap < size * 0.93
            || parts
                .iter()
                .any(|p| p.quad.overlap(inner.quad) > 0.08 * size.min(p.quad.area()))
        {
            continue;
        }
        parts.push(inner);
        covered += overlap;
    }
    if parts.len() < 2 || covered < area * 0.86 {
        return false;
    }
    let contents: Vec<_> = parts.iter().map(|b| key(&b.text)).collect();
    outer.lines.iter().all(|l| {
        let cell = key(&l.text);
        contents.iter().any(|s| s.contains(&cell))
    })
}

/// Keep repeated words in different positions. For overlapping hypotheses,
/// the structured element wins over its inner text, then the more specific
/// classification wins over generic text.
pub(super) fn clean_page(page: &mut Page) {
    let redundant: Vec<_> = page
        .blocks
        .iter()
        .map(|b| combined_table(b, &page.blocks))
        .collect();
    let mut flags = redundant.into_iter();
    page.blocks.retain(|_| !flags.next().unwrap());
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
    if page.number == 1
        && let Some(first) = page.blocks.first_mut()
        && first.kind == "paragraph_title"
        && first.quad.bounds()[1] < page.height as f32 * 0.16
        && !first.text.starts_with(char::is_numeric)
        && crate::document::heading_level(&first.kind, &first.text) == 2
    {
        first.kind = "doc_title".into();
        update_text(first);
    }
}

pub(crate) fn update_text(block: &mut Block) {
    block.text = structure::join_spots(&block.lines);
    block.markdown = match block.kind.as_str() {
        kind @ ("doc_title" | "paragraph_title") => {
            crate::document::heading_markdown(kind, &block.text)
        }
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
        // A region mask can cut a continuous texture or photograph into
        // apparently separate rows. If both ends are set by neighbouring
        // regions, there is no whitespace separating this band from them.
        let margin = 2 * step;
        let above = &gaps[(start as usize).saturating_sub(margin)..start as usize];
        let below = &gaps[end as usize + 1..(end as usize + 1 + margin).min(gaps.len())];
        if above.contains(&false) && below.contains(&false) {
            return;
        }
        // A shadow at a receipt edge may cross the global dark threshold
        // without having enough local contrast to contain printed glyphs.
        if height < 12 && (left == 0 || right + 1 == w) {
            let mut range = (u8::MAX, u8::MIN);
            for y in start..=end {
                for x in left..=right {
                    let value = image.get_pixel(x, y)[1];
                    range = (range.0.min(value), range.1.max(value));
                }
            }
            if range.1 - range.0 < 40 {
                return;
            }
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
            kind @ ("doc_title" | "paragraph_title") => {
                crate::document::heading_markdown(kind, text)
            }
            "display_formula" | "inline_formula" => format!("$$\n{text}\n$$"),
            _ => text.to_owned(),
        };
        Ok(())
    }
}
#[cfg(test)]
mod tests {
    use super::*;
    fn block(kind: &str, text: &str) -> Block {
        let quad = Quad::rect(0., 0., 100., 20.);
        Block {
            kind: kind.into(),
            quad,
            layout_score: None,
            text: text.into(),
            markdown: text.into(),
            lines: structure::estimate_lines(text, quad),
            table: None,
            bars: vec![],
        }
    }

    #[test]
    fn gap_masks_do_not_turn_continuous_texture_into_text() {
        use super::super::{Mode, layout::Region};
        let mut image = RgbImage::from_pixel(300, 200, image::Rgb([250; 3]));
        let regions = [40., 85.].map(|top| {
            let mut r = Region::whole(&image, Mode::Spotting);
            r.quad = Quad::rect(20., top, 120., 20.);
            r
        });
        // Same horizontal stroke density but only the second band has
        // blank margins separating it from the surrounding material.
        for y in (40..105).chain(130..142) {
            for x in (10..290).step_by(5) {
                image.put_pixel(x, y, image::Rgb([30; 3]));
            }
        }
        let extra = uncovered(&image, &regions);
        assert_eq!(extra.len(), 1);
        assert!(extra[0].contains([50., 135.]));
    }

    #[test]
    fn overlay_keeps_printed_runs_when_cells_are_split() {
        let mut b = block("table", "Price Qty");
        let grid = structure::grid("Price|Qty", b.quad, true).unwrap();
        b.table = grid.table;
        b.table.as_mut().unwrap().source_lines = std::mem::replace(&mut b.lines, grid.lines);
        assert_eq!(b.source_lines().len(), 1);
        assert_eq!(b.lines.len(), 2);
        for line in b.all_lines_mut() {
            line.quad = Quad::rect(1., 3., 20., 10.);
        }
        assert_eq!(b.source_lines()[0].quad, b.lines[0].quad);
    }

    #[test]
    fn source_boxes_survive_inferred_columns_and_repeated_values() {
        let q = Quad::rect(0., 0., 200., 100.);
        let grid =
            structure::grid("Unit price|Quantity|Amount|Code\n80|1|80|ABC", q, true).unwrap();
        let mut b = block("table", &grid.text);
        b.quad = q;
        b.table = grid.table;
        b.lines = grid.lines;
        let mut labels = b.lines.clone();
        labels[0].text = "Unitprice".into();
        labels[7].text = "A8C".into();
        labels[4].quad = Quad::rect(80., 60., 18., 12.);
        labels[5].quad = Quad::rect(110., 60., 10., 12.);
        labels[6].quad = Quad::rect(160., 60., 18., 12.);
        labels[7].quad = Quad::rect(180., 60., 18., 12.);
        labels.swap(4, 6);
        match_table_lines(&mut b.lines, &labels);
        table_geometry(&mut b, &RgbImage::new(200, 100));
        assert_eq!(b.lines[4].quad, labels[6].quad);
        assert_eq!(b.lines[6].quad, labels[4].quad);
        assert_eq!(b.lines[7].text, "ABC");
        assert!(b.lines.iter().all(|l| !l.estimated));
        assert_ne!(b.positioned().lines[4].quad, b.lines[4].quad);
        assert_eq!(b.lines[4].quad, labels[6].quad);
    }

    #[test]
    fn mixed_rows_require_matching_spots_and_no_grid() {
        let q = Quad::rect(0., 0., 100., 100.);
        let grid = structure::grid("<fcel>abc<fcel>def<fcel>123<nl><fcel>ghi<fcel>jkl<fcel>456<nl><fcel>note<lcel><lcel><nl><fcel>address<lcel><lcel>",q,true).unwrap();
        let spots = structure::estimate_lines("abc def 123\nghi jkl 456\nnote\naddress", q);
        let mut image = RgbImage::from_pixel(100, 100, image::Rgb([255; 3]));
        let table = grid.table.unwrap();
        assert!(mixed_layout(&table, &grid.text, &spots, &image));
        assert!(!mixed_layout(
            &table,
            &grid.text.replace("456", "457"),
            &spots,
            &image
        ));
        for y in [0, 25, 50, 75, 99] {
            for x in 0..100 {
                image.put_pixel(x, y, image::Rgb([0; 3]));
            }
        }
        assert!(!mixed_layout(&table, &grid.text, &spots, &image));
    }

    #[test]
    fn tilted_display_preserves_line_height_and_source() {
        let mut b = block("table", "first\nsecond");
        b.quad = Quad([[0., 25.], [100., 0.], [110., 40.], [10., 65.]]);
        b.lines = structure::estimate_lines(&b.text, b.quad);
        let view = b.positioned();
        assert!(view.paragraph_bounds(false, b.quad).is_none());
        assert_eq!(view.quad.0[0][1], view.quad.0[1][1]);
        assert_ne!(b.quad.0[0][1], b.quad.0[1][1]);
        assert!((view.lines[0].quad.dimensions().1 - b.lines[0].quad.dimensions().1).abs() < 0.01);
    }

    #[test]
    fn repeated_titles_do_not_override_distinct_chart_labels() {
        let title = block("doc_title", "서울 수출");
        let mut chart = block("chart", "서울 수입");
        chart.text = "서울 수입\t10".into();
        chart.markdown = "| 서울 수입 | 10 |".into();
        let mut blocks = [title.clone(), title, chart];
        repeated_headings(&mut blocks);
        assert_eq!(blocks[2].text, "서울 수입\t10");
        assert_eq!(blocks[2].lines[0].text, "서울 수입");
        assert_eq!(blocks[2].markdown, "| 서울 수입 | 10 |");
    }

    #[test]
    fn headline_correction_requires_a_unique_repeated_target() {
        let bullet = block("text", "• 한 기업의 국내 시장 점유율 변화");
        let a = block("doc_title", "韓 기업의 국내 시장 점유율 변화");
        let b = block("doc_title", "一 기업의 국내 시장 점유율 변화");
        let mut blocks = vec![bullet.clone(), a.clone()];
        repeated_headings(&mut blocks);
        assert_eq!(blocks[0].text, bullet.text);
        blocks.extend([a, b.clone(), b]);
        repeated_headings(&mut blocks);
        assert_eq!(blocks[0].text, bullet.text);
        blocks.truncate(3);
        repeated_headings(&mut blocks);
        assert_eq!(blocks[0].text, "• 韓 기업의 국내 시장 점유율 변화");
    }

    #[test]
    fn adjacent_tables_win_only_when_complete() {
        let table = |x, w, raw: &str| {
            let quad = Quad::rect(x, 0., w, 80.);
            let g = structure::grid(raw, quad, true).unwrap();
            Block {
                kind: "table".into(),
                quad,
                layout_score: None,
                text: g.text,
                markdown: g.markdown,
                lines: g.lines,
                table: g.table,
                bars: vec![],
            }
        };
        let parts = [
            table(0., 100., "醤油|850円\n塩|850円"),
            table(105., 95., "餃子|400円\n味玉|100円"),
        ];
        let outer = table(0., 200., "醤油|850 円|餃子|400 円\n塩|850円|味玉|100円");
        assert!(combined_table(&outer, &parts));
        assert!(!combined_table(&outer, &parts[..1]));
        assert!(!combined_table(
            &table(0., 200., "醤油|850円|追加|400円"),
            &parts
        ));
    }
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
