//! Native counterpart of the exported HTML layout. Only recognition data
//! is drawn here, over the optional original raster background.
use super::{
    components::*,
    interaction::{Handle, Pane},
    rich::Formula,
    state::{Action, Workspace},
};
use gpui::{
    App, Context, Div, FontWeight, MouseButton, MouseDownEvent, SharedString, TextAlign, TextRun,
    Window, WrappedLine, canvas, div, img, point, prelude::*, px, rgb, rgba,
};
use ocr_rs::{Block, Line, Quad};

struct Span {
    text: SharedString,
    bounds: [f32; 4],
    bold: bool,
}

impl Span {
    fn paint(
        &self,
        mut face: gpui::Font,
        origin: gpui::Point<gpui::Pixels>,
        sx: f32,
        sy: f32,
        window: &mut Window,
        cx: &mut App,
    ) {
        let [x, y, r, b] = self.bounds;
        let width = (r - x) * sx;
        let height = (b - y) * sy;
        if width < 0.5 || height < 0.5 || self.text.is_empty() {
            return;
        }

        if self.bold {
            face.weight = FontWeight::BOLD;
        }
        let run = [TextRun {
            len: self.text.len(),
            font: face,
            color: rgb(INK_ON_PAPER).into(),
            background_color: None,
            underline: None,
            strikethrough: None,
        }];
        let size = height.clamp(2., 300.);
        let shape = |size| {
            window
                .text_system()
                .shape_line(self.text.clone(), px(size), &run, None)
        };
        let natural = shape(size);
        let factor = (width / f32::from(natural.width()).max(0.1)).min(1.15);
        let fitted = if (factor - 1.).abs() > 0.015 {
            shape((factor * size).max(1.))
        } else {
            natural
        };
        let offset = ((width - f32::from(fitted.width())) * 0.5).max(0.);
        let at = origin + point(px(x * sx + offset), px(y * sy));
        let _ = fitted.paint(at, px(height), TextAlign::Left, None, window, cx);
    }
}

/// One merged (translated) vertical passage drawn as wrapped horizontal text.
struct Paragraph {
    text: SharedString,
    bounds: [f32; 4],
}

impl Paragraph {
    /// Shape the wrapped text with the real font and shrink it until the lines
    /// fit the block, so a translated passage is never clipped.
    fn paint(
        &self,
        face: gpui::Font,
        origin: gpui::Point<gpui::Pixels>,
        sx: f32,
        sy: f32,
        window: &mut Window,
        cx: &mut App,
    ) {
        let [x, y, r, b] = self.bounds;
        let width = (r - x) * sx;
        let height = (b - y) * sy;
        if width < 1. || height < 1. || self.text.is_empty() {
            return;
        }
        let run = [TextRun {
            len: self.text.len(),
            font: face,
            color: rgb(INK_ON_PAPER).into(),
            background_color: None,
            underline: None,
            strikethrough: None,
        }];
        const LINE_HEIGHT: f32 = 1.3;
        let shape = |size: f32, window: &mut Window| -> Vec<WrappedLine> {
            window
                .text_system()
                .shape_text(self.text.clone(), px(size), &run, Some(px(width)), None)
                .map(|lines| lines.into_vec())
                .unwrap_or_default()
        };
        let fits = |lines: &[WrappedLine], size: f32| -> f32 {
            let spacing = px(size * LINE_HEIGHT);
            lines
                .iter()
                .map(|line| f32::from(line.size(spacing).height))
                .sum()
        };
        let mut low = 1.0f32;
        let mut high = width.min(height).max(1.);
        let mut chosen: Option<(f32, Vec<WrappedLine>)> = None;
        for _ in 0..12 {
            let mid = (low + high) * 0.5;
            let shaped = shape(mid, window);
            if fits(&shaped, mid) <= height + 0.5 {
                chosen = Some((mid, shaped));
                low = mid;
            } else {
                high = mid;
            }
        }
        let (size, lines) = chosen.unwrap_or_else(|| (1., shape(1., window)));
        let spacing = px(size * LINE_HEIGHT);
        let mut at = origin + point(px(x * sx), px(y * sy));
        let area = gpui::Bounds::new(at, gpui::size(px(width), px(height)));
        for line in &lines {
            let _ = line.paint(at, spacing, TextAlign::Left, Some(area), window, cx);
            at.y += line.size(spacing).height;
        }
    }
}

const INK_ON_PAPER: u32 = 0x152339;

/// Minimum characters per line for merged (translated) vertical text.
const MERGED_COLUMNS: f32 = 4.;

/// Edge of a selected block's resize handle, in screen pixels.
const HANDLE: f32 = 10.;

/// Vertical columns are merged into one passage when the text was translated,
/// matching the exported HTML.
pub(super) fn merged_vertical(block: &Block) -> Option<String> {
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
pub(super) fn widened(block: &Block, frame: Quad) -> Quad {
    let [left, top, right, bottom] = block.quad.bounds();
    let width = right - left;
    // Column width comes from the line boxes, so a user resized or already
    // widened box is never widened a second time.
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

fn spans_for(line: &Line, bold: bool, vertical: bool, spans: &mut Vec<Span>) {
    let (w, h) = line.quad.dimensions();
    let upright = vertical && h > w * 1.7;
    if let Some(parts) = ocr_rs::inline::ruby_lines(line, upright) {
        for part in parts {
            spans_for(&part, bold, upright, spans);
        }
        return;
    }
    if vertical && h > w * 1.7 && line.text.chars().count() > 1 {
        for (_, c, q) in line.characters() {
            if !c.is_whitespace() && !c.is_control() {
                spans.push(Span {
                    text: match c {
                        '…' => '⋮',
                        'ー' => '丨',
                        '「' => '﹁',
                        '」' => '﹂',
                        _ => c,
                    }
                    .to_string()
                    .into(),
                    bounds: q.bounds(),
                    bold,
                });
            }
        }
    } else {
        let pieces = ocr_rs::inline::pieces(&line.text);
        if pieces.len() > 1 {
            // Split the measured box by character count so raised or lowered
            // scripts stay inside the line they belong to.
            let chars = |t: &str| t.chars().filter(|c| !c.is_control()).count().max(1);
            let total = pieces.iter().map(|p| chars(p.text())).sum::<usize>() as f32;
            let [left, top, right, bottom] = line.quad.bounds();
            let script = (bottom - top) * 0.72;
            let mut x = left;
            for piece in pieces {
                let width = (right - left) * chars(piece.text()) as f32 / total;
                let [y, end] = match piece {
                    ocr_rs::inline::Piece::Text(_) | ocr_rs::inline::Piece::Ruby(..) => {
                        [top, bottom]
                    }
                    ocr_rs::inline::Piece::Sup(_) => [top, top + script],
                    ocr_rs::inline::Piece::Sub(_) => [bottom - script, bottom],
                };
                spans.push(Span {
                    text: piece.text().replace(['\r', '\n', '\t'], " ").into(),
                    bounds: [x, y, x + width, end],
                    bold,
                });
                x += width;
            }
            return;
        }
        spans.push(Span {
            text: line.text.replace(['\r', '\n', '\t'], " ").into(),
            bounds: line.quad.bounds(),
            bold,
        });
    }
}

fn math_line(paper: &mut Div, line: &Line, formula: bool, sx: f32, sy: f32) -> bool {
    use ocr_rs::math::{Run, native_runs};
    let rows = ocr_rs::math::native_rows(&line.text);
    if rows.len() > 1 {
        let h = 1. / rows.len() as f32;
        for (i, text) in rows.into_iter().enumerate() {
            let nested = Line {
                text,
                quad: line.quad.map(Quad::rect(0., i as f32 * h, 1., h)),
                estimated: true,
            };
            if !math_line(paper, &nested, true, sx, sy) {
                let [l, t, _, b] = nested.quad.bounds();
                paper.extend([label(nested.text, (b - t) * sy * 0.75, INK_ON_PAPER)
                    .absolute()
                    .left(px(l * sx))
                    .top(px(t * sy))
                    .into_any_element()]);
            }
        }
        return true;
    }
    use unicode_width::UnicodeWidthStr;
    let parts = native_runs(
        rows.first().map_or(&line.text, |s| s.as_str()),
        formula || line.text.contains("\\begin{"),
    );
    if !formula && !parts.iter().any(|p| matches!(p, Run::Math(_))) {
        return false;
    }
    let [l, t, r, b] = line.quad.bounds();
    let height = (b - t) * sy;
    let mut pieces = Vec::new();
    for part in parts {
        let (s, math) = match part {
            Run::Text(s) => (s, None),
            Run::Math(s) => (s, Formula::render(s, true)),
        };
        let (w, h) = math
            .as_ref()
            .map_or((s.width() as f32 * 0.52, 1.0), |m| (m.w / 12., m.h / 12.));
        pieces.push((s, math, w.max(0.15), h));
    }
    let em = ((r - l) * sx / pieces.iter().map(|p| p.2).sum::<f32>())
        .min(height / pieces.iter().map(|p| p.3).fold(1., f32::max) * 1.12);
    let mut x = l * sx;
    for (text, math, width, h) in pieces {
        let w = width * em;
        let item = if let Some(math) = math {
            math.fit(w, h * em, INK_ON_PAPER)
        } else {
            label(text.replace('~', " "), em, INK_ON_PAPER)
                .line_height(px(em))
                .whitespace_nowrap()
        };
        paper.extend([item
            .absolute()
            .left(px(x))
            .top(px(t * sy + (height - h * em) * 0.5))
            .into_any_element()]);
        x += w;
    }
    true
}

fn rect(q: Quad, sx: f32, sy: f32) -> Div {
    let [x, y, r, b] = q.bounds();
    div()
        .absolute()
        .left(px(x * sx))
        .top(px(y * sy))
        .w(px((r - x) * sx))
        .h(px((b - y) * sy))
}

impl Workspace {
    pub fn positioned(&mut self, width: f32, height: f32, cx: &mut Context<Self>) -> Div {
        let pal = self.ui.theme.palette();
        let translated = self
            .current()
            .and_then(|entry| entry.doc.as_ref())
            .is_some_and(|doc| doc.translated.is_some());
        let Some(page) = self.page() else {
            return div();
        };
        let (vw, vh) = ((width - 40.).max(10.), (height - 40.).max(10.));
        let (sw, sh) = (page.width as f32, page.height as f32);
        let frame = Quad::rect(0., 0., sw, sh);
        let scale = if self.zoom == 0 {
            (vw / sw).min(vh / sh).min(1.)
        } else {
            self.zoom as f32 / 100.
        };
        // Preview and recognized pages may use different raster DPIs.
        let (w, h) = if self.preview.is_some() {
            self.preview_size
        } else {
            ((sw * scale).round().max(1.), (sh * scale).round().max(1.))
        };
        let (sx, sy) = (w / sw, h / sh);
        let background = self.html_background && self.preview.is_some();
        let mut paper = div()
            .relative()
            .flex_none()
            .w(px(w))
            .h(px(h))
            .overflow_hidden()
            .bg(rgb(0xffffff))
            .shadow_md();
        // The original page raster sits under the positioned text and can be
        // hidden from the results header.
        if background && let Some(preview) = &self.preview {
            paper = paper.child(
                img(preview.image.clone())
                    .absolute()
                    .left(px(0.))
                    .top(px(0.))
                    .w(px(w))
                    .h(px(h))
                    .object_fit(gpui::ObjectFit::Fill),
            );
        }
        let mut spans = Vec::new();
        let mut paragraphs: Vec<Paragraph> = Vec::new();
        let mut clicks = Vec::new();
        let mut handles = Vec::new();
        let number = page.number;
        for (index, block) in page.blocks.iter().enumerate() {
            let merged = translated.then(|| merged_vertical(block)).flatten();
            // Merged vertical text is horizontal, so a narrow column block is
            // widened until several characters fit on one line.
            let quad = match &merged {
                Some(_) => widened(block, frame),
                None => block.quad,
            };
            let [x, y, r, b] = quad.bounds();
            // Over the original raster, mask the region so the recognized text
            // stays readable instead of mixing with the scanned glyphs.
            if background {
                paper = paper.child(rect(quad, sx, sy).bg(rgb(0xffffff)));
            }
            for bar in &block.bars {
                paper = paper.child(rect(bar.quad, sx, sy).bg(rgb(bar.color)));
            }
            if self.selected_block == Some(index) {
                paper = paper.child(
                    rect(quad, sx, sy)
                        .bg(rgba(0x1779ff19))
                        .border_1()
                        .border_color(rgb(0x5c98ee)),
                );
                // Eight handles resize the box; the drawn text follows the new
                // box size automatically.
                let [l, t, r2, b2] = quad.bounds();
                let (mx, my) = ((l + r2) * 0.5, (t + b2) * 0.5);
                for (slot, (handle, hx, hy)) in [
                    (Handle::Nw, l, t),
                    (Handle::N, mx, t),
                    (Handle::Ne, r2, t),
                    (Handle::E, r2, my),
                    (Handle::Se, r2, b2),
                    (Handle::S, mx, b2),
                    (Handle::Sw, l, b2),
                    (Handle::W, l, my),
                ]
                .into_iter()
                .enumerate()
                {
                    handles.push(
                        div()
                            .id(("block-handle", index * 8 + slot))
                            .absolute()
                            .left(px(hx * sx - HANDLE * 0.5))
                            .top(px(hy * sy - HANDLE * 0.5))
                            .w(px(HANDLE))
                            .h(px(HANDLE))
                            .rounded(px(2.))
                            .bg(rgb(0xffffff))
                            .border_1()
                            .border_color(rgb(0x5c98ee))
                            .on_mouse_down(
                                MouseButton::Left,
                                cx.listener(move |this, e: &MouseDownEvent, _, cx| {
                                    this.begin_resize(index, number, handle, quad, e.position, cx);
                                }),
                            ),
                    );
                }
            }
            clicks.push(
                div()
                    .id(("layout-item", index))
                    .cursor_pointer()
                    .on_click(
                        cx.listener(move |this, event: &gpui::ClickEvent, window, cx| {
                            cx.stop_propagation();
                            let action = if event.click_count() == 2 {
                                Action::EditBlock(index)
                            } else {
                                Action::SelectBlock(index, false)
                            };
                            this.act(action, window, cx);
                        }),
                    )
                    .absolute()
                    .left(px(x * sx))
                    .top(px(y * sy))
                    .w(px((r - x) * sx))
                    .h(px((b - y) * sy))
                    .hover(|d| d.bg(rgba(0x287aff17))),
            );
            if let Some(text) = merged {
                paragraphs.push(Paragraph {
                    text: text.into(),
                    bounds: quad.bounds(),
                });
            } else if let Some(grid) = &block.table {
                for cell in &grid.cells {
                    let bounds = block.quad.map(grid.bounds(cell));
                    paper =
                        paper.child(rect(bounds, sx, sy).border_1().border_color(rgb(0x8290a2)));
                    for line in block
                        .lines
                        .iter()
                        .skip(cell.first_line)
                        .take(cell.line_count)
                    {
                        if !background && line.quad.bounds()[1] < bounds.bounds()[1] {
                            paper = paper.child(rect(line.quad, sx, sy).bg(rgb(0xffffff)));
                        }
                        if !math_line(&mut paper, line, false, sx, sy) {
                            spans_for(
                                line,
                                cell.row == 0 && grid.cells.len() > 1,
                                !translated,
                                &mut spans,
                            );
                        }
                    }
                }
            } else {
                let bold = matches!(block.kind.as_str(), "doc_title" | "paragraph_title");
                for line in &block.lines {
                    if !math_line(&mut paper, line, block.is_formula(), sx, sy) {
                        spans_for(line, bold, !translated, &mut spans);
                    }
                }
            }
        }
        let face = self.output_font();
        let paper_bounds = self.interaction.result_paper.clone();
        paper = paper
            .child(
                canvas(
                    move |rect, _, _| paper_bounds.set(rect),
                    move |bounds, _, window, cx| {
                        for span in spans {
                            span.paint(face.clone(), bounds.origin, sx, sy, window, cx);
                        }
                        for paragraph in paragraphs {
                            paragraph.paint(face.clone(), bounds.origin, sx, sy, window, cx);
                        }
                    },
                )
                .absolute()
                .inset_0()
                .size_full(),
            )
            .children(clicks)
            .children(handles);
        let content = div()
            .id("positioned")
            .flex_1()
            .min_h(px(0.))
            .overflow_scroll()
            .track_scroll(&self.result_scroll)
            .on_scroll(cx.listener(|s, e, w, cx| s.wheel(Pane::Results, e, w, cx)))
            .bg(rgb(pal.backdrop))
            .child(super::interaction::paper_frame(w, h, width, height).child(paper));
        let pane = self.with_scrollbars(content, Pane::Results, w > width, cx);
        let Some(editing) = &self.editing else {
            return pane;
        };
        // Keep the editor in viewport coordinates even for tiny or zoomed
        // regions at the paper edge. Long tables scroll independently.
        pane.child(
            div()
                .absolute()
                .inset_0()
                .flex()
                .items_center()
                .justify_center()
                .child(
                    div()
                        .id("edit-backdrop")
                        .absolute()
                        .inset_0()
                        .occlude()
                        .bg(rgba(0x10203033))
                        .on_mouse_down(
                            MouseButton::Left,
                            cx.listener(|this, _, window, cx| {
                                cx.stop_propagation();
                                this.finish_edit(true, window, cx);
                            }),
                        ),
                )
                .child(
                    div()
                        .id(("html-editor", editing.index))
                        .occlude()
                        .w(gpui::relative(0.94))
                        .max_w(px(680.))
                        .max_h(gpui::relative(0.92))
                        .overflow_y_scroll()
                        .shadow_lg()
                        .child(editing.editor.clone()),
                ),
        )
    }
}
