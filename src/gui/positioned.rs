//! Native counterpart of the exported HTML layout. Only recognition data
//! is drawn here, over the optional original raster background.
use super::{
    colors,
    components::*,
    interaction::{Handle, Pane},
    rich::Formula,
    state::{Action, Menu, Workspace},
};
use gpui::{
    App, Context, Div, FontWeight, MouseButton, MouseDownEvent, SharedString, TextAlign, TextRun,
    Window, WrappedLine, canvas, div, img, point, prelude::*, px, rgb, rgba,
};
use ocr_rs::{Line, Quad};

struct Span {
    text: SharedString,
    bounds: [f32; 4],
    ink: u32,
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
            color: rgb(self.ink).into(),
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

/// Shape one region at a common size, preserving explicit line breaks.
struct Paragraph {
    font_limit: f32,
    leading: f32,
    ink: u32,
    bold: bool,
    text: SharedString,
    bounds: [f32; 4],
}

impl Paragraph {
    /// Shape the wrapped text with the real font and shrink it until the lines
    /// fit the block, so a translated passage is never clipped.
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
        if width < 1. || height < 1. || self.text.is_empty() {
            return;
        }
        if self.bold {
            face.weight = FontWeight::BOLD;
        }
        let (spacing, lines) = fit_paragraph(
            self.text.clone(),
            face,
            width,
            height,
            self.ink,
            self.font_limit * sy,
            self.leading,
            window,
        );
        let mut at = origin + point(px(x * sx), px(y * sy));
        let area = gpui::Bounds::new(at, gpui::size(px(width), px(height)));
        window.with_content_mask(Some(gpui::ContentMask { bounds: area }), |window| {
            for line in &lines {
                let _ = line.paint(at, spacing, TextAlign::Left, Some(area), window, cx);
                at.y += line.size(spacing).height;
            }
        });
    }
}

pub(super) fn fit_paragraph(
    text: SharedString,
    face: gpui::Font,
    width: f32,
    height: f32,
    ink: u32,
    font_limit: f32,
    leading: f32,
    window: &mut Window,
) -> (gpui::Pixels, Vec<WrappedLine>) {
    let run = [TextRun {
        len: text.len(),
        font: face,
        color: rgb(ink).into(),
        background_color: None,
        underline: None,
        strikethrough: None,
    }];
    let shape = |size: f32, window: &mut Window| -> Vec<WrappedLine> {
        window
            .text_system()
            .shape_text(text.clone(), px(size), &run, Some(px(width)), None)
            .map(|lines| lines.into_vec())
            .unwrap_or_default()
    };
    let total_height = |lines: &[WrappedLine], size: f32| -> f32 {
        let spacing = px(size * leading);
        lines
            .iter()
            .map(|line| f32::from(line.size(spacing).height))
            .sum()
    };
    let mut low = 1.0f32;
    let mut high = width.min(height / leading).min(font_limit).max(1.);
    let mut chosen: Option<(f32, Vec<WrappedLine>)> = None;
    for _ in 0..12 {
        let mid = (low + high) * 0.5;
        let shaped = shape(mid, window);
        if !shaped.is_empty() && total_height(&shaped, mid) <= height {
            chosen = Some((mid, shaped));
            low = mid;
        } else {
            high = mid;
        }
    }
    let (size, lines) = chosen.unwrap_or_else(|| (1., shape(1., window)));
    let spacing = px(size * leading);
    (spacing, lines)
}

/// Edge of a selected block's resize handle, in screen pixels.
const HANDLE: f32 = 10.;

fn spans_for(line: &Line, bold: bool, vertical: bool, ink: u32, spans: &mut Vec<Span>) {
    let (w, h) = line.quad.dimensions();
    let upright = vertical && h > w * 1.7;
    if let Some(parts) = ocr_rs::inline::ruby_lines(line, upright) {
        for part in parts {
            spans_for(&part, bold, upright, ink, spans);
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
                    ink,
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
                    ink,
                    bold,
                });
                x += width;
            }
            return;
        }
        spans.push(Span {
            text: line.text.replace(['\r', '\n', '\t'], " ").into(),
            bounds: line.quad.bounds(),
            ink,
            bold,
        });
    }
}

fn math_line(paper: &mut Div, line: &Line, formula: bool, ink: u32, sx: f32, sy: f32) -> bool {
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
            if !math_line(paper, &nested, true, ink, sx, sy) {
                let [l, t, _, b] = nested.quad.bounds();
                paper.extend([label(nested.text, (b - t) * sy * 0.75, ink)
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
            math.fit(w, h * em, ink)
        } else {
            label(text.replace('~', " "), em, ink)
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
        let translated = self.current().is_some_and(|entry| entry.page_translated());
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
        let source = self
            .preview
            .as_ref()
            .filter(|_| self.options.auto_background);
        let sample = |q| source.map(|p| p.colors.sample(&p.image, (sw, sh), q));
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
        let reference_limit = page.reference_font_limit();
        for (index, block) in page.blocks.iter().enumerate() {
            let original = block.background_mask();
            let colors::Colors { paper: fill, ink } = sample(block.quad).unwrap_or(colors::DEFAULT);
            let filtered = block.display_with_ruby_hidden(self.options.exclude_ruby);
            let display = filtered.positioned();
            let block = display.as_ref();
            let paragraph = block.paragraph_bounds(translated, frame);
            let quad = paragraph.unwrap_or(block.quad);
            let [x, y, r, b] = quad.bounds();
            // Over the original raster, mask the region so the recognized text
            // stays readable instead of mixing with the scanned glyphs.
            if background || source.is_some() {
                if background && original != quad {
                    paper = paper.child(rect(original, sx, sy).bg(rgb(fill)));
                }
                paper = paper.child(rect(quad, sx, sy).bg(rgb(fill)));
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
                            .on_click(|_, _, cx| cx.stop_propagation())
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
                    .when(self.selected_block == Some(index) && self.busy.is_none(), |d| {
                        d.cursor_grab().on_mouse_down(
                            MouseButton::Left,
                            cx.listener(move |this, e: &MouseDownEvent, _, cx| {
                                this.begin_resize(index, number, Handle::Move, quad, e.position, cx);
                            }),
                        )
                    })
                    .when(self.busy.is_none(), |d| {
                        d.on_mouse_down(
                            MouseButton::Right,
                            cx.listener(move |this, e: &MouseDownEvent, window, cx| {
                                cx.stop_propagation();
                                let menu = Menu::HtmlBlock {
                                    index,
                                    x: f32::from(e.position.x) as u32,
                                    y: f32::from(e.position.y) as u32,
                                };
                                this.act(Action::Toggle(menu), window, cx);
                            }),
                        )
                    })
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
            let bold = matches!(block.kind.as_str(), "doc_title" | "paragraph_title");
            if paragraph.is_some() {
                paragraphs.push(Paragraph {
                    font_limit: block.font_limit(reference_limit),
                    leading: block.paragraph_leading(),
                    ink,
                    bold,
                    text: block.text.replace("\r\n", "\n").replace('\t', " ").into(),
                    bounds: quad.bounds(),
                });
            } else if let Some(grid) = &block.table {
                for cell in &grid.cells {
                    let bounds = block.quad.map(grid.bounds(cell));
                    let cell_colors = sample(bounds);
                    let ink = cell_colors.map_or(ink, |c| c.ink);
                    paper = paper.child(
                        rect(bounds, sx, sy)
                            .when_some(cell_colors, |d, c| d.bg(rgb(c.paper)))
                            .border_1()
                            .border_color(rgb(0x8290a2)),
                    );
                    for line in block
                        .lines
                        .iter()
                        .skip(cell.first_line)
                        .take(cell.line_count)
                    {
                        if !background && line.quad.bounds()[1] < bounds.bounds()[1] {
                            paper = paper.child(
                                rect(line.quad, sx, sy)
                                    .bg(rgb(cell_colors.map_or(fill, |c| c.paper))),
                            );
                        }
                        if !math_line(&mut paper, line, false, ink, sx, sy) {
                            spans_for(
                                line,
                                cell.row == 0 && grid.cells.len() > 1,
                                !translated,
                                ink,
                                &mut spans,
                            );
                        }
                    }
                }
            } else {
                for line in &block.lines {
                    if !math_line(&mut paper, line, block.is_formula(), ink, sx, sy) {
                        spans_for(line, bold, !translated, ink, &mut spans);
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
            .on_click(cx.listener(|this, _, window, cx| {
                this.act(Action::ClearBlock, window, cx);
            }))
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
