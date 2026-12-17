//! Inline superscript and subscript markup from recognized text.
//!
//! The model marks scripts with HTML-like `<sup>`/`<sub>` tags. Escaping the
//! text for HTML would show the tags, and stripping them would lose the
//! script, so every output shares this one parser and then renders the pieces
//! in its own way.

use regex::Regex;
use std::{borrow::Cow, sync::LazyLock};
use unicode_width::UnicodeWidthChar;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Piece<'a> {
    Text(&'a str),
    Sup(&'a str),
    Sub(&'a str),
    Ruby(&'a str, &'a str),
}

impl<'a> Piece<'a> {
    pub fn text(self) -> &'a str {
        match self {
            Self::Text(t) | Self::Sup(t) | Self::Sub(t) | Self::Ruby(t, _) => t,
        }
    }
}

/// Tags arrive raw or HTML-escaped depending on how the model quoted the line.
/// Both spellings mean the same subscript or superscript.
static TAG: LazyLock<Regex> =
    LazyLock::new(|| Regex::new(r"(?i)<(/?)(sup|sub)\s*>|&lt;(/?)(sup|sub)\s*&gt;").unwrap());

static RUBY: LazyLock<Regex> = LazyLock::new(|| {
    // The recognizer can return literal, Markdown-escaped or entity-encoded tags.
    let tag = |name: &str| format!(r"(?:\\?<|&lt;){name}\s*(?:>|&gt;)");
    let rp = format!(r"(?:{}[^<\n]*?{})?", tag("rp"), tag("/rp"));
    Regex::new(&format!(
        r"(?i){}(?:{})?([^<\n]+?)(?:{})?{rp}{}([^<\n]+?){}{rp}{}",
        tag("ruby"),
        tag("rb"),
        tag("/rb"),
        tag("rt"),
        tag("/rt"),
        tag("/ruby")
    ))
    .unwrap()
});

/// Readings belong to the source language. Keep the base and any unrelated
/// markup (notably superscripts, subscripts and math) intact.
pub fn without_ruby(text: &str) -> Cow<'_, str> {
    static RUBY: LazyLock<Regex> = LazyLock::new(|| {
        let tag = |name: &str| format!(r"(?:\\?<|&lt;){name}\s*(?:\\?>|&gt;)");
        // OCR can omit </rt>. Stop at </ruby> without swallowing the next base.
        Regex::new(&format!(
            "(?i){}[^<&]*?{}|{}",
            tag("(?:rt|rp|rtc)"),
            tag("/(?:rt|rp|rtc|ruby)"),
            tag("/?(?:ruby|rb|rt|rp|rtc)")
        ))
        .unwrap()
    });
    RUBY.replace_all(text, "")
}

pub(crate) fn clean_ruby(text: &mut String) {
    if let Cow::Owned(clean) = without_ruby(text) {
        *text = clean;
    }
}

// Clean the translated copy even for skipped labels.
// Line weights for reflow should reflect only the visible base characters.
pub(crate) fn clean_block_ruby(block: &mut crate::Block) {
    clean_ruby(&mut block.text);
    clean_ruby(&mut block.markdown);
    for line in &mut block.lines {
        clean_ruby(&mut line.text);
    }
}

pub fn has_ruby(s: &str) -> bool {
    RUBY.is_match(s)
}

/// Place readings above horizontal text or to the right of vertical text.
/// The annotation shares its base's advance, so following text stays aligned.
pub fn ruby_lines(line: &crate::Line, vertical: bool) -> Option<Vec<crate::Line>> {
    use crate::Quad;
    if !has_ruby(&line.text) {
        return None;
    }
    let pieces = pieces(&line.text);
    let total = pieces
        .iter()
        .map(|p| p.text().chars().count())
        .sum::<usize>() as f32;
    let mut out = Vec::new();
    let mut pos = 0.;
    for piece in pieces {
        let size = piece.text().chars().count() as f32 / total;
        let mut emit = |text: &str, reading: bool| {
            // OCR boxes describe the main glyphs. Keep their center fixed
            // when readings are shown or hidden.
            let quad = match (vertical, reading) {
                (true, false) => Quad::rect(0., pos, 1., size),
                (true, true) => Quad::rect(1., pos, 0.48, size),
                (false, false) => Quad::rect(pos, 0.12, size, 0.76),
                (false, true) => Quad::rect(pos, -0.26, size, 0.38),
            };
            out.push(crate::Line {
                text: text.into(),
                quad: line.quad.map(quad),
                estimated: true,
            });
        };
        emit(piece.text(), false);
        if let Piece::Ruby(_, reading) = piece {
            emit(reading, true);
        }
        pos += size;
    }
    Some(out)
}

/// Split a line into plain text, scripts and ruby runs.
pub fn pieces(s: &str) -> Vec<Piece<'_>> {
    let mut out = Vec::new();
    let mut start = 0;
    for caps in RUBY.captures_iter(s) {
        let whole = caps.get(0).unwrap();
        scripts(&s[start..whole.start()], &mut out);
        out.push(Piece::Ruby(
            caps.get(1).unwrap().as_str(),
            caps.get(2).unwrap().as_str(),
        ));
        start = whole.end();
    }
    scripts(&s[start..], &mut out);
    out
}

fn scripts<'a>(s: &'a str, out: &mut Vec<Piece<'a>>) {
    let mut plain = 0;
    let mut content = 0;
    let mut open = None::<bool>;
    for tag in TAG.captures_iter(s) {
        let m = tag.get(0).unwrap();
        let closing =
            tag.get(1).is_some_and(|g| !g.is_empty()) || tag.get(3).is_some_and(|g| !g.is_empty());
        let sup = tag
            .get(2)
            .or_else(|| tag.get(4))
            .is_some_and(|g| g.as_str().eq_ignore_ascii_case("sup"));
        match open {
            None => {
                if plain < m.start() {
                    out.push(Piece::Text(&s[plain..m.start()]));
                }
                plain = m.end();
                if !closing {
                    open = Some(sup);
                    content = m.end();
                }
            }
            Some(is_sup) => {
                if closing {
                    if content < m.start() {
                        out.push(if is_sup {
                            Piece::Sup(&s[content..m.start()])
                        } else {
                            Piece::Sub(&s[content..m.start()])
                        });
                    }
                    open = None;
                    plain = m.end();
                }
            }
        }
    }
    if plain < s.len() {
        out.push(match open {
            Some(true) => Piece::Sup(&s[content..]),
            Some(false) => Piece::Sub(&s[content..]),
            None => Piece::Text(&s[plain..]),
        });
    }
}

/// Escape text for HTML without losing script tags.
pub fn escape(s: &str) -> String {
    s.chars()
        .filter(|c| !c.is_control() || matches!(c, '\n' | '\t'))
        .collect::<String>()
        .replace('&', "&amp;")
        .replace('<', "&lt;")
        .replace('>', "&gt;")
        .replace('"', "&quot;")
        .replace('\'', "&#39;")
}

/// HTML text content with real `<sup>`/`<sub>` elements.
pub fn html(s: &str) -> String {
    pieces(s)
        .into_iter()
        .map(|piece| match piece {
            Piece::Ruby(base, reading) => {
                format!("<ruby>{}<rt>{}</rt></ruby>", escape(base), escape(reading))
            }
            Piece::Text(t) => escape(t),
            Piece::Sup(t) => format!("<sup>{}</sup>", escape(t)),
            Piece::Sub(t) => format!("<sub>{}</sub>", escape(t)),
        })
        .collect()
}

/// Markdown text content. Inline HTML is allowed, so the tags stay as tags.
pub fn markdown(s: &str) -> String {
    pieces(s)
        .into_iter()
        .map(|piece| match piece {
            Piece::Ruby(base, reading) => {
                format!("<ruby>{}<rt>{}</rt></ruby>", escape(base), escape(reading))
            }
            Piece::Text(t) => t.to_owned(),
            Piece::Sup(t) => format!("<sup>{t}</sup>"),
            Piece::Sub(t) => format!("<sub>{t}</sub>"),
        })
        .collect()
}

/// SVG text content. Shifting a `tspan` keeps the stretched width of the
/// parent `<text>` and needs no HTML inside the graphic.
pub fn svg(s: &str) -> String {
    pieces(s)
        .into_iter()
        .map(|piece| match piece {
            Piece::Text(t) => escape(t),
            Piece::Ruby(base, _) => escape(base),
            Piece::Sup(t) => format!(
                r#"<tspan dy="-0.38em" font-size="0.72em">{}</tspan>"#,
                escape(t)
            ),
            Piece::Sub(t) => format!(
                r#"<tspan dy="0.22em" font-size="0.72em">{}</tspan>"#,
                escape(t)
            ),
        })
        .collect()
}

/// Characters only, for plain text and text layers.
pub fn plain(s: &str) -> String {
    pieces(s).into_iter().map(Piece::text).collect()
}

/// Approximate advance of one character in em. Wide glyphs are full width and
/// narrow glyphs are given a little extra room over proportional fonts.
fn em_width(c: char) -> f32 {
    if c.is_whitespace() {
        return 0.32;
    }
    if c.is_control() {
        return 0.;
    }
    match c.width() {
        Some(2) => 1.0,
        _ => 0.56,
    }
}

/// Largest font size whose wrapped text stays inside the box. The width is
/// reduced to leave room for word wrapping and whole lines are counted, so the
/// estimate errs on the side of fitting instead of clipping.
pub fn fit_size(text: &str, width: f32, height: f32, line_height: f32) -> f32 {
    if width <= 0. || height <= 0. {
        return 0.;
    }
    let runs: Vec<f32> = text
        .split('\n')
        .map(|line| line.chars().map(em_width).sum())
        .collect();
    if runs.iter().all(|w| *w <= 0.) || line_height <= 0. {
        return height.min(width).max(1.);
    }
    let capacity = width * 0.92;
    let mut size = height.min(width).max(1.);
    for _ in 0..80 {
        let per_line = (capacity / size).max(0.01);
        let lines: f32 = runs.iter().map(|w| (w / per_line).ceil().max(1.)).sum();
        if lines * line_height * size <= height + 0.01 {
            break;
        }
        size *= 0.94;
    }
    size.min(height).max(1.)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn ruby_preserves_readings_and_plain_base() {
        let sample = r"ちょっと\<ruby>寄\<rt>よ\</rt>\</ruby>り<ruby>道<rt>みち</rt></ruby>してるだけ・・・・・・";
        assert_eq!(plain(sample), "ちょっと寄り道してるだけ・・・・・・");
        assert_eq!(html(sample), markdown(sample));
        assert!(html(sample).contains("<ruby>寄<rt>よ</rt></ruby>"));
        assert_eq!(
            pieces("&lt;ruby&gt;道&lt;rt&gt;みち&lt;/rt&gt;&lt;/ruby&gt;"),
            [Piece::Ruby("道", "みち")]
        );
        assert_eq!(
            pieces("<ruby><rb>寄</rb><rp>(</rp><rt>よ</rt><rp>)</rp></ruby>"),
            [Piece::Ruby("寄", "よ")]
        );
    }

    #[test]
    fn ruby_stays_with_base_in_both_orientations() {
        let line = crate::Line {
            text: "<ruby>道<rt>みち</rt></ruby>へ".into(),
            quad: crate::Quad::rect(0., 0., 100., 100.),
            estimated: false,
        };
        let horizontal = ruby_lines(&line, false).unwrap();
        assert_eq!(horizontal[1].text, "みち");
        assert_eq!(horizontal[0].quad.point(0.5, 0.5)[1], 50.);
        assert_eq!(horizontal[2].quad.point(0.5, 0.5)[1], 50.);
        assert!(horizontal[1].quad.bounds()[3] <= horizontal[0].quad.bounds()[1] + 0.001);
        assert_eq!(horizontal[2].quad.bounds()[0], 50.);
        let vertical = ruby_lines(&line, true).unwrap();
        assert_eq!(vertical[0].quad.point(0.5, 0.5)[0], 50.);
        assert_eq!(vertical[1].quad.bounds()[0], 100.);
        assert_eq!(vertical[2].quad.bounds()[1], 50.);
    }

    #[test]
    fn fitted_size_stays_inside_the_box() {
        let text = "Korean 문장과 Japanese テキスト ".repeat(6);
        let (w, h) = (220., 130.);
        let size = fit_size(&text, w, h, 1.3);
        assert!(size > 1. && size <= h);
        let total: f32 = text.chars().map(em_width).sum();
        let lines = (total / (w * 0.92 / size)).ceil();
        assert!(lines * 1.3 * size <= h + 0.01);
        let blank = fit_size("   ", w, h, 1.3);
        assert!(blank > 1. && blank <= h);
    }

    #[test]
    fn splits_raw_and_escaped_tags() {
        assert_eq!(
            pieces("H<sub>2</sub>O and x&lt;sup&gt;2&lt;/sup&gt;"),
            vec![
                Piece::Text("H"),
                Piece::Sub("2"),
                Piece::Text("O and x"),
                Piece::Sup("2"),
            ]
        );
        assert_eq!(pieces("보통 문장"), vec![Piece::Text("보통 문장")]);
    }

    #[test]
    fn drops_stray_tags() {
        assert_eq!(pieces("</sup>값<sub>"), vec![Piece::Text("값")]);
    }

    #[test]
    fn renders_each_target() {
        assert_eq!(html("x<sup>2</sup> & 1"), "x<sup>2</sup> &amp; 1");
        assert_eq!(plain("<sub>n</sub>"), "n");
        assert_eq!(markdown("&lt;sub&gt;n&lt;/sub&gt;"), "<sub>n</sub>");
        assert!(svg("x<sup>2</sup>").contains("<tspan"));
        assert!(html("<script>x</script>").contains("&lt;script&gt;"));
    }
}
