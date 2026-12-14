//! Inspect positioned PDF glyphs in exactly the raster's coordinate space.
use crate::Page;
use hayro::{
    hayro_interpret::{
        font::{Glyph, GlyphRun},
        hayro_cmap::BfString,
        *,
    },
    hayro_syntax::page::Page as PdfPage,
    kurbo::{Affine, BezPath, Rect, Shape},
};
use image::{Rgb, RgbImage};

#[derive(Default)]
pub(crate) struct Glyphs(Vec<(Rect, char)>);

impl Device<'_> for Glyphs {
    fn draw_path(&mut self, _: &BezPath, _: DrawProps<'_>, _: &DrawMode) {}
    fn push_clip_path(&mut self, _: &ClipPath) {}
    fn push_transparency_group(
        &mut self,
        _: f32,
        _: Option<SoftMask<'_>>,
        _: BlendMode,
        _: bool,
        _: bool,
    ) {
    }
    fn draw_image(&mut self, _: Image<'_, '_>, _: ImageDrawProps<'_>) {}
    fn pop_clip(&mut self) {}
    fn pop_transparency_group(&mut self) {}
    fn draw_glyph_run(&mut self, run: &GlyphRun<'_, '_>, props: DrawProps<'_>, mode: &DrawMode) {
        if matches!(mode, DrawMode::Invisible) {
            return;
        }
        for g in run.glyphs() {
            let c = match g.as_unicode() {
                Some(BfString::Char(c)) => c,
                Some(BfString::String(s)) => s.chars().next().unwrap_or('�'),
                None => '�',
            };
            if c.is_whitespace() {
                continue;
            }
            if let Glyph::Outline(glyph) = &**g {
                let rect = (props.transform * g.transform())
                    .transform_rect_bbox(glyph.outline().bounding_box());
                if rect.width() > 0. && rect.height() > 0. && rect.is_finite() {
                    self.0.push((rect, c));
                }
            }
        }
    }
}
fn enclosed(c: char) -> bool {
    matches!(c,'①'..='⑳'|'Ⓐ'..='⓿'|'㉠'..='㉿'|'㊀'..='㊿'|'❶'..='❿')
}

impl Glyphs {
    pub fn read(page: &PdfPage<'_>, transform: Affine, image: &RgbImage) -> Self {
        let mut glyphs = Self::default();
        let target = Rect::new(0., 0., image.width() as f64, image.height() as f64);
        let mut ctx = Context::new(
            transform,
            target,
            &InterpreterCache::new(),
            page.xref(),
            InterpreterSettings::default(),
        );
        interpret_page(page, &mut ctx, &mut glyphs);
        glyphs
    }

    pub fn mask(&self, image: &mut RgbImage) {
        for (rect, _) in &self.0 {
            let r = rect.expand();
            for y in (r.y0 as u32)..(r.y1 as u32).min(image.height()) {
                for x in (r.x0 as u32)..(r.x1 as u32).min(image.width()) {
                    image.put_pixel(x, y, Rgb([255; 3]));
                }
            }
        }
    }

    pub fn restore(&self, page: &mut Page) {
        if !self
            .0
            .iter()
            .any(|(_, c)| enclosed(*c) || matches!(c, '(' | '（' | '㈎'..='㈛'))
        {
            return;
        }
        for block in &mut page.blocks {
            if block.is_formula()
                || block.table.as_ref().is_some_and(|t| t.cells.len() > 1)
                || block.kind == "chart"
            {
                continue;
            }
            let mut changed = false;
            for line in &mut block.lines {
                let [l, t, r, b] = line.quad.bounds();
                let mut glyphs: Vec<_> = self
                    .0
                    .iter()
                    .filter(|(q, _)| {
                        let p = q.center();
                        p.x >= l as f64 && p.x < r as f64 && p.y >= t as f64 && p.y < b as f64
                    })
                    .collect();
                let has_symbol = glyphs.iter().any(|(_, c)| enclosed(*c));
                let short_label = line.text.chars().count() <= 5 && glyphs.len() <= 6;
                if !has_symbol && !short_label {
                    continue;
                }
                glyphs.sort_by(|a, b| a.0.x0.total_cmp(&b.0.x0));
                glyphs.dedup_by(|a, b| a == b);
                let native: Vec<_> = glyphs.iter().map(|g| g.1).collect();
                if short_label && korean_label(&native) {
                    line.text = native.iter().collect();
                    changed = true;
                } else if has_symbol && let Some(text) = restore_symbols(&line.text, &native) {
                    line.text = text;
                    changed = true;
                }
            }
            if changed {
                crate::inference::refine::update_text(block);
            }
        }
    }
}

// Use only the actual PDF glyphs at a short section label. A number
// or Han character in parentheses elsewhere must remain unchanged.
fn korean_label(chars: &[char]) -> bool {
    matches!(
        chars,
        ['(', '가'..='힣', ')'] | ['（', '가'..='힣', '）'] | ['㈎'..='㈛']
    )
}

#[test]
fn distinguishes_korean_section_labels() {
    assert!(korean_label(&['(', '가', ')']));
    assert!(korean_label(&['(', '나', ')']));
    assert!(!korean_label(&['(', '4', ')']));
    assert!(!korean_label(&['(', '人', ')']));
}

// Backtrack the edit alignment, accepting substitutions/omissions only
// for enclosed characters. Keep OCR spacing and all other text unchanged.
fn restore_symbols(text: &str, native: &[char]) -> Option<String> {
    let mut out: Vec<_> = text.chars().collect();
    let indices: Vec<_> = (0..out.len())
        .filter(|&i| !out[i].is_whitespace())
        .collect();
    let (mut i, mut j) = (native.len(), indices.len());
    if i.max(j) > 512 || i == 0 || j == 0 {
        return None;
    }
    let mut dist = vec![vec![0usize; j + 1]; i + 1];
    for (x, row) in dist.iter_mut().enumerate() {
        row[0] = x;
    }
    for (y, value) in dist[0].iter_mut().enumerate() {
        *value = y;
    }
    for x in 1..=i {
        for y in 1..=j {
            dist[x][y] = (dist[x - 1][y - 1] + usize::from(native[x - 1] != out[indices[y - 1]]))
                .min(1 + dist[x - 1][y].min(dist[x][y - 1]));
        }
    }
    if dist[i][j] > (i / 3).max(1) {
        return None;
    }
    while i > 0 {
        let c = native[i - 1];
        if j > 0 && dist[i][j] == dist[i - 1][j - 1] + usize::from(c != out[indices[j - 1]]) {
            if enclosed(c) {
                out[indices[j - 1]] = c;
            }
            i -= 1;
            j -= 1;
        } else if dist[i][j] == dist[i - 1][j] + 1 {
            if enclosed(c) {
                out.insert(indices.get(j).copied().unwrap_or(out.len()), c);
            }
            i -= 1;
        } else {
            j -= 1;
        }
    }
    Some(out.into_iter().collect())
}

#[test]
fn repairs_enclosed_markers_only() {
    let native = "①ⓐ는문서에서㉠".chars().collect::<Vec<_>>();
    assert_eq!(
        restore_symbols("① a는 문서에서 ⑦", &native).unwrap(),
        "① ⓐ는 문서에서 ㉠"
    );
    assert_eq!(
        restore_symbols("① 는 문서에서 ㉠", &native).unwrap(),
        "① ⓐ는 문서에서 ㉠"
    );
}
