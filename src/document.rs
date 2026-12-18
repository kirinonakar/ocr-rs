use crate::translate::Target;
use serde::Serialize;
use std::path::PathBuf;

/// Pixel coordinates, clockwise from the reading direction's top left.
#[derive(Debug, Clone, Copy, PartialEq, Serialize)]
pub struct Quad(pub [[f32; 2]; 4]);

impl Quad {
    pub fn area(self) -> f32 {
        let [l, t, r, b] = self.bounds();
        (r - l) * (b - t)
    }

    pub fn overlap(self, other: Self) -> f32 {
        let [l, t, r, b] = self.bounds();
        let [x, y, u, v] = other.bounds();
        (r.min(u) - l.max(x)).max(0.) * (b.min(v) - t.max(y)).max(0.)
    }

    pub fn contains(self, p: [f32; 2]) -> bool {
        let [x, y, r, b] = self.bounds();
        (x..=r).contains(&p[0]) && (y..=b).contains(&p[1])
    }
    pub fn rect(x: f32, y: f32, w: f32, h: f32) -> Self {
        Self([[x, y], [x + w, y], [x + w, y + h], [x, y + h]])
    }

    pub fn bounds(self) -> [f32; 4] {
        let mut r = [
            f32::INFINITY,
            f32::INFINITY,
            f32::NEG_INFINITY,
            f32::NEG_INFINITY,
        ];
        for [x, y] in self.0 {
            r = [r[0].min(x), r[1].min(y), r[2].max(x), r[3].max(y)];
        }
        r
    }

    pub fn dimensions(self) -> (f32, f32) {
        let d =
            |i: usize, j: usize| (self.0[i][0] - self.0[j][0]).hypot(self.0[i][1] - self.0[j][1]);
        ((d(0, 1) + d(2, 3)) * 0.5, (d(0, 3) + d(1, 2)) * 0.5)
    }

    pub fn point(self, u: f32, v: f32) -> [f32; 2] {
        std::array::from_fn(|i| {
            (self.0[0][i] * (1. - u) + self.0[1][i] * u) * (1. - v)
                + (self.0[3][i] * (1. - u) + self.0[2][i] * u) * v
        })
    }

    pub fn map(self, inner: Quad) -> Quad {
        Self(inner.0.map(|[u, v]| self.point(u, v)))
    }

    pub fn clamp(self, w: f32, h: f32) -> Self {
        Self(self.0.map(|[x, y]| [x.clamp(0., w), y.clamp(0., h)]))
    }

    pub fn valid(self) -> bool {
        let (w, h) = self.dimensions();
        w >= 1. && h >= 1. && w.is_finite() && h.is_finite()
    }
}

#[derive(Debug, Clone, Serialize)]
pub struct Line {
    pub text: String,
    pub quad: Quad,
    /// True for positions interpolated within an element, e.g. a table cell.
    pub estimated: bool,
}

impl Line {
    /// Character boxes subdivide a detected line by Unicode display width.
    pub fn characters(&self) -> impl Iterator<Item = (usize, char, Quad)> + '_ {
        use unicode_width::UnicodeWidthChar;
        let (w, h) = self.quad.dimensions();
        let vertical = h > w * 1.65;
        let width = |ch: char| {
            if matches!(ch,'①'..='⓿'|'㉠'..='㉿') {
                2.
            } else {
                ch.width().unwrap_or(1) as f32
            }
        };
        let total = self.text.chars().map(width).sum::<f32>().max(1.);
        let mut cursor = 0.;
        self.text.char_indices().map(move |(idx, c)| {
            let size = width(c) / total;
            let q = if vertical {
                Quad::rect(0., cursor, 1., size)
            } else {
                Quad::rect(cursor, 0., size, 1.)
            };
            cursor += size;
            (idx, c, self.quad.map(q))
        })
    }
}

#[derive(Debug, Clone, Serialize)]
pub struct Cell {
    pub row: usize,
    pub column: usize,
    pub rowspan: usize,
    pub colspan: usize,
    pub first_line: usize,
    pub line_count: usize,
}

#[derive(Debug, Clone, Serialize)]
pub struct Table {
    pub columns: Vec<f32>,
    pub rows: Vec<f32>,
    pub cells: Vec<Cell>,
    /// Original print runs when their boundaries differ from logical cells.
    #[serde(skip_serializing_if = "Vec::is_empty")]
    pub source_lines: Vec<Line>,
}

impl Table {
    pub(crate) fn line_bounds(cell: Quad, i: usize, count: usize) -> Quad {
        let h = 1. / count as f32;
        cell.map(Quad::rect(0.055, (i as f32 + 0.18) * h, 0.89, 0.64 * h))
    }

    pub fn bounds(&self, c: &Cell) -> Quad {
        let l = self.columns[c.column];
        let t = self.rows[c.row];
        Quad::rect(
            l,
            t,
            self.columns[c.column + c.colspan] - l,
            self.rows[c.row + c.rowspan] - t,
        )
    }
}

#[derive(Debug, Clone, Serialize)]
pub struct Bar {
    pub quad: Quad,
    pub color: u32,
}

#[derive(Debug, Clone, Serialize)]
pub struct Block {
    pub kind: String,
    pub quad: Quad,
    pub layout_score: Option<f32>,
    pub text: String,
    pub markdown: String,
    pub lines: Vec<Line>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub table: Option<Table>,
    #[serde(skip_serializing_if = "Vec::is_empty")]
    pub bars: Vec<Bar>,
}

/// Allow up to 30% extra width for horizontal translations. The renderers
/// wrap the passage and fit its font size within the resulting rectangle.
fn widened(block: &Block, frame: Quad) -> Quad {
    let [left, top, right, bottom] = block.quad.bounds();
    let width = right - left;
    // Stop growing once the box spans four source columns.
    let column = block
        .lines
        .iter()
        .map(|line| line.quad.dimensions().0)
        .fold(0., f32::max);
    let wanted = (column * 4.).min(width * 1.3);
    if wanted <= width + 0.5 {
        return block.quad;
    }
    let [frame_left, _, frame_right, _] = frame.bounds();
    let width = wanted.min(frame_right - frame_left);
    let center = (left + right) * 0.5;
    let left = (center - width * 0.5).clamp(frame_left, (frame_right - width).max(frame_left));
    Quad::rect(left, top, width, bottom - top)
}

impl Block {
    /// Vertical readings can extend beyond the detector box into the
    /// right gutter. Mask the original ink even when readings are hidden.
    pub fn background_mask(&self) -> Quad {
        if self.kind != "vertical_text" {
            return self.quad;
        }
        let [l, t, r, b] = self.quad.bounds();
        let edge = self
            .lines
            .iter()
            .map(|line| {
                let [x, _, right, _] = line.quad.bounds();
                right + (right - x) * 0.55
            })
            .fold(r, f32::max);
        Quad::rect(l, t, edge.min(r + 7.) - l, b - t)
    }

    /// Strip readings only on the display copy so the toggle is reversible.
    pub fn display_with_ruby_hidden(&self, hide: bool) -> std::borrow::Cow<'_, Self> {
        use std::borrow::Cow;
        if hide
            && (crate::inline::has_ruby(&self.text)
                || crate::inline::has_ruby(&self.markdown)
                || self
                    .lines
                    .iter()
                    .any(|line| crate::inline::has_ruby(&line.text)))
        {
            let mut copy = self.clone();
            crate::inline::clean_block_ruby(&mut copy);
            Cow::Owned(copy)
        } else {
            Cow::Borrowed(self)
        }
    }

    pub fn source_lines(&self) -> &[Line] {
        self.table
            .as_ref()
            .filter(|t| !t.source_lines.is_empty())
            .map_or(&self.lines, |t| &t.source_lines)
    }

    /// Coordinate transforms must cover both the semantic and source runs.
    pub fn all_lines_mut(&mut self) -> impl Iterator<Item = &mut Line> {
        self.lines
            .iter_mut()
            .chain(self.table.iter_mut().flat_map(|t| &mut t.source_lines))
    }

    /// Avoid treating the bounding height of a sloping line as font height.
    /// Keep source coordinates intact for selection and searchable PDFs.
    pub fn positioned(&self) -> std::borrow::Cow<'_, Self> {
        use std::borrow::Cow;
        let [a, b, c, d] = self.quad.0;
        let angle = (b[1] - a[1] + c[1] - d[1]).atan2(b[0] - a[0] + c[0] - d[0]);
        let mut display = Cow::Borrowed(self);
        // Only the result renderer fits outlying measurements into the
        // inferred grid. Never move the original OCR boxes to fit a cell.
        if let Some(grid) = &self.table {
            for cell in &grid.cells {
                let q = self.quad.map(grid.bounds(cell));
                for i in 0..cell.line_count {
                    let idx = cell.first_line + i;
                    if let Some(line) = self.lines.get(idx)
                        && !q.contains(line.quad.point(0.5, 0.5))
                    {
                        display.to_mut().lines[idx].quad =
                            Table::line_bounds(q, i, cell.line_count);
                    }
                }
            }
        }
        if !(3.0..=45.0).contains(&angle.to_degrees().abs()) || self.lines.is_empty() {
            return display;
        }
        let [cx, cy] = self.quad.point(0.5, 0.5);
        let (sin, cos) = angle.sin_cos();
        let upright = |q: Quad| {
            let [x, y] = q.point(0.5, 0.5);
            let (w, h) = q.dimensions();
            Quad::rect(
                cx + (x - cx) * cos + (y - cy) * sin - w * 0.5,
                cy + (y - cy) * cos - (x - cx) * sin - h * 0.5,
                w,
                h,
            )
        };
        let block = display.to_mut();
        block.quad = upright(self.quad);
        for line in &mut block.lines {
            line.quad = upright(line.quad);
        }
        for bar in &mut block.bars {
            bar.quad = upright(bar.quad);
        }
        display
    }

    /// A translation is one passage even when OCR split it across several
    /// line boxes. Use the actual text (including user-entered newlines)
    /// instead of the approximate splits retained for source coordinates.
    pub fn paragraph_bounds(&self, translated: bool, frame: Quad) -> Option<Quad> {
        if self.table.is_some()
            || (!translated && self.kind == "table")
            || self.is_formula()
            || matches!(
                self.kind.as_str(),
                "chart" | "image" | "header_image" | "footer_image"
            )
            || self.text.trim().is_empty()
            || (!translated && !self.text.contains('\n'))
        {
            return None;
        }
        let vertical = self.kind == "vertical_text"
            || (!self.lines.is_empty()
                && self.lines.iter().all(|line| {
                    let (w, h) = line.quad.dimensions();
                    h > w * 1.7 && line.text.chars().count() > 1
                }));
        if vertical && !translated {
            return None;
        }
        // Keep the specialized renderers for annotations and equations.
        if self.text.contains("\\begin{")
            || crate::inline::pieces(&self.text)
                .iter()
                .any(|part| !matches!(part, crate::inline::Piece::Text(_)))
            || crate::math::runs(&self.text, false)
                .iter()
                .any(|part| matches!(part, crate::math::Run::Math(_)))
        {
            return None;
        }
        Some(
            if vertical && !matches!(self.kind.as_str(), "doc_title" | "paragraph_title") {
                widened(self, frame)
            } else {
                self.quad
            },
        )
    }

    pub fn is_reference(&self) -> bool {
        matches!(self.kind.as_str(), "reference" | "reference_content")
    }

    pub fn paragraph_leading(&self) -> f32 {
        if self.is_reference() { 1.2 } else { 1.3 }
    }

    pub fn font_limit(&self, reference_limit: f32) -> f32 {
        if self.is_reference() {
            reference_limit
        } else {
            f32::INFINITY
        }
    }

    pub fn is_formula(&self) -> bool {
        matches!(self.kind.as_str(), "display_formula" | "inline_formula")
    }
    pub fn html_tag(&self) -> &'static str {
        match self.kind.as_str() {
            "doc_title" | "paragraph_title" => {
                ["h1", "h2", "h3", "h4", "h5", "h6"][heading_level(&self.kind, &self.text) - 1]
            }
            "header" => "header",
            "footer" => "footer",
            "image" | "header_image" | "footer_image" | "chart" | "seal" => "figure",
            "footnote" | "aside_text" | "vision_footnote" => "aside",
            "algorithm" => "pre",
            "table" if self.table.is_some() => "table",
            _ => "p",
        }
    }
}

pub fn suitable_math(text: &str) -> bool {
    if text.len() > 8192
        || [
            "\\href",
            "\\url",
            "\\html",
            "\\def",
            "\\newcommand",
            "\\include",
        ]
        .iter()
        .any(|t| text.contains(t))
    {
        return false;
    }
    let mut depth = 0usize;
    for c in text.chars() {
        match c {
            '{' => depth += 1,
            '}' => depth = depth.saturating_sub(1),
            _ => {}
        }
        if depth > 48 {
            return false;
        }
    }
    true
}

#[derive(Debug, Clone, Serialize)]
pub struct Page {
    pub number: usize,
    pub width: u32,
    pub height: u32,
    pub blocks: Vec<Block>,
    /// Existing text was excluded from recognition and must survive PDF export.
    #[serde(skip)]
    pub preserve_pdf_text: bool,
    pub warnings: Vec<String>,
}

impl Page {
    /// A shared size ceiling for bibliography columns. Each renderer can still
    /// shrink further when the selected font needs more room.
    pub fn reference_font_limit(&self) -> f32 {
        let mut sizes = self
            .blocks
            .iter()
            .filter(|b| b.is_reference() && b.quad.valid() && !b.text.trim().is_empty())
            .map(|b| {
                let (w, h) = b.quad.dimensions();
                // fit_size reserves space for word wrapping and rounds down.
                // Give the real font measurement room to use that space.
                crate::inline::fit_size(&b.text, w, h, b.paragraph_leading()) * 1.10
            })
            .collect::<Vec<_>>();
        sizes.sort_by(f32::total_cmp);
        // Ignore unusually cramped outliers on pages with many separate entries.
        sizes.get(sizes.len() / 4).copied().unwrap_or(f32::INFINITY)
    }

    pub fn markdown(&self) -> String {
        self.blocks
            .iter()
            .map(Block::render_markdown)
            .collect::<Vec<_>>()
            .join("\n\n")
    }

    pub fn text(&self) -> String {
        self.blocks
            .iter()
            .map(|b| crate::inline::plain(&b.text))
            .collect::<Vec<_>>()
            .join("\n\n")
    }
}

#[derive(Debug, Clone, Serialize)]
pub struct Document {
    pub source: PathBuf,
    pub source_sha256: String,
    pub total_pages: usize,
    pub dpi: u32,
    pub model: &'static str,
    pub backend: String,
    /// Target language when the recognized text was translated.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub translated: Option<Target>,
    pub pages: Vec<Page>,
}

pub(crate) fn heading_level(kind: &str, text: &str) -> usize {
    use std::sync::LazyLock;
    static NUMBER: LazyLock<regex::Regex> = LazyLock::new(|| {
        regex::Regex::new(r"^([0-9]{1,3}(?:[.．][0-9]{1,3})+)[.．)]?\s+\S").unwrap()
    });
    static KOREAN: LazyLock<regex::Regex> =
        LazyLock::new(|| regex::Regex::new(r"^제\s*[0-9]+\s*([장절관조])").unwrap());
    if kind == "doc_title" {
        return 1;
    }
    let text = text.trim_start();
    if let Some(c) = NUMBER.captures(text) {
        return (2 + c[1].matches(['.', '．']).count()).min(6);
    }
    if let Some(c) = KOREAN.captures(text) {
        return match &c[1] {
            "절" => 3,
            "관" => 4,
            "조" => 5,
            _ => 2,
        };
    }
    2
}

pub(crate) fn heading_markdown(kind: &str, text: &str) -> String {
    format!("{} {text}", "#".repeat(heading_level(kind, text)))
}

impl Block {
    fn render_markdown(&self) -> String {
        if self.is_formula() || self.table.is_some() {
            self.markdown.clone()
        } else {
            crate::math::markdown(&self.markdown)
        }
    }
    fn margin(&self) -> bool {
        matches!(
            self.kind.as_str(),
            "header" | "footer" | "header_image" | "footer_image" | "number"
        )
    }
}

// Only join adjacent physical pages with matching edge tables and repeated headers.
// Keep the source blocks intact for editing and all coordinate-based exports.
fn continuation(prev: &Page, next: &Page) -> Option<usize> {
    if prev.number.checked_add(1) != Some(next.number) {
        return None;
    }
    let i = prev.blocks.iter().rposition(|b| !b.margin())?;
    let j = next.blocks.iter().position(|b| !b.margin())?;
    let a = &prev.blocks[i];
    let b = &next.blocks[j];
    let (ta, tb) = (a.table.as_ref()?, b.table.as_ref()?);
    let [l, _, r, bottom] = a.quad.bounds();
    let [x, top, y, _] = b.quad.bounds();
    if a.kind != "table"
        || b.kind != "table"
        || ta.columns.len() < 3
        || ta.columns.len() != tb.columns.len()
        || ta.rows.len() < 3
        || tb.rows.len() < 3
        || bottom < prev.height as f32 * 0.78
        || top > next.height as f32 * 0.22
        || (l / prev.width as f32 - x / next.width as f32).abs() > 0.06
        || (r / prev.width as f32 - y / next.width as f32).abs() > 0.06
        || ta
            .columns
            .iter()
            .zip(&tb.columns)
            .any(|(a, b)| (a - b).abs() > 0.08)
        || [ta, tb]
            .iter()
            .any(|t| t.cells.iter().any(|c| c.row == 0 && c.rowspan > 1))
    {
        return None;
    }
    let header = a.text.lines().next()?;
    if header.split('\t').filter(|s| !s.trim().is_empty()).count() < 2
        || b.text.lines().next()? != header
    {
        return None;
    }
    for block in [a, b] {
        let table = block.table.as_ref()?;
        let extra = if block.markdown.starts_with("<table>\n") {
            if !block.markdown.ends_with("\n</table>") {
                return None;
            }
            2
        } else if block.markdown.starts_with('|') {
            1
        } else {
            return None;
        };
        if block.text.lines().count() != table.rows.len() - 1
            || block.markdown.lines().count() != table.rows.len() - 1 + extra
        {
            return None;
        }
    }
    if a.markdown.lines().take(2).eq(b.markdown.lines().take(2)) {
        Some(j)
    } else {
        None
    }
}

impl Document {
    pub fn markdown(&self) -> String {
        self.render(true)
    }
    pub fn text(&self) -> String {
        self.render(false)
    }

    fn render(&self, md: bool) -> String {
        let mut chunks: Vec<String> = Vec::new();
        let mut last_table = None;
        for (n, page) in self.pages.iter().enumerate() {
            let join = n
                .checked_sub(1)
                .and_then(|p| continuation(&self.pages[p], page));
            if n > 0 && md && join.is_none() {
                chunks.push("---".into());
            }
            let mut current = None;
            for (i, block) in page.blocks.iter().enumerate() {
                let value = if md {
                    block.render_markdown()
                } else {
                    crate::inline::plain(&block.text)
                };
                if join == Some(i)
                    && let Some(index) = last_table
                {
                    let prior: &mut String = &mut chunks[index];
                    if md && value.starts_with("<table>\n") {
                        prior.truncate(prior.len() - "</table>".len());
                    } else {
                        prior.push('\n');
                    }
                    let body = value
                        .splitn(if md { 3 } else { 2 }, '\n')
                        .last()
                        .unwrap_or_default();
                    prior.push_str(body);
                    current = Some(index);
                } else {
                    if block.table.is_some() {
                        current = Some(chunks.len());
                    }
                    chunks.push(value);
                }
            }
            if page.blocks.is_empty() {
                chunks.push(String::new());
            }
            last_table = current;
        }
        chunks.join("\n\n")
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn numbered_headings() {
        for (title, level) in [
            ("제1장 서론", 2),
            ("제 2 절 개요", 3),
            ("1.2.3 결과", 4),
            ("1.2.3.4.5.6 Subsection", 6),
            ("2026.12.17 Report", 2),
            ("Conclusion", 2),
        ] {
            assert_eq!(heading_level("paragraph_title", title), level);
        }
        assert_eq!(
            heading_markdown("doc_title", "1.2 Example"),
            "# 1.2 Example"
        );
    }

    fn sample() -> Document {
        let pages = (1..=3)
            .map(|number| {
                let block = Block {
                    kind: "table".into(),
                    quad: Quad::rect(10., 10., 80., 80.),
                    layout_score: None,
                    text: format!("Name\tValue\nItem\t{number}"),
                    markdown: format!("| Name | Value |\n| --- | --- |\n| Item | {number} |"),
                    table: Some(Table {
                        columns: vec![0., 0.5, 1.],
                        rows: vec![0., 0.5, 1.],
                        cells: vec![],
                        source_lines: vec![],
                    }),
                    lines: vec![],
                    bars: vec![],
                };
                Page {
                    number,
                    width: 100,
                    height: 100,
                    blocks: vec![block],
                    preserve_pdf_text: false,
                    warnings: vec![],
                }
            })
            .collect();
        Document {
            pages,
            source: PathBuf::new(),
            source_sha256: String::new(),
            total_pages: 3,
            dpi: 100,
            model: "test",
            backend: String::new(),
            translated: None,
        }
    }
    #[test]
    fn translated_vertical_passage_limits_width_and_stays_on_page() {
        let frame = Quad::rect(0., 0., 100., 100.);
        let mut block = sample().pages.remove(0).blocks.remove(0);
        block.table = None;
        block.kind = "vertical_text".into();
        block.text = "긴 번역문도 박스 안에서\n줄을 바꿔 표시합니다.".into();
        for (x, left) in [(40., 37.), (0., 0.), (80., 74.)] {
            block.quad = Quad::rect(x, 10., 20., 80.);
            block.lines = vec![Line {
                text: block.text.clone(),
                quad: block.quad,
                estimated: false,
            }];
            assert_eq!(block.paragraph_bounds(false, frame), None);
            let bounds = block.paragraph_bounds(true, frame).unwrap();
            assert_eq!(bounds.bounds(), [left, 10., left + 26., 90.]);
        }
    }

    #[test]
    fn wrap_passages_without_repositioning_special_content() {
        let frame = Quad::rect(0., 0., 100., 100.);
        let mut block = sample().pages.remove(0).blocks.remove(0);
        assert_eq!(block.paragraph_bounds(true, frame), None);
        block.table = None;
        block.kind = "text".into();
        block.edit("제목\n\n두 번째 줄이 더 깁니다").unwrap();
        assert_eq!(block.paragraph_bounds(false, frame), Some(block.quad));
        block.text = "한 줄로 번역되어도 기존 글줄 개수에 맞춰 자르지 않습니다".into();
        assert_eq!(block.paragraph_bounds(true, frame), Some(block.quad));
        assert_eq!(block.paragraph_bounds(false, frame), None);
        for kind in ["chart", "display_formula", "image"] {
            block.kind = kind.into();
            assert_eq!(block.paragraph_bounds(true, frame), None);
        }
        block.kind = "text".into();
        block.text = "H<sub>2</sub>O\n$E=mc^2$".into();
        assert_eq!(block.paragraph_bounds(true, frame), None);
    }

    #[test]
    fn joins_three_pages_and_keeps_source() {
        let mut doc = sample();
        assert_eq!(
            doc.markdown(),
            "| Name | Value |\n| --- | --- |\n| Item | 1 |\n| Item | 2 |\n| Item | 3 |"
        );
        assert_eq!(doc.text(), "Name\tValue\nItem\t1\nItem\t2\nItem\t3");
        assert!(doc.pages[1].markdown().starts_with("| Name"));
        let mut footer = doc.pages[0].blocks[0].clone();
        footer.kind = "footer".into();
        footer.table = None;
        footer.markdown = "Footer".into();
        doc.pages[0].blocks.push(footer);
        assert!(doc.markdown().ends_with("| Item | 3 |\n\nFooter"));
    }
    #[test]
    fn split_on_gap_or_different_geometry_or_header() {
        let mut doc = sample();
        doc.pages[1].number = 8;
        assert_eq!(doc.markdown().matches("\n\n---\n\n").count(), 2);
        doc.pages[1].number = 2;
        doc.pages[1].blocks[0].quad = Quad::rect(10., 35., 80., 20.);
        assert_eq!(doc.text().matches("Name").count(), 3);
        doc.pages[1].blocks[0].quad = doc.pages[0].blocks[0].quad;
        doc.pages[1].blocks[0].text = "Other\tValue\nItem\t2".into();
        assert_eq!(doc.markdown().matches("Name").count(), 3);
    }
    #[test]
    fn retains_html_table_body_spans() {
        let mut doc = sample();
        for page in &mut doc.pages {
            page.blocks[0].markdown = format!(
                "<table>\n<tr><td>Name</td><td>Value</td></tr>\n<tr><td colspan=\"2\">{}</td></tr>\n</table>",
                page.number
            );
        }
        let md = doc.markdown();
        assert_eq!(md.matches("</table>").count(), 1);
        assert_eq!(md.matches("colspan").count(), 3);
    }
}
