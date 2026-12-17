//! Standalone positioned HTML. Export only recognized content, once. Each
//! line uses the same quadrilateral as the preview and the PDF text layer.
use crate::{Block, Control, Document, Line, Quad, Table, locale::tr, message};
use anyhow::Result;
use base64::{Engine as _, engine::general_purpose::STANDARD};
use math_core::{LatexToMathML, MathCoreConfig, MathDisplay};
use sha2::{Digest, Sha256};
use std::io::Write;

// Fit MathML after the browser has selected its actual math and CJK fonts.
// The CSP authorizes only this fixed, data-independent script.
const FIT: &str = r#"document.fonts.ready.then(()=>{for(const e of document.querySelectorAll('.equation>span')){const p=e.parentElement;const k=Math.min(1,p.clientWidth/Math.max(1,e.scrollWidth),p.clientHeight/Math.max(1,e.scrollHeight));e.style.transform='scale('+k+')'}for(const m of document.querySelectorAll('.merged')){let f=parseFloat(m.style.fontSize)||16;for(let i=0;i<80&&(m.scrollHeight>m.clientHeight+1||m.scrollWidth>m.clientWidth+1);i++){f*=0.95;m.style.fontSize=f+'px'}}})"#;

/// Minimum characters per line for merged (translated) vertical text.
const MERGED_COLUMNS: f32 = 4.;

fn escape(s: &str) -> String {
    crate::inline::escape(s)
}

const CSS: &str = r#"<style>
*{box-sizing:border-box}body{margin:0;background:#edf1f7;color:#162438;font-family:'Segoe UI','Malgun Gothic','Yu Gothic',sans-serif}
main{max-width:1450px;padding:12px 3vw;margin:auto}
article{container-type:inline-size;width:100%;position:relative;overflow:hidden;background:#fff;margin:15px 0;box-shadow:0 2px 10px #111b301a}
article>*{position:absolute;margin:0;line-height:1;padding:0;font-size:inherit}
h1,h2,h3,h4,h5,h6{font-weight:700}header,footer,aside{color:#44546a}
svg.line{position:absolute;display:block;overflow:visible;white-space:pre;user-select:text;fill:currentColor}
text::selection{background:#2779f754}table{border-spacing:0;border-collapse:collapse;table-layout:fixed}
th,td{position:relative;border:1px solid #566071;padding:0}th{font-weight:600}
th>svg.line,td>svg.line{background:white}
.equation{display:flex;align-items:center;justify-content:center;color:#101620}
math{font-family:'Cambria Math','STIX Two Math',math}
@media print{body,main,article{padding:0;margin:0;box-shadow:none;background:#fff}article+article{break-before:page}}
</style>"#;

pub(super) fn write(doc: &Document, out: &mut impl Write, control: &Control) -> Result<()> {
    let options = crate::Assets::config_dir()
        .map(|dir| crate::output_options::OutputOptions::read(&dir))
        .unwrap_or_default();
    // CSS escapes keep names from breaking the quoted declaration or style tag.
    let family = options
        .family()
        .chars()
        .map(|c| {
            if c.is_alphanumeric() || matches!(c, ' ' | '-' | '_') {
                c.to_string()
            } else {
                format!("\\{:x} ", c as u32)
            }
        })
        .collect::<String>();
    let css = CSS.replace("'Segoe UI'", &format!("'{family}','Segoe UI'"));
    let title = escape(&doc.source.file_name().unwrap_or_default().to_string_lossy());
    let lang = tr("ko", "en");
    let digest = STANDARD.encode(Sha256::digest(FIT.as_bytes()));
    let mut fit = false;
    write!(
        out,
        r#"<!doctype html><html lang="{lang}"><head><meta charset="utf-8"><meta name="viewport" content="width=device-width, initial-scale=1"><meta http-equiv="Content-Security-Policy" content="default-src 'none';style-src 'unsafe-inline';script-src 'sha256-{digest}'"><title>{title} · ocr-rs</title>{css}</head><body><main>"#
    )?;
    let math = LatexToMathML::new(MathCoreConfig::default(), vec![]).ok();
    // Translated text is horizontal, so vertical page columns are reflowed.
    let translated = doc.translated.is_some();
    for page in &doc.pages {
        control.check()?;
        control.status(message!(
            "HTML 저장 중 · {}쪽",
            "Saving HTML · Page {}",
            page.number
        ));
        let (w, h) = (page.width, page.height);
        let frame = Quad::rect(0., 0., w as f32, h as f32);
        writeln!(
            out,
            r#"<article data-page="{}" style="aspect-ratio:{w}/{h}">"#,
            page.number
        )?;
        for block in &page.blocks {
            if !block.quad.valid() {
                continue;
            }
            let merged = translated.then(|| merged_text(block)).flatten();
            // Merged vertical text is horizontal, so a narrow column block is
            // widened until several characters fit on one line.
            let quad = match &merged {
                Some(_) => widened(block, frame),
                None => block.quad,
            };
            let pos = placement(quad, frame);
            fit |= block.is_formula()
                || block.lines.iter().any(|l| {
                    crate::inline::has_ruby(&l.text)
                        || l.text.contains("\\(")
                        || l.text.contains("\\[")
                        || l.text.contains('$')
                });
            // Merged text may still need a smaller size after real fonts load.
            fit |= merged.is_some();
            if let Some(table) = &block.table {
                write_table(block, table, &pos, math.as_ref(), !translated, out)?;
                continue;
            }
            let tag = block.html_tag();
            write!(
                out,
                r#"<{tag} class="{}" style="{pos}">"#,
                escape(&block.kind)
            )?;
            for bar in &block.bars {
                write!(
                    out,
                    r#"<span aria-hidden="true" style="position:absolute;{};background:#{:06x}"></span>"#,
                    placement(bar.quad, block.quad),
                    bar.color
                )?;
            }
            if let Some(text) = merged {
                write_merged(&text, quad, out)?;
            } else {
                for span in &block.lines {
                    if !mixed(span, block.quad, block.is_formula(), math.as_ref(), out)? {
                        write_line(span, block.quad, !translated, out)?;
                    }
                }
            }
            writeln!(out, "</{tag}>")?;
        }
        writeln!(out, "</article>")?;
    }
    if fit {
        write!(out, "<script>{FIT}</script>")?;
    }
    out.write_all(b"</main></body></html>")?;
    Ok(())
}

fn mixed(
    line: &Line,
    parent: Quad,
    formula: bool,
    converter: Option<&LatexToMathML>,
    out: &mut impl Write,
) -> Result<bool> {
    use crate::math::{Run, runs};
    let runs = runs(&line.text, formula);
    if !runs.iter().any(|r| matches!(r, Run::Math(_))) {
        return Ok(false);
    }
    let mut content = String::new();
    for run in runs {
        match run {
            Run::Text(s) => content.push_str(&crate::inline::html(&s.replace('~', " "))),
            Run::Math(s) => content.push_str(
                &converter
                    .and_then(|m| mathml(m, s))
                    .unwrap_or_else(|| escape(s))
                    .replace("display=\"block\"", "display=\"inline\""),
            ),
        }
    }
    let pos = placement(line.quad, parent);
    let (w, h) = line.quad.dimensions();
    let units = if line.text.contains("frac") { 2.2 } else { 1.1 };
    write!(
        out,
        r#"<svg class="line" style="{pos}" viewBox="0 0 {w} {h}" preserveAspectRatio="none"><foreignObject width="100%" height="100%"><div xmlns="http://www.w3.org/1999/xhtml" class="equation" style="width:100%;height:100%;white-space:pre;font-size:{}px"><span style="flex:none;display:block;width:max-content;line-height:1.16">{content}</span></div></foreignObject></svg>"#,
        h / units
    )?;
    Ok(true)
}

fn mathml(converter: &LatexToMathML, s: &str) -> Option<String> {
    if !crate::document::suitable_math(s) {
        return None;
    }
    let result = converter
        .convert_with_local_state(&crate::math::decode(s), MathDisplay::Block)
        .ok()?
        .mathml;
    if result.contains("href=") || result.contains("<script") {
        return None;
    }
    Some(result)
}

/// Calculate percentages relative to the parent. No rounding to integral
/// pixels, so the text stays aligned at arbitrary browser zoom levels.
fn placement(q: Quad, parent: Quad) -> String {
    let [l, t, r, b] = q.bounds();
    let [x, y, x1, y1] = parent.bounds();
    let sx = 100. / (x1 - x).max(0.01);
    let sy = 100. / (y1 - y).max(0.01);
    format!(
        "left:{:.5}%;top:{:.5}%;width:{:.5}%;height:{:.5}%",
        (l - x) * sx,
        (t - y) * sy,
        (r - l) * sx,
        (b - t) * sy
    )
}

/// Vertical columns are merged into one passage when the text was translated,
/// because translated text is written horizontally.
fn merged_text(block: &Block) -> Option<String> {
    let vertical = |line: &Line| {
        let (w, h) = line.quad.dimensions();
        h > w * 1.7 && line.text.chars().count() > 1
    };
    let merged = block.kind == "vertical_text"
        || (block.kind != "chart" && block.lines.len() > 1 && block.lines.iter().all(vertical));
    if !merged {
        return None;
    }
    let text = block.text.trim();
    (!text.is_empty()).then(|| text.to_owned())
}

/// A vertical block has one narrow column per line, so a two-column block fits
/// only two horizontal characters per line. Widen it to at least a few columns
/// while staying inside the page.
fn widened(block: &Block, frame: Quad) -> Quad {
    let [left, top, right, bottom] = block.quad.bounds();
    let width = right - left;
    // Column width comes from the line boxes, so a resized box keeps its width.
    let column = block
        .lines
        .iter()
        .map(|line| line.quad.dimensions().0)
        .fold(0., f32::max);
    let wanted = (column * MERGED_COLUMNS).max(width);
    if wanted <= width + 0.5 {
        return block.quad;
    }
    let [frame_left, _, frame_right, _] = frame.bounds();
    let width = wanted.min(frame_right - frame_left);
    let center = (left + right) * 0.5;
    let left = (center - width * 0.5).clamp(frame_left, (frame_right - width).max(frame_left));
    Quad::rect(left, top, width, bottom - top)
}

/// Draw a translated passage as one wrapped horizontal paragraph filling the
/// block area, merging the former vertical columns into a single region.
fn write_merged(text: &str, quad: Quad, out: &mut impl Write) -> Result<()> {
    let text = text.trim();
    if text.is_empty() {
        return Ok(());
    }
    let [left, top, right, bottom] = quad.bounds();
    let (w, h) = (right - left, bottom - top);
    if w <= 0. || h <= 0. {
        return Ok(());
    }
    // Fit the wrapped text into the block; the browser script fine-tunes it
    // once the real fonts are available.
    let size = crate::inline::fit_size(text, w, h, 1.3);
    write!(
        out,
        r#"<svg xmlns="http://www.w3.org/2000/svg" class="line" style="left:0%;top:0%;width:100%;height:100%" viewBox="0 0 {w:.3} {h:.3}" preserveAspectRatio="none"><foreignObject width="100%" height="100%"><div xmlns="http://www.w3.org/1999/xhtml" class="merged" style="width:100%;height:100%;overflow:hidden;white-space:pre-wrap;overflow-wrap:anywhere;line-height:1.3;font-size:{size:.3}px">{}</div></foreignObject></svg>"#,
        escape(text)
    )?;
    writeln!(out)?;
    Ok(())
}

fn write_line(line: &Line, parent: Quad, vertical: bool, out: &mut impl Write) -> Result<()> {
    let quad = line.quad;
    if !quad.valid() || line.text.is_empty() {
        return Ok(());
    }
    let (width, height) = quad.dimensions();
    let [left, top, right, bottom] = quad.bounds();
    let (w, h) = (right - left, bottom - top);
    if w <= 0. || h <= 0. {
        return Ok(());
    }
    let pos = placement(quad, parent);
    if crate::inline::has_ruby(&line.text) {
        let upright = vertical && height > width * 1.7;
        let mode = if upright {
            "vertical-rl"
        } else {
            "horizontal-tb"
        };
        let size = if upright { width } else { height } * 0.62;
        let content = crate::inline::html(&line.text);
        writeln!(
            out,
            r#"<svg class="line" style="{pos}" viewBox="0 0 {w} {h}" preserveAspectRatio="none"><foreignObject width="100%" height="100%"><div xmlns="http://www.w3.org/1999/xhtml" class="equation" style="width:100%;height:100%;white-space:pre;font-size:{size}px"><span style="flex:none;writing-mode:{mode};line-height:1.55">{content}</span></div></foreignObject></svg>"#
        )?;
        return Ok(());
    }
    let value = crate::inline::svg(&line.text);
    write!(
        out,
        r#"<svg xmlns="http://www.w3.org/2000/svg" class="line" style="{pos}" viewBox="0 0 {w:.3} {h:.3}" preserveAspectRatio="none">"#
    )?;
    if vertical && height > width * 1.7 && line.text.chars().count() > 1 {
        write!(
            out,
            r#"<text x="{:.2}" y="0" style="writing-mode:vertical-rl" font-size="{width:.3}" textLength="{height:.3}" lengthAdjust="spacingAndGlyphs">{value}</text>"#,
            width * 0.5
        )?;
    } else {
        let [x, y] = quad.point(0., 0.84);
        let [x1, y1] = quad.point(1., 0.84);
        let [tx, ty] = quad.point(0.5, 0.);
        let [bx, by] = quad.point(0.5, 1.);
        write!(
            out,
            r#"<text transform="matrix({:.6} {:.6} {:.6} {:.6} {:.3} {:.3})" font-size="{height:.3}" textLength="{width:.3}" lengthAdjust="spacingAndGlyphs">{value}</text>"#,
            (x1 - x) / width,
            (y1 - y) / width,
            (bx - tx) / height,
            (by - ty) / height,
            x - left,
            y - top
        )?;
    }
    writeln!(out, "</svg>")?;
    Ok(())
}

fn write_table(
    block: &Block,
    grid: &Table,
    pos: &str,
    math: Option<&LatexToMathML>,
    vertical: bool,
    out: &mut impl Write,
) -> Result<()> {
    write!(out, r#"<table style="{pos}"><colgroup>"#)?;
    for col in grid.columns.windows(2) {
        write!(
            out,
            r#"<col style="width:{:.4}%">"#,
            (col[1] - col[0]) * 100.
        )?;
    }
    writeln!(out, "</colgroup><tbody>")?;
    let mut cells = grid.cells.iter().peekable();
    for (row, pair) in grid.rows.windows(2).enumerate() {
        write!(
            out,
            r#"<tr style="height:{:.4}%">"#,
            (pair[1] - pair[0]) * 100.
        )?;
        while let Some(c) = cells.next_if(|c| c.row == row) {
            let tag = if row == 0 && grid.cells.len() > 1 {
                "th"
            } else {
                "td"
            };
            write!(out, "<{tag}")?;
            if c.rowspan > 1 {
                write!(out, " rowspan=\"{}\"", c.rowspan)?;
            }
            if c.colspan > 1 {
                write!(out, " colspan=\"{}\"", c.colspan)?;
            }
            write!(out, ">")?;
            let cell = block.quad.map(grid.bounds(c));
            for line in block.lines.iter().skip(c.first_line).take(c.line_count) {
                if !mixed(line, cell, false, math, out)? {
                    write_line(line, cell, vertical, out)?;
                }
            }
            write!(out, "</{tag}>")?;
        }
        writeln!(out, "</tr>")?;
    }
    writeln!(out, "</tbody></table>")?;
    Ok(())
}

#[cfg(test)]
mod tests {
    #[test]
    fn escapes_untrusted_ocr() {
        assert_eq!(
            super::escape("<script>\"&'</script>"),
            "&lt;script&gt;&quot;&amp;&#39;&lt;/script&gt;"
        );
    }
}
