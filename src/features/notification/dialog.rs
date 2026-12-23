use std::{cell::RefCell, rc::Rc};

use ratatui::crossterm::event::KeyCode;

use crate::{
    clipboard::Clipboard,
    config::theme::ThemeConfig,
    features::component_id::{ERROR_DIALOG_ID, NOTIFICATION_DIALOG_ID},
    message::UserEvent,
    ui::{
        event::EventResult,
        widget::{SearchForm, SearchFormTheme, Text, TextTheme, Widget, WidgetBase, WidgetTheme},
        Window,
    },
};

#[derive(Debug)]
pub struct ErrorDialog {
    pub widget: Widget<'static>,
}

impl ErrorDialog {
    pub fn new(clipboard: &Option<Rc<RefCell<Clipboard>>>, theme: ThemeConfig) -> Self {
        Self {
            widget: build_dialog_text(ERROR_DIALOG_ID, "Error", clipboard, theme),
        }
    }
}

#[derive(Debug)]
pub struct NotificationDialog {
    pub widget: Widget<'static>,
}

impl NotificationDialog {
    pub fn new(clipboard: &Option<Rc<RefCell<Clipboard>>>, theme: ThemeConfig) -> Self {
        Self {
            widget: build_dialog_text(NOTIFICATION_DIALOG_ID, "Notifications", clipboard, theme),
        }
    }
}

fn build_dialog_text(
    id: &str,
    title: &str,
    clipboard: &Option<Rc<RefCell<Clipboard>>>,
    theme: ThemeConfig,
) -> Widget<'static> {
    let widget_theme = WidgetTheme::from(theme.component.clone());
    let search_theme = SearchFormTheme::from(theme.component.clone());
    let text_theme = TextTheme::from(theme.component);

    let widget_base = WidgetBase::builder()
        .title(title)
        .theme(widget_theme)
        .build();

    let search_form = SearchForm::builder().theme(search_theme).build();

    let mut builder = Text::builder()
        .id(id)
        .widget_base(widget_base)
        .search_form(search_form)
        .theme(text_theme)
        .wrap()
        .action(UserEvent::from(KeyCode::Enter), close_dialog());

    if let Some(clipboard) = clipboard {
        builder = builder.clipboard(clipboard.clone());
    }

    builder.build().into()
}

fn close_dialog() -> impl Fn(&mut Window) -> EventResult {
    move |w: &mut Window| {
        w.close_dialog();
        EventResult::Nop
    }
}
