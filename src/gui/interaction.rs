use super::{
    components::*,
    state::{Action, Menu, Tab, Workspace},
};
use gpui::{
    Bounds, Context, Div, MouseButton, MouseDownEvent, MouseMoveEvent, MouseUpEvent, Pixels, Point,
    ScrollEvent, ScrollHandle, Window, canvas, div, prelude::*, px, rgb, rgba,
};
use ocr_rs::{Block, Quad, locale::tr};
use std::{cell::Cell, rc::Rc, sync::Arc};

#[derive(Clone, Copy, PartialEq, Eq)]
pub enum Pane {
    Original,
    Results,
}

/// Drag the entire block or one of its edges or corners.
#[derive(Clone, Copy, PartialEq, Eq)]
pub enum Handle {
    Move,
    Nw,
    N,
    Ne,
    E,
    Se,
    S,
    Sw,
    W,
}

#[derive(Clone, Copy)]
pub struct Resize {
    index: usize,
    number: usize,
    handle: Handle,
    /// Pointer position at drag start, in page coordinates.
    origin: [f32; 2],
    started: bool,
    initial: Quad,
    quad: Quad,
}

#[derive(Default)]
pub struct Interaction {
    pub paper: Rc<Cell<Bounds<Pixels>>>,
    /// Screen bounds of the positioned HTML preview paper.
    pub result_paper: Rc<Cell<Bounds<Pixels>>>,
    pub selection: Option<Quad>,
    pub resize: Option<Resize>,
    start: Option<[f32; 2]>,
    scrollbar: Option<ThumbDrag>,
}

impl Interaction {
    pub fn clear_selection(&mut self) {
        self.selection = None;
        self.start = None;
    }
    pub fn selecting(&self) -> bool {
        self.start.is_some()
    }
}

struct ThumbDrag {
    pane: Pane,
    horizontal: bool,
    origin: f32,
    start: f32,
    ratio: f32,
}

#[derive(Clone, Copy)]
struct Track {
    start: f32,
    thumb: f32,
    factor: f32,
}

fn track(length: f32, view: f32, max: f32, offset: f32) -> Option<Track> {
    if max < 0.5 || length < 16. || view < 1. {
        return None;
    }
    let thumb = (length * view / (view + max)).max(30.).min(length - 1.);
    let travel = length - thumb;
    let factor = max / travel;
    Some(Track {
        start: (-offset / factor).clamp(0., travel),
        thumb,
        factor,
    })
}

fn component(point: Point<Pixels>, horizontal: bool) -> f32 {
    f32::from(if horizontal { point.x } else { point.y })
}

fn dimensions(handle: &ScrollHandle, horizontal: bool) -> Option<Track> {
    let size = handle.bounds().size;
    let view = f32::from(if horizontal { size.width } else { size.height });
    track(
        view - 14.,
        view,
        component(handle.max_offset(), horizontal),
        component(handle.offset(), horizontal),
    )
}

fn adjust(handle: &ScrollHandle, horizontal: bool, new: f32) {
    let mut offset = handle.offset();
    let v = px(new.clamp(-component(handle.max_offset(), horizontal), 0.));
    if horizontal {
        offset.x = v;
    } else {
        offset.y = v;
    }
    handle.set_offset(offset);
}

// Let the viewport supply the minimum size. A fixed viewport-sized child
// can overflow by a pixel after DPI snapping. Only add gutters on axes
// where the paper itself requires scrolling.
pub(super) fn paper_frame(w: f32, h: f32, width: f32, height: f32) -> Div {
    div()
        .flex()
        .items_center()
        .justify_center()
        .size_full()
        .when(w > width, |d| d.min_w(px(w + 40.)))
        .when(h > height, |d| d.min_h(px(h + 40.)))
}

impl Workspace {
    pub(super) fn sync_scroll(&self, source: Pane) {
        if self.tab != Tab::Html || self.page().is_none() || self.preview.is_none() {
            return;
        }
        let other = match source {
            Pane::Original => &self.result_scroll,
            Pane::Results => &self.preview_scroll,
        };
        other.set_offset(self.scroll_handle(source).offset());
    }

    fn scroll_handle(&self, pane: Pane) -> &ScrollHandle {
        match pane {
            Pane::Original => &self.preview_scroll,
            Pane::Results => &self.result_scroll,
        }
    }

    pub fn with_scrollbars(
        &self,
        content: impl IntoElement,
        pane: Pane,
        horizontal_overflow: bool,
        cx: &mut Context<Self>,
    ) -> Div {
        let pal = self.ui.theme.palette();
        let mut wrapper = div()
            .relative()
            .flex()
            .flex_col()
            .flex_1()
            .min_w(px(0.))
            .min_h(px(0.))
            .overflow_hidden()
            .child(content);
        for horizontal in [false, true] {
            if horizontal && !horizontal_overflow {
                continue;
            }
            let handle = self.scroll_handle(pane).clone();
            let key = match (pane, horizontal) {
                (Pane::Original, true) => "source-x",
                (Pane::Original, false) => "source-y",
                (Pane::Results, true) => "results-x",
                (Pane::Results, false) => "results-y",
            };
            let drawing = handle.clone();
            let grabbed = self
                .interaction
                .scrollbar
                .as_ref()
                .is_some_and(|drag| drag.pane == pane && drag.horizontal == horizontal);
            let bar = div()
                .id(key)
                .absolute()
                .when(horizontal, |b| {
                    b.left_0().bottom_0().right(px(14.)).h(px(13.))
                })
                .when(!horizontal, |b| {
                    b.top_0().right_0().bottom(px(14.)).w(px(13.))
                })
                .child(
                    canvas(
                        |_, _, _| (),
                        move |bounds, _, window, _| {
                            let Some(metrics) = dimensions(&drawing, horizontal) else {
                                return;
                            };
                            let mut thumb = bounds;
                            if horizontal {
                                thumb.origin.x += px(metrics.start);
                                thumb.origin.y += px(3.);
                                thumb.size.width = px(metrics.thumb);
                                thumb.size.height = px(7.);
                            } else {
                                thumb.origin.y += px(metrics.start);
                                thumb.origin.x += px(3.);
                                thumb.size.height = px(metrics.thumb);
                                thumb.size.width = px(7.);
                            }
                            window.paint_quad(gpui::fill(bounds, rgba((pal.pale << 8) | 0xda)));
                            window.paint_quad(gpui::quad(
                                thumb,
                                px(4.),
                                rgb(if grabbed { pal.accent } else { pal.muted }),
                                px(0.),
                                gpui::transparent_black(),
                                Default::default(),
                            ));
                        },
                    )
                    .size_full(),
                )
                .on_mouse_down(
                    MouseButton::Left,
                    cx.listener(move |s, e: &MouseDownEvent, _, cx| {
                        let Some(metrics) = dimensions(&handle, horizontal) else {
                            return;
                        };
                        let origin = component(e.position, horizontal);
                        let pointer = origin - component(handle.bounds().origin, horizontal);
                        if !(metrics.start..=metrics.start + metrics.thumb).contains(&pointer) {
                            adjust(
                                &handle,
                                horizontal,
                                -(pointer - metrics.thumb * 0.5) * metrics.factor,
                            );
                        }
                        s.sync_scroll(pane);
                        s.interaction.scrollbar = Some(ThumbDrag {
                            pane,
                            horizontal,
                            origin,
                            start: component(handle.offset(), horizontal),
                            ratio: metrics.factor,
                        });
                        cx.stop_propagation();
                        cx.notify();
                    }),
                );
            wrapper = wrapper.child(bar);
        }
        wrapper
    }

    pub fn paper_position(&self, at: Point<Pixels>) -> Option<[f32; 2]> {
        let p = self.page()?;
        let bounds = self.interaction.paper.get();
        let (w, h) = (f32::from(bounds.size.width), f32::from(bounds.size.height));
        if w <= 0. || h <= 0. {
            return None;
        }
        Some([
            (f32::from(at.x - bounds.origin.x) / w).clamp(0., 1.) * p.width as f32,
            (f32::from(at.y - bounds.origin.y) / h).clamp(0., 1.) * p.height as f32,
        ])
    }

    /// Page coordinates of a pointer position over the positioned HTML preview.
    pub fn result_position(&self, at: Point<Pixels>) -> Option<[f32; 2]> {
        let p = self.page()?;
        let bounds = self.interaction.result_paper.get();
        let (w, h) = (f32::from(bounds.size.width), f32::from(bounds.size.height));
        if w <= 0. || h <= 0. {
            return None;
        }
        Some([
            (f32::from(at.x - bounds.origin.x) / w).clamp(0., 1.) * p.width as f32,
            (f32::from(at.y - bounds.origin.y) / h).clamp(0., 1.) * p.height as f32,
        ])
    }

    /// Start dragging the selected block or a resize handle.
    pub fn begin_resize(
        &mut self,
        index: usize,
        number: usize,
        handle: Handle,
        quad: Quad,
        at: Point<Pixels>,
        cx: &mut Context<Self>,
    ) {
        if self.busy.is_some() || self.menu.is_some() {
            return;
        }
        let Some(origin) = self.result_position(at) else {
            return;
        };
        self.interaction.selection = None;
        self.interaction.resize = Some(Resize {
            index,
            number,
            handle,
            origin,
            started: false,
            initial: quad,
            quad,
        });
        if handle != Handle::Move {
            cx.stop_propagation();
        }
        cx.notify();
    }

    fn resize_pointer(&mut self, e: &MouseMoveEvent, cx: &mut Context<Self>) {
        let Some(resize) = self.interaction.resize else {
            return;
        };
        let Some(pos) = self.result_position(e.position) else {
            return;
        };
        let (pw, ph) = match self.page() {
            Some(page) => (page.width as f32, page.height as f32),
            None => return,
        };
        const MIN: f32 = 8.;
        let [mut left, mut top, mut right, mut bottom] = resize.initial.bounds();
        let dx = pos[0] - resize.origin[0];
        let dy = pos[1] - resize.origin[1];
        if matches!(resize.handle, Handle::Nw | Handle::W | Handle::Sw) {
            left = (left + dx).clamp(0., (right - MIN).max(0.));
        }
        if matches!(resize.handle, Handle::Ne | Handle::E | Handle::Se) {
            right = (right + dx).clamp((left + MIN).min(pw), pw);
        }
        if matches!(resize.handle, Handle::Nw | Handle::N | Handle::Ne) {
            top = (top + dy).clamp(0., (bottom - MIN).max(0.));
        }
        if matches!(resize.handle, Handle::Sw | Handle::S | Handle::Se) {
            bottom = (bottom + dy).clamp((top + MIN).min(ph), ph);
        }
        let offset = (resize.handle == Handle::Move).then(|| {
            (
                dx.clamp(-left.max(0.), (pw - right).max(0.)),
                dy.clamp(-top.max(0.), (ph - bottom).max(0.)),
            )
        });
        let next = match offset {
            Some((dx, dy)) => shifted(resize.initial, dx, dy),
            None => Quad::rect(left, top, right - left, bottom - top),
        };
        if next == resize.quad {
            return;
        }
        let Some(entry) = self.entries.get_mut(self.selected) else {
            return;
        };
        // A click or double-click must not replace the last undo record.
        if !resize.started {
            let Some(page) = entry.page().filter(|p| p.number == resize.number) else {
                return;
            };
            entry.undo = Some((resize.number, page.clone()));
        }
        entry.invalidate_translation();
        let Some(doc) = &mut entry.doc else {
            return;
        };
        let translated = doc.translated.is_some();
        let Some(page) = Arc::make_mut(doc)
            .pages
            .iter_mut()
            .find(|p| p.number == resize.number)
        else {
            return;
        };
        let Some(block) = page.blocks.get_mut(resize.index) else {
            return;
        };
        // Always use the drag-start geometry so reversing direction restores
        // the original margins and type size without accumulating rounding.
        let Some((_, snapshot)) = entry.undo.as_ref().filter(|(n, _)| *n == resize.number) else {
            return;
        };
        let Some(source) = snapshot.blocks.get(resize.index) else {
            return;
        };
        if let Some((dx, dy)) = offset {
            block.quad = shifted(source.quad, dx, dy);
            map_contents(block, source, |q| shifted(q, dx, dy));
        } else {
            scale_block(block, source, resize.initial, next, translated);
        }
        self.interaction.resize = Some(Resize {
            quad: next,
            started: true,
            ..resize
        });
        cx.notify();
    }

    pub fn begin_selection(&mut self, at: Point<Pixels>, cx: &mut Context<Self>) {
        if self.busy.is_some()
            || self.menu.is_some()
            || self.current().is_none_or(|e| e.doc.is_none())
        {
            return;
        }
        if let Some(pos) = self.paper_position(at) {
            self.interaction.selection = None;
            self.interaction.start = Some(pos);
            cx.notify();
        }
    }

    pub fn move_pointer(&mut self, e: &MouseMoveEvent, _: &mut Window, cx: &mut Context<Self>) {
        if e.pressed_button != Some(MouseButton::Left) {
            self.interaction.resize = None;
            return;
        }
        if let Some(drag) = &self.interaction.scrollbar {
            let delta = component(e.position, drag.horizontal) - drag.origin;
            adjust(
                self.scroll_handle(drag.pane),
                drag.horizontal,
                drag.start - delta * drag.ratio,
            );
            self.sync_scroll(drag.pane);
            cx.notify();
        } else if self.interaction.resize.is_some() {
            self.resize_pointer(e, cx);
        } else if let Some(start) = self.interaction.start
            && let Some(end) = self.paper_position(e.position)
        {
            self.interaction.selection = Some(rect(start, end));
            cx.notify();
        }
    }

    pub fn release_pointer(
        &mut self,
        e: &MouseUpEvent,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if self.interaction.scrollbar.take().is_some() {
            cx.notify();
            return;
        }
        if self.interaction.resize.take().is_some() {
            cx.notify();
            return;
        }
        let Some(start) = self.interaction.start.take() else {
            return;
        };
        let Some(end) = self.paper_position(e.position) else {
            return;
        };
        let selection = rect(start, end);
        let (w, h) = selection.dimensions();
        let Some(page) = self.page() else {
            return;
        };
        let (dw, dh) = self.preview_size;
        if w * dw / (page.width as f32) >= 5.
            && h * dh / (page.height as f32) >= 5.
            && w >= 3.
            && h >= 3.
        {
            self.interaction.selection = Some(selection);
            self.selected_block = None;
        } else {
            let hit = page
                .blocks
                .iter()
                .enumerate()
                .filter(|(_, b)| b.quad.contains(start))
                .min_by(|(_, a), (_, b)| a.quad.area().total_cmp(&b.quad.area()))
                .map(|(i, _)| i);
            self.interaction.clear_selection();
            self.act(
                hit.map_or(Action::ClearBlock, |i| Action::SelectBlock(i, true)),
                window,
                cx,
            );
        }
        cx.notify();
    }

    pub fn selection_toolbar(&self, cx: &mut Context<Self>) -> impl IntoElement {
        let pal = self.ui.theme.palette();
        row()
            .id("region-tools")
            .absolute()
            .bottom(px(24.))
            .left(px(25.))
            .h(px(46.))
            .px(px(7.))
            .gap(px(6.))
            .rounded(px(10.))
            .border_1()
            .border_color(rgb(pal.divider))
            .bg(rgb(pal.surface))
            .shadow_lg()
            .occlude()
            .child(
                button(
                    pal,
                    Action::Retry(self.settings.mode),
                    Some(Icon::Scan),
                    tr("영역 재인식", "Recognize selection"),
                    Style::Solid,
                    self.busy.is_none(),
                    cx,
                )
                .h(px(32.)),
            )
            .child(
                button(
                    pal,
                    Action::Toggle(Menu::Region),
                    None,
                    super::view::mode_name(self.settings.mode),
                    Style::Quiet,
                    true,
                    cx,
                )
                .child(icon(Icon::Down, 13., pal.secondary)),
            )
            .child(square(
                pal,
                "clear-selection",
                Action::ClearBlock,
                Icon::Close,
                true,
                cx,
            ))
    }

    pub fn wheel(
        &mut self,
        pane: Pane,
        ev: &ScrollEvent,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if ev.modifiers.control {
            self.act(
                Action::Zoom(if ev.delta.pixel_delta(px(16.)).y > px(0.) {
                    1
                } else {
                    -1
                }),
                window,
                cx,
            );
            cx.stop_propagation();
        } else {
            self.sync_scroll(pane);
        }
        cx.notify();
    }
}

/// Project line boxes onto one axis. Count overlapping runs only once, then
/// spend the available space on text before margins and inter-run gaps.
fn fit_axis(lines: &mut [[f32; 4]], axis: usize, old: [f32; 2], new: [f32; 2]) {
    let [start, end] = old;
    let length = new[1] - new[0];
    if length >= end - start {
        let scale = length / (end - start).max(0.01);
        for line in lines {
            for i in [axis, axis + 2] {
                line[i] = new[0] + (line[i] - start) * scale;
            }
        }
        return;
    }

    let mut order: Vec<_> = (0..lines.len()).collect();
    order.sort_by(|&i, &j| lines[i][axis].total_cmp(&lines[j][axis]));
    let left = order.first().map_or(start, |&i| start.min(lines[i][axis]));
    let mut edge = left;
    let mut occupied = 0.;
    for &i in &order {
        let line = &lines[i];
        occupied += (line[axis + 2] - edge.max(line[axis])).max(0.);
        edge = edge.max(line[axis + 2]);
    }
    let gaps = end.max(edge) - left - occupied;
    let text_scale = (length / occupied.max(0.01)).min(1.);
    let gap_scale = (length - occupied).max(0.) / gaps.max(0.01);
    edge = left;
    let mut before = 0.;
    for i in order {
        let line = &mut lines[i];
        before += (line[axis] - edge).max(0.);
        edge = edge.max(line[axis + 2]);
        for j in [axis, axis + 2] {
            line[j] = new[0] + (line[j] - left - before) * text_scale + before * gap_scale;
        }
    }
}

fn shifted(quad: Quad, dx: f32, dy: f32) -> Quad {
    Quad(quad.0.map(|[x, y]| [x + dx, y + dy]))
}

fn scale_block(block: &mut Block, source: &Block, old: Quad, new: Quad, translated: bool) {
    let [ol, ot, or, ob] = old.bounds();
    let [nl, nt, nr, nb] = new.bounds();
    block.quad = new;
    // Grid cells and chart marks share a coordinate system. Translations
    // already fit the full paragraph and use scaled column widths for layout.
    if !translated
        && source.table.is_none()
        && source.bars.is_empty()
        && !matches!(source.kind.as_str(), "chart" | "table")
        && !source.is_formula()
    {
        let mut bounds: Vec<_> = source.lines.iter().map(|l| l.quad.bounds()).collect();
        fit_axis(&mut bounds, 0, [ol, or], [nl, nr]);
        fit_axis(&mut bounds, 1, [ot, ob], [nt, nb]);
        for (line, [x, y, r, b]) in block.lines.iter_mut().zip(bounds) {
            line.quad = Quad::rect(x, y, r - x, b - y);
        }
        return;
    }
    let sx = (nr - nl) / (or - ol).max(0.01);
    let sy = (nb - nt) / (ob - ot).max(0.01);
    let map = |q: Quad| {
        let [x, y, r, b] = q.bounds();
        Quad::rect(
            nl + (x - ol) * sx,
            nt + (y - ot) * sy,
            (r - x) * sx,
            (b - y) * sy,
        )
    };
    map_contents(block, source, map);
}

fn map_contents(block: &mut Block, source: &Block, map: impl Fn(Quad) -> Quad) {
    for (bar, original) in block.bars.iter_mut().zip(&source.bars) {
        bar.quad = map(original.quad);
    }
    let originals = source
        .lines
        .iter()
        .chain(source.table.iter().flat_map(|t| &t.source_lines));
    for (line, original) in block.all_lines_mut().zip(originals) {
        line.quad = map(original.quad);
    }
}

fn rect(a: [f32; 2], b: [f32; 2]) -> Quad {
    Quad::rect(
        a[0].min(b[0]),
        a[1].min(b[1]),
        (a[0] - b[0]).abs(),
        (a[1] - b[1]).abs(),
    )
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn reversing_a_drag_restores_text_before_the_box_is_full_size() {
        let original = Block {
            kind: "text".into(),
            quad: Quad::rect(0., 0., 300., 100.),
            layout_score: None,
            text: "Example".into(),
            markdown: "Example".into(),
            lines: vec![ocr_rs::Line {
                text: "Example".into(),
                quad: Quad::rect(100., 40., 100., 20.),
                estimated: false,
            }],
            table: None,
            bars: vec![],
        };
        let mut block = original.clone();
        for (width, height, expected) in [
            (200., 60., (100., 20.)),
            (50., 40., (50., 20.)),
            (120., 30., (100., 20.)),
        ] {
            let next = Quad::rect(300. - width, 100. - height, width, height);
            scale_block(&mut block, &original, original.quad, next, false);
            assert_eq!(block.lines[0].quad.dimensions(), expected);
            assert!(block.lines[0].quad.0.iter().all(|&p| next.contains(p)));
        }
    }

    #[test]
    fn resize_consumes_whitespace_before_scaling_text() {
        let original = [[100., 20., 150., 40.], [20., 20., 80., 40.]];
        let mut lines = original;
        fit_axis(&mut lines, 0, [0., 200.], [40., 150.]);
        fit_axis(&mut lines, 1, [0., 80.], [20., 70.]);
        assert_eq!(lines, [[100., 30., 150., 50.], [40., 30., 100., 50.]]);
        lines = original;
        fit_axis(&mut lines, 0, [0., 200.], [0., 55.]);
        fit_axis(&mut lines, 1, [0., 80.], [0., 10.]);
        assert_eq!(lines, [[30., 0., 55., 10.], [0., 0., 30., 10.]]);
        lines = original;
        fit_axis(&mut lines, 0, [0., 200.], [0., 400.]);
        assert_eq!(lines[0], [200., 20., 300., 40.]);
    }

    #[test]
    fn scroll_tracks_clamp_and_cover_the_entire_document() {
        assert!(track(160., 174., 0., 0.).is_none());
        let end = track(460., 474., 8200., -8200.).unwrap();
        assert!((end.start + end.thumb - 460.).abs() < 0.01);
        assert!((end.start * end.factor - 8200.).abs() < 0.01);
        assert_eq!(
            rect([500., 420.], [150., 130.]).bounds(),
            [150., 130., 500., 420.]
        );
    }
}
