use super::interaction::Pane;
use super::preferences::Palette;
use super::{components::*, preferences::Theme, state::*, view::HEAD};
use gpui::{
    Context, Div, FontWeight, PathBuilder, canvas, div, img, point, prelude::*, px, rgb, rgba,
};
use gpui::{CursorStyle, MouseButton, MouseDownEvent};
use ocr_rs::Quad;
use ocr_rs::locale::tr;

pub fn box_name(b: Boxes) -> &'static str {
    match b {
        Boxes::Off => tr("박스 끔", "Off"),
        Boxes::Lines => tr("글줄", "Lines"),
        Boxes::Regions => tr("영역", "Regions"),
        Boxes::Characters => tr("글자", "Characters"),
    }
}

pub fn kind_style(pal: Palette, kind: &str) -> (&'static str, Icon, u32) {
    match kind {
        "doc_title" | "paragraph_title" => (tr("제목", "Heading"), Icon::Text, pal.title),
        "table" => (tr("표", "Table"), Icon::Table, pal.table),
        "display_formula" | "inline_formula" => (tr("수식", "Formula"), Icon::Formula, pal.formula),
        "chart" => (tr("그래프", "Chart"), Icon::Chart, pal.chart),
        "figure_title" => (tr("캡션", "Caption"), Icon::Doc, pal.muted),
        "header" => (tr("머리말", "Header"), Icon::Text, pal.muted),
        "footer" => (tr("꼬리말", "Footer"), Icon::Text, pal.muted),
        "number" => (tr("페이지 번호", "Page number"), Icon::Doc, pal.muted),
        "image" | "header_image" | "footer_image" => {
            (tr("이미지", "Image"), Icon::Bitmap, pal.chart)
        }
        "seal" => (tr("도장", "Seal"), Icon::Scan, pal.red),
        "vertical_text" => (tr("세로쓰기", "Vertical text"), Icon::Text, pal.accent),
        "footnote" | "vision_footnote" => (tr("각주", "Footnote"), Icon::List, pal.muted),
        _ => (tr("본문", "Text"), Icon::Text, pal.accent),
    }
}

fn draw_regions(shapes: Vec<(Quad, u32, bool)>, w: f32, h: f32) -> impl IntoElement {
    canvas(
        |_, _, _| (),
        move |bounds, _, window, _| {
            for (quad, color, selected) in shapes {
                let stamps = quad.0.map(|[x, y]| {
                    bounds.origin + point(bounds.size.width * (x / w), bounds.size.height * (y / h))
                });
                let mut edge = PathBuilder::stroke(px(if selected { 2. } else { 1.15 }));
                let mut fill = PathBuilder::fill();
                for path in [&mut edge, &mut fill] {
                    path.move_to(stamps[0]);
                    for p in &stamps[1..] {
                        path.line_to(*p);
                    }
                    path.close();
                }
                if selected && let Ok(path) = fill.build() {
                    window.paint_path(path, rgba((color << 8) | 0x30));
                }
                if let Ok(path) = edge.build() {
                    window.paint_path(
                        path,
                        rgba((color << 8) | if selected { 0xff } else { 0xb4 }),
                    );
                }
            }
        },
    )
    .absolute()
    .inset_0()
    .size_full()
}

impl Workspace {
    fn empty_original(&self, cx: &mut Context<Self>) -> impl IntoElement {
        let pal = self.ui.theme.palette();
        let enabled = self.busy.is_none();
        let artwork =
            div()
                .relative()
                .w(px(118.))
                .h(px(110.))
                .child(
                    div()
                        .absolute()
                        .left(px(8.))
                        .top(px(15.))
                        .w(px(100.))
                        .h(px(82.))
                        .rounded(px(23.))
                        .bg(rgb(pal.selected)),
                )
                .child(
                    div()
                        .absolute()
                        .left(px(30.))
                        .top(px(9.))
                        .w(px(59.))
                        .h(px(84.))
                        .rounded(px(8.))
                        .border_1()
                        .border_color(rgb(pal.art_stroke))
                        .bg(rgb(pal.surface))
                        .shadow_sm()
                        .child(
                            col().p(px(10.)).pt(px(17.)).gap(px(7.)).children(
                                [27., 36., 31., 37., 23.].map(|w| {
                                    div().rounded(px(2.)).w(px(w)).h(px(4.)).bg(rgb(pal.art))
                                }),
                            ),
                        ),
                )
                .child(
                    div()
                        .absolute()
                        .left(px(12.))
                        .top(px(49.))
                        .w(px(94.))
                        .h(px(3.))
                        .bg(rgb(pal.accent))
                        .rounded_full(),
                )
                .child(
                    row()
                        .absolute()
                        .right(px(9.))
                        .bottom(px(8.))
                        .size(px(32.))
                        .rounded_full()
                        .bg(rgb(pal.accent))
                        .justify_center()
                        .child(icon(Icon::Add, 20., 0xffffff)),
                );
        col()
            .id("open-area")
            .flex_1()
            .min_h(px(0.))
            .bg(rgb(pal.backdrop))
            .p(px(24.))
            .child(
                col()
                    .size_full()
                    .items_center()
                    .justify_center()
                    .bg(rgb(pal.pale))
                    .rounded(px(13.))
                    .border_1()
                    .border_dashed()
                    .border_color(rgb(pal.art_stroke))
                    .child(artwork)
                    .child(
                        label(
                            tr(
                                "PDF, 이미지 또는 ZIP을 끌어 놓으세요",
                                "Drop PDFs, images or ZIPs here",
                            ),
                            20.,
                            pal.ink,
                        )
                        .font_weight(FontWeight::BOLD)
                        .mt(px(14.)),
                    )
                    .child(
                        label(
                            tr(
                                "여러 파일, 폴더, ZIP을 한 번에 추가할 수 있습니다",
                                "Add multiple files, folders or ZIPs at once.",
                            ),
                            14.,
                            pal.muted,
                        )
                        .mt(px(9.)),
                    )
                    .child(
                        row()
                            .gap(px(10.))
                            .mt(px(25.))
                            .child(
                                button(
                                    pal,
                                    Action::Open,
                                    Some(Icon::File),
                                    tr("파일 선택", "Choose files"),
                                    Style::Solid,
                                    enabled,
                                    cx,
                                )
                                .h(px(39.))
                                .px(px(17.)),
                            )
                            .child(
                                button(
                                    pal,
                                    Action::Folder,
                                    Some(Icon::Folder),
                                    tr("폴더 선택", "Choose folder"),
                                    Style::Outline,
                                    enabled,
                                    cx,
                                )
                                .h(px(39.))
                                .px(px(17.)),
                            ),
                    )
                    .child(
                        label(
                            "PDF   ·   PNG   ·   JPG   ·   WebP   ·   AVIF   ·   TIFF   ·   BMP   ·   GIF",
                            12.,
                            pal.muted,
                        )
                        .font_family("Segoe UI")
                        .mt(px(24.)),
                    ),
            )
    }

    fn paper(&self, w: f32, h: f32, cx: &mut Context<Self>) -> impl IntoElement {
        let Some(original) = self.displayed_preview() else {
            return div().into_any_element();
        };
        let mut paper = div()
            .relative()
            .flex_none()
            .w(px(w))
            .h(px(h))
            .bg(rgb(0xffffff))
            .shadow_md()
            .child(
                img(original.image.clone())
                    .size_full()
                    .object_fit(gpui::ObjectFit::Fill),
            );
        if self.preview.is_none() {
            return paper.into_any_element();
        }
        if let Some(page) = self.page()
            && self.boxes != Boxes::Off
        {
            let source_w = page.width as f32;
            let source_h = page.height as f32;
            let mut shapes = Vec::new();

            for (index, block) in page.blocks.iter().enumerate() {
                let color = kind_style(Theme::Light.palette(), &block.kind).2;
                let selected = Some(index) == self.selected_block;
                let mut outline = |q| shapes.push((q, color, selected));
                let lines = block.source_lines();
                if self.boxes == Boxes::Regions || lines.is_empty() || block.is_formula() {
                    outline(block.quad);
                } else {
                    for line in lines {
                        if self.boxes == Boxes::Characters {
                            for (_, ch, q) in line.characters() {
                                if !ch.is_whitespace() && q.valid() {
                                    outline(q);
                                }
                            }
                        } else {
                            outline(line.quad);
                        }
                    }
                }
            }
            paper = paper.child(draw_regions(shapes, source_w, source_h));
        }
        if let Some(selection) = self.interaction.selection
            && let Some(page) = self.page()
        {
            let [x, y, r, b] = selection.bounds();
            let sx = w / page.width as f32;
            let sy = h / page.height as f32;
            paper = paper.child(
                div()
                    .absolute()
                    .left(px(x * sx))
                    .top(px(y * sy))
                    .w(px((r - x) * sx))
                    .h(px((b - y) * sy))
                    .border_2()
                    .border_color(rgb(0x0766ff))
                    .bg(rgba(0x287af425)),
            );
        }
        let bounds = self.interaction.paper.clone();
        paper
            .id("original-paper")
            .when(self.page().is_some(), |p| p.cursor(CursorStyle::Crosshair))
            .child(
                canvas(move |rect, _, _| bounds.set(rect), |_, _, _, _| {})
                    .absolute()
                    .inset_0()
                    .size_full(),
            )
            .on_mouse_down(
                MouseButton::Left,
                cx.listener(|this, e: &MouseDownEvent, _, cx| this.begin_selection(e.position, cx)),
            )
            .into_any_element()
    }

    pub fn preview_panel(&mut self, width: f32, height: f32, cx: &mut Context<Self>) -> Div {
        let pal = self.ui.theme.palette();
        let displayed = self.displayed_preview();
        let has = displayed.is_some();
        let (number, count) = self.current().map_or((0, 0), |e| (e.number, e.count));
        let (mut w, mut h, mut percent) = (0., 0., 0);
        let (vw, vh) = ((width - 41.).max(10.), (height - 40.).max(10.));
        if let Some(p) = displayed {
            let ratio = if self.zoom == 0 {
                (vw / p.width as f32).min(vh / p.height as f32).min(1.)
            } else {
                self.zoom as f32 / 100.
            };
            w = (ratio * p.width as f32).round();
            h = (ratio * p.height as f32).round();
            percent = (ratio * 100.).round() as i32;
            self.preview_size = (w, h);
        }
        let bar = row()
            .h(px(HEAD))
            .px(px(16.))
            .gap(px(6.))
            .border_b_1()
            .border_color(rgb(pal.divider))
            .flex_none()
            .child(title(pal, tr("원본", "Original")))
            .child(square(
                pal,
                "paste-image",
                Action::PasteImage,
                Icon::Paste,
                self.busy.is_none(),
                cx,
            ))
            .when(self.current().is_some_and(|e| e.undo.is_some()), |r| {
                r.child(square(
                    pal,
                    "undo",
                    Action::Undo,
                    Icon::Undo,
                    self.busy.is_none(),
                    cx,
                ))
            })
            .child(spacer())
            .when(number > 0, |r| {
                r.child(square(
                    pal,
                    "prev",
                    Action::Page(-1),
                    Icon::Left,
                    number > 1,
                    cx,
                ))
                .child(label(format!("{number} / {count}"), 13., pal.secondary).flex_none())
                .child(square(
                    pal,
                    "next",
                    Action::Page(1),
                    Icon::Right,
                    number < count,
                    cx,
                ))
                .child(separator(pal))
            })
            .child(
                button(
                    pal,
                    Action::Toggle(Menu::Boxes),
                    Some(Icon::Boxes),
                    box_name(self.boxes),
                    if self.boxes == Boxes::Off {
                        Style::Quiet
                    } else {
                        Style::Selected
                    },
                    has,
                    cx,
                )
                .h(px(29.))
                .px(px(8.))
                .child(icon(Icon::Down, 12., pal.accent)),
            )
            .child(separator(pal))
            .child(square(
                pal,
                "zoom-out",
                Action::Zoom(-1),
                Icon::Minus,
                has && percent > 1,
                cx,
            ))
            .child(
                label(
                    if has {
                        format!("{percent}%")
                    } else {
                        tr("맞춤", "Fit").into()
                    },
                    12.,
                    pal.secondary,
                )
                .flex_none()
                .min_w(px(35.))
                .text_center(),
            )
            .child(square(
                pal,
                "zoom-in",
                Action::Zoom(1),
                Icon::Plus,
                has && percent < 500,
                cx,
            ))
            .child(square(pal, "fit", Action::Fit, Icon::Fit, has, cx));
        let panel = col()
            .flex_none()
            .w(px(width))
            .h_full()
            .min_h(px(0.))
            .border_r_1()
            .border_color(rgb(pal.divider))
            .child(bar);
        if self.entries.is_empty() {
            return panel.child(self.empty_original(cx));
        }
        if !has {
            let error = self.preview_error.as_ref();
            return panel.child(
                col()
                    .size_full()
                    .items_center()
                    .justify_center()
                    .bg(rgb(pal.backdrop))
                    .gap(px(13.))
                    .p(px(24.))
                    .child(icon(
                        if error.is_some() {
                            Icon::Alert
                        } else {
                            Icon::Doc
                        },
                        33.,
                        pal.muted,
                    ))
                    .child(label(
                        error.map_or(tr("페이지 불러오는 중…", "Loading page…"), |e| e.as_str()),
                        14.,
                        pal.secondary,
                    )),
            );
        }
        let scroll = div()
            .id("paper-scroll")
            .flex_1()
            .min_h(px(0.))
            .overflow_scroll()
            .track_scroll(&self.preview_scroll)
            .on_scroll(cx.listener(|s, e, w, cx| s.wheel(Pane::Original, e, w, cx)))
            .bg(rgb(pal.backdrop))
            .child(
                super::interaction::paper_frame(w, h, width - 1., height)
                    .child(self.paper(w, h, cx)),
            );
        panel
            .relative()
            .child(self.with_scrollbars(scroll, Pane::Original, w > width - 1., cx))
            .when(
                self.interaction.selection.is_some() && !self.interaction.selecting(),
                |p| p.child(self.selection_toolbar(cx)),
            )
    }
}
