use super::preferences::{Palette, Theme};
use super::{
    components::*,
    state::*,
    view::{HEAD, SPLIT, TOOLBAR, device_name, mode_name},
};
use gpui::{Context, Div, FontWeight, Stateful, div, img, prelude::*, px, rgb, rgba};
use ocr_rs::locale::Language;
use ocr_rs::locale::tr;
use ocr_rs::message;
use ocr_rs::{
    Format,
    inference::{Device, Mode},
};

fn outputs() -> [(Format, &'static str, Icon); 5] {
    [
        (Format::Md, "Markdown", Icon::Code),
        (
            Format::Html,
            tr("위치 보존 HTML", "Positioned HTML"),
            Icon::Layers,
        ),
        (
            Format::Pdf,
            tr("검색 가능한 PDF", "Searchable PDF"),
            Icon::Doc,
        ),
        (Format::Txt, tr("일반 텍스트", "Plain text"), Icon::Text),
        (
            Format::Json,
            tr("영역 좌표 JSON", "JSON with boxes"),
            Icon::Boxes,
        ),
    ]
}

fn item(
    pal: Palette,
    action: Action,
    caption: &str,
    symbol: Icon,
    selected: bool,
    cx: &mut Context<Workspace>,
) -> Stateful<Div> {
    let color = if selected { pal.accent } else { pal.secondary };
    press(caption.to_owned(), action, true, cx)
        .when(matches!(action, Action::Run), |d| {
            d.tooltip(shortcut_tip(pal, caption, "Ctrl+Enter"))
        })
        .w_full()
        .h(px(37.))
        .px(px(10.))
        .gap(px(10.))
        .rounded(px(6.))
        .when(selected, |d| d.bg(rgb(pal.selected)))
        .hover(move |d| d.bg(rgb(pal.backdrop)))
        .child(icon(symbol, 16., color))
        .child(label(caption, 13., color).flex_1().min_w(px(0.)).truncate())
        .when(selected, |d| d.child(icon(Icon::Check, 15., pal.accent)))
}

fn group(pal: Palette, name: &str) -> Div {
    label(name, 12., pal.muted)
        .font_weight(FontWeight::SEMIBOLD)
        .px(px(10.))
        .py(px(7.))
}

/// Label of the options item: the action, then the currently selected language.
fn translation_label(current: &str) -> String {
    format!("{} · {current}", tr("번역 언어 선택", "Translation language"))
}

impl Workspace {
    /// Modal dialog asking for the password of an encrypted PDF.
    pub fn password_view(&self, w: f32, h: f32, cx: &mut Context<Self>) -> impl IntoElement {
        let pal = self.ui.theme.palette();
        let Some(prompt) = self.password.as_ref() else {
            return div();
        };
        let name = prompt
            .path
            .file_name()
            .unwrap_or_default()
            .to_string_lossy()
            .to_string();
        let dots = "•".repeat(prompt.input.chars().count());
        div()
            .absolute()
            .inset_0()
            .size_full()
            .child(
                div()
                    .id("password-scrim")
                    .absolute()
                    .inset_0()
                    .occlude()
                    .bg(rgba(0x17263f4d))
                    .on_click(
                        cx.listener(|this, _, window, cx| this.act(Action::Dismiss, window, cx)),
                    ),
            )
            .child(
                col()
                    .id("password-panel")
                    .absolute()
                    .w(px(372.))
                    .left(px((w - 372.) / 2.))
                    .top(px((h - 236.) / 2.))
                    .rounded(px(10.))
                    .shadow_lg()
                    .border_1()
                    .border_color(rgb(pal.divider))
                    .bg(rgb(pal.surface))
                    .p(px(22.))
                    .gap(px(10.))
                    .occlude()
                    .on_click(|_, _, cx| cx.stop_propagation())
                    .child(
                        row()
                            .gap(px(8.))
                            .child(icon(Icon::Shield, 20., pal.accent))
                            .child(title(pal, tr("PDF 암호", "PDF password")))
                            .child(spacer())
                            .child(square(
                                pal,
                                "password-close",
                                Action::Dismiss,
                                Icon::Close,
                                true,
                                cx,
                            )),
                    )
                    .child(
                        label(
                            message!(
                                "{} 파일은 암호가 필요합니다.",
                                "{} requires a password.",
                                name
                            ),
                            13.,
                            pal.secondary,
                        )
                        .line_height(px(20.))
                        .truncate(),
                    )
                    .when(prompt.failed, |d| {
                        d.child(label(
                            tr("암호가 올바르지 않습니다.", "Incorrect password."),
                            12.,
                            pal.red,
                        ))
                    })
                    .child(
                        row()
                            .w_full()
                            .h(px(40.))
                            .px(px(11.))
                            .gap(px(2.))
                            .rounded(px(7.))
                            .border_1()
                            .border_color(rgb(pal.accent))
                            .bg(rgb(pal.surface))
                            .when(prompt.input.is_empty(), |d| {
                                d.child(label(
                                    tr("암호를 입력하세요", "Enter the password"),
                                    14.,
                                    pal.muted,
                                ))
                            })
                            .when(!prompt.input.is_empty(), |d| {
                                d.child(label(dots, 15., pal.ink).min_w(px(0.)).truncate())
                            })
                            .child(div().w(px(1.5)).h(px(18.)).bg(rgb(pal.accent))),
                    )
                    .child(
                        row()
                            .gap(px(8.))
                            .child(
                                label(
                                    tr(
                                        "입력한 암호는 이 세션 동안만 기억합니다.",
                                        "The password is kept for this session only.",
                                    ),
                                    11.,
                                    pal.muted,
                                )
                                .flex_1()
                                .min_w(px(0.))
                                .truncate(),
                            )
                            .child(button(
                                pal,
                                Action::Dismiss,
                                None,
                                tr("취소", "Cancel"),
                                Style::Outline,
                                true,
                                cx,
                            ))
                            .child(button(
                                pal,
                                Action::SubmitPassword,
                                None,
                                tr("열기", "Open"),
                                Style::Solid,
                                !prompt.input.is_empty(),
                                cx,
                            )),
                    ),
            )
    }

    pub fn menu_view(
        &self,
        which: Menu,
        w: f32,
        h: f32,
        tabs: f32,
        cx: &mut Context<Self>,
    ) -> impl IntoElement {
        let pal = self.ui.theme.palette();
        let modal = matches!(
            which,
            Menu::Models | Menu::Batch | Menu::About | Menu::Translate
        );
        let base = col()
            .id("popover")
            .absolute()
            .w(px(225.))
            .rounded(px(10.))
            .shadow_lg()
            .border_1()
            .border_color(rgb(pal.divider))
            .bg(rgb(pal.surface))
            .p(px(6.))
            .gap(px(2.))
            .occlude()
            .on_click(|_, _, cx| cx.stop_propagation());
        let top = px(TOOLBAR - 7.);
        let panel = match which {
            Menu::Interface => base
                .max_h(px(h - TOOLBAR))
                .overflow_y_scroll()
                .right(px(168.))
                .top(top)
                .w(px(296.))
                .child(group(pal, tr("표시 언어", "Language")))
                .child(item(
                    pal,
                    Action::SetLanguage(Language::Ko),
                    "한국어",
                    Icon::Language,
                    self.ui.language == Language::Ko,
                    cx,
                ))
                .child(item(
                    pal,
                    Action::SetLanguage(Language::En),
                    "English",
                    Icon::Language,
                    self.ui.language == Language::En,
                    cx,
                ))
                .child(group(pal, tr("테마", "Theme")))
                .child(item(
                    pal,
                    Action::SetTheme(Theme::Light),
                    tr("라이트", "Light"),
                    Icon::Sun,
                    self.ui.theme == Theme::Light,
                    cx,
                ))
                .child(item(
                    pal,
                    Action::SetTheme(Theme::Dark),
                    tr("다크", "Dark"),
                    Icon::Moon,
                    self.ui.theme == Theme::Dark,
                    cx,
                ))
                .child(group(pal, tr("인식", "Recognition")))
                .child(item(
                    pal,
                    Action::Toggle(Menu::Fonts),
                    &format!("{} · {}", tr("글꼴", "Font"), self.output_font().family),
                    Icon::Text,
                    false,
                    cx,
                ))
                .child(item(
                    pal,
                    Action::ExcludeRuby,
                    tr("루비 제외", "Hide ruby readings"),
                    Icon::Text,
                    self.options.exclude_ruby,
                    cx,
                ))
                .child(item(
                    pal,
                    Action::AutoBackground,
                    tr("자동 배경색", "Automatic background color"),
                    Icon::Bitmap,
                    self.options.auto_background,
                    cx,
                ))
                .child(item(
                    pal,
                    Action::ToggleLayoutDeform,
                    tr("자동 분석 시 문서 왜곡 보정", "Rectify pages in auto layout"),
                    Icon::Doc,
                    self.settings.use_layout_deform,
                    cx,
                ))
                .child(item(
                    pal,
                    Action::SkipPdfText,
                    tr("PDF 기존 텍스트 제외", "Skip existing PDF text"),
                    Icon::Doc,
                    self.settings.skip_pdf_text,
                    cx,
                ))
                .child(group(pal, tr("번역", "Translation")))
                .child(item(
                    pal,
                    Action::Toggle(Menu::Translate),
                    &translation_label(self.options.translation_language.as_str()),
                    Icon::Language,
                    false,
                    cx,
                ))
                .child(group(pal, tr("MCP 기본 설정", "MCP configuration")))
                .child(item(
                    pal,
                    Action::Mcp(false),
                    tr("MCP 설정 복사 · JSON", "Copy MCP config · JSON"),
                    Icon::Copy,
                    false,
                    cx,
                ))
                .child(item(
                    pal,
                    Action::Mcp(true),
                    tr("Codex 설정 복사 · TOML", "Copy Codex config · TOML"),
                    Icon::Copy,
                    false,
                    cx,
                )),
            Menu::Fonts => base
                .right(px(168.))
                .top(top)
                .w(px(320.))
                .child(group(pal, tr("결과 및 HTML 글꼴", "Result and HTML font")))
                .child(item(
                    pal,
                    Action::Font(None),
                    tr(
                        "자동 · Noto Sans CJK JP 우선",
                        "Auto · prefer Noto Sans CJK JP",
                    ),
                    Icon::Text,
                    self.options.font.is_none(),
                    cx,
                ))
                .child(
                    col()
                        .id("font-list")
                        .max_h(px(h - 205.))
                        .overflow_y_scroll()
                        .children(self.fonts.iter().enumerate().map(|(i, f)| {
                            item(
                                pal,
                                Action::Font(Some(i)),
                                f,
                                Icon::Text,
                                self.options.font.as_ref() == Some(f),
                                cx,
                            )
                        })),
                ),
            Menu::Recent => base
                .left(px(140.))
                .top(top)
                .w(px(410.))
                .child(group(pal, tr("최근 파일", "Recent files")))
                .when(self.options.recent.is_empty(), |p| {
                    p.child(
                        label(
                            tr("최근 파일이 없습니다", "No recent files"),
                            13.,
                            pal.muted,
                        )
                        .p(px(12.)),
                    )
                })
                .child(
                    col()
                        .id("recent-list")
                        .max_h(px(h - 205.))
                        .overflow_y_scroll()
                        .children(self.options.recent.iter().enumerate().map(|(i, p)| {
                            press(("recent", i), Action::Recent(i), true, cx)
                                .flex_col()
                                .items_start()
                                .p(px(7.))
                                .rounded(px(6.))
                                .hover(move |d| d.bg(rgb(pal.hover)))
                                .child(
                                    label(
                                        p.file_name().unwrap_or_default().to_string_lossy(),
                                        13.,
                                        pal.ink,
                                    )
                                    .w_full()
                                    .truncate(),
                                )
                                .child(
                                    label(p.display().to_string(), 11., pal.muted)
                                        .w_full()
                                        .truncate(),
                                )
                        })),
                )
                .when(!self.options.recent.is_empty(), |p| {
                    p.child(item(
                        pal,
                        Action::ClearRecent,
                        tr("목록 지우기", "Clear recent files"),
                        Icon::Close,
                        false,
                        cx,
                    ))
                }),
            Menu::Region => base
                .left(px(135.))
                .bottom(px(110.))
                .child(group(pal, tr("선택 영역 재인식", "Recognize selection")))
                .children(
                    [
                        (Mode::Auto, Icon::Layers),
                        (Mode::Spotting, Icon::Boxes),
                        (Mode::Text, Icon::Text),
                        (Mode::Formula, Icon::Formula),
                        (Mode::Table, Icon::Table),
                        (Mode::Chart, Icon::Chart),
                        (Mode::Seal, Icon::Scan),
                    ]
                    .map(|(m, i)| {
                        item(
                            pal,
                            Action::Retry(m),
                            mode_name(m),
                            i,
                            m == self.settings.mode,
                            cx,
                        )
                    }),
                ),
            Menu::Mode => base
                .left(px(370.))
                .top(top)
                .child(group(pal, tr("문서 분석", "Document analysis")))
                .child(item(
                    pal,
                    Action::Mode(Mode::Auto),
                    tr("자동 분석", "Auto layout"),
                    Icon::Layers,
                    self.settings.mode == Mode::Auto,
                    cx,
                ))
                .child(group(pal, tr("페이지 전체 인식", "Whole page")))
                .children(
                    [
                        (Mode::Spotting, Icon::Boxes),
                        (Mode::Text, Icon::Text),
                        (Mode::Formula, Icon::Formula),
                        (Mode::Table, Icon::Table),
                        (Mode::Chart, Icon::Chart),
                        (Mode::Seal, Icon::Scan),
                    ]
                    .map(|(m, i)| {
                        item(
                            pal,
                            Action::Mode(m),
                            mode_name(m),
                            i,
                            m == self.settings.mode,
                            cx,
                        )
                    }),
                ),
            Menu::Device => base
                .left(px(500.))
                .top(top)
                .child(group(
                    pal,
                    tr("PaddleOCR-VL 연산 장치", "PaddleOCR-VL device"),
                ))
                .children([Device::Auto, Device::Cpu, Device::Gpu].map(|d| {
                    item(
                        pal,
                        Action::Device(d),
                        if d == Device::Gpu {
                            "GPU · Vulkan"
                        } else {
                            device_name(d)
                        },
                        Icon::Cpu,
                        d == self.settings.device,
                        cx,
                    )
                }))
                .child(group(pal, tr("PDF 렌더링 해상도", "PDF resolution")))
                .children([144, 180, 240, 300].map(|dpi| {
                    item(
                        pal,
                        Action::Dpi(dpi),
                        &format!("{dpi} DPI"),
                        Icon::Doc,
                        dpi == self.settings.dpi,
                        cx,
                    )
                })),
            Menu::Boxes => base
                .left(px(w * SPLIT - 318.))
                .top(px(TOOLBAR + tabs + HEAD - 9.))
                .child(group(pal, tr("원본 위에 표시", "Show on original")))
                .children(
                    [
                        (Boxes::Lines, tr("글줄 위치", "Text lines")),
                        (Boxes::Regions, tr("문서 영역", "Document regions")),
                        (
                            Boxes::Characters,
                            tr("글자별 위치 (추정)", "Characters (estimated)"),
                        ),
                        (Boxes::Off, tr("표시 안 함", "Off")),
                    ]
                    .map(|(b, s)| item(pal, Action::Boxes(b), s, Icon::Boxes, b == self.boxes, cx)),
                ),
            Menu::Save => {
                let archive = self
                    .current()
                    .is_some_and(|e| ocr_rs::batch::archive(&e.path));
                base.right(px(15.))
                    .top(px(TOOLBAR + tabs + HEAD - 9.))
                    .w(px(245.))
                    .child(group(
                        pal,
                        tr("현재 문서 전체 저장", "Save entire document"),
                    ))
                    .children(outputs().map(|(f, name, i)| {
                        item(pal, Action::Save(f), name, i, false, cx).child(label(
                            format!(".{}", f.ext()),
                            12.,
                            pal.muted,
                        ))
                    }))
                    .child(group(pal, tr("현재 페이지", "Current page")))
                    .child(
                        item(
                            pal,
                            Action::SavePng,
                            if archive {
                                tr("HTML 미리보기 PNG 묶음", "HTML preview PNG bundle")
                            } else {
                                tr("HTML 미리보기 PNG", "HTML preview PNG")
                            },
                            Icon::Bitmap,
                            false,
                            cx,
                        )
                        .child(label(if archive { ".zip" } else { ".png" }, 12., pal.muted)),
                    )
                    .child(
                        item(
                            pal,
                            Action::SavePdf,
                            if archive {
                                tr("HTML 미리보기 PDF 묶음", "HTML preview PDF bundle")
                            } else {
                                tr("HTML 미리보기 PDF", "HTML preview PDF")
                            },
                            Icon::Doc,
                            false,
                            cx,
                        )
                        .child(label(".pdf", 12., pal.muted)),
                    )
            }
            Menu::Run => {
                let page = self.current().map_or(1, |e| e.number);
                base.right(px(15.))
                    .top(top)
                    .w(px(272.))
                    .child(group(pal, tr("인식", "Recognition")))
                    .child(item(
                        pal,
                        Action::Run,
                        tr(
                            "실행 · 미인식 페이지부터",
                            "Run · from the first pending page",
                        ),
                        Icon::Scan,
                        false,
                        cx,
                    ))
                    .child(group(pal, tr("다시 인식", "Re-recognize")))
                    .child(item(
                        pal,
                        Action::Rerun(Target::Document),
                        tr("현재 문서 다시 인식", "Re-recognize this document"),
                        Icon::Doc,
                        false,
                        cx,
                    ))
                    .child(item(
                        pal,
                        Action::Rerun(Target::Page),
                        &message!(
                            "현재 페이지 다시 인식 · {page}쪽",
                            "Re-recognize page {page}"
                        ),
                        Icon::Bitmap,
                        false,
                        cx,
                    ))
                    .when(self.entries.len() > 1, |d| {
                        d.child(item(
                            pal,
                            Action::Rerun(Target::All),
                            tr("모든 문서 다시 인식", "Re-recognize all documents"),
                            Icon::Stack,
                            false,
                            cx,
                        ))
                    })
            }
            Menu::HtmlBlock { index, x, y } => base
                .w(px(148.))
                .left(px((x as f32).min(w - 156.).max(0.)))
                .top(px((y as f32).min(h - 98.).max(0.)))
                .child(item(
                    pal, Action::EditBlock(index), tr("편집", "Edit"), Icon::Pen, false, cx,
                ))
                .child(item(
                    pal, Action::DeleteBlock(index), tr("삭제", "Delete"), Icon::Trash, false, cx,
                )),
            Menu::FileTab { index, x } => {
                let actions = [
                    (TabGroup::Right, Icon::Right, tr("오른쪽 탭 닫기", "Close tabs to the right")),
                    (TabGroup::Left, Icon::Left, tr("왼쪽 탭 닫기", "Close tabs to the left")),
                    (TabGroup::Others, Icon::Close, tr("다른 탭 닫기", "Close other tabs")),
                ];
                base.left(px((x as f32).min(w - 233.).max(0.)))
                    .top(px(TOOLBAR + tabs - 4.))
                    .children(actions.into_iter().map(|(group, symbol, caption)| {
                        let enabled = self.busy.is_none()
                            && group.remaining(index, self.entries.len()).is_some();
                        button(
                            pal,
                            Action::CloseTabs(index, group),
                            Some(symbol),
                            caption,
                            Style::Quiet,
                            enabled,
                            cx,
                        )
                        .w_full()
                        .justify_start()
                    }))
            }
            Menu::Files => base
                .left(px(12.))
                .top(px(TOOLBAR + tabs - 4.))
                .w(px(330.))
                .child(group(pal, tr("파일 목록", "Files")))
                .child(
                    col()
                        .id("queue")
                        .max_h(px(h - 244.))
                        .overflow_y_scroll()
                        .children(self.entries.iter().enumerate().map(|(i, e)| {
                            press(("entry", i), Action::Select(i), true, cx)
                                .w_full()
                                .h(px(37.))
                                .px(px(10.))
                                .gap(px(10.))
                                .rounded(px(6.))
                                .when(self.selected == i, |d| d.bg(rgb(pal.selected)))
                                .hover(move |d| d.bg(rgb(pal.backdrop)))
                                .child(icon(
                                    Icon::Doc,
                                    16.,
                                    if self.selected == i {
                                        pal.accent
                                    } else {
                                        pal.muted
                                    },
                                ))
                                .child(
                                    label(e.name(), 13., pal.ink)
                                        .flex_1()
                                        .min_w(px(0.))
                                        .truncate(),
                                )
                                .when(e.error.is_some(), |d| {
                                    d.child(icon(Icon::Alert, 14., pal.red))
                                })
                                .when(e.complete(self.settings.translate.as_ref()), |d| {
                                    d.child(icon(Icon::Check, 14., pal.green))
                                })
                        })),
                )
                .child(
                    button(
                        pal,
                        Action::CloseAll,
                        Some(Icon::Trash),
                        tr("목록 비우기", "Clear list"),
                        Style::Quiet,
                        self.busy.is_none(),
                        cx,
                    )
                    .w_full(),
                ),
            Menu::About => base
                .w(px(372.))
                .left(px((w - 372.) / 2.))
                .top(px((h - 326.) / 2.))
                .p(px(22.))
                .gap(px(12.))
                .child(
                    row()
                        .gap(px(8.))
                        .child(title(pal, tr("정보", "About")))
                        .child(spacer())
                        .child(square(
                            pal,
                            "dismiss",
                            Action::Dismiss,
                            Icon::Close,
                            true,
                            cx,
                        )),
                )
                .child(
                    row()
                        .gap(px(13.))
                        .child(img(self.logo.clone()).size(px(46.)))
                        .child(
                            col()
                                .gap(px(2.))
                                .child(
                                    label("ocr-rs", 20., pal.ink)
                                        .font_family("Segoe UI")
                                        .font_weight(FontWeight::BOLD),
                                )
                                .child(label(
                                    message!("버전 {}", "Version {}", VERSION),
                                    13.,
                                    pal.secondary,
                                )),
                        ),
                )
                .child(
                    label(
                        tr(
                            "PDF와 이미지를 이 PC에서 인식하는 로컬 문서 OCR 도구입니다.",
                            "Local document OCR for PDFs and images. Everything runs on this PC.",
                        ),
                        13.,
                        pal.secondary,
                    )
                    .line_height(px(20.)),
                )
                .child(
                    press("github", Action::Github, true, cx)
                        .gap(px(8.))
                        .px(px(10.))
                        .py(px(8.))
                        .rounded(px(7.))
                        .bg(rgb(pal.pale))
                        .hover(move |d| d.bg(rgb(pal.hover)))
                        .child(icon(Icon::Link, 15., pal.accent))
                        .child(label(GITHUB, 13., pal.accent).min_w(px(0.)).truncate()),
                )
                .child(
                    button(
                        pal,
                        Action::Dismiss,
                        None,
                        tr("닫기", "Close"),
                        Style::Outline,
                        true,
                        cx,
                    )
                    .w_full()
                    .h(px(37.)),
                ),
            Menu::Translate => base
                .w(px(320.))
                .left(px((w - 320.) / 2.))
                .top(px((h - 500.) / 2.))
                .p(px(19.))
                .gap(px(6.))
                .child(
                    row()
                        .gap(px(8.))
                        .child(icon(Icon::Language, 20., pal.accent))
                        .child(title(pal, tr("번역 언어 선택", "Translation language")))
                        .child(spacer())
                        .child(square(
                            pal,
                            "dismiss",
                            Action::Dismiss,
                            Icon::Close,
                            true,
                            cx,
                        )),
                )
                .child(
                    label(
                        tr(
                            "상단 도구 모음에서 번역을 켜면 인식한 텍스트를 선택한 언어로 번역합니다.",
                            "Turn on Translate in the toolbar to translate recognized text into the selected language.",
                        ),
                        12.,
                        pal.muted,
                    )
                    .line_height(px(19.))
                    .mb(px(4.)),
                )
                .child(
                    col()
                        .id("translation-languages")
                        .max_h(px(h - 240.))
                        .overflow_y_scroll()
                        .children(LANGUAGES.iter().enumerate().map(|(i, name)| {
                            item(
                                pal,
                                Action::TranslationLanguage(i),
                                name,
                                Icon::Language,
                                self.options.translation_language.as_str() == *name,
                                cx,
                            )
                        })),
                ),
            Menu::Models => {
                let mut content = base
                    .w(px(468.))
                    .left(px((w - 468.) / 2.))
                    .top(px((h - 478.) / 2.))
                    .p(px(22.))
                    .gap(px(10.))
                    .child(
                        row()
                            .gap(px(8.))
                            .child(icon(Icon::Layers, 20., pal.accent))
                            .child(title(pal, tr("모델 관리", "Models")))
                            .child(spacer())
                            .child(square(
                                pal,
                                "dismiss",
                                Action::Dismiss,
                                Icon::Close,
                                true,
                                cx,
                            )),
                    )
                    .child(
                        label(
                            "PaddleOCR-VL 1.8  ·  PP-DocLayoutV4  ·  PP-OCRv6",
                            16.,
                            pal.ink,
                        )
                        .font_weight(FontWeight::SEMIBOLD),
                    );
                for file in self.assets.status() {
                    content = content.child(
                        row()
                            .gap(px(9.))
                            .child(dot(if file.ready { pal.green } else { pal.warning }))
                            .child(label(file.name, 13., pal.secondary).flex_1().truncate())
                            .child(label(
                                format!("{:.0} MB", file.bytes as f64 / 1e6),
                                12.,
                                pal.muted,
                            )),
                    );
                }
                content.child(label(self.assets.root.display().to_string(),12.,pal.secondary).p(px(9.)).bg(rgb(pal.pale)).rounded(px(7.)).line_clamp(2))
                    .child(row().gap(px(8.))
                        .child(button(pal,Action::ChangeFolder,Some(Icon::Folder),tr("폴더 변경","Change folder"),Style::Outline,self.busy.is_none(),cx).flex_1())
                        .child(button(pal,Action::RevealFolder,Some(Icon::Folder),tr("모델 폴더 열기","Open model folder"),Style::Outline,true,cx).flex_1()))
                    .when(self.model_error.is_some(),|d|d.child(button(pal,Action::Reload,Some(Icon::Cpu),tr("모델 다시 로드","Reload models"),Style::Danger,self.busy.is_none(),cx)))
                    .child(label(tr("다운로드한 파일의 SHA-256을 검사합니다. 문서는 이 PC에서 처리합니다.", "Downloads are verified with SHA-256. All document processing stays on this PC."),12.,pal.secondary).line_height(px(20.)))
                    .child(button(pal,Action::Install,Some(Icon::Download),if self.ready{tr("검증 및 복구", "Verify and repair")}else{tr("다운로드  ·  약 2.2 GB", "Download  ·  ~2.2 GB")},Style::Solid,self.busy.is_none(),cx).mt(px(6.)).w_full().h(px(39.)))
            }
            Menu::Batch => {
                let reuse = self.can_save_all();
                base.w(px(390.))
                    .left(px((w - 390.) / 2.))
                    .top(px((h - 416.) / 2.))
                    .p(px(19.))
                    .gap(px(6.))
                    .child(
                        row()
                            .gap(px(8.))
                            .child(icon(Icon::Stack, 20., pal.accent))
                            .child(title(
                                pal,
                                message!(
                                    "일괄 작업 · 문서 {}개",
                                    "Batch · {} documents",
                                    self.entries.len()
                                ),
                            ))
                            .child(spacer())
                            .child(square(
                                pal,
                                "dismiss",
                                Action::Dismiss,
                                Icon::Close,
                                true,
                                cx,
                            )),
                    )
                    .child(
                        label(
                            if reuse {
                                tr(
                                    "완료된 결과를 파일별로 저장합니다.",
                                    "Save the completed results as separate files.",
                                )
                            } else {
                                tr(
                                    "완료된 결과는 유지하고 남은 문서만 인식합니다.",
                                    "Only pending documents will be recognized.",
                                )
                            },
                            13.,
                            pal.muted,
                        )
                        .mb(px(7.)),
                    )
                    .children(outputs().map(|(f, name, i)| {
                        item(
                            pal,
                            Action::Include(f),
                            name,
                            i,
                            self.formats.contains(&f),
                            cx,
                        )
                    }))
                    .child(
                        label(
                            tr(
                                "같은 이름이 있으면 뒤에 번호를 붙입니다.",
                                "Duplicate file names get a number suffix.",
                            ),
                            12.,
                            pal.muted,
                        )
                        .my(px(6.)),
                    )
                    .child(
                        button(
                            pal,
                            Action::Batch,
                            Some(Icon::Folder),
                            if reuse {
                                tr("폴더 선택 후 저장", "Choose folder and save")
                            } else {
                                tr("폴더 선택 후 인식 및 저장", "Choose folder and run")
                            },
                            Style::Solid,
                            !self.formats.is_empty(),
                            cx,
                        )
                        .w_full()
                        .h(px(40.)),
                    )
            }
        };
        div()
            .absolute()
            .inset_0()
            .size_full()
            .child(
                div()
                    .id("scrim")
                    .absolute()
                    .inset_0()
                    .occlude()
                    .when(modal, |d| d.bg(rgba(0x17263f4d)))
                    .on_click(
                        cx.listener(move |this, _, window, cx| {
                            let action = if matches!(which, Menu::HtmlBlock { .. }) {
                                Action::ClearBlock
                            } else {
                                Action::Dismiss
                            };
                            this.act(action, window, cx);
                        }),
                    ),
            )
            .child(panel)
    }
}
