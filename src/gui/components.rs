use super::preferences::Palette;
use super::state::{Action, Menu, Workspace};
use gpui::{Context, Div, ElementId, FontWeight, Stateful, Svg, div, prelude::*, px, rgb, svg};
use ocr_rs::locale::tr;

pub fn document_font() -> gpui::Font {
    // Prefer monochrome enclosed letters over color emoji fallback.
    static SYMBOLS: std::sync::LazyLock<gpui::FontFallbacks> = std::sync::LazyLock::new(|| {
        gpui::FontFallbacks::from_fonts(vec!["Segoe UI Symbol".into(), "Cambria Math".into()])
    });
    let mut face = gpui::font("Malgun Gothic");
    face.fallbacks = Some(SYMBOLS.clone());
    face
}

pub fn row() -> Div {
    div().flex().flex_row().items_center()
}
pub fn col() -> Div {
    div().flex().flex_col()
}
pub fn spacer() -> Div {
    div().flex_1().min_w(px(0.))
}
pub fn separator(pal: Palette) -> Div {
    div().flex_none().w(px(1.)).h(px(20.)).bg(rgb(pal.divider))
}
pub fn dot(color: u32) -> Div {
    div().size(px(7.)).flex_none().rounded_full().bg(rgb(color))
}
pub fn label(text: impl Into<String>, size: f32, color: u32) -> Div {
    div()
        .text_size(px(size))
        .text_color(rgb(color))
        .child(text.into())
}
pub fn title(pal: Palette, text: impl Into<String>) -> Div {
    label(text, 15., pal.ink)
        .font_weight(FontWeight::SEMIBOLD)
        .flex_none()
}

#[derive(Clone, Copy)]
pub enum Icon {
    Paste,
    Undo,
    Gear,
    Sun,
    Moon,
    Language,
    Add,
    File,
    Folder,
    Cpu,
    Layers,
    Scan,
    Download,
    Boxes,
    Pen,
    Copy,
    Save,
    Down,
    Left,
    Right,
    Plus,
    Minus,
    Fit,
    Check,
    Close,
    Stack,
    Bitmap,
    Doc,
    Text,
    Chart,
    Formula,
    Table,
    List,
    Code,
    Link,
    Stop,
    Trash,
    Shield,
    Alert,
    Spinner,
}

pub fn icon(which: Icon, size: f32, color: u32) -> Svg {
    use Icon::*;
    let d = match which {
        Paste => "M9 3h6v4H9zM9 5H6a2 2 0 0 0-2 2v12a2 2 0 0 0 2 2h3M15 5h2a2 2 0 0 1 2 2v1M12 11h9v11h-9z",
        Undo => "M9 4 3 10l6 6M3 10h12a6 6 0 0 1 0 12h-2",
        Gear => {
            "M10 2h4l.8 2.7 2 .9 2.5-1.2 2.1 3.5-2 2v4l2 2-2.1 3.5-2.5-1.2-2 .9L14 22h-4l-.8-2.9-2-.9-2.5 1.2-2.1-3.5 2-2v-4l-2-2 2.1-3.5 2.5 1.2 2-.9ZM16 12a4 4 0 1 1-8 0 4 4 0 0 1 8 0"
        }
        Sun => {
            "M17 12a5 5 0 1 1-10 0 5 5 0 0 1 10 0M12 2v2m0 16v2M2 12h2m16 0h2M5 5l1.5 1.5m11 11L19 19M19 5l-1.5 1.5m-11 11L5 19"
        }
        Moon => "M21 14a9.5 9.5 0 1 1-11-11 8.5 8.5 0 0 0 11 11Z",
        Language => "M2 5h12M8 3v2M5 8l6 6M12 5c-.4 5-4 9-9 12m9 4 5-12 5 12m-8.5-4h7",
        Add => "M12 5v14M5 12h14",
        File => {
            "M14 2H6a2 2 0 0 0-2 2v16a2 2 0 0 0 2 2h12a2 2 0 0 0 2-2V8z M14 2v6h6M9 15h6M12 12v6"
        }
        Folder => {
            "M3 6a2 2 0 0 1 2-2h4l3 3h7a2 2 0 0 1 2 2v2M3 18V6M3 18l2-7h17l-2 7a2 2 0 0 1-2 2H5a2 2 0 0 1-2-2Z"
        }
        Cpu => "M5 5h14v14H5zM9 9h6v6H9zM9 2v3m6-3v3m-6 14v3m6-3v3M2 9h3m-3 6h3m14-6h3m-3 6h3",
        Layers => "m12 3 10 5-10 5L2 8zM2 12l10 5 10-5M2 16l10 5 10-5",
        Scan => {
            "M3 9V5a2 2 0 0 1 2-2h4m6 0h4a2 2 0 0 1 2 2v4m0 6v4a2 2 0 0 1-2 2h-4m-6 0H5a2 2 0 0 1-2-2v-4M6 12h12M9 8h6M9 16h6"
        }
        Download => "M12 3v12m-5-5 5 5 5-5M4 16v3a2 2 0 0 0 2 2h12a2 2 0 0 0 2-2v-3",
        Boxes => "M3 3h4v4H3zM17 3h4v4h-4zM3 17h4v4H3zM17 17h4v4h-4zM7 5h10m2 2v10m-2 2H7m-2-2V7",
        Pen => {
            "M3 21l1.2-5.2L16.7 3.3a2.1 2.1 0 0 1 3 0l1 1a2.1 2.1 0 0 1 0 3L8.2 19.8 3 21ZM14.5 5.5l4 4M4.2 15.8l4 4"
        }
        Copy => {
            "M10 8h9a2 2 0 0 1 2 2v9a2 2 0 0 1-2 2h-9a2 2 0 0 1-2-2v-9a2 2 0 0 1 2-2ZM15 5V4a1 1 0 0 0-1-1H5a2 2 0 0 0-2 2v9a1 1 0 0 0 1 1h1"
        }
        Save => {
            "M5 3h11l5 5v11a2 2 0 0 1-2 2H5a2 2 0 0 1-2-2V5a2 2 0 0 1 2-2ZM7 21v-8h10v8M8 3v5h7V3"
        }
        Down => "m6 9 6 6 6-6",
        Left => "m15 6-6 6 6 6",
        Right => "m9 6 6 6-6 6",
        Plus => "M5 12h14m-7-7v14",
        Minus => "M5 12h14",
        Fit => "M3 9V3h6m6 0h6v6m0 6v6h-6m-6 0H3v-6M8 7h8v10H8z",
        Check => "m4 12 5 5L20 6",
        Close => "M6 6l12 12M6 18 18 6",
        Stack => "M7 7V3h14v14h-4M3 7h14v14H3zM6 12h8m-8 4h5",
        Bitmap => {
            "M4 4h16a1 1 0 0 1 1 1v14a1 1 0 0 1-1 1H4a1 1 0 0 1-1-1V5a1 1 0 0 1 1-1ZM3 17l5-5 4 4 4-5 5 6 M8 8h1v1H8z"
        }
        Doc => "M14 2H6a2 2 0 0 0-2 2v16a2 2 0 0 0 2 2h12a2 2 0 0 0 2-2V8zM14 2v6h6M8 12h8m-8 4h7",
        Text => "M4 7V4h16v3M12 4v16m-4 0h8",
        Chart => "M4 3v17h17M9 15V9m5 6V5m5 10v-4",
        Formula => "M19 4H6l7 8-7 8h13",
        Table => "M3 4h18v16H3zM3 10h18M3 15h18M10 10v10",
        List => "M8 6h13M8 12h13M8 18h10M3 6h.5M3 12h.5M3 18h.5",
        Code => "M7 7 2 12l5 5M17 7l5 5-5 5M14 4l-4 16",
        Link => "M10 13a5 5 0 0 0 7.5.5l3-3a5 5 0 0 0-7-7l-1.7 1.7M14 11a5 5 0 0 0-7.5-.5l-3 3a5 5 0 0 0 7 7l1.7-1.7",
        Stop => "M6 6h12v12H6z",
        Trash => "M3 6h18M9 6V3h6v3M6 6l1 15h10l1-15M10 10v7m4-7v7",
        Shield => "M12 2 4 5v6c0 5 4 9 8 11 4-2 8-6 8-11V5zM8.5 12l2.5 2.5 4.5-5",
        Alert => "M12 8v5m0 3v.1M11 3 2 19q-1 2 2 2h16q3 0 2-2L13 3q-1-2-2 0Z",
        Spinner => "M21 12a9 9 0 1 1-9-9",
    };
    let data = format!(
        r#"<svg xmlns="http://www.w3.org/2000/svg" viewBox="0 0 24 24" width="24" height="24"><path d="{d}" fill="none" stroke="black" stroke-width="1.85" stroke-linecap="round" stroke-linejoin="round"/></svg>"#
    );
    svg()
        .data(data.as_bytes())
        .size(px(size))
        .flex_none()
        .text_color(rgb(color))
}

#[derive(Clone, Copy, PartialEq)]
pub enum Style {
    Solid,
    Outline,
    Quiet,
    Blue,
    Danger,
    Selected,
}

pub fn press(
    id: impl Into<ElementId>,
    action: Action,
    enabled: bool,
    cx: &mut Context<Workspace>,
) -> Stateful<Div> {
    row()
        .id(id)
        .flex_none()
        .when(enabled, |d| {
            d.cursor_pointer()
                .on_click(cx.listener(move |this, _, window, cx| {
                    cx.stop_propagation();
                    this.act(action, window, cx)
                }))
        })
        .when(!enabled, |d| d.opacity(0.45))
}

struct ShortcutTip {
    text: String,
    palette: Palette,
}

impl Render for ShortcutTip {
    fn render(&mut self, _: &mut gpui::Window, _: &mut Context<Self>) -> impl IntoElement {
        let pal = self.palette;
        label(self.text.clone(), 12., pal.ink)
            .whitespace_nowrap()
            .px(px(9.))
            .py(px(5.))
            .rounded(px(5.))
            .bg(rgb(pal.surface))
            .border_1()
            .border_color(rgb(pal.divider))
            .shadow_sm()
    }
}

pub fn shortcut_tip(
    palette: Palette,
    caption: &str,
    keys: &str,
) -> impl Fn(&mut gpui::Window, &mut gpui::App) -> gpui::AnyView + use<> {
    let text = format!("{caption} ({keys})");
    move |_, cx| {
        cx.new(|_| ShortcutTip {
            text: text.clone(),
            palette,
        })
        .into()
    }
}

pub fn button(
    pal: Palette,
    action: Action,
    icon_name: Option<Icon>,
    text: &str,
    style: Style,
    enabled: bool,
    cx: &mut Context<Workspace>,
) -> Stateful<Div> {
    let (color, normal, hover) = match style {
        Style::Solid => (0xffffff, 0x1464dc, 0x0856c7),
        Style::Outline => (pal.ink, pal.surface, pal.pale),
        Style::Quiet => (pal.secondary, pal.surface, pal.hover),
        Style::Blue => (pal.accent, pal.surface, pal.selected),
        Style::Danger => (pal.red, pal.danger_bg, pal.danger_bg),
        Style::Selected => (pal.accent, pal.selected, pal.hover),
    };
    let id = match action {
        Action::Open => "open",
        Action::Folder => "folder",
        Action::Run => "run",
        Action::Cancel => "cancel",
        Action::Toggle(_) => text,
        Action::Copy => "copy",
        Action::Fit => "fit",
        Action::Install => "install",
        Action::Batch => "batch",
        Action::CloseAll => "clear",
        _ => text,
    };
    press(id.to_owned(), action, enabled, cx)
        .map(|b| {
            let (caption, keys) = match action {
                Action::Open => (text, "Ctrl+O"),
                Action::Folder => (text, "Ctrl+Shift+O"),
                Action::Run => (text, "Ctrl+Enter"),
                Action::Cancel | Action::Dismiss => (text, "Esc"),
                Action::Copy => (tr("복사", "Copy"), "Ctrl+C"),
                Action::Toggle(Menu::Save) => (tr("저장", "Save"), "Ctrl+S"),
                Action::Retry(_) | Action::SubmitPassword => (text, "Enter"),
                _ => return b,
            };
            b.tooltip(shortcut_tip(pal, caption, keys))
        })
        .justify_center()
        .gap(px(7.))
        .px(px(12.))
        .h(px(35.))
        .rounded(px(7.))
        .bg(rgb(normal))
        .text_color(rgb(color))
        .text_size(px(13.))
        .font_weight(FontWeight::SEMIBOLD)
        .when(enabled, |b| {
            b.hover(move |d| d.bg(rgb(hover)))
                .active(|d| d.opacity(0.78))
        })
        .when(style == Style::Outline, |b| {
            b.border_1().border_color(rgb(pal.divider))
        })
        .when_some(icon_name, |b, i| b.child(icon(i, 16., color)))
        .when(!text.is_empty(), |b| b.child(text.to_owned()))
}

pub fn square(
    pal: Palette,
    id: &'static str,
    action: Action,
    i: Icon,
    enabled: bool,
    cx: &mut Context<Workspace>,
) -> Stateful<Div> {
    press(id, action, enabled, cx)
        .map(|b| {
            let (caption, keys) = match action {
                Action::Toggle(Menu::Interface) => (tr("설정", "Settings"), "Ctrl+,"),
                Action::Undo => (tr("실행 취소", "Undo"), "Ctrl+Z"),
                Action::PasteImage => (tr("이미지 붙여넣기", "Paste image"), "Ctrl+V"),
                Action::Page(-1) => (tr("이전 페이지", "Previous page"), "Page Up"),
                Action::Page(1) => (tr("다음 페이지", "Next page"), "Page Down"),
                Action::Zoom(-1) => (tr("축소", "Zoom out"), "Ctrl+-"),
                Action::Zoom(1) => (tr("확대", "Zoom in"), "Ctrl++"),
                Action::Fit => (tr("화면에 맞추기", "Fit to window"), "Ctrl+0"),
                Action::ClearBlock => (tr("선택 해제", "Clear selection"), "Esc"),
                Action::Dismiss => (tr("닫기", "Close"), "Esc"),
                _ => return b,
            };
            b.tooltip(shortcut_tip(pal, caption, keys))
        })
        .justify_center()
        .size(px(27.))
        .rounded(px(5.))
        .when(enabled, |d| d.hover(move |d| d.bg(rgb(pal.backdrop))))
        .child(icon(i, 16., pal.secondary))
}
