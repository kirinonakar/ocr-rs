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
}

impl Table {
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

impl Block {
    pub fn is_formula(&self) -> bool {
        matches!(self.kind.as_str(), "display_formula" | "inline_formula")
    }
    pub fn html_tag(&self) -> &'static str {
        match self.kind.as_str() {
            "doc_title" => "h1",
            "paragraph_title" => "h2",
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
    pub warnings: Vec<String>,
}

impl Page {
    pub fn markdown(&self) -> String {
        self.blocks
            .iter()
            .map(|b| {
                if b.is_formula() || b.table.is_some() {
                    b.markdown.clone()
                } else {
                    crate::math::markdown(&b.markdown)
                }
            })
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

impl Document {
    pub fn markdown(&self) -> String {
        self.pages
            .iter()
            .map(Page::markdown)
            .collect::<Vec<_>>()
            .join("\n\n---\n\n")
    }

    pub fn text(&self) -> String {
        self.pages
            .iter()
            .map(Page::text)
            .collect::<Vec<_>>()
            .join("\n\n")
    }
}
