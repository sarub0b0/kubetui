use std::{
    rc::Rc,
    time::{Duration, Instant},
};

use ratatui::{
    crossterm::event::{KeyCode, KeyEvent, MouseButton, MouseEvent, MouseEventKind},
    layout::{Constraint, Direction, Layout, Rect},
    style::{Color, Modifier, Style},
    text::{Line, ToSpan},
    widgets::{Block, Paragraph, Tabs},
    Frame,
};

use unicode_width::UnicodeWidthStr;

use crate::{
    define_callback,
    error::NotifyError,
    logger,
    message::UserEvent,
    workers::kube::message::Kube,
};

use super::{
    dialog::Dialog,
    event::{Callback, EventResult},
    util::{key_event_to_code, MousePosition, RectContainsPoint},
    widget::{ErrorTheme, StyledClear, Widget, WidgetTrait},
    Tab,
};

/// How long a status error stays visible before it is dismissed.
const STATUS_ERROR_DISPLAY_DURATION: Duration = Duration::from_secs(10);

define_callback!(pub HeaderCallback, Fn(&HeaderTheme) -> Paragraph<'static>);

pub struct TabTheme {
    divider: String,
    divider_style: Style,
    base_style: Style,
    active_style: Style,
    mouse_over_style: Style,
}

impl TabTheme {
    pub fn divider(mut self, divider: impl Into<String>) -> Self {
        self.divider = divider.into();
        self
    }

    pub fn divider_style(mut self, style: impl Into<Style>) -> Self {
        self.divider_style = style.into();
        self
    }

    pub fn base_style(mut self, style: impl Into<Style>) -> Self {
        self.base_style = style.into();
        self
    }

    pub fn active_style(mut self, style: impl Into<Style>) -> Self {
        self.active_style = style.into();
        self
    }

    pub fn mouse_over_style(mut self, style: impl Into<Style>) -> Self {
        self.mouse_over_style = style.into();
        self
    }
}

impl Default for TabTheme {
    fn default() -> Self {
        Self {
            divider: ratatui::symbols::line::VERTICAL.to_string(),
            divider_style: Style::default(),
            base_style: Style::default(),
            active_style: Style::default().add_modifier(Modifier::REVERSED),
            mouse_over_style: Style::default()
                .fg(Color::DarkGray)
                .add_modifier(Modifier::REVERSED),
        }
    }
}

#[derive(Default)]
pub struct HeaderTheme {
    pub base_style: Style,

    /// 各行ごとのスタイル
    pub line_styles: Vec<Style>,
}

impl HeaderTheme {
    pub fn base_style(mut self, style: impl Into<Style>) -> Self {
        self.base_style = style.into();
        self
    }

    pub fn line_styles(mut self, styles: impl IntoIterator<Item = impl Into<Style>>) -> Self {
        self.line_styles = styles.into_iter().map(Into::into).collect();
        self
    }
}

#[derive(Default)]
pub struct Window<'a> {
    base_style: Style,
    tabs: Vec<Tab<'a>>,
    tab_theme: TabTheme,
    active_tab_index: usize,
    mouse_over_tab_index: Option<usize>,
    layout: Layout,
    chunk: Rect,
    callbacks: Vec<(UserEvent, Callback)>,
    dialogs: Vec<Dialog<'a>>,
    opening_dialog_id: Option<String>,
    header: Option<Header<'a>>,
    header_theme: HeaderTheme,
    layout_index: WindowLayoutIndex,
    last_known_area: Rect,
    status_error: Option<(NotifyError, Instant)>,
    error_theme: ErrorTheme,
}

#[derive(Default)]
struct WindowLayoutIndex {
    tab: usize,
    header: usize,
    contents: usize,
}

pub enum HeaderContent<'a> {
    Static(Vec<Line<'a>>),
    Callback(HeaderCallback),
}

impl Default for HeaderContent<'_> {
    fn default() -> Self {
        HeaderContent::Static(Default::default())
    }
}

#[derive(Default)]
pub struct Header<'a> {
    height: u16,
    content: HeaderContent<'a>,
}

#[allow(dead_code)]
impl<'a> Header<'a> {
    pub fn new_static(height: u16, content: Vec<Line<'a>>) -> Self {
        debug_assert!(0 < height, "Header height must be greater than 0");

        Self {
            height,
            content: HeaderContent::Static(content),
        }
    }

    pub fn new_callback<F>(height: u16, callback: F) -> Self
    where
        F: Into<HeaderCallback>,
    {
        debug_assert!(0 < height, "Header height must be greater than 0");

        Self {
            height,
            content: HeaderContent::Callback(callback.into()),
        }
    }

    pub fn content_update(&mut self, content: HeaderContent<'a>) {
        self.content = content;
    }
}

#[derive(Default)]
pub struct WindowBuilder<'a> {
    tabs: Vec<Tab<'a>>,
    callbacks: Vec<(UserEvent, Callback)>,
    dialogs: Vec<Dialog<'a>>,
    header: Option<Header<'a>>,
    base_style: Style,
    tab_theme: TabTheme,
    header_theme: HeaderTheme,
    error_theme: ErrorTheme,
}

impl<'a> WindowBuilder<'a> {
    pub fn tabs(mut self, tabs: impl Into<Vec<Tab<'a>>>) -> Self {
        self.tabs = tabs.into();
        self
    }

    pub fn action<F, E>(mut self, ev: E, cb: F) -> Self
    where
        E: Into<UserEvent>,
        F: Into<Callback>,
    {
        self.callbacks.push((ev.into(), cb.into()));
        self
    }

    pub fn dialogs(mut self, dialogs: impl Into<Vec<Dialog<'a>>>) -> Self {
        self.dialogs = dialogs.into();
        self
    }

    pub fn header(mut self, header: Header<'a>) -> Self {
        self.header = Some(header);
        self
    }

    pub fn base_style(mut self, style: impl Into<Style>) -> Self {
        self.base_style = style.into();
        self
    }

    pub fn tab_theme(mut self, theme: TabTheme) -> Self {
        self.tab_theme = theme;
        self
    }

    pub fn header_theme(mut self, theme: HeaderTheme) -> Self {
        self.header_theme = theme;
        self
    }

    pub fn error_theme(mut self, theme: ErrorTheme) -> Self {
        self.error_theme = theme;
        self
    }

    pub fn build(self) -> Window<'a> {
        let (layout_index, constraints) = if let Some(header) = &self.header {
            (
                WindowLayoutIndex {
                    tab: 0,
                    header: 2,
                    contents: 3,
                },
                vec![
                    Constraint::Length(1),
                    Constraint::Length(1),
                    Constraint::Length(header.height),
                    Constraint::Min(1),
                ],
            )
        } else {
            (
                WindowLayoutIndex {
                    tab: 0,
                    header: 0,
                    contents: 2,
                },
                vec![
                    Constraint::Length(1),
                    Constraint::Length(1),
                    Constraint::Min(1),
                ],
            )
        };

        let layout = Layout::default()
            .direction(Direction::Vertical)
            .constraints(constraints);

        Window {
            base_style: self.base_style,
            tabs: self.tabs,
            tab_theme: self.tab_theme,
            layout,
            callbacks: self.callbacks,
            dialogs: self.dialogs,
            header: self.header,
            layout_index,
            header_theme: self.header_theme,
            error_theme: self.error_theme,
            ..Default::default()
        }
    }
}

// Window
#[allow(dead_code)]
impl<'a> Window<'a> {
    pub fn builder() -> WindowBuilder<'a> {
        WindowBuilder::default()
    }

    pub fn update_chunks(&mut self, chunk: Rect) {
        self.chunk = chunk;

        let chunks = self.layout.split(chunk);

        let contents_index = self.layout_index.contents;
        self.tabs.iter_mut().for_each(|tab| {
            tab.update_chunk(chunks[contents_index]);
        });

        self.dialogs.iter_mut().for_each(|w| w.update_chunk(chunk))
    }

    fn chunks(&self) -> Rc<[Rect]> {
        self.layout.split(self.chunk)
    }

    pub fn widget(&self) -> Tabs<'_> {
        let titles: Vec<Line> = self
            .tabs
            .iter()
            .enumerate()
            .map(|(tab_index, tab)| {
                if self
                    .mouse_over_tab_index
                    .is_some_and(|index| index == tab_index && index != self.active_tab_index)
                {
                    Line::from(Self::tab_title_format(tab_index, tab.title()))
                        .style(self.tab_theme.mouse_over_style)
                } else {
                    Line::from(Self::tab_title_format(tab_index, tab.title()))
                }
            })
            .collect();

        Tabs::new(titles)
            .block(self.tab_block())
            .select(self.active_tab_index)
            .divider(
                self.tab_theme
                    .divider
                    .to_span()
                    .style(self.tab_theme.divider_style),
            )
            .padding("", "")
            .highlight_style(self.tab_theme.active_style)
    }

    pub fn match_callback(&self, ev: UserEvent) -> Option<Callback> {
        self.callbacks.iter().find_map(|(cb_ev, cb)| {
            logger!(debug, "match_callback {:?} <=> {:?}", ev, cb_ev);

            if *cb_ev == ev {
                Some(cb.clone())
            } else {
                None
            }
        })
    }

    pub fn update_header(&mut self, content: HeaderContent<'a>) {
        if let Some(h) = self.header.as_mut() {
            h.content_update(content);
        }
    }

    pub fn toggle_split_direction(&mut self) {
        self.tabs
            .iter_mut()
            .for_each(|tab| tab.toggle_split_direction());
    }
}

// Dialog
impl Window<'_> {
    pub fn open_dialog(&mut self, id: impl Into<String>) {
        self.opening_dialog_id = Some(id.into());
    }

    pub fn close_dialog(&mut self) {
        self.opening_dialog_id = None;
    }

    pub fn opening_dialog(&self) -> bool {
        self.opening_dialog_id.is_some()
    }
}

// Tab
#[allow(dead_code)]
impl<'a> Window<'a> {
    pub fn active_tab_id(&self) -> &str {
        self.tabs[self.active_tab_index].id()
    }

    pub fn active_tab(&self) -> &Tab<'a> {
        &self.tabs[self.active_tab_index]
    }

    pub fn active_tab_mut(&mut self) -> &mut Tab<'a> {
        &mut self.tabs[self.active_tab_index]
    }

    pub fn activate_tab_by_index(&mut self, index: usize) {
        if self.tabs.get(index).is_some() {
            self.active_tab_index = index;
        }
    }

    pub fn activate_tab_by_id(&mut self, id: &str) {
        if let Some(index) = self.tabs.iter().position(|tab| tab.id() == id) {
            self.active_tab_index = index;
        }
    }

    pub fn activate_next_tab(&mut self) {
        self.active_tab_index = (self.active_tab_index + 1) % self.tabs.len();
    }

    pub fn activate_prev_tab(&mut self) {
        self.active_tab_index = (self.active_tab_index + self.tabs.len() - 1) % self.tabs.len();
    }

    fn tab_title_format(index: usize, title: &str) -> String {
        format!(" {}: {}  ", index + 1, title)
    }

    fn tab_block(&self) -> Block<'a> {
        Block::default().style(self.tab_theme.base_style)
    }

    pub fn tab_chunk(&self) -> Rect {
        self.chunks()[self.layout_index.tab]
    }
}

// Pane
#[allow(dead_code)]
impl<'a> Window<'a> {
    pub fn find_widget(&self, id: &str) -> &Widget<'a> {
        if let Some(w) = self.dialogs.iter().find(|w| w.id() == id) {
            w.widget()
        } else {
            self.tabs
                .iter()
                .find_map(|t| t.find_widget(id))
                .unwrap_or_else(|| panic!("Could not find widget id [{}]", id))
        }
    }

    pub fn find_widget_mut(&mut self, id: &str) -> &mut Widget<'a> {
        if let Some(w) = self.dialogs.iter_mut().find(|w| w.id() == id) {
            w.widget_mut()
        } else {
            self.tabs
                .iter_mut()
                .find_map(|t| t.find_widget_mut(id))
                .unwrap_or_else(|| panic!("Could not find widget id [{}]", id))
        }
    }

    pub fn active_widget_id(&self) -> &str {
        self.active_tab().active_widget_id()
    }

    fn activate_next_widget(&mut self) {
        self.active_tab_mut().activate_next_widget();
    }

    fn activate_prev_widget(&mut self) {
        self.active_tab_mut().activate_prev_widget();
    }

    pub fn widget_clear(&mut self, id: &str) {
        self.find_widget_mut(id).clear();
    }

    /// 指定ウィジェットにエラー状態を設定する。
    /// anyhow::Error を debug format で行分割し、生テキストとして保存する。
    pub fn set_widget_error(&mut self, id: &str, error: &anyhow::Error) {
        let lines: Vec<String> = format!("{:?}", error).lines().map(String::from).collect();

        // Dialog → Tab の順で検索
        if let Some(dialog) = self.dialogs.iter_mut().find(|d| d.id() == id) {
            dialog.set_widget_error(lines);
            return;
        }

        if let Some(tab) = self.tabs.iter_mut().find(|t| t.contains_widget(id)) {
            tab.set_widget_error(id, lines);
        }
    }

    /// 指定ウィジェットのエラー状態をクリアする。
    pub fn clear_widget_error(&mut self, id: &str) {
        if let Some(dialog) = self.dialogs.iter_mut().find(|d| d.id() == id) {
            dialog.clear_widget_error();
            return;
        }

        if let Some(tab) = self.tabs.iter_mut().find(|t| t.contains_widget(id)) {
            tab.clear_widget_error(id);
        }
    }

    /// Shows an application-level error in the status line at the bottom of
    /// the window. The error is dismissed automatically after
    /// [`STATUS_ERROR_DISPLAY_DURATION`]; a newer error replaces the current one.
    pub fn set_status_error(&mut self, error: NotifyError) {
        self.status_error = Some((error, Instant::now()));
    }

    #[cfg(test)]
    pub fn status_error(&self) -> Option<&NotifyError> {
        self.status_error.as_ref().map(|(error, _)| error)
    }

    pub fn activate_widget_by_id(&mut self, id: &str) {
        self.active_tab_mut().activate_widget_by_id(id)
    }

    pub fn clear_mouse_over(&mut self) {
        self.mouse_over_tab_index = None;

        self.active_tab_mut().clear_mouse_over();

        if let Some(id) = &self.opening_dialog_id {
            if let Some(Widget::MultipleSelect(w)) = self
                .dialogs
                .iter_mut()
                .find(|w| w.id() == id)
                .map(|w| w.widget_mut())
            {
                w.clear_mouse_over();
            }
        }
    }

    pub fn on_tick(&mut self) {
        // アクティブなタブのアクティブなウィジェットにだけon_tickを呼び出す
        let active_widget = self.active_tab_mut().active_widget_mut();
        if let Widget::Text(text_widget) = active_widget {
            text_widget.on_tick();
        }

        self.expire_status_error();
    }

    fn expire_status_error(&mut self) {
        let expired = self
            .status_error
            .as_ref()
            .is_some_and(|(_, at)| at.elapsed() >= STATUS_ERROR_DISPLAY_DURATION);

        if expired {
            self.status_error = None;
        }
    }
}

// Render
impl Window<'_> {
    pub fn render(&mut self, f: &mut Frame) {
        let area = f.area();

        if self.last_known_area != area {
            self.update_chunks(area);

            self.last_known_area = area;
        }

        self.render_base(f);

        self.render_tab(f);

        self.render_header(f);

        self.render_contents(f);

        self.render_dialog(f);

        self.render_status_error(f);
    }

    /// Overlays the status error on the bottom line of the window.
    ///
    /// Rendered last so it stays visible even while a dialog is open, and as
    /// an overlay so the tab layout does not need to change when it appears
    /// or disappears.
    fn render_status_error(&self, f: &mut Frame) {
        let Some((error, _)) = &self.status_error else {
            return;
        };

        let area = f.area();

        if area.height == 0 {
            return;
        }

        let line_area = Rect {
            y: area.bottom().saturating_sub(1),
            height: 1,
            ..area
        };

        // The message can contain newlines (e.g. exec plugin stderr), but the
        // status line has a single row.
        let message: String = error
            .message
            .split_whitespace()
            .collect::<Vec<_>>()
            .join(" ");

        let line =
            Line::from(format!("[{}] {}", error.source, message)).style(self.error_theme.style);

        f.render_widget(StyledClear::new(self.base_style), line_area);
        f.render_widget(Paragraph::new(line), line_area);
    }

    fn render_base(&mut self, f: &mut Frame) {
        let block = Block::default().style(self.base_style);

        f.render_widget(block, self.chunk);
    }

    fn render_tab(&mut self, f: &mut Frame) {
        f.render_widget(self.widget(), self.tab_chunk());
    }

    fn render_header(&self, f: &mut Frame) {
        if let Some(header) = &self.header {
            let w = match &header.content {
                HeaderContent::Static(content) => Paragraph::new(content.to_vec()),
                HeaderContent::Callback(callback) => (callback)(&self.header_theme),
            };
            f.render_widget(w, self.chunks()[self.layout_index.header]);
        }
    }

    fn render_contents(&mut self, f: &mut Frame) {
        self.active_tab_mut().render(f);
    }

    fn render_dialog(&mut self, f: &mut Frame) {
        if let Some(id) = &self.opening_dialog_id {
            if let Some(dialog) = self.dialogs.iter_mut().find(|dialog| dialog.id() == id) {
                dialog.render(f);
            }
        }
    }
}

enum AreaKind {
    Tab,
    Widgets,
    OutSide,
}

pub enum WindowAction {
    CloseWindow,
    Continue,
    UpdateContents(Kube),
}

// Event
impl Window<'_> {
    pub fn on_event(&mut self, ev: UserEvent) -> EventResult {
        match ev {
            UserEvent::Key(ev) => self.on_key_event(ev),
            UserEvent::Mouse(ev) => self.on_mouse_event(ev),
            UserEvent::FocusLost => {
                self.clear_mouse_over();
                EventResult::Nop
            }
            UserEvent::FocusGained => {
                self.clear_mouse_over();

                EventResult::Nop
            }
        }
    }

    pub fn on_key_event(&mut self, ev: KeyEvent) -> EventResult {
        self.clear_mouse_over();

        if let Some(id) = &self.opening_dialog_id {
            if let Some(dialog) = self.dialogs.iter_mut().find(|w| w.id() == id) {
                return dialog.on_key_event(ev);
            }
        }

        let active_tab = self.active_tab_mut().active_widget_mut();

        match active_tab.on_key_event(ev) {
            EventResult::Ignore => {
                match key_event_to_code(ev) {
                    KeyCode::Tab => {
                        self.activate_next_widget();
                    }

                    KeyCode::BackTab => {
                        self.activate_prev_widget();
                    }

                    KeyCode::Char(n @ '1'..='9') => {
                        let index = n as usize - b'0' as usize;
                        self.activate_tab_by_index(index - 1);
                    }

                    _ => {
                        return EventResult::Ignore;
                    }
                }
            }
            ev => {
                return ev;
            }
        }

        EventResult::Nop
    }

    fn area_kind_by_cursor_position(&self, pos: (u16, u16)) -> AreaKind {
        if self.tab_chunk().contains_point(pos) {
            AreaKind::Tab
        } else if self.chunks()[self.layout_index.contents].contains_point(pos) {
            AreaKind::Widgets
        } else {
            AreaKind::OutSide
        }
    }

    pub fn on_mouse_event(&mut self, ev: MouseEvent) -> EventResult {
        if let Some(id) = &self.opening_dialog_id {
            if let Some(dialog) = self.dialogs.iter_mut().find(|w| w.id() == id) {
                if dialog.chunk().contains_point(ev.position()) {
                    return dialog.on_mouse_event(ev);
                }

                if let MouseEventKind::Down(MouseButton::Left) = ev.kind {
                    self.close_dialog();
                    return EventResult::Nop;
                }
            }
        }

        let pos = (ev.column, ev.row);

        let result = match self.area_kind_by_cursor_position(pos) {
            AreaKind::Tab => {
                self.on_tab_area_mouse_event(ev);

                EventResult::Nop
            }
            AreaKind::Widgets => {
                self.clear_mouse_over();

                self.active_tab_mut().on_mouse_event(ev)
            }
            AreaKind::OutSide => {
                self.clear_mouse_over();

                EventResult::Ignore
            }
        };

        result
    }

    fn on_tab_area_mouse_event(&mut self, ev: MouseEvent) {
        let pos = ev.position();

        let chunk = self.tab_block().inner(self.tab_chunk());

        let divider_width = 1;

        let mut x = chunk.left();
        let y = chunk.top();
        let h = chunk.height;

        for (i, tab) in self.tabs.iter().enumerate() {
            let w = Self::tab_title_format(i, tab.title()).width() as u16;

            let title_chunk = Rect::new(x, y, w, h);

            match ev.kind {
                MouseEventKind::Down(MouseButton::Left) => {
                    if title_chunk.contains_point(pos) {
                        self.activate_tab_by_index(i);
                        break;
                    }
                }
                MouseEventKind::Moved => {
                    if title_chunk.contains_point(pos) {
                        self.mouse_over_tab_index = Some(i);
                        break;
                    }
                }
                _ => {}
            }

            x = x.saturating_add(w).saturating_add(divider_width);
        }
    }
}

#[cfg(test)]
mod tests {
    use ratatui::{backend::TestBackend, buffer::Buffer, Terminal};

    use super::*;
    use crate::error::ErrorSource;

    fn row_string(buffer: &Buffer, y: u16, width: u16) -> String {
        (0..width)
            .map(|x| buffer[(x, y)].symbol().to_string())
            .collect()
    }

    #[test]
    fn ステータスエラーが最下行に描画される() {
        let backend = TestBackend::new(40, 6);
        let mut terminal = Terminal::new(backend).unwrap();

        let mut window = Window::default();
        window.set_status_error(NotifyError::new(ErrorSource::Context, "something failed"));

        terminal
            .draw(|f| {
                window.render_status_error(f);
            })
            .unwrap();

        let buffer = terminal.backend().buffer();

        let bottom_row = row_string(buffer, 5, 40);
        assert!(
            bottom_row.contains("[Context] something failed"),
            "status error not rendered on bottom row: {bottom_row:?}"
        );

        let top_row = row_string(buffer, 0, 40);
        assert!(!top_row.contains("[Context]"));
    }

    #[test]
    fn 複数行のメッセージが一行に畳まれる() {
        let backend = TestBackend::new(60, 6);
        let mut terminal = Terminal::new(backend).unwrap();

        let mut window = Window::default();
        window.set_status_error(NotifyError::new(
            ErrorSource::Context,
            "first line\nsecond line\n\nthird line",
        ));

        terminal
            .draw(|f| {
                window.render_status_error(f);
            })
            .unwrap();

        let buffer = terminal.backend().buffer();

        let bottom_row = row_string(buffer, 5, 60);
        assert!(
            bottom_row.contains("first line second line third line"),
            "newlines not collapsed: {bottom_row:?}"
        );
    }

    #[test]
    fn エラーがなければ何も描画しない() {
        let backend = TestBackend::new(40, 6);
        let mut terminal = Terminal::new(backend).unwrap();

        let window = Window::default();

        terminal
            .draw(|f| {
                window.render_status_error(f);
            })
            .unwrap();

        let buffer = terminal.backend().buffer();

        let bottom_row = row_string(buffer, 5, 40);
        assert_eq!(bottom_row.trim_end(), "");
    }

    #[test]
    fn 新しいエラーで置き換わる() {
        let mut window = Window::default();

        window.set_status_error(NotifyError::new(ErrorSource::Context, "first"));
        window.set_status_error(NotifyError::new(ErrorSource::Namespace, "second"));

        let error = window.status_error().unwrap();
        assert_eq!(error.message, "second");
        assert!(matches!(error.source, ErrorSource::Namespace));
    }

    #[test]
    fn 表示時間を過ぎたエラーはクリアされる() {
        let mut window = Window {
            status_error: Some((
                NotifyError::new(ErrorSource::Context, "expired"),
                Instant::now() - STATUS_ERROR_DISPLAY_DURATION - Duration::from_secs(1),
            )),
            ..Window::default()
        };

        window.expire_status_error();

        assert!(window.status_error().is_none());
    }

    #[test]
    fn 表示時間以内のエラーは残る() {
        let mut window = Window::default();

        window.set_status_error(NotifyError::new(ErrorSource::Context, "fresh"));

        window.expire_status_error();

        assert!(window.status_error().is_some());
    }
}
