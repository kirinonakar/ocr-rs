//! Standalone positioned HTML. Export only recognized content, once. Each
//! line uses the same quadrilateral as the preview and the PDF text layer.
use crate::{Block, Control, Document, Line, Quad, Table, locale::tr, message};
use anyhow::Result;
use math_core::{LatexToMathML, MathCoreConfig, MathDisplay};
use std::io::Write;

fn escape(s: &str) -> String {
    s.chars()
        .filter(|c| !c.is_control() || matches!(c, '\n' | '\t'))
        .collect::<String>()
        .replace('&', "&amp;")
        .replace('<', "&lt;")
        .replace('>', "&gt;")
        .replace('"', "&quot;")
        .replace('\'', "&#39;")
}

const CSS: &str = r#"<style>
*{box-sizing:border-box}body{margin:0;background:#edf1f7;color:#162438;font-family:'Segoe UI','Malgun Gothic','Yu Gothic',sans-serif}
main{max-width:1450px;padding:12px 3vw;margin:auto}
article{container-type:inline-size;width:100%;position:relative;overflow:hidden;background:#fff;margin:15px 0;box-shadow:0 2px 10px #111b301a}
article>*{position:absolute;margin:0;line-height:1;padding:0;font-size:inherit}
h1,h2{font-weight:700}header,footer,aside{color:#44546a}
svg.line{position:absolute;display:block;overflow:visible;white-space:pre;user-select:text;fill:currentColor}
text::selection{background:#2779f754}table{border-spacing:0;border-collapse:collapse;table-layout:fixed}
th,td{position:relative;border:1px solid #566071;padding:0}th{font-weight:600}
.equation{display:flex;align-items:center;justify-content:center;color:#101620}
math{font-family:'Cambria Math','STIX Two Math',math}
@media print{body,main,article{padding:0;margin:0;box-shadow:none;background:#fff}article+article{break-before:page}}
</style>"#;

pub(super) fn write(doc: &Document, out: &mut impl Write, control: &Control) -> Result<()> {
    let title = escape(&doc.source.file_name().unwrap_or_default().to_string_lossy());
    let lang = tr("ko", "en");
    write!(
        out,
        r#"<!doctype html><html lang="{lang}"><head><meta charset="utf-8"><meta name="viewport" content="width=device-width, initial-scale=1"><meta http-equiv="Content-Security-Policy" content="default-src 'none';style-src 'unsafe-inline'"><title>{title} · ocr-rs</title>{CSS}</head><body><main>"#
    )?;
    let math = LatexToMathML::new(MathCoreConfig::default(), vec![]).ok();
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
            let pos = placement(block.quad, frame);
            if let Some(table) = &block.table {
                write_table(block, table, &pos, out)?;
                continue;
            }
            if block.is_formula()
                && let Some(converter) = &math
                && let Some(formula) = mathml(converter, &block.text)
            {
                let mut lines = 1.1;
                if block.text.contains("frac") {
                    lines = 2.4;
                }
                if block.text.contains("begin{") {
                    lines = 1.4 * (block.text.matches("\\\\").count() + 1) as f32;
                }
                let font = block.quad.dimensions().1 / lines / w as f32 * 100.;
                writeln!(
                    out,
                    r#"<div class="equation" style="{pos};font-size:{font:.5}cqw">{formula}</div>"#
                )?;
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
            for span in &block.lines {
                write_line(span, block.quad, out)?;
            }
            writeln!(out, "</{tag}>")?;
        }
        writeln!(out, "</article>")?;
    }
    out.write_all(b"</main></body></html>")?;
    Ok(())
}

fn mathml(converter: &LatexToMathML, s: &str) -> Option<String> {
    if !crate::document::suitable_math(s) {
        return None;
    }
    let result = converter
        .convert_with_local_state(s, MathDisplay::Block)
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

fn write_line(line: &Line, parent: Quad, out: &mut impl Write) -> Result<()> {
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
    let value = escape(&line.text);
    write!(
        out,
        r#"<svg xmlns="http://www.w3.org/2000/svg" class="line" style="{pos}" viewBox="0 0 {w:.3} {h:.3}" preserveAspectRatio="none">"#
    )?;
    if height > width * 1.7 && line.text.chars().count() > 1 {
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

fn write_table(block: &Block, grid: &Table, pos: &str, out: &mut impl Write) -> Result<()> {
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
            let tag = if row == 0 { "th" } else { "td" };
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
                write_line(line, cell, out)?;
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
