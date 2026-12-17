use crate::{Line, Quad};
use regex::Regex;
use std::sync::LazyLock;

/// VL 1.8 returns four normalized corner pairs following each line of text.
pub(super) fn spots(raw: &str, bounds: Quad) -> Vec<Line> {
    static GROUP: LazyLock<Regex> =
        LazyLock::new(|| Regex::new(r"(?:<\|LOC_[0-9]{1,4}\|>\s*){8}").unwrap());
    static VALUE: LazyLock<Regex> = LazyLock::new(|| Regex::new(r"[0-9]+").unwrap());
    let mut lines = Vec::new();
    let mut start = 0;
    for group in GROUP.find_iter(raw) {
        let text = raw[start..group.start()]
            .replace("<|TEXT_START|>", "")
            .replace("<|TEXT_END|>", "")
            .replace("<|LOC_BEGIN|>", "")
            .replace("<|LOC_END|>", "");
        start = group.end();
        let text = text.trim();
        if text.is_empty() || text.contains("<|LOC_") {
            continue;
        }
        let mut numbers = VALUE
            .find_iter(group.as_str())
            .map(|m| m.as_str().parse::<f32>().unwrap().min(1000.) / 1000.);
        let unit = Quad(std::array::from_fn(|_| {
            [numbers.next().unwrap(), numbers.next().unwrap()]
        }));
        let quad = bounds.map(unit);
        if quad.valid() {
            lines.push(Line {
                text: text.to_owned(),
                quad,
                estimated: false,
            });
        }
    }
    lines
}

pub(super) fn estimate_lines(text: &str, bounds: Quad) -> Vec<Line> {
    let spans = text
        .lines()
        .filter(|s| !s.trim().is_empty())
        .collect::<Vec<_>>();
    let height = 1. / spans.len().max(1) as f32;
    spans
        .iter()
        .enumerate()
        .map(|(i, text)| Line {
            text: text.trim().to_string(),
            estimated: true,
            quad: bounds.map(Quad::rect(0., i as f32 * height, 1., height)),
        })
        .collect()
}

pub(super) fn join_spots(lines: &[Line]) -> String {
    let mut out = String::new();
    for (i, line) in lines.iter().enumerate() {
        if i > 0 {
            let [_, t, right, b] = lines[i - 1].quad.bounds();
            let [x, y, _, bottom] = line.quad.bounds();
            let height = (b - t).min(bottom - y);
            let same_row = b.min(bottom) - t.max(y) > height * 0.6 && x >= right - height * 0.25;
            out.push(if same_row { ' ' } else { '\n' });
        }
        out.push_str(&line.text);
    }
    out
}

pub(super) fn looks_like_equation(text: &str) -> bool {
    let len = text.chars().count();
    (3..=120).contains(&len)
        && !text.contains("\\(")
        && !text.contains("\\[")
        && !text.chars().any(|c| matches!(c,'가'..='힣'|'ぁ'..='ヿ'))
        && text.contains(['=', '≈', '∑', '∫', '≠', '≤', '≥'])
        && !text.contains(['\n', ':', '。', '?', '&'])
        && !text.contains("==")
        && text
            .split_whitespace()
            .all(|part| part.chars().filter(|c| c.is_alphabetic()).count() < 12)
}

pub(super) fn needs_spacing(lines: &[Line], kind: &str) -> bool {
    lines.iter().any(|span| {
        let letters = span
            .text
            .chars()
            .filter(|c| ('가'..='힣').contains(c))
            .count();
        !span.text.contains(char::is_whitespace)
            && (letters >= 6 || (letters > 0 && kind.ends_with("_title") && letters >= 2))
    })
}

pub(super) fn restore_spacing(lines: &mut [Line], direct: &str) {
    let mut wanted = direct.chars().filter(|c| !c.is_whitespace());
    let observed = lines
        .iter()
        .flat_map(|line| line.text.chars())
        .filter(|c| !c.is_whitespace());
    if !observed.eq(&mut wanted) {
        return;
    }
    let mut input = direct.chars();
    for line in lines {
        let mut text = String::new();
        for _ in line.text.chars().filter(|c| !c.is_whitespace()) {
            let mut spaced = false;
            for ch in input.by_ref() {
                if ch.is_whitespace() {
                    spaced = true;
                    continue;
                }
                if spaced && !text.is_empty() {
                    text.push(' ');
                }
                text.push(ch);
                break;
            }
        }
        if text.split_whitespace().count() > line.text.split_whitespace().count() {
            line.text = text;
        }
    }
}

pub(super) fn formula(raw: &str) -> String {
    let s = raw.trim();
    for (left, right) in [("\\[", "\\]"), ("\\(", "\\)"), ("$$", "$$"), ("$", "$")] {
        if let Some(mid) = s.strip_prefix(left).and_then(|s| s.strip_suffix(right)) {
            return mid.trim().to_string();
        }
    }
    s.to_string()
}

pub(super) struct Grid {
    pub text: String,
    pub markdown: String,
    pub lines: Vec<Line>,
    pub table: Option<crate::Table>,
}

struct Cell<'a> {
    tag: &'a str,
    value: &'a str,
}

pub(super) fn spot_rows(labels: &[Line]) -> Vec<Vec<&Line>> {
    if labels.is_empty() {
        return Vec::new();
    }
    // Project onto the normal of the text baseline so a tilted row
    // remains one row even across a large inter-column gap.
    let [a, b, ..] = labels[0].quad.0;
    let angle = (b[1] - a[1]).atan2(b[0] - a[0]);
    let (sin, cos) = angle.sin_cos();
    let project = |l: &Line| {
        let [x, y] = l.quad.point(0.5, 0.5);
        [x * cos + y * sin, y * cos - x * sin]
    };
    let mut rows = Vec::<Vec<&Line>>::new();
    let mut data = labels.iter().collect::<Vec<_>>();
    data.sort_by(|a, b| project(a)[1].total_cmp(&project(b)[1]));
    for l in data {
        if let Some(row) = rows.last_mut()
            && project(l)[1] - project(row[0])[1]
                < 0.5 * row[0].quad.dimensions().1.min(l.quad.dimensions().1)
        {
            row.push(l);
        } else {
            rows.push(vec![l]);
        }
    }
    for row in &mut rows {
        row.sort_by(|a, b| project(a)[0].total_cmp(&project(b)[0]));
    }
    rows
}

// If many physical rows were flattened into a few cells, replacing each
// cell with a single box is misleading even when its text is correct.
pub(super) fn collapsed_rows(labels: &[Line], table: &crate::Table, text: &str) -> Option<Grid> {
    let count = table.cells.iter().filter(|c| c.line_count > 0).count();
    if table.columns.len() < 3
        || labels.len() * 2 < count * 3
        || !super::geometry::same_paragraph(text, labels)
    {
        return None;
    }
    let rows = spot_rows(labels);
    if rows.len() * 2 < (table.rows.len() - 1) * 3
        || rows.iter().filter(|r| r.len() > 1).count() < 2
    {
        return None;
    }
    let text = rows
        .iter()
        .map(|r| {
            r.iter()
                .map(|l| l.text.as_str())
                .collect::<Vec<_>>()
                .join("\t")
        })
        .collect::<Vec<_>>()
        .join("\n");
    let lines = rows.into_iter().flatten().cloned().collect();
    Some(Grid {
        markdown: text.replace('\n', "  \n"),
        text,
        lines,
        table: None,
    })
}

// For unstructured output only, retain the older recovery of a missing
// price list. Structured tables use the layout matcher below.
fn unstructured_list(
    labels: &[Line],
    rows: &[Vec<&Line>],
    bounds: Quad,
    text: &str,
) -> Option<Grid> {
    let compact = |s: &str| s.split_whitespace().collect::<String>();
    let (header, rows) = rows.split_first()?;
    // Sorting by baseline must not move a preamble into the item rows.
    if !header.iter().any(|line| std::ptr::eq(*line, &labels[0])) {
        return None;
    }
    let (name, middle, end) = match header.as_slice() {
        [a, b, c] => (a.text.as_str(), b.text.clone(), c.text.as_str()),
        [a, b, c, d] => (
            a.text.as_str(),
            format!("{} {}", b.text, c.text),
            d.text.as_str(),
        ),
        _ => return None,
    };
    if [name, &middle, end]
        .iter()
        .any(|s| !s.chars().any(char::is_alphabetic) || s.contains(['|', '<', '\n', '\t']))
    {
        return None;
    }
    let heading = |name: &str, middle: &str, end: &str| {
        let mut parts = middle.split_whitespace();
        let first = parts.next().unwrap_or_default();
        let second = parts.next().unwrap_or_default();
        if parts.next().is_some() {
            format!("{name}|{middle}||{end}")
        } else {
            format!("{name}|{first}|{second}|{end}")
        }
    };
    let mut items = 0;
    let mut missing = false;
    let mut source = heading(name, &middle, end);
    for row in rows {
        let mut cells = [""; 4];
        match row.as_slice() {
            [a, b, c, d] if verified_amount(&b.text, &c.text, &d.text) => {
                items += 1;
                missing |= text.matches(&b.text).count() < 2 && b.text == d.text;
                cells = [&a.text, &b.text, &c.text, &d.text];
            }
            [a, b, c] => {
                cells[0] = &a.text;
                cells[1] = &b.text;
                cells[3] = &c.text;
            }
            [a, b] => {
                cells[0] = &a.text;
                cells[3] = &b.text;
            }
            [a] => cells[0] = &a.text,
            _ => return None,
        }
        if cells.iter().any(|s| s.contains(['|', '\n', '<'])) {
            return None;
        }
        source.push('\n');
        let won;
        if compact(cells[0]) == "합계"
            && let Some(amount) = cells[3].strip_prefix('W')
            && money(amount).is_some()
        {
            won = format!("₩{amount}");
            cells[3] = &won;
        }
        source.push_str(&cells.join("|"));
    }
    if items < 2 || !missing {
        return None;
    }
    grid(&source, bounds, true)
}

// Compare amounts as fixed-point integers. A trailing group of three
// digits is treated as grouping, one or two digits as the fractional part.
fn money(s: &str) -> Option<u64> {
    static AMOUNT: LazyLock<Regex> = LazyLock::new(|| {
        Regex::new(r"^([0-9]+|[0-9]{1,3}(?:[,. ][0-9]{3})+)(?:[.,]([0-9]{1,2}))?$").unwrap()
    });
    let groups = AMOUNT.captures(s)?;
    let whole = groups[1].replace([',', '.', ' '], "").parse::<u64>().ok()?;
    let fraction = groups.get(2).map_or("", |m| m.as_str());
    let cents = match fraction.len() {
        0 => 0,
        1 => fraction.parse::<u64>().ok()? * 10,
        _ => fraction.parse::<u64>().ok()?,
    };
    whole.checked_mul(100)?.checked_add(cents)
}

fn verified_amount(price: &str, qty: &str, total: &str) -> bool {
    let (Some(price), Ok(count), Some(amount)) = (money(price), qty.parse::<u32>(), money(total))
    else {
        return false;
    };
    price > 0 && count > 0 && price.checked_mul(count.into()) == Some(amount)
}

// Compare only the boundaries. OCR may change punctuation or insert/drop
// a character after joining two runs. Never derive either value from it.
fn joined(cell: &str, left: &str, right: &str) -> bool {
    let key = |s: &str| {
        s.chars()
            .filter(|c| c.is_alphanumeric())
            .collect::<String>()
    };
    let (value, a, b) = (key(cell), key(left), key(right));
    if a.is_empty() || b.is_empty() {
        return false;
    }
    let Some(rest) = value.strip_prefix(&a) else {
        return false;
    };
    if rest == b {
        return true;
    }
    let (short, long) = if rest.len() < b.len() {
        (rest, b.as_str())
    } else {
        (b.as_str(), rest)
    };
    if short.chars().count() < 2 || long.chars().count() != short.chars().count() + 1 {
        return false;
    }
    let prefix = short
        .chars()
        .zip(long.chars())
        .take_while(|(x, y)| x == y)
        .count();
    short.chars().skip(prefix).eq(long.chars().skip(prefix + 1))
}

fn pair(s: &str) -> Option<(&str, &str)> {
    let mut words = s.split_whitespace();
    let parts = (words.next()?, words.next()?);
    words.next().is_none().then_some(parts)
}

// The same column must be split on several rows. Match the other cells
// first, then require a common whitespace gutter in the printed rows.
pub(super) fn recover_columns(labels: &[Line], bounds: Quad, text: &str) -> Option<Grid> {
    let top = bounds.bounds()[1];
    let labels = &labels[labels
        .iter()
        .take_while(|l| l.quad.point(0.5, 0.5)[1] < top)
        .count()..];
    let rows = spot_rows(labels);
    if !text.contains('\t') {
        return unstructured_list(labels, &rows, bounds, text);
    }
    if text.contains(['<', '|']) {
        return None;
    }
    let cells = text
        .lines()
        .map(|s| s.split('\t').collect::<Vec<_>>())
        .collect::<Vec<_>>();
    let width = cells.first()?.len();
    if width < 2 || cells.iter().any(|r| r.len() != width) {
        return None;
    }
    let same = |a: &str, b: &str| {
        a.chars()
            .filter(|c| !c.is_whitespace())
            .eq(b.chars().filter(|c| !c.is_whitespace()))
    };
    let [a, b, ..] = bounds.0;
    let project = |[x, y]: [f32; 2]| (x - a[0]) * (b[0] - a[0]) + (y - a[1]) * (b[1] - a[1]);
    let mut matches = Vec::new();
    for (i, (table, row)) in cells.iter().zip(&rows).enumerate() {
        if row.len() != width + 1 && row.len() != width {
            continue;
        }
        let mut values = row.iter().map(|l| l.text.as_str()).collect::<Vec<_>>();
        // A single spotted run may straddle the preceding boundary. A
        // matching first word anchors it to the previous table cell.
        let mut col = table
            .iter()
            .zip(&values)
            .take_while(|(t, v)| same(t, v))
            .count();
        if row.len() == width {
            if col + 1 >= width {
                continue;
            }
            let Some((head, tail)) = pair(values[col]) else {
                continue;
            };
            if !same(table[col], head) {
                continue;
            }
            values[col] = head;
            values.insert(col + 1, tail);
            col += 1;
        }
        if col >= width
            || values[col..=col + 1]
                .iter()
                .any(|v| v.contains(['<', '|', '\t', '\n']))
            || !table[col + 1..]
                .iter()
                .zip(&values[col + 2..])
                .all(|(t, v)| same(t, v))
            || !joined(table[col], values[col], values[col + 1])
        {
            continue;
        }
        let right = col + row.len() - width;
        let l = project(row[right - 1].quad.point(1., 0.5));
        let r = project(row[right].quad.point(0., 0.5));
        if l >= r {
            continue;
        }
        matches.push((i, col, l, r, values[col], values[col + 1]));
    }
    let &(first, col, mut left, mut right, ..) = matches.first()?;
    if matches.len() < 2 || first > 1 {
        return None;
    }
    for (offset, &(i, c, l, r, ..)) in matches.iter().enumerate() {
        if c != col || i != first + offset {
            return None;
        }
        left = left.max(l);
        right = right.min(r);
    }
    if left >= right {
        return None;
    }
    let end = first + matches.len();
    if rows.get(end).is_some_and(|r| r.len() >= width)
        && cells
            .get(end)
            .is_some_and(|r| r.iter().all(|v| !v.is_empty()))
    {
        // Don't silently realign a conflicting body row as a footer.
        return None;
    }
    let mut tail = rows[end..]
        .iter()
        .flatten()
        .map(|l| l.text.as_str())
        .collect::<Vec<_>>();
    let mut raw = String::new();
    for (i, mut row) in cells.into_iter().enumerate() {
        if i < first {
            // A heading may group a different pair than the body. Split
            // only an unambiguous pair, otherwise keep the original span.
            let candidates = row
                .iter()
                .enumerate()
                .filter_map(|(j, v)| pair(v).map(|p| (j, p)))
                .collect::<Vec<_>>();
            if rows[0].len() == width + 1
                && same(
                    &row.concat(),
                    &rows[0].iter().map(|l| l.text.as_str()).collect::<String>(),
                )
            {
                row = rows[0].iter().map(|l| l.text.as_str()).collect();
            } else if let [(j, (one, two))] = candidates.as_slice()
                && j.abs_diff(col) <= 1
                && rows[0].len() == width
                && same(row[*j], &rows[0][*j].text)
            {
                row[*j] = one;
                row.insert(*j + 1, two);
            } else {
                row.insert(col + 1, "");
            }
        } else if i < end {
            let (_, _, _, _, one, two) = matches[i - first];
            row[col] = one;
            row.insert(col + 1, two);
        } else {
            // A merged trailing cell is stored at the start of its span.
            // Align it to the far edge only when the printed run is there.
            if col > 0
                && row[col].is_empty()
                && let Some(run) = rows.get(i).and_then(|r| r.last())
                && project(run.quad.point(0.5, 0.5)) > right
                && row[col - 1].starts_with(run.text.as_str())
            {
                row.swap(col - 1, col);
            }
            row.insert(col, "");
        }
        for value in row {
            if value.is_empty() {
                raw.push_str("<ecel>");
                continue;
            }
            raw.push_str("<fcel>");
            if i >= end {
                raw.push_str(&separate_totals(value, &mut tail));
            } else {
                raw.push_str(value);
            }
        }
        raw.push_str("<nl>");
    }
    grid(&raw, bounds, true)
}

// Only insert separators when every printed digit and comma agrees.
fn separate_totals(value: &str, spots: &mut Vec<&str>) -> String {
    let mut rest = value;
    for (i, spot) in spots.iter().enumerate() {
        let Some(next) = rest.strip_prefix(spot) else {
            break;
        };
        if next.is_empty() {
            return spots.drain(..=i).collect::<Vec<_>>().join(" ");
        }
        rest = next;
    }
    value.to_owned()
}

// Retain printed units when chart reconstruction drops them or invents
// an axis. Require one left label and one right value on each measured row.
pub(super) fn chart_values(labels: &[Line], bounds: Quad, text: &str) -> Option<Grid> {
    static VALUE: LazyLock<Regex> = LazyLock::new(|| {
        Regex::new(r"^([0-9]+(?:,[0-9]{3})*(?:\.[0-9]+)?) *([가-힣]+(?: +[가-힣]+)*)$").unwrap()
    });
    if labels.len() < 4
        || !labels.len().is_multiple_of(2)
        || text.lines().count() > labels.len() / 2
    {
        return None;
    }
    let mut rows = text.contains('\t').then(|| text.lines());
    let mut unit = None;
    let mut source = Vec::new();
    let mut lost = 0;
    for [a, b] in labels.as_chunks::<2>().0 {
        let [x, y] = a.quad.point(0.5, 0.5);
        let [u, v] = b.quad.point(0.5, 0.5);
        if x >= u
            || (y - v).abs() > a.quad.dimensions().1 * 0.5
            || a.text.contains(['|', '<', '\n', '\t'])
        {
            return None;
        }
        let (_, [number, suffix]) = VALUE.captures(&b.text)?.extract();
        if unit
            .replace(suffix)
            .is_some_and(|previous| previous != suffix)
        {
            return None;
        }
        // A structured chart may contain more series or different values.
        // Only restore missing units when the row labels and numbers agree.
        if let Some(rows) = &mut rows {
            let (label, value) = rows.next()?.split_once('\t')?;
            if label != a.text || (value != number && value != b.text) {
                return None;
            }
        }
        lost += usize::from(!text.contains(&b.text));
        source.push(format!("{}|{}", a.text, b.text));
    }
    if lost < 2 {
        return None;
    }
    grid(&source.join("\n"), bounds, false)
}

fn escape_html(text: &str) -> String {
    crate::inline::html(text)
}

fn escape_md(text: &str) -> String {
    escape_html(text).replace('|', "\\|").replace('\n', "<br>")
}

/// Convert OTSL to GFM for ordinary tables and safe HTML for spanning cells.
/// Plain pipe-separated chart output is handled by the same formatter.
pub(super) fn grid(raw: &str, bounds: Quad, table: bool) -> Option<Grid> {
    static CELL_TAG: LazyLock<Regex> = LazyLock::new(|| Regex::new(r"<[felux]cel>").unwrap());
    let mut rows = Vec::<Vec<Cell>>::new();
    if raw.contains("<fcel>") || raw.contains("<ecel>") {
        for row in raw.split("<nl>") {
            let mut cells = Vec::new();
            let mut tags = CELL_TAG.find_iter(row).peekable();
            while let Some(tag) = tags.next() {
                let end = tags.peek().map_or(row.len(), |next| next.start());
                cells.push(Cell {
                    tag: tag.as_str(),
                    value: row[tag.end()..end].trim(),
                });
            }
            if !cells.is_empty() {
                rows.push(cells);
            }
        }
    } else {
        for row in raw.lines().filter(|r| !r.trim().is_empty()) {
            if !row.contains('|') {
                return None;
            }
            let cells = row
                .trim()
                .trim_matches('|')
                .split('|')
                .map(|s| Cell {
                    tag: "<fcel>",
                    value: s.trim(),
                })
                .collect::<Vec<_>>();
            if cells
                .iter()
                .all(|c| c.value.trim_matches(['-', ':', ' ']).is_empty())
            {
                continue;
            }
            rows.push(cells);
        }
    }
    let width = rows.iter().map(Vec::len).max()?;
    let height = rows.len();
    if width == 0 || width * height > 65536 {
        return None;
    }
    let merged = rows
        .iter()
        .flatten()
        .any(|c| matches!(c.tag, "<lcel>" | "<ucel>" | "<xcel>"));
    let mut markup = String::new();
    let mut values = Vec::new();
    let mut lines = Vec::new();
    let mut cells = Vec::new();
    if merged {
        markup.push_str("<table>\n");
    }
    for (r, row) in rows.iter().enumerate() {
        if merged {
            markup.push_str("<tr>");
        } else {
            markup.push('|');
        }
        values.push(row.iter().map(|c| c.value).collect::<Vec<_>>().join("\t"));
        for (col, cell) in row.iter().enumerate() {
            if !matches!(cell.tag, "<fcel>" | "<ecel>") {
                continue;
            }
            let colspan = 1 + row[col + 1..]
                .iter()
                .take_while(|c| matches!(c.tag, "<lcel>" | "<xcel>"))
                .count();
            let rowspan = 1 + rows[r + 1..]
                .iter()
                .take_while(|row| {
                    row.get(col)
                        .is_some_and(|c| matches!(c.tag, "<ucel>" | "<xcel>"))
                })
                .count();
            if merged {
                let mut attrs = String::new();
                if colspan > 1 {
                    attrs.push_str(&format!(" colspan=\"{colspan}\""));
                }
                if rowspan > 1 {
                    attrs.push_str(&format!(" rowspan=\"{rowspan}\""));
                }
                markup.push_str(&format!("<td{attrs}>{}</td>", escape_html(cell.value)));
            } else {
                markup.push_str(&format!(" {} |", escape_md(cell.value)));
            }
            let first_line = lines.len();
            if !cell.value.is_empty() && table {
                let fw = width as f32;
                let fh = height as f32;
                let area = bounds.map(Quad::rect(
                    (col as f32 + 0.06) / fw,
                    (r as f32 + 0.15) / fh,
                    (colspan as f32 - 0.12) / fw,
                    (rowspan as f32 - 0.3) / fh,
                ));
                lines.extend(estimate_lines(cell.value, area));
            }
            if table {
                cells.push(crate::Cell {
                    row: r,
                    column: col,
                    rowspan,
                    colspan,
                    first_line,
                    line_count: lines.len() - first_line,
                });
            }
        }
        if merged {
            markup.push_str("</tr>\n");
        } else {
            markup.push_str(&"  |".repeat(width - row.len()));
            markup.push('\n');
            if r == 0 {
                markup.push_str(&format!("|{}\n", " --- |".repeat(width)));
            }
        }
    }
    if merged {
        markup.push_str("</table>");
    }
    let divisions = |n: usize| (0..=n).map(|i| i as f32 / n as f32).collect();
    let table = table.then(|| crate::Table {
        source_lines: Vec::new(),
        columns: divisions(width),
        rows: divisions(height),
        cells,
    });
    Some(Grid {
        text: values.join("\n"),
        markdown: markup.trim_end().to_string(),
        lines,
        table,
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    const BOUNDS: Quad = Quad([[10., 10.], [210., 10.], [210., 110.], [10., 110.]]);
    #[test]
    fn collapsed_cells_use_physical_lines_in_reading_order() {
        let labels = grid("Alpha|100\nBeta|200\nGamma|300\nDelta|400", BOUNDS, true)
            .unwrap()
            .lines;
        let combined = grid("Alpha Beta|100 200\nGamma Delta|300 400", BOUNDS, true).unwrap();
        let table = combined.table.unwrap();
        let restored = collapsed_rows(&labels, &table, &combined.text).unwrap();
        assert_eq!(
            restored.text,
            "Alpha\t100\nBeta\t200\nGamma\t300\nDelta\t400"
        );
        assert_eq!(restored.lines[5].quad, labels[5].quad);
        assert!(collapsed_rows(&labels, &table, "unrelated table with other values").is_none());
    }

    #[test]
    fn split_interior_columns_without_headings_or_numeric_content() {
        let mut labels = grid(
            "West|Oak|Blue|Open|North\nEast|Ash|Red|Closed|South",
            BOUNDS,
            true,
        )
        .unwrap()
        .lines;
        let text = "West\tOakBlue\tOpen\tNorth\nEast\tAshRed\tClosed\tSouth";
        let result = recover_columns(&labels, BOUNDS, text).unwrap();
        assert_eq!(
            result.text,
            "West\tOak\tBlue\tOpen\tNorth\nEast\tAsh\tRed\tClosed\tSouth"
        );
        assert!(recover_columns(&labels, BOUNDS, &result.text).is_none());
        for l in &mut labels[6..=7] {
            for p in &mut l.quad.0 {
                p[0] += 10.;
            }
        }
        assert!(recover_columns(&labels, BOUNDS, text).is_none());
    }

    #[test]
    fn split_leading_fields_and_keep_right_aligned_summary() {
        let labels = grid("X|East|A\nY|North|B", BOUNDS, true).unwrap().lines;
        let result = recover_columns(&labels, BOUNDS, "XEast\tA\nYNorth\tB").unwrap();
        assert_eq!(result.text, "X\tEast\tA\nY\tNorth\tB");
        let labels = grid(
            "Name|From To|End\nX|red|cat|blue\nY|green|dog|white\nTotal|||XYZ",
            BOUNDS,
            true,
        )
        .unwrap()
        .lines;
        let result = recover_columns(
            &labels,
            BOUNDS,
            "Name\tFrom To\tEnd\nX\tred\tcatblue\nY\tgreen\tdogwhite\nSummary\tXYZ\t",
        )
        .unwrap();
        assert!(result.text.ends_with("Summary\t\t\tXYZ"));
    }

    #[test]
    fn tilted_numeric_columns_use_original_headings() {
        let bounds = Quad([[10., 60.], [210., 10.], [235., 110.], [35., 160.]]);
        let labels = grid(
            "Artikel|Preis Anzahl|Summe\nA|3,50|2|7,00\nB|10,00|3|30,00",
            bounds,
            true,
        )
        .unwrap()
        .lines;
        let text = "Artikel\tPreis Anzahl\tSumme\nA\t3,50\t2,700\nB\t10,00\t3,3000";
        let recovered = recover_columns(&labels, bounds, text).unwrap();
        assert_eq!(
            recovered.text,
            "Artikel\tPreis\tAnzahl\tSumme\nA\t3,50\t2\t7,00\nB\t10,00\t3\t30,00"
        );
        assert!(!verified_amount("1.00", "2", "200"));
        assert!(verified_amount("1,200.50", "2", "2,401.00"));
    }

    #[test]
    fn spotted_amounts_survive_dropped_and_duplicated_digits() {
        let labels = grid(
            "Item|Price Qty|Total\nA 1|3,750|2|7,500\nB 2|12,300 3||36,900",
            BOUNDS,
            true,
        )
        .unwrap()
        .lines;
        let text = "Item\tPrice Qty\tTotal\nA1\t3,750\t2,750\nB2\t12,300\t3,369,000";
        let result = recover_columns(&labels, BOUNDS, text).unwrap();
        assert_eq!(
            result.text,
            "Item\tPrice\tQty\tTotal\nA1\t3,750\t2\t7,500\nB2\t12,300\t3\t36,900"
        );
        assert!(recover_columns(&labels, BOUNDS, &text.replace("A1", "C1")).is_none());
        assert!(recover_columns(&labels, BOUNDS, &text.replace("3,750", "3,650")).is_none());
    }

    #[test]
    fn split_fused_cells_only_when_runs_agree() {
        let labels = grid(
            "풀멍|단가 수량|금액\nA|4,500|1|4,500\nB|4,500|1|4,500\nC|2,000 4||8,000",
            BOUNDS,
            true,
        )
        .unwrap()
        .lines;
        let text = "품명\t단가 수량\t금액\nA\t4,500\t1,4500\nB\t4,500\t1,4500\nC\t2,000\t4,8000";
        let result = recover_columns(&labels, BOUNDS, text).unwrap();
        assert_eq!(result.text.matches("4,500\t1\t4,500").count(), 2);
        assert!(result.text.ends_with("C\t2,000\t4\t8,000"));
        assert_eq!(result.table.unwrap().columns.len(), 5);
        assert!(recover_columns(&labels, BOUNDS, &text.replace("4,8000", "3,8000")).is_none());
        let mut wrong = labels;
        wrong.last_mut().unwrap().text = "7,000".into();
        // A matching printed value is authoritative, even without an arithmetic relationship.
        let result = recover_columns(&wrong, BOUNDS, &text.replace("4,8000", "4,7000")).unwrap();
        assert!(result.text.ends_with("C\t2,000\t4\t7,000"));

        let mut totals = vec!["17,000", "0", "17,000"];
        assert_eq!(
            separate_totals("17,000017,001", &mut totals),
            "17,000017,001"
        );
        assert_eq!(
            separate_totals("17,000017,000", &mut totals),
            "17,000 0 17,000"
        );
    }

    #[test]
    fn recover_prices_from_spotted_rows() {
        let labels = grid(
            "상품명|단가 수량|금액\nA|20,000|1|20,000\nB|18,000|1|18,000\n합계|W38,000",
            BOUNDS,
            true,
        )
        .unwrap()
        .lines;
        let recovered = recover_columns(&labels, BOUNDS, "20,000 1,000 20,000 18,000").unwrap();
        assert!(recovered.text.contains("B\t18,000\t1\t18,000"));
        assert!(recovered.text.contains("₩38,000"));
        assert!(recover_columns(&labels, BOUNDS, &recovered.text).is_none());
        let mut padded = estimate_lines("2024-02-01", Quad::rect(10., 3., 100., 8.));
        padded.extend_from_slice(&labels);
        assert_eq!(
            recover_columns(&padded, BOUNDS, "").unwrap().text,
            recovered.text
        );
        let mut prefixed = estimate_lines("주문번호 123", BOUNDS);
        prefixed.extend(labels);
        assert!(recover_columns(&prefixed, BOUNDS, "").is_none());
        let labels = grid(
            "상품명|단가 수량|금액\nA|red,blue|1|red,blue\nB|18,000|1|18,000",
            BOUNDS,
            true,
        )
        .unwrap()
        .lines;
        assert!(recover_columns(&labels, BOUNDS, "").is_none());
    }
    #[test]
    fn chart_recovery_requires_consistent_units_and_preserves_existing_series() {
        let labels = grid("A|12억 달러\nB|13억 달러", BOUNDS, true)
            .unwrap()
            .lines;
        assert_eq!(
            chart_values(&labels, BOUNDS, "kg").unwrap().text,
            "A\t12억 달러\nB\t13억 달러"
        );
        assert!(chart_values(&labels, BOUNDS, "A\t12\nB\t13").is_some());
        assert!(chart_values(&labels, BOUNDS, "A\t12\t2\nB\t13\t5").is_none());
        assert!(chart_values(&labels, BOUNDS, "A\t12\nB\t15").is_none());
        let mixed = grid("A|12억 달러\nB|13억 원", BOUNDS, true).unwrap().lines;
        assert!(chart_values(&mixed, BOUNDS, "kg").is_none());
    }
    #[test]
    fn restore_spaces_only_if_characters_match() {
        let mut lines = estimate_lines("1.매출현황\n서울과부산", BOUNDS);
        restore_spacing(&mut lines, "1. 매출 현황 서울과 부산");
        assert_eq!(lines[0].text, "1. 매출 현황");
        assert_eq!(lines[1].text, "서울과 부산");
        restore_spacing(&mut lines, "1. 매출 현 황 서울과 경기도");
        assert_eq!(lines[1].text, "서울과 부산");
    }
    #[test]
    fn transforms_locations_and_handles_delimiters() {
        let s = "<|TEXT_START|>서울 東京<|TEXT_END|><|LOC_BEGIN|><|LOC_0|><|LOC_0|><|LOC_500|><|LOC_0|><|LOC_500|><|LOC_1000|><|LOC_0|><|LOC_1000|><|LOC_END|>";
        let out = spots(s, BOUNDS);
        assert_eq!(out[0].text, "서울 東京");
        assert_eq!(out[0].quad.bounds(), [10., 10., 110., 110.]);
        assert!(spots("bad<|LOC_42|>", BOUNDS).is_empty());
    }

    #[test]
    fn merged_cells_and_untrusted_markup() {
        let g = grid("<fcel><script><lcel><nl><fcel>남<ecel><nl>", BOUNDS, true).unwrap();
        assert!(g.markdown.contains("colspan=\"2\">&lt;script&gt;"));
        assert_eq!(g.lines.len(), 2);
        let g = grid("<fcel>x<ucel><nl><ucel><ecel>", BOUNDS, true).unwrap();
        assert!(g.markdown.contains("rowspan=\"2\""));
    }
    #[test]
    fn pipes_are_escaped_and_chart_headers_added() {
        assert_eq!(
            grid("<fcel>A|B<fcel>수량<nl>", BOUNDS, true)
                .unwrap()
                .markdown,
            "| A\\|B | 수량 |\n| --- | --- |"
        );
        assert_eq!(
            grid("Quarter | Sales\nQ1 | 40", BOUNDS, false)
                .unwrap()
                .markdown,
            "| Quarter | Sales |\n| --- | --- |\n| Q1 | 40 |"
        );
    }
}
