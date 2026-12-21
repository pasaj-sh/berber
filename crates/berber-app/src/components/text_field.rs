use std::borrow::Cow;
use std::ops::Range;

use gpui::{
    App, Bounds, ClipboardItem, Context, CursorStyle, ElementId, ElementInputHandler, Entity,
    EntityInputHandler, EventEmitter, FocusHandle, Focusable, GlobalElementId, KeyBinding,
    LayoutId, MouseButton, MouseDownEvent, MouseMoveEvent, MouseUpEvent, PaintQuad, Pixels, Point,
    SharedString, Style, Subscription, TextRun, UTF16Selection, UnderlineStyle, Window,
    WrappedLine, actions, div, fill, point, prelude::*, px, relative, size,
};
use unicode_segmentation::UnicodeSegmentation;

use crate::theme::{self, c};

actions!(
    text_field,
    [
        Backspace,
        Delete,
        Left,
        Right,
        Up,
        Down,
        SelectLeft,
        SelectRight,
        SelectAll,
        Home,
        End,
        Paste,
        Cut,
        Copy,
        Enter,
        Escape,
    ]
);

pub const CONTEXT: &str = "TextField";

/// `key` with Cmd on macOS, Ctrl elsewhere.
#[cfg(target_os = "macos")]
macro_rules! secondary {
    ($key:literal) => {
        concat!("cmd-", $key)
    };
}
#[cfg(not(target_os = "macos"))]
macro_rules! secondary {
    ($key:literal) => {
        concat!("ctrl-", $key)
    };
}
pub(crate) use secondary;

pub fn bind_keys(cx: &mut App) {
    let context = Some(CONTEXT);
    cx.bind_keys([
        KeyBinding::new("backspace", Backspace, context),
        KeyBinding::new("delete", Delete, context),
        KeyBinding::new("left", Left, context),
        KeyBinding::new("right", Right, context),
        KeyBinding::new("up", Up, context),
        KeyBinding::new("down", Down, context),
        KeyBinding::new("shift-left", SelectLeft, context),
        KeyBinding::new("shift-right", SelectRight, context),
        KeyBinding::new(secondary!("a"), SelectAll, context),
        KeyBinding::new(secondary!("v"), Paste, context),
        KeyBinding::new(secondary!("c"), Copy, context),
        KeyBinding::new(secondary!("x"), Cut, context),
        KeyBinding::new("home", Home, context),
        KeyBinding::new("end", End, context),
        KeyBinding::new("enter", Enter, context),
        KeyBinding::new("escape", Escape, context),
    ]);
}

pub enum TextFieldEvent {
    /// Enter in a one-line field.
    Submit,
    /// Escape.
    Cancel,
    Blur,
    Focus,
    /// The user typed, deleted or pasted.
    Changed,
}

pub struct TextField {
    focus: FocusHandle,
    content: String,
    placeholder: SharedString,
    multiline: bool,
    masked: bool,
    rows: usize,
    selected: Range<usize>,
    reversed: bool,
    marked: Option<Range<usize>>,
    scroll: Point<Pixels>,
    layout: Option<Shaped>,
    bounds: Option<Bounds<Pixels>>,
    selecting: bool,
    _blur: Subscription,
    _focus: Subscription,
}

/// The text as last laid out: each paragraph with where it starts in the content.
struct Shaped {
    lines: Vec<(usize, Pixels, WrappedLine)>,
    line_height: Pixels,
    text: String,
}

impl Shaped {
    fn paragraph(&self, index: usize) -> &(usize, Pixels, WrappedLine) {
        self.lines
            .iter()
            .rev()
            .find(|(start, _, _)| *start <= index)
            .unwrap_or(&self.lines[0])
    }

    fn position(&self, index: usize) -> Point<Pixels> {
        let (start, top, line) = self.paragraph(index);
        let local = index.saturating_sub(*start).min(line.len());
        let p = line
            .position_for_index(local, self.line_height)
            .unwrap_or_default();
        point(p.x, p.y + *top)
    }

    fn index(&self, at: Point<Pixels>) -> usize {
        let found = self
            .lines
            .iter()
            .rev()
            .find(|(_, top, _)| *top <= at.y)
            .unwrap_or(&self.lines[0]);
        let (start, top, line) = found;
        let local = point(at.x.max(px(0.)), (at.y - *top).max(px(0.)));
        let index = match line.closest_index_for_position(local, self.line_height) {
            Ok(i) | Err(i) => i,
        };
        start + index.min(line.len())
    }

    fn height(&self) -> Pixels {
        self.lines
            .last()
            .map(|(_, top, line)| *top + line.size(self.line_height).height)
            .unwrap_or(self.line_height)
    }

    /// The rows of each paragraph as content ranges, with their top.
    fn rows(&self) -> Vec<(Range<usize>, Pixels)> {
        let mut rows = Vec::new();
        for (start, top, line) in &self.lines {
            let mut ends: Vec<usize> = line
                .wrap_boundaries()
                .iter()
                .map(|b| line.runs()[b.run_ix].glyphs[b.glyph_ix].index)
                .collect();
            ends.push(line.len());
            let mut from = 0;
            for (row, end) in ends.into_iter().enumerate() {
                rows.push((
                    start + from..start + end,
                    *top + self.line_height * row as f32,
                ));
                from = end;
            }
        }
        rows
    }
}

impl TextField {
    pub fn new(
        placeholder: impl Into<SharedString>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Self {
        let focus = cx.focus_handle();
        let blur = cx.on_blur(&focus, window, |_, _, cx| cx.emit(TextFieldEvent::Blur));
        let focused = cx.on_focus(&focus, window, |_, _, cx| cx.emit(TextFieldEvent::Focus));
        Self {
            focus,
            content: String::new(),
            placeholder: placeholder.into(),
            multiline: false,
            masked: false,
            rows: 1,
            selected: 0..0,
            reversed: false,
            marked: None,
            scroll: Point::default(),
            layout: None,
            bounds: None,
            selecting: false,
            _blur: blur,
            _focus: focused,
        }
    }

    pub fn multiline(mut self, rows: usize) -> Self {
        self.multiline = true;
        self.rows = rows.max(1);
        self
    }

    /// One star per byte, so positions in the shown text stay valid in the content.
    pub fn masked(mut self) -> Self {
        self.masked = true;
        self
    }

    pub fn text(&self) -> &str {
        &self.content
    }

    pub fn set_placeholder(
        &mut self,
        placeholder: impl Into<SharedString>,
        cx: &mut Context<Self>,
    ) {
        self.placeholder = placeholder.into();
        cx.notify();
    }

    fn shown(&self) -> Cow<'_, str> {
        if self.masked {
            Cow::Owned("*".repeat(self.content.len()))
        } else {
            Cow::Borrowed(&self.content)
        }
    }

    pub fn set_text(&mut self, text: &str, cx: &mut Context<Self>) {
        let text = if self.multiline {
            text.to_string()
        } else {
            text.replace('\n', " ")
        };
        if text == self.content {
            return;
        }
        self.content = text;
        self.selected = 0..0;
        self.reversed = false;
        self.marked = None;
        self.scroll = Point::default();
        cx.notify();
    }

    fn cursor(&self) -> usize {
        if self.reversed {
            self.selected.start
        } else {
            self.selected.end
        }
    }

    fn move_to(&mut self, offset: usize, window: &Window, cx: &mut Context<Self>) {
        self.selected = offset..offset;
        self.reversed = false;
        window.notify_text_selection_changed(&self.focus);
        cx.notify();
    }

    fn select_to(&mut self, offset: usize, window: &Window, cx: &mut Context<Self>) {
        if self.reversed {
            self.selected.start = offset;
        } else {
            self.selected.end = offset;
        }
        if self.selected.end < self.selected.start {
            self.reversed = !self.reversed;
            self.selected = self.selected.end..self.selected.start;
        }
        window.notify_text_selection_changed(&self.focus);
        cx.notify();
    }

    fn previous_boundary(&self, offset: usize) -> usize {
        self.content
            .grapheme_indices(true)
            .rev()
            .find_map(|(i, _)| (i < offset).then_some(i))
            .unwrap_or(0)
    }

    fn next_boundary(&self, offset: usize) -> usize {
        self.content
            .grapheme_indices(true)
            .find_map(|(i, _)| (i > offset).then_some(i))
            .unwrap_or(self.content.len())
    }

    fn left(&mut self, _: &Left, window: &mut Window, cx: &mut Context<Self>) {
        let to = if self.selected.is_empty() {
            self.previous_boundary(self.cursor())
        } else {
            self.selected.start
        };
        self.move_to(to, window, cx);
    }

    fn right(&mut self, _: &Right, window: &mut Window, cx: &mut Context<Self>) {
        let to = if self.selected.is_empty() {
            self.next_boundary(self.cursor())
        } else {
            self.selected.end
        };
        self.move_to(to, window, cx);
    }

    fn vertical(&mut self, rows: f32, window: &mut Window, cx: &mut Context<Self>) {
        let Some(layout) = &self.layout else { return };
        if !self.multiline || layout.text != self.shown() {
            return;
        }
        let at = layout.position(self.cursor());
        let target = point(at.x, at.y + layout.line_height * (rows + 0.5));
        let to = if target.y < px(0.) {
            0
        } else if target.y > layout.height() {
            self.content.len()
        } else {
            layout.index(target)
        };
        self.move_to(to, window, cx);
    }

    fn up(&mut self, _: &Up, window: &mut Window, cx: &mut Context<Self>) {
        self.vertical(-1.0, window, cx);
    }

    fn down(&mut self, _: &Down, window: &mut Window, cx: &mut Context<Self>) {
        self.vertical(1.0, window, cx);
    }

    fn select_left(&mut self, _: &SelectLeft, window: &mut Window, cx: &mut Context<Self>) {
        self.select_to(self.previous_boundary(self.cursor()), window, cx);
    }

    fn select_right(&mut self, _: &SelectRight, window: &mut Window, cx: &mut Context<Self>) {
        self.select_to(self.next_boundary(self.cursor()), window, cx);
    }

    fn select_all(&mut self, _: &SelectAll, window: &mut Window, cx: &mut Context<Self>) {
        self.move_to(0, window, cx);
        self.select_to(self.content.len(), window, cx);
    }

    fn line_start(&self, offset: usize) -> usize {
        self.content[..offset].rfind('\n').map_or(0, |i| i + 1)
    }

    fn line_end(&self, offset: usize) -> usize {
        self.content[offset..]
            .find('\n')
            .map_or(self.content.len(), |i| offset + i)
    }

    fn home(&mut self, _: &Home, window: &mut Window, cx: &mut Context<Self>) {
        self.move_to(self.line_start(self.cursor()), window, cx);
    }

    fn end(&mut self, _: &End, window: &mut Window, cx: &mut Context<Self>) {
        self.move_to(self.line_end(self.cursor()), window, cx);
    }

    fn backspace(&mut self, _: &Backspace, window: &mut Window, cx: &mut Context<Self>) {
        if self.selected.is_empty() {
            let prev = self.previous_boundary(self.cursor());
            self.select_to(prev, window, cx);
        }
        self.replace_text_in_range(None, "", window, cx);
    }

    fn delete(&mut self, _: &Delete, window: &mut Window, cx: &mut Context<Self>) {
        if self.selected.is_empty() {
            let next = self.next_boundary(self.cursor());
            self.select_to(next, window, cx);
        }
        self.replace_text_in_range(None, "", window, cx);
    }

    fn paste(&mut self, _: &Paste, window: &mut Window, cx: &mut Context<Self>) {
        if let Some(text) = cx.read_from_clipboard().and_then(|item| item.text()) {
            let text = if self.multiline {
                text
            } else {
                text.replace('\n', " ")
            };
            self.replace_text_in_range(None, &text, window, cx);
        }
    }

    fn copy(&mut self, _: &Copy, _: &mut Window, cx: &mut Context<Self>) {
        if !self.selected.is_empty() && !self.masked {
            cx.write_to_clipboard(ClipboardItem::new_string(
                self.content[self.selected.clone()].to_string(),
            ));
        }
    }

    fn cut(&mut self, _: &Cut, window: &mut Window, cx: &mut Context<Self>) {
        if !self.selected.is_empty() && !self.masked {
            cx.write_to_clipboard(ClipboardItem::new_string(
                self.content[self.selected.clone()].to_string(),
            ));
            self.replace_text_in_range(None, "", window, cx);
        }
    }

    fn enter(&mut self, _: &Enter, window: &mut Window, cx: &mut Context<Self>) {
        if self.multiline {
            self.replace_text_in_range(None, "\n", window, cx);
        } else {
            cx.emit(TextFieldEvent::Submit);
        }
    }

    fn escape(&mut self, _: &Escape, _: &mut Window, cx: &mut Context<Self>) {
        cx.emit(TextFieldEvent::Cancel);
    }

    fn on_mouse_down(
        &mut self,
        event: &MouseDownEvent,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.selecting = true;
        let index = self.index_at(event.position);
        if event.modifiers.shift {
            self.select_to(index, window, cx);
        } else {
            self.move_to(index, window, cx);
        }
    }

    fn on_mouse_up(&mut self, _: &MouseUpEvent, _: &mut Window, _: &mut Context<Self>) {
        self.selecting = false;
    }

    fn on_mouse_move(
        &mut self,
        event: &MouseMoveEvent,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if self.selecting {
            self.select_to(self.index_at(event.position), window, cx);
        }
    }

    fn index_at(&self, position: Point<Pixels>) -> usize {
        let (Some(bounds), Some(layout)) = (self.bounds, self.layout.as_ref()) else {
            return self.content.len();
        };
        if layout.text != self.shown() || self.content.is_empty() {
            return self.content.len();
        }
        let local = position - bounds.origin + self.scroll;
        if local.y < px(0.) {
            return 0;
        }
        if local.y > layout.height() {
            return self.content.len();
        }
        layout.index(local)
    }

    fn utf8(&self, utf16: usize) -> usize {
        let mut utf8 = 0;
        let mut count = 0;
        for ch in self.content.chars() {
            if count >= utf16 {
                break;
            }
            count += ch.len_utf16();
            utf8 += ch.len_utf8();
        }
        utf8
    }

    fn utf16(&self, utf8: usize) -> usize {
        let mut utf16 = 0;
        let mut count = 0;
        for ch in self.content.chars() {
            if count >= utf8 {
                break;
            }
            count += ch.len_utf8();
            utf16 += ch.len_utf16();
        }
        utf16
    }

    fn range_utf16(&self, range: &Range<usize>) -> Range<usize> {
        self.utf16(range.start)..self.utf16(range.end)
    }

    fn range_utf8(&self, range: &Range<usize>) -> Range<usize> {
        self.utf8(range.start)..self.utf8(range.end)
    }
}

impl EventEmitter<TextFieldEvent> for TextField {}

impl Focusable for TextField {
    fn focus_handle(&self, _: &App) -> FocusHandle {
        self.focus.clone()
    }
}

impl EntityInputHandler for TextField {
    fn text_for_range(
        &mut self,
        range: Range<usize>,
        actual: &mut Option<Range<usize>>,
        _: &mut Window,
        _: &mut Context<Self>,
    ) -> Option<String> {
        let range = self.range_utf8(&range);
        actual.replace(self.range_utf16(&range));
        Some(self.content[range].to_string())
    }

    fn selected_text_range(
        &mut self,
        _: bool,
        _: &mut Window,
        _: &mut Context<Self>,
    ) -> Option<UTF16Selection> {
        Some(UTF16Selection {
            range: self.range_utf16(&self.selected),
            reversed: self.reversed,
        })
    }

    fn set_selected_text_range(
        &mut self,
        range: Range<usize>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.selected = self.range_utf8(&range);
        self.reversed = false;
        window.notify_text_selection_changed(&self.focus);
        cx.notify();
    }

    fn text_length_utf16(&mut self, _: &mut Window, _: &mut Context<Self>) -> Option<usize> {
        Some(self.content.encode_utf16().count())
    }

    fn marked_text_range(&self, _: &mut Window, _: &mut Context<Self>) -> Option<Range<usize>> {
        self.marked.as_ref().map(|range| self.range_utf16(range))
    }

    fn unmark_text(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.marked = None;
        window.notify_text_input_changed(&self.focus);
        cx.notify();
    }

    fn replace_text_in_range(
        &mut self,
        range: Option<Range<usize>>,
        text: &str,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let text = if self.multiline {
            text.to_string()
        } else {
            text.replace('\n', " ")
        };
        let range = range
            .as_ref()
            .map(|r| self.range_utf8(r))
            .or(self.marked.clone())
            .unwrap_or(self.selected.clone());
        self.content.replace_range(range.clone(), &text);
        let at = range.start + text.len();
        self.selected = at..at;
        self.reversed = false;
        self.marked = None;
        window.notify_text_input_changed(&self.focus);
        cx.emit(TextFieldEvent::Changed);
        cx.notify();
    }

    fn replace_and_mark_text_in_range(
        &mut self,
        range: Option<Range<usize>>,
        text: &str,
        new_selected: Option<Range<usize>>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let range = range
            .as_ref()
            .map(|r| self.range_utf8(r))
            .or(self.marked.clone())
            .unwrap_or(self.selected.clone());
        self.content.replace_range(range.clone(), text);
        self.marked = (!text.is_empty()).then(|| range.start..range.start + text.len());
        let start16 = self.utf16(range.start);
        let len16 = text.encode_utf16().count();
        self.selected = new_selected
            .map(|s| self.range_utf8(&(start16 + s.start.min(len16)..start16 + s.end.min(len16))))
            .unwrap_or_else(|| range.start + text.len()..range.start + text.len());
        self.reversed = false;
        window.notify_text_input_changed(&self.focus);
        cx.emit(TextFieldEvent::Changed);
        cx.notify();
    }

    fn bounds_for_range(
        &mut self,
        range: Range<usize>,
        bounds: Bounds<Pixels>,
        _: &mut Window,
        _: &mut Context<Self>,
    ) -> Option<Bounds<Pixels>> {
        let layout = self.layout.as_ref()?;
        if layout.text != self.shown() {
            return None;
        }
        let range = self.range_utf8(&range);
        let start = layout.position(range.start);
        let end = layout.position(range.end);
        let origin = bounds.origin - self.scroll;
        Some(Bounds::from_corners(
            origin + start,
            origin + point(end.x, end.y + layout.line_height),
        ))
    }

    fn character_index_for_point(
        &mut self,
        at: Point<Pixels>,
        _: &mut Window,
        _: &mut Context<Self>,
    ) -> Option<usize> {
        let layout = self.layout.as_ref()?;
        if layout.text != self.shown() {
            return None;
        }
        let bounds = self.bounds?;
        let local = at - bounds.origin + self.scroll;
        Some(self.utf16(layout.index(local)))
    }
}

struct TextElement {
    field: Entity<TextField>,
}

struct Prepainted {
    layout: Shaped,
    scroll: Point<Pixels>,
    cursor: Option<PaintQuad>,
    selection: Vec<PaintQuad>,
}

impl Element for TextElement {
    type RequestLayoutState = ();
    type PrepaintState = Prepainted;

    fn id(&self) -> Option<ElementId> {
        None
    }

    fn source_location(&self) -> Option<&'static core::panic::Location<'static>> {
        None
    }

    fn request_layout(
        &mut self,
        _: Option<&GlobalElementId>,
        _: Option<&gpui::InspectorElementId>,
        window: &mut Window,
        cx: &mut App,
    ) -> (LayoutId, Self::RequestLayoutState) {
        let rows = self.field.read(cx).rows;
        let mut style = Style::default();
        style.size.width = relative(1.).into();
        style.size.height = (window.line_height() * rows as f32).into();
        (window.request_layout(style, [], cx), ())
    }

    fn prepaint(
        &mut self,
        _: Option<&GlobalElementId>,
        _: Option<&gpui::InspectorElementId>,
        bounds: Bounds<Pixels>,
        _: &mut Self::RequestLayoutState,
        window: &mut Window,
        cx: &mut App,
    ) -> Self::PrepaintState {
        let field = self.field.read(cx);
        let style = window.text_style();
        let line_height = window.line_height();
        let empty = field.content.is_empty();
        let (text, color) = if empty {
            (field.placeholder.to_string(), c(theme::FAINT).into())
        } else {
            (field.shown().into_owned(), style.color)
        };
        let run = TextRun {
            len: text.len(),
            font: style.font(),
            color,
            background_color: None,
            underline: None,
            strikethrough: None,
        };
        let runs = match field.marked.as_ref().filter(|_| !empty) {
            Some(marked) => [
                TextRun {
                    len: marked.start,
                    ..run.clone()
                },
                TextRun {
                    len: marked.end - marked.start,
                    underline: Some(UnderlineStyle {
                        color: Some(run.color),
                        thickness: px(1.),
                        wavy: false,
                    }),
                    ..run.clone()
                },
                TextRun {
                    len: text.len() - marked.end,
                    ..run
                },
            ]
            .into_iter()
            .filter(|r| r.len > 0)
            .collect(),
            None => vec![run],
        };
        let font_size = style.font_size.to_pixels(window.rem_size());
        let wrap = field.multiline.then_some(bounds.size.width);
        let shaped = window
            .text_system()
            .shape_text(text.clone().into(), font_size, &runs, wrap, None)
            .unwrap_or_default();
        let mut lines = Vec::new();
        let mut start = 0;
        let mut top = px(0.);
        for line in shaped {
            let len = line.len();
            let height = line.size(line_height).height;
            lines.push((start, top, line));
            start += len + 1;
            top += height;
        }
        let layout = Shaped {
            lines,
            line_height,
            text: if empty { String::new() } else { text },
        };

        let cursor_index = if empty { 0 } else { field.cursor() };
        let at = layout.position(cursor_index);
        let mut scroll = field.scroll;
        if field.multiline {
            if at.y < scroll.y {
                scroll.y = at.y;
            } else if at.y + line_height > scroll.y + bounds.size.height {
                scroll.y = at.y + line_height - bounds.size.height;
            }
            scroll.x = px(0.);
        } else {
            let width = bounds.size.width - px(2.);
            if at.x < scroll.x {
                scroll.x = at.x;
            } else if at.x > scroll.x + width {
                scroll.x = at.x - width;
            }
            scroll.y = px(0.);
        }
        let origin = bounds.origin - scroll;
        let selected = field.selected.clone();
        let (cursor, selection) = if selected.is_empty() || empty {
            let quad = fill(
                Bounds::new(origin + at, size(px(1.5), line_height)),
                c(theme::PURPLE_SOFT),
            );
            (Some(quad), Vec::new())
        } else {
            let mut quads = Vec::new();
            for (row, row_top) in layout.rows() {
                let from = selected.start.max(row.start);
                let to = selected.end.min(row.end);
                if from >= to && !(selected.start <= row.start && selected.end > row.end) {
                    continue;
                }
                let x0 = if from <= row.start {
                    px(0.)
                } else {
                    layout.position(from).x
                };
                let x1 = layout.position(to).x;
                quads.push(fill(
                    Bounds::from_corners(
                        origin + point(x0, row_top),
                        origin + point(x1.max(x0 + px(4.)), row_top + line_height),
                    ),
                    theme::ca(0x9146FF55),
                ));
            }
            (None, quads)
        };
        Prepainted {
            layout,
            scroll,
            cursor,
            selection,
        }
    }

    fn paint(
        &mut self,
        _: Option<&GlobalElementId>,
        _: Option<&gpui::InspectorElementId>,
        bounds: Bounds<Pixels>,
        _: &mut Self::RequestLayoutState,
        prepaint: &mut Self::PrepaintState,
        window: &mut Window,
        cx: &mut App,
    ) {
        let focus = self.field.read(cx).focus.clone();
        window.handle_input(
            &focus,
            ElementInputHandler::new(bounds, self.field.clone()),
            cx,
        );
        let origin = bounds.origin - prepaint.scroll;
        let line_height = prepaint.layout.line_height;
        window.with_content_mask(Some(gpui::ContentMask { bounds }), |window| {
            for quad in prepaint.selection.drain(..) {
                window.paint_quad(quad);
            }
            for (_, top, line) in &prepaint.layout.lines {
                line.paint(
                    origin + point(px(0.), *top),
                    line_height,
                    gpui::TextAlign::Left,
                    None,
                    window,
                    cx,
                )
                .ok();
            }
            if focus.is_focused(window)
                && let Some(cursor) = prepaint.cursor.take()
            {
                window.paint_quad(cursor);
            }
        });
        let layout = std::mem::replace(
            &mut prepaint.layout,
            Shaped {
                lines: Vec::new(),
                line_height,
                text: String::new(),
            },
        );
        let scroll = prepaint.scroll;
        self.field.update(cx, |field, _| {
            field.layout = (!layout.lines.is_empty()).then_some(layout);
            field.bounds = Some(bounds);
            field.scroll = scroll;
        });
    }
}

impl Render for TextField {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let focused = self.focus.is_focused(window);
        let (pad_y, height) = if self.multiline {
            (px(10.), None)
        } else {
            (px(0.), Some(px(40.)))
        };
        let mut field = div()
            .id("text-field")
            .key_context(CONTEXT)
            .track_focus(&self.focus)
            .cursor(CursorStyle::IBeam)
            .on_action(cx.listener(Self::backspace))
            .on_action(cx.listener(Self::delete))
            .on_action(cx.listener(Self::left))
            .on_action(cx.listener(Self::right))
            .on_action(cx.listener(Self::up))
            .on_action(cx.listener(Self::down))
            .on_action(cx.listener(Self::select_left))
            .on_action(cx.listener(Self::select_right))
            .on_action(cx.listener(Self::select_all))
            .on_action(cx.listener(Self::home))
            .on_action(cx.listener(Self::end))
            .on_action(cx.listener(Self::paste))
            .on_action(cx.listener(Self::cut))
            .on_action(cx.listener(Self::copy))
            .on_action(cx.listener(Self::enter))
            .on_action(cx.listener(Self::escape))
            .on_mouse_down(MouseButton::Left, cx.listener(Self::on_mouse_down))
            .on_mouse_up(MouseButton::Left, cx.listener(Self::on_mouse_up))
            .on_mouse_up_out(MouseButton::Left, cx.listener(Self::on_mouse_up))
            .on_mouse_move(cx.listener(Self::on_mouse_move))
            .flex()
            .items_center()
            .w_full()
            .px(px(12.))
            .py(pad_y)
            .rounded(px(8.))
            .border_1()
            .border_color(c(if focused {
                theme::SELECT_LINE
            } else {
                theme::LINE_INPUT
            }))
            .bg(c(theme::FIELD))
            .text_color(c(theme::TEXT))
            .line_height(px(20.))
            .child(TextElement { field: cx.entity() });
        if let Some(height) = height {
            field = field.h(height);
        }
        field
    }
}
