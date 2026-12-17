//! In-place editor for a recognised block.
//!
//! The block keeps its place in the results list while it is corrected, so the
//! surrounding context, font and scroll position stay visible.
use super::components::{col, label, row, shortcut_tip};
use super::preferences::Palette;
use gpui::{
    App, AvailableSpace, Bounds, ClipboardItem, Context, CursorStyle, Div, Element, ElementId,
    ElementInputHandler, Entity, EntityInputHandler, EventEmitter, FocusHandle, GlobalElementId,
    Hsla, InspectorElementId, IntoElement, KeyDownEvent, LayoutId, MouseButton, MouseDownEvent,
    MouseMoveEvent, MouseUpEvent, PaintQuad, Pixels, Point, Render, SharedString, Style, TextAlign,
    TextRun, UTF16Selection, UnderlineStyle, Window, WrappedLine, div, fill, point, prelude::*,
    px, relative, rgb, size,
};
use ocr_rs::locale::tr;
use std::{cell::RefCell, ops::Range, rc::Rc};

const FONT_SIZE: f32 = 15.;
const LINE_HEIGHT: f32 = 25.;

/// Emitted when editing ends. The workspace reads the text from the editor.
pub enum EditorEvent {
    Apply,
    Cancel,
}

/// A multiline text field drawn by GPUI itself, so Korean and Japanese IME
/// composition works through the window's input handler.
pub struct BlockEditor {
    pub focus: FocusHandle,
    text: SharedString,
    selection: Range<usize>,
    reversed: bool,
    marked: Option<Range<usize>>,
    selecting: bool,
    done: bool,
    font: gpui::Font,
    ink: Hsla,
    caret: Hsla,
    highlight: Hsla,
    palette: Palette,
    measured: Rc<RefCell<Option<Measured>>>,
    bounds: Option<Bounds<Pixels>>,
}

impl EventEmitter<EditorEvent> for BlockEditor {}

/// The shaped text of the last measurement.
#[derive(Default)]
struct Measured {
    text: SharedString,
    lines: Vec<WrappedLine>,
    line_height: Pixels,
}

impl Measured {
    fn height(&self) -> Pixels {
        if self.lines.is_empty() {
            return self.line_height;
        }
        self.lines
            .iter()
            .map(|line| line.size(self.line_height).height)
            .sum()
    }

    fn width(&self) -> Pixels {
        self.lines
            .iter()
            .map(|line| line.size(self.line_height).width)
            .fold(px(0.), |widest, width| widest.max(width))
    }

    /// Pixel position of a byte offset, relative to the top-left of the layout.
    fn position(&self, index: usize) -> Point<Pixels> {
        let mut start = 0;
        let mut y = px(0.);
        for (i, line) in self.lines.iter().enumerate() {
            let end = start + line.len();
            if index <= end || i + 1 == self.lines.len() {
                let offset = line
                    .position_for_index(
                        index.saturating_sub(start).min(line.len()),
                        self.line_height,
                    )
                    .unwrap_or(point(px(0.), px(0.)));
                return point(offset.x, y + offset.y);
            }
            y += line.size(self.line_height).height;
            start = end + 1;
        }
        point(px(0.), px(0.))
    }

    /// Byte offset closest to a pixel position, relative to the layout origin.
    fn index(&self, position: Point<Pixels>) -> usize {
        let mut start = 0;
        let mut y = px(0.);
        for (i, line) in self.lines.iter().enumerate() {
            let height = line.size(self.line_height).height;
            let last = i + 1 == self.lines.len();
            if position.y < y + height || last {
                let local = point(position.x, (position.y - y).max(px(0.)));
                let index = line
                    .closest_index_for_position(local, self.line_height)
                    .unwrap_or_else(|index| index);
                return start + index;
            }
            y += height;
            start += line.len() + 1;
        }
        0
    }
}

impl BlockEditor {
    pub fn new(text: String, font: gpui::Font, palette: Palette, cx: &mut Context<Self>) -> Self {
        let mut highlight: Hsla = rgb(palette.accent).into();
        highlight.a = 0.28;
        let cursor = text.len();
        Self {
            focus: cx.focus_handle(),
            text: text.into(),
            selection: cursor..cursor,
            reversed: false,
            marked: None,
            selecting: false,
            done: false,
            font,
            ink: rgb(palette.ink).into(),
            caret: rgb(palette.accent).into(),
            highlight,
            palette,
            measured: Rc::new(RefCell::new(None)),
            bounds: None,
        }
    }

    pub fn text(&self) -> String {
        self.text.to_string()
    }

    fn cursor(&self) -> usize {
        if self.reversed {
            self.selection.start
        } else {
            self.selection.end
        }
    }

    fn move_to(&mut self, offset: usize, window: &Window, cx: &mut Context<Self>) {
        self.selection = offset..offset;
        self.reversed = false;
        window.notify_text_selection_changed(&self.focus);
        cx.notify();
    }

    fn select_to(&mut self, offset: usize, window: &Window, cx: &mut Context<Self>) {
        if self.reversed {
            self.selection.start = offset;
        } else {
            self.selection.end = offset;
        }
        if self.selection.end < self.selection.start {
            self.reversed = !self.reversed;
            self.selection = self.selection.end..self.selection.start;
        }
        window.notify_text_selection_changed(&self.focus);
        cx.notify();
    }

    fn select_all(&mut self, window: &Window, cx: &mut Context<Self>) {
        self.selection = 0..self.text.len();
        self.reversed = false;
        window.notify_text_selection_changed(&self.focus);
        cx.notify();
    }

    fn previous(&self, offset: usize) -> usize {
        let mut index = offset.min(self.text.len());
        if index == 0 {
            return 0;
        }
        index -= 1;
        while index > 0 && !self.text.is_char_boundary(index) {
            index -= 1;
        }
        index
    }

    fn next(&self, offset: usize) -> usize {
        let mut index = offset.min(self.text.len());
        if index >= self.text.len() {
            return self.text.len();
        }
        index += 1;
        while index < self.text.len() && !self.text.is_char_boundary(index) {
            index += 1;
        }
        index
    }

    fn line_start(&self, offset: usize) -> usize {
        self.text[..offset].rfind('\n').map_or(0, |i| i + 1)
    }

    fn line_end(&self, offset: usize) -> usize {
        self.text[offset..]
            .find('\n')
            .map_or(self.text.len(), |i| offset + i)
    }

    fn backspace(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if self.selection.is_empty() {
            let previous = self.previous(self.cursor());
            if previous == self.cursor() {
                return;
            }
            self.select_to(previous, window, cx);
        }
        self.replace_text_in_range(None, "", window, cx);
    }

    fn delete(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if self.selection.is_empty() {
            let next = self.next(self.cursor());
            if next == self.cursor() {
                return;
            }
            self.select_to(next, window, cx);
        }
        self.replace_text_in_range(None, "", window, cx);
    }

    /// Move the caret one visual row up or down, keeping the column.
    fn vertical(&mut self, rows: f32, shift: bool, window: &Window, cx: &mut Context<Self>) {
        let cursor = self.cursor();
        let offset = {
            let measured = self.measured.borrow();
            match measured.as_ref() {
                Some(measured) => {
                    let caret = measured.position(cursor);
                    let target = (caret.y + measured.line_height * rows).max(px(0.));
                    let mut index = measured.index(point(caret.x, target)).min(self.text.len());
                    while index > 0 && !self.text.is_char_boundary(index) {
                        index -= 1;
                    }
                    index
                }
                None => cursor,
            }
        };
        if shift {
            self.select_to(offset, window, cx);
        } else {
            self.move_to(offset, window, cx);
        }
    }

    fn index_at(&self, position: Point<Pixels>) -> usize {
        let Some(bounds) = self.bounds else {
            return self.cursor();
        };
        let local = point(position.x - bounds.left(), position.y - bounds.top());
        let mut index = self
            .measured
            .borrow()
            .as_ref()
            .map_or(self.text.len(), |measured| measured.index(local));
        while index > 0 && !self.text.is_char_boundary(index) {
            index -= 1;
        }
        index
    }

    fn copy(&mut self, cx: &mut Context<Self>) {
        if !self.selection.is_empty() {
            cx.write_to_clipboard(ClipboardItem::new_string(
                self.text[self.selection.clone()].to_owned(),
            ));
        }
    }

    fn cut(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if !self.selection.is_empty() {
            self.copy(cx);
            self.replace_text_in_range(None, "", window, cx);
        }
    }

    fn paste(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if let Some(text) = cx.read_from_clipboard().and_then(|item| item.text()) {
            self.replace_text_in_range(None, &text.replace("\r\n", "\n"), window, cx);
        }
    }

    fn mouse_down(&mut self, event: &MouseDownEvent, window: &mut Window, cx: &mut Context<Self>) {
        self.selecting = true;
        window.focus(&self.focus, cx);
        let index = self.index_at(event.position);
        if event.modifiers.shift {
            self.select_to(index, window, cx);
        } else {
            self.move_to(index, window, cx);
        }
    }

    fn mouse_up(&mut self, _: &MouseUpEvent, _: &mut Window, cx: &mut Context<Self>) {
        if self.selecting {
            self.selecting = false;
            cx.notify();
        }
    }

    fn mouse_move(&mut self, event: &MouseMoveEvent, window: &mut Window, cx: &mut Context<Self>) {
        if self.selecting {
            let index = self.index_at(event.position);
            self.select_to(index, window, cx);
        }
    }

    fn finish(&mut self, apply: bool, cx: &mut Context<Self>) {
        if self.done {
            return;
        }
        self.done = true;
        cx.emit(if apply {
            EditorEvent::Apply
        } else {
            EditorEvent::Cancel
        });
    }

    fn key_down(&mut self, event: &KeyDownEvent, window: &mut Window, cx: &mut Context<Self>) {
        if self.done {
            return;
        }
        let keystroke = &event.keystroke;
        let name = keystroke.key.as_str();
        let modifiers = keystroke.modifiers;
        let shift = modifiers.shift;
        let handled = if modifiers.control {
            match name {
                "a" => {
                    self.select_all(window, cx);
                    true
                }
                "c" => {
                    self.copy(cx);
                    true
                }
                "x" => {
                    self.cut(window, cx);
                    true
                }
                "v" => {
                    self.paste(window, cx);
                    true
                }
                "enter" => {
                    self.finish(true, cx);
                    true
                }
                _ => false,
            }
        } else {
            match name {
                "escape" => {
                    self.finish(false, cx);
                    true
                }
                "enter" => {
                    self.replace_text_in_range(None, "\n", window, cx);
                    true
                }
                "tab" => {
                    self.replace_text_in_range(None, "\t", window, cx);
                    true
                }
                "backspace" => {
                    self.backspace(window, cx);
                    true
                }
                "delete" => {
                    self.delete(window, cx);
                    true
                }
                "left" => {
                    let offset = self.previous(self.cursor());
                    if shift {
                        self.select_to(offset, window, cx);
                    } else {
                        self.move_to(offset, window, cx);
                    }
                    true
                }
                "right" => {
                    let offset = self.next(self.cursor());
                    if shift {
                        self.select_to(offset, window, cx);
                    } else {
                        self.move_to(offset, window, cx);
                    }
                    true
                }
                "up" => {
                    self.vertical(-1., shift, window, cx);
                    true
                }
                "down" => {
                    self.vertical(1., shift, window, cx);
                    true
                }
                "home" => {
                    let offset = self.line_start(self.cursor());
                    if shift {
                        self.select_to(offset, window, cx);
                    } else {
                        self.move_to(offset, window, cx);
                    }
                    true
                }
                "end" => {
                    let offset = self.line_end(self.cursor());
                    if shift {
                        self.select_to(offset, window, cx);
                    } else {
                        self.move_to(offset, window, cx);
                    }
                    true
                }
                _ => false,
            }
        };
        if handled {
            cx.stop_propagation();
        }
    }

    fn offset_from_utf16(&self, offset: usize) -> usize {
        let mut utf8_offset = 0;
        let mut utf16_count = 0;
        for ch in self.text.chars() {
            if utf16_count >= offset {
                break;
            }
            utf16_count += ch.len_utf16();
            utf8_offset += ch.len_utf8();
        }
        utf8_offset
    }

    fn offset_to_utf16(&self, offset: usize) -> usize {
        let mut utf16_offset = 0;
        let mut utf8_count = 0;
        for ch in self.text.chars() {
            if utf8_count >= offset {
                break;
            }
            utf8_count += ch.len_utf8();
            utf16_offset += ch.len_utf16();
        }
        utf16_offset
    }

    fn range_to_utf16(&self, range: &Range<usize>) -> Range<usize> {
        self.offset_to_utf16(range.start)..self.offset_to_utf16(range.end)
    }

    fn range_from_utf16(&self, range_utf16: &Range<usize>) -> Range<usize> {
        self.offset_from_utf16(range_utf16.start)..self.offset_from_utf16(range_utf16.end)
    }

    /// Text runs that carry the selection and IME underline decorations.
    fn runs(&self) -> Vec<TextRun> {
        let len = self.text.len();
        let mut cuts = vec![
            0,
            len,
            self.selection.start.min(len),
            self.selection.end.min(len),
        ];
        if let Some(marked) = &self.marked {
            cuts.push(marked.start.min(len));
            cuts.push(marked.end.min(len));
        }
        cuts.sort_unstable();
        cuts.dedup();
        cuts.retain(|cut| self.text.is_char_boundary(*cut));
        let underline = UnderlineStyle {
            color: Some(self.ink),
            thickness: px(1.),
            wavy: false,
        };
        let mut runs = Vec::new();
        for pair in cuts.windows(2) {
            let (start, end) = (pair[0], pair[1]);
            if end <= start {
                continue;
            }
            let selected = !self.selection.is_empty()
                && start >= self.selection.start
                && end <= self.selection.end;
            let marked = self
                .marked
                .as_ref()
                .is_some_and(|marked| start >= marked.start && end <= marked.end);
            runs.push(TextRun {
                len: end - start,
                font: self.font.clone(),
                color: self.ink,
                background_color: selected.then_some(self.highlight),
                underline: marked.then_some(underline.clone()),
                strikethrough: None,
            });
        }
        runs
    }

    fn shape(&self, width: Option<Pixels>, window: &mut Window) -> Measured {
        let runs = self.runs();
        let lines = window
            .text_system()
            .shape_text(
                self.text.clone(),
                px(FONT_SIZE),
                &runs,
                width,
                None,
            )
            .map(|lines| lines.into_vec())
            .unwrap_or_default();
        Measured {
            text: self.text.clone(),
            lines,
            line_height: px(LINE_HEIGHT),
        }
    }

    fn button(&self, apply: bool, cx: &mut Context<Self>) -> gpui::Stateful<Div> {
        let pal = self.palette;
        let (background, foreground, text) = if apply {
            (pal.accent, 0xffffff, tr("적용", "Apply"))
        } else {
            (pal.pale, pal.secondary, tr("취소", "Cancel"))
        };
        let hover = if apply { pal.accent } else { pal.selected };
        div()
            .id(if apply {
                "editor-apply"
            } else {
                "editor-cancel"
            })
            .cursor_pointer()
            .tooltip(shortcut_tip(
                pal,
                text,
                if apply { "Ctrl+Enter" } else { "Esc" },
            ))
            .flex_none()
            .h(px(23.))
            .px(px(10.))
            .flex()
            .items_center()
            .rounded(px(5.))
            .bg(rgb(background))
            .hover(move |d| d.bg(rgb(hover)))
            .child(label(text, 12., foreground))
            .on_mouse_down(
                MouseButton::Left,
                cx.listener(move |this, _: &MouseDownEvent, _, cx| this.finish(apply, cx)),
            )
    }
}

impl EntityInputHandler for BlockEditor {
    fn text_for_range(
        &mut self,
        range_utf16: Range<usize>,
        adjusted_range: &mut Option<Range<usize>>,
        _window: &mut Window,
        _cx: &mut Context<Self>,
    ) -> Option<String> {
        let range = self.range_from_utf16(&range_utf16);
        adjusted_range.replace(self.range_to_utf16(&range));
        Some(self.text[range].to_owned())
    }

    fn selected_text_range(
        &mut self,
        _ignore_disabled_input: bool,
        _window: &mut Window,
        _cx: &mut Context<Self>,
    ) -> Option<UTF16Selection> {
        Some(UTF16Selection {
            range: self.range_to_utf16(&self.selection),
            reversed: self.reversed,
        })
    }

    fn set_selected_text_range(
        &mut self,
        range_utf16: Range<usize>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.selection = self.range_from_utf16(&range_utf16);
        self.reversed = false;
        window.notify_text_selection_changed(&self.focus);
        cx.notify();
    }

    fn text_length_utf16(
        &mut self,
        _window: &mut Window,
        _cx: &mut Context<Self>,
    ) -> Option<usize> {
        Some(self.text.encode_utf16().count())
    }

    fn marked_text_range(
        &self,
        _window: &mut Window,
        _cx: &mut Context<Self>,
    ) -> Option<Range<usize>> {
        self.marked
            .as_ref()
            .map(|range| self.range_to_utf16(range))
    }

    fn unmark_text(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.marked = None;
        window.notify_text_input_changed(&self.focus);
        cx.notify();
    }

    fn replace_text_in_range(
        &mut self,
        range_utf16: Option<Range<usize>>,
        new_text: &str,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let range = range_utf16
            .as_ref()
            .map(|range| self.range_from_utf16(range))
            .or(self.marked.clone())
            .unwrap_or(self.selection.clone());
        self.text = format!(
            "{}{}{}",
            &self.text[..range.start],
            new_text,
            &self.text[range.end..]
        )
        .into();
        let cursor = range.start + new_text.len();
        self.selection = cursor..cursor;
        self.reversed = false;
        self.marked = None;
        window.notify_text_input_changed(&self.focus);
        cx.notify();
    }

    fn replace_and_mark_text_in_range(
        &mut self,
        range_utf16: Option<Range<usize>>,
        new_text: &str,
        new_selected_range_utf16: Option<Range<usize>>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let range = range_utf16
            .as_ref()
            .map(|range| self.range_from_utf16(range))
            .or(self.marked.clone())
            .unwrap_or(self.selection.clone());
        self.text = format!(
            "{}{}{}",
            &self.text[..range.start],
            new_text,
            &self.text[range.end..]
        )
        .into();
        self.marked = (!new_text.is_empty()).then_some(range.start..range.start + new_text.len());
        let insertion_start = self.offset_to_utf16(range.start);
        let inserted = new_text.encode_utf16().count();
        self.selection = new_selected_range_utf16
            .map(|selected| {
                self.range_from_utf16(
                    &(insertion_start + selected.start.min(inserted)
                        ..insertion_start + selected.end.min(inserted)),
                )
            })
            .unwrap_or_else(|| range.start + new_text.len()..range.start + new_text.len());
        self.reversed = false;
        window.notify_text_input_changed(&self.focus);
        cx.notify();
    }

    fn bounds_for_range(
        &mut self,
        range_utf16: Range<usize>,
        bounds: Bounds<Pixels>,
        _window: &mut Window,
        _cx: &mut Context<Self>,
    ) -> Option<Bounds<Pixels>> {
        let range = self.range_from_utf16(&range_utf16);
        let measured = self.measured.borrow();
        let measured = measured.as_ref()?;
        let start = measured.position(range.start.min(measured.text.len()));
        let end = measured.position(range.end.min(measured.text.len()));
        Some(Bounds::from_corners(
            point(bounds.left() + start.x, bounds.top() + start.y),
            point(
                bounds.left() + end.x.max(start.x + px(2.)),
                bounds.top() + end.y + measured.line_height,
            ),
        ))
    }

    fn character_index_for_point(
        &mut self,
        position: Point<Pixels>,
        _window: &mut Window,
        _cx: &mut Context<Self>,
    ) -> Option<usize> {
        Some(self.offset_to_utf16(self.index_at(position)))
    }
}

struct EditorElement {
    input: Entity<BlockEditor>,
    measured: Rc<RefCell<Option<Measured>>>,
}

#[derive(Default)]
struct PrepaintState {
    cursor: Option<PaintQuad>,
}

impl Element for EditorElement {
    type RequestLayoutState = ();
    type PrepaintState = PrepaintState;

    fn id(&self) -> Option<ElementId> {
        None
    }

    fn source_location(&self) -> Option<&'static core::panic::Location<'static>> {
        None
    }

    fn request_layout(
        &mut self,
        _id: Option<&GlobalElementId>,
        _inspector_id: Option<&InspectorElementId>,
        window: &mut Window,
        _cx: &mut App,
    ) -> (LayoutId, Self::RequestLayoutState) {
        let mut style = Style::default();
        style.size.width = relative(1.).into();
        let input = self.input.clone();
        let measured = self.measured.clone();
        let layout = window.request_measured_layout(
            style,
            move |known, available, window, cx| {
                let width = known.width.or(match available.width {
                    AvailableSpace::Definite(width) => Some(width),
                    _ => None,
                });
                let lines = {
                    let editor = input.read(cx);
                    editor.shape(width, window)
                };
                let height = lines.height();
                let natural = lines.width();
                *measured.borrow_mut() = Some(lines);
                size(
                    width.unwrap_or(natural).max(px(1.)),
                    height.max(px(LINE_HEIGHT)),
                )
            },
        );
        (layout, ())
    }

    fn prepaint(
        &mut self,
        _id: Option<&GlobalElementId>,
        _inspector_id: Option<&InspectorElementId>,
        bounds: Bounds<Pixels>,
        _request_layout: &mut Self::RequestLayoutState,
        window: &mut Window,
        cx: &mut App,
    ) -> Self::PrepaintState {
        let (text, cursor, focused, caret) = {
            let editor = self.input.read(cx);
            (
                editor.text.clone(),
                editor.cursor(),
                editor.focus.is_focused(window),
                editor.caret,
            )
        };
        let stale = self
            .measured
            .borrow()
            .as_ref()
            .is_none_or(|measured| measured.text != text);
        if stale {
            let lines = self.input.read(cx).shape(Some(bounds.size.width), window);
            *self.measured.borrow_mut() = Some(lines);
        }
        let cursor = if focused {
            let measured = self.measured.borrow();
            measured.as_ref().map(|measured| {
                let caret_offset = measured.position(cursor);
                fill(
                    Bounds::new(
                        point(
                            bounds.left() + caret_offset.x,
                            bounds.top() + caret_offset.y + px(1.),
                        ),
                        size(px(1.5), (measured.line_height - px(2.)).max(px(1.))),
                    ),
                    caret,
                )
            })
        } else {
            None
        };
        PrepaintState { cursor }
    }

    fn paint(
        &mut self,
        _id: Option<&GlobalElementId>,
        _inspector_id: Option<&InspectorElementId>,
        bounds: Bounds<Pixels>,
        _request_layout: &mut Self::RequestLayoutState,
        prepaint: &mut Self::PrepaintState,
        window: &mut Window,
        cx: &mut App,
    ) {
        let focus = self.input.read(cx).focus.clone();
        window.handle_input(
            &focus,
            ElementInputHandler::new(bounds, self.input.clone()),
            cx,
        );
        {
            let measured = self.measured.borrow();
            if let Some(measured) = measured.as_ref() {
                let mut origin = bounds.origin;
                for line in &measured.lines {
                    line.paint_background(
                        origin,
                        measured.line_height,
                        TextAlign::Left,
                        Some(bounds),
                        window,
                        cx,
                    )
                    .ok();
                    line.paint(
                        origin,
                        measured.line_height,
                        TextAlign::Left,
                        Some(bounds),
                        window,
                        cx,
                    )
                    .ok();
                    origin.y += line.size(measured.line_height).height;
                }
            }
        }
        if focus.is_focused(window)
            && let Some(cursor) = prepaint.cursor.take()
        {
            window.paint_quad(cursor);
        }
        self.input.update(cx, |editor, _| editor.bounds = Some(bounds));
    }
}

impl Render for BlockEditor {
    fn render(&mut self, _window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let pal = self.palette;
        col()
            .id("block-editor")
            .track_focus(&self.focus)
            .cursor(CursorStyle::IBeam)
            .on_mouse_down(MouseButton::Left, cx.listener(Self::mouse_down))
            .on_mouse_up(MouseButton::Left, cx.listener(Self::mouse_up))
            .on_mouse_move(cx.listener(Self::mouse_move))
            .on_key_down(cx.listener(Self::key_down))
            .w_full()
            .gap(px(8.))
            .rounded(px(7.))
            .border_1()
            .border_color(rgb(pal.accent))
            .bg(rgb(pal.surface))
            .px(px(10.))
            .py(px(8.))
            .child(
                div()
                    .w_full()
                    .min_h(px(LINE_HEIGHT))
                    .child(EditorElement {
                        input: cx.entity(),
                        measured: self.measured.clone(),
                    }),
            )
            .child(
                row()
                    .w_full()
                    .gap(px(6.))
                    .child(
                        label(
                            tr(
                                "Enter 줄바꿈 · Ctrl+Enter 적용 · Esc 취소",
                                "Enter for a new line · Ctrl+Enter applies · Esc cancels",
                            ),
                            11.,
                            pal.muted,
                        )
                        .flex_1()
                        .min_w(px(0.))
                        .truncate(),
                    )
                    .child(self.button(false, cx))
                    .child(self.button(true, cx)),
            )
    }
}
