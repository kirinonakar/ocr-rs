use super::{components::*, state::*};
use gpui::{
    Context, Div, ExternalPaths, FontWeight, KeyDownEvent, MouseButton, Window, div, img,
    prelude::*, px, rgb,
};
use ocr_rs::inference::{Device, Mode};
use ocr_rs::locale::tr;
use ocr_rs::message;

pub const TOOLBAR: f32 = 64.;
pub const HEAD: f32 = 52.;
pub const FOOT: f32 = 33.;
pub const TABS: f32 = 43.;
pub const SPLIT: f32 = 0.5;

pub fn mode_name(mode: Mode) -> &'static str {
    match mode {
        Mode::Auto => tr("자동 분석", "Auto layout"),
        Mode::Text => tr("텍스트", "Text"),
        Mode::Spotting => tr("글줄 인식", "Text spotting"),
        Mode::Formula => tr("수식", "Formula"),
        Mode::Chart => tr("그래프", "Chart"),
        Mode::Table => tr("표", "Table"),
        Mode::Seal => tr("도장", "Seal"),
    }
}
pub fn device_name(device: Device) -> &'static str {
    match device {
        Device::Auto => tr("자동", "Auto"),
        Device::Cpu => "CPU",
        Device::Gpu => "GPU",
    }
}

impl Workspace {
    fn toolbar(&self, width: f32, cx: &mut Context<Self>) -> impl IntoElement {
        let pal = self.ui.theme.palette();
        let idle = self.busy.is_none();
        let compact = width < 1140.;
        let pending = self.pending();
        let run_label = if self.entries.len() > 1 {
            if pending == 0 {
                tr("인식 완료", "Completed").to_owned()
            } else {
                message!("인식 ({pending})", "Run ({pending})")
            }
        } else if self.settings.translate.is_some()
            && self.current().is_some_and(|e| e.complete(None))
        {
            tr("번역 재시도", "Retry translation").to_owned()
        } else if pending > 0 && self.current().is_some_and(|e| e.doc.is_some()) {
            tr("이어 인식", "Resume").to_owned()
        } else if self.can_save_all() {
            tr("다시 인식", "Run again").to_owned()
        } else {
            tr("OCR 실행", "Run OCR").into()
        };
        row()
            .id("toolbar")
            .flex_none()
            .h(px(TOOLBAR))
            .px(px(if compact { 10. } else { 20. }))
            .gap(px(if compact { 5. } else { 10. }))
            .border_b_1()
            .border_color(rgb(pal.divider))
            .child(
                press("about", Action::Toggle(Menu::About), true, cx)
                    .gap(px(9.))
                    .pr(px(if compact { 0. } else { 12. }))
                    .rounded(px(7.))
                    .hover(move |d| d.bg(rgb(pal.pale)))
                    .child(img(self.logo.clone()).size(px(33.)))
                    .when(!compact, |d| {
                        d.child(
                            label("ocr-rs", 21., pal.ink)
                                .font_family("Segoe UI")
                                .font_weight(FontWeight::BOLD),
                        )
                    }),
            )
            .child(separator(pal))
            .child(div().w(px(2.)))
            .child(button(
                pal,
                Action::Open,
                Some(Icon::File),
                tr("파일 열기", "Open files"),
                Style::Outline,
                idle,
                cx,
            ))
            .child(
                square(
                    pal,
                    "recent-files",
                    Action::Toggle(Menu::Recent),
                    Icon::Down,
                    idle,
                    cx,
                )
                .ml(px(-8.)),
            )
            .child(button(
                pal,
                Action::Folder,
                Some(Icon::Folder),
                tr("폴더 추가", "Add folder"),
                Style::Quiet,
                idle,
                cx,
            ))
            .child(separator(pal))
            .child(
                button(
                    pal,
                    Action::Toggle(Menu::Mode),
                    Some(Icon::Layers),
                    mode_name(self.settings.mode),
                    Style::Quiet,
                    idle,
                    cx,
                )
                .px(px(if compact { 6. } else { 12. }))
                .child(icon(Icon::Down, 14., pal.muted)),
            )
            .child(
                button(
                    pal,
                    Action::Toggle(Menu::Device),
                    Some(Icon::Cpu),
                    device_name(self.settings.device),
                    Style::Quiet,
                    idle,
                    cx,
                )
                .px(px(if compact { 6. } else { 12. }))
                .child(icon(Icon::Down, 14., pal.muted)),
            )
            .child(
                press("translate", Action::ToggleTranslation, idle, cx)
                    .h(px(35.))
                    .px(px(8.))
                    .gap(px(7.))
                    .rounded(px(7.))
                    .hover(move |d| d.bg(rgb(pal.hover)))
                    .child(label(tr("번역", "Translate"), 13., pal.ink))
                    .child(
                        row()
                            .w(px(30.))
                            .h(px(18.))
                            .px(px(3.))
                            .rounded(px(9.))
                            .bg(rgb(if self.options.translation_enabled {
                                pal.accent
                            } else {
                                pal.muted
                            }))
                            .when(self.options.translation_enabled, |d| d.justify_end())
                            .child(div().size(px(12.)).rounded(px(6.)).bg(rgb(0xffffff))),
                    ),
            )
            .child(spacer())
            .child(
                square(
                    pal,
                    "preferences",
                    Action::Toggle(Menu::Interface),
                    Icon::Gear,
                    true,
                    cx,
                )
                .size(px(33.)),
            )
            .child(
                press("models", Action::Toggle(Menu::Models), idle, cx)
                    .h(px(35.))
                    .px(px(10.))
                    .gap(px(8.))
                    .rounded(px(7.))
                    .hover(move |d| d.bg(rgb(pal.pale)))
                    .child(dot(if self.ready { pal.green } else { pal.warning }))
                    .child(label(
                        if self.ready {
                            tr("모델 관리", "Models")
                        } else {
                            tr("모델 설치", "Get models")
                        },
                        13.,
                        pal.secondary,
                    )),
            )
            .child(if idle {
                button(
                    pal,
                    Action::Run,
                    Some(Icon::Scan),
                    &run_label,
                    Style::Solid,
                    !self.entries.is_empty() && (self.entries.len() == 1 || pending > 0),
                    cx,
                )
                .px(px(17.))
                .h(px(37.))
            } else {
                button(
                    pal,
                    Action::Cancel,
                    Some(Icon::Stop),
                    tr("작업 취소", "Cancel"),
                    Style::Danger,
                    true,
                    cx,
                )
            })
            .child(
                square(
                    pal,
                    "run-options",
                    Action::Toggle(Menu::Run),
                    Icon::Down,
                    idle && !self.entries.is_empty(),
                    cx,
                )
                .size(px(37.))
                .ml(px(-8.)),
            )
    }

    fn file_tabs(&self, cx: &mut Context<Self>) -> impl IntoElement {
        let pal = self.ui.theme.palette();
        let idle = self.busy.is_none();
        let mut tabs = row()
            .id("tab-scroll")
            .h_full()
            .min_w(px(0.))
            .flex_1()
            .overflow_x_scroll()
            .track_scroll(&self.tabs);
        for (i, entry) in self.entries.iter().enumerate() {
            let selected = i == self.selected;
            let document = entry
                .path
                .extension()
                .is_some_and(|s| s.eq_ignore_ascii_case("pdf"))
                || ocr_rs::batch::archive(&entry.path);
            let color = if entry.error.is_some() {
                pal.red
            } else if selected {
                pal.accent
            } else {
                pal.secondary
            };
            let tab = press(("tab", i), Action::Select(i), true, cx)
                .on_mouse_down(
                    MouseButton::Right,
                    cx.listener(move |this, event: &gpui::MouseDownEvent, window, cx| {
                        cx.stop_propagation();
                        let x = f32::from(event.position.x) as u32;
                        this.act(Action::Toggle(Menu::FileTab { index: i, x }), window, cx);
                    }),
                )
                .h_full()
                .px(px(13.))
                .max_w(px(243.))
                .gap(px(8.))
                .border_r_1()
                .border_b_2()
                .border_color(rgb(if selected { pal.accent } else { pal.backdrop }))
                .bg(rgb(if selected { pal.surface } else { pal.pale }))
                .hover(move |d| d.bg(rgb(pal.surface)))
                .child(icon(
                    if document { Icon::Doc } else { Icon::Bitmap },
                    15.,
                    color,
                ))
                .child(
                    label(entry.name(), 13., color)
                        .min_w(px(0.))
                        .truncate()
                        .when(selected, |l| l.font_weight(FontWeight::SEMIBOLD)),
                )
                .when(entry.complete(self.settings.translate.as_ref()), |t| {
                    t.child(icon(Icon::Check, 14., pal.green))
                })
                .when(entry.error.is_some(), |t| {
                    t.child(icon(Icon::Alert, 14., pal.red))
                })
                .when(entry.running, |t| {
                    t.child(icon(Icon::Spinner, 14., pal.accent))
                })
                .when(idle, |t| {
                    t.child(
                        square(pal, "close", Action::Remove(i), Icon::Close, true, cx)
                            .size(px(20.)),
                    )
                });
            tabs = tabs.child(tab);
        }
        row()
            .id("files")
            .h(px(TABS))
            .flex_none()
            .bg(rgb(pal.pale))
            .border_b_1()
            .border_color(rgb(pal.divider))
            .child(
                press("file-list", Action::Toggle(Menu::Files), true, cx)
                    .gap(px(7.))
                    .px(px(15.))
                    .h_full()
                    .hover(move |d| d.bg(rgb(pal.selected)))
                    .child(icon(Icon::List, 16., pal.secondary))
                    .child(label(self.entries.len().to_string(), 13., pal.secondary))
                    .child(icon(Icon::Down, 13., pal.secondary)),
            )
            .child(separator(pal))
            .child(tabs)
            .child(separator(pal))
            .child(
                button(
                    pal,
                    Action::Toggle(Menu::Batch),
                    Some(Icon::Stack),
                    tr("일괄 작업", "Batch"),
                    Style::Blue,
                    idle,
                    cx,
                )
                .mx(px(10.))
                .h(px(30.))
                .bg(rgb(pal.pale))
                .child(icon(Icon::Down, 13., pal.accent)),
            )
    }

    fn footer(&self) -> Div {
        let pal = self.ui.theme.palette();
        let (state, indicator) = if self.model_error.is_some() {
            (tr("모델 오류", "Model error"), pal.red)
        } else if self.backend.is_some() {
            (tr("준비됨", "Ready"), pal.green)
        } else if !self.ready {
            (tr("설치 필요", "Install models"), pal.warning)
        } else {
            (tr("로딩 중", "Loading"), pal.accent)
        };
        let message = if self.error || self.busy.is_some() {
            &self.message
        } else if let Some(err) = &self.model_error {
            err
        } else if self.loading.is_some() && self.ready {
            &self.load_message
        } else if self.message.is_empty() && self.page().is_some() {
            tr(
                "원본을 드래그해 부분 재인식",
                "Drag on the original to retry a region",
            )
        } else {
            &self.message
        };
        row()
            .h(px(FOOT))
            .flex_none()
            .px(px(17.))
            .gap(px(9.))
            .border_t_1()
            .border_color(rgb(pal.divider))
            .child(dot(indicator))
            .child(
                label(state, 12., indicator)
                    .font_weight(FontWeight::SEMIBOLD)
                    .flex_none(),
            )
            .child(separator(pal))
            .when_some(self.progress, |d, (i, n)| {
                d.child(label(format!("{i} / {n}"), 12., pal.accent).flex_none())
            })
            .child(
                label(
                    message,
                    12.,
                    if self.error { pal.red } else { pal.secondary },
                )
                .flex_1()
                .min_w(px(0.))
                .truncate(),
            )
            .when_some(self.displayed_preview(), |d, p| {
                d.child(label(format!("{} × {} px", p.width, p.height), 12., pal.muted).flex_none())
                    .child(separator(pal))
            })
            .when_some(self.backend.as_ref(), |d, b| {
                d.child(label(b, 12., pal.muted).max_w(px(220.)).truncate())
                    .child(separator(pal))
            })
            .child(icon(Icon::Shield, 14., pal.muted))
            .child(label(tr("로컬 처리", "On device"), 12., pal.muted).flex_none())
            .child(separator(pal))
            .child(
                label(
                    "PaddleOCR-VL 1.8  ·  PP-DocLayoutV4  ·  PP-OCRv6",
                    12.,
                    pal.muted,
                )
                .font_family("Segoe UI")
                .flex_none(),
            )
    }
}

impl Render for Workspace {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let pal = self.ui.theme.palette();
        let size = window.viewport_size();
        let w = f32::from(size.width);
        let h = f32::from(size.height);
        let tabs = if self.entries.is_empty() { 0. } else { TABS };
        // The original pane includes the one-pixel divider.
        let left = (w + 1.) * SPLIT;
        if self.tab == Tab::Html && self.page().is_some() {
            // Also restore alignment after changing tabs or finishing OCR.
            self.result_scroll.set_offset(self.preview_scroll.offset());
        }
        let height = h - TOOLBAR - FOOT - tabs - HEAD;
        let original = self.preview_panel(left, height, cx);
        let results = self.results_panel(w - left, height, cx);
        col()
            .id("workspace")
            .relative()
            .size_full()
            .overflow_hidden()
            .bg(rgb(pal.surface))
            .text_color(rgb(pal.ink))
            .font(document_font())
            .text_size(px(14.))
            .track_focus(&self.focus)
            .on_mouse_move(cx.listener(Workspace::move_pointer))
            .on_mouse_up(MouseButton::Left, cx.listener(Workspace::release_pointer))
            .on_mouse_up_out(MouseButton::Left, cx.listener(Workspace::release_pointer))
            .on_key_down(
                cx.listener(|this, event: &KeyDownEvent, window, cx| this.key(event, window, cx)),
            )
            .on_drop(cx.listener(|this, paths: &ExternalPaths, _, cx| {
                this.discover(paths.paths().to_vec(), cx)
            }))
            .child(self.toolbar(w, cx))
            .when(!self.entries.is_empty(), |d| d.child(self.file_tabs(cx)))
            .child(
                div()
                    .flex()
                    .flex_1()
                    .min_h(px(0.))
                    .overflow_hidden()
                    .child(original)
                    .child(results),
            )
            .child(self.footer())
            .when_some(self.menu, |d, m| d.child(self.menu_view(m, w, h, tabs, cx)))
            .when(self.password.is_some(), |d| {
                d.child(self.password_view(w, h, cx))
            })
    }
}
