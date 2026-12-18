//! Keep the layout model's blocks and reading order. Compare the local read
//! with independent spotting of the whole page in the same coordinate space.
use super::{refine, structure};
use crate::{Block, Line, Page, Quad};

pub(super) fn use_page_context(page: &Page) -> bool {
    // Long pages lose small glyphs when downscaled and can exhaust the
    // generation budget. Still check sparse scans and uncertain regions.
    let runs = page.blocks.iter().map(|b| b.lines.len()).sum::<usize>();
    !page.blocks.is_empty()
        && runs > 1
        && (runs <= 64
            || page
                .blocks
                .iter()
                .any(|b| b.layout_score.is_none() && b.lines.iter().all(|l| l.estimated)))
}

fn inside(q: Quad, p: [f32; 2]) -> bool {
    // Axis-aligned bounds include parts of adjacent lines on skewed pages.
    (0..4).all(|i| {
        let [x, y] = q.0[i];
        let [u, v] = q.0[(i + 1) % 4];
        (u - x) * (p[1] - y) >= (v - y) * (p[0] - x)
    })
}

fn compact(text: &str) -> String {
    text.chars().filter(|c| !c.is_whitespace()).collect()
}

// A page-wide read can join several runs from a crop. Replacing just the
// run under its midpoint would repeat the others and lose their geometry.
fn matches_multiple_runs(spot: &Line, lines: &[Line]) -> bool {
    if lines.len() < 2 {
        return false;
    }
    let mut covered = lines.iter().filter(|line| {
        inside(spot.quad, line.quad.point(0.5, 0.5))
            && spot.quad.overlap(line.quad) > 0.6 * line.quad.area()
    });
    let (Some(first), Some(second)) = (covered.next(), covered.next()) else {
        return false;
    };
    [first, second]
        .into_iter()
        .chain(covered)
        .flat_map(|line| line.text.chars())
        .filter(|c| !c.is_whitespace())
        .eq(spot.text.chars().filter(|c| !c.is_whitespace()))
}

fn merge_line(local: &Line, spots: &[Line]) -> Option<Vec<Line>> {
    let mut parts = spots
        .iter()
        .filter(|l| inside(local.quad, l.quad.point(0.5, 0.5)))
        .collect::<Vec<_>>();
    if parts.is_empty() {
        return None;
    }
    let [a, b, ..] = local.quad.0;
    let along = |l: &Line| {
        let [x, y] = l.quad.point(0.5, 0.5);
        (x - a[0]) * (b[0] - a[0]) + (y - a[1]) * (b[1] - a[1])
    };
    parts.sort_by(|a, b| along(a).total_cmp(&along(b)));
    let (width, height) = local.quad.dimensions();
    if parts.iter().any(|l| {
        let (w, h) = l.quad.dimensions();
        w > width * 1.25 || h > height * 1.6 || h < height * 0.45
    }) {
        return None;
    }
    let observed = parts
        .iter()
        .map(|l| l.text.as_str())
        .collect::<Vec<_>>()
        .join(" ");
    let old = compact(&local.text);
    let new = compact(&observed);
    // Only accept a longer reading for a clear fragment sharing the
    // original characters. Never complete a numeric identifier by guessing.
    let fragment = parts.len() == 1
        && old.chars().count() >= 3
        && new.contains(&old)
        && old.chars().any(char::is_alphabetic)
        && old
            .chars()
            .filter(char::is_ascii_digit)
            .eq(new.chars().filter(char::is_ascii_digit))
        && (local.estimated || width > height * old.chars().count() as f32 * 1.5);
    if old != new && !fragment {
        return None;
    }
    if parts.len() == 1 {
        let mut result = local.clone();
        let page = parts[0];
        if fragment || observed.split_whitespace().count() > local.text.split_whitespace().count() {
            result.text = observed;
        }
        if local.estimated
            || page.quad.dimensions().0 >= width * 0.85 && page.quad.dimensions().1 < height * 0.85
        {
            result.quad = page.quad;
            result.estimated = false;
        }
        return Some(vec![result]);
    }
    Some(parts.into_iter().cloned().collect())
}

fn conflicting_picture(block: &Block, boxes: &[Quad]) -> bool {
    let [line] = block.lines.as_slice() else {
        return false;
    };
    if line.text.chars().count() > 3 || line.quad.area() < block.quad.area() * 0.6 {
        return false;
    }
    let rows = boxes
        .iter()
        .filter(|q| {
            inside(block.quad, q.point(0.5, 0.5))
                && q.dimensions().0 > block.quad.dimensions().0 * 0.65
        })
        .collect::<Vec<_>>();
    // A short label stretched across several distinct detected baselines
    // in an illustration is not reliable evidence for that transcription.
    rows.iter().any(|a| {
        rows.iter().any(|b| {
            (a.point(0.5, 0.5)[1] - b.point(0.5, 0.5)[1]).abs() > line.quad.dimensions().1 * 0.35
        })
    })
}

// Resolve genuine disagreements using a direct text read of the line.
// Don't vote across different rows, or compare an isolated word with an
// entire paragraph. The extra pass is bounded even on noisy scans.
pub(super) fn verify_conflicts(
    page: &mut Page,
    spots: &[Line],
    mut read: impl FnMut(Quad) -> anyhow::Result<Option<String>>,
) -> anyhow::Result<()> {
    let mut budget = 8;
    for block in &mut page.blocks {
        if !matches!(
            block.kind.as_str(),
            "text" | "doc_title" | "paragraph_title" | "figure_title"
        ) || block.table.is_some()
        {
            continue;
        }
        let mut changed = false;
        for index in 0..block.lines.len() {
            let local = &block.lines[index];
            if budget == 0 {
                break;
            }
            let mut candidates = spots
                .iter()
                .filter(|p| inside(local.quad, p.quad.point(0.5, 0.5)));
            let Some(p) = candidates.next() else { continue };
            if candidates.next().is_some()
                || !inside(p.quad, local.quad.point(0.5, 0.5))
                || local.quad.overlap(p.quad) < 0.6 * local.quad.area().max(p.quad.area())
                || compact(&local.text) == compact(&p.text)
                || p.text.chars().count() < 2
                || matches_multiple_runs(p, &block.lines)
            {
                continue;
            }
            budget -= 1;
            if let Some(check) = read(p.quad)?
                && compact(&check) == compact(&p.text)
            {
                let local = &mut block.lines[index];
                local.text.clone_from(&p.text);
                local.quad = p.quad;
                local.estimated = false;
                changed = true;
            }
        }
        if changed {
            refine::update_text(block)
        }
    }
    Ok(())
}

pub(super) fn combine(page: &mut Page, spots: &[Line], boxes: &[Quad], complete: bool) {
    if spots.is_empty() {
        return;
    }
    // Absence is only evidence when other layout regions independently
    // confirm the whole-page pass. A truncated pass can still add detail.
    let confirmed = page
        .blocks
        .iter()
        .filter(|b| {
            b.lines.iter().any(|l| {
                spots.iter().any(|s| {
                    inside(l.quad, s.quad.point(0.5, 0.5)) && compact(&l.text) == compact(&s.text)
                })
            })
        })
        .take(2)
        .count();
    page.blocks.retain_mut(|block| {
        let mut nearby = spots
            .iter()
            .filter(|l| inside(block.quad, l.quad.point(0.5, 0.5)))
            .cloned()
            .collect::<Vec<_>>();
        if nearby.is_empty() {
            if complete && confirmed >= 2 {
                if block.kind == "image" && conflicting_picture(block, boxes) {
                    return false;
                }
                if block.layout_score.is_none()
                    && matches!(block.kind.as_str(), "text" | "figure_title")
                    && block.lines.iter().all(|l| l.estimated)
                    && !boxes.is_empty()
                    && !boxes.iter().any(|q| inside(block.quad, q.point(0.5, 0.5)))
                {
                    return false;
                }
            }
            return true;
        }
        if let Some(grid) = &mut block.table {
            // A tight region crop can miss a boundary that full-page spotting
            // separates. Preserve row order and the page's measured runs.
            if block.text.contains('\t')
                && let Some(mut recovered) =
                    structure::recover_columns(&nearby, block.quad, &block.text)
                && let Some(mut table) = recovered.table
                && table.columns.len() == grid.columns.len() + 1
                && table.rows.len() == grid.rows.len()
            {
                refine::match_table_lines(&mut recovered.lines, &nearby);
                table.source_lines = nearby;
                block.text = recovered.text;
                block.markdown = recovered.markdown;
                block.lines = recovered.lines;
                *grid = table;
                return true;
            }
            // Otherwise retain cell indexing, formulas and spanning metadata.
            if block.lines.iter().any(|l| l.estimated)
                && super::geometry::same_paragraph(&block.text, &nearby)
            {
                for line in block.lines.iter_mut().filter(|l| l.estimated) {
                    let mut exact = nearby
                        .iter()
                        .filter(|p| compact(&p.text) == compact(&line.text));
                    if let Some(p) = exact.next()
                        && exact.next().is_none()
                        && inside(line.quad, p.quad.point(0.5, 0.5))
                    {
                        line.quad = p.quad;
                        line.estimated = false;
                    }
                }
                if grid.source_lines.is_empty() && block.lines.iter().any(|l| l.estimated) {
                    grid.source_lines = nearby;
                }
            }
            return true;
        }
        if !matches!(
            block.kind.as_str(),
            "text" | "doc_title" | "paragraph_title" | "figure_title" | "table"
        ) {
            return true;
        }
        nearby.retain(|spot| !matches_multiple_runs(spot, &block.lines));
        let mut changed = false;
        block.lines = block
            .lines
            .drain(..)
            .flat_map(|l| {
                if let Some(parts) = merge_line(&l, &nearby) {
                    changed |= parts.len() == 1 && parts[0].text != l.text;
                    parts
                } else {
                    vec![l]
                }
            })
            .collect();
        if changed && block.kind != "table" {
            refine::update_text(block)
        }
        true
    });
}

#[cfg(test)]
mod tests {
    use super::*;

    fn line(text: &str, x: f32, y: f32, w: f32) -> Line {
        Line {
            text: text.into(),
            quad: Quad::rect(x, y, w, 12.),
            estimated: false,
        }
    }

    fn page() -> Page {
        Page {
            number: 1,
            width: 300,
            height: 200,
            preserve_pdf_text: false,
            warnings: vec![],
            blocks: ["Title", "Value", "Extra"]
                .into_iter()
                .enumerate()
                .map(|(i, text)| {
                    let l = line(text, 10., i as f32 * 30., 100.);
                    Block {
                        kind: "text".into(),
                        text: text.into(),
                        markdown: text.into(),
                        quad: l.quad,
                        layout_score: Some(0.9),
                        lines: vec![l],
                        table: None,
                        bars: vec![],
                    }
                })
                .collect(),
        }
    }

    #[test]
    fn whole_page_spots_repair_a_fused_table_when_the_crop_missed_columns() {
        let mut p = page();
        let b = &mut p.blocks[0];
        b.kind = "table".into();
        b.quad = Quad::rect(0., 0., 280., 54.);
        let local = structure::grid(
            "Article|Prix Qté|Total\nX|2.50|3,75\nY|6.00|2,12000",
            b.quad,
            true,
        )
        .unwrap();
        b.table = local.table;
        b.text = local.text;
        b.markdown = local.markdown;
        b.lines = local.lines;
        let mut spots = structure::grid(
            "Article|Prix Qté|Total\nX|2.50 3|7.50\nY|6.00 2|12.00",
            b.quad,
            true,
        )
        .unwrap()
        .lines;
        for l in &mut spots {
            l.estimated = false;
        }
        p.blocks.truncate(1);
        combine(&mut p, &spots, &[], true);
        let b = &p.blocks[0];
        assert_eq!(
            b.text,
            "Article\tPrix\tQté\tTotal\nX\t2.50\t3\t7.50\nY\t6.00\t2\t12.00"
        );
        assert!(b.markdown.contains("| 3 | 7.50 |"));
        assert_eq!(b.table.as_ref().unwrap().columns.len(), 5);
        assert_eq!(b.source_lines().len(), spots.len());
    }

    #[test]
    fn missing_spots_alone_cannot_erase_a_region() {
        let mut p = page();
        let spots = vec![p.blocks[0].lines[0].clone(), p.blocks[1].lines[0].clone()];
        let boxes = [spots[0].quad];
        combine(&mut p, &spots, &boxes, true);
        assert_eq!(p.blocks.len(), 3);
        p.blocks[2].layout_score = None;
        p.blocks[2].lines[0].estimated = true;
        combine(&mut p, &spots, &boxes, false);
        assert_eq!(p.blocks.len(), 3);
        combine(&mut p, &spots, &boxes, true);
        assert_eq!(p.blocks.len(), 2);
    }

    #[test]
    fn only_conflicting_picture_geometry_discards_a_short_label() {
        let mut p = page();
        let spots = vec![p.blocks[0].lines[0].clone(), p.blocks[1].lines[0].clone()];
        let b = &mut p.blocks[2];
        b.kind = "image".into();
        b.lines[0].text = "AB".into();
        let boxes = [
            Quad::rect(10., 60., 100., 6.),
            Quad::rect(10., 66., 100., 6.),
        ];
        combine(&mut p, &spots, &boxes[..1], true);
        assert_eq!(p.blocks.len(), 3);
        combine(&mut p, &spots, &boxes, true);
        assert_eq!(p.blocks.len(), 2);
    }

    #[test]
    fn joined_page_read_preserves_separate_runs_and_repeated_words() {
        let mut p = page();
        let b = &mut p.blocks[1];
        b.lines = vec![line("Go", 10., 30., 14.), line("Go home", 28., 30., 82.)];
        refine::update_text(b);
        let spots = [line("Go Go home", 11., 31., 99.)];
        verify_conflicts(&mut p, &spots, |_| panic!("runs already agree")).unwrap();
        combine(&mut p, &spots, &[], true);
        let b = &p.blocks[1];
        assert_eq!(b.text, "Go Go home");
        assert_eq!(b.markdown, b.text);
        assert_eq!(b.lines.len(), 2);
        assert_eq!(b.lines[1].text, "Go home");
        assert_eq!(b.lines[1].quad, Quad::rect(28., 30., 82., 12.));
    }

    #[test]
    fn aligned_conflict_needs_a_confirming_read() {
        let mut p = page();
        let spot = line("Valid", 10., 30., 100.);
        verify_conflicts(&mut p, std::slice::from_ref(&spot), |_| {
            Ok(Some("Other".into()))
        })
        .unwrap();
        assert_eq!(p.blocks[1].text, "Value");
        verify_conflicts(&mut p, &[spot], |_| Ok(Some("Valid".into()))).unwrap();
        assert_eq!(p.blocks[1].text, "Valid");
        assert_eq!(p.blocks[1].markdown, "Valid");
        assert_eq!(p.blocks[0].text, "Title");
    }

    #[test]
    fn split_matching_runs_without_changing_numbers_or_layout() {
        let mut p = page();
        let b = &mut p.blocks[1];
        b.kind = "table".into();
        b.lines[0].text = "Item 12".into();
        b.text = "Item\t12".into();
        let q = b.quad;
        let mut spots = [line("12", 85., 30., 25.), line("Item", 10., 30., 45.)];
        combine(&mut p, &spots, &[], true);
        assert_eq!(p.blocks[1].lines.len(), 2);
        assert_eq!(p.blocks[1].lines[0].text, "Item");
        assert_eq!(p.blocks[1].text, "Item\t12");
        assert_eq!(p.blocks[1].quad, q);
        spots[0].text = "13".into();
        assert!(merge_line(&line("Item 12", 10., 30., 100.), &spots).is_none());
    }
}
