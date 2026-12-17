//! Local rendering for Markdown and TeX. No browser, script execution or
//! network image fetching is involved.
use super::{components::*, preferences::Palette, results::result_body};
use gpui::{Div, FontStyle, FontWeight, HighlightStyle, StyledText, div, prelude::*, px, rgb, svg};
use latex_rust::{MathFont, MathStyle, SvgOptions, layout, parse, render_svg_with_metrics};
use ocr_rs::Block;
use pulldown_cmark::{Event, Options, Parser, Tag, TagEnd};
use std::{cell::RefCell, collections::HashMap, ops::Range, sync::Arc};

#[derive(Clone)]
pub struct Formula {
    svg: Arc<[u8]>,
    pub w: f32,
    pub h: f32,
}

type Cache = HashMap<(String, bool), Option<Formula>>;
thread_local! {
    static FONT:Option<MathFont>=MathFont::stix_two_math().ok();
    static CACHE:RefCell<Cache>=RefCell::new(Cache::default());
}

impl Formula {
    pub fn render(tex: &str, display: bool) -> Option<Self> {
        let tex = tex.trim();
        if !ocr_rs::suitable_math(tex) {
            return None;
        }
        CACHE.with_borrow_mut(|cache| {
            let key = (tex.to_owned(), display);
            if let Some(item) = cache.get(&key) {
                return item.clone();
            }
            let result = std::panic::catch_unwind(|| {
                FONT.with(|font| {
                    let font = font.as_ref()?;
                    let ast = parse(tex).ok()?;
                    let tree = layout(
                        &ast,
                        font,
                        if display {
                            MathStyle::Display
                        } else {
                            MathStyle::Text
                        },
                    )
                    .ok()?;
                    let data = render_svg_with_metrics(&tree, font, &SvgOptions::new()).ok()?;
                    let w = f32::from_bits(data.width_pt.to_ieee32_bits());
                    let h = f32::from_bits(data.height_pt.to_ieee32_bits());
                    if w <= 0. || h <= 0. || !w.is_finite() || !h.is_finite() {
                        return None;
                    }
                    Some(Self {
                        svg: Arc::from(data.svg.into_bytes()),
                        w,
                        h,
                    })
                })
            })
            .ok()
            .flatten();
            if cache.len() >= 128 {
                cache.clear();
            }
            cache.insert(key, result.clone());
            result
        })
    }

    pub fn fit(&self, width: f32, height: f32, color: u32) -> Div {
        let scale = (width / self.w).min(height / self.h);
        row().justify_center().w(px(width)).h(px(height)).child(
            svg()
                .data(&self.svg)
                .text_color(rgb(color))
                .w(px((self.w * scale).max(1.)))
                .h(px((self.h * scale).max(1.))),
        )
    }
}

pub fn equation(tex: &str, width: f32, pal: Palette, display: bool) -> Div {
    let rows = ocr_rs::math::native_rows(tex);
    if rows.len() > 1 {
        return col()
            .w_full()
            .children(rows.iter().map(|t| equation(t, width, pal, true)));
    }
    let tex = rows.first().map_or(tex, |s| s.as_str());
    let runs = ocr_rs::math::native_runs(tex, true);
    if runs.iter().any(|r| matches!(r, ocr_rs::math::Run::Text(_))) {
        return row()
            .flex_wrap()
            .gap(px(3.))
            .children(runs.into_iter().map(|part| match part {
                ocr_rs::math::Run::Text(t) => label(t.replace('~', " "), 15., pal.ink),
                ocr_rs::math::Run::Math(t) => equation(t, width, pal, false),
            }));
    }
    if let Some(math) = Formula::render(tex, display) {
        let factor = if display { 1.92 } else { 1.36 };
        let w = (math.w * factor).min(width.max(10.));
        let h = (w * math.h / math.w).max(6.);
        let body = math.fit(w, h, pal.ink);
        if display {
            return row().w_full().py(px(11.)).justify_center().child(body);
        }
        return body;
    }
    label(tex, 14., pal.formula)
        .bg(rgb(pal.formula_bg))
        .p(px(4.))
}

#[derive(Default)]
struct Runs {
    text: String,
    spans: Vec<(Range<usize>, HighlightStyle)>,
    bold: bool,
    italic: bool,
    link: bool,
    strike: bool,
    script: Option<bool>,
}
impl Runs {
    fn add(&mut self, text: &str, code: bool, pal: Palette) {
        if text.is_empty() {
            return;
        }
        let start = self.text.len();
        self.text.push_str(text);
        if code || self.bold || self.italic || self.link || self.strike {
            self.spans.push((
                start..self.text.len(),
                HighlightStyle {
                    font_weight: self.bold.then_some(FontWeight::BOLD),
                    font_style: self.italic.then_some(FontStyle::Italic),
                    background_color: code.then(|| rgb(pal.backdrop).into()),
                    color: self.link.then(|| rgb(pal.accent).into()),
                    strikethrough: self.strike.then(Default::default),
                    ..Default::default()
                },
            ));
        }
    }
    fn take(&mut self, pal: Palette, heading: usize, code: bool, quote: bool) -> Option<Div> {
        if self.text.is_empty() {
            return None;
        }
        let text = StyledText::new(std::mem::take(&mut self.text))
            .with_highlights(std::mem::take(&mut self.spans));
        let base = match heading {
            1 => 24.,
            2 => 20.,
            3.. => 17.,
            _ => 15.,
        };
        // A highlight cannot change the size, so a script gets its own box.
        let size = if self.script.is_some() {
            base * 0.68
        } else {
            base
        };
        let shift = match self.script {
            Some(true) => -base * 0.34,
            Some(false) => base * 0.14,
            None => 0.,
        };
        Some(
            div()
                .text_size(px(size))
                .line_height(px(size * 1.62))
                .text_color(rgb(pal.ink))
                .min_w(px(0.))
                .when(shift != 0., |d| d.relative().top(px(shift)))
                .when(heading > 0, |d| d.font_weight(FontWeight::BOLD))
                .when(code, |d| d.bg(rgb(pal.pale)).p(px(9.)).rounded(px(6.)))
                .when(quote, |d| {
                    d.pl(px(12.))
                        .border_l(px(3.))
                        .border_color(rgb(pal.art))
                        .text_color(rgb(pal.muted))
                })
                .child(text),
        )
    }
}

/// Script level of an inline `<sup>`/`<sub>` tag, `None` for other markup.
fn script(tag: &str) -> Option<Option<bool>> {
    let name = tag
        .trim()
        .trim_start_matches('<')
        .trim_end_matches('>')
        .trim();
    let (closing, name) = match name.strip_prefix('/') {
        Some(rest) => (true, rest.trim()),
        None => (false, name),
    };
    let sup = name.eq_ignore_ascii_case("sup");
    if !sup && !name.eq_ignore_ascii_case("sub") {
        return None;
    }
    Some(if closing { None } else { Some(sup) })
}

/// Inline scripts for text the markdown parser never sees, usually a line that
/// math split apart.
pub(super) fn scripted(text: &str, pal: Palette) -> Div {
    const SIZE: f32 = 15.;
    let pieces = ocr_rs::inline::pieces(text);
    if matches!(pieces.as_slice(), [] | [ocr_rs::inline::Piece::Text(_)]) {
        return label(text, SIZE, pal.ink).line_height(px(SIZE * 1.67));
    }
    row()
        .flex_wrap()
        .gap(px(1.))
        .children(pieces.into_iter().map(|piece| {
            match piece {
                ocr_rs::inline::Piece::Ruby(base, reading) => col()
                    .items_center()
                    .flex_none()
                    // Move the annotation stack up by half the reading height.
                    // Its base now shares the center of the plain text line.
                    .relative()
                    .top(px(-SIZE * 0.32))
                    .child(label(reading, SIZE * 0.56, pal.ink).line_height(px(SIZE * 0.64)))
                    .child(label(base, SIZE, pal.ink).line_height(px(SIZE * 1.03))),
                ocr_rs::inline::Piece::Text(t) => {
                    label(t, SIZE, pal.ink).line_height(px(SIZE * 1.67))
                }
                ocr_rs::inline::Piece::Sup(t) => label(t, SIZE * 0.68, pal.ink)
                    .relative()
                    .top(px(-SIZE * 0.34)),
                ocr_rs::inline::Piece::Sub(t) => label(t, SIZE * 0.68, pal.ink)
                    .relative()
                    .top(px(SIZE * 0.14)),
            }
        }))
}

/// Keep header levels, line breaks, emphasis, inline code and math. Tables
/// are rendered from the original cells, including escaped pipes in labels.
pub fn markdown(block: &Block, pal: Palette, width: f32) -> Div {
    if ocr_rs::inline::has_ruby(&block.text) && !block.is_formula() && block.table.is_none() {
        return col()
            .w_full()
            .children(block.text.lines().map(|line| scripted(line, pal)));
    }
    if block.kind == "vertical_text" {
        return label(ocr_rs::inline::plain(&block.text), 16., pal.ink).line_height(px(26.));
    }
    if !block.is_formula()
        && block.table.is_none()
        && (block.markdown.contains("\\(")
            || block.markdown.contains("\\[")
            || block.markdown.contains('$'))
    {
        return col()
            .w_full()
            .gap(px(6.))
            .children(block.markdown.lines().map(|line| {
                row().flex_wrap().gap(px(3.)).w_full().children(
                    ocr_rs::math::runs(line, false)
                        .into_iter()
                        .map(|part| match part {
                            ocr_rs::math::Run::Text(t) => scripted(&t.replace('~', " "), pal),
                            ocr_rs::math::Run::Math(t) => equation(t, width, pal, false),
                        }),
                )
            }));
    }
    if block.is_formula() {
        return equation(&block.text, width, pal, true);
    }
    if matches!(block.kind.as_str(), "table" | "chart") && block.text.contains('\t') {
        return result_body(pal, block);
    }
    let mut elements = Vec::<Div>::new();
    let mut row_items = Vec::<Div>::new();
    let mut runs = Runs::default();
    let (mut heading, mut code, mut quote) = (0, false, false);
    let mut ordered = None;
    let options = Options::ENABLE_MATH | Options::ENABLE_STRIKETHROUGH | Options::ENABLE_TASKLISTS;
    macro_rules! flush_text {
        () => {
            if let Some(d) = runs.take(pal, heading, code, quote) {
                row_items.push(d);
            }
        };
    }
    macro_rules! flush_row {
        () => {{
            flush_text!();
            if row_items.len() == 1 {
                elements.push(row_items.pop().unwrap());
            } else if !row_items.is_empty() {
                elements.push(
                    row()
                        .w_full()
                        .flex_wrap()
                        .gap(px(2.))
                        .children(std::mem::take(&mut row_items)),
                );
            }
        }};
    }
    let markup = block
        .markdown
        .replace("\\(", "$")
        .replace("\\)", "$")
        .replace("\\[", "$$")
        .replace("\\]", "$$");
    for event in Parser::new_ext(&markup, options) {
        match event {
            Event::Start(Tag::Heading { level, .. }) => heading = level as usize,
            Event::Start(Tag::Strong) => runs.bold = true,
            Event::Start(Tag::Emphasis) => runs.italic = true,
            Event::Start(Tag::Link { .. }) => runs.link = true,
            Event::Start(Tag::Strikethrough) => runs.strike = true,
            Event::Start(Tag::BlockQuote(_)) => quote = true,
            Event::Start(Tag::CodeBlock(_)) => code = true,
            Event::Start(Tag::List(index)) => ordered = index,
            Event::Start(Tag::Item) => {
                if let Some(i) = &mut ordered {
                    runs.add(&format!("{i}.  "), false, pal);
                    *i += 1;
                } else {
                    runs.add("•  ", false, pal);
                }
            }
            Event::End(TagEnd::Heading(_)) => {
                flush_row!();
                heading = 0;
            }
            Event::End(TagEnd::Paragraph | TagEnd::Item) => {
                flush_row!();
                runs.script = None;
            }
            Event::End(TagEnd::CodeBlock) => {
                flush_row!();
                code = false;
            }
            Event::End(TagEnd::BlockQuote(_)) => {
                flush_row!();
                quote = false;
            }
            Event::End(TagEnd::Strong) => runs.bold = false,
            Event::End(TagEnd::Emphasis) => runs.italic = false,
            Event::End(TagEnd::Strikethrough) => runs.strike = false,
            Event::End(TagEnd::Link) => runs.link = false,
            Event::InlineHtml(s) => match script(&s) {
                Some(level) => {
                    flush_text!();
                    runs.script = level;
                }
                None => runs.add(&s, false, pal),
            },
            Event::Text(s) | Event::Html(s) => runs.add(&s, false, pal),
            Event::Code(s) => runs.add(&s, true, pal),
            Event::SoftBreak | Event::HardBreak => flush_row!(),
            Event::Rule => {
                flush_row!();
                elements.push(div().w_full().h(px(1.)).bg(rgb(pal.divider)));
            }
            Event::InlineMath(s) => {
                flush_text!();
                row_items.push(equation(&s, width, pal, false));
            }
            Event::DisplayMath(s) => {
                flush_row!();
                elements.push(equation(&s, width, pal, true));
            }
            Event::TaskListMarker(done) => runs.add(if done { "☑ " } else { "☐ " }, false, pal),
            _ => {}
        }
    }
    flush_row!();
    col().gap(px(3.)).w_full().children(elements)
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn renders_fraction_and_exponents_as_paths() {
        for expr in [
            r"\frac{1}{2}",
            r"\mathrm{E}=\mathrm{mc}^{2}",
            r"\int_0^1 x^2 dx",
        ] {
            let f = Formula::render(expr, true).unwrap();
            assert!(f.w > 0. && f.h > 0.);
            assert!(std::str::from_utf8(&f.svg).unwrap().contains("<path"));
        }
        assert!(Formula::render(r"\href{test}{x}", true).is_none());
    }
}

#[test]
#[ignore = "set OCR_RS_SAMPLE_JSON to an OCR export"]
fn validate_document_math() {
    let source = std::fs::read(std::env::var_os("OCR_RS_SAMPLE_JSON").unwrap()).unwrap();
    let data: serde_json::Value = serde_json::from_slice(&source).unwrap();
    let converter = math_core::LatexToMathML::new(Default::default(), vec![]).unwrap();
    let mut count = 0;
    let mut failed = 0;
    for page in data["pages"].as_array().unwrap() {
        for block in page["blocks"].as_array().unwrap() {
            let formula = matches!(
                block["kind"].as_str(),
                Some("display_formula" | "inline_formula")
            );
            for line in block["lines"].as_array().unwrap() {
                for part in ocr_rs::math::runs(line["text"].as_str().unwrap(), formula) {
                    if let ocr_rs::math::Run::Math(tex) = part {
                        count += 1;
                        let svg = ocr_rs::math::native_rows(tex).iter().all(|r| {
                            ocr_rs::math::native_runs(r, true)
                                .iter()
                                .all(|piece| match piece {
                                    ocr_rs::math::Run::Math(t) => {
                                        Formula::render(t, true).is_some()
                                    }
                                    _ => true,
                                })
                        });
                        let html = converter
                            .convert_with_local_state(
                                &ocr_rs::math::decode(tex),
                                math_core::MathDisplay::Block,
                            )
                            .is_ok();
                        if !svg || !html {
                            eprintln!("{} svg={svg} html={html}: {tex}", page["number"]);
                            failed += 1;
                        }
                    }
                }
            }
        }
    }
    eprintln!("{failed}/{count} failed");
    assert_eq!(failed, 0);
}
