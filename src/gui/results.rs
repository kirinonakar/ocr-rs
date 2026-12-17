use super::preferences::Palette;
use super::{components::*, preview::kind_style, state::*, view::HEAD};
use gpui::{Context, Div, FontWeight, div, prelude::*, px, rgb};
use ocr_rs::Block;
use ocr_rs::locale::tr;

pub(super) fn result_body(pal: Palette, block: &Block) -> Div {
    let is_data = matches!(block.kind.as_str(), "table" | "chart") && block.text.contains('\t');
    if is_data {
        let rows = block
            .text
            .lines()
            .map(|s| s.split('\t').collect::<Vec<_>>())
            .collect::<Vec<_>>();
        let cols = rows.iter().map(Vec::len).max().unwrap_or(0);
        if cols <= 12 && rows.len() <= 80 {
            let mut grid = col()
                .w_full()
                .rounded(px(6.))
                .overflow_hidden()
                .border_1()
                .border_color(rgb(pal.divider));
            for (i, cells) in rows.iter().enumerate() {
                let mut line = div()
                    .flex()
                    .w_full()
                    .when(i == 0, |d| {
                        d.bg(rgb(pal.pale)).font_weight(FontWeight::SEMIBOLD)
                    })
                    .when(i > 0, |d| d.border_t_1().border_color(rgb(pal.divider)));
                for j in 0..cols {
                    let value = cells.get(j).copied().unwrap_or("");
                    let cell = row().flex_wrap().children(
                        ocr_rs::math::runs(value, false)
                            .into_iter()
                            .map(|run| match run {
                                ocr_rs::math::Run::Text(t) if ocr_rs::inline::has_ruby(t) => {
                                    super::rich::scripted(t, pal)
                                }
                                ocr_rs::math::Run::Text(t) => label(t, 13., pal.ink),
                                ocr_rs::math::Run::Math(t) => {
                                    super::rich::equation(t, 52., pal, false)
                                }
                            }),
                    );
                    line = line.child(
                        cell.flex_1()
                            .min_w(px(0.))
                            .px(px(9.))
                            .py(px(6.))
                            .when(j > 0, |v| v.border_l_1().border_color(rgb(pal.divider))),
                    );
                }
                grid = grid.child(line);
            }
            return grid;
        }
    }
    if ocr_rs::inline::has_ruby(&block.text) {
        return col().w_full().children(
            block
                .text
                .lines()
                .map(|line| super::rich::scripted(line, pal)),
        );
    }
    match block.kind.as_str() {
        "doc_title" | "paragraph_title" => label(&block.text, 17., pal.ink)
            .font_weight(FontWeight::BOLD)
            .line_height(px(27.)),
        "display_formula" | "inline_formula" => label(&block.text, 15., pal.formula)
            .rounded(px(6.))
            .bg(rgb(pal.formula_bg))
            .p(px(12.)),
        _ => label(&block.text, 15., pal.ink)
            .line_height(px(25.))
            .whitespace_normal(),
    }
}

impl Workspace {
    fn result_rows(&self, width: f32, cx: &mut Context<Self>) -> gpui::AnyElement {
        let pal = self.ui.theme.palette();
        let Some(page) = self.page() else {
            return div().into_any_element();
        };
        if self.tab == Tab::Markdown {
            return col()
                .id("markdown")
                .font(self.output_font())
                .flex_1()
                .min_h(px(0.))
                .overflow_y_scroll()
                .track_scroll(&self.result_scroll)
                .gap(px(14.))
                .p(px(24.))
                .children(page.blocks.iter().map(|b| {
                    super::rich::markdown(
                        &b.display_with_ruby_hidden(self.options.exclude_ruby),
                        pal,
                        width - 56.,
                    )
                    .flex_none()
                }))
                .into_any_element();
        }
        let mut body = col()
            .id("results")
            .font(self.output_font())
            .flex_1()
            .min_h(px(0.))
            .overflow_y_scroll()
            .track_scroll(&self.result_scroll);
        let editing = self
            .editing
            .as_ref()
            .map(|editing| (editing.index, editing.editor.clone()));
        for (i, block) in page.blocks.iter().enumerate() {
            let (name, symbol, color) = kind_style(pal, &block.kind);
            let selected = Some(i) == self.selected_block;
            let in_place = editing
                .as_ref()
                .and_then(|(index, editor)| (*index == i).then(|| editor.clone()));
            let top = row()
                .gap(px(7.))
                .mb(px(7.))
                .w_full()
                .child(
                    label(format!("{:02}", i + 1), 12., pal.muted)
                        .font_family("Segoe UI")
                        .font_weight(FontWeight::SEMIBOLD),
                )
                .child(icon(symbol, 14., color))
                .child(label(name, 12., color).font_weight(FontWeight::SEMIBOLD))
                .child(spacer())
                .child(
                    square(
                        pal,
                        "edit-block",
                        Action::EditBlock(i),
                        Icon::Pen,
                        self.busy.is_none(),
                        cx,
                    )
                    .aria_label(tr("편집", "Edit"))
                    .size(px(23.)),
                )
                .child(
                    square(
                        pal,
                        "delete-block",
                        Action::DeleteBlock(i),
                        Icon::Trash,
                        self.busy.is_none(),
                        cx,
                    )
                    .aria_label(tr("삭제", "Delete"))
                    .size(px(23.)),
                )
                .child(
                    square(
                        pal,
                        "copy-block",
                        Action::CopyBlock(i),
                        Icon::Copy,
                        true,
                        cx,
                    )
                    .size(px(23.)),
                );
            let content = col()
                .w_full()
                .px(px(20.))
                .pt(px(12.))
                .pb(px(17.))
                .border_b_1()
                .border_color(rgb(pal.divider))
                .child(top)
                .child(match &in_place {
                    Some(editor) => div()
                        .w_full()
                        .pt(px(6.))
                        .child(editor.clone())
                        .into_any_element(),
                    None => result_body(
                        pal,
                        &block.display_with_ruby_hidden(self.options.exclude_ruby),
                    )
                    .into_any_element(),
                });
            body = body.child(match in_place {
                Some(_) => col()
                    .w_full()
                    .bg(rgb(pal.selected))
                    .border_l(px(3.))
                    .border_color(rgb(color))
                    .child(content)
                    .into_any_element(),
                None => press(("result", i), Action::SelectBlock(i, false), true, cx)
                    .flex_col()
                    .items_start()
                    .w_full()
                    .bg(rgb(if selected { pal.selected } else { pal.surface }))
                    .when(!selected, |d| d.hover(move |d| d.bg(rgb(pal.hover))))
                    .border_l(px(3.))
                    .border_color(rgb(if selected { color } else { pal.surface }))
                    .child(content)
                    .into_any_element(),
            });
        }
        if page.blocks.is_empty() {
            body = body.child(
                label(
                    tr("인식된 글자가 없습니다", "No text detected"),
                    14.,
                    pal.muted,
                )
                .p(px(24.)),
            );
        }
        for warning in &page.warnings {
            body = body.child(
                label(warning, 13., pal.warning)
                    .bg(rgb(pal.warning_bg))
                    .p(px(12.))
                    .flex_none(),
            );
        }
        body.into_any_element()
    }

    fn empty_results(&self, cx: &mut Context<Self>) -> Div {
        let pal = self.ui.theme.palette();
        let base = col()
            .flex_1()
            .items_center()
            .justify_center()
            .gap(px(12.))
            .px(px(26.))
            .text_center();
        if let Some(e) = self.current().and_then(|e| e.error.as_ref()) {
            return base
                .child(icon(Icon::Alert, 37., pal.red))
                .child(title(
                    pal,
                    tr("인식할 수 없습니다", "Unable to recognize this document"),
                ))
                .child(label(e, 14., pal.muted));
        }
        if let Some(error) = &self.model_error {
            return base
                .child(icon(Icon::Alert, 37., pal.red))
                .child(title(
                    pal,
                    tr("모델을 불러오지 못했습니다", "Model loading failed"),
                ))
                .child(label(error, 13., pal.secondary).line_clamp(5))
                .child(button(
                    pal,
                    Action::Toggle(Menu::Models),
                    Some(Icon::Layers),
                    tr("모델 관리", "Models"),
                    Style::Outline,
                    true,
                    cx,
                ));
        }
        if self.ready && self.loading.is_some() {
            return base
                .child(icon(Icon::Cpu, 37., pal.accent))
                .child(title(pal, tr("모델을 불러오고 있습니다", "Loading models")))
                .child(label(&self.load_message, 13., pal.secondary));
        }
        if !self.ready {
            return base.child(row().size(px(68.)).rounded(px(19.)).bg(rgb(pal.selected)).justify_center().child(icon(Icon::Download,32.,pal.accent)))
                .child(label(tr("첫 인식을 위한 모델 설치", "Set up OCR"),18.,pal.ink).font_weight(FontWeight::BOLD))
                .child(label(tr("PaddleOCR-VL 1.8과 PP-DocLayoutV4를 설치하면\n인터넷 연결 없이 문서를 인식할 수 있습니다.", "Download PaddleOCR-VL 1.8 and PP-DocLayoutV4\nto recognize documents offline."),14.,pal.muted).line_height(px(23.)))
                .child(button(pal,Action::Install,Some(Icon::Download),tr("모델 다운로드  ·  2.1 GB", "Download models  ·  2.1 GB"),Style::Solid,self.busy.is_none(),cx).mt(px(10.)).h(px(39.)));
        }
        let busy = self.current().is_some_and(|e| e.running);
        let waiting = self.entries.is_empty();
        let art = col()
            .w(px(77.))
            .h(px(85.))
            .rounded(px(10.))
            .p(px(14.))
            .border_1()
            .border_color(rgb(pal.divider))
            .gap(px(7.))
            .relative()
            .mb(px(8.))
            .bg(rgb(pal.pale))
            .children(
                [29., 43., 40., 32., 42.]
                    .into_iter()
                    .enumerate()
                    .map(|(i, w)| {
                        div().w(px(w)).h(px(5.)).rounded(px(2.)).bg(rgb(if i == 0 {
                            pal.art
                        } else {
                            pal.divider
                        }))
                    }),
            )
            .child(
                row()
                    .absolute()
                    .bottom(px(-6.))
                    .right(px(-12.))
                    .size(px(36.))
                    .rounded(px(11.))
                    .justify_center()
                    .bg(rgb(pal.selected))
                    .child(icon(Icon::Text, 20., pal.accent)),
            );
        base.child(art)
            .child(
                label(
                    if waiting {
                        tr(
                            "인식 결과가 여기에 표시됩니다",
                            "Your results will appear here",
                        )
                    } else if busy {
                        tr("문서를 인식하고 있습니다", "Recognizing document…")
                    } else {
                        tr("인식할 준비가 됐습니다", "Ready to recognize")
                    },
                    17.,
                    pal.secondary,
                )
                .font_weight(FontWeight::SEMIBOLD),
            )
            .child(
                label(
                    if waiting {
                        tr(
                            "텍스트, 표, 수식, 그래프를 구분해\n읽는 순서대로 정리합니다.",
                            "Text, tables, formulas and charts\nwill appear in reading order.",
                        )
                    } else if busy {
                        tr(
                            "페이지별로 인식이 끝나면 결과를 볼 수 있습니다.",
                            "Each page will appear as soon as it is ready.",
                        )
                    } else {
                        tr(
                            "위에서 OCR을 실행하거나 Ctrl + Enter를 누르세요.",
                            "Click Run OCR or press Ctrl + Enter.",
                        )
                    },
                    14.,
                    pal.muted,
                )
                .line_height(px(23.)),
            )
    }

    pub fn results_panel(&mut self, width: f32, height: f32, cx: &mut Context<Self>) -> Div {
        let pal = self.ui.theme.palette();
        let can_save = self.current().is_some_and(|e| e.doc.is_some());
        let has_page = self.page().is_some();
        let narrow = width < 530.;
        let bar = row()
            .h(px(HEAD))
            .px(px(16.))
            .gap(px(6.))
            .flex_none()
            .border_b_1()
            .border_color(rgb(pal.divider))
            .child(title(pal, tr("인식 결과", "Results")))
            .when_some(self.page().filter(|_| !narrow), |d, p| {
                d.child(
                    label(format!("{}", p.blocks.len()), 12., pal.accent)
                        .px(px(6.))
                        .rounded(px(5.))
                        .bg(rgb(pal.selected)),
                )
            })
            .child(spacer())
            .when(has_page, |d| {
                let enabled = self.tab == Tab::Html;
                d.child(
                    press("html-image", Action::HtmlBackground, enabled, cx)
                        .h(px(28.))
                        .px(px(8.))
                        .gap(px(6.))
                        .rounded(px(6.))
                        .when(enabled, move |d| d.hover(move |d| d.bg(rgb(pal.pale))))
                        .child(
                            div()
                                .size(px(14.))
                                .flex_none()
                                .flex()
                                .items_center()
                                .justify_center()
                                .rounded(px(3.))
                                .border_1()
                                .border_color(rgb(if self.html_background {
                                    pal.accent
                                } else {
                                    pal.divider
                                }))
                                .when(self.html_background, |d| {
                                    d.bg(rgb(pal.accent))
                                        .child(icon(Icon::Check, 11., 0xffffff))
                                }),
                        )
                        .child(label(
                            if narrow {
                                ""
                            } else {
                                tr("원본 이미지", "Original image")
                            },
                            12.,
                            pal.secondary,
                        )),
                )
            })
            .child(
                row()
                    .rounded(px(7.))
                    .bg(rgb(pal.backdrop))
                    .p(px(3.))
                    .children(
                        [
                            (Tab::Blocks, tr("영역별", "Blocks")),
                            (Tab::Markdown, "MD"),
                            (Tab::Html, "HTML"),
                        ]
                        .map(|(tab, text)| {
                            press(text, Action::View(tab), has_page, cx)
                                .h(px(24.))
                                .px(px(9.))
                                .rounded(px(5.))
                                .when(self.tab == tab, |d| d.bg(rgb(pal.surface)).shadow_sm())
                                .child(
                                    label(
                                        text,
                                        12.,
                                        if self.tab == tab { pal.ink } else { pal.muted },
                                    )
                                    .font_weight(FontWeight::SEMIBOLD),
                                )
                        }),
                    ),
            )
            .child(
                button(
                    pal,
                    Action::Copy,
                    Some(Icon::Copy),
                    if narrow { "" } else { tr("복사", "Copy") },
                    Style::Quiet,
                    can_save,
                    cx,
                )
                .h(px(30.))
                .px(px(8.)),
            )
            .child(
                button(
                    pal,
                    Action::Toggle(Menu::Save),
                    Some(Icon::Save),
                    if narrow { "" } else { tr("저장", "Save") },
                    Style::Outline,
                    can_save && self.busy.is_none(),
                    cx,
                )
                .h(px(31.))
                .px(px(9.))
                .child(icon(Icon::Down, 12., pal.secondary)),
            );
        col()
            .flex_1()
            .min_w(px(0.))
            .min_h(px(0.))
            .h_full()
            .overflow_hidden()
            .child(bar)
            .when(has_page, |d| {
                if self.tab == Tab::Html {
                    d.child(self.positioned(width, height, cx))
                } else {
                    let body = self.result_rows(width, cx);
                    d.child(self.with_scrollbars(
                        body,
                        super::interaction::Pane::Results,
                        false,
                        cx,
                    ))
                }
            })
            .when(!has_page, |d| d.child(self.empty_results(cx)))
    }
}
