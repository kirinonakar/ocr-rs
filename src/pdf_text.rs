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
pub(crate) struct Glyphs {
    pub(crate) visible: Vec<(Rect, char)>,
    hidden: Vec<Rect>,
}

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
        for g in run.glyphs() {
            let c = match g.as_unicode() {
                Some(BfString::Char(c)) => c,
                Some(BfString::String(s)) => s.chars().next().unwrap_or('�'),
                None => '�',
            };
            if c.is_whitespace() {
                continue;
            }
            // Searchable scans often use an empty font. Its outline has no
            // ink, so mask the advance cell in the same 1000-unit text space.
            if matches!(mode, DrawMode::Invisible) {
                let width = match &**g {
                    Glyph::Outline(glyph) => glyph.advance_width(),
                    Glyph::Type3(glyph) => glyph.advance_width(),
                }
                .filter(|w| *w > 0.)
                .unwrap_or(500.);
                let rect = (props.transform * g.transform()).transform_rect_bbox(Rect::new(
                    0.,
                    -170.,
                    f64::from(width),
                    830.,
                ));
                if rect.is_finite() && rect.width() > 0. && rect.height() > 0. {
                    self.hidden.push(rect);
                }
            } else if let Glyph::Outline(glyph) = &**g {
                let rect = (props.transform * g.transform())
                    .transform_rect_bbox(glyph.outline().bounding_box());
                if rect.width() > 0. && rect.height() > 0. && rect.is_finite() {
                    self.visible.push((rect, c));
                }
            }
        }
    }
}
fn enclosed(c: char) -> bool {
    matches!(c,'①'..='⑳'|'Ⓐ'..='⓿'|'㉠'..='㉿'|'㊀'..='㊿'|'❶'..='❿')
}

impl Glyphs {
    pub fn read(page: &PdfPage<'_>, transform: Affine, (width, height): (u32, u32)) -> Self {
        let mut glyphs = Self::default();
        let target = Rect::new(0., 0., width as f64, height as f64);
        let mut ctx = Context::new(
            transform,
            target,
            &InterpreterCache::new(),
            page.xref(),
            crate::source::pdf_interpreter_settings(),
        );
        interpret_page(page, &mut ctx, &mut glyphs);
        glyphs
    }

    pub fn mask(&self, image: &mut RgbImage) {
        for rect in self.visible.iter().map(|(r, _)| r).chain(&self.hidden) {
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
            .visible
            .iter()
            .any(|(_, c)| enclosed(*c) || matches!(c, '?' | '(' | '（' | '㈎'..='㈛'))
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
                    .visible
                    .iter()
                    .filter(|(q, _)| {
                        let p = q.center();
                        p.x >= l as f64 && p.x < r as f64 && p.y >= t as f64 && p.y < b as f64
                    })
                    .collect();
                let has_symbol = glyphs.iter().any(|(_, c)| enclosed(*c));
                let short_label = line.text.chars().count() <= 5 && glyphs.len() <= 6;
                let question = glyphs.iter().any(|(_, c)| *c == '?') && line.text.contains('=');
                let mixed = line.text.contains(r"\(") && line.text.chars().any(is_hangul);
                if !has_symbol && !short_label && !question && !mixed {
                    continue;
                }
                glyphs.sort_by(|a, b| a.0.x0.total_cmp(&b.0.x0));
                glyphs.dedup_by(|a, b| a == b);
                let native: Vec<_> = glyphs.iter().map(|g| g.1).collect();
                if question && let Some(prompt) = native_question(&native) {
                    crate::inference::refine::trace_correction("native_question", line.quad);
                    line.text = prompt;
                    let rect = glyphs
                        .iter()
                        .map(|g| g.0)
                        .reduce(|a, b| a.union(b))
                        .unwrap();
                    line.quad = crate::Quad::rect(
                        rect.x0 as f32,
                        rect.y0 as f32,
                        rect.width() as f32,
                        rect.height() as f32,
                    );
                    changed = true;
                } else if short_label && korean_label(&native) {
                    line.text = native.iter().collect();
                    changed = true;
                } else if mixed && let Some(corrected) = repair_hangul(&line.text, &native) {
                    line.text = corrected;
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

fn is_hangul(c: char) -> bool {
    ('가'..='힣').contains(&c)
}

// A short question and its score sometimes become a generated equation.
// Only trust a complete, text-only PDF row with both punctuation marks.
fn native_question(native: &[char]) -> Option<String> {
    let row: String = native.iter().collect();
    let (words, score) = row.split_once("?[")?;
    let digits = score.strip_suffix("점]")?;
    if !(1..=5).contains(&words.chars().count())
        || !words.chars().all(is_hangul)
        || !(1..=2).contains(&digits.len())
        || !digits.bytes().all(|b| b.is_ascii_digit())
    {
        return None;
    }
    Some(format!("{words}? [{score}"))
}

// Keep OCR math (often private-use glyphs in PDF), correcting a single
// Korean substitution only when all other syllables are aligned.
fn repair_hangul(text: &str, native: &[char]) -> Option<String> {
    let mut syllables = native.iter().copied().filter(|&c| is_hangul(c));
    let mut edits = 0;
    let mut count = 0;
    let mut out = String::new();
    for c in text.chars() {
        if is_hangul(c) {
            count += 1;
            let next = syllables.next()?;
            edits += usize::from(next != c);
            out.push(next);
        } else {
            out.push(c)
        }
    }
    (count >= 6 && edits == 1 && syllables.next().is_none()).then_some(out)
}

#[test]
fn recover_question_without_replacing_math() {
    let chars = |s: &str| s.chars().collect::<Vec<_>>();
    assert_eq!(
        native_question(&chars("값은?[3점]")).as_deref(),
        Some("값은? [3점]")
    );
    assert_eq!(native_question(&chars("x=값은?[3점]")), None);
    assert_eq!(
        repair_hangul(r"듣 실수 \(x\) 에 대하여", &chars("두실수x에대하여")).as_deref(),
        Some(r"두 실수 \(x\) 에 대하여")
    );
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

#[cfg(windows)]
#[test]
fn masks_unembedded_cjk() -> anyhow::Result<()> {
    use image::GenericImageView;
    use lopdf::{Document as Pdf, Object, Stream, dictionary};

    let Some(windows) = std::env::var_os("WINDIR") else {
        return Ok(());
    };
    let fonts = std::path::PathBuf::from(windows).join("Fonts");
    if !fonts.join("malgun.ttf").is_file() || !fonts.join("YuGothR.ttc").is_file() {
        return Ok(());
    }

    // Use non-embedded Type 0 fonts so the raster and mask must both resolve
    // the same fallback outlines for 한글 and 日本.
    let mut pdf = Pdf::with_version("1.7");
    let mut font = |name: &str, ordering: &str, encoding: &str| {
        let cid = pdf.add_object(dictionary! {
            "Type" => "Font", "Subtype" => "CIDFontType2", "BaseFont" => name,
            "CIDSystemInfo" => dictionary! {
                "Registry" => Object::string_literal("Adobe"),
                "Ordering" => Object::string_literal(ordering), "Supplement" => 1,
            },
        });
        pdf.add_object(dictionary! {
            "Type" => "Font", "Subtype" => "Type0", "BaseFont" => name,
            "Encoding" => encoding, "DescendantFonts" => vec![Object::Reference(cid)],
        })
    };
    let kr = font("MalgunGothic", "Korea1", "UniKS-UCS2-H");
    let jp = font("YuGothic-Regular", "Japan1", "UniJIS-UCS2-H");
    let draw = pdf.add_object(Stream::new(
        dictionary! {},
        b"BT /Kr 32 Tf 20 88 Td <D55CAE00> Tj ET\n\
          BT /Jp 32 Tf 20 24 Td <65E5672C> Tj ET\n\
          BT /Kr 20 Tf 3 Tr 110 110 Td <D55C> Tj ET\n\
          113 111 5 5 re f\n\
          120 70 10 10 re f\n"
            .to_vec(),
    ));
    let tree = pdf.new_object_id();
    let id = pdf.add_object(dictionary! {
        "Type" => "Page", "Parent" => tree, "Contents" => draw,
        "Resources" => dictionary! { "Font" => dictionary! { "Kr" => kr, "Jp" => jp } },
        "MediaBox" => vec![0.into(), 0.into(), 150.into(), 150.into()],
    });
    pdf.set_object(
        tree,
        dictionary! {
            "Type" => "Pages", "Kids" => vec![Object::Reference(id)], "Count" => 1,
        },
    );
    let root = pdf.add_object(dictionary! { "Type" => "Catalog", "Pages" => tree });
    pdf.trailer.set("Root", root);
    let dir = tempfile::tempdir()?;
    let path = dir.path().join("cjk.pdf");
    pdf.save(&path)?;
    let source = crate::Source::open(&path)?;
    let mut image = source.render(1, 144)?;
    let page = &source.pdf().unwrap().pages()[0];
    let transform = crate::source::pixel_to_pdf(page, 144)?.inverse();
    let glyphs = Glyphs::read(page, transform, image.dimensions());
    let has_ink = |image: &RgbImage, y| {
        image
            .view(0, y, 200, 150)
            .pixels()
            .any(|(_, _, p)| p[0] < 128)
    };
    assert!(has_ink(&image, 0) && has_ink(&image, 150));
    assert_eq!(
        glyphs.visible.iter().map(|g| g.1).collect::<String>(),
        "한글日本"
    );
    assert!(image.get_pixel(230, 74)[0] < 128);
    glyphs.mask(&mut image);
    assert_eq!(image.get_pixel(230, 74)[0], 255);
    assert!(!has_ink(&image, 0) && !has_ink(&image, 150));
    assert!(image.get_pixel(250, 150)[0] < 128, "keep the vector square");
    Ok(())
}
