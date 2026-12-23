use std::{
    collections::VecDeque,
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
    error::{ActionError, BackgroundError},
    logger,
    message::UserEvent,
    workers::kube::message::Kube,
};

use super::{
    dialog::Dialog,
    event::{Callback, EventResult},
    util::{chars::convert_tabs_to_spaces, key_event_to_code, MousePosition, RectContainsPoint},
    widget::{
        ansi_color::style_to_ansi,
        ErrorTheme,
        Item,
        LiteralItem,
        StyledClear,
        Title,
        Widget,
        WidgetTrait,
    },
    Tab,
};

/// How long a status notification stays visible before it is dismissed.
const STATUS_ERROR_DISPLAY_DURATION: Duration = Duration::from_secs(10);

/// Maximum number of background notifications kept in history.
const MAX_NOTIFICATION_HISTORY: usize = 100;

struct StatusNotification {
    error: BackgroundError,
    count: usize,
    shown_at: Instant,
}

#[derive(Debug, Clone)]
pub struct NotificationEntry {
    pub error: BackgroundError,
    pub count: usize,
    pub last_seen: Instant,
}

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
    status_error: Option<StatusNotification>,
    notification_history: VecDeque<NotificationEntry>,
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

    pub fn opening_dialog_id(&self) -> Option<&str> {
        self.opening_dialog_id.as_deref()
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

    /// Shows a user-action failure in a modal dialog until the user dismisses it.
    pub fn show_action_error(&mut self, dialog_id: &str, error: &ActionError) {
        let lines = format_action_error_lines(error, self.error_theme.style);

        self.widget_clear(dialog_id);

        let widget = self.find_widget_mut(dialog_id);
        *widget.widget_base_mut().append_title_mut() = Some(format!(" : {}", error.source).into());
        widget.update_widget_item(Item::Array(
            lines.into_iter().map(LiteralItem::from).collect(),
        ));
        widget.select_first();

        self.open_dialog(dialog_id);
    }

    /// Shows a background notification on the bottom status line for
    /// [`STATUS_ERROR_DISPLAY_DURATION`] and records it in notification
    /// history. Consecutive identical notifications increment the repeat count
    /// instead of creating duplicate entries.
    pub fn push_background_error(&mut self, error: BackgroundError) {
        self.push_background_error_at(error, Instant::now());
    }

    pub(crate) fn push_background_error_at(&mut self, error: BackgroundError, now: Instant) {
        let count = if let Some(last) = self
            .notification_history
            .back_mut()
            .filter(|last| last.error == error)
        {
            last.count += 1;
            last.last_seen = now;
            last.count
        } else {
            if self.notification_history.len() >= MAX_NOTIFICATION_HISTORY {
                self.notification_history.pop_front();
            }
            self.notification_history.push_back(NotificationEntry {
                error: error.clone(),
                count: 1,
                last_seen: now,
            });
            1
        };

        self.status_error = Some(StatusNotification {
            error,
            count,
            shown_at: now,
        });
    }

    /// Opens the notifications history dialog, showing all recorded
    /// background notifications newest first.
    pub fn open_notification_dialog(&mut self, dialog_id: &str) {
        self.open_notification_dialog_at(dialog_id, Instant::now());
    }

    pub(crate) fn open_notification_dialog_at(&mut self, dialog_id: &str, now: Instant) {
        let lines = self.format_notification_history(now);
        let append_title = self.notification_append_title();

        self.widget_clear(dialog_id);

        let widget = self.find_widget_mut(dialog_id);
        *widget.widget_base_mut().append_title_mut() = append_title;
        widget.update_widget_item(Item::Array(
            lines.into_iter().map(LiteralItem::from).collect(),
        ));
        widget.select_first();

        self.open_dialog(dialog_id);
    }

    /// Refreshes the notifications history dialog in place while it is already
    /// open, preserving the user's current scroll position and search state.
    pub fn refresh_notification_dialog(&mut self, dialog_id: &str) {
        let lines = self.format_notification_history(Instant::now());
        let append_title = self.notification_append_title();

        let widget = self.find_widget_mut(dialog_id);
        *widget.widget_base_mut().append_title_mut() = append_title;
        widget.update_widget_item(Item::Array(
            lines.into_iter().map(LiteralItem::from).collect(),
        ));
    }

    fn notification_append_title(&self) -> Option<Title> {
        if self.notification_history.is_empty() {
            None
        } else {
            Some(format!(" ({})", self.notification_history.len()).into())
        }
    }

    fn format_notification_history(&self, now: Instant) -> Vec<String> {
        if self.notification_history.is_empty() {
            return vec!["No notifications.".to_string()];
        }

        let mut lines = Vec::new();

        for (index, entry) in self.notification_history.iter().rev().enumerate() {
            if index > 0 {
                lines.push(String::new());
            }

            let age = format_elapsed(now.saturating_duration_since(entry.last_seen));
            let header = if entry.count > 1 {
                format!("[{}] (x{}, {})", entry.error.source, entry.count, age)
            } else {
                format!("[{}] ({})", entry.error.source, age)
            };
            lines.push(apply_ansi_style(&header, self.error_theme.style));

            if entry.error.message.is_empty() {
                lines.push(String::new());
            } else {
                lines.extend(entry.error.message.lines().map(convert_tabs_to_spaces));
            }
        }

        lines
    }

    #[cfg(test)]
    pub(crate) fn status_error(&self) -> Option<(&BackgroundError, usize)> {
        self.status_error
            .as_ref()
            .map(|status| (&status.error, status.count))
    }

    #[cfg(test)]
    pub(crate) fn notification_history(&self) -> &VecDeque<NotificationEntry> {
        &self.notification_history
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
            .is_some_and(|status| status.shown_at.elapsed() >= STATUS_ERROR_DISPLAY_DURATION);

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
        let Some(status) = &self.status_error else {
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
        let message: String = status
            .error
            .message
            .split_whitespace()
            .collect::<Vec<_>>()
            .join(" ");

        let text = if status.count > 1 {
            format!("[{}] (x{}) {}", status.error.source, status.count, message)
        } else {
            format!("[{}] {}", status.error.source, message)
        };

        let line = Line::from(text).style(self.error_theme.style);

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

fn apply_ansi_style(text: &str, style: Style) -> String {
    if text.is_empty() || style == Style::default() {
        return text.to_string();
    }

    let ansi = style_to_ansi(style);
    if ansi == "\x1b[m" {
        text.to_string()
    } else {
        format!("{ansi}{text}\x1b[0m")
    }
}

fn format_action_error_lines(error: &ActionError, summary_style: Style) -> Vec<String> {
    let mut lines: Vec<String> = error
        .summary
        .lines()
        .map(convert_tabs_to_spaces)
        .map(|line| apply_ansi_style(&line, summary_style))
        .collect();

    if !error.details.trim().is_empty() {
        lines.push(String::new());
        lines.extend(error.details.lines().map(convert_tabs_to_spaces));
    }

    lines
}

fn format_elapsed(elapsed: Duration) -> String {
    let secs = elapsed.as_secs();
    if secs < 60 {
        format!("{secs}s ago")
    } else if secs < 3600 {
        format!("{}m ago", secs / 60)
    } else if secs < 86_400 {
        format!("{}h ago", secs / 3600)
    } else {
        format!("{}d ago", secs / 86_400)
    }
}

#[cfg(test)]
mod tests {
    use ratatui::{backend::TestBackend, buffer::Buffer, Terminal};

    use super::*;
    use crate::{
        error::ErrorSource,
        ui::{
            tab::{LayoutElement, NestedLayoutElement, NestedWidgetLayout, TabLayout},
            widget::{Text, WidgetBase},
        },
    };

    const TEST_ERROR_DIALOG_ID: &str = "test_error_dialog";
    const TEST_NOTIFICATION_DIALOG_ID: &str = "test_notification_dialog";

    fn row_string(buffer: &Buffer, y: u16, width: u16) -> String {
        (0..width)
            .map(|x| buffer[(x, y)].symbol().to_string())
            .collect()
    }

    fn buffer_text(buffer: &Buffer, width: u16, height: u16) -> String {
        (0..height)
            .map(|y| row_string(buffer, y, width))
            .collect::<Vec<_>>()
            .join("\n")
    }

    fn test_window_with_dialogs() -> Window<'static> {
        let tab_widget: Widget<'static> = Text::builder()
            .id("test_tab_widget")
            .widget_base(WidgetBase::builder().title("Tab").build())
            .build()
            .into();

        let layout = TabLayout::new(
            |direction| {
                NestedWidgetLayout::default()
                    .direction(direction)
                    .nested_widget_layout([NestedLayoutElement(
                        Constraint::Percentage(100),
                        LayoutElement::WidgetIndex(0),
                    )])
            },
            Direction::Vertical,
        );

        let tab = Tab::new("test_tab", "Test", [tab_widget], layout);

        let close_action = |w: &mut Window| {
            w.close_dialog();
            EventResult::Nop
        };

        let error_dialog_widget: Widget<'static> = Text::builder()
            .id(TEST_ERROR_DIALOG_ID)
            .widget_base(WidgetBase::builder().title("Error").build())
            .wrap()
            .action(UserEvent::from(KeyCode::Enter), close_action)
            .build()
            .into();

        let notification_dialog_widget: Widget<'static> = Text::builder()
            .id(TEST_NOTIFICATION_DIALOG_ID)
            .widget_base(WidgetBase::builder().title("Notifications").build())
            .wrap()
            .action(UserEvent::from(KeyCode::Enter), close_action)
            .build()
            .into();

        let dialogs = vec![
            Dialog::builder().widget(error_dialog_widget).build(),
            Dialog::builder().widget(notification_dialog_widget).build(),
        ];

        Window::builder()
            .tabs([tab])
            .dialogs(dialogs)
            .action(KeyCode::Esc, |w: &mut Window| {
                if w.opening_dialog() {
                    w.close_dialog();
                    EventResult::Nop
                } else {
                    EventResult::WindowAction(WindowAction::CloseWindow)
                }
            })
            .build()
    }

    fn dispatch_key(window: &mut Window, key: KeyCode) {
        let ev = UserEvent::Key(KeyEvent::from(key));
        match window.on_event(ev) {
            EventResult::Callback(cb) => {
                let _ = cb(window);
            }
            EventResult::Ignore => {
                if let Some(cb) = window.match_callback(ev) {
                    let _ = cb(window);
                }
            }
            _ => {}
        }
    }

    #[test]
    fn ステータスエラーが最下行に描画される() {
        let backend = TestBackend::new(40, 6);
        let mut terminal = Terminal::new(backend).unwrap();

        let mut window = Window::default();
        window.push_background_error(BackgroundError::new(
            ErrorSource::Namespace,
            "something failed",
        ));

        terminal
            .draw(|f| {
                window.render_status_error(f);
            })
            .unwrap();

        let buffer = terminal.backend().buffer();

        let bottom_row = row_string(buffer, 5, 40);
        assert!(
            bottom_row.contains("[Namespace] something failed"),
            "status error not rendered on bottom row: {bottom_row:?}"
        );

        let top_row = row_string(buffer, 0, 40);
        assert!(!top_row.contains("[Namespace]"));
    }

    #[test]
    fn 複数行のメッセージが一行に畳まれる() {
        let backend = TestBackend::new(60, 6);
        let mut terminal = Terminal::new(backend).unwrap();

        let mut window = Window::default();
        window.push_background_error(BackgroundError::new(
            ErrorSource::Namespace,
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
    fn new_error_replaces_status_line_but_history_is_retained() {
        let mut window = Window::default();

        window.push_background_error(BackgroundError::new(ErrorSource::Context, "first"));
        window.push_background_error(BackgroundError::new(ErrorSource::Namespace, "second"));

        let (error, count) = window.status_error().unwrap();
        assert_eq!(error.message, "second");
        assert_eq!(error.source, ErrorSource::Namespace);
        assert_eq!(count, 1);

        assert_eq!(window.notification_history().len(), 2);
        assert_eq!(window.notification_history()[0].error.message, "first");
        assert_eq!(window.notification_history()[1].error.message, "second");
    }

    #[test]
    fn error_past_display_duration_leaves_status_line_but_stays_in_history() {
        let mut window = Window::default();
        let expired_at = Instant::now() - STATUS_ERROR_DISPLAY_DURATION - Duration::from_secs(1);

        window.push_background_error_at(
            BackgroundError::new(ErrorSource::Namespace, "expired"),
            expired_at,
        );

        window.expire_status_error();

        assert!(window.status_error().is_none());
        assert_eq!(window.notification_history().len(), 1);
        assert_eq!(window.notification_history()[0].error.message, "expired");
    }

    #[test]
    fn 表示時間以内のエラーは残る() {
        let mut window = Window::default();

        window.push_background_error(BackgroundError::new(ErrorSource::Namespace, "fresh"));

        window.expire_status_error();

        assert!(window.status_error().is_some());
    }

    #[test]
    fn consecutive_identical_background_notifications_are_deduplicated_with_count() {
        let backend = TestBackend::new(60, 20);
        let mut terminal = Terminal::new(backend).unwrap();

        let mut window = test_window_with_dialogs();
        let t0 = Instant::now();

        window
            .push_background_error_at(BackgroundError::new(ErrorSource::Namespace, "initial"), t0);
        for i in 0..3 {
            window.push_background_error_at(
                BackgroundError::new(ErrorSource::Log, "stream disconnected"),
                t0 + Duration::from_secs(i * 3 + 1),
            );
        }

        assert_eq!(window.notification_history().len(), 2);
        assert_eq!(window.notification_history()[0].count, 1);
        assert_eq!(window.notification_history()[1].count, 3);

        let (status_err, status_count) = window.status_error().unwrap();
        assert_eq!(status_err.source, ErrorSource::Log);
        assert_eq!(status_count, 3);

        terminal
            .draw(|f| {
                window.render_status_error(f);
            })
            .unwrap();
        let bottom_row = row_string(terminal.backend().buffer(), 19, 60);
        assert!(
            bottom_row.contains("[Log] (x3) stream disconnected"),
            "unexpected status row: {bottom_row:?}"
        );

        window
            .open_notification_dialog_at(TEST_NOTIFICATION_DIALOG_ID, t0 + Duration::from_secs(12));
        terminal.draw(|f| window.render(f)).unwrap();
        let rendered = buffer_text(terminal.backend().buffer(), 60, 20);
        assert!(
            rendered.contains("[Log] (x3, 5s ago)"),
            "unexpected dialog contents:\n{rendered}"
        );
    }

    #[test]
    fn distinct_background_notifications_are_kept_in_full_newest_first() {
        let backend = TestBackend::new(70, 22);
        let mut terminal = Terminal::new(backend).unwrap();

        let mut window = test_window_with_dialogs();
        let t0 = Instant::now();

        window.push_background_error_at(
            BackgroundError::new(ErrorSource::Namespace, "first line\nfirst detail"),
            t0,
        );
        window.push_background_error_at(
            BackgroundError::new(ErrorSource::Worker, "second line\n  second detail"),
            t0 + Duration::from_secs(5),
        );

        window
            .open_notification_dialog_at(TEST_NOTIFICATION_DIALOG_ID, t0 + Duration::from_secs(10));
        terminal.draw(|f| window.render(f)).unwrap();
        let rendered = buffer_text(terminal.backend().buffer(), 70, 22);

        let second_pos = rendered
            .find("[Worker] (5s ago)")
            .expect("second header missing");
        let first_pos = rendered
            .find("[Namespace] (10s ago)")
            .expect("first header missing");
        assert!(second_pos < first_pos, "expected newest first:\n{rendered}");
        assert!(rendered.contains("  second detail"));
        assert!(rendered.contains("first detail"));
    }

    #[test]
    fn history_drops_oldest_when_exceeding_capacity() {
        let mut window = Window::default();
        let t0 = Instant::now();

        for i in 0..=MAX_NOTIFICATION_HISTORY {
            window.push_background_error_at(
                BackgroundError::new(ErrorSource::Log, format!("err-{i}")),
                t0 + Duration::from_secs(i as u64),
            );
        }

        assert_eq!(
            window.notification_history().len(),
            MAX_NOTIFICATION_HISTORY
        );
        assert_eq!(window.notification_history()[0].error.message, "err-1");
        assert_eq!(
            window.notification_history()[MAX_NOTIFICATION_HISTORY - 1]
                .error
                .message,
            format!("err-{MAX_NOTIFICATION_HISTORY}")
        );
    }

    #[test]
    fn shows_message_when_notification_history_is_empty() {
        let backend = TestBackend::new(50, 14);
        let mut terminal = Terminal::new(backend).unwrap();

        let mut window = test_window_with_dialogs();
        window.open_notification_dialog(TEST_NOTIFICATION_DIALOG_ID);
        terminal.draw(|f| window.render(f)).unwrap();

        let rendered = buffer_text(terminal.backend().buffer(), 50, 14);
        assert!(
            rendered.contains("No notifications."),
            "unexpected empty dialog:\n{rendered}"
        );
    }

    #[test]
    fn action_error_is_formatted_in_dialog_until_dismissed() {
        let backend = TestBackend::new(80, 20);
        let mut terminal = Terminal::new(backend).unwrap();

        let mut window = test_window_with_dialogs();
        let err = ActionError::new(
            ErrorSource::Context,
            "Failed to switch to context \"gke_xxx\". Still using \"kind-dev\".",
            "ERROR: (gcloud.config.config-helper) You do not currently have an active account selected.\nPlease run:\n\n  $ gcloud auth login",
        );

        window.show_action_error(TEST_ERROR_DIALOG_ID, &err);
        assert_eq!(window.opening_dialog_id(), Some(TEST_ERROR_DIALOG_ID));

        terminal.draw(|f| window.render(f)).unwrap();
        let rendered = buffer_text(terminal.backend().buffer(), 80, 20);

        assert!(
            rendered.contains("+ Error : Context"),
            "missing title:\n{rendered}"
        );
        assert!(
            rendered.contains("Failed to switch to context \"gke_xxx\"."),
            "missing summary:\n{rendered}"
        );
        assert!(
            rendered.contains("  $ gcloud auth login"),
            "missing indented detail line:\n{rendered}"
        );

        // Tick / status expiration does not dismiss the action error dialog
        window.on_tick();
        window.expire_status_error();
        assert_eq!(window.opening_dialog_id(), Some(TEST_ERROR_DIALOG_ID));

        // Dismiss via Enter
        dispatch_key(&mut window, KeyCode::Enter);
        assert_eq!(window.opening_dialog_id(), None);

        // Re-open and dismiss via Esc
        window.show_action_error(TEST_ERROR_DIALOG_ID, &err);
        assert_eq!(window.opening_dialog_id(), Some(TEST_ERROR_DIALOG_ID));
        dispatch_key(&mut window, KeyCode::Esc);
        assert_eq!(window.opening_dialog_id(), None);
    }
}
