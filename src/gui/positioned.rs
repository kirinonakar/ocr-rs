//! Native counterpart of the exported HTML layout. Only recognition data
//! is used here. The original raster belongs exclusively to the left pane.
use super::{
    components::*,
    interaction::Pane,
    rich::Formula,
    state::{Action, Workspace},
};
use gpui::{
    App, Context, Div, FontWeight, SharedString, TextAlign, TextRun, Window, canvas, div, font,
    point, prelude::*, px, rgb, rgba,
};
use ocr_rs::{Line, Quad};

struct Span {
    text: SharedString,
    bounds: [f32; 4],
    bold: bool,
}

impl Span {
    fn paint(
        &self,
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
        let mut face = font("Malgun Gothic");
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
const INK_ON_PAPER: u32 = 0x152339;

fn spans_for(line: &Line, bold: bool, spans: &mut Vec<Span>) {
    let (w, h) = line.quad.dimensions();
    if h > w * 1.7 && line.text.chars().count() > 1 {
        for (_, c, q) in line.characters() {
            if !c.is_whitespace() && !c.is_control() {
                spans.push(Span {
                    text: c.to_string().into(),
                    bounds: q.bounds(),
                    bold,
                });
            }
        }
    } else {
        spans.push(Span {
            text: line.text.replace(['\r', '\n', '\t'], " ").into(),
            bounds: line.quad.bounds(),
            bold,
        });
    }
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
        let Some(page) = self.page() else {
            return div();
        };
        let (vw, vh) = ((width - 40.).max(10.), (height - 40.).max(10.));
        let (sw, sh) = (page.width as f32, page.height as f32);
        let scale = if self.zoom == 0 {
            (vw / sw).min(vh / sh).min(1.)
        } else {
            self.zoom as f32 / 100.
        };
        let (w, h) = ((sw * scale).round().max(1.), (sh * scale).round().max(1.));
        let (sx, sy) = (w / sw, h / sh);
        let mut paper = div()
            .relative()
            .flex_none()
            .w(px(w))
            .h(px(h))
            .overflow_hidden()
            .bg(rgb(0xffffff))
            .shadow_md();
        let mut spans = Vec::new();
        let mut clicks = Vec::new();
        for (index, block) in page.blocks.iter().enumerate() {
            let [x, y, r, b] = block.quad.bounds();
            for bar in &block.bars {
                paper = paper.child(rect(bar.quad, sx, sy).bg(rgb(bar.color)));
            }
            if self.selected_block == Some(index) {
                paper = paper.child(
                    rect(block.quad, sx, sy)
                        .bg(rgba(0x1779ff19))
                        .border_1()
                        .border_color(rgb(0x5c98ee)),
                );
            }
            clicks.push(
                press(
                    ("layout-item", index),
                    Action::SelectBlock(index, false),
                    true,
                    cx,
                )
                .absolute()
                .left(px(x * sx))
                .top(px(y * sy))
                .w(px((r - x) * sx))
                .h(px((b - y) * sy))
                .hover(|d| d.bg(rgba(0x287aff17))),
            );
            if block.is_formula()
                && let Some(math) = Formula::render(&block.text, true)
            {
                paper = paper.child(rect(block.quad, sx, sy).child(math.fit(
                    (r - x) * sx,
                    (b - y) * sy,
                    INK_ON_PAPER,
                )));
                continue;
            }
            if let Some(grid) = &block.table {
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
                        spans_for(line, cell.row == 0, &mut spans);
                    }
                }
            } else {
                let bold = matches!(block.html_tag(), "h1" | "h2");
                for line in &block.lines {
                    spans_for(line, bold, &mut spans);
                }
            }
        }
        paper = paper
            .child(
                canvas(
                    |_, _, _| (),
                    move |bounds, _, window, cx| {
                        for span in spans {
                            span.paint(bounds.origin, sx, sy, window, cx);
                        }
                    },
                )
                .absolute()
                .inset_0()
                .size_full(),
            )
            .children(clicks);
        self.interaction.result_size = (w, h);
        let content = div()
            .id("positioned")
            .flex_1()
            .min_h(px(0.))
            .overflow_scroll()
            .track_scroll(&self.result_scroll)
            .on_scroll(cx.listener(Workspace::wheel))
            .bg(rgb(pal.backdrop))
            .child(
                div()
                    .flex()
                    .items_center()
                    .justify_center()
                    .w(px(w.max(vw) + 40.))
                    .h(px(h.max(vh) + 40.))
                    .child(paper),
            );
        self.with_scrollbars(content, Pane::Results, cx)
    }
}
