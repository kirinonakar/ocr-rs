use super::{
    components::*,
    state::{Action, Menu, Workspace},
};
use gpui::{
    Bounds, Context, Div, MouseButton, MouseDownEvent, MouseMoveEvent, MouseUpEvent, Pixels, Point,
    ScrollEvent, ScrollHandle, Window, canvas, div, point, prelude::*, px, rgb, rgba,
};
use ocr_rs::{Quad, locale::tr};
use std::{cell::Cell, rc::Rc};

#[derive(Clone, Copy, PartialEq, Eq)]
pub enum Pane {
    Original,
    Results,
}

#[derive(Default)]
pub struct Interaction {
    pub paper: Rc<Cell<Bounds<Pixels>>>,
    pub selection: Option<Quad>,
    pub result_size: (f32, f32),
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

impl Workspace {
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
            return;
        }
        if let Some(drag) = &self.interaction.scrollbar {
            let delta = component(e.position, drag.horizontal) - drag.origin;
            adjust(
                self.scroll_handle(drag.pane),
                drag.horizontal,
                drag.start - delta * drag.ratio,
            );
            cx.notify();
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

    pub fn wheel(&mut self, ev: &ScrollEvent, window: &mut Window, cx: &mut Context<Self>) {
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
        }
        cx.notify();
    }

    pub fn center_result(&self, i: usize) {
        let (w, h) = self.interaction.result_size;
        let Some(page) = self.page() else {
            return;
        };
        let Some(block) = page.blocks.get(i) else {
            return;
        };
        let [x, y] = block.quad.point(0.5, 0.5);
        let handle = &self.result_scroll;
        let area = handle.bounds().size;
        let max = handle.max_offset();
        let x =
            px((x / page.width as f32 * w + 20. - f32::from(area.width) * 0.5).max(0.)).min(max.x);
        let y = px((y / page.height as f32 * h + 20. - f32::from(area.height) * 0.5).max(0.))
            .min(max.y);
        handle.set_offset(point(-x, -y));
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
