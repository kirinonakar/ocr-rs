//! Parse OCR math before Markdown can consume escapes and underscores.
use regex::Regex;
use std::sync::LazyLock;

#[derive(Debug, PartialEq)]
pub enum Run<'a> {
    Text(&'a str),
    Math(&'a str),
}

/// Render simple translated measurements and citations as Unicode before
/// wrapping the paragraph. Leave complex TeX to the math renderer.
pub(crate) fn translated_inline(text: &str) -> String {
    static TOKEN: LazyLock<Regex> = LazyLock::new(|| {
        Regex::new(r"\\{1,2}\((.*?)\\{1,2}\)|\$([^$\n]+)\$|\^\{([0-9]+(?:\s*[–,−-]\s*[0-9]+)*)\}|(?i:<sup>([0-9]+)</sup>)").unwrap()
    });
    static EXP: LazyLock<Regex> =
        LazyLock::new(|| Regex::new(r"\^(?:\{([-+]?[0-9]+)\}|([0-9]))").unwrap());
    static UNIT: LazyLock<Regex> =
        LazyLock::new(|| Regex::new(r"\\(?:mathrm|text)\{([a-zA-Zµμ]+)\}").unwrap());
    let raised = |s: &str| -> String {
        s.chars()
            .map(|c| match c {
                '0'..='9' => {
                    ['⁰', '¹', '²', '³', '⁴', '⁵', '⁶', '⁷', '⁸', '⁹'][c as usize - '0' as usize]
                }
                '-' | '−' | '–' => '⁻',
                '+' => '⁺',
                _ => c,
            })
            .collect()
    };
    TOKEN
        .replace_all(text, |caps: &regex::Captures<'_>| {
            if let Some(n) = caps.get(3).or_else(|| caps.get(4)) {
                return raised(n.as_str());
            }
            let tex = caps.get(1).or_else(|| caps.get(2)).unwrap().as_str();
            if caps.get(2).is_some() && !tex.contains(['\\', '^']) {
                return caps[0].to_owned();
            }
            let normalized = tex.replace(r"\\", r"\");
            let simple = UNIT
                .replace_all(&normalized, "$1")
                .replace(r"\times", "×")
                .replace(r"\,", " ")
                .replace('~', " ");
            let simple = EXP.replace_all(&simple, |e: &regex::Captures<'_>| {
                raised(e.get(1).or_else(|| e.get(2)).unwrap().as_str())
            });
            if simple.contains(['\\', '{', '}', '^', '_'])
                || !tex.contains(|c: char| c.is_ascii_digit())
            {
                return caps[0].to_owned();
            }
            simple.split_whitespace().collect::<Vec<_>>().join(" ")
        })
        .into_owned()
}

#[test]
fn translated_measurements_and_citations() {
    assert_eq!(
        translated_inline(
            r"동료들은^{19} \\( 0.7 \times 0.7 \times 0.7 \\, mm^3 \\)과 \( 3 \, cm \)"
        ),
        "동료들은¹⁹ 0.7 × 0.7 × 0.7 mm³과 3 cm"
    );
    assert_eq!(
        translated_inline(r"$3\,\mathrm{mm}^{2}$ <sup>47</sup>"),
        "3 mm² ⁴⁷"
    );
    assert_eq!(translated_inline("$20 to $30"), "$20 to $30");
    assert_eq!(translated_inline(r"\(\frac{1}{2}\)"), r"\(\frac{1}{2}\)");
}

pub fn runs(s: &str, formula: bool) -> Vec<Run<'_>> {
    static MATH: LazyLock<Regex> = LazyLock::new(|| {
        Regex::new(r"(?s)\\\((.*?)\\\)|\\\[(.*?)\\\]|\$\$(.*?)\$\$|\$([^$\n]+)\$").unwrap()
    });
    let mut out = Vec::new();
    let mut cursor = 0;
    for capture in MATH.captures_iter(s) {
        let m = capture.get(0).unwrap();
        if cursor < m.start() {
            out.push(Run::Text(&s[cursor..m.start()]));
        }
        let body = capture.iter().skip(1).flatten().next().unwrap().as_str();
        split_tex(body, &mut out);
        cursor = m.end();
    }
    if cursor == 0 && formula {
        split_tex(s, &mut out);
    } else if cursor < s.len() {
        out.push(Run::Text(&s[cursor..]));
    }
    out
}

fn split_tex<'a>(s: &'a str, out: &mut Vec<Run<'a>>) {
    static CJK: LazyLock<Regex> = LazyLock::new(|| {
        Regex::new(r"\\(?:text|mathrm|textrm|textnormal)\s*\{([^{}]*[가-힣ぁ-ヿ一-龥][^{}]*)\}")
            .unwrap()
    });
    if s.contains("\\begin{") {
        out.push(Run::Math(s.trim()));
        return;
    }
    let mut start = 0;
    for cap in CJK.captures_iter(s) {
        let token = cap.get(0).unwrap();
        let prefix = s[..token.start()].replace(r"\{", "").replace(r"\}", "");
        if prefix.matches('{').count() != prefix.matches('}').count() {
            continue;
        }
        let math = s[start..token.start()].trim_matches([' ', '~']);
        if !math.is_empty() && math != r"\," {
            out.push(Run::Math(math));
        }
        out.push(Run::Text(cap.get(1).unwrap().as_str()));
        start = token.end();
    }
    let rest = s[start..].trim_matches([' ', '~', '\n']);
    if !rest.is_empty() && rest != r"\," {
        out.push(Run::Math(rest));
    }
}

pub fn decode(s: &str) -> String {
    s.replace("&lt;", "<")
        .replace("&gt;", ">")
        .replace("&amp;", "&")
}

/// Split CJK arrays into locally shaped rows for the native math renderer,
/// which only has math glyphs. Leave ordinary TeX matrices intact.
pub fn native_rows(s: &str) -> Vec<String> {
    if !s.contains("\\begin{")
        || !s
            .chars()
            .any(|c| matches!(c,'가'..='힣'|'一'..='龥'|'ぁ'..='ヿ'))
    {
        return vec![decode(s)];
    }
    static ENV: LazyLock<Regex> = LazyLock::new(|| {
        Regex::new(r"\\begin\{array\}\s*\{[lcr |]+\}|\\begin\{aligned\}|\\end\{(?:array|aligned)\}|\\right\.").unwrap()
    });
    let body = ENV.replace_all(s, "").replace(r"\left\{", r"\{");
    body.split(r"\\")
        .map(|row| decode(row).replace('&', " "))
        .filter(|r| !r.trim().is_empty())
        .collect()
}

pub fn native_runs(s: &str, formula: bool) -> Vec<Run<'_>> {
    let mut result = Vec::new();
    for part in runs(s, formula) {
        if let Run::Math(tex) = part {
            let mut start = 0;
            for (i, c) in tex.char_indices() {
                if matches!(c,'一'..='龥'|'ぁ'..='ヿ'|'가'..='힣') {
                    if i > start {
                        result.push(Run::Math(&tex[start..i]));
                    }
                    start = i + c.len_utf8();
                    result.push(Run::Text(&tex[i..start]));
                }
            }
            if start < tex.len() {
                result.push(Run::Math(&tex[start..]));
            }
        } else {
            result.push(part);
        }
    }
    result
}

pub fn markdown(s: &str) -> String {
    let mut out = String::new();
    for part in runs(s, false) {
        match part {
            Run::Text(t) => out.push_str(&crate::inline::markdown(t)),
            Run::Math(t) => {
                out.push('$');
                out.push_str(&decode(t));
                out.push('$');
            }
        }
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn mixed_equations() {
        let input = r"함수 \( f(x) \) 에서 \[ \frac{1}{2}\text{ 값은?} \]";
        assert_eq!(markdown(input), r"함수 $f(x)$ 에서 $\frac{1}{2}$ 값은?");
        assert_eq!(runs(input, false).len(), 5);
    }
}
