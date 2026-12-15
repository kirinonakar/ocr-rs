//! Inline superscript and subscript markup from recognized text.
//!
//! The model marks scripts with HTML-like `<sup>`/`<sub>` tags. Escaping the
//! text for HTML would show the tags, and stripping them would lose the
//! script, so every output shares this one parser and then renders the pieces
//! in its own way.

use regex::Regex;
use std::sync::LazyLock;
use unicode_width::UnicodeWidthChar;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Piece<'a> {
    Text(&'a str),
    Sup(&'a str),
    Sub(&'a str),
}

impl<'a> Piece<'a> {
    pub fn text(self) -> &'a str {
        match self {
            Self::Text(t) | Self::Sup(t) | Self::Sub(t) => t,
        }
    }
}

/// Tags arrive raw or HTML-escaped depending on how the model quoted the line.
/// Both spellings mean the same subscript or superscript.
static TAG: LazyLock<Regex> = LazyLock::new(|| {
    Regex::new(r"(?i)<(/?)(sup|sub)\s*>|&lt;(/?)(sup|sub)\s*&gt;").unwrap()
});

/// Split a line into plain text and script runs. Stray or unclosed tags are
/// dropped instead of leaking into the output, and empty runs are omitted.
pub fn pieces(s: &str) -> Vec<Piece<'_>> {
    let mut out = Vec::new();
    let mut plain = 0;
    let mut content = 0;
    let mut open = None::<bool>;
    for tag in TAG.captures_iter(s) {
        let m = tag.get(0).unwrap();
        let closing = tag.get(1).is_some_and(|g| !g.is_empty())
            || tag.get(3).is_some_and(|g| !g.is_empty());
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
    out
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
