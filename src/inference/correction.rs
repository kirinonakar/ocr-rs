//! Local re-recognition. Always re-open the source, never crop the displayed
//! preview (which may be downscaled or contain outlines).
use super::{Engine, Mode, refine};
use crate::{Block, Control, Document, Line, Page, Quad, Source, locale::tr};
use anyhow::{Context, Result, ensure};
use image::imageops::{self, FilterType};

impl Engine {
    pub fn correct(
        &mut self,
        doc: &Document,
        number: usize,
        selection: Quad,
        mode: Mode,
        control: &Control,
    ) -> Result<Page> {
        self.correct_with_source(doc, number, selection, mode, control, None)
    }

    /// Apply the same OCR patch to the original page before translating the result.
    pub fn correct_with_source(
        &mut self,
        doc: &Document,
        number: usize,
        selection: Quad,
        mode: Mode,
        control: &Control,
        original: Option<&mut Page>,
    ) -> Result<Page> {
        let page = doc
            .pages
            .iter()
            .find(|p| p.number == number)
            .context("Unknown page")?;
        let selection = selection.clamp(page.width as f32, page.height as f32);
        let [x0, y0, x1, y1] = selection.bounds();
        ensure!(
            x1 - x0 >= 3. && y1 - y0 >= 3.,
            tr("선택 영역이 너무 작습니다", "Selection is too small")
        );
        let source = Source::for_document(doc)?;
        control.check()?;
        // A PDF is rendered again at higher resolution so small glyphs have
        // real extra detail. For a bitmap use a high-quality interpolation.
        let image = source.render(number, (doc.dpi * 2).min(600))?;
        let sx = image.width() as f32 / page.width as f32;
        let sy = image.height() as f32 / page.height as f32;
        let x = (x0 * sx).floor() as u32;
        let y = (y0 * sy).floor() as u32;
        let w = ((x1 * sx).ceil() as u32)
            .min(image.width())
            .saturating_sub(x);
        let h = ((y1 * sy).ceil() as u32)
            .min(image.height())
            .saturating_sub(y);
        ensure!(w >= 2 && h >= 2, "Invalid region");
        let crop = imageops::crop_imm(&image, x, y, w, h).to_image();
        drop(image);
        let scale = (2. / sx.min(sy)).clamp(1., 3.).min(2600. / w.max(h) as f32);
        let zoom = if (scale - 1.).abs() > 0.01 {
            imageops::resize(
                &crop,
                ((w as f32 * scale).round() as u32).max(2),
                ((h as f32 * scale).round() as u32).max(2),
                FilterType::Lanczos3,
            )
        } else {
            crop
        };
        let actual = Quad::rect(x as f32 / sx, y as f32 / sy, w as f32 / sx, h as f32 / sy);
        let chosen = if mode == Mode::Auto {
            page.blocks
                .iter()
                .find(|b| {
                    b.quad.overlap(selection) > b.quad.area() * 0.65
                        && b.quad.area() > selection.area() * 0.45
                })
                .map_or(Mode::Auto, |b| match b.kind.as_str() {
                    "display_formula" | "inline_formula" => Mode::Formula,
                    "table" => Mode::Table,
                    "chart" => Mode::Chart,
                    "seal" => Mode::Seal,
                    _ => Mode::Auto,
                })
        } else {
            mode
        };
        self.set_mode(chosen)?;
        let mut patch = self.recognize(&zoom, number, control)?;
        ensure!(
            !patch.blocks.is_empty(),
            tr(
                "선택한 영역에 인식 결과가 없습니다. 기존 결과를 유지합니다",
                "No text found in the selection. The existing result is unchanged."
            )
        );
        let map = |q: Quad| {
            actual.map(Quad(
                q.0.map(|[u, v]| [u / patch.width as f32, v / patch.height as f32]),
            ))
        };
        for b in &mut patch.blocks {
            b.quad = map(b.quad);
            for bar in &mut b.bars {
                bar.quad = map(bar.quad);
            }
            for line in b.all_lines_mut() {
                line.quad = map(line.quad);
            }
        }
        control.check()?;
        if let Some(original) = original {
            apply(original, selection, patch.blocks.clone());
            original.warnings.extend(patch.warnings.iter().cloned());
            refine::clean_page(original);
        }
        let mut result = page.clone();
        apply(&mut result, selection, patch.blocks);
        result.warnings.extend(patch.warnings);
        refine::clean_page(&mut result);
        Ok(result)
    }
}

fn covered(line: &Line, selection: Quad) -> bool {
    let [l, t, r, b] = line.quad.bounds();
    let [x, y, u, v] = selection.bounds();
    let x_overlap = (r.min(u) - l.max(x)).max(0.);
    let y_overlap = (b.min(v) - t.max(y)).max(0.);
    x_overlap > (r - l).min(u - x) * 0.4 && y_overlap > (b - t).min(v - y) * 0.5
}

fn replace_fragment(old: &mut Line, selection: Quad, read: &str) {
    let mut hits = old
        .characters()
        .filter(|(_, _, q)| selection.contains(q.point(0.5, 0.5)));
    let Some((start, c, _)) = hits.next() else {
        return;
    };
    let end = hits
        .last()
        .map_or(start + c.len_utf8(), |(i, c, _)| i + c.len_utf8());
    let mut range = start..end;
    if old.text[..start].trim().is_empty() {
        range.start = 0;
    }
    if old.text[end..].trim().is_empty() {
        range.end = old.text.len();
    }
    old.text.replace_range(range, read);
    old.estimated = true;
}

pub(super) fn replace_cell_text(block: &mut Block) {
    let Some(table) = &block.table else {
        return;
    };
    let mut data = vec![vec![String::new(); table.columns.len() - 1]; table.rows.len() - 1];
    let merged = table.cells.iter().any(|c| c.colspan > 1 || c.rowspan > 1);
    for cell in &table.cells {
        let lines = &block.lines[cell.first_line..cell.first_line + cell.line_count];
        data[cell.row][cell.column] = lines
            .iter()
            .map(|l| l.text.as_str())
            .collect::<Vec<_>>()
            .join(" ");
    }
    block.text = data
        .iter()
        .map(|r| r.join("\t"))
        .collect::<Vec<_>>()
        .join("\n");
    if merged {
        let mut md = String::from("<table>\n");
        for (row, values) in data.iter().enumerate() {
            md.push_str("<tr>");
            for c in table.cells.iter().filter(|c| c.row == row) {
                let v = values[c.column]
                    .replace('&', "&amp;")
                    .replace('<', "&lt;")
                    .replace('>', "&gt;");
                md.push_str(&format!(
                    "<td colspan=\"{}\" rowspan=\"{}\">{v}</td>",
                    c.colspan, c.rowspan
                ));
            }
            md.push_str("</tr>\n");
        }
        md.push_str("</table>");
        block.markdown = md;
    } else {
        let raw = data
            .iter()
            .map(|r| r.iter().map(|s| format!("<fcel>{s}")).collect::<String>())
            .collect::<Vec<_>>()
            .join("<nl>");
        if let Some(grid) = super::structure::grid(&raw, block.quad, true) {
            block.markdown = grid.markdown;
        }
    }
}

fn apply(page: &mut Page, selection: Quad, mut patch: Vec<Block>) {
    let replacement: Vec<Line> = patch.iter().flat_map(|b| b.lines.iter().cloned()).collect();
    let affected = page
        .blocks
        .iter()
        .enumerate()
        .filter_map(|(i, b)| {
            let lines = b
                .lines
                .iter()
                .enumerate()
                .filter_map(|(j, l)| covered(l, selection).then_some(j))
                .collect::<Vec<_>>();
            (!lines.is_empty() || selection.overlap(b.quad) > b.quad.area() * 0.75)
                .then_some((i, lines))
        })
        .collect::<Vec<_>>();
    if let [(index, hits)] = affected.as_slice() {
        let block = &mut page.blocks[*index];
        if let [line] = hits.as_slice()
            && replacement.len() == 1
            && !matches!(block.kind.as_str(), "display_formula" | "inline_formula")
        {
            let multi = block.lines.len() > 1;
            let old = &mut block.lines[*line];
            let before = old.text.clone();
            if old.quad.overlap(selection) < old.quad.area() * 0.82 {
                replace_fragment(old, selection, &replacement[0].text);
            } else if block.table.is_some() || multi || block.kind == "chart" {
                *old = replacement[0].clone();
            } else {
                if matches!(block.kind.as_str(), "doc_title" | "paragraph_title")
                    && patch[0].kind == "text"
                {
                    patch[0].kind = block.kind.clone();
                    refine::update_text(&mut patch[0]);
                }
                page.blocks.splice(*index..=*index, patch);
                return;
            }
            if block.table.is_some() {
                replace_cell_text(block);
            } else if block.kind == "chart" {
                let after = &block.lines[*line].text;
                block.text = block.text.replacen(&before, after, 1);
                block.markdown = block.markdown.replacen(&before, after, 1);
            } else {
                refine::update_text(block);
            }
            return;
        }
        if !hits.is_empty()
            && hits.len() < block.lines.len()
            && block.table.is_some()
            && hits.len() == replacement.len()
        {
            for (&i, line) in hits.iter().zip(replacement) {
                block.lines[i] = line;
            }
            replace_cell_text(block);
            return;
        }
        if !hits.is_empty()
            && hits.len() < block.lines.len()
            && block.table.is_none()
            && block.kind != "chart"
        {
            let mut out = Vec::new();
            for (i, line) in std::mem::take(&mut block.lines).into_iter().enumerate() {
                if i == hits[0] {
                    out.extend(replacement.iter().cloned());
                }
                if !hits.contains(&i) {
                    out.push(line);
                }
            }
            block.lines = out;
            refine::update_text(block);
            return;
        }
    }
    let mut position = affected.first().map_or_else(
        || {
            page.blocks
                .iter()
                .position(|b| b.quad.bounds()[1] > selection.bounds()[1])
                .unwrap_or(page.blocks.len())
        },
        |(i, _)| *i,
    );
    for (i, hits) in affected.into_iter().rev() {
        let block = &mut page.blocks[i];
        let whole = selection.overlap(block.quad) > 0.68 * block.quad.area()
            || hits.len() == block.lines.len();
        if whole {
            page.blocks.remove(i);
        } else if block.table.is_none() && block.kind != "chart" {
            block.lines.retain(|l| !covered(l, selection));
            refine::update_text(block);
            if block.quad.bounds()[1] < selection.bounds()[1] && i == position {
                position += 1;
            }
        }
    }
    page.blocks.splice(position..position, patch);
}

#[cfg(test)]
mod tests {
    use super::*;
    fn line(text: &str, y: f32) -> Line {
        Line {
            text: text.into(),
            quad: Quad::rect(0., y, 100., 10.),
            estimated: false,
        }
    }
    fn block(lines: Vec<Line>) -> Block {
        let mut b = Block {
            kind: "text".into(),
            quad: Quad::rect(0., 0., 100., 40.),
            layout_score: None,
            text: String::new(),
            markdown: String::new(),
            lines,
            table: None,
            bars: vec![],
        };
        refine::update_text(&mut b);
        b
    }
    #[test]
    fn word_and_line_corrections_keep_neighbors() {
        let mut p = Page {
            number: 1,
            width: 100,
            height: 100,
            blocks: vec![block(vec![line("한국오시험", 0.), line("東京", 20.)])],
            preserve_pdf_text: false,
            warnings: vec![],
        };
        apply(
            &mut p,
            Quad::rect(40., 0., 20., 10.),
            vec![block(vec![line("어", 0.)])],
        );
        assert_eq!(p.text(), "한국어시험\n東京");
        apply(
            &mut p,
            Quad::rect(0., 18., 100., 15.),
            vec![block(vec![line("大阪", 20.)])],
        );
        assert_eq!(p.text(), "한국어시험\n大阪");
        assert_eq!(p.blocks[0].lines.len(), 2);
    }
}
